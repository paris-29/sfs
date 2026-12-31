//! The part of SFS that the website runs in the visitor's browser: links, ledger
//! entries, decryption and erasure coding. It has no network access. The page
//! does the fetching and hands over what it got, and nothing here believes any of
//! it without checking.
//!
//! There is one entry point, so that no binding generator is needed. A message in
//! either direction is a 32-bit little endian length, that much JSON, and then
//! binary data.

use serde::Deserialize;
use serde_json::{Value, json};
use sfs_chain::{Deal, Provider, Status, contract_id, contract_text, ledger};
use sfs_core::{
    capsule::{self, Root},
    codec::{self, Layout},
    index::{File, Home},
    keys::ObjectKey,
    link::{Item, Link, Parsed},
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
}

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
        Request::PartKey { contract, id } => {
            let contract = contract_id(&contract).map_err(text)?;
            let key = ledger::part_key_xdr(&contract, &hash(&id, "file id")?).map_err(text)?;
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
