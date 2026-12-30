//! Moving shards between this machine and providers.

use crate::state::State;
use anyhow::{Context, Result, bail};
use futures::{StreamExt, future::join_all, stream::FuturesUnordered};
use sfs_chain::{Address, Deal, Offer, Provider, Status, Terms};
use sfs_core::{
    codec::{self, ShardInfo},
    index::Object,
    merkle::{CHUNK, Tree},
};
use std::{
    collections::HashSet,
    fs::File,
    io::{BufReader, BufWriter, Write},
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
#[derive(Clone, Copy)]
pub struct Wishes {
    pub epochs: u32,
    /// Highest acceptable price per shard per epoch.
    pub max_price: Option<i128>,
    /// Collateral as a percentage of the payment.
    pub collateral_percent: u32,
    pub max_missed: Option<u32>,
}

#[derive(Clone)]
pub struct Host {
    pub address: Address,
    pub listing: Provider,
}

impl Host {
    pub fn free(&self) -> u64 {
        self.listing.capacity.saturating_sub(self.listing.used)
    }
}

/// A shard waiting for a home.
pub struct Shard {
    pub file: PathBuf,
    pub info: ShardInfo,
}

fn terms(info: ShardInfo, listing: &Provider, wishes: Wishes, epoch: u32) -> Result<Terms> {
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
        let host = Host {
            address: p.address,
            listing: p.provider,
        };
        identity(http, &host.listing.endpoint)
            .await
            .is_some_and(|a| a == host.address.to_string())
            .then_some(host)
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

/// Finds a provider for each shard, makes the deals and uploads the data.
/// Providers in `avoid` already hold a shard of the same object. Returns the
/// deal of each shard.
pub async fn place(
    state: &mut State,
    shards: &[Shard],
    wishes: Wishes,
    avoid: &HashSet<Address>,
) -> Result<Vec<u64>> {
    let http = http()?;
    let size = shards.first().context("nothing to store")?.info.size;
    let mut hosts = hosts(state, &http).await?;
    hosts.retain(|h| {
        h.free() >= size
            && !avoid.contains(&h.address)
            && h.listing
                .quote(size)
                .is_some_and(|price| wishes.max_price.is_none_or(|max| price <= max))
    });
    hosts.sort_by_key(|h| h.listing.quote(size));
    if hosts.len() < shards.len() {
        bail!(
            "{} providers are needed, but only {} are online, have room and fit the price",
            shards.len(),
            hosts.len()
        );
    }
    let mut hosts = hosts.into_iter();
    let mut placed: Vec<Option<u64>> = vec![None; shards.len()];
    loop {
        let open: Vec<usize> = (0..shards.len()).filter(|i| placed[*i].is_none()).collect();
        if open.is_empty() {
            return Ok(placed.into_iter().flatten().collect());
        }
        let batch: Vec<(usize, Host)> = open.into_iter().zip(&mut hosts).collect();
        let missing = placed.iter().filter(|p| p.is_none()).count();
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
pub async fn extend(state: &mut State, deals: &[Deal], wishes: Wishes) -> Result<Vec<Option<u64>>> {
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

fn random_id() -> Result<u64> {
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

/// Fetches enough shards to rebuild `object`, trying the others when some fail.
pub async fn fetch(
    state: &State,
    object: &Object,
    dir: &Path,
) -> Result<Vec<(usize, BufReader<File>)>> {
    let http = &http()?;
    let need = object.layout.k as usize;
    let mut have = Vec::new();
    let mut waiting = object.deals.iter().enumerate();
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
    let sources = fetch(state, object, dir).await?;
    let mut out = tempfile::tempfile_in(dir)?;
    tokio::task::block_in_place(|| {
        codec::decode(
            sources,
            &object.key,
            object.layout,
            object.len,
            BufWriter::new(&mut out),
        )
    })?;
    Ok(out)
}
