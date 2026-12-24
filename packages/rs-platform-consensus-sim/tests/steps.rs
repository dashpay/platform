//! Replays runs of the state machine that were compared with Tenderdash v3.0.0-dev.1's.

use platform_consensus_sim::steps::{compare, Recording};

/// Written by `steps --oracle … --record`.
const RECORDED: &str = include_str!("fixtures/steps.txt");
/// Written by `steps --oracle … --edges --seed 7001 --runs 6 --steps 150 --record`.
const RECORDED_AT_EDGES: &str = include_str!("fixtures/steps-edges.txt");

fn replay(recorded: &str, edges: bool) {
    for run in recorded.lines() {
        let mut digests = run.split_whitespace();
        let seed = digests.next().and_then(|seed| seed.parse().ok());
        let seed: u64 = seed.expect("a seed");
        let steps = digests.clone().count() - 1;
        let (_, difference) =
            compare(&mut Recording(digests), seed, steps, edges).expect("the run is complete");
        assert!(difference.is_none(), "seed {seed}: {difference:#?}");
    }
}

#[test]
fn should_do_what_tenderdash_did_with_the_same_inputs() {
    replay(RECORDED, false);
}

#[test]
fn should_do_what_tenderdash_did_at_the_edges() {
    replay(RECORDED_AT_EDGES, true);
}
