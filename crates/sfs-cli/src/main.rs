//! Command line client for SFS.

mod choose;
mod commands;
mod pack;
mod state;
mod transfer;

use anyhow::Result;
use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "sfs",
    version,
    about = "Encrypted, provable file storage on Stellar"
)]
struct Cli {
    /// Directory with configuration, key and index [default: ~/.config/sfs]
    #[arg(long, env = "SFS_HOME", global = true)]
    home: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Set up this machine
    Init(Init),
    /// Show address, balances and unpublished changes
    Account,
    /// List storage providers that are online
    Providers,
    /// Show or change the providers you trust, for `--on mine`
    Trust {
        /// Stellar address of a provider
        address: Option<String>,
        /// Take it off the list
        #[arg(long, requires = "address")]
        remove: bool,
    },
    /// Show what storing files would cost in each place, without storing them
    Quote(Put),
    /// Store files and directories
    Put(Put),
    /// List stored files
    Ls {
        #[arg(default_value = "")]
        path: String,
    },
    /// Restore a file or directory
    Get {
        path: String,
        /// Directory to restore into
        #[arg(default_value = ".")]
        dest: PathBuf,
        /// Replace existing files
        #[arg(long)]
        force: bool,
    },
    /// Print a link with which anyone can read a file or directory
    Share { path: String },
    /// Restore files from a link
    Fetch {
        link: String,
        /// Directory to restore into
        #[arg(default_value = ".")]
        dest: PathBuf,
        /// Replace existing files
        #[arg(long)]
        force: bool,
    },
    /// Forget files. Deals run until they end, as they are already paid for
    Rm { path: String },
    /// Check every shard on chain and with its provider
    Status,
    /// Replace lost shards
    Repair(Terms),
    /// Make new deals for objects whose deals are about to end
    Renew {
        /// Renew what ends within this many epochs
        #[arg(long, default_value_t = 3)]
        within: u32,
        #[command(flatten)]
        terms: Terms,
    },
    /// Publish the file index, so that it can be restored from the key alone
    Push {
        /// Replace an index published from another machine
        #[arg(long)]
        force: bool,
        #[command(flatten)]
        place: PlaceArgs,
        #[command(flatten)]
        terms: Terms,
    },
    /// Load the published file index
    Pull {
        /// Discard local changes
        #[arg(long)]
        force: bool,
    },
    /// Keep looking after your files: repair, renew, push and reclaim, again and
    /// again
    Tend {
        /// Minutes between rounds
        #[arg(long, default_value_t = 60)]
        every: u64,
        /// Do one round and stop
        #[arg(long)]
        once: bool,
        /// Renew what ends within this many epochs
        #[arg(long, default_value_t = 3)]
        within: u32,
        #[command(flatten)]
        place: PlaceArgs,
        #[command(flatten)]
        terms: Terms,
    },
    /// Close deals that failed, ended or led nowhere, and collect refunds
    Reclaim,
    /// Take refunds out of the contract
    Withdraw { amount: String },
}

#[derive(Args)]
pub struct Init {
    /// SFS contract id (C...)
    #[arg(long, env = "SFS_CONTRACT")]
    contract: String,
    /// Id of the contract for files on chain (C...)
    #[arg(long, env = "SFS_SHELF")]
    shelf: Option<String>,
    #[arg(
        long,
        env = "SFS_RPC",
        default_value = "https://soroban-testnet.stellar.org"
    )]
    rpc: String,
    #[arg(
        long,
        env = "SFS_PASSPHRASE",
        default_value = "Test SDF Network ; September 2015"
    )]
    passphrase: String,
    /// Use the secret key in this file instead of creating one
    #[arg(long)]
    secret_file: Option<PathBuf>,
}

#[derive(Args)]
pub struct Put {
    #[arg(required = true)]
    files: Vec<PathBuf>,
    /// Directory to store them under
    #[arg(long, default_value = "")]
    to: String,
    #[command(flatten)]
    place: PlaceArgs,
    #[command(flatten)]
    terms: Terms,
}

#[derive(Args)]
pub struct PlaceArgs {
    /// Where to keep it
    #[arg(long, value_enum, default_value_t = choose::On::Auto)]
    on: choose::On,
    /// Most to pay for keeping it on chain, in XLM
    #[arg(long, default_value = "5")]
    max_cost: String,
    /// On chain, pay for the time asked for and nothing more. Costs half the rent or
    /// less, but the file is deleted at the end, not just put to sleep
    #[arg(long)]
    temporary: bool,
    /// Shards needed to restore the data [default: 2]
    #[arg(long)]
    data: Option<u8>,
    /// Shards that may be lost [default: 2]
    #[arg(long)]
    parity: Option<u8>,
}

#[derive(Args)]
pub struct Terms {
    /// How long to store, in epochs
    #[arg(long, default_value_t = 30)]
    epochs: u32,
    /// Highest price to pay per shard per epoch
    #[arg(long)]
    max_price: Option<String>,
    /// Collateral as a percentage of the payment
    #[arg(long, default_value_t = 100)]
    collateral_percent: u32,
    /// Missed epochs before a deal fails [default: a tenth of the epochs]
    #[arg(long)]
    max_missed: Option<u32>,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "error".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let home = state::home(cli.home)?;
    if let Command::Init(args) = cli.command {
        return commands::init(&home, args);
    }
    if let Command::Tend {
        every,
        once,
        within,
        place,
        terms,
    } = cli.command
    {
        loop {
            // Opened anew each time, so that other commands can run in between.
            match state::State::open(home.clone()) {
                Ok(mut state) => commands::tend(&mut state, within, &place, &terms).await,
                Err(e) if once => return Err(e),
                Err(e) => eprintln!("{e:#}"),
            }
            if once {
                return Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_secs(every.max(1) * 60)).await;
        }
    }
    let mut state = state::State::open(home)?;
    let s = &mut state;
    match cli.command {
        Command::Init(_) | Command::Tend { .. } => unreachable!("handled above"),
        Command::Account => commands::account(s).await,
        Command::Providers => commands::providers(s).await,
        Command::Trust { address, remove } => commands::trust(s, address, remove).await,
        Command::Quote(args) => commands::quote(s, args).await,
        Command::Put(args) => commands::put(s, args).await,
        Command::Ls { path } => commands::ls(s, &path),
        Command::Get { path, dest, force } => commands::get(s, &path, &dest, force).await,
        Command::Share { path } => commands::share(s, &path),
        Command::Fetch { link, dest, force } => commands::fetch(s, &link, &dest, force).await,
        Command::Rm { path } => commands::rm(s, &path),
        Command::Status => commands::status(s).await,
        Command::Repair(terms) => commands::repair(s, &terms).await,
        Command::Renew { within, terms } => commands::renew(s, within, &terms).await,
        Command::Push {
            force,
            place,
            terms,
        } => commands::push(s, force, &place, &terms).await,
        Command::Pull { force } => commands::pull(s, force).await,
        Command::Reclaim => commands::reclaim(s).await,
        Command::Withdraw { amount } => commands::withdraw(s, &amount).await,
    }
}
