//! Runs a network whose nodes move from Tenderdash to the engine and back, over and over.

use std::path::PathBuf;
use std::thread::sleep;
use std::time::Duration;

use clap::Parser;
use platform_consensus_sim::cluster::moves::{MoveSettings, MovingNetwork, Program};
use rand::Rng;

#[derive(Parser)]
#[command(about)]
struct Arguments {
    /// Tenderdash's program.
    #[arg(long)]
    tenderdash: PathBuf,
    /// The engine's stand-alone program, `platform-consensus`.
    #[arg(long)]
    engine: PathBuf,
    /// The application of Tenderdash's end-to-end tests, its `test/e2e/node`.
    #[arg(long)]
    app: PathBuf,
    /// An empty directory for the nodes' files.
    #[arg(long)]
    directory: PathBuf,
    /// The number of validators.
    #[arg(long, default_value_t = 4)]
    validators: usize,
    /// The first of the ports to use, three for each validator.
    #[arg(long, default_value_t = 29_000)]
    port: u16,
    /// The version of the consensus protocol.
    #[arg(long, default_value_t = 2)]
    consensus_version: i32,
    /// The blocks to make between moves.
    #[arg(long, default_value_t = 5)]
    blocks: i64,
    /// How often to move there and back.
    #[arg(long, default_value_t = 2)]
    trips: usize,
    /// Move the validators one by one while the others go on, not all at once.
    #[arg(long)]
    one_by_one: bool,
    /// Kill the nodes at any moment instead of telling them to stop.
    #[arg(long)]
    kill: bool,
    /// Picks the keys.
    #[arg(long, default_value_t = 1)]
    seed: u64,
}

const PATIENCE: Duration = Duration::from_secs(90);
/// How often to start the engine again when it cannot be left at that moment.
const TRIES: usize = 20;

/// Moves nodes that stop at the same time, and starts them again.
fn move_nodes(
    network: &mut MovingNetwork,
    nodes: &[usize],
    arguments: &Arguments,
) -> Result<usize, String> {
    let mut waited = 0;
    let heights = (0..arguments.validators).filter_map(|index| network.height(index));
    let mut height = heights.max().unwrap_or_default();
    if arguments.kill {
        sleep(Duration::from_micros(
            rand::thread_rng().gen_range(0..400_000),
        ));
    }
    for index in nodes {
        network.stop(*index, arguments.kill)?;
    }
    for index in nodes {
        let mut result = network.switch(*index);
        while let Err(reason) = &result {
            let is_waiting = reason.contains("Start the engine again");
            if !is_waiting || waited >= TRIES {
                return Err(format!("node {index} does not move: {reason}"));
            }
            // As it says, the engine has to go on for a block first.
            println!("  node {index} waits: {}", reason.trim());
            waited += 1;
            // Without a record a validator needs two blocks that are clearly from after its start.
            let blocks = if reason.contains("does not know yet") {
                12
            } else {
                3
            };
            let heights = (0..arguments.validators).filter_map(|index| network.height(index));
            height = heights.fold(height, i64::max) + blocks;
            // Those that moved already are needed for it.
            for index in nodes {
                if !network.is_running(*index) {
                    network.start(*index)?;
                }
            }
            let running: Vec<_> = nodes
                .iter()
                .copied()
                .filter(|index| network.program(*index) == Program::Engine)
                .collect();
            go_on(network, &running, height)?;
            for index in running {
                network.stop(index, arguments.kill)?;
            }
            result = network.switch(*index);
        }
        for line in result.iter().flat_map(|told| told.lines()) {
            if line.starts_with("No signing record") {
                println!("  node {index}: {line}");
            }
        }
    }
    for index in nodes {
        if !network.is_running(*index) {
            network.start(*index)?;
        }
    }
    Ok(waited)
}

/// Waits until some nodes are at a height.
fn go_on(network: &mut MovingNetwork, nodes: &[usize], height: i64) -> Result<Duration, String> {
    match network.reach(nodes, height, PATIENCE) {
        // Now and then nobody answers a Tenderdash that asks for blocks.
        Err(reason) if network.restart_stuck(height)? => {
            println!("  {reason}: started again");
            network.reach(nodes, height, PATIENCE)
        }
        took => took,
    }
}

fn main() -> Result<(), String> {
    let arguments = Arguments::parse();
    let mut network = MovingNetwork::new(MoveSettings {
        tenderdash: arguments.tenderdash.clone(),
        engine: arguments.engine.clone(),
        app: arguments.app.clone(),
        directory: arguments.directory.clone(),
        validators: arguments.validators,
        port: arguments.port,
        consensus_version: arguments.consensus_version,
        seed: arguments.seed,
    })?;
    let all: Vec<usize> = (0..arguments.validators).collect();
    for index in &all {
        network.start(*index)?;
    }
    let mut height = arguments.blocks;
    go_on(&mut network, &all, height)?;
    println!("Tenderdash made {height} blocks");
    let groups: Vec<Vec<usize>> = match arguments.one_by_one {
        true => all.iter().map(|index| vec![*index]).collect(),
        false => vec![all.clone()],
    };
    let mut waited = 0;
    for trip in 1..=arguments.trips {
        for goal in ["the engine", "Tenderdash"] {
            for nodes in &groups {
                waited += move_nodes(&mut network, nodes, &arguments)?;
                let reached = all.iter().filter_map(|index| network.height(*index)).max();
                height = reached.unwrap_or(height).max(height) + arguments.blocks;
                let took = go_on(&mut network, &all, height)?;
                println!(
                    "trip {trip}: {nodes:?} went to {goal}, all are at {height} after {:.1} s",
                    took.as_secs_f64()
                );
            }
        }
    }
    let witnessed = network.check_blocks(height)?;
    for index in &all {
        network.stop(*index, false)?;
    }
    let signed = network.check_signatures()?;
    println!(
        "all nodes have the same {height} blocks, {witnessed} of them with witnesses, and nobody \
         signed twice: {signed} positions looked at; {waited} exports had to wait for a block"
    );
    Ok(())
}
