//! Keeps every deal proven, paid and, once over, cleaned up.

use crate::api::Node;
use anyhow::{Context, Result};
use sfs_chain::{ContractError, Status};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

pub async fn run(node: Arc<Node>, poll: Duration, settle_every: u32) {
    let mut seen = HashMap::new();
    loop {
        if let Err(e) = round(&node, &mut seen, poll * 10, settle_every).await {
            tracing::warn!("{e:#}");
        }
        tokio::time::sleep(poll).await;
    }
}

/// What happened to a deal last time.
enum Seen {
    /// Nothing more to do in this epoch.
    Done(u32),
    /// Went wrong. Try again later.
    Failed(Instant),
}

async fn round(
    node: &Node,
    seen: &mut HashMap<u64, Seen>,
    pause: Duration,
    settle_every: u32,
) -> Result<()> {
    let deals = node.store.deals()?;
    if deals.is_empty() {
        return Ok(());
    }
    let epoch = node.chain.epoch().await?;
    seen.retain(|id, _| deals.iter().any(|(i, _)| i == id));
    for (id, root) in deals {
        match seen.get(&id) {
            Some(Seen::Done(e)) if *e == epoch => continue,
            Some(Seen::Failed(at)) if at.elapsed() < pause => continue,
            _ => {}
        }
        // One broken deal must not keep the others from being proven.
        let outcome = match handle(node, id, &root, epoch, settle_every).await {
            Ok(()) => Seen::Done(epoch),
            Err(e) => {
                tracing::warn!(id, epoch, "{e:#}");
                Seen::Failed(Instant::now())
            }
        };
        seen.insert(id, outcome);
    }
    Ok(())
}

async fn handle(
    node: &Node,
    id: u64,
    root: &[u8; 32],
    epoch: u32,
    settle_every: u32,
) -> Result<()> {
    let deal = node.chain.deal(id).await?;
    match deal.status {
        // An upload is being accepted, or was interrupted.
        Status::Pending if epoch <= deal.terms.accept_by => return Ok(()),
        Status::Pending | Status::Completed | Status::Failed | Status::Cancelled => {
            tracing::info!(id, status = ?deal.status, "removing data of closed deal");
            return node.store.forget(id);
        }
        Status::Active => {}
    }
    if epoch < deal.start {
        return Ok(());
    }
    if epoch >= deal.end() {
        return close(node, id).await;
    }
    if deal.proven_through <= epoch {
        match prove(node, id, root, epoch).await {
            Ok(()) => tracing::info!(id, epoch, "proven"),
            Err(e) => match e.downcast_ref::<sfs_chain::Error>() {
                Some(e) if e.is(ContractError::AlreadyProven) => {}
                Some(e) if e.is(ContractError::DealFailed) => return close(node, id).await,
                _ => return Err(e.context("cannot prove")),
            },
        }
    }
    if deal.proven - deal.paid >= settle_every {
        node.chain.settle(id).await.context("cannot settle")?;
        tracing::info!(id, "collected earnings");
    }
    Ok(())
}

async fn prove(node: &Node, id: u64, root: &[u8; 32], epoch: u32) -> Result<()> {
    if node.chain.beacon_epoch().await? != Some(epoch) {
        // Whoever comes first pays for the seed. Spread out, so that not every
        // node sends a transaction that turns out to be pointless, and at random,
        // so that the cost is shared.
        let spread = getrandom::u32().unwrap_or(0) % 3000;
        tokio::time::sleep(Duration::from_millis(spread.into())).await;
        if node.chain.beacon_epoch().await? != Some(epoch) {
            node.chain.poke().await?;
        }
    }
    let challenge = node.chain.challenge(id).await?;
    let proofs = node.store.prove(root, &challenge)?;
    node.chain.prove(id, proofs).await?;
    Ok(())
}

async fn close(node: &Node, id: u64) -> Result<()> {
    match node.chain.settle(id).await {
        // The server answered from an older ledger. Try again next time.
        Ok(Status::Active) => anyhow::bail!("the deal is not over yet"),
        Ok(status) => tracing::info!(id, ?status, "deal closed"),
        // The client settled first.
        Err(e) if e.is(ContractError::WrongStatus) => {}
        Err(e) => return Err(e).context("cannot settle"),
    }
    node.store.forget(id)
}
