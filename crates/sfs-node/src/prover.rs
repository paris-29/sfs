//! Keeps every deal proven, paid and, once over, cleaned up.

use crate::api::Node;
use anyhow::{Context, Result};
use sfs_chain::{ContractError, Status};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

/// Limits for one proof transaction. The network allows about 129 KiB and 200
/// written entries.
const BATCH_BYTES: usize = 100_000;
const BATCH_DEALS: usize = 50;

/// What happened to a deal last time.
enum Seen {
    /// Nothing more to do in this epoch.
    Done(u32),
    /// Went wrong. Try again later.
    Failed(Instant),
}

/// What a deal needs now.
enum Need {
    Nothing,
    Proof,
}

pub struct Prover {
    node: Arc<Node>,
    seen: HashMap<u64, Seen>,
    poll: Duration,
    settle_every: u32,
}

impl Prover {
    pub fn new(node: Arc<Node>, poll: Duration, settle_every: u32) -> Self {
        Self {
            node,
            seen: HashMap::new(),
            poll,
            settle_every,
        }
    }

    pub async fn run(mut self) {
        loop {
            if let Err(e) = self.round().await {
                tracing::warn!("{e:#}");
            }
            tokio::time::sleep(self.poll).await;
        }
    }

    async fn round(&mut self) -> Result<()> {
        let deals = self.node.store.deals()?;
        if deals.is_empty() {
            return Ok(());
        }
        let epoch = self.node.chain.epoch().await?;
        self.seen
            .retain(|id, _| deals.iter().any(|(other, _)| other == id));

        let mut batch = Vec::new();
        let mut bytes = 0;
        for (id, root) in deals {
            match self.seen.get(&id) {
                Some(Seen::Done(e)) if *e == epoch => continue,
                Some(Seen::Failed(at)) if at.elapsed() < self.poll * 10 => continue,
                _ => {}
            }
            // One broken deal must not keep the others from being proven.
            match self.look_after(id, epoch).await {
                Ok(Need::Nothing) => self.done(id, epoch),
                Ok(Need::Proof) => match self.answer(id, &root, epoch).await {
                    Ok(proof) => {
                        bytes += proof.len();
                        batch.push((id, proof));
                    }
                    Err(e) => self.failed(id, epoch, &e.context("cannot prove")),
                },
                Err(e) => self.failed(id, epoch, &e),
            }
            if bytes >= BATCH_BYTES || batch.len() >= BATCH_DEALS {
                self.submit(std::mem::take(&mut batch), epoch).await;
                bytes = 0;
            }
        }
        self.submit(batch, epoch).await;
        Ok(())
    }

    fn done(&mut self, id: u64, epoch: u32) {
        self.seen.insert(id, Seen::Done(epoch));
    }

    fn failed(&mut self, id: u64, epoch: u32, e: &anyhow::Error) {
        tracing::warn!(id, epoch, "{e:#}");
        self.seen.insert(id, Seen::Failed(Instant::now()));
    }

    /// Settles and cleans up where due, and says whether a proof is needed.
    async fn look_after(&self, id: u64, epoch: u32) -> Result<Need> {
        let node = &self.node;
        let deal = node.chain.deal(id).await?;
        match deal.status {
            // An upload is being accepted, or was interrupted.
            Status::Pending if epoch <= deal.terms.accept_by => return Ok(Need::Nothing),
            Status::Active => {}
            _ => {
                tracing::info!(id, status = ?deal.status, "removing data of closed deal");
                node.store.forget(id)?;
                return Ok(Need::Nothing);
            }
        }
        if epoch < deal.start {
            return Ok(Need::Nothing);
        }
        let over = epoch.min(deal.end()) - deal.start;
        let failed = over.saturating_sub(deal.proven) > deal.terms.max_missed;
        if epoch >= deal.end() || failed {
            self.close(id).await?;
            return Ok(Need::Nothing);
        }
        if deal.proven - deal.paid >= self.settle_every {
            node.chain.settle(id).await.context("cannot settle")?;
            tracing::info!(id, "collected earnings");
        }
        Ok(if deal.proven_through > epoch {
            Need::Nothing
        } else {
            Need::Proof
        })
    }

    async fn answer(&self, id: u64, root: &[u8; 32], epoch: u32) -> Result<Vec<u8>> {
        let chain = &self.node.chain;
        if chain.beacon_epoch().await? != Some(epoch) {
            // Whoever comes first pays for the seed. Spread out, so that not
            // every node sends a transaction that turns out to be pointless,
            // and at random, so that the cost is shared.
            let spread = getrandom::u32().unwrap_or(0) % 3000;
            tokio::time::sleep(Duration::from_millis(spread.into())).await;
            if chain.beacon_epoch().await? != Some(epoch) {
                chain.poke().await?;
            }
        }
        let challenge = chain.challenge(id).await?;
        self.node.store.prove(root, &challenge)
    }

    /// Sends proofs together, since a transaction has a fixed cost. If the
    /// contract refuses the batch, sends them one by one to find the culprit.
    async fn submit(&mut self, batch: Vec<(u64, Vec<u8>)>, epoch: u32) {
        if batch.is_empty() {
            return;
        }
        let ids: Vec<u64> = batch.iter().map(|(id, _)| *id).collect();
        match self.node.chain.prove(batch.clone()).await {
            Ok(()) => {
                tracing::info!(?ids, epoch, "proven {} deals", ids.len());
                for id in ids {
                    self.done(id, epoch);
                }
            }
            Err(e) if batch.len() == 1 => {
                if e.is(ContractError::AlreadyProven) {
                    self.done(ids[0], epoch);
                } else {
                    self.failed(
                        ids[0],
                        epoch,
                        &anyhow::Error::from(e).context("cannot prove"),
                    );
                }
            }
            Err(e) => {
                tracing::warn!(epoch, "batch refused, sending proofs one by one: {e}");
                for proof in batch {
                    Box::pin(self.submit(vec![proof], epoch)).await;
                }
            }
        }
    }

    async fn close(&self, id: u64) -> Result<()> {
        match self.node.chain.settle(id).await {
            // The server answered from an older ledger. Try again next time.
            Ok(Status::Active) => anyhow::bail!("the deal is not over yet"),
            Ok(status) => tracing::info!(id, ?status, "deal closed"),
            // The client settled first.
            Err(e) if e.is(ContractError::WrongStatus) => {}
            Err(e) => return Err(e).context("cannot settle"),
        }
        self.node.store.forget(id)
    }
}
