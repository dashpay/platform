//! Runs the consensus engine in place of Tenderdash, from the files of a Tenderdash node.

use std::error::Error;
use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use mimalloc::MiMalloc;
use platform_consensus_cli::{
    read_genesis, run, told_to_stop, AppParts, Home, Mode, MoveCommand, SharedApp, SocketApp,
};
use platform_consensus_node::AnyOrder;
use tracing::error;
use tracing_subscriber::EnvFilter;

/// Transactions come and go in many small pieces, which this is faster at than the system's.
#[global_allocator]
static ALLOCATOR: MiMalloc = MiMalloc;

#[derive(Parser)]
#[command(
    about,
    args_conflicts_with_subcommands = true,
    subcommand_negates_reqs = true
)]
struct Arguments {
    /// The directory of the Tenderdash node.
    #[arg(long, required = true)]
    home: Option<PathBuf>,
    /// Says that this masternode never voted on this chain. Without it a node that has no record
    /// of its votes waits until it saw blocks that came after its start.
    #[arg(long)]
    new_chain: bool,
    #[command(subcommand)]
    command: Option<MoveCommand>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let arguments = Arguments::parse();
    if let Some(command) = &arguments.command {
        return command.run();
    }
    let home = Home::read(&arguments.home.ok_or("which node?")?)?.out_of_service()?;
    let genesis = read_genesis(&home)?;
    let parts = if home.mode == Mode::Seed {
        None
    } else {
        let shared = Arc::new(SharedApp::open(&home.app)?);
        Some(AppParts {
            app: Box::new(SocketApp::open(&home.app)?),
            order_rules: Arc::new(AnyOrder),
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
