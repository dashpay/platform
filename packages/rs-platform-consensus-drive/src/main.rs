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
use platform_consensus_cli::{read_genesis, run, AppParts, Home};
use platform_consensus_drive::{DriveApplication, DriveChecker};
use platform_consensus_node::{Follower, Genesis, NoSnapshots, RocksDatabase};
use platform_consensus_sim::corpus;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(about)]
struct Arguments {
    /// Drive's settings, as `drive-abci` reads them.
    #[arg(long)]
    config: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Runs recorded blocks through Drive and compares its answers with those Tenderdash stored.
    Replay(ReplayArguments),
    /// Runs a node of a network. This is for local devnets: never let it vote on another network.
    Node(NodeArguments),
}

#[derive(Args)]
struct ReplayArguments {
    /// The chain's `genesis.json`.
    #[arg(long)]
    genesis: PathBuf,
    /// The directory for the engine's blocks and state.
    #[arg(long)]
    data: PathBuf,
    /// The records that the oracle dumped.
    corpus: PathBuf,
    /// The last height to run.
    #[arg(long)]
    until: Option<i64>,
}

#[derive(Args)]
struct NodeArguments {
    /// The directory of a Tenderdash node, whose settings, genesis file and node key count here
    /// too. The engine keeps its own files in `data/engine`. With `statesync.enable` a node that
    /// has no blocks goes on from the state that Drive has.
    #[arg(long)]
    home: PathBuf,
    /// Says that this masternode never voted on this chain.
    #[arg(long)]
    new_chain: bool,
}

type Core = Arc<DefaultCoreRPC>;

/// Drive with the settings of a file, open until the process ends.
struct Drive {
    platform: Arc<Platform<DefaultCoreRPC>>,
    config: PlatformConfig,
}

impl Drive {
    fn open(config: &Path) -> Result<Self, Box<dyn Error>> {
        dotenvy::from_path(config)?;
        let config = PlatformConfig::from_env()?;
        let core = &config.core.consensus_rpc;
        let core = DefaultCoreRPC::open(&core.url(), core.username.clone(), core.password.clone())?;
        let platform =
            Platform::open_with_client(config.db_path.clone(), Some(config.clone()), core, None)?;
        Ok(Self {
            platform: Arc::new(platform),
            config,
        })
    }

    fn application(&self) -> DriveApplication<DefaultCoreRPC> {
        DriveApplication::new(Box::leak(Box::new(self.platform.clone())))
    }

    fn checker(&self) -> Result<DriveChecker<DefaultCoreRPC>, Box<dyn Error>> {
        let core = &self.config.core.check_tx_rpc;
        let core: Core = Arc::new(DefaultCoreRPC::open(
            &core.url(),
            core.username.clone(),
            core.password.clone(),
        )?);
        Ok(DriveChecker::new(self.platform.clone(), core))
    }
}

/// What nodes may word differently is not part of an answer.
fn essence(mut response: ResponseProcessProposal) -> ResponseProcessProposal {
    response.events.clear();
    // Newer versions of Drive leave out this field, which is part of no hash.
    if let Some(version) = response
        .consensus_param_updates
        .as_mut()
        .and_then(|params| params.version.as_mut())
    {
        version.app_version = 0;
    }
    for result in &mut response.tx_results {
        result.log.clear();
        result.info.clear();
        result.events.clear();
    }
    response
}

/// The first line in which two answers differ, as each of them has it.
fn difference(answer: &ResponseProcessProposal, recorded: &ResponseProcessProposal) -> String {
    let (answer, recorded) = (format!("{answer:#?}"), format!("{recorded:#?}"));
    answer
        .lines()
        .zip(recorded.lines())
        .find(|(ours, theirs)| ours != theirs)
        .map(|(ours, theirs)| format!("`{}` instead of `{}`", ours.trim(), theirs.trim()))
        .unwrap_or_else(|| "length".to_string())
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
            let (answer, recorded) = (essence(answer), essence(recorded));
            if answer != recorded {
                differ += 1;
                if differ <= 20 {
                    println!(
                        "height {height}: the answer differs in {}",
                        difference(&answer, &recorded)
                    );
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

async fn run_node(node: &NodeArguments, drive: &Drive) -> Result<(), Box<dyn Error>> {
    let home = Home::read(&node.home)?;
    let genesis = read_genesis(&home)?;
    let parts = AppParts {
        app: Box::new(drive.application()),
        checker: Arc::new(drive.checker()?),
        snapshots: Arc::new(NoSnapshots),
        queries: None,
        version: env!("CARGO_PKG_VERSION").to_string(),
    };
    run(&home, genesis, Some(parts), node.new_chain).await
}

fn main() -> Result<(), Box<dyn Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()))
        .init();
    let arguments = Arguments::parse();
    let drive = Drive::open(&arguments.config)?;
    match &arguments.command {
        Command::Replay(replayed) => {
            fs::create_dir_all(&replayed.data)?;
            let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
            let text = fs::read_to_string(&replayed.genesis)?;
            let genesis = Genesis::read(&text, Time(now.try_into()?).canonical())?;
            let database = Arc::new(RocksDatabase::open(&replayed.data.join("blocks"))?);
            let app = Box::new(drive.application());
            let follower = Follower::open(app, database, Arc::new(Bls), &genesis)?;
            replay(follower, replayed)
        }
        Command::Node(node) => tokio::runtime::Runtime::new()?.block_on(run_node(node, &drive)),
    }
}
