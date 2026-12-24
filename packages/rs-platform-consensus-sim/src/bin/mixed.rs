//! Runs a network of Tenderdash and engine validators in real time, and restarts them in turn.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use clap::Parser;
use platform_consensus_sim::cluster::live::{LateStart, LiveNetwork, LiveSettings};

#[derive(Parser)]
#[command(about)]
struct Arguments {
    /// Tenderdash's program.
    #[arg(long)]
    tenderdash: PathBuf,
    /// An empty directory for Tenderdash's files.
    #[arg(long)]
    directory: PathBuf,
    /// The validators: 1, 3, 5 or 7.
    #[arg(long, default_value_t = 5)]
    validators: usize,
    /// How many of the nodes run Tenderdash.
    #[arg(long, default_value_t = 2)]
    tenderdash_validators: usize,
    /// The nodes that follow, and join as the quorum changes.
    #[arg(long, default_value_t = 0)]
    others: usize,
    /// The version of the consensus protocol.
    #[arg(long, default_value_t = 2)]
    consensus_version: i32,
    /// The blocks to make before and between restarts.
    #[arg(long, default_value_t = 20)]
    blocks: i64,
    /// How often to stop and start every validator, one after the other.
    #[arg(long, default_value_t = 1)]
    restarts: usize,
    /// Give the last node this many transactions at once, and wait until those it took are in
    /// blocks. With `--others` that node proposes no block, so only what its peers took from it
    /// gets there.
    #[arg(long, default_value_t = 0)]
    flood: usize,
    /// Nodes that come late start from a snapshot.
    #[arg(long)]
    snapshots: bool,
    /// Picks the keys.
    #[arg(long, default_value_t = 1)]
    seed: u64,
}

const PATIENCE: Duration = Duration::from_secs(120);

#[tokio::main]
async fn main() -> Result<(), String> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let arguments = Arguments::parse();
    let mut network = LiveNetwork::new(LiveSettings {
        seed: arguments.seed,
        validators: arguments.validators,
        others: arguments.others,
        consensus_version: arguments.consensus_version,
        tenderdash: arguments.tenderdash_validators,
        program: arguments.tenderdash,
        directory: arguments.directory,
        late_start: match arguments.snapshots {
            true => LateStart::Snapshot,
            false => LateStart::Blocks,
        },
    })
    .await?;
    let count = arguments.validators + arguments.others;
    if arguments.tenderdash_validators >= count {
        return Err("one of the nodes has to run the engine".to_string());
    }
    for index in 0..count {
        network.start(index).await?;
    }
    let mut height = arguments.blocks;
    let took = network.reach(height, PATIENCE).await?;
    println!("{height} blocks in {:.1} s", took.as_secs_f64());
    for number in 0..arguments.restarts * arguments.validators {
        let index = number % arguments.validators;
        network.stop(index, true).await?;
        height += arguments.blocks;
        let without = network.reach(height, PATIENCE).await?;
        network.start(index).await?;
        height += arguments.blocks;
        let with = network.reach(height, PATIENCE).await?;
        println!(
            "without node {index}: {} blocks in {:.1} s; then all to {height} in {:.1} s",
            arguments.blocks,
            without.as_secs_f64(),
            with.as_secs_f64(),
        );
    }
    if arguments.flood > 0 {
        let node = count - 1;
        let taken = network.flood(node, arguments.flood).await?;
        let start = Instant::now();
        let mut found = 0;
        while found < taken && start.elapsed() < PATIENCE {
            tokio::time::sleep(Duration::from_millis(500)).await;
            // This also notices a node that stopped.
            network.reach(height, PATIENCE).await?;
            found = network.flooded(node);
        }
        let took = start.elapsed().as_secs_f64();
        println!(
            "node {node} took {taken} transactions at once: {found} in blocks after {took:.1} s"
        );
        if found < taken {
            return Err(format!("{} transactions got lost", taken - found));
        }
    }
    for number in 1..=arguments.others {
        let transaction = format!("quorum{number}");
        network.submit(count - 1, transaction.as_bytes()).await?;
        height += arguments.blocks;
        let took = network.reach(height, PATIENCE).await?;
        println!(
            "with quorum {number}: all to {height} in {:.1} s",
            took.as_secs_f64()
        );
    }
    network.check()?;
    println!("all nodes have the same {height} blocks");
    Ok(())
}
