//! Run with `cargo test --release -p drive-abci --lib verification_bench -- --ignored --nocapture --test-threads=1`.
//! Each SHIELDED line is JSON. Setup, proving and result checks are outside the timers.

mod admission;
mod bundles;
mod pairs;

use super::super::test_helpers::{
    get_proving_key, insert_anchor_into_state, serialize_authorized_bundle_u64,
    set_pool_total_balance, setup_platform,
};
use super::{compute_platform_sighash, warmup_shielded_verifying_key};
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::{state::state_error::StateError, ConsensusError};
use dpp::serialization::PlatformSerializable;
use dpp::shielded::{builder::SpendableNote, compute_minimum_shielded_fee};
use dpp::state_transition::{
    shielded_transfer_transition::{v0::ShieldedTransferTransitionV0, ShieldedTransferTransition},
    StateTransition,
};
use dpp::version::PlatformVersion;
use grovedb_commitment_tree::{
    Anchor, Authorized, Builder, Bundle, BundleType, ClientMemoryCommitmentTree, DashMemo,
    ExtractedNoteCommitment, FullViewingKey, Note, NoteValue, Position, RandomSeed, Retention, Rho,
    Scope, SpendAuthorizingKey, SpendingKey,
};
use rand::{rngs::StdRng, SeedableRng};
use rayon::prelude::*;
use serde_json::{json, Value};
use std::time::Instant;

type Transfer = ShieldedTransferTransitionV0;
type Node = TempPlatform<MockCoreRPCLike>;
type Signed = Bundle<Authorized, i64, DashMemo>;
const NOTE_VALUE: u64 = 5_000_000_000;
const BLOCK_BYTES: usize = 2 * 1024 * 1024;

fn sample(mut verify: impl FnMut() -> bool, expected: bool) -> Vec<u64> {
    assert_eq!(verify(), expected);
    (0..30)
        .map(|_| {
            let start = Instant::now();
            let ok = verify();
            let elapsed = start.elapsed();
            assert_eq!(ok, expected);
            elapsed.as_nanos() as u64
        })
        .collect()
}

fn report(mut case: Value, samples: &[u64]) {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let n = sorted.len();
    let percentile = |p: usize| sorted[(p * n).div_ceil(100) - 1];
    case["protocol"] = json!(PlatformVersion::latest().protocol_version);
    case["cores"] = json!(std::thread::available_parallelism().unwrap().get());
    case["samples_ns"] = json!(samples);
    case["summary_ns"] = json!({"min": sorted[0], "p50": percentile(50), "p95": percentile(95),
        "max": sorted[n-1], "mean": sorted.iter().sum::<u64>() as f64/n as f64});
    eprintln!("SHIELDED {case}");
}

fn notes(fvk: &FullViewingKey, n: usize, seed: u64) -> (Anchor, Vec<SpendableNote>) {
    let address = fvk.address_at(0u32, Scope::External);
    let mut tree = ClientMemoryCommitmentTree::new(1);
    let mut notes = Vec::new();
    for i in 0..n {
        let mut bytes = [0; 32];
        bytes[..8].copy_from_slice(&seed.to_le_bytes());
        bytes[8] = (i + 1) as u8;
        let rho = Rho::from_bytes(&bytes).unwrap();
        let rseed = RandomSeed::from_bytes([42; 32], &rho).unwrap();
        let note = Note::from_parts(address, NoteValue::from_raw(NOTE_VALUE), rho, rseed).unwrap();
        tree.append(
            ExtractedNoteCommitment::from(note.commitment()).to_bytes(),
            Retention::Marked,
        )
        .unwrap();
        notes.push(note);
    }
    tree.checkpoint(0).unwrap();
    let spends = notes
        .into_iter()
        .enumerate()
        .map(|(i, note)| SpendableNote {
            note,
            merkle_path: tree.witness(Position::from(i as u64), 0).unwrap().unwrap(),
        })
        .collect();
    (tree.anchor().unwrap(), spends)
}

fn spending_bundle(fvk: &FullViewingKey, n: usize, seed: u64, debit: u64) -> Builder<DashMemo> {
    let (anchor, spends) = notes(fvk, n, seed);
    let mut builder = Builder::<DashMemo>::new(BundleType::DEFAULT, anchor);
    for (i, spend) in spends.into_iter().enumerate() {
        builder
            .add_spend(fvk.clone(), spend.note, spend.merkle_path)
            .unwrap();
        let amount = if i == 0 {
            NOTE_VALUE - debit
        } else {
            NOTE_VALUE
        };
        builder
            .add_output(
                None,
                fvk.address_at(0u32, Scope::External),
                NoteValue::from_raw(amount),
                [0; 36],
            )
            .unwrap();
    }
    builder
}

fn prove_transfer(n: usize, seed: u64) -> Transfer {
    let mut rng = StdRng::seed_from_u64(seed);
    let sk = SpendingKey::from_bytes([7; 32]).unwrap();
    let fvk = FullViewingKey::from(&sk);
    let ask = SpendAuthorizingKey::from(&sk);
    let fee = compute_minimum_shielded_fee(n, PlatformVersion::latest()).unwrap();
    let builder = spending_bundle(&fvk, n, seed, fee);
    let (unsigned, _) = builder.build::<i64>(&mut rng).unwrap().unwrap();
    let sighash = compute_platform_sighash(&unsigned.commitment().into(), &[]);
    let signed: Signed = orchard_prover::create_proof(unsigned, get_proving_key(), &mut rng)
        .unwrap()
        .apply_signatures(rng, sighash, &[ask])
        .unwrap();
    let (actions, value_balance, anchor, proof, binding_signature) =
        serialize_authorized_bundle_u64(&signed);
    assert_eq!(actions.len(), n);
    assert_eq!(value_balance, fee);
    Transfer {
        actions,
        value_balance,
        anchor,
        proof,
        binding_signature,
    }
}

fn encode(tx: Transfer) -> Vec<u8> {
    StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(tx))
        .serialize_to_bytes()
        .unwrap()
}

// Change the low bit of the last scalar. Preserve the transcript's length and
// canonical encodings so verification reaches the final algebraic check.
fn corrupt(bytes: &mut [u8]) {
    let offset = bytes.len() - 32;
    bytes[offset] ^= 1;
}

fn assert_invalid(errors: &[ConsensusError]) {
    assert!(
        matches!(errors,[ConsensusError::StateError(StateError::InvalidShieldedProofError(e))]
        if e.message().contains("bundle verification failed")),
        "{errors:?}"
    );
}

fn time_block(
    node: &Node,
    block: &[Vec<u8>],
    shape: &Value,
    invalid: Option<usize>,
    admission: Option<&[u8]>,
) {
    let state = node.state.load();
    let mut samples = Vec::new();
    let mut background_calls = Vec::new();
    let runs = if block.len() == 1 { 10 } else { 3 };
    for _ in 0..runs {
        // Dropping a fresh transaction per sample restores all nullifiers and balances.
        let tx = node.drive.grove.start_transaction();
        let run = || {
            let start = Instant::now();
            let result = node
                .process_raw_state_transitions(
                    block,
                    &state,
                    &BlockInfo::default(),
                    &tx,
                    PlatformVersion::latest(),
                    false,
                    None,
                )
                .unwrap();
            (start.elapsed().as_nanos() as u64, result)
        };
        let (ns, result) = if let Some(raw) = admission {
            let (sample, calls) = admission::alongside(node, raw, run);
            background_calls.push(calls);
            sample
        } else {
            run()
        };
        samples.push(ns);
        assert_eq!(result.execution_results().len(), block.len());
        for (index, outcome) in result.execution_results().iter().enumerate() {
            if Some(index) == invalid {
                let StateTransitionExecutionResult::UnpaidConsensusError(e) = outcome else {
                    panic!("{outcome:?}")
                };
                assert_invalid(std::slice::from_ref(e));
            } else {
                assert!(
                    matches!(
                        outcome,
                        StateTransitionExecutionResult::SuccessfulExecution { .. }
                    ),
                    "{index}: {outcome:?}"
                );
            }
        }
    }
    let mut case = shape.clone();
    case["path"] = json!("block");
    case["transactions"] = json!(block.len());
    case["bytes"] = json!(block.iter().map(Vec::len).sum::<usize>());
    case["invalid_index"] = json!(invalid);
    case["background_calls"] = json!(background_calls);
    report(case, &samples);
}

#[test]
#[ignore = "release benchmark"]
fn should_measure_shielded_blocks() {
    if cfg!(debug_assertions) {
        panic!("run with --release");
    }
    warmup_shielded_verifying_key();
    for n in [16, 2] {
        let shape = json!({"actions": n});
        let node = setup_platform();
        let start = Instant::now();
        let mut first = prove_transfer(n, 0);
        let valid = encode(first.clone());
        let count = BLOCK_BYTES / valid.len();
        let mut block = vec![valid];
        set_pool_total_balance(&node, NOTE_VALUE * (count * n) as u64);
        insert_anchor_into_state(&node, &first.anchor);
        time_block(&node, &block, &shape, None, None);
        corrupt(&mut first.proof);
        let bad = encode(first);
        if n == 16 {
            time_block(&node, std::slice::from_ref(&bad), &shape, Some(0), None);
        }
        // Bound the number of simultaneous provers and keep them out of timed sections.
        for from in (1..count).step_by(8) {
            let batch: Vec<_> = (from..count.min(from + 8))
                .into_par_iter()
                .map(|i| prove_transfer(n, i as u64))
                .collect();
            for transfer in batch {
                insert_anchor_into_state(&node, &transfer.anchor);
                let bytes = encode(transfer);
                assert_eq!(bytes.len(), block[0].len());
                block.push(bytes);
            }
            eprintln!(
                "Prepared {}/{count} transfers of {n} actions in {:?}",
                block.len(),
                start.elapsed()
            );
        }
        assert_eq!(block.len(), count);
        time_block(&node, &block, &shape, None, None);
        if n == 16 {
            time_block(&node, &block, &shape, None, Some(&bad));
            block[0] = bad;
            time_block(&node, &block, &shape, Some(0), None);
            block.swap(0, count - 1);
            time_block(&node, &block, &shape, Some(count - 1), None);
        }
    }
}
