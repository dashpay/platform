//! Prints the parity scores of the consensus engine.

use std::path::PathBuf;

use clap::Parser;
use platform_consensus::ChainState;
use platform_consensus_sim::{corpus, history};

/// Follows a recorded chain and prints how much of it the engine verifies as Tenderdash did.
#[derive(Parser)]
struct Arguments {
    /// A directory `oracle/main.go` wrote.
    corpus: PathBuf,
    /// The height of the network's tip, to score what the corpus does not reach.
    #[arg(long)]
    tip: Option<u64>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments = Arguments::parse();
    let mut state: Option<ChainState> = None;
    let (mut verified, mut last) = (0u64, 0u64);
    'files: for path in corpus::files(&arguments.corpus)? {
        for record in corpus::read(&path)? {
            let before = match state.take() {
                Some(state) => state,
                None => history::genesis(&record)?,
            };
            last += 1;
            match history::advance(&before, &record) {
                Ok(next) => {
                    verified += 1;
                    state = Some(next);
                }
                Err(difference) => {
                    println!("height {}: {difference}", before.last_height + 1);
                    // Nothing after a height that does not verify can be verified.
                    break 'files;
                }
            }
        }
        println!("{} up to height {last}", path.display());
    }
    let heights = arguments.tip.unwrap_or(last).max(last);
    println!(
        "verified identically: {verified} of {heights} heights ({:.4}%)",
        verified as f64 / heights.max(1) as f64 * 100.0
    );
    if verified < last {
        std::process::exit(1);
    }
    Ok(())
}
