//! Runs networks of nodes through crashes, splits, lost logs and validators that vote twice.

use std::process::ExitCode;

use clap::Parser;
use platform_consensus_sim::cluster::{Cluster, Report, Settings};

#[derive(Parser)]
#[command(about)]
struct Arguments {
    /// The first run's seed. Each next run takes the next one, which also picks its faults.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// The number of runs.
    #[arg(long, default_value_t = 100)]
    runs: u64,
    /// The simulated seconds with faults in a run.
    #[arg(long, default_value_t = 120)]
    seconds: i64,
    /// The percentage of nodes that judge a block that is proposed again by its time, as Tenderdash
    /// v3.0.0-dev.1 does.
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u8).range(..=100))]
    older_nodes: u8,
    /// Uses real signatures.
    #[arg(long)]
    real_signatures: bool,
    /// Prints every run.
    #[arg(long)]
    verbose: bool,
}

fn settings(arguments: &Arguments, seed: u64) -> Settings {
    let validators = [3, 4, 4, 7, 1][(seed % 5) as usize];
    // Less than what a quorum can bear: one of four, or two of seven.
    let byzantine = match validators {
        4 if seed.is_multiple_of(2) => 1,
        7 => (seed / 5 % 3) as usize,
        _ => 0,
    };
    // Four validators decide with two votes in the quorum type of that size, so take five.
    let members = if validators == 4 { 5 } else { validators };
    // Consensus version 0 has no proposer in a new quorum of one.
    let others = if validators > 1 {
        (seed / 7 % 3) as usize
    } else {
        0
    };
    Settings {
        seed,
        validators: members,
        others,
        byzantine,
        crashes: !seed.is_multiple_of(4),
        lost_logs: byzantine == 0 && validators > 1 && seed % 3 != 2,
        silent_signers: (seed / 3).is_multiple_of(2),
        older_nodes: ((members + others) * usize::from(arguments.older_nodes)).div_ceil(100),
        partitions: !seed.is_multiple_of(3),
        quiet: seed.is_multiple_of(3),
        real_signatures: arguments.real_signatures,
        seconds: arguments.seconds,
        initial_height: if seed % 5 == 1 || seed.is_multiple_of(7) {
            10
        } else {
            1
        },
    }
}

fn main() -> ExitCode {
    let arguments = Arguments::parse();
    let mut total = Report::default();
    let mut failed = 0;
    for seed in arguments.seed..arguments.seed + arguments.runs {
        let settings = settings(&arguments, seed);
        let result = Cluster::new(settings.clone()).and_then(Cluster::run);
        match result {
            Ok(report) => {
                if arguments.verbose {
                    println!("seed {seed}: {report:?}");
                }
                total.height += report.height;
                total.round = total.round.max(report.round);
                total.crashes += report.crashes;
                total.lost_logs += report.lost_logs;
                total.replays += report.replays;
                total.asked_again += report.asked_again;
                total.skipped += report.skipped;
                total.signatures += report.signatures;
                total.evidence += report.evidence;
            }
            Err(reason) => {
                failed += 1;
                println!("seed {seed} failed with {settings:?}:\n  {reason}");
                if failed == 3 {
                    break;
                }
            }
        }
    }
    println!("{failed} runs failed; together: {total:?}");
    if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
