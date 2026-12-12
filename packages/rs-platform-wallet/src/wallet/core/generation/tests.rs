use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};

use dashcore::{OutPoint, Transaction, TxIn, Txid};

use super::{InBroadcastFences, InBroadcastProbe, WalletGeneration};

fn spending(outpoints: &[OutPoint]) -> Transaction {
    Transaction {
        version: 2,
        lock_time: 0,
        input: outpoints
            .iter()
            .map(|outpoint| TxIn {
                previous_output: *outpoint,
                ..Default::default()
            })
            .collect(),
        output: Vec::new(),
        special_transaction_payload: None,
    }
}

fn outpoint(byte: u8, vout: u32) -> OutPoint {
    OutPoint::new(Txid::from([byte; 32]), vout)
}

fn settle_dispatched(generation: &Arc<WalletGeneration>, tx: &Transaction) {
    generation.pin_in_broadcast(tx).settle_pending_spend();
}

#[test]
fn pin_flags_inputs_until_dropped() {
    let generation = Arc::new(WalletGeneration::new());
    let (a, b, unrelated) = (outpoint(1, 0), outpoint(1, 1), outpoint(2, 0));
    let pinned_tx = spending(&[a, b]);

    let pin = generation.pin_in_broadcast(&pinned_tx);

    assert_eq!(generation.in_broadcast_conflict(&spending(&[a])), Some(a));
    assert_eq!(generation.in_broadcast_conflict(&spending(&[b])), Some(b));
    assert_eq!(
        generation.in_broadcast_conflict(&spending(&[unrelated, a])),
        Some(a)
    );
    assert_eq!(
        generation.in_broadcast_conflict(&spending(&[unrelated])),
        None
    );

    pin.settle_released();
    assert_eq!(generation.in_broadcast_conflict(&spending(&[a, b])), None);
}

#[test]
fn dropping_an_unreleased_pin_keeps_the_fence() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(3, 0);
    let tx = spending(&[a]);

    drop(generation.pin_in_broadcast(&tx));

    assert_eq!(generation.in_broadcast_conflict(&tx), Some(a));
}

#[test]
fn a_recorded_release_verdict_survives_a_plain_drop() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(20, 0);
    let tx = spending(&[a]);

    let mut pin = generation.pin_in_broadcast(&tx);
    pin.settle_released_on_drop();

    assert_eq!(generation.in_broadcast_conflict(&tx), Some(a));

    drop(pin);

    assert_eq!(generation.in_broadcast_conflict(&tx), None);
}

#[test]
fn a_pending_fence_is_immune_to_chain_progress() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(4, 0);
    let tx = spending(&[a]);

    settle_dispatched(&generation, &tx);

    for _ in 0..10_000 {
        assert_eq!(generation.in_broadcast_conflict(&tx), Some(a));
    }
}

#[test]
fn an_observed_spend_clears_the_fence() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(5, 0);
    let tx = spending(&[a]);

    settle_dispatched(&generation, &tx);
    assert_eq!(generation.in_broadcast_conflict(&tx), Some(a));

    generation.observe_spent([a]);

    assert_eq!(generation.in_broadcast_conflict(&tx), None);
}

#[test]
fn a_competing_spend_also_clears_the_fence() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(6, 0);
    let ours = spending(&[a]);

    settle_dispatched(&generation, &ours);

    let competing = spending(&[a, outpoint(7, 0)]);
    generation.observe_spent(competing.input.iter().map(|i| i.previous_output));

    assert_eq!(generation.in_broadcast_conflict(&ours), None);
}

#[test]
fn observing_unfenced_outpoints_is_a_no_op() {
    let generation = Arc::new(WalletGeneration::new());
    let fenced = outpoint(8, 0);
    let tx = spending(&[fenced]);
    settle_dispatched(&generation, &tx);

    generation.observe_spent([outpoint(9, 0), outpoint(9, 1)]);
    generation.observe_spent([]);

    assert_eq!(generation.in_broadcast_conflict(&tx), Some(fenced));
}

#[test]
fn a_mid_dispatch_observation_suppresses_the_pending_phase() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(10, 0);
    let tx = spending(&[a]);

    let pin = generation.pin_in_broadcast(&tx);
    generation.observe_spent([a]);

    assert_eq!(generation.in_broadcast_conflict(&tx), Some(a));

    pin.settle_pending_spend();

    assert_eq!(generation.in_broadcast_conflict(&tx), None);
    assert_eq!(generation.in_broadcast_fence_state(&a), None);
}

#[test]
fn the_pending_fence_outlives_any_elapsed_deadline() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(11, 0);
    let tx = spending(&[a]);

    settle_dispatched(&generation, &tx);
    assert_eq!(generation.in_broadcast_conflict(&tx), Some(a));

    assert!(generation.test_elapse_time_based_release(&a));

    assert_eq!(generation.in_broadcast_conflict(&tx), Some(a));

    generation.observe_spent([a]);
    assert_eq!(generation.in_broadcast_conflict(&tx), None);
}

#[test]
fn a_dispatching_pin_is_not_in_the_pending_phase() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(12, 0);
    let tx = spending(&[a]);

    let pin = generation.pin_in_broadcast(&tx);
    assert!(!generation.test_elapse_time_based_release(&a));
    assert_eq!(generation.in_broadcast_conflict(&tx), Some(a));

    drop(pin);
}

#[test]
fn pins_are_counted_per_outpoint() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(13, 0);
    let tx = spending(&[a]);

    let first = generation.pin_in_broadcast(&tx);
    let second = generation.pin_in_broadcast(&tx);

    first.settle_released();
    assert_eq!(generation.in_broadcast_conflict(&tx), Some(a));

    second.settle_released();
    assert_eq!(generation.in_broadcast_conflict(&tx), None);
}

#[test]
fn a_second_settle_does_not_undo_the_first_fence() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(14, 0);
    let tx = spending(&[a]);

    settle_dispatched(&generation, &tx);
    assert_eq!(
        generation.in_broadcast_fence_state(&a),
        Some((0, true, false))
    );

    settle_dispatched(&generation, &tx);
    assert_eq!(
        generation.in_broadcast_fence_state(&a),
        Some((0, true, false))
    );
    assert_eq!(generation.in_broadcast_conflict(&tx), Some(a));
}

#[test]
fn pins_cross_generations_of_the_same_wallet() {
    let fences = Arc::new(InBroadcastFences::default());
    let first = Arc::new(WalletGeneration::with_fences(Arc::clone(&fences)));
    let a = outpoint(15, 0);
    let tx = spending(&[a]);

    settle_dispatched(&first, &tx);
    assert_eq!(first.in_broadcast_conflict(&tx), Some(a));

    let second = Arc::new(WalletGeneration::with_fences(fences));
    assert_eq!(second.in_broadcast_conflict(&tx), Some(a));

    second.observe_spent([a]);
    assert_eq!(second.in_broadcast_conflict(&tx), None);
}

#[test]
fn pins_do_not_cross_between_wallets() {
    let first = Arc::new(WalletGeneration::new());
    let second = Arc::new(WalletGeneration::new());
    let a = outpoint(15, 0);
    let tx = spending(&[a]);

    let _pin = first.pin_in_broadcast(&tx);

    assert_eq!(first.in_broadcast_conflict(&tx), Some(a));
    assert_eq!(second.in_broadcast_conflict(&tx), None);
}

#[test]
fn cleared_fences_are_reaped_on_read_and_held_ones_are_not() {
    let generation = Arc::new(WalletGeneration::new());
    let (a, held) = (outpoint(16, 0), outpoint(18, 0));
    let tx = spending(&[a]);
    let held_tx = spending(&[held]);

    settle_dispatched(&generation, &tx);
    settle_dispatched(&generation, &held_tx);

    let pin = generation.pin_in_broadcast(&tx);
    generation.observe_spent([a]);
    assert_eq!(
        generation.in_broadcast_fence_state(&a),
        Some((1, false, true))
    );
    pin.settle_pending_spend();

    assert_eq!(
        generation.in_broadcast_conflict(&spending(&[outpoint(17, 0)])),
        None
    );
    assert_eq!(generation.in_broadcast_fence_state(&a), None);
    assert_eq!(generation.in_broadcast_conflict(&held_tx), Some(held));
}

#[test]
fn the_settle_handoff_is_never_observable_half_done() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(18, 0);
    let tx = spending(&[a]);

    let pin = generation.pin_in_broadcast(&tx);

    let (at_midpoint_tx, at_midpoint_rx) = mpsc::channel::<()>();
    let (observed_tx, observed_rx) = mpsc::channel::<InBroadcastProbe>();
    let observer = std::thread::spawn({
        let generation = Arc::clone(&generation);
        move || {
            at_midpoint_rx.recv().unwrap();
            let probe = generation.try_probe_in_broadcast(&a);
            observed_tx.send(probe).unwrap();
        }
    });

    // At the midpoint: wake the observer and do not proceed until it has
    // published. That is what removes the scheduling race — the settle is
    // provably still in progress while the observation is taken.
    generation.on_next_settle_boundary(Box::new(move || {
        at_midpoint_tx.send(()).unwrap();
        let probe = observed_rx.recv().unwrap();
        assert_ne!(probe, InBroadcastProbe::Free);
    }));

    pin.settle_pending_spend();
    observer.join().unwrap();

    assert_eq!(generation.in_broadcast_conflict(&tx), Some(a));
}

#[test]
fn the_settle_boundary_hook_fires_once() {
    let generation = Arc::new(WalletGeneration::new());
    let fired = Arc::new(AtomicUsize::new(0));
    let tx = spending(&[outpoint(19, 0)]);

    generation.on_next_settle_boundary(Box::new({
        let fired = Arc::clone(&fired);
        move || {
            fired.fetch_add(1, Ordering::SeqCst);
        }
    }));

    settle_dispatched(&generation, &tx);
    settle_dispatched(&generation, &tx);

    assert_eq!(fired.load(Ordering::SeqCst), 1);
}
