//! Compares the engine's verdicts on damaged history with Tenderdash's.

use std::collections::BTreeMap;
use std::path::PathBuf;

use clap::Parser;
use platform_consensus_sim::judge::{Judge, Verdict};
use platform_consensus_sim::mutate::{cases, Case, Random};
use platform_consensus_sim::{corpus, engine_decides, history};

/// Damages recorded heights in every way `mutate` knows, has both implementations decide each
/// case, and prints how often they agree.
#[derive(Parser)]
struct Arguments {
    /// A directory `oracle/main.go` wrote.
    corpus: PathBuf,
    /// The oracle, built with `oracle/build.sh`.
    #[arg(long)]
    oracle: PathBuf,
    /// Damage one height in this many.
    #[arg(long, default_value_t = 100)]
    every: u64,
    /// Stop after this many damaged heights.
    #[arg(long, default_value_t = 100)]
    heights: u64,
    /// Cases of each mutation at a height.
    #[arg(long, default_value_t = 1)]
    repeat: u64,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// The first file of the corpus to use; heights before it are skipped.
    #[arg(long, default_value_t = 0)]
    file: usize,
    /// Write Tenderdash's verdicts to this file.
    #[arg(long)]
    record: Option<PathBuf>,
    /// Print each mutation's counts and an example of its reasons.
    #[arg(long)]
    verbose: bool,
}

#[derive(Default)]
struct Tally {
    both_accept: u64,
    both_refuse: u64,
    only_engine_accepts: u64,
    only_engine_refuses: u64,
    reasons: BTreeMap<String, String>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments = Arguments::parse();
    let mut judge = Judge::start(&arguments.oracle)?;
    let cases = cases();
    let mut recorded = String::new();
    let mut tallies: BTreeMap<&str, Tally> = BTreeMap::new();
    let mut random = Random::new(arguments.seed);
    let (mut damaged, mut disagreements) = (0, 0);
    let mut state = None;
    'files: for path in corpus::files(&arguments.corpus)?
        .iter()
        .skip(arguments.file)
    {
        for record in corpus::read(path)? {
            let before = match state.take() {
                Some(state) => state,
                None if arguments.file == 0 => history::genesis(&record)?,
                None => {
                    state = Some(history::resume(&record)?);
                    continue;
                }
            };
            let height = before.last_height + 1;
            if before.last_height > 0 && (height as u64).is_multiple_of(arguments.every) {
                if damaged == arguments.heights {
                    break 'files;
                }
                damaged += 1;
                let case = Case::new(&before, &record)?;
                for (name, mutation) in &cases {
                    for _ in 0..arguments.repeat {
                        let case = case.mutated(mutation.as_ref(), &mut random);
                        let ours = engine_decides(&case);
                        let theirs = judge.decide(&case)?;
                        let verdict = match theirs {
                            Verdict::Accepted(_) => "accepted",
                            Verdict::Refused(_) => "refused",
                        };
                        recorded += &format!("{height}\t{name}\t{verdict}\n");
                        let tally = tallies.entry(name).or_default();
                        let explain = |reason: &str| format!("height {height}, {name}: {reason}");
                        let disagreement = match (&ours, &theirs) {
                            (Ok(ours), Verdict::Accepted(theirs)) if ours == theirs => {
                                tally.both_accept += 1;
                                None
                            }
                            (Ok(_), Verdict::Accepted(_)) => {
                                tally.only_engine_accepts += 1;
                                Some(explain("both accept, with different next hashes"))
                            }
                            (Ok(_), Verdict::Refused(reason)) => {
                                tally.only_engine_accepts += 1;
                                Some(explain(&format!("only Tenderdash refuses: {reason}")))
                            }
                            (Err(reason), Verdict::Accepted(_)) => {
                                tally.only_engine_refuses += 1;
                                Some(explain(&format!("only the engine refuses: {reason}")))
                            }
                            (Err(ours), Verdict::Refused(theirs)) => {
                                tally.both_refuse += 1;
                                let theirs: String = theirs.chars().take(110).collect();
                                tally.reasons.entry(ours.to_string()).or_insert(theirs);
                                None
                            }
                        };
                        if let Some(disagreement) = disagreement {
                            disagreements += 1;
                            if disagreements <= 40 {
                                println!("{disagreement}");
                            }
                        }
                    }
                }
            }
            state = Some(history::follow(&before, &record)?);
        }
    }

    if let Some(path) = &arguments.record {
        std::fs::write(path, recorded)?;
    }
    if arguments.verbose {
        for (name, tally) in &tallies {
            println!(
                "{name}: {} accepted, {} refused, {} differ",
                tally.both_accept,
                tally.both_refuse,
                tally.only_engine_accepts + tally.only_engine_refuses
            );
            for (ours, theirs) in &tally.reasons {
                println!("    {ours}  |  {theirs}");
            }
        }
    }
    let sum = |count: fn(&Tally) -> u64| tallies.values().map(count).sum::<u64>();
    let refused = sum(|t| t.both_refuse);
    let tenderdash_refuses = refused + sum(|t| t.only_engine_accepts);
    println!(
        "rejection: {refused} of {tenderdash_refuses} cases Tenderdash refuses are refused \
         ({:.4}%); {} false rejections in {} cases it accepts; {damaged} heights",
        refused as f64 / tenderdash_refuses.max(1) as f64 * 100.0,
        sum(|t| t.only_engine_refuses),
        sum(|t| t.both_accept + t.only_engine_refuses),
    );
    if disagreements > 0 {
        std::process::exit(1);
    }
    Ok(())
}
