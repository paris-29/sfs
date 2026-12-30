use crate::{
    Init, LayoutArgs, Put, Terms,
    pack::{self, Packer},
    state::{self, Config, State},
    transfer::{self, Shard, Wishes},
};
use anyhow::{Context, Result, bail, ensure};
use sfs_chain::{ContractError, Deal, Status, format_amount, parse_amount};
use sfs_core::{
    codec::{self, Layout},
    index::{Index, Object},
    keys::{HeadKey, ObjectKey},
};
use std::{
    collections::{BTreeMap, HashSet},
    fs::File,
    io::{BufWriter, Read, Seek},
    path::{Path, PathBuf},
};

const LINK: &str = "sfs1:";

impl Terms {
    fn wishes(&self) -> Result<Wishes> {
        ensure!(self.epochs > 0, "--epochs must be at least 1");
        Ok(Wishes {
            epochs: self.epochs,
            max_price: self.max_price.as_deref().map(parse_amount).transpose()?,
            collateral_percent: self.collateral_percent,
            max_missed: self.max_missed,
        })
    }
}

impl LayoutArgs {
    fn layout(self) -> Result<Layout> {
        let n = self
            .data
            .checked_add(self.parity)
            .context("too many shards")?;
        // Beyond this the pointer to the index would not fit on chain.
        ensure!(n <= 80, "at most 80 shards are supported");
        Ok(Layout::new(self.data, n)?)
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
            "{}  {} per shard + {} per MiB, per epoch  {} MiB free  {}",
            h.address,
            format_amount(h.listing.base),
            format_amount(h.listing.price),
            h.free() >> 20,
            h.listing.endpoint
        );
    }
    Ok(())
}

/// Encrypts, splits and uploads `input`.
async fn store(
    state: &mut State,
    input: &mut impl Read,
    layout: Layout,
    wishes: Wishes,
) -> Result<Object> {
    let dir = state.workdir()?;
    let files: Vec<PathBuf> = (0..layout.n)
        .map(|i| dir.path().join(format!("out-{i}")))
        .collect();
    let key = ObjectKey::random();
    let encoded = tokio::task::block_in_place(|| {
        let mut outputs = files
            .iter()
            .map(|f| Ok(BufWriter::new(File::create(f)?)))
            .collect::<Result<Vec<_>>>()?;
        Ok::<_, anyhow::Error>(codec::encode(input, &key, layout, &mut outputs)?)
    })?;
    let shards: Vec<Shard> = files
        .into_iter()
        .zip(encoded.shards)
        .map(|(file, info)| Shard { file, info })
        .collect();
    let deals = transfer::place(state, &shards, wishes, &HashSet::new()).await?;
    Ok(Object {
        key,
        len: encoded.len,
        layout,
        deals,
    })
}

pub async fn put(state: &mut State, args: Put) -> Result<()> {
    let layout = args.layout.layout()?;
    let wishes = args.terms.wishes()?;
    let inputs = pack::collect(&args.files, &args.to)?;
    ensure!(!inputs.is_empty(), "there are no files to store");
    let mut packer = Packer::new(inputs);
    let object = store(state, &mut packer, layout, wishes).await?;
    let (count, len) = (packer.entries.len(), object.len);
    state.index.insert(object, packer.entries)?;
    state.dirty = true;
    state.save()?;
    println!(
        "stored {count} files ({len} bytes) in {} shards, any {} of which are enough",
        layout.n, layout.k
    );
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
    println!("{LINK}{}", hex::encode(state.index.share(path)?));
    eprintln!("anyone with this link can read these files until their deals end");
    Ok(())
}

pub async fn fetch(state: &State, link: &str, dest: &Path, force: bool) -> Result<()> {
    let bytes = link
        .trim()
        .strip_prefix(LINK)
        .and_then(|text| hex::decode(text).ok())
        .context("this is not an SFS link")?;
    restore(state, &Index::from_share(&bytes)?, "", dest, force).await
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
async fn inspect(state: &State, object: &Object) -> Result<Vec<Health>> {
    let http = &transfer::http()?;
    let epoch = state.chain.epoch().await?;
    let checks = object.deals.iter().map(|id| async move {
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
    let shards = inspect(state, object).await?;
    let good = shards.iter().filter(|s| s.good).count();
    let need = object.layout.k as usize;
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

pub async fn repair(state: &mut State, terms: Terms) -> Result<()> {
    let wishes = terms.wishes()?;
    let mut repaired = 0;
    for id in state.index.objects.keys().copied().collect::<Vec<_>>() {
        let object = state.index.objects[&id].clone();
        let shards = inspect(state, &object).await?;
        let bad: Vec<usize> = (0..shards.len()).filter(|i| !shards[*i].good).collect();
        if bad.is_empty() {
            continue;
        }
        let dir = state.workdir()?;
        let sources = transfer::fetch(state, &object, dir.path())
            .await
            .with_context(|| format!("cannot repair object {id}"))?;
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
            Ok::<_, anyhow::Error>(codec::rebuild(
                sources,
                object.layout,
                object.len,
                &mut targets,
            )?)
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
        let deals = transfer::place(state, &new, wishes, &avoid).await?;
        let object = state.index.objects.get_mut(&id).expect("looked up above");
        for (i, deal) in bad.iter().zip(&deals) {
            object.deals[*i] = *deal;
        }
        state.dirty = true;
        state.save()?;
        println!("object {id}: replaced {} shards", bad.len());
        repaired += 1;
    }
    match repaired {
        0 => println!("everything is healthy"),
        _ => {
            println!("run `sfs push` to back up the file index");
            println!("run `sfs reclaim` once the old deals have failed, to be compensated");
        }
    }
    Ok(())
}

pub async fn renew(state: &mut State, within: u32, terms: Terms) -> Result<()> {
    let wishes = terms.wishes()?;
    let epoch = state.chain.epoch().await?;
    let mut renewed = 0;
    let mut refused = 0;
    for id in state.index.objects.keys().copied().collect::<Vec<_>>() {
        let object = state.index.objects[&id].clone();
        let mut positions = Vec::new();
        let mut deals = Vec::new();
        for (i, deal) in object.deals.iter().enumerate() {
            let deal = state.chain.deal(*deal).await?;
            if deal.status == Status::Active && deal.end() <= epoch.saturating_add(within) {
                positions.push(i);
                deals.push(deal);
            }
        }
        if deals.is_empty() {
            continue;
        }
        let new = transfer::extend(state, &deals, wishes).await?;
        let object = state.index.objects.get_mut(&id).expect("looked up above");
        for (i, deal) in positions.into_iter().zip(&new) {
            match deal {
                Some(deal) => object.deals[i] = *deal,
                None => refused += 1,
            }
        }
        let new: Vec<u64> = new.into_iter().flatten().collect();
        renewed += new.len();
        state.dirty |= !new.is_empty();
        state.save()?;
    }
    println!("renewed {renewed} deals");
    if refused > 0 {
        println!("{refused} providers did not renew, run `sfs repair` once those deals have ended");
    }
    Ok(())
}

pub async fn push(state: &mut State, force: bool, layout: LayoutArgs, terms: Terms) -> Result<()> {
    let layout = layout.layout()?;
    let wishes = terms.wishes()?;
    let me = state.chain.address();
    let version = state.chain.head(&me).await?.map_or(0, |h| h.version);
    if version != state.head_version && !force {
        bail!(
            "another machine has published a newer index. Use `sfs pull` to load it, or --force to replace it"
        );
    }
    let bytes = state.index.to_bytes();
    let object = store(state, &mut &bytes[..], layout, wishes).await?;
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
