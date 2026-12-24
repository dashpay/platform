//! Compares the state machine with Tenderdash's on made-up runs, one input at a time.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use platform_consensus_sim::steps::{compare, compare_decoding, Go};

#[derive(Parser)]
#[command(about)]
struct Arguments {
    /// The oracle that `oracle/build.sh` builds.
    #[arg(long)]
    oracle: PathBuf,
    /// The first run's seed. Each next run takes the next one.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// The number of runs.
    #[arg(long, default_value_t = 100)]
    runs: u64,
    /// The inputs of a run.
    #[arg(long, default_value_t = 400)]
    steps: usize,
    /// Make up runs at the edges: parameters, times and rounds that chains seldom have, and
    /// updates that no chain can take.
    #[arg(long)]
    edges: bool,
    /// Also damage each run's messages, and compare which of them each side can read.
    #[arg(long)]
    decode: bool,
    /// Write the digests of Tenderdash's results here, a line for each run.
    #[arg(long)]
    record: Option<PathBuf>,
    /// How many runs that differ to show.
    #[arg(long, default_value_t = 1)]
    show: usize,
}

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let arguments = Arguments::parse();
    let mut go = Go::run(&arguments.oracle)?;
    let (mut same, mut steps, mut heights, mut halted, mut differ) = (0, 0, 0, 0, 0);
    let mut highest_round = 0;
    let mut messages = (0, 0);
    let mut recorded = String::new();
    let mut halts = BTreeMap::new();
    let mut outputs = BTreeMap::new();
    for seed in arguments.seed..arguments.seed + arguments.runs {
        let (tally, difference) = compare(&mut go, seed, arguments.steps, arguments.edges)?;
        if arguments.decode {
            let (refused, differences) = compare_decoding(&mut go, seed, &tally.messages)?;
            messages.0 += tally.messages.len();
            messages.1 += refused;
            for difference in differences {
                differ += 1;
                println!(
                    "seed {seed}, message {}: {}",
                    difference.step, difference.input
                );
                println!("  {}", difference.lines.join("\n  "));
            }
        }
        recorded += &format!("{seed} {}\n", go.digests.join(" "));
        steps += tally.steps;
        for (name, count) in &tally.outputs {
            *outputs.entry(*name).or_insert(0) += count;
        }
        heights += tally.heights;
        highest_round = highest_round.max(tally.round);
        if let Some([ours, theirs]) = tally.halted {
            halted += 1;
            let theirs: String = theirs
                .chars()
                .filter(|letter| !letter.is_ascii_digit())
                .take(120)
                .collect();
            halts.entry((ours, theirs)).or_insert(seed);
        }
        let Some(difference) = difference else {
            same += 1;
            continue;
        };
        differ += 1;
        println!("seed {seed} differs at step {}", difference.step);
        println!("  input: {}", difference.input);
        for line in &difference.lines {
            println!("  {line}");
        }
        if differ == arguments.show {
            break;
        }
    }
    if let Some(path) = &arguments.record {
        std::fs::write(path, recorded)?;
    }
    for ((ours, theirs), seed) in halts {
        println!(
            "both halt, first with seed {seed}:\n  engine:     {ours}\n  Tenderdash: {theirs}"
        );
    }
    println!("outputs: {outputs:?}");
    if arguments.decode {
        println!(
            "{} damaged messages, {} of them unreadable",
            messages.0, messages.1
        );
    }
    println!(
        "{same} runs the same, {differ} differ; {steps} steps, {heights} heights, highest round \
         {highest_round}, {halted} halts on both sides"
    );
    Ok(if differ == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
