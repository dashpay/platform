//! Runs Drive and the consensus engine in one process.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use clap::{Args, Parser, Subcommand};
use drive_abci::config::PlatformConfig;
use mimalloc::MiMalloc;
use platform_consensus::proto::abci::ResponseProcessProposal;
use platform_consensus::{decode, Bls, Time};
use platform_consensus_cli::{
    read_genesis, run, take_over, told_to_stop, AppParts, Home, Interleaving, MoveCommand,
};
use platform_consensus_drive::{
    read_config, rotate_logs, start_logs, stop_on_panic, Drive, Rebuilding,
};
use platform_consensus_node::{Application, Follower, Genesis, NoSnapshots, RocksDatabase, Store};
use platform_consensus_sim::corpus;
use prost::Message;
use tokio::runtime::{Builder, Handle};
use tokio::task::spawn_blocking;
use tokio_util::sync::CancellationToken;
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

/// Drive copies its state for each block in many small pieces, which this is much faster at.
#[global_allocator]
static ALLOCATOR: MiMalloc = MiMalloc;

#[derive(Parser)]
#[command(about)]
struct Arguments {
    /// Drive's settings, as `drive-abci` reads them. Without a file they come from `.env` and the
    /// environment.
    #[arg(short, long)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Runs recorded blocks through Drive and compares its answers with those Tenderdash stored.
    Replay(ReplayArguments),
    /// Runs the blocks that a stopped node of the engine has through a Drive of its own, one after
    /// the other, and compares its answers with those that the node stored.
    Follow(FollowArguments),
    /// Runs a node of a network. This is for local devnets: never let it vote on another network.
    Node(NodeArguments),
    #[command(flatten)]
    Move(MoveCommand),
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
struct FollowArguments {
    /// The chain's `genesis.json`.
    #[arg(long)]
    genesis: PathBuf,
    /// The directory for this run's blocks and state.
    #[arg(long)]
    data: PathBuf,
    /// The node's database of blocks: `data/engine/blocks`, or `data/engine/completed` of a node that
    /// interleaves. Use a copy, as opening it can write to it.
    blocks: PathBuf,
    /// The last height to run.
    #[arg(long)]
    until: Option<i64>,
    /// Builds each block from its transactions first, as a validator completes an order, and compares
    /// that with the block.
    #[arg(long)]
    rebuild: bool,
    /// With `--rebuild`, adds transactions to each order that nobody pays for.
    #[arg(long, requires = "rebuild")]
    junk: bool,
}

#[derive(Args)]
struct NodeArguments {
    /// The directory of a Tenderdash node, whose settings, genesis file and node key count here
    /// too. The engine keeps its own files in `data/engine`. With `statesync.enable` a node that
    /// has no blocks goes on from the state that Drive has.
    #[arg(long)]
    home: PathBuf,
    /// Takes over first what Tenderdash stored here since the engine last ran, if there is any.
    #[arg(long)]
    import: bool,
    /// Says that this masternode never voted on this chain.
    #[arg(long)]
    new_chain: bool,
    /// Lets the validators vote on the order of blocks while Drive runs earlier ones. This is a
    /// prototype for new local networks, all of whose nodes need it.
    #[arg(long)]
    interleave: bool,
    /// With `--interleave`, how many milliseconds to wait before a block runs and again before this
    /// node signs it, for tests of crashes there.
    #[arg(long, default_value_t = 0, requires = "interleave")]
    pause: u64,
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
            let witnesses = Some(record.witnesses.as_slice()).filter(|bytes| !bytes.is_empty());
            follower
                .apply(&record.block, &record.commit, witnesses)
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

fn follow(mut follower: Follower, arguments: &FollowArguments) -> Result<u64, Box<dyn Error>> {
    let blocks = Store::new(Arc::new(RocksDatabase::open(&arguments.blocks)?));
    let (_, last) = blocks.range()?.ok_or("the node has no blocks")?;
    let last = arguments.until.unwrap_or(last).min(last);
    let first = follower.chain().next_height();
    let (mut transactions, mut differ) = (0, 0);
    for height in first..=last {
        let missing = |what: &str| format!("height {height}: the node has no {what}");
        let (block, parts) = blocks.block(height)?.ok_or_else(|| missing("block"))?;
        let commit = blocks
            .seen_commit(height)?
            .ok_or_else(|| missing("commit"))?;
        let recorded = blocks.response(height)?.ok_or_else(|| missing("answer"))?;
        let witnesses = blocks
            .witness_parts(height)?
            .and_then(|parts| parts.bytes());
        let bytes = parts.bytes().ok_or_else(|| missing("whole block"))?;
        // This compares the hashes in the header with what Drive answers.
        follower
            .apply(
                &bytes,
                &commit.to_proto().encode_to_vec(),
                witnesses.as_deref(),
            )
            .map_err(|error| format!("height {height}: {error}"))?;
        transactions += block.transactions.len();
        let answer = follower.store().response(height)?.ok_or("no answer")?;
        let (answer, recorded) = (essence(answer), essence(recorded));
        if answer != recorded {
            differ += 1;
            if differ <= 20 {
                let what = difference(&answer, &recorded);
                println!("height {height}: the answer differs in {what}");
            }
        }
    }
    println!(
        "heights {first} to {last} lead to the chain's hashes, with {transactions} transactions. \
         {differ} answers differ"
    );
    Ok(differ)
}

/// Runs Drive with everything its own program has, and the engine in it.
async fn run_node(node: &NodeArguments, config: PlatformConfig) -> Result<(), Box<dyn Error>> {
    let home = Home::read(&node.home)?;
    let genesis = read_genesis(&home)?;
    let cancel = CancellationToken::new();
    stop_on_panic(cancel.clone());
    tokio::spawn(rotate_logs(start_logs(&config)?));
    let stopper = cancel.clone();
    tokio::spawn(async move {
        if let Err(error) = told_to_stop().await {
            error!(%error, "cannot tell when to stop");
        }
        stopper.cancel();
    });
    let opened = {
        let cancel = cancel.clone();
        // Its errors stay on the thread they came from.
        spawn_blocking(move || Drive::start(config, &cancel).map_err(|error| error.to_string()))
    };
    let Some(drive) = opened.await?? else {
        return Ok(());
    };
    // Dash Core is there by now, and says which masternode this is.
    let home = spawn_blocking(move || home.out_of_service()).await??;
    if node.import {
        let (home, chain) = (home.clone(), genesis.chain.clone());
        let taking = spawn_blocking(move || {
            take_over(&home, &chain, false).map_err(|error| error.to_string())
        });
        info!("{}", taking.await??);
    }
    drive.answer_queries(&Handle::current(), cancel.clone());
    let parts = AppParts {
        app: Box::new(drive.application()),
        checker: drive.checker()?,
        snapshots: Arc::new(NoSnapshots),
        queries: None,
        version: env!("CARGO_PKG_VERSION").to_string(),
        interleaves: match node.interleave {
            true => Some(Interleaving {
                chain_locks: (drive.chain_locks()?, drive.chain_locks()?),
                pause: Duration::from_millis(node.pause),
            }),
            false => None,
        },
    };
    let result = run(
        &home,
        genesis,
        Some(parts),
        node.new_chain,
        cancel.cancelled(),
    )
    .await;
    let is_wanted = !cancel.is_cancelled();
    cancel.cancel();
    result?;
    match is_wanted {
        true => Err("the engine ended by itself".into()),
        false => Ok(()),
    }
}

/// Some of what Drive does goes deep, as its own program knows.
const STACK_SIZE: usize = 8 << 20;

fn open(config: PlatformConfig) -> Result<Drive, Box<dyn Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()))
        .init();
    Drive::open(config)
}

/// Starts a chain, or goes on with it, without a network.
fn start_chain(
    app: Box<dyn Application>,
    data: &Path,
    genesis: &Path,
) -> Result<Follower, Box<dyn Error>> {
    fs::create_dir_all(data)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let text = fs::read_to_string(genesis)?;
    let genesis = Genesis::read(&text, Time(now.try_into()?).canonical())?;
    let store = Store::new(Arc::new(RocksDatabase::open(&data.join("blocks"))?));
    Ok(Follower::open(app, store, Arc::new(Bls), &genesis)?)
}

fn main() -> Result<(), Box<dyn Error>> {
    let arguments = Arguments::parse();
    let read_config = || read_config(arguments.config.as_deref());
    match &arguments.command {
        Command::Replay(replayed) => {
            let drive = open(read_config()?)?;
            let app = Box::new(drive.application());
            replay(
                start_chain(app, &replayed.data, &replayed.genesis)?,
                replayed,
            )
        }
        Command::Follow(followed) => {
            let drive = open(read_config()?)?;
            let app = Box::new(drive.application());
            if !followed.rebuild {
                let follower = start_chain(app, &followed.data, &followed.genesis)?;
                return match follow(follower, followed)? {
                    0 => Ok(()),
                    _ => Err("another answer than the node's".into()),
                };
            }
            let (app, rebuilds) = Rebuilding::new(app, followed.junk)?;
            let follower = start_chain(Box::new(app), &followed.data, &followed.genesis)?;
            let followed = follow(follower, followed);
            let rebuilds = rebuilds
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            for (height, what) in rebuilds.differ.iter().take(20) {
                println!("height {height}: building the block gives another one: {what}");
            }
            println!(
                "{} blocks were built from their transactions, {} of them differ. {} other \
                 transactions were left out",
                rebuilds.blocks,
                rebuilds.differ.len(),
                rebuilds.left_out
            );
            match (followed?, rebuilds.differ.len()) {
                (0, 0) => Ok(()),
                _ => Err("another answer than the node's".into()),
            }
        }
        Command::Node(node) => Builder::new_multi_thread()
            .thread_stack_size(STACK_SIZE)
            .enable_all()
            .build()?
            .block_on(run_node(node, read_config()?)),
        // Drive has no part in it.
        Command::Move(command) => command.run(),
    }
}
