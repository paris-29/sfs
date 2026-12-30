//! Storage provider daemon: takes in shards, serves them, and proves to the
//! contract in every epoch that it still has them.

mod api;
mod policy;
mod prover;
mod store;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use sfs_chain::{Account, Client, ContractError, format_amount, parse_amount};
use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

#[derive(Parser)]
#[command(version, about = "SFS storage provider")]
struct Cli {
    #[command(flatten)]
    network: Network,
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct Network {
    /// Stellar RPC server
    #[arg(
        long,
        env = "SFS_RPC",
        global = true,
        default_value = "https://soroban-testnet.stellar.org"
    )]
    rpc: String,
    /// Network passphrase
    #[arg(
        long,
        env = "SFS_PASSPHRASE",
        global = true,
        default_value = "Test SDF Network ; September 2015"
    )]
    passphrase: String,
    /// SFS contract id (C...)
    #[arg(long, env = "SFS_CONTRACT", global = true, default_value = "")]
    contract: String,
    /// File that holds the provider's Stellar secret key (S...)
    #[arg(
        long,
        env = "SFS_SECRET_FILE",
        global = true,
        default_value = "node.key"
    )]
    secret_file: PathBuf,
}

#[derive(Subcommand)]
enum Command {
    /// Run the node
    Run(Run),
    /// Add to the balance that backs deals as collateral
    Deposit { amount: String },
    /// Take earnings and unused collateral out of the contract
    Withdraw { amount: String },
    /// Show the on-chain listing and balance
    Status,
}

#[derive(Args)]
struct Run {
    /// Where shards are kept
    #[arg(long, env = "SFS_DATA", default_value = "sfs-data")]
    data: PathBuf,
    /// Address to listen on
    #[arg(long, env = "SFS_LISTEN", default_value = "0.0.0.0:7070")]
    listen: SocketAddr,
    /// Public URL under which clients reach this node
    #[arg(long, env = "SFS_ENDPOINT")]
    endpoint: String,
    /// Asking price per deal per epoch, in whole tokens. Should cover the fee of
    /// one proof transaction, which does not depend on the size of the shard
    #[arg(long, env = "SFS_BASE_PRICE", default_value = "0.001")]
    base_price: String,
    /// Asking price per MiB per epoch, on top of the base price
    #[arg(long, env = "SFS_PRICE")]
    price: String,
    /// Space to offer, in MiB
    #[arg(long, env = "SFS_CAPACITY_MIB")]
    capacity_mib: u64,
    /// Refuse deals longer than this many epochs
    #[arg(long, default_value_t = 1000)]
    max_epochs: u32,
    /// Refuse deals that ask for more collateral than this multiple of the payment
    #[arg(long, default_value_t = 2)]
    max_collateral_ratio: u32,
    /// Collect earnings each time this many proven epochs are unpaid
    #[arg(long, default_value_t = 7)]
    settle_every: u32,
    /// Seconds between checks for a new epoch
    #[arg(long, default_value_t = 5)]
    poll_seconds: u64,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let cli = Cli::parse();
    let net = cli.network;
    let secret = std::fs::read_to_string(&net.secret_file)
        .with_context(|| format!("cannot read secret key from {}", net.secret_file.display()))?;
    let account = Account::from_secret(&secret)?;
    let chain = Client::new(&net.rpc, &net.passphrase, &net.contract, account)?;

    match cli.command {
        Command::Run(args) => run(chain, args).await,
        Command::Deposit { amount } => {
            let left = chain.deposit(parse_amount(&amount)?).await?;
            println!("free balance: {}", format_amount(left));
            Ok(())
        }
        Command::Withdraw { amount } => {
            let left = chain.withdraw(parse_amount(&amount)?).await?;
            println!("free balance: {}", format_amount(left));
            Ok(())
        }
        Command::Status => status(&chain).await,
    }
}

async fn status(chain: &Client) -> Result<()> {
    let me = chain.address();
    println!("address       {me}");
    println!("free balance  {}", format_amount(chain.balance(&me).await?));
    match chain.provider(&me).await {
        Ok(p) => {
            println!("endpoint      {}", p.endpoint);
            println!(
                "price         {} per deal + {} per MiB, per epoch",
                format_amount(p.base),
                format_amount(p.price)
            );
            println!("used          {} of {} MiB", p.used >> 20, p.capacity >> 20);
        }
        Err(e) if e.is(ContractError::ProviderNotFound) => println!("not registered"),
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

async fn run(chain: Client, args: Run) -> Result<()> {
    let base = parse_amount(&args.base_price)?;
    let price = parse_amount(&args.price)?;
    let capacity = args
        .capacity_mib
        .checked_mul(sfs_chain::MIB)
        .context("the capacity is too large")?;
    let endpoint = args.endpoint.trim_end_matches('/').to_owned();
    let store = store::Store::open(&args.data)?;
    // Bind first: there is no point in advertising a node that cannot start.
    let listener = tokio::net::TcpListener::bind(args.listen)
        .await
        .with_context(|| format!("cannot listen on {}", args.listen))?;

    let me = chain.address();
    let listed = match chain.provider(&me).await {
        Ok(p) => Some(p),
        Err(e) if e.is(ContractError::ProviderNotFound) => None,
        Err(e) => return Err(e.into()),
    };
    let current = listed.is_some_and(|p| {
        (p.endpoint, p.base, p.price, p.capacity) == (endpoint.clone(), base, price, capacity)
    });
    if !current {
        chain.register(&endpoint, base, price, capacity).await?;
        tracing::info!("updated on-chain listing");
    }
    if chain.balance(&me).await? == 0 {
        tracing::warn!("free balance is 0: run `sfs-node deposit` or deals cannot be accepted");
    }

    let node = Arc::new(api::Node {
        chain,
        store,
        policy: policy::Policy {
            max_epochs: args.max_epochs,
            max_collateral_ratio: args.max_collateral_ratio,
        },
        uploads: tokio::sync::Semaphore::new(8),
    });
    tracing::info!(address = %me, listen = %args.listen, "node is running");

    let prover = prover::Prover::new(
        node.clone(),
        Duration::from_secs(args.poll_seconds.max(1)),
        args.settle_every.max(1),
    )
    .run();
    let server = axum::serve(listener, api::router(node)).with_graceful_shutdown(shutdown());
    tokio::select! {
        r = server => r.context("the HTTP server stopped"),
        () = prover => unreachable!("the prover loops forever"),
    }
}

async fn shutdown() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("signal handlers can be installed");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
    tracing::info!("shutting down");
}
