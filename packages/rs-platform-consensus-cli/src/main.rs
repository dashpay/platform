//! Runs the consensus engine in place of Tenderdash, from the files of a Tenderdash node.

use std::error::Error;
use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use mimalloc::MiMalloc;
use platform_consensus_cli::{
    read_genesis, run, told_to_stop, AppParts, Home, Mode, SharedApp, SocketApp,
};
use tracing::error;
use tracing_subscriber::EnvFilter;

/// Transactions come and go in many small pieces, which this is faster at than the system's.
#[global_allocator]
static ALLOCATOR: MiMalloc = MiMalloc;

#[derive(Parser)]
#[command(about)]
struct Arguments {
    /// The directory of the Tenderdash node.
    #[arg(long)]
    home: PathBuf,
    /// Says that this masternode never voted on this chain. Without it a node that has no record
    /// of its votes waits until it saw blocks that came after its start.
    #[arg(long)]
    new_chain: bool,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let arguments = Arguments::parse();
    let home = Home::read(&arguments.home)?;
    let genesis = read_genesis(&home)?;
    let parts = if home.mode == Mode::Seed {
        None
    } else {
        let shared = Arc::new(SharedApp::open(&home.app)?);
        Some(AppParts {
            app: Box::new(SocketApp::open(&home.app)?),
            version: shared.info()?.version,
            checker: Arc::new(SharedApp::open(&home.app)?),
            snapshots: shared.clone(),
            queries: Some(shared),
        })
    };
    let stop = async {
        if let Err(error) = told_to_stop().await {
            error!(%error, "cannot tell when to stop");
        }
    };
    run(&home, genesis, parts, arguments.new_chain, stop).await
}
