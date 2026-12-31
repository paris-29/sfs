//! Where to keep things: what each option would cost right now, and which one
//! to suggest.
//!
//! Prices are asked for, not written down here. Rent on the ledger depends on how
//! full the ledger is, and providers set their own prices, so any size limit in
//! the code would be wrong sooner or later.

use crate::{
    state::State,
    transfer::{self, Host, Wishes},
};
use anyhow::{Context, Result, bail, ensure};
use clap::ValueEnum;
use sfs_chain::{Address, Offer, format_amount};
use sfs_core::{
    capsule,
    codec::{Layout, ShardInfo},
};
use std::collections::HashSet;

/// Where the owner wants an object to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum On {
    /// Whatever is suggested
    Auto,
    /// On the ledger itself
    Chain,
    /// With providers from the public list
    Public,
    /// With the providers you trust, see `sfs trust`
    Mine,
}

impl On {
    fn name(self) -> &'static str {
        match self {
            On::Auto => "auto",
            On::Chain => "on chain",
            On::Public => "public providers",
            On::Mine => "my providers",
        }
    }
}

/// What one option costs, or why it is not available.
pub struct Quote {
    pub on: On,
    pub cost: Result<i128>,
    pub note: String,
}

/// The cheapest option wins. If two cost the same, the earlier one does.
pub fn suggest(quotes: &[Quote]) -> Option<&Quote> {
    quotes
        .iter()
        .filter(|q| q.cost.is_ok())
        .min_by_key(|q| *q.cost.as_ref().expect("filtered"))
}

pub fn print(quotes: &[Quote], best: Option<On>) {
    for q in quotes {
        let mark = if Some(q.on) == best { "->" } else { "  " };
        match &q.cost {
            Ok(cost) => println!(
                "{mark} {:<17} {:>12} XLM  {}",
                q.on.name(),
                round(*cost),
                q.note
            ),
            Err(e) => println!("{mark} {:<17} {:>12}      {e:#}", q.on.name(), "-"),
        }
    }
}

/// Four decimals are plenty for comparing.
pub fn round(amount: i128) -> String {
    let step = 1_000;
    format_amount((amount + step / 2) / step * step)
}

/// Ledgers that `epochs` take.
pub async fn ledgers(state: &State, epochs: u32) -> Result<u32> {
    let config = state.chain.config().await?;
    epochs
        .checked_mul(config.epoch_ledgers)
        .context("that is too long")
}

pub fn days(ledgers: u32) -> u32 {
    (u64::from(ledgers) * 5).div_ceil(86_400) as u32
}

/// Price of keeping a sealed capsule of `len` bytes on the ledger.
pub async fn on_chain(state: &State, len: usize, ledgers: u32, temporary: bool) -> Quote {
    let cost = chain_cost(state, len, ledgers, temporary).await;
    let note = match &cost {
        Ok((_, paid)) if *paid < ledgers => {
            format!("rent can be paid {} days ahead, so renew it", days(*paid))
        }
        _ if temporary => "DELETED when the rent ends, unless renewed".into(),
        _ => "sleeps when the rent ends, is not deleted".into(),
    };
    Quote {
        on: On::Chain,
        cost: cost.map(|(cost, _)| cost),
        note,
    }
}

/// Also returns for how many ledgers rent can be paid now. The rest is scaled.
async fn chain_cost(
    state: &State,
    len: usize,
    ledgers: u32,
    temporary: bool,
) -> Result<(i128, u32)> {
    let shelf = state.shelf()?;
    let now = ledgers.min(state.chain.max_ledgers().await?);
    let sizes = capsule::part_sizes(len);
    let distinct: HashSet<usize> = sizes.iter().copied().collect();
    let mut total = 0;
    for size in distinct {
        // New random bytes, as a part that is already stored costs nothing.
        let mut part = vec![0; size];
        getrandom::fill(&mut part).map_err(|e| anyhow::anyhow!("no randomness: {e}"))?;
        let one = state.chain.shelf_quote(shelf, part, now, temporary).await?;
        total += one * sizes.iter().filter(|s| **s == size).count() as i128;
    }
    if now < ledgers {
        total = total * i128::from(ledgers) / i128::from(now);
    }
    Ok((total, now))
}

/// Price of keeping an object of `len` bytes with providers.
pub async fn on_nodes(state: &State, on: On, len: u64, layout: Layout, wishes: &Wishes) -> Quote {
    let cost = async {
        let size = layout.shard_size(len);
        let hosts = transfer::candidates(state, size, wishes, &HashSet::new()).await?;
        let picked = transfer::pick(&hosts, layout.n.into(), wishes, &mut HashSet::new());
        ensure!(
            picked.len() == layout.n as usize,
            "{} are needed on separate networks, {} fit",
            layout.n,
            picked.len()
        );
        node_cost(state, &picked, size, wishes).await
    }
    .await;
    Quote {
        on,
        cost,
        note: format!(
            "{} pieces with {} providers, any {} are enough",
            layout.n, layout.n, layout.k
        ),
    }
}

async fn node_cost(state: &State, hosts: &[Host], size: u64, wishes: &Wishes) -> Result<i128> {
    let epoch = state.chain.epoch().await?;
    let info = ShardInfo {
        root: [0; 32],
        size,
    };
    let mut total = 0i128;
    let mut offers = Vec::new();
    for host in hosts {
        let terms = transfer::terms(info, &host.listing, wishes, epoch)?;
        total += terms.price * i128::from(wishes.epochs);
        offers.push(Offer {
            id: transfer::random_id()?,
            provider: host.address.clone(),
            terms,
        });
    }
    // Fails if the account cannot pay for the deals. The price is still useful.
    Ok(total + state.chain.quote_deals(&offers).await.unwrap_or(0))
}

/// Which providers may be used, and how to split between them.
pub fn plan_for(
    on: On,
    given: (Option<u8>, Option<u8>),
    trusted: &[Address],
) -> Result<(Layout, Option<Vec<Address>>)> {
    let layout = |k: u8, m: u8| -> Result<Layout> {
        let n = k.checked_add(m).context("too many shards")?;
        // Beyond this the pointer to the index would not fit on chain.
        ensure!(n <= 80, "at most 80 shards are supported");
        Ok(Layout::new(k, n)?)
    };
    if on != On::Mine {
        return Ok((layout(given.0.unwrap_or(2), given.1.unwrap_or(2))?, None));
    }
    // A few machines of one's own are treated as copies. Splitting only starts to
    // save space with four.
    let (k, m) = match trusted.len() {
        0 => bail!("none chosen, see `sfs trust`"),
        1..=3 => (1, trusted.len() as u8 - 1),
        _ => (2, 2),
    };
    Ok((
        layout(given.0.unwrap_or(k), given.1.unwrap_or(m))?,
        Some(trusted.to_vec()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quote(on: On, cost: Option<i128>) -> Quote {
        Quote {
            on,
            cost: cost.context("not available"),
            note: String::new(),
        }
    }

    fn best(chain: Option<i128>, public: Option<i128>, mine: Option<i128>) -> Option<On> {
        let quotes = [
            quote(On::Chain, chain),
            quote(On::Public, public),
            quote(On::Mine, mine),
        ];
        suggest(&quotes).map(|q| q.on)
    }

    #[test]
    fn the_cheapest_available_option_is_suggested() {
        assert_eq!(best(Some(1), Some(2), Some(3)), Some(On::Chain));
        assert_eq!(best(Some(5), Some(2), None), Some(On::Public));
        assert_eq!(best(Some(5), Some(2), Some(1)), Some(On::Mine));
        assert_eq!(best(Some(9), None, None), Some(On::Chain));
        assert_eq!(best(None, None, None), None);
        // On the ledger nothing has to be repaired, so it wins a tie.
        assert_eq!(best(Some(2), Some(2), Some(2)), Some(On::Chain));
    }

    #[test]
    fn layouts_follow_the_number_of_trusted_providers() {
        let who = |n: u8| -> Vec<Address> {
            (0..n)
                .map(|i| sfs_chain::Account::from_seed([i; 32]).address())
                .collect()
        };
        let plan = |n| {
            let (l, only) = plan_for(On::Mine, (None, None), &who(n)).unwrap();
            assert_eq!(only.unwrap().len(), n as usize);
            (l.k, l.n)
        };
        assert_eq!([plan(1), plan(2), plan(3)], [(1, 1), (1, 2), (1, 3)]);
        assert_eq!([plan(4), plan(9)], [(2, 4), (2, 4)]);
        assert!(plan_for(On::Mine, (None, None), &[]).is_err());
        let (l, only) = plan_for(On::Public, (Some(3), None), &who(1)).unwrap();
        assert_eq!((l.k, l.n, only.is_none()), (3, 5, true));
        assert!(plan_for(On::Public, (Some(79), Some(2)), &[]).is_err());
    }

    #[test]
    fn days_round_up() {
        assert_eq!([days(1), days(17_280), days(17_281)], [1, 1, 2]);
    }
}
