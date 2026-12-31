use crate::{
    Init, PlaceArgs, Put, Terms,
    choose::{self, On, Quote},
    pack::{self, Packer},
    state::{self, Config, State},
    transfer::{self, Shard, Wishes},
};
use anyhow::{Context, Result, bail, ensure};
use sfs_chain::{Address, ContractError, Deal, Status, contract_text, format_amount, parse_amount};
use sfs_core::{
    capsule::{self, Capsule},
    codec::{self, Layout},
    index::{self, Home, Index, Object},
    keys::{HeadKey, ObjectKey},
    link::{self, Item, Link, Parsed},
};
use std::{
    collections::{BTreeMap, HashSet},
    fs::File,
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

/// Larger objects are not read into memory just to find out that the ledger is
/// too expensive for them. Their price is worked out from the size.
const SMALL: u64 = 4 << 20;

impl Terms {
    fn wishes(&self) -> Result<Wishes> {
        ensure!(self.epochs > 0, "--epochs must be at least 1");
        Ok(Wishes {
            epochs: self.epochs,
            max_price: self.max_price.as_deref().map(parse_amount).transpose()?,
            collateral_percent: self.collateral_percent,
            max_missed: self.max_missed,
            only: None,
            spare: 0,
        })
    }
}

pub fn init(home: &Path, args: Init) -> Result<()> {
    let secret = args
        .secret_file
        .as_ref()
        .map(|p| std::fs::read_to_string(p).with_context(|| format!("cannot read {}", p.display())))
        .transpose()?;
    let config = Config {
        rpc: args.rpc,
        passphrase: args.passphrase,
        contract: args.contract,
        shelf: args.shelf,
        trusted: Vec::new(),
    };
    let account = state::init(home, &config, secret.as_deref())?;
    println!("address  {}", account.address());
    println!("key      {}", home.join("secret").display());
    println!("\nBack up the key file. It is the only way to recover your files.");
    Ok(())
}

pub async fn account(state: &State) -> Result<()> {
    let me = state.chain.address();
    println!("address      {me}");
    println!(
        "refunds      {}",
        format_amount(state.chain.balance(&me).await?)
    );
    println!("files        {}", state.index.files.len());
    let index = if state.dirty {
        "has changes, run `sfs push` to back it up"
    } else {
        "published"
    };
    println!("index        {index}");
    Ok(())
}

pub async fn providers(state: &State) -> Result<()> {
    let hosts = transfer::hosts(state, &transfer::http()?).await?;
    if hosts.is_empty() {
        println!("no providers are online");
    }
    for h in hosts {
        println!(
            "{}  {} per shard + {} per MiB, per epoch  {} MiB free  {} kept, {} failed  {}",
            h.address,
            format_amount(h.listing.base),
            format_amount(h.listing.price),
            h.free() >> 20,
            h.listing.kept,
            h.listing.failed,
            h.listing.endpoint
        );
    }
    Ok(())
}

/// Shows or changes the list of providers for `--on mine`.
pub async fn trust(state: &mut State, address: Option<String>, remove: bool) -> Result<()> {
    if let Some(text) = address {
        let address: Address = text.parse()?;
        let text = address.to_string();
        state.config.trusted.retain(|t| *t != text);
        if !remove {
            // Catches typos.
            state.chain.provider(&address).await?;
            state.config.trusted.push(text);
        }
        state.save_config()?;
    }
    for address in &state.config.trusted {
        println!("{address}");
    }
    Ok(())
}

/// Files about to be stored, or the index.
struct Parcel<'a> {
    input: &'a mut dyn ReadSeek,
    len: u64,
    files: Vec<(String, index::File)>,
}

trait ReadSeek: Read + Seek + Send {}
impl<T: Read + Seek + Send> ReadSeek for T {}

/// How an object is going to be stored.
struct Choice {
    on: On,
    cost: i128,
    layout: Layout,
    wishes: Wishes,
    /// Ready to go, if it is small.
    capsule: Option<(ObjectKey, Capsule)>,
}

/// Asks what the options cost and picks one: the one that was asked for, or else
/// the cheapest.
async fn decide(
    state: &State,
    parcel: &mut Parcel<'_>,
    place: &PlaceArgs,
    terms: &Terms,
) -> Result<(Choice, Vec<Quote>)> {
    let wishes = terms.wishes()?;
    let trusted = state.trusted()?;
    let wanted = |on| place.on == On::Auto || place.on == on;
    let mut quotes = Vec::new();

    let mut capsule = None;
    if wanted(On::Chain) {
        let mut size = parcel.len as usize;
        if parcel.len <= SMALL {
            let mut data = Vec::new();
            parcel.input.rewind()?;
            parcel.input.read_to_end(&mut data)?;
            let key = ObjectKey::random();
            let sealed = capsule::seal(&parcel.files, &data, &key)?;
            size = match &sealed.parts[..] {
                [whole] => whole.len() - 1,
                [pieces @ .., _] => pieces.iter().map(Vec::len).sum(),
                [] => unreachable!("there is always a root"),
            };
            capsule = Some((key, sealed));
        }
        let ledgers = choose::ledgers(state, wishes.epochs).await?;
        quotes.push(choose::on_chain(state, size, ledgers, place.temporary).await);
    }
    let split = (place.data, place.parity);
    let plan = |on| -> Result<(Layout, Wishes)> {
        let (layout, only) = choose::plan_for(on, split, &trusted)?;
        let spare = (layout.n - layout.k).into();
        let wishes = Wishes {
            only,
            spare,
            ..wishes.clone()
        };
        Ok((layout, wishes))
    };
    for on in [On::Public, On::Mine] {
        // Without a list there is nothing to compare.
        if !wanted(on) || (on == On::Mine && place.on == On::Auto && trusted.is_empty()) {
            continue;
        }
        quotes.push(match plan(on) {
            Ok((layout, wishes)) => choose::on_nodes(state, on, parcel.len, layout, &wishes).await,
            Err(e) => Quote {
                on,
                cost: Err(e),
                note: String::new(),
            },
        });
    }

    let Some(best) = choose::suggest(&quotes) else {
        choose::print(&quotes, None);
        bail!("there is nowhere to store this");
    };
    let (on, cost) = (
        best.on,
        *best.cost.as_ref().expect("suggestions have a price"),
    );
    let (layout, wishes) = match on {
        On::Chain => (Layout { k: 1, n: 1 }, wishes),
        on => plan(on)?,
    };
    let choice = Choice {
        on,
        cost,
        layout,
        wishes,
        capsule,
    };
    Ok((choice, quotes))
}

/// Encrypts and stores a parcel.
async fn store(
    state: &mut State,
    parcel: &mut Parcel<'_>,
    place: &PlaceArgs,
    terms: &Terms,
) -> Result<(On, Object)> {
    let (choice, quotes) = decide(state, parcel, place, terms).await?;
    if place.on == On::Auto {
        choose::print(&quotes, Some(choice.on));
    }
    if choice.on != On::Chain {
        let object = store_on_nodes(state, parcel, choice.layout, choice.wishes).await?;
        return Ok((choice.on, object));
    }
    // Shards have a price per epoch to agree to. This is the same for rent, as a
    // slip here could be expensive.
    let limit = parse_amount(&place.max_cost)?;
    ensure!(
        choice.cost <= limit,
        "keeping this on chain costs about {} XLM. Repeat with --max-cost {} if you want that",
        format_amount(choice.cost),
        choice.cost.div_euclid(10_000_000) + 1
    );
    let (key, capsule) = choice
        .capsule
        .context("this is too large for the ledger, try --on public")?;
    let contract = state.shelf()?;
    let ledgers = choose::ledgers(state, choice.wishes.epochs).await?;
    let id = transfer::store_capsule(state, contract, capsule, ledgers, place.temporary).await?;
    let object = Object {
        key,
        len: parcel.len,
        home: Home::Ledger { contract, id },
    };
    Ok((On::Chain, object))
}

async fn store_on_nodes(
    state: &mut State,
    parcel: &mut Parcel<'_>,
    layout: Layout,
    wishes: Wishes,
) -> Result<Object> {
    let dir = state.workdir()?;
    let files: Vec<PathBuf> = (0..layout.n)
        .map(|i| dir.path().join(format!("out-{i}")))
        .collect();
    let key = ObjectKey::random();
    parcel.input.rewind()?;
    let encoded = tokio::task::block_in_place(|| {
        let mut outputs = files
            .iter()
            .map(|f| Ok(BufWriter::new(File::create(f)?)))
            .collect::<Result<Vec<_>>>()?;
        Ok::<_, anyhow::Error>(codec::encode(
            &mut parcel.input,
            &key,
            layout,
            &mut outputs,
        )?)
    })?;
    let shards: Vec<Shard> = files
        .into_iter()
        .zip(encoded.shards)
        .map(|(file, info)| Shard { file, info })
        .collect();
    let deals = transfer::place(state, &shards, &wishes, &HashSet::new()).await?;
    Ok(Object {
        key,
        len: encoded.len,
        home: Home::Nodes { layout, deals },
    })
}

/// Packs local files into one temporary file, so that it can be read twice: once
/// to find out what it costs and once to store it.
fn pack_up(state: &State, args: &Put) -> Result<(tempfile::TempDir, File, Packer)> {
    let inputs = pack::collect(&args.files, &args.to)?;
    ensure!(!inputs.is_empty(), "there are no files to store");
    let dir = state.workdir()?;
    let mut packer = Packer::new(inputs);
    let mut packed = tempfile::tempfile_in(dir.path())?;
    tokio::task::block_in_place(|| std::io::copy(&mut packer, &mut packed))?;
    Ok((dir, packed, packer))
}

/// The table for inside a capsule. Whoever gets a link sees it, so it does not say
/// where the owner keeps the files.
fn public_names(files: &[(String, index::File)], prefix: &str) -> Vec<(String, index::File)> {
    let prefix = prefix.trim_matches('/');
    files
        .iter()
        .map(|(path, file)| {
            let name = path
                .strip_prefix(prefix)
                .map_or(path.as_str(), |rest| rest.trim_start_matches('/'));
            (name.to_owned(), file.clone())
        })
        .collect()
}

pub async fn quote(state: &State, args: Put) -> Result<()> {
    let (_dir, mut packed, packer) = pack_up(state, &args)?;
    let len = packed.seek(SeekFrom::End(0))?;
    let mut parcel = Parcel {
        input: &mut packed,
        len,
        files: public_names(&packer.entries, &args.to),
    };
    let (choice, quotes) = decide(state, &mut parcel, &args.place, &args.terms).await?;
    let ledgers = choose::ledgers(state, args.terms.epochs).await?;
    print!("{} files, {len} bytes", packer.entries.len());
    if let Some((_, capsule)) = &choice.capsule {
        print!(", {} on chain", capsule.size());
    }
    println!(
        ", for {} epochs (about {} days)",
        args.terms.epochs,
        choose::days(ledgers)
    );
    choose::print(&quotes, Some(choice.on));
    if let (Some((_, capsule)), false) = (&choice.capsule, args.place.temporary) {
        let short = choose::on_chain(state, capsule.size(), ledgers, true).await;
        if let Ok(cost) = short.cost {
            println!(
                "With --temporary, on chain is {} XLM, but the file is deleted at the end.",
                choose::round(cost)
            );
        }
    }
    Ok(())
}

pub async fn put(state: &mut State, args: Put) -> Result<()> {
    let (_dir, mut packed, packer) = pack_up(state, &args)?;
    let len = packed.seek(SeekFrom::End(0))?;
    let mut parcel = Parcel {
        input: &mut packed,
        len,
        files: public_names(&packer.entries, &args.to),
    };
    let (on, object) = store(state, &mut parcel, &args.place, &args.terms).await?;
    let count = packer.entries.len();
    let home = object.home.clone();
    let id = state.index.insert(object, packer.entries)?;
    if on == On::Mine {
        state.index.own.insert(id);
    }
    state.dirty = true;
    state.save()?;
    match home {
        Home::Nodes { layout, .. } => println!(
            "stored {count} files ({len} bytes) in {} shards, any {} of which are enough",
            layout.n, layout.k
        ),
        Home::Ledger { contract, id } => println!(
            "stored {count} files ({len} bytes) on chain\n  contract {}\n  file     {}",
            contract_text(&contract),
            hex::encode(id)
        ),
    }
    println!("run `sfs push` to back up the file index");
    Ok(())
}

pub fn ls(state: &State, path: &str) -> Result<()> {
    for (path, file) in state.index.under(path) {
        println!("{:>12}  {path}", file.len);
    }
    Ok(())
}

pub async fn get(state: &State, path: &str, dest: &Path, force: bool) -> Result<()> {
    restore(state, &state.index, path, dest, force).await
}

pub fn share(state: &State, path: &str) -> Result<()> {
    let link = Link::new(
        link::network(&state.config.passphrase),
        state.chain.contract(),
        state.index.share(path)?,
    );
    println!("{link}");
    for item in &link.items {
        if let Item::Ledger { contract, id, key } = item {
            eprintln!("\ncontract  {}", contract_text(contract));
            eprintln!("file      {}", hex::encode(id));
            eprintln!("key       {}", hex::encode(key.0));
        }
    }
    eprintln!("\nanyone with this link can read these files, for as long as they are stored");
    Ok(())
}

pub async fn fetch(state: &State, link: &str, dest: &Path, force: bool) -> Result<()> {
    let link = match Link::parse(link)? {
        Parsed::Link(link) => link,
        Parsed::V1(index) => return restore(state, &index, "", dest, force).await,
    };
    ensure!(
        link.network == link::network(&state.config.passphrase),
        "this link is for another Stellar network"
    );
    for item in link.items {
        match item {
            Item::Ledger { contract, id, key } => {
                let contents = transfer::fetch_capsule(state, contract, &id, &key).await?;
                let names = contents.files.iter().map(|(p, f)| (p.as_str(), f));
                let files = pack::plan(names, "", dest, force)?;
                let dir = state.workdir()?;
                let mut object = tempfile::tempfile_in(dir.path())?;
                object.write_all(&contents.data)?;
                pack::unpack(&mut object, &files)?;
                println!("restored {} files", files.len());
            }
            Item::Nodes {
                contract,
                object,
                files,
            } => {
                ensure!(
                    contract == state.chain.contract(),
                    "this link is for the contract {}",
                    contract_text(&contract)
                );
                let index = Index::from_shared(vec![(object, files)])?;
                restore(state, &index, "", dest, force).await?;
            }
        }
    }
    Ok(())
}

async fn restore(state: &State, index: &Index, path: &str, dest: &Path, force: bool) -> Result<()> {
    let files = pack::plan(index.under(path), path, dest, force)?;
    ensure!(!files.is_empty(), "{path} is not stored");
    let count = files.len();
    let mut by_object: BTreeMap<u64, Vec<_>> = BTreeMap::new();
    for (target, entry) in files {
        by_object
            .entry(entry.object)
            .or_default()
            .push((target, entry));
    }
    for (id, files) in by_object {
        let dir = state.workdir()?;
        let mut object = transfer::fetch_object(state, &index.objects[&id], dir.path()).await?;
        tokio::task::block_in_place(|| pack::unpack(&mut object, &files))?;
    }
    println!("restored {count} files");
    Ok(())
}

pub fn rm(state: &mut State, path: &str) -> Result<()> {
    let count = state.index.remove(path);
    ensure!(count > 0, "{path} is not stored");
    state.dirty = true;
    state.save()?;
    println!("forgot {count} files");
    Ok(())
}

struct Health {
    deal: Deal,
    good: bool,
}

/// Looks at each shard of an object. A shard is good while its deal is running
/// and the provider hands it out.
async fn inspect(state: &State, deals: &[u64]) -> Result<Vec<Health>> {
    let http = &transfer::http()?;
    let epoch = state.chain.epoch().await?;
    let checks = deals.iter().map(|id| async move {
        let deal = state.chain.deal(*id).await?;
        let good = deal.status == Status::Active
            && epoch < deal.end()
            && !failing(&deal, epoch)
            && transfer::available(state, http, &deal).await;
        Ok(Health { deal, good })
    });
    futures::future::join_all(checks)
        .await
        .into_iter()
        .collect()
}

pub async fn status(state: &State) -> Result<()> {
    println!("epoch {}", state.chain.epoch().await?);
    for (id, object) in &state.index.objects {
        let files = state.index.files.values().filter(|f| f.object == *id);
        let name = format!("object {id}: {} files, {} bytes", files.count(), object.len);
        report(state, &name, object, "run `sfs repair`").await?;
    }
    match published(state).await? {
        Some((version, object)) => {
            let name = format!("published index, version {version}");
            report(state, &name, &object, "run `sfs push`").await?;
        }
        None => println!("\nno index is published, run `sfs push`"),
    }
    Ok(())
}

async fn report(state: &State, name: &str, object: &Object, remedy: &str) -> Result<()> {
    let (layout, deals) = match &object.home {
        Home::Nodes { layout, deals } => (layout, deals),
        Home::Ledger { contract, id } => {
            let left = transfer::capsule_left(state, *contract, id).await?;
            let verdict = match left {
                Some((left, false)) => format!("rent is paid for {} more days", choose::days(left)),
                Some((left, true)) => {
                    format!("DELETED in {} days, unless renewed", choose::days(left))
                }
                None => {
                    "ASLEEP, its rent has run out. `sfs renew` wakes it, unless it was temporary"
                        .into()
                }
            };
            println!("\n{name}\n  on chain: {verdict}");
            return Ok(());
        }
    };
    let shards = inspect(state, deals).await?;
    let good = shards.iter().filter(|s| s.good).count();
    let need = layout.k as usize;
    let verdict = match good {
        g if g == shards.len() => "healthy".into(),
        g if g >= need => format!("degraded, {remedy}"),
        _ => "NOT ENOUGH GOOD SHARDS".into(),
    };
    println!(
        "\n{name}\n  {verdict}: {good} of {} shards good, {need} needed",
        shards.len()
    );
    for (i, s) in shards.iter().enumerate() {
        let d = &s.deal;
        println!(
            "  {i}  {}  {:?}, proven {}/{}, ends at epoch {}, {}",
            if s.good { "ok " } else { "BAD" },
            d.status,
            d.proven,
            d.terms.epochs,
            d.end(),
            d.provider,
        );
    }
    Ok(())
}

/// The index object that the on-chain pointer leads to.
async fn published(state: &State) -> Result<Option<(u32, Object)>> {
    let Some(head) = state.chain.head(&state.chain.address()).await? else {
        return Ok(None);
    };
    let opened = HeadKey::derive(&state.account.seed()).open(&head.data)?;
    Ok(Some((head.version, Object::from_head(&opened)?)))
}

/// Notes that shard `at` of an object now has a new deal.
fn set_deal(index: &mut Index, object: u64, at: usize, deal: u64) {
    let object = index.objects.get_mut(&object).expect("the object exists");
    if let Home::Nodes { deals, .. } = &mut object.home {
        deals[at] = deal;
    }
}

pub async fn repair(state: &mut State, terms: &Terms) -> Result<()> {
    let mut repaired = 0;
    let mut failed = 0;
    for id in state.index.objects.keys().copied().collect::<Vec<_>>() {
        match repair_object(state, id, terms).await {
            Ok(0) => {}
            Ok(count) => {
                println!("object {id}: replaced {count} shards");
                repaired += 1;
            }
            // The others can still be saved.
            Err(e) => {
                eprintln!("cannot repair object {id}: {e:#}");
                failed += 1;
            }
        }
    }
    if repaired > 0 {
        println!("run `sfs push` to back up the file index");
        println!("run `sfs reclaim` once the old deals have failed, to be compensated");
    }
    ensure!(failed == 0, "{failed} objects still need repair");
    if repaired == 0 {
        println!("everything is healthy");
    }
    Ok(())
}

/// Replaces the lost shards of one object and returns how many there were.
async fn repair_object(state: &mut State, id: u64, terms: &Terms) -> Result<usize> {
    let object = state.index.objects[&id].clone();
    // On the ledger, every validator has a copy. There is nothing to repair.
    let Home::Nodes { layout, deals } = object.home else {
        return Ok(0);
    };
    // What was meant for one's own providers does not go to strangers.
    let own = state.index.own.contains(&id);
    let wishes = Wishes {
        spare: (layout.n - layout.k).into(),
        only: own.then(|| state.trusted()).transpose()?,
        ..terms.wishes()?
    };
    let shards = inspect(state, &deals).await?;
    let bad: Vec<usize> = (0..shards.len()).filter(|i| !shards[*i].good).collect();
    if bad.is_empty() {
        return Ok(0);
    }
    let dir = state.workdir()?;
    let sources = transfer::fetch(state, &deals, layout.k.into(), dir.path()).await?;
    let files: Vec<PathBuf> = bad
        .iter()
        .map(|i| dir.path().join(format!("out-{i}")))
        .collect();
    let infos = tokio::task::block_in_place(|| {
        let mut targets = bad
            .iter()
            .zip(&files)
            .map(|(i, f)| Ok((*i, BufWriter::new(File::create(f)?))))
            .collect::<Result<Vec<_>>>()?;
        Ok::<_, anyhow::Error>(codec::rebuild(sources, layout, object.len, &mut targets)?)
    })?;
    for (i, info) in bad.iter().zip(&infos) {
        let expected = shards[*i].deal.terms.root;
        ensure!(info.root == expected, "shard {i} was not rebuilt correctly");
    }
    let new: Vec<Shard> = files
        .into_iter()
        .zip(infos)
        .map(|(file, info)| Shard { file, info })
        .collect();
    // A provider with two shards of one object is a shared point of failure.
    let avoid = shards.iter().map(|s| s.deal.provider.clone()).collect();
    let new = transfer::place(state, &new, &wishes, &avoid)
        .await
        .with_context(|| match own {
            true => "it may only go to your own providers. Add another with `sfs trust`",
            false => "no new home for what was lost",
        })?;
    for (i, deal) in bad.iter().zip(&new) {
        set_deal(&mut state.index, id, *i, *deal);
    }
    state.dirty = true;
    state.save()?;
    Ok(bad.len())
}

pub async fn renew(state: &mut State, within: u32, terms: &Terms) -> Result<()> {
    let wishes = terms.wishes()?;
    let epoch = state.chain.epoch().await?;
    let mut renewed = 0;
    let mut refused = 0;
    let mut kept = 0;
    for id in state.index.objects.keys().copied().collect::<Vec<_>>() {
        let object = state.index.objects[&id].clone();
        let mine = match object.home {
            Home::Nodes { deals, .. } => deals,
            Home::Ledger { contract, id } => {
                let soon = choose::ledgers(state, within).await?;
                let left = transfer::capsule_left(state, contract, &id).await?;
                if left.is_none_or(|(left, _)| left <= soon) {
                    let ledgers = choose::ledgers(state, wishes.epochs).await?;
                    transfer::keep_capsule(state, contract, &id, ledgers).await?;
                    kept += 1;
                }
                continue;
            }
        };
        let mut positions = Vec::new();
        let mut deals = Vec::new();
        for (i, deal) in mine.iter().enumerate() {
            let deal = state.chain.deal(*deal).await?;
            if deal.status == Status::Active && deal.end() <= epoch.saturating_add(within) {
                positions.push(i);
                deals.push(deal);
            }
        }
        if deals.is_empty() {
            continue;
        }
        let new = transfer::extend(state, &deals, &wishes).await?;
        for (i, deal) in positions.into_iter().zip(&new) {
            match deal {
                Some(deal) => set_deal(&mut state.index, id, i, *deal),
                None => refused += 1,
            }
        }
        let new: Vec<u64> = new.into_iter().flatten().collect();
        renewed += new.len();
        state.dirty |= !new.is_empty();
        state.save()?;
    }
    println!("renewed {renewed} deals");
    if kept > 0 {
        println!("paid rent for {kept} objects on chain");
    }
    if refused > 0 {
        println!("{refused} providers did not renew, run `sfs repair` once those deals have ended");
    }
    Ok(())
}

pub async fn push(state: &mut State, force: bool, place: &PlaceArgs, terms: &Terms) -> Result<()> {
    ensure!(
        !place.temporary,
        "the index is what finds all other files, so it cannot be temporary"
    );
    let me = state.chain.address();
    let version = state.chain.head(&me).await?.map_or(0, |h| h.version);
    if version != state.head_version && !force {
        bail!(
            "another machine has published a newer index. Use `sfs pull` to load it, or --force to replace it"
        );
    }
    let bytes = state.index.to_bytes();
    let file = index::File {
        object: 0,
        offset: 0,
        len: bytes.len() as u64,
        executable: false,
    };
    let mut parcel = Parcel {
        len: file.len,
        files: vec![("index".into(), file)],
        input: &mut std::io::Cursor::new(bytes),
    };
    let (_, object) = store(state, &mut parcel, place, terms).await?;
    let sealed = HeadKey::derive(&state.account.seed()).seal(&object.to_head());
    state.head_version = state.chain.set_head(version, sealed).await?;
    state.dirty = false;
    state.save()?;
    println!("published index version {}", state.head_version);
    Ok(())
}

pub async fn pull(state: &mut State, force: bool) -> Result<()> {
    if state.dirty && !force {
        bail!("there are unpublished local changes. Use --force to discard them");
    }
    let (version, object) = published(state)
        .await?
        .context("this account has not published an index")?;
    let dir = state.workdir()?;
    let mut file = transfer::fetch_object(state, &object, dir.path()).await?;
    let mut bytes = Vec::new();
    file.rewind()?;
    file.read_to_end(&mut bytes)?;
    state.index = Index::from_bytes(&bytes)?;
    state.head_version = version;
    state.dirty = false;
    state.save()?;
    println!(
        "loaded index version {version} with {} files",
        state.index.files.len()
    );
    Ok(())
}

/// Whether the published index has lost pieces or ends soon.
async fn index_at_risk(state: &State, within: u32) -> Result<bool> {
    let Some((_, object)) = published(state).await? else {
        return Ok(!state.index.files.is_empty());
    };
    match object.home {
        Home::Nodes { deals, .. } => {
            let soon = state.chain.epoch().await?.saturating_add(within);
            let shards = inspect(state, &deals).await?;
            Ok(shards.iter().any(|s| !s.good || s.deal.end() <= soon))
        }
        Home::Ledger { contract, id } => {
            let soon = choose::ledgers(state, within).await?;
            let left = transfer::capsule_left(state, contract, &id).await?;
            Ok(left.is_none_or(|(left, _)| left <= soon))
        }
    }
}

/// One round of looking after everything: replaces what was lost, extends what is
/// about to end, publishes the result and collects what is owed. A problem with
/// one step does not keep the others from being tried.
pub async fn tend(state: &mut State, within: u32, place: &PlaceArgs, terms: &Terms) {
    let note = |step: &str, result: Result<()>| {
        if let Err(e) = result {
            eprintln!("cannot {step}: {e:#}");
        }
    };
    note("repair", repair(state, terms).await);
    note("renew", renew(state, within, terms).await);
    // Without the index, the key alone brings nothing back.
    let publish = state.dirty
        || index_at_risk(state, within).await.unwrap_or_else(|e| {
            eprintln!("cannot check the published index: {e:#}");
            false
        });
    if publish {
        note("publish the index", push(state, false, place, terms).await);
    }
    note("collect refunds", reclaim(state).await);
}

/// Goes through all deals this machine ever made and closes what can be closed.
/// Providers normally do that themselves, but not one that has disappeared.
pub async fn reclaim(state: &mut State) -> Result<()> {
    let epoch = state.chain.epoch().await?;
    for id in state.deals.clone() {
        let deal = match state.chain.deal(id).await {
            Ok(deal) => deal,
            // The transaction that would have created it never went through.
            Err(e) if e.is(ContractError::DealNotFound) => {
                state.deals.remove(&id);
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        let closed = match deal.status {
            Status::Pending => {
                state.chain.cancel_deal(id).await?;
                true
            }
            Status::Active if epoch >= deal.end() || failing(&deal, epoch) => {
                state.chain.settle(id).await? != Status::Active
            }
            Status::Active => false,
            _ => true,
        };
        if closed {
            state.deals.remove(&id);
            state.save()?;
        }
    }
    state.save()?;
    let balance = state.chain.balance(&state.chain.address()).await?;
    println!("refunds available: {}", format_amount(balance));
    Ok(())
}

/// Whether the deal has missed more epochs than it may.
fn failing(deal: &Deal, epoch: u32) -> bool {
    let over = epoch.clamp(deal.start, deal.end()) - deal.start;
    over.saturating_sub(deal.proven) > deal.terms.max_missed
}

pub async fn withdraw(state: &State, amount: &str) -> Result<()> {
    let left = state.chain.withdraw(parse_amount(amount)?).await?;
    println!("left in the contract: {}", format_amount(left));
    Ok(())
}
