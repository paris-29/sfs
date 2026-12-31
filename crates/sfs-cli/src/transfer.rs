//! Moving data between this machine and wherever it is kept.

use crate::state::State;
use anyhow::{Context, Result, bail};
use futures::{StreamExt, future::join_all, stream::FuturesUnordered};
use sfs_chain::{Address, Deal, Offer, Provider, Status, Terms};
use sfs_core::{
    capsule::{self, Capsule, Contents, Root},
    codec::{self, ShardInfo},
    index::{Home, Object},
    keys::ObjectKey,
    merkle::{CHUNK, Hash, Tree},
};
use std::{
    collections::HashSet,
    fs::File,
    io::{BufReader, BufWriter, Write},
    net::IpAddr,
    path::{Path, PathBuf},
    time::Duration,
};

/// Epochs a provider has to accept an offer.
const ACCEPT_WINDOW: u32 = 2;

pub fn http() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(120))
        // Endpoints are set by strangers. They get no say in where else to go.
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

/// What the owner is willing to agree to.
#[derive(Clone)]
pub struct Wishes {
    pub epochs: u32,
    /// Highest acceptable price per shard per epoch.
    pub max_price: Option<i128>,
    /// Collateral as a percentage of the payment.
    pub collateral_percent: u32,
    pub max_missed: Option<u32>,
    /// Use these providers and no others.
    pub only: Option<Vec<Address>>,
    /// Shards that can be lost, and so the most that providers without a record
    /// may hold as long as there are others.
    pub spare: usize,
}

#[derive(Clone)]
pub struct Host {
    pub address: Address,
    pub listing: Provider,
    /// Roughly whose machine this is, see [`area`].
    pub area: String,
}

impl Host {
    pub fn free(&self) -> u64 {
        self.listing.capacity.saturating_sub(self.listing.used)
    }

    /// Breaking more than one deal in five is not bad luck.
    fn unreliable(&self) -> bool {
        let (kept, failed) = (self.listing.kept, self.listing.failed);
        failed > 1 && failed > kept.saturating_add(failed) / 5
    }
}

/// The part of the internet an endpoint is in. Two nodes of one operator tend to
/// share it, two operators rarely do. This does not prove who owns what, nothing
/// on chain can. It makes it cost more than a few registrations to end up with
/// every shard of an object.
async fn area(endpoint: &str) -> Option<String> {
    let url = reqwest::Url::parse(endpoint).ok()?;
    let host = url.host_str()?.trim_matches(['[', ']']).to_owned();
    let port = url.port_or_known_default()?;
    let look = tokio::net::lookup_host((host.as_str(), port));
    let found = tokio::time::timeout(Duration::from_secs(5), look).await;
    let ip = found.ok()?.ok()?.next()?.ip();
    Some(area_of(ip, port))
}

fn area_of(ip: IpAddr, port: u16) -> String {
    match ip.to_canonical() {
        // Several nodes on one machine only make sense for trying things out.
        ip if ip.is_loopback() => format!("{ip}:{port}"),
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            format!("{a}.{b}.{c}")
        }
        IpAddr::V6(ip) => {
            let [a, b, c, ..] = ip.segments();
            format!("{a:x}:{b:x}:{c:x}")
        }
    }
}

/// A shard waiting for a home.
pub struct Shard {
    pub file: PathBuf,
    pub info: ShardInfo,
}

pub fn terms(info: ShardInfo, listing: &Provider, wishes: &Wishes, epoch: u32) -> Result<Terms> {
    let price = listing
        .quote(info.size)
        .context("the price is out of range")?;
    if wishes.max_price.is_some_and(|max| price > max) {
        bail!("{} asks for more than --max-price", listing.endpoint);
    }
    let collateral = price
        .checked_mul(wishes.epochs.into())
        .and_then(|n| n.checked_mul(wishes.collateral_percent.into()))
        .context("the price is out of range")?
        / 100;
    Ok(Terms {
        root: info.root,
        size: info.size,
        epochs: wishes.epochs,
        price,
        collateral,
        max_missed: wishes
            .max_missed
            .unwrap_or((wishes.epochs / 10).max(1))
            .min(wishes.epochs.saturating_sub(1)),
        accept_by: epoch + ACCEPT_WINDOW,
    })
}

/// Providers that answer, one per endpoint.
pub async fn hosts(state: &State, http: &reqwest::Client) -> Result<Vec<Host>> {
    let listed = state.chain.providers().await?;
    let checks = listed.into_iter().map(|p| async move {
        let endpoint = &p.provider.endpoint;
        let (name, area) = tokio::join!(identity(http, endpoint), area(endpoint));
        (name? == p.address.to_string()).then_some(Host {
            area: area?,
            address: p.address,
            listing: p.provider,
        })
    });
    let mut hosts: Vec<Host> = join_all(checks).await.into_iter().flatten().collect();
    let mut seen = HashSet::new();
    hosts.retain(|h| seen.insert(h.listing.endpoint.clone()));
    Ok(hosts)
}

async fn identity(http: &reqwest::Client, endpoint: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Info {
        address: String,
    }
    let request = http
        .get(format!("{endpoint}/v1/info"))
        .timeout(Duration::from_secs(5));
    let info: Info = request.send().await.ok()?.json().await.ok()?;
    Some(info.address)
}

/// Providers that could take a shard of `size` bytes, best first. Providers in
/// `avoid` already hold a shard of the same object.
pub async fn candidates(
    state: &State,
    size: u64,
    wishes: &Wishes,
    avoid: &HashSet<Address>,
) -> Result<Vec<Host>> {
    let mut hosts = hosts(state, &http()?).await?;
    hosts.retain(|h| fits(h, size, wishes) && !avoid.contains(&h.address));
    hosts.sort_by_key(|h| h.listing.quote(size));
    Ok(hosts)
}

fn fits(host: &Host, size: u64, wishes: &Wishes) -> bool {
    let wanted = match &wishes.only {
        Some(only) => only.contains(&host.address),
        None => !host.unreliable(),
    };
    wanted
        && host.free() >= size
        && host
            .listing
            .quote(size)
            .is_some_and(|price| wishes.max_price.is_none_or(|max| price <= max))
}

/// Picks up to `count` of `hosts`, which come best first, no two in one area.
/// `areas` are taken already and get extended. Providers without a record have to
/// start with the shards that can be spared, unless there is nobody else.
pub fn pick(
    hosts: &[Host],
    count: usize,
    wishes: &Wishes,
    areas: &mut HashSet<String>,
) -> Vec<Host> {
    // One's own machines may well share a network.
    let mine = wishes.only.is_some();
    let mut picked: Vec<Host> = Vec::new();
    let mut newcomers = 0;
    for cautious in [true, false] {
        for host in hosts {
            if picked.len() == count {
                return picked;
            }
            let new = host.listing.kept == 0;
            if picked.iter().any(|p| p.address == host.address)
                || (!mine && areas.contains(&host.area))
                || (!mine && cautious && new && newcomers >= wishes.spare)
            {
                continue;
            }
            newcomers += usize::from(new);
            areas.insert(host.area.clone());
            picked.push(host.clone());
        }
    }
    picked
}

/// Finds a provider for each shard, makes the deals and uploads the data.
/// Providers in `avoid` already hold a shard of the same object. Returns the
/// deal of each shard.
pub async fn place(
    state: &mut State,
    shards: &[Shard],
    wishes: &Wishes,
    avoid: &HashSet<Address>,
) -> Result<Vec<u64>> {
    let http = http()?;
    let size = shards.first().context("nothing to store")?.info.size;
    let mut hosts = candidates(state, size, wishes, avoid).await?;
    let mut areas = HashSet::new();
    for address in avoid {
        let endpoint = state.chain.provider(address).await?.endpoint;
        areas.extend(area(&endpoint).await);
    }
    let found = pick(&hosts, shards.len(), wishes, &mut areas.clone()).len();
    if found < shards.len() {
        bail!(
            "{} providers on separate networks are needed, but only {found} are online, have room and fit the price",
            shards.len(),
        );
    }
    let mut placed: Vec<Option<u64>> = vec![None; shards.len()];
    loop {
        let open: Vec<usize> = (0..shards.len()).filter(|i| placed[*i].is_none()).collect();
        if open.is_empty() {
            return Ok(placed.into_iter().flatten().collect());
        }
        let missing = open.len();
        let picked = pick(&hosts, missing, wishes, &mut areas);
        // Each gets one chance per object.
        hosts.retain(|h| picked.iter().all(|p| p.address != h.address));
        let batch: Vec<(usize, Host)> = open.into_iter().zip(picked).collect();
        if batch.len() < missing {
            bail!("no providers left to try, {missing} shards have no home. Run `sfs reclaim`");
        }

        let epoch = state.chain.epoch().await?;
        let offers = batch
            .iter()
            .map(|(i, host)| {
                Ok(Offer {
                    id: random_id()?,
                    provider: host.address.clone(),
                    terms: terms(shards[*i].info, &host.listing, wishes, epoch)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        // Written down first: if anything goes wrong from here on, `reclaim`
        // can still find the money.
        state.deals.extend(offers.iter().map(|o| o.id));
        state.save()?;
        state
            .chain
            .create_deals(&offers)
            .await
            .context("cannot create deals")?;

        let uploads = batch.iter().zip(&offers).map(|((i, host), offer)| {
            let http = &http;
            async move {
                let result = upload(http, &host.listing.endpoint, offer.id, &shards[*i].file).await;
                (*i, offer.id, host, result)
            }
        });
        for (i, id, host, result) in join_all(uploads).await {
            // The answer can get lost on the way, so the chain decides.
            if result.is_ok() || state.chain.deal(id).await?.status == Status::Active {
                placed[i] = Some(id);
                continue;
            }
            if let Err(e) = result {
                eprintln!("{} did not take a shard: {e:#}", host.listing.endpoint);
            }
            areas.remove(&host.area);
            match state.chain.cancel_deal(id).await {
                Ok(()) => drop(state.deals.remove(&id)),
                // Accepted at the last moment.
                Err(_) if state.chain.deal(id).await?.status == Status::Active => {
                    placed[i] = Some(id);
                }
                Err(e) => return Err(e.into()),
            }
        }
        state.save()?;
    }
}

/// Offers new deals for shards to the providers that already hold them.
/// Returns the new deal for each, or `None` where that did not work out.
pub async fn extend(
    state: &mut State,
    deals: &[Deal],
    wishes: &Wishes,
) -> Result<Vec<Option<u64>>> {
    let http = http()?;
    let epoch = state.chain.epoch().await?;
    let mut endpoints = Vec::new();
    let mut offers = Vec::new();
    for deal in deals {
        let listing = state.chain.provider(&deal.provider).await?;
        let info = ShardInfo {
            root: deal.terms.root,
            size: deal.terms.size,
        };
        offers.push(Offer {
            id: random_id()?,
            provider: deal.provider.clone(),
            terms: terms(info, &listing, wishes, epoch)?,
        });
        endpoints.push(listing.endpoint);
    }
    state.deals.extend(offers.iter().map(|o| o.id));
    state.save()?;
    state.chain.create_deals(&offers).await?;
    let mut out = Vec::new();
    for (endpoint, offer) in endpoints.iter().zip(&offers) {
        // No body: the provider already has the data.
        let result = send(http.put(format!("{endpoint}/v1/deals/{}", offer.id))).await;
        if let Err(e) = &result {
            eprintln!("{endpoint} did not renew: {e:#}");
        }
        let active = state.chain.deal(offer.id).await?.status == Status::Active;
        if !active {
            state.chain.cancel_deal(offer.id).await?;
            state.deals.remove(&offer.id);
        }
        out.push(active.then_some(offer.id));
    }
    state.save()?;
    Ok(out)
}

pub fn random_id() -> Result<u64> {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no randomness: {e}"))?;
    Ok(u64::from_le_bytes(bytes))
}

async fn send(request: reqwest::RequestBuilder) -> Result<reqwest::Response> {
    let response = request.send().await?;
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    let text: String = text.chars().filter(|c| !c.is_control()).take(200).collect();
    bail!("{status}: {text}")
}

async fn upload(http: &reqwest::Client, endpoint: &str, id: u64, file: &Path) -> Result<()> {
    let file = tokio::fs::File::open(file).await?;
    let len = file.metadata().await?.len();
    let stream = tokio_util::io::ReaderStream::with_capacity(file, 64 * 1024);
    let request = http
        .put(format!("{endpoint}/v1/deals/{id}"))
        .header(reqwest::header::CONTENT_LENGTH, len)
        .body(reqwest::Body::wrap_stream(stream));
    send(request).await?;
    Ok(())
}

/// Whether the provider of `deal` still hands out the shard.
pub async fn available(state: &State, http: &reqwest::Client, deal: &Deal) -> bool {
    let Ok(listing) = state.chain.provider(&deal.provider).await else {
        return false;
    };
    let url = format!(
        "{}/v1/shards/{}",
        listing.endpoint,
        hex::encode(deal.terms.root)
    );
    let request = http.head(url).timeout(Duration::from_secs(10));
    send(request).await.is_ok()
}

/// Downloads a shard and checks every byte of it against the deal's root.
async fn download(state: &State, http: &reqwest::Client, deal: &Deal, target: &Path) -> Result<()> {
    let endpoint = state.chain.provider(&deal.provider).await?.endpoint;
    let url = format!("{endpoint}/v1/shards/{}", hex::encode(deal.terms.root));
    let mut stream = send(http.get(url)).await?.bytes_stream();
    let mut out = BufWriter::new(File::create(target)?);
    let mut tree = Tree::default();
    let mut partial = Vec::new();
    let mut left = deal.terms.size;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        left = left
            .checked_sub(chunk.len() as u64)
            .context("the provider sent too much data")?;
        out.write_all(&chunk)?;
        partial.extend_from_slice(&chunk);
        let whole = partial.len() / CHUNK * CHUNK;
        tree.push(&partial[..whole]);
        partial.drain(..whole);
    }
    out.flush()?;
    if left > 0 || tree.root() != Some(deal.terms.root) {
        bail!("{endpoint} sent wrong data");
    }
    Ok(())
}

/// Fetches the shards behind `need` of `deals`, trying the others when some fail.
pub async fn fetch(
    state: &State,
    deals: &[u64],
    need: usize,
    dir: &Path,
) -> Result<Vec<(usize, BufReader<File>)>> {
    let http = &http()?;
    let mut have = Vec::new();
    let mut waiting = deals.iter().enumerate();
    let mut running = FuturesUnordered::new();
    let mut problems = Vec::new();
    loop {
        while have.len() + running.len() < need {
            let Some((i, id)) = waiting.next() else { break };
            let path = dir.join(format!("in-{i}"));
            running.push(async move {
                let result = async {
                    let deal = state.chain.deal(*id).await?;
                    download(state, http, &deal, &path).await?;
                    Ok::<_, anyhow::Error>(BufReader::new(File::open(&path)?))
                };
                (i, result.await)
            });
        }
        match running.next().await {
            Some((i, Ok(reader))) => have.push((i, reader)),
            Some((i, Err(e))) => problems.push(format!("shard {i}: {e:#}")),
            None if have.len() == need => return Ok(have),
            None => bail!(
                "only {} of the {need} shards needed could be fetched\n{}",
                have.len(),
                problems.join("\n")
            ),
        }
    }
}

/// Fetches and decrypts an object into a temporary file.
pub async fn fetch_object(state: &State, object: &Object, dir: &Path) -> Result<File> {
    let mut out = tempfile::tempfile_in(dir)?;
    match &object.home {
        Home::Nodes { layout, deals } => {
            let sources = fetch(state, deals, layout.k.into(), dir).await?;
            tokio::task::block_in_place(|| {
                codec::decode(
                    sources,
                    &object.key,
                    *layout,
                    object.len,
                    BufWriter::new(&mut out),
                )
            })?;
        }
        Home::Ledger { contract, id } => {
            let contents = fetch_capsule(state, *contract, id, &object.key).await?;
            out.write_all(&contents.data)?;
        }
    }
    Ok(out)
}

const ASLEEP: &str = "this file is not on the live ledger. If its rent ran out it is asleep, not lost, and paying rent wakes it: `sfs renew` for your own files. If it was stored with --temporary, it is gone";

/// Stores all parts of a capsule. The root goes last, so that a file which can be
/// found is complete.
pub async fn store_capsule(
    state: &State,
    contract: Hash,
    capsule: Capsule,
    ledgers: u32,
    temporary: bool,
) -> Result<Hash> {
    let id = capsule.id();
    let ledgers = ledgers.min(state.chain.max_ledgers().await?);
    let count = capsule.parts.len();
    for (i, part) in capsule.parts.into_iter().enumerate() {
        let expected = capsule::hash(&part);
        let stored = state
            .chain
            .shelf_put(contract, part, ledgers, temporary)
            .await
            .with_context(|| format!("cannot store part {} of {count}", i + 1))?;
        if stored != expected {
            bail!("the contract filed a part under the wrong id. Is it an SFS contract?");
        }
    }
    Ok(id)
}

/// Fetches and opens a capsule. Reading is free and needs no account.
pub async fn fetch_capsule(
    state: &State,
    contract: Hash,
    id: &Hash,
    key: &ObjectKey,
) -> Result<Contents> {
    let read = |id: Hash| async move {
        let part = state.chain.shelf_read(contract, &id).await?;
        Ok::<_, anyhow::Error>(part.context(ASLEEP)?.data)
    };
    let sealed = match capsule::read_root(&read(*id).await?)? {
        Root::Sealed(sealed) => sealed,
        Root::Pieces(ids) => futures::stream::iter(ids.into_iter().map(read))
            .buffered(4)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<Result<Vec<_>>>()?
            .concat(),
    };
    Ok(capsule::open(&sealed, key)?)
}

/// How many ledgers the rent of a capsule still lasts, and whether it is deleted
/// after that. `None` if it is not there any more.
pub async fn capsule_left(state: &State, contract: Hash, id: &Hash) -> Result<Option<(u32, bool)>> {
    let Some(root) = state.chain.shelf_read(contract, id).await? else {
        return Ok(None);
    };
    let (mut left, temporary) = (root.left, root.temporary);
    if let Root::Pieces(ids) = capsule::read_root(&root.data)? {
        for id in ids {
            let part = state.chain.shelf_read(contract, &id).await?;
            left = left.min(part.map_or(0, |p| p.left));
        }
    }
    Ok((left > 0).then_some((left, temporary)))
}

/// Pays rent for a capsule, waking it up if it is asleep.
pub async fn keep_capsule(state: &State, contract: Hash, id: &Hash, ledgers: u32) -> Result<()> {
    /// The network allows 200 entries per transaction, and fewer to be woken.
    const BATCH: usize = 20;
    let ledgers = ledgers.min(state.chain.max_ledgers().await?);
    // Only a root that is awake can say where the rest is.
    state.chain.shelf_keep(contract, &[*id], ledgers).await?;
    let root = state
        .chain
        .shelf_read(contract, id)
        .await?
        .context(ASLEEP)?;
    if let Root::Pieces(ids) = capsule::read_root(&root.data)? {
        for ids in ids.chunks(BATCH) {
            state.chain.shelf_keep(contract, ids, ledgers).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(i: u8, area: &str, price: i128, kept: u32, failed: u32) -> Host {
        Host {
            address: sfs_chain::Account::from_seed([i; 32]).address(),
            listing: Provider {
                endpoint: String::new(),
                base: price,
                price: 0,
                capacity: 1 << 30,
                used: 0,
                kept,
                failed,
            },
            area: area.into(),
        }
    }

    fn wishes(only: Option<Vec<Address>>) -> Wishes {
        Wishes {
            epochs: 1,
            max_price: Some(100),
            collateral_percent: 100,
            max_missed: None,
            only,
            spare: 2,
        }
    }

    fn prices(picked: &[Host]) -> Vec<i128> {
        picked.iter().map(|h| h.listing.base).collect()
    }

    #[test]
    fn areas_group_neighbours() {
        let area = |ip: &str| area_of(ip.parse().unwrap(), 80);
        assert_eq!(area("8.8.8.8"), area("8.8.8.200"));
        assert_ne!(area("8.8.8.8"), area("8.8.9.8"));
        assert_eq!(area("::ffff:8.8.8.8"), area("8.8.8.1"));
        assert_eq!(area("2001:db8:1:2::1"), area("2001:db8:1:ffff::9"));
        assert_ne!(area("2001:db8:1::1"), area("2001:db8:2::1"));
        let local: IpAddr = "127.0.0.1".parse().unwrap();
        assert_ne!(area_of(local, 1), area_of(local, 2));
    }

    #[test]
    fn no_two_shards_go_to_one_neighbourhood() {
        let hosts = [
            host(1, "a", 1, 9, 0),
            host(2, "a", 2, 9, 0),
            host(3, "b", 3, 9, 0),
            host(4, "c", 4, 9, 0),
        ];
        let mut taken = HashSet::from(["c".to_owned()]);
        let picked = pick(&hosts, 3, &wishes(None), &mut taken);
        assert_eq!(prices(&picked), [1, 3]);
        assert_eq!(taken.len(), 3);
        // With one's own machines, that is the owner's business.
        let own = wishes(Some(vec![]));
        assert_eq!(prices(&pick(&hosts, 3, &own, &mut taken)), [1, 2, 3]);
    }

    #[test]
    fn newcomers_start_with_what_can_be_spared() {
        let mut hosts = vec![
            host(1, "a", 1, 0, 0),
            host(2, "b", 2, 0, 0),
            host(3, "c", 3, 0, 0),
            host(4, "d", 4, 5, 0),
            host(5, "e", 5, 5, 0),
        ];
        let four = |hosts: &[Host]| prices(&pick(hosts, 4, &wishes(None), &mut HashSet::new()));
        assert_eq!(four(&hosts), [1, 2, 4, 5]);
        // A young network has nobody else.
        hosts.truncate(4);
        assert_eq!(four(&hosts), [1, 2, 4, 3]);
    }

    #[test]
    fn providers_that_break_deals_are_dropped() {
        let ok = |kept, failed| fits(&host(1, "a", 1, kept, failed), 1, &wishes(None));
        assert!(ok(0, 0) && ok(0, 1) && ok(20, 4));
        assert!(!ok(0, 2) && !ok(5, 3));
        // Unless they are the ones that were asked for.
        let bad = host(1, "a", 1, 0, 9);
        assert!(fits(&bad, 1, &wishes(Some(vec![bad.address.clone()]))));
        assert!(!fits(
            &host(2, "a", 1, 9, 0),
            1,
            &wishes(Some(vec![bad.address]))
        ));
        assert!(!fits(&host(1, "a", 101, 9, 0), 1, &wishes(None)));
    }
}
