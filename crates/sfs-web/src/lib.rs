//! The part of SFS that the website runs in the visitor's browser: links, ledger
//! entries, encryption, erasure coding, and transactions for a wallet to sign. It has no network access. The page
//! does the fetching and hands over what it got, and nothing here believes any of
//! it without checking.
//!
//! There is one entry point, so that no binding generator is needed. A message in
//! either direction is a 32-bit little endian length, that much JSON, and then
//! binary data.

use serde::Deserialize;
use serde_json::{Value, json};
use sfs_chain::{Address, Deal, Head, Provider, Status, contract_id, contract_text, ledger, val};
use sfs_core::{
    capsule::{self, Root},
    codec::{self, Layout},
    index::{File, Home, check_path},
    keys::{ObjectKey, WebKey},
    link::{self, Item, Link, Parsed},
    merkle::{CHUNK, Hash, Tree},
};
use stellar_xdr::ScVal;

type Result<T> = std::result::Result<T, String>;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request {
    /// What a link leads to.
    Link {
        text: String,
    },
    /// Checks a contract, file id and key that were typed in.
    Parts {
        contract: String,
        id: String,
        key: String,
    },
    /// Key of the ledger entry that holds a part.
    PartKey {
        contract: String,
        id: String,
        #[serde(default)]
        temporary: bool,
    },
    /// Takes parts out of their ledger entries and joins them.
    ReadParts {
        ids: Vec<String>,
        xdr: Vec<String>,
    },
    /// What to do with a root, given as binary data.
    Root,
    /// Decrypts a capsule, given as binary data.
    Open {
        key: String,
    },
    /// Call that reads a deal.
    DealCall {
        contract: String,
        deal: String,
    },
    /// Call that reads a provider's listing.
    ProviderCall {
        contract: String,
        provider: String,
    },
    ReadDeal {
        xdr: String,
    },
    ReadProvider {
        xdr: String,
    },
    /// Checks a shard, given as binary data, against its deal.
    CheckShard {
        root: String,
    },
    /// Rebuilds an object from shards, given back to back in the order of `have`.
    Rebuild {
        key: String,
        len: u64,
        k: u8,
        n: u8,
        have: Vec<usize>,
    },
    /// Encrypts files, given back to back as binary data, into one part. `secret` is
    /// what the wallet signed, and `salt` is random.
    Seal {
        secret: String,
        salt: String,
        files: Vec<Named>,
    },
    /// Key of a file that was stored with this salt.
    FileKey {
        secret: String,
        salt: String,
    },
    /// Encrypts the list of files, given as binary data.
    SealList {
        secret: String,
        nonce: String,
    },
    OpenList {
        secret: String,
    },
    MakeLink {
        passphrase: String,
        contract: String,
        id: String,
        key: String,
    },
    AccountKey {
        who: String,
    },
    ReadAccount {
        xdr: String,
    },
    HeadCall {
        contract: String,
        who: String,
    },
    ReadHead {
        xdr: String,
    },
    /// Transaction that stores a part, given as binary data. With `list`, the sealed
    /// list of files comes after the part and is saved in the same step.
    PutTx {
        contract: String,
        who: String,
        seq: String,
        ledgers: u32,
        temporary: bool,
        list: Option<Listed>,
    },
    /// Transaction that pays for more time.
    KeepTx {
        contract: String,
        who: String,
        seq: String,
        ledgers: u32,
        ids: Vec<String>,
    },
    ProvidersCall {
        contract: String,
    },
    CountProviders {
        xdr: String,
    },
    /// Transaction that saves the sealed list, given as binary data.
    ListTx {
        contract: String,
        who: String,
        seq: String,
        version: u32,
    },
    /// Fills in what simulation found out, so that a wallet can sign it.
    Prepare {
        tx: String,
        resources: String,
        min_fee: String,
        expires: u64,
    },
}

#[derive(Deserialize)]
struct Listed {
    /// The contract that keeps the list.
    contract: String,
    version: u32,
    len: usize,
}

#[derive(Deserialize)]
struct Named {
    path: String,
    len: u64,
}

/// Room for an entry in the network's fee market, in stroops.
const INCLUSION_FEE: u32 = 10_000;

fn hash(text: &str, what: &str) -> Result<Hash> {
    let text = text.trim();
    let bad = || format!("the {what} should be 64 characters, 0 to 9 and a to f");
    if text.len() != 64 || !text.is_ascii() {
        return Err(bad());
    }
    let mut out = [0; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).map_err(|_| bad())?;
    }
    Ok(out)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex<const N: usize>(text: &str) -> Result<[u8; N]> {
    let bytes: Option<Vec<u8>> = (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect();
    bytes
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| "that is not the right kind of secret".into())
}

fn web_key(secret: &str) -> Result<WebKey> {
    Ok(WebKey::new(&unhex::<64>(secret)?))
}

/// A next transaction of `who`, whose last one had the number `seq`.
fn wallet_call(
    contract: &str,
    who: &str,
    seq: &str,
    function: &str,
    args: Vec<ScVal>,
) -> Result<(Value, Vec<u8>)> {
    let who: Address = who.parse().map_err(text)?;
    let seq: i64 = seq.parse().map_err(text)?;
    let contract = contract_id(contract).map_err(text)?;
    let next = seq.checked_add(1).ok_or("the account cannot send more")?;
    let tx = ledger::call_xdr(&who, contract, function, args, next).map_err(text)?;
    Ok((json!({ "tx": tx }), Vec::new()))
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn table(files: &[(String, File)]) -> Value {
    files
        .iter()
        .map(|(path, f)| json!({ "path": path, "offset": f.offset, "len": f.len }))
        .collect()
}

fn item(item: &Item) -> Result<Value> {
    Ok(match item {
        Item::Ledger { contract, id, key } => json!({
            "on": "ledger",
            "contract": contract_text(contract),
            "id": hex(id),
            "key": hex(&key.0),
        }),
        Item::Nodes {
            contract,
            object,
            files,
        } => {
            let Home::Nodes { layout, deals } = &object.home else {
                return Err("this link contradicts itself".into());
            };
            json!({
                "on": "nodes",
                "contract": contract_text(contract),
                "key": hex(&object.key.0),
                "len": object.len,
                "k": layout.k,
                "n": layout.n,
                // JavaScript numbers are too small for these.
                "deals": deals.iter().map(u64::to_string).collect::<Vec<_>>(),
                "files": table(files),
            })
        }
    })
}

fn handle(request: Request, data: &[u8]) -> Result<(Value, Vec<u8>)> {
    let only = |v: Value| Ok((v, Vec::new()));
    match request {
        Request::Link { text: link } => match Link::parse(&link).map_err(text)? {
            Parsed::Link(link) => only(json!({
                "network": hex(&link.network),
                "items": link.items.iter().map(item).collect::<Result<Vec<_>>>()?,
            })),
            Parsed::V1(_) => Err(
                "this link is from an older version. Ask for a new one, or use `sfs fetch`".into(),
            ),
        },
        Request::Parts { contract, id, key } => {
            let key = ObjectKey(hash(&key, "key")?);
            let checked = Item::Ledger {
                contract: contract_id(&contract).map_err(text)?,
                id: hash(&id, "file id")?,
                key,
            };
            only(json!({ "items": [item(&checked)?] }))
        }
        Request::PartKey {
            contract,
            id,
            temporary,
        } => {
            let contract = contract_id(&contract).map_err(text)?;
            let key =
                ledger::part_key_xdr(&contract, &hash(&id, "file id")?, temporary).map_err(text)?;
            only(json!({ "key": key }))
        }
        Request::ReadParts { ids, xdr } => {
            if ids.len() != xdr.len() {
                return Err("some parts are missing".into());
            }
            let mut out = Vec::new();
            for (id, xdr) in ids.iter().zip(&xdr) {
                out.extend(ledger::read_part_xdr(xdr, &hash(id, "file id")?).map_err(text)?);
            }
            Ok((json!({}), out))
        }
        Request::Root => match capsule::read_root(data).map_err(text)? {
            Root::Sealed(sealed) => Ok((json!({ "pieces": [] }), sealed)),
            Root::Pieces(ids) => {
                let ids: Vec<String> = ids.iter().map(|id| hex(id)).collect();
                only(json!({ "pieces": ids }))
            }
        },
        Request::Open { key } => {
            let contents = capsule::open(data, &ObjectKey(hash(&key, "key")?)).map_err(text)?;
            Ok((json!({ "files": table(&contents.files) }), contents.data))
        }
        Request::DealCall { contract, deal } => {
            let id: u64 = deal.parse().map_err(|_| "bad deal number")?;
            let contract = contract_id(&contract).map_err(text)?;
            let tx = ledger::view_xdr(contract, "deal", vec![id.into()]).map_err(text)?;
            only(json!({ "tx": tx }))
        }
        Request::ProviderCall { contract, provider } => {
            let provider: sfs_chain::Address = provider.parse().map_err(text)?;
            let contract = contract_id(&contract).map_err(text)?;
            let args = vec![ScVal::from(&provider)];
            let tx = ledger::view_xdr(contract, "provider", args).map_err(text)?;
            only(json!({ "tx": tx }))
        }
        Request::ReadDeal { xdr } => {
            let deal: Deal = ledger::read_result(&xdr).map_err(text)?;
            only(json!({
                "provider": deal.provider.to_string(),
                "root": hex(&deal.terms.root),
                "size": deal.terms.size,
                "active": deal.status == Status::Active,
            }))
        }
        Request::ReadProvider { xdr } => {
            let provider: Provider = ledger::read_result(&xdr).map_err(text)?;
            only(json!({ "endpoint": provider.endpoint }))
        }
        Request::CheckShard { root } => {
            let mut tree = Tree::default();
            if data.is_empty() || !data.len().is_multiple_of(CHUNK) {
                return Err("the provider sent a shard of the wrong size".into());
            }
            tree.push(data);
            if tree.root() != Some(hash(&root, "shard")?) {
                return Err("the provider sent wrong data".into());
            }
            only(json!({}))
        }
        Request::Rebuild {
            key,
            len,
            k,
            n,
            have,
        } => {
            let layout = Layout::new(k, n).map_err(text)?;
            let size = usize::try_from(layout.shard_size(len)).map_err(text)?;
            if have.is_empty() || data.len() != size * have.len() {
                return Err("the shards have the wrong size".into());
            }
            let sources = have.into_iter().zip(data.chunks_exact(size)).collect();
            let mut out = Vec::with_capacity(len as usize);
            let key = ObjectKey(hash(&key, "key")?);
            codec::decode(sources, &key, layout, len, &mut out).map_err(text)?;
            Ok((json!({}), out))
        }
        Request::Seal {
            secret,
            salt,
            files,
        } => {
            let mut table: Vec<(String, File)> = Vec::new();
            let mut offset = 0u64;
            for Named { path, len } in files {
                // Whatever gets past here could be stored but never opened again.
                check_path(&path).map_err(|_| {
                    format!("rename {path:?} first: a file name cannot have : or \\ in it")
                })?;
                if table.iter().any(|(p, _)| *p == path) {
                    return Err(format!("there are two files called {path:?}"));
                }
                let file = File {
                    object: 0,
                    offset,
                    len,
                    executable: false,
                };
                offset = offset.checked_add(len).ok_or("that is too much")?;
                table.push((path, file));
            }
            if table.is_empty() || offset != data.len() as u64 {
                return Err("there is nothing to store".into());
            }
            let key = web_key(&secret)?.file(&unhex(&salt)?);
            let mut sealed = capsule::seal(&table, data, &key).map_err(text)?;
            if sealed.parts.len() > 1 {
                let size = sealed.size().div_ceil(1000);
                return Err(format!(
                    "this is {size} KB after compression, and 65 KB is the most that fits. Use the sfs command for bigger files"
                ));
            }
            let id = hex(&sealed.id());
            let part = sealed.parts.pop().expect("there is always a root");
            Ok((json!({ "id": id, "key": hex(&key.0) }), part))
        }
        Request::FileKey { secret, salt } => {
            let key = web_key(&secret)?.file(&unhex(&salt)?);
            only(json!({ "key": hex(&key.0) }))
        }
        Request::SealList { secret, nonce } => {
            let sealed = web_key(&secret)?.list().seal_with(unhex(&nonce)?, data);
            Ok((json!({}), sealed))
        }
        Request::OpenList { secret } => {
            let list = web_key(&secret)?.list().open(data).map_err(text)?;
            Ok((json!({}), list))
        }
        Request::MakeLink {
            passphrase,
            contract,
            id,
            key,
        } => {
            let link = Link {
                network: link::network(&passphrase),
                items: vec![Item::Ledger {
                    contract: contract_id(&contract).map_err(text)?,
                    id: hash(&id, "file id")?,
                    key: ObjectKey(hash(&key, "key")?),
                }],
            };
            only(json!({ "link": link.to_string() }))
        }
        Request::AccountKey { who } => {
            let who = who.parse().map_err(text)?;
            only(json!({ "key": ledger::account_key_xdr(&who).map_err(text)? }))
        }
        Request::ReadAccount { xdr } => {
            let (seq, balance) = ledger::read_account_xdr(&xdr).map_err(text)?;
            only(json!({ "seq": seq.to_string(), "balance": balance.to_string() }))
        }
        Request::HeadCall { contract, who } => {
            let who: Address = who.parse().map_err(text)?;
            let contract = contract_id(&contract).map_err(text)?;
            let tx = ledger::view_xdr(contract, "head", vec![(&who).into()]).map_err(text)?;
            only(json!({ "tx": tx }))
        }
        Request::ReadHead { xdr } => {
            let head: Option<Head> = ledger::read_result(&xdr).map_err(text)?;
            let (version, list) = head.map_or((0, Vec::new()), |h| (h.version, h.data));
            Ok((json!({ "version": version }), list))
        }
        Request::PutTx {
            contract,
            who,
            seq,
            ledgers,
            temporary,
            list,
        } => {
            let bytes = |data: &[u8]| val::bytes(data.to_vec()).map_err(text);
            let Some(list) = list else {
                let args = vec![bytes(data)?, ledgers.into()];
                let function = if temporary { "put_temp" } else { "put" };
                return wallet_call(&contract, &who, &seq, function, args);
            };
            let cut = data
                .len()
                .checked_sub(list.len)
                .ok_or("the list is missing")?;
            let (part, sealed) = data.split_at(cut);
            let owner: Address = who.parse().map_err(text)?;
            let book: Address = list.contract.parse().map_err(text)?;
            let args = vec![
                bytes(part)?,
                ledgers.into(),
                ScVal::Bool(temporary),
                (&owner).into(),
                (&book).into(),
                list.version.into(),
                bytes(sealed)?,
            ];
            wallet_call(&contract, &who, &seq, "put_listed", args)
        }
        Request::KeepTx {
            contract,
            who,
            seq,
            ledgers,
            ids,
        } => {
            let ids = ids
                .iter()
                .map(|id| val::bytes(hash(id, "file id")?.to_vec()).map_err(text))
                .collect::<Result<_>>()?;
            let args = vec![val::vec(ids).map_err(text)?, ledgers.into()];
            wallet_call(&contract, &who, &seq, "keep", args)
        }
        Request::ProvidersCall { contract } => {
            let contract = contract_id(&contract).map_err(text)?;
            let args = vec![0u32.into(), 50u32.into()];
            let tx = ledger::view_xdr(contract, "providers", args).map_err(text)?;
            only(json!({ "tx": tx }))
        }
        Request::CountProviders { xdr } => {
            let all: Vec<sfs_chain::ProviderInfo> = ledger::read_result(&xdr).map_err(text)?;
            let open = all.iter().filter(|p| p.provider.capacity > 0).count();
            only(json!({ "open": open }))
        }
        Request::ListTx {
            contract,
            who,
            seq,
            version,
        } => {
            let owner: Address = who.parse().map_err(text)?;
            let list = val::bytes(data.to_vec()).map_err(text)?;
            let args = vec![(&owner).into(), version.into(), list];
            wallet_call(&contract, &who, &seq, "set_head", args)
        }
        Request::Prepare {
            tx,
            resources,
            min_fee,
            expires,
        } => {
            let simulated = ledger::Simulated {
                data: resources,
                min_fee: min_fee.parse().map_err(text)?,
            };
            let (tx, fee) =
                ledger::prepare_xdr(&tx, &simulated, INCLUSION_FEE, expires).map_err(text)?;
            only(json!({ "tx": tx, "fee": fee }))
        }
    }
}

/// Answers one message.
pub fn answer(message: &[u8]) -> Vec<u8> {
    let result = message
        .split_first_chunk::<4>()
        .and_then(|(len, rest)| rest.split_at_checked(u32::from_le_bytes(*len) as usize))
        .ok_or_else(|| "cut short".to_owned())
        .and_then(|(head, data)| {
            let request = serde_json::from_slice(head).map_err(text)?;
            handle(request, data)
        });
    let (head, data) = match result {
        Ok((value, data)) => (json!({ "ok": value }), data),
        Err(e) => (json!({ "error": e }), Vec::new()),
    };
    let head = head.to_string();
    let mut out = (head.len() as u32).to_le_bytes().to_vec();
    out.extend(head.as_bytes());
    out.extend(data);
    out
}

/// Raw memory for the page to write a message into, and to read the answer from.
#[cfg(target_arch = "wasm32")]
mod exports {
    use std::cell::RefCell;

    thread_local! {
        static BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    }

    /// Makes room for a message of `len` bytes and says where to put it.
    #[unsafe(no_mangle)]
    extern "C" fn sfs_room(len: usize) -> *mut u8 {
        BUFFER.with_borrow_mut(|b| {
            *b = vec![0; len];
            b.as_mut_ptr()
        })
    }

    /// Answers the message and returns the length of the answer.
    #[unsafe(no_mangle)]
    extern "C" fn sfs_answer() -> usize {
        BUFFER.with_borrow_mut(|b| {
            *b = super::answer(b);
            b.len()
        })
    }

    /// Where the answer is.
    #[unsafe(no_mangle)]
    extern "C" fn sfs_buffer() -> *const u8 {
        BUFFER.with_borrow(|b| b.as_ptr())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sfs_core::link::network;

    fn ask(request: Value, data: &[u8]) -> Result<(Value, Vec<u8>)> {
        let head = request.to_string();
        let mut message = (head.len() as u32).to_le_bytes().to_vec();
        message.extend(head.as_bytes());
        message.extend(data);
        let out = answer(&message);
        let (len, rest) = out.split_first_chunk::<4>().unwrap();
        let (head, data) = rest.split_at(u32::from_le_bytes(*len) as usize);
        let head: Value = serde_json::from_slice(head).unwrap();
        match head.get("ok") {
            Some(v) => Ok((v.clone(), data.to_vec())),
            None => Err(head["error"].as_str().unwrap().to_owned()),
        }
    }

    #[test]
    fn a_page_is_opened_from_its_link() {
        let key = ObjectKey([5; 32]);
        let html = b"<p>hi</p>";
        let file = File {
            object: 0,
            offset: 0,
            len: html.len() as u64,
            executable: false,
        };
        let sealed = capsule::seal(&[("index.html".into(), file)], html, &key).unwrap();
        let link = Link {
            network: network("test"),
            items: vec![Item::Ledger {
                contract: [1; 32],
                id: sealed.id(),
                key,
            }],
        };
        let (found, _) = ask(json!({"op": "link", "text": link.to_string()}), &[]).unwrap();
        let item = &found["items"][0];
        assert_eq!(item["on"], "ledger");
        let typed = json!({"op": "parts", "contract": item["contract"], "id": item["id"], "key": item["key"]});
        assert_eq!(ask(typed, &[]).unwrap().0["items"][0], *item);
        let where_ = json!({"op": "part_key", "contract": item["contract"], "id": item["id"]});
        assert!(ask(where_, &[]).unwrap().0["key"].is_string());

        let (root, inside) = ask(json!({"op": "root"}), &sealed.parts[0]).unwrap();
        assert_eq!(root["pieces"], json!([]));
        let open = json!({"op": "open", "key": item["key"]});
        let (opened, data) = ask(open, &inside).unwrap();
        assert_eq!(data, html);
        assert_eq!(opened["files"][0]["path"], "index.html");
        let wrong = json!({"op": "open", "key": "00".repeat(32)});
        assert!(ask(wrong, &inside).is_err());
    }

    #[test]
    fn what_a_wallet_stores_can_be_opened_by_link() {
        let (secret, salt) = ("ab".repeat(64), "01".repeat(8));
        let seal = |files: Value, data: &[u8]| {
            let request = json!({"op": "seal", "secret": secret, "salt": salt, "files": files});
            ask(request, data)
        };
        let files = json!([{"path": "a/index.html", "len": 2}, {"path": "a/b.txt", "len": 3}]);
        let (made, part) = seal(files.clone(), b"hibob").unwrap();
        let request = json!({"op": "file_key", "secret": secret, "salt": salt});
        assert_eq!(ask(request, &[]).unwrap().0["key"], made["key"]);

        let link = ask(
            json!({"op": "make_link", "passphrase": "test", "contract": contract_text(&[1; 32]),
            "id": made["id"], "key": made["key"]}),
            &[],
        )
        .unwrap()
        .0;
        let (found, _) = ask(json!({"op": "link", "text": link["link"]}), &[]).unwrap();
        assert_eq!(found["items"][0]["id"], made["id"]);
        let (_, inside) = ask(json!({"op": "root"}), &part).unwrap();
        let (opened, data) = ask(json!({"op": "open", "key": made["key"]}), &inside).unwrap();
        assert_eq!(
            (opened["files"][1]["offset"].as_u64(), &data[..]),
            (Some(2), &b"hibob"[..])
        );

        // None of these may be stored, as they could not be opened again.
        assert!(seal(files, b"four").is_err());
        assert!(seal(json!([]), b"").is_err());
        for name in ["a:b", "../x", "", "a//b", "a\\b"] {
            assert!(seal(json!([{"path": name, "len": 1}]), b"x").is_err());
        }
        let twice = json!([{"path": "a", "len": 1}, {"path": "a", "len": 1}]);
        assert!(seal(twice, b"xy").is_err());
        let noise: Vec<u8> = (0..4000u32)
            .flat_map(|i| capsule::hash(&i.to_le_bytes()))
            .collect();
        let much = json!([{"path": "a", "len": noise.len()}]);
        assert!(seal(much, &noise).unwrap_err().contains("KB"));
    }

    #[test]
    fn a_list_only_opens_for_its_wallet() {
        let secret = "cd".repeat(64);
        let request = json!({"op": "seal_list", "secret": secret, "nonce": "07".repeat(24)});
        let (_, sealed) = ask(request, b"list").unwrap();
        let open = |secret: &str| ask(json!({"op": "open_list", "secret": secret}), &sealed);
        assert_eq!(open(&secret).unwrap().1, b"list");
        assert!(open(&"ce".repeat(64)).is_err());
        assert!(open("zz").is_err());
    }

    #[test]
    fn shards_are_checked_and_rebuilt() {
        let key = ObjectKey([6; 32]);
        let data: Vec<u8> = (0..200_000u32).map(|i| (i * 7) as u8).collect();
        let layout = Layout::new(2, 4).unwrap();
        let mut shards = vec![Vec::new(); 4];
        let encoded = codec::encode(&data[..], &key, layout, &mut shards).unwrap();
        for (shard, info) in shards.iter().zip(&encoded.shards) {
            let check = json!({"op": "check_shard", "root": hex(&info.root)});
            assert!(ask(check, shard).is_ok());
        }
        let check = json!({"op": "check_shard", "root": hex(&encoded.shards[0].root)});
        assert!(ask(check, &shards[1]).is_err());
        let rebuild = json!({
            "op": "rebuild", "key": hex(&key.0), "len": data.len(),
            "k": 2, "n": 4, "have": [1, 3],
        });
        let joined = [&shards[1][..], &shards[3]].concat();
        assert_eq!(ask(rebuild.clone(), &joined).unwrap().1, data);
        assert!(ask(rebuild, &joined[1..]).is_err());
    }

    #[test]
    fn nonsense_gets_an_answer() {
        assert!(!answer(&[]).is_empty());
        assert!(!answer(&[255; 9]).is_empty());
        assert!(ask(json!({"op": "nope"}), &[]).is_err());
        assert!(ask(json!({"op": "link", "text": "hello"}), &[]).is_err());
        let id = "é".repeat(32);
        assert!(ask(json!({"op": "part_key", "contract": "C", "id": id}), &[]).is_err());
    }
}
