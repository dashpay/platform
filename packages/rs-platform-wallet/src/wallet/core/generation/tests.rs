use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};

use dashcore::{OutPoint, Transaction, TxIn, Txid};

use super::{InBroadcastFences, InBroadcastProbe, WalletGeneration};

/// A minimal transaction spending exactly the given outpoints — the only
/// part of a transaction the pin machinery reads.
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

/// Settle a pin the way a dispatch that may have reached the network does:
/// the broadcaster returned something other than a definitive rejection.
fn settle_dispatched(generation: &Arc<WalletGeneration>, tx: &Transaction) {
    generation.pin_in_broadcast(tx).settle_pending_spend();
}

/// A held pin flags every input of the pinned transaction — and only
/// those — and dropping a pin whose fence was explicitly RELEASED clears
/// the conflict. Release models the one outcome that proves nothing was
/// sent: a definitive pre-send rejection.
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
        Some(a),
        "the conflict is reported for whichever input is fenced"
    );
    assert_eq!(
        generation.in_broadcast_conflict(&spending(&[unrelated])),
        None,
        "an unrelated input is untouched by the pin"
    );

    pin.settle_released();
    assert_eq!(
        generation.in_broadcast_conflict(&spending(&[a, b])),
        None,
        "a released pin frees its outpoints outright"
    );
}

/// Dropping a pin WITHOUT a definitive rejection keeps the fence. This is
/// the cancellation / unwind / suspension path, none of which proves the
/// transaction failed to reach the network.
#[test]
fn dropping_an_unreleased_pin_keeps_the_fence() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(3, 0);
    let tx = spending(&[a]);

    drop(generation.pin_in_broadcast(&tx));

    assert_eq!(
        generation.in_broadcast_conflict(&tx),
        Some(a),
        "an un-released pin must leave the outpoint fenced on drop"
    );
}

/// Once a definitive pre-send failure is ESTABLISHED, recording it on the
/// pin makes every later exit settle released — the cancellation-safe half
/// of `settle_released`. A rejection arm awaits its reservation cleanup
/// under the still-raised fence; if that future is dropped inside the await,
/// the pin must not fall back to its pending default and fence a
/// transaction proven never sent — nothing could ever observe that spend,
/// so nothing could ever clear the fence.
#[test]
fn a_recorded_release_verdict_survives_a_plain_drop() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(20, 0);
    let tx = spending(&[a]);

    let mut pin = generation.pin_in_broadcast(&tx);
    pin.settle_released_on_drop();

    // The pin is still live: its dispatching hold keeps the fence raised
    // across the cleanup the caller is awaiting.
    assert_eq!(
        generation.in_broadcast_conflict(&tx),
        Some(a),
        "recording the verdict must not lower the fence early — the \
             cleanup still runs under it"
    );

    // Cancellation strikes: the dispatch future is dropped mid-cleanup,
    // so the pin drops without reaching its explicit settle call.
    drop(pin);

    assert_eq!(
        generation.in_broadcast_conflict(&tx),
        None,
        "a pin whose released verdict was recorded must free its \
             outpoints on drop, not re-fence them as a pending spend"
    );
}

/// THE HEADLINE PROPERTY.
///
/// A pending-spend fence is not consulted against chain height at all, so
/// no amount of catch-up can retire it. A fence bounded at `height + N`
/// loses to a historical sync that advances the clock past the bound over
/// blocks mined BEFORE the dispatch.
///
/// `in_broadcast_conflict` takes no height, so this test states the
/// property the only way it can be stated: the fence survives
/// unboundedly many consultations and any amount of elapsed chain, and only
/// an observation clears it.
#[test]
fn a_pending_fence_is_immune_to_chain_progress() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(4, 0);
    let tx = spending(&[a]);

    settle_dispatched(&generation, &tx);

    // Stand in for an arbitrarily long catch-up: every build during it
    // consults the fence, and each consultation also reaps. None of them
    // may retire this entry.
    for _ in 0..10_000 {
        assert_eq!(
            generation.in_broadcast_conflict(&tx),
            Some(a),
            "no number of selections — i.e. no amount of chain progress — \
                 may retire a fence that has seen no observed spend"
        );
    }
}

/// The fence's real release: the wallet observes the outpoint spent by the
/// dispatch's OWN transaction.
#[test]
fn an_observed_spend_clears_the_fence() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(5, 0);
    let tx = spending(&[a]);

    settle_dispatched(&generation, &tx);
    assert_eq!(generation.in_broadcast_conflict(&tx), Some(a));

    generation.observe_spent([a]);

    assert_eq!(
        generation.in_broadcast_conflict(&tx),
        None,
        "observing the spend is what ends the fence"
    );
}

/// A COMPETING spend clears the fence too, and for the same reason: after
/// it the outpoint is out of this wallet's selectable set, so there is no
/// re-selection left that could race anything on the wire.
#[test]
fn a_competing_spend_also_clears_the_fence() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(6, 0);
    let ours = spending(&[a]);

    settle_dispatched(&generation, &ours);

    // A different transaction spending the same outpoint — the wallet sees
    // it and hands the outpoint over as spent.
    let competing = spending(&[a, outpoint(7, 0)]);
    generation.observe_spent(competing.input.iter().map(|i| i.previous_output));

    assert_eq!(generation.in_broadcast_conflict(&ours), None);
}

/// Observing spends the fence never knew about is a harmless no-op — block
/// processing hands over every spend it sees, and almost none of them
/// belong to a dispatch.
#[test]
fn observing_unfenced_outpoints_is_a_no_op() {
    let generation = Arc::new(WalletGeneration::new());
    let fenced = outpoint(8, 0);
    let tx = spending(&[fenced]);
    settle_dispatched(&generation, &tx);

    generation.observe_spent([outpoint(9, 0), outpoint(9, 1)]);
    generation.observe_spent([]);

    assert_eq!(
        generation.in_broadcast_conflict(&tx),
        Some(fenced),
        "unrelated observations must not disturb a live fence"
    );
}

/// The DISPATCHING phase never expires and is never released by an
/// observation: it tracks a live `InBroadcastPin`, so it ends at that pin's
/// drop and nowhere else. An observation arriving mid-dispatch (the SPV
/// path routinely beats the broadcaster's return) still suppresses the
/// pending phase the settle would otherwise open.
#[test]
fn a_mid_dispatch_observation_suppresses_the_pending_phase() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(10, 0);
    let tx = spending(&[a]);

    let pin = generation.pin_in_broadcast(&tx);
    generation.observe_spent([a]);

    assert_eq!(
        generation.in_broadcast_conflict(&tx),
        Some(a),
        "the dispatching hold outlives an observation — the pin is still live"
    );

    pin.settle_pending_spend();

    assert_eq!(
        generation.in_broadcast_conflict(&tx),
        None,
        "an already-observed spend must not be re-fenced by the settle, or \
             the map would carry a dead entry nothing could ever clear"
    );
    assert_eq!(
        generation.in_broadcast_fence_state(&a),
        None,
        "and the entry is reaped rather than left behind"
    );
}

/// THE UNIT-LEVEL ELAPSED-TIME REGRESSION.
///
/// A pending-spend fence carrying a one-hour monotonic deadline, with
/// `in_broadcast_conflict` retiring the fence on that deadline ALONE, is
/// unsound. Elapsed time is not evidence: the signed transaction is still
/// valid, and nothing about an hour passing proves no peer retained it. A
/// withholding DAPI endpoint or an hour-backgrounded app is then enough to
/// hand the input back to the next build, which signs a conflicting
/// transaction over inputs the original might still spend.
///
/// `test_elapse_time_based_release` means "let every timeout this fence
/// might carry come due, then tell me whether it is pending". Against a
/// deadline-bearing implementation it retires the fence and the assertion
/// below fails; against this one there is no deadline to bring due, so the
/// fence stands and only the observed spend at the end releases it.
#[test]
fn the_pending_fence_outlives_any_elapsed_deadline() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(11, 0);
    let tx = spending(&[a]);

    settle_dispatched(&generation, &tx);
    assert_eq!(generation.in_broadcast_conflict(&tx), Some(a));

    assert!(
        generation.test_elapse_time_based_release(&a),
        "the settled fence must be in the pending-spend phase"
    );

    assert_eq!(
        generation.in_broadcast_conflict(&tx),
        Some(a),
        "elapsed time must NOT retire a pending fence: the signed transaction \
             is still valid and may still be on the wire, so re-selecting its \
             input would sign a double spend"
    );

    // Evidence — and only evidence — releases it.
    generation.observe_spent([a]);
    assert_eq!(
        generation.in_broadcast_conflict(&tx),
        None,
        "an observed spend is what ends the pending phase"
    );
}

/// A dispatching pin is not in the pending phase at all: it is held by a
/// live in-flight dispatch, which no release condition of any kind touches
/// until the pin drops.
#[test]
fn a_dispatching_pin_is_not_in_the_pending_phase() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(12, 0);
    let tx = spending(&[a]);

    let pin = generation.pin_in_broadcast(&tx);
    assert!(
        !generation.test_elapse_time_based_release(&a),
        "a dispatching pin has not opened the pending phase"
    );
    assert_eq!(generation.in_broadcast_conflict(&tx), Some(a));

    drop(pin);
}

/// Two concurrent dispatches of the same transaction: the pin is COUNTED,
/// so the first completion must not unpin the second's in-flight send.
#[test]
fn pins_are_counted_per_outpoint() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(13, 0);
    let tx = spending(&[a]);

    let first = generation.pin_in_broadcast(&tx);
    let second = generation.pin_in_broadcast(&tx);

    first.settle_released();
    assert_eq!(
        generation.in_broadcast_conflict(&tx),
        Some(a),
        "one dispatch's rejection must not free another's in-flight inputs"
    );

    second.settle_released();
    assert_eq!(generation.in_broadcast_conflict(&tx), None);
}

/// Two dispatches of the same transaction settling in sequence: the second
/// settle must never UNDO the fence the first installed. With no deadline
/// to shorten, the property is simply that the phase stays open.
#[test]
fn a_second_settle_does_not_undo_the_first_fence() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(14, 0);
    let tx = spending(&[a]);

    settle_dispatched(&generation, &tx);
    assert_eq!(
        generation.in_broadcast_fence_state(&a),
        Some((0, true, false)),
        "a settled fence is pending, with no dispatch still in flight"
    );

    // A second, later dispatch of the same transaction.
    settle_dispatched(&generation, &tx);
    assert_eq!(
        generation.in_broadcast_fence_state(&a),
        Some((0, true, false)),
        "the second settle leaves the fence exactly as held — both \
             dispatches stay covered"
    );
    assert_eq!(generation.in_broadcast_conflict(&tx), Some(a));
}

/// Fences are per WALLET, and a generation that replaces another under the
/// same id INHERITS them.
///
/// A re-created wallet that got a fresh map would be the bug: the map would
/// go with the old generation while the transaction it protected stayed
/// valid and relayable, so the replacement could sign a conflicting spend
/// of the same outpoint. The end-to-end round trip through the manager is
/// `a_recreated_wallet_inherits_the_pending_fences_of_the_generation_it_replaces`;
/// this pins the mechanism.
#[test]
fn pins_cross_generations_of_the_same_wallet() {
    let fences = Arc::new(InBroadcastFences::default());
    let first = Arc::new(WalletGeneration::with_fences(Arc::clone(&fences)));
    let a = outpoint(15, 0);
    let tx = spending(&[a]);

    // A dispatch that reached the network: settled into the pending-spend
    // phase, awaiting an observed spend that has not arrived.
    settle_dispatched(&first, &tx);
    assert_eq!(first.in_broadcast_conflict(&tx), Some(a));

    // The wallet is removed and re-created under the same id.
    let second = Arc::new(WalletGeneration::with_fences(fences));
    assert_eq!(
        second.in_broadcast_conflict(&tx),
        Some(a),
        "the replacement generation must inherit the pending-spend fence — \
             the signed transaction it protects is still live"
    );

    // …and the inherited fence still answers only to EVIDENCE, observed
    // through whichever generation is current.
    second.observe_spent([a]);
    assert_eq!(
        second.in_broadcast_conflict(&tx),
        None,
        "an observed spend on the new generation clears what the old one installed"
    );
}

/// Inheritance is scoped to one wallet: two wallets' fence maps are
/// separate objects, so neither can block the other's builds.
#[test]
fn pins_do_not_cross_between_wallets() {
    let first = Arc::new(WalletGeneration::new());
    let second = Arc::new(WalletGeneration::new());
    let a = outpoint(15, 0);
    let tx = spending(&[a]);

    let _pin = first.pin_in_broadcast(&tx);

    assert_eq!(first.in_broadcast_conflict(&tx), Some(a));
    assert_eq!(
        second.in_broadcast_conflict(&tx),
        None,
        "another wallet's fence must not block this one's builds"
    );
}

/// Cleared entries are reaped on read, so the map carries no rows nothing
/// holds. What clears a row is an OBSERVED SPEND — never elapsed anything —
/// and the reap must not touch a row that still blocks, even one whose
/// transaction was dispatched arbitrarily long ago.
#[test]
fn cleared_fences_are_reaped_on_read_and_held_ones_are_not() {
    let generation = Arc::new(WalletGeneration::new());
    let (a, held) = (outpoint(16, 0), outpoint(18, 0));
    let tx = spending(&[a]);
    let held_tx = spending(&[held]);

    settle_dispatched(&generation, &tx);
    settle_dispatched(&generation, &held_tx);

    // `a`'s spend is observed while a dispatching pin still holds it, so
    // the row survives the observation and is reaped by the settle.
    let pin = generation.pin_in_broadcast(&tx);
    generation.observe_spent([a]);
    assert_eq!(
        generation.in_broadcast_fence_state(&a),
        Some((1, false, true)),
        "the observation retired the pending phase but not the live dispatch"
    );
    pin.settle_pending_spend();

    // Reading about an UNRELATED transaction still reaps.
    assert_eq!(
        generation.in_broadcast_conflict(&spending(&[outpoint(17, 0)])),
        None
    );
    assert_eq!(
        generation.in_broadcast_fence_state(&a),
        None,
        "the cleared entry must be gone from the map, not merely inert"
    );
    assert_eq!(
        generation.in_broadcast_conflict(&held_tx),
        Some(held),
        "and the reap must not take a fence that is still held"
    );
}

/// THE DISPATCHING→PENDING HANDOFF REGRESSION, MADE DETERMINISTIC.
///
/// The transition lifts the dispatching hold and opens the pending-spend
/// phase. If those two ever land in separate critical sections, an observer
/// in between sees the outpoint held by NOTHING and a build can select an
/// input whose transaction may be on the wire.
///
/// A regression that parks a manager writer and hopes the scheduler grants
/// it the lock inside a window a handful of instructions wide does not
/// reliably get it — it stays green against a split transition — so it
/// proves nothing.
///
/// This one is deterministic. [`WalletGeneration::on_next_settle_boundary`]
/// runs the observer AT the midpoint by construction — after the
/// dispatching hold is lifted, before the pending phase opens, so the
/// probe lands inside the torn state itself rather than before any fence
/// was touched — and the settling thread BLOCKS until the
/// observer has published what it saw, so there is no race to lose. The
/// observer probes with `try_lock`
/// ([`WalletGeneration::try_probe_in_broadcast`]) rather than blocking,
/// because a blocking read cannot distinguish "held across the whole
/// transition" — the property under test — from "granted after it".
///
/// Legal: `TransitionInProgress`. Illegal: `Free`, which is exactly what a
/// split transition would expose.
#[test]
fn the_settle_handoff_is_never_observable_half_done() {
    let generation = Arc::new(WalletGeneration::new());
    let a = outpoint(18, 0);
    let tx = spending(&[a]);

    let pin = generation.pin_in_broadcast(&tx);

    // Hand the observer its own generation handle; it runs on another
    // thread, woken exactly at the midpoint.
    let (at_midpoint_tx, at_midpoint_rx) = mpsc::channel::<()>();
    let (observed_tx, observed_rx) = mpsc::channel::<InBroadcastProbe>();
    let observer = std::thread::spawn({
        let generation = Arc::clone(&generation);
        move || {
            at_midpoint_rx.recv().expect("midpoint signal");
            let probe = generation.try_probe_in_broadcast(&a);
            observed_tx.send(probe).expect("publish observation");
        }
    });

    // At the midpoint: wake the observer and do not proceed until it has
    // published. That is what removes the scheduling race — the settle is
    // provably still in progress while the observation is taken.
    generation.on_next_settle_boundary(Box::new(move || {
        at_midpoint_tx.send(()).expect("wake observer");
        let probe = observed_rx.recv().expect("observation");
        assert_ne!(
            probe,
            InBroadcastProbe::Free,
            "the dispatching→pending handoff was observable half-done: the \
                 outpoint was held by nothing mid-transition, so a build could \
                 have selected an input whose transaction may be on the wire"
        );
    }));

    pin.settle_pending_spend();
    observer.join().expect("observer thread");

    // And the end state is a live fence, not merely an unobservable
    // transition into nothing.
    assert_eq!(
        generation.in_broadcast_conflict(&tx),
        Some(a),
        "the settled fence must be live once the transition completes"
    );
}

/// The settle-boundary hook is ONE-SHOT, so a test's handshake cannot be
/// re-entered by an unrelated later settle on the same generation.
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
