//! HTTP interface.
//!
//! * `PUT /v1/deals/{id}` uploads the shard for an offered deal. The deal on
//!   chain is the authorisation: it names this provider, the exact size and the
//!   Merkle root, and has already been paid for.
//! * `GET /v1/shards/{root}` returns a shard. Shards are encrypted, so this is
//!   open to anyone who knows the root.
//! * `GET /v1/info` identifies the node.

use crate::{policy::Policy, store::Store};
use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, put},
};
use futures::StreamExt;
use sfs_chain::{Client, ContractError, Status};
use std::{sync::Arc, time::Duration};
use tokio::sync::Semaphore;
use tokio_util::io::ReaderStream;

/// An upload that stays silent for this long is dropped.
const STALL: Duration = Duration::from_secs(30);

pub struct Node {
    pub chain: Client,
    pub store: Store,
    pub policy: Policy,
    pub uploads: Semaphore,
}

pub fn router(node: Arc<Node>) -> Router {
    Router::new()
        .route("/v1/info", get(info))
        .route("/v1/deals/{id}", put(upload))
        .route("/v1/shards/{root}", get(download))
        // The deal limits the size of an upload.
        .layer(DefaultBodyLimit::disable())
        .with_state(node)
}

struct Failure(StatusCode, String);

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        (self.0, self.1).into_response()
    }
}

fn refuse(why: impl ToString) -> Failure {
    Failure(StatusCode::BAD_REQUEST, why.to_string())
}

/// Details go to the log, not to the client.
fn internal(e: impl Into<anyhow::Error>) -> Failure {
    tracing::error!("{:#}", e.into());
    Failure(StatusCode::INTERNAL_SERVER_ERROR, "internal error".into())
}

fn chain_error(e: sfs_chain::Error) -> Failure {
    match e {
        sfs_chain::Error::Contract(ContractError::DealNotFound) => {
            Failure(StatusCode::NOT_FOUND, e.to_string())
        }
        sfs_chain::Error::Contract(_) => refuse(e),
        e => {
            tracing::error!("{e}");
            Failure(StatusCode::BAD_GATEWAY, "cannot reach the chain".into())
        }
    }
}

async fn info(State(node): State<Arc<Node>>) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "address": node.chain.address().to_string(),
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn upload(
    State(node): State<Arc<Node>>,
    Path(id): Path<u64>,
    body: Body,
) -> Result<StatusCode, Failure> {
    let _permit = node.uploads.try_acquire().map_err(|_| {
        Failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "too many uploads, try again later".into(),
        )
    })?;
    let deal = node.chain.deal(id).await.map_err(chain_error)?;
    let me = node.chain.address();
    if deal.provider != me {
        return Err(refuse("this deal is with another provider"));
    }
    match deal.status {
        Status::Pending => {
            let epoch = node.chain.epoch().await.map_err(chain_error)?;
            let listing = node.chain.provider(&me).await.map_err(chain_error)?;
            node.policy.check(&deal, &listing, epoch).map_err(refuse)?;
            // The contract checks these two as well, but only after the upload.
            if deal.terms.size > listing.capacity.saturating_sub(listing.used) {
                return Err(refuse("no capacity left"));
            }
            if node.chain.balance(&me).await.map_err(chain_error)? < deal.terms.collateral {
                return Err(refuse("the provider lacks free collateral"));
            }
        }
        // Lets a client restore data that this node has lost.
        Status::Active => {}
        _ => return Err(refuse("this deal is closed")),
    }

    let root = deal.terms.root;
    if !node.store.link(id, &root).map_err(internal)? {
        let mut incoming = node.store.incoming(deal.terms.size).map_err(internal)?;
        let mut stream = body.into_data_stream();
        while let Some(chunk) = tokio::time::timeout(STALL, stream.next())
            .await
            .map_err(|_| refuse("the upload stalled"))?
        {
            incoming.write(&chunk.map_err(refuse)?).map_err(refuse)?;
        }
        let node = node.clone();
        tokio::task::spawn_blocking(move || node.store.commit(id, &root, incoming))
            .await
            .map_err(internal)?
            .map_err(refuse)?;
    }

    if deal.status == Status::Pending {
        match node.chain.accept_deal(id).await {
            Ok(start) => tracing::info!(id, start, size = deal.terms.size, "accepted deal"),
            // Refused for certain, so the data is of no use.
            Err(e @ sfs_chain::Error::Contract(_)) => {
                node.store.forget(id).map_err(internal)?;
                return Err(chain_error(e));
            }
            // Unclear. The prover will find out what became of the deal.
            Err(e) => return Err(chain_error(e)),
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn download(
    State(node): State<Arc<Node>>,
    Path(root): Path<String>,
) -> Result<Response, Failure> {
    let mut hash = [0; 32];
    hex::decode_to_slice(&root, &mut hash).map_err(refuse)?;
    let file = match node.store.read(&hash) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(Failure(StatusCode::NOT_FOUND, "no such shard".into()));
        }
        Err(e) => return Err(internal(e)),
    };
    let len = file.metadata().map_err(internal)?.len();
    let stream = ReaderStream::with_capacity(tokio::fs::File::from_std(file), 64 * 1024);
    let headers = [
        (header::CONTENT_LENGTH, len.to_string()),
        (header::CONTENT_TYPE, "application/octet-stream".into()),
        // Lets websites read shards. Anyone who knows the root can have them
        // anyway, and there is no login that a website could abuse.
        (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*".into()),
    ];
    Ok((headers, Body::from_stream(stream)).into_response())
}
