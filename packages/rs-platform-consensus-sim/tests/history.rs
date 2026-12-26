//! Runs without Tenderdash: the first blocks of testnet with the digests Tenderdash computed,
//! and the verdicts it gave on damaged copies of them.
//!
//! `verdicts.txt` is written by
//! `reject tests/fixtures --oracle ORACLE --every 1 --heights 5 --record tests/fixtures/verdicts.txt`.

use std::collections::BTreeMap;
use std::path::Path;

use platform_consensus_sim::mutate::{cases, Case, Random};
use platform_consensus_sim::{corpus, engine_decides, history};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

fn records() -> Vec<corpus::Record> {
    let files = corpus::files(Path::new(FIXTURES)).expect("fixtures");
    corpus::read(&files[0]).expect("records")
}

#[test]
fn should_verify_recorded_blocks_as_tenderdash_did() {
    let records = records();
    let mut state = history::genesis(&records[0]).expect("genesis");
    for record in &records {
        state = history::advance(&state, record).expect("the same digests");
    }
    assert_eq!(state.last_height, records.len() as i64);
}

#[test]
fn should_decide_damaged_blocks_as_tenderdash_did() {
    let recorded = std::fs::read_to_string(format!("{FIXTURES}/verdicts.txt")).expect("verdicts");
    let recorded: BTreeMap<(i64, &str), &str> = recorded
        .lines()
        .map(|line| {
            let mut columns = line.split('\t');
            let mut next = || columns.next().expect("three columns");
            ((next().parse().expect("a height"), next()), next())
        })
        .collect();
    let records = records();
    let mut random = Random::new(1);
    let mut state = history::genesis(&records[0]).expect("genesis");
    let mut compared = 0;
    for record in records.iter().take(6) {
        if state.last_height > 0 {
            let case = Case::new(&state, record).expect("a case");
            for (name, mutation) in &cases() {
                let verdict = match engine_decides(&case.mutated(mutation.as_ref(), &mut random)) {
                    Ok(_) => "accepted",
                    Err(_) => "refused",
                };
                let height = state.last_height + 1;
                assert_eq!(
                    recorded.get(&(height, *name)),
                    Some(&verdict),
                    "{name} at height {height}"
                );
                compared += 1;
            }
        }
        state = history::advance(&state, record).expect("the same digests");
    }
    assert_eq!(compared, recorded.len());
}
