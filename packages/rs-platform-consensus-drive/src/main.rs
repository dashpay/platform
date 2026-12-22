//! Runs Drive and the consensus engine in one process.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use clap::{Args, Parser, Subcommand};
use drive_abci::config::{FromEnv, PlatformConfig};
use drive_abci::platform_types::platform::Platform;
use drive_abci::rpc::core::DefaultCoreRPC;
use platform_consensus::proto::abci::ResponseProcessProposal;
use platform_consensus::{decode, Bls, Time};
use platform_consensus_drive::DriveApplication;
use platform_consensus_node::{Follower, Genesis, RocksDatabase};
use platform_consensus_sim::corpus;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(about)]
struct Arguments {
    /// Drive's settings, as `drive-abci` reads them.
    #[arg(long)]
    config: PathBuf,
    /// The chain's `genesis.json`.
    #[arg(long)]
    genesis: PathBuf,
    /// The directory for the engine's blocks and state.
    #[arg(long)]
    data: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Runs recorded blocks through Drive and compares its answers with those Tenderdash stored.
    Replay(ReplayArguments),
}

#[derive(Args)]
struct ReplayArguments {
    /// The records that the oracle dumped.
    corpus: PathBuf,
    /// The last height to run.
    #[arg(long)]
    until: Option<i64>,
}

fn now() -> Result<Time, Box<dyn Error>> {
    Ok(Time(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)?
            .as_nanos()
            .try_into()?,
    )
    .canonical())
}

/// Drive with the settings of a file, open until the process ends.
fn open_drive(config: &Path) -> Result<DriveApplication<DefaultCoreRPC>, Box<dyn Error>> {
    dotenvy::from_path(config)?;
    let config = PlatformConfig::from_env()?;
    let core = &config.core.consensus_rpc;
    let core = DefaultCoreRPC::open(&core.url(), core.username.clone(), core.password.clone())?;
    let platform = Platform::open_with_client(config.db_path.clone(), Some(config), core, None)?;
    Ok(DriveApplication::new(Box::leak(Box::new(platform))))
}

/// What nodes may word differently is not part of an answer.
fn essence(mut response: ResponseProcessProposal) -> ResponseProcessProposal {
    response.events.clear();
    for result in &mut response.tx_results {
        result.log.clear();
        result.info.clear();
        result.events.clear();
    }
    response
}

fn replay(mut follower: Follower, arguments: &ReplayArguments) -> Result<(), Box<dyn Error>> {
    let first = follower.chain().next_height();
    let until = arguments.until.unwrap_or(i64::MAX);
    let start = Instant::now();
    let (mut run, mut differ) = (0_u64, 0_u64);
    println!("Drive is at height {}", first - 1);
    let mut next = 1;
    for file in corpus::files(&arguments.corpus)? {
        // A file is named after its first and last height.
        let last = file
            .file_stem()
            .and_then(|name| name.to_str())
            .and_then(|name| name.rsplit('-').next())
            .and_then(|last| last.parse::<i64>().ok())
            .ok_or("a file with an odd name")?;
        if last < first {
            next = last + 1;
            continue;
        }
        for record in corpus::read(&file)? {
            let height = next;
            next += 1;
            if height < first {
                continue;
            }
            if height > until {
                return Ok(());
            }
            follower
                .apply(&record.block, &record.commit)
                .map_err(|error| format!("height {height}: {error}"))?;
            run += 1;
            let answer = follower.store().response(height)?.ok_or("no answer")?;
            let recorded: ResponseProcessProposal = decode(&record.response)?;
            if essence(answer) != essence(recorded) {
                differ += 1;
                if differ <= 20 {
                    println!("height {height}: the answer differs in more than its words");
                }
            }
        }
        let rate = run as f64 / start.elapsed().as_secs_f64();
        println!(
            "height {}: {run} heights lead to the chain's hashes, {differ} answers differ, \
             {rate:.0} heights/s",
            next - 1
        );
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()))
        .init();
    let arguments = Arguments::parse();
    let genesis = Genesis::read(&fs::read_to_string(&arguments.genesis)?, now()?)?;
    let app = open_drive(&arguments.config)?;
    let database = Arc::new(RocksDatabase::open(&arguments.data)?);
    let follower = Follower::open(Box::new(app), database, Arc::new(Bls), &genesis)?;
    match &arguments.command {
        Command::Replay(arguments) => replay(follower, arguments),
    }
}
