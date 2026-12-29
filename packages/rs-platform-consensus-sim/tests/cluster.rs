//! Runs a few small networks of the `simulate` tool.

use platform_consensus_sim::cluster::{Cluster, Report, Settings};

fn run(settings: Settings) -> Report {
    Cluster::new(settings)
        .and_then(Cluster::run)
        .expect("the network keeps its promises")
}

fn settings(seed: u64) -> Settings {
    Settings {
        seed,
        validators: 5,
        others: 1,
        byzantine: 0,
        crashes: true,
        lost_logs: false,
        silent_signers: false,
        older_nodes: 0,
        partitions: true,
        quiet: false,
        real_signatures: false,
        seconds: 40,
        initial_height: if seed.is_multiple_of(2) { 1 } else { 100 },
    }
}

#[test]
fn should_decide_the_same_blocks_through_crashes_and_splits() {
    let reports: Vec<_> = (1..=6).map(|seed| run(settings(seed))).collect();
    assert!(reports.iter().map(|report| report.replays).sum::<usize>() > 0);
}

#[test]
fn should_not_vote_twice_after_losing_the_log() {
    let reports: Vec<_> = (1..=12)
        .map(|seed| {
            run(Settings {
                lost_logs: true,
                ..settings(seed)
            })
        })
        .collect();
    assert!(reports.iter().map(|report| report.lost_logs).sum::<usize>() > 0);
}

#[test]
fn should_go_on_after_signers_gave_no_answer() {
    let reports: Vec<_> = (1..=12)
        .map(|seed| {
            run(Settings {
                crashes: seed % 2 == 0,
                silent_signers: true,
                ..settings(seed)
            })
        })
        .collect();
    let asked_again = reports.iter().map(|report| report.asked_again);
    assert!(asked_again.sum::<usize>() > 0);
}

#[test]
fn should_go_on_when_only_some_judge_repeated_blocks_by_their_time() {
    for seed in 1..=12 {
        run(Settings {
            older_nodes: [20, 50, 80][seed as usize % 3],
            silent_signers: seed % 2 == 0,
            ..settings(seed)
        });
    }
}

#[test]
fn should_put_votes_of_a_dishonest_validator_in_evidence() {
    let reports: Vec<_> = (1..=4)
        .map(|seed| {
            run(Settings {
                byzantine: 1,
                ..settings(seed)
            })
        })
        .collect();
    assert!(reports.iter().map(|report| report.evidence).sum::<usize>() > 0);
}

#[test]
fn should_decide_with_real_signatures() {
    let report = run(Settings {
        real_signatures: true,
        others: 0,
        seconds: 10,
        ..settings(3)
    });
    assert!(report.height > 0);
}
