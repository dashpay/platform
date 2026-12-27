//! Runs small networks that order blocks ahead of running them. The `ahead` tool runs more of them.

use platform_consensus_safety::RecordStep;
use platform_consensus_sim::cluster::ahead::{AheadCluster, Cut, Report, Settings};

fn settings(seed: u64) -> Settings {
    Settings {
        seed,
        validators: 4,
        threshold: 3,
        masternodes: 4,
        quorums: vec![0],
        byzantine: 0,
        crashes: false,
        blackouts: false,
        bans: false,
        faults: false,
        kills: false,
        idle: false,
        patient: false,
        serial: false,
        careless: false,
        odd: false,
        draws: false,
        evidence_bytes: 512_000,
        slowness: 1,
        disk: 0,
        slow_disks: 0,
        halves: false,
        cut: None,
        outage: None,
        bad_network: false,
        returns: false,
        pace: 200,
        seconds: 20,
        trace: false,
    }
}

/// Runs networks with these settings, which fail when two nodes differ, when a validator signs
/// twice, when a serial run of the blocks differs, or when anything comes to a stop.
fn run(seeds: std::ops::RangeInclusive<u64>, change: impl Fn(&mut Settings)) -> Vec<Report> {
    seeds
        .map(|seed| {
            let mut settings = settings(seed);
            change(&mut settings);
            AheadCluster::new(settings)
                .and_then(AheadCluster::run)
                .unwrap_or_else(|failure| panic!("seed {seed}: {failure}"))
        })
        .collect()
}

fn sum(reports: &[Report], count: impl Fn(&Report) -> usize) -> usize {
    reports.iter().map(count).sum()
}

#[test]
fn should_order_blocks_while_earlier_ones_are_completed() {
    let reports = run(1..=2, |_| {});
    assert!(sum(&reports, |report| report.overlaps) > 0);
    assert_eq!(sum(&reports, |report| report.shortened), 0);
    let rounds = reports.iter().flat_map(|report| report.rounds.keys());
    assert_eq!(rounds.max(), Some(&0));
}

#[test]
fn should_hand_over_to_quorums_without_a_common_member_while_masternodes_are_banned() {
    let reports = run(1..=2, |settings| {
        settings.masternodes = 12;
        settings.quorums = vec![0, 4, 8];
        settings.bans = true;
    });
    assert!(sum(&reports, |report| report.handovers) >= 4);
}

#[test]
fn should_complete_the_same_blocks_after_crashes_and_blackouts() {
    let reports = run(1..=3, |settings| {
        settings.crashes = true;
        settings.blackouts = true;
        settings.bad_network = true;
    });
    assert!(sum(&reports, |report| report.crashes) > 0);
    assert!(sum(&reports, |report| report.replays) > 0);
    assert!(sum(&reports, |report| report.locked_blackouts) > 0);
}

#[test]
fn should_get_over_transactions_that_some_nodes_cannot_run() {
    let reports = run(4..=9, |settings| {
        settings.faults = true;
        settings.slowness = 4;
    });
    assert!(sum(&reports, |report| report.shortened) > 0);
}

#[test]
fn should_get_over_transactions_that_kill_every_node() {
    let reports = run(1..=8, |settings| settings.kills = true);
    assert!(sum(&reports, |report| report.shortened) > 0);
    assert!(sum(&reports, |report| report.crashes) > 0);
}

#[test]
fn should_go_on_beside_a_validator_that_votes_twice() {
    run(1..=3, |settings| {
        settings.byzantine = 1;
        settings.faults = true;
        settings.bad_network = true;
    });
}

#[test]
fn should_go_back_to_serial_blocks_and_forward_again() {
    let reports = run(1..=3, |settings| {
        settings.masternodes = 6;
        settings.quorums = vec![0, 1, 2];
        settings.returns = true;
        settings.crashes = true;
        settings.seconds = 40;
    });
    assert!(sum(&reports, |report| report.serial) > 0);
    assert!(sum(&reports, |report| report.activations) > 3);
}

#[test]
fn should_wait_for_transactions_and_come_back_from_a_power_cut_meanwhile() {
    let reports = run(1..=6, |settings| {
        settings.idle = true;
        settings.blackouts = true;
        settings.crashes = true;
    });
    assert!(sum(&reports, |report| report.crashes) > 0);
}

#[test]
fn should_order_transactions_that_came_during_a_power_cut() {
    let reports = run(1..=30, |settings| {
        settings.idle = true;
        settings.patient = true;
        settings.blackouts = true;
        settings.crashes = true;
        settings.slowness = 8;
    });
    assert!(sum(&reports, |report| report.crashes) > 0);
}

/// Networks in which one validator proposes orders with a chain lock that Dash Core does not know.
fn forge(seed: u64, careless: bool) -> Result<Report, String> {
    let settings = Settings {
        byzantine: 1,
        careless,
        ..settings(seed)
    };
    AheadCluster::new(settings)
        .and_then(AheadCluster::run)
        .map_err(|failure| failure.to_string())
}

#[test]
fn should_not_order_a_block_on_a_chain_lock_that_dash_core_does_not_know() {
    let careful: Vec<_> = (1..=8).map(|seed| forge(seed, false)).collect();
    let forged = careful.iter().map(|report| {
        let report = report
            .as_ref()
            .unwrap_or_else(|failure| panic!("{failure}"));
        report.forged
    });
    assert!(forged.sum::<usize>() > 0);
    // Nobody could complete such a block.
    assert!((1..=8).any(|seed| forge(seed, true).is_err()));
}

#[test]
fn should_go_on_after_orders_that_are_odd_in_any_field() {
    let reports = run(1..=12, |settings| {
        settings.byzantine = 1;
        settings.odd = true;
        settings.quorums = vec![0, 3];
        settings.masternodes = 7;
        settings.evidence_bytes *= (settings.seed % 2) as i64;
        settings.seconds = 40;
    });
    assert!(sum(&reports, |report| report.handovers) > 0);
    assert!(sum(&reports, |report| report.learned) > 0);
}

/// A block that this node built can be decided in the step after the one that decided its order.
#[test]
fn should_begin_a_height_as_its_log_says_after_a_decision_of_its_own_build() {
    run(9_501_319..=9_501_319, |settings| {
        settings.byzantine = 1;
        settings.idle = true;
        settings.patient = true;
        settings.crashes = true;
        settings.blackouts = true;
        settings.returns = true;
        settings.pace = 150;
        settings.seconds = 40;
    });
}

/// Its log holds votes of others, which it can only count with keys that it heard of late.
#[test]
fn should_know_late_keys_before_it_goes_through_its_log() {
    run(31_002_158..=31_002_158, |settings| {
        settings.byzantine = 1;
        settings.odd = true;
        settings.quorums = vec![0, 3];
        settings.masternodes = 7;
        settings.idle = true;
        settings.patient = true;
        settings.crashes = true;
        settings.blackouts = true;
        settings.kills = true;
        settings.returns = true;
        settings.slowness = 8;
        settings.pace = 150;
        settings.seconds = 40;
    });
}

/// One message for each vote would be more than all others together in a large quorum.
#[test]
fn should_tell_of_the_votes_on_orders_in_sets() {
    let reports = run(1..=1, |_| {});
    let count = |kind| {
        sum(&reports, |report| {
            report.messages.get(kind).map_or(0, |all| all.0)
        })
    };
    assert!(sum(&reports, |report| report.ordered) > 0);
    assert_eq!(sum(&reports, |report| report.single), 0);
    assert_eq!(sum(&reports, |report| report.repeated), 0);
    assert!(count("has votes") > 0);
    // The serial blocks before.
    assert!(count("has vote") > 0);
    assert!(count("has votes") < count("vote"));
}

/// Nobody else can give the vote of a node whose signer is silent, so the node asks for it until it
/// comes, on both chains.
#[test]
fn should_ask_again_for_the_signature_of_a_vote() {
    for count in [1, 2, 4] {
        let reports = run(1..=2, |settings| {
            settings.outage = Some((count, 6));
            settings.seconds = 30;
        });
        assert!(sum(&reports, |report| report.outages) > 0);
        assert!(sum(&reports, |report| report.asks) > 0, "{count}");
    }
}

/// The record is on the disk before a signature, and what led to it in the log. So a node that comes
/// back asks for the same signature, however many lose their power there at once, and nobody waits
/// for a vote that no one can give any more.
#[test]
fn should_sign_the_same_again_after_a_power_cut_at_a_signature() {
    let steps = [
        RecordStep::Proposal,
        RecordStep::Prevote,
        RecordStep::Precommit,
    ];
    for step in steps {
        for is_late in [false, true] {
            for (count, silence) in [(1, 1), (2, 0), (2, 1), (4, 0), (4, 1)] {
                let cut = Cut {
                    step,
                    is_late,
                    silence,
                };
                let reports = run(1..=1, |settings| {
                    settings.cut = Some((cut, count));
                    settings.seconds = 8;
                });
                assert!(sum(&reports, |report| report.cuts) > 0, "{cut:?} {count}");
            }
        }
    }
}
