//! Per-wallet-generation shared state: generation identity, lifecycle gate, and
//! wallet-scoped in-broadcast input fences.

use std::collections::HashMap;
use std::ops::Deref;
#[cfg(test)]
use std::sync::TryLockError;
use std::sync::{Arc, Mutex, MutexGuard};

use dashcore::{OutPoint, Transaction};
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock, RwLockReadGuard};

use super::balance::WalletBalance;
use crate::util::lock_unpoisoned;

/// State shared across every handle to one live in-memory wallet generation.
///
/// `Arc::ptr_eq` on this object is the canonical generation identity (a
/// remove-and-recreate under the same `wallet_id` mints a fresh one). Keeping
/// `balance` and `lifecycle` in one `Arc` makes identity/gate divergence
/// unrepresentable.
#[derive(Debug)]
pub struct WalletGeneration {
    balance: WalletBalance,
    /// Per-generation lifecycle gate: shared (`payment_guard`) for operations
    /// publishing handles or broadcasting after a liveness check; exclusive
    /// (`teardown_guard`) for removal + deferred-state sweep. Always acquired
    /// BEFORE `wallet_manager`'s `RwLock` (total lock order).
    lifecycle: Arc<RwLock<()>>,
    /// Wallet-scoped (inherited across remove/recreate for the same `wallet_id`,
    /// process-lifetime, not persisted) in-broadcast input fences.
    in_broadcast: Arc<InBroadcastFences>,
    #[cfg(test)]
    settle_boundary_hook: SettleBoundaryHook,
}

#[cfg(test)]
#[derive(Default)]
struct SettleBoundaryHook(Mutex<Option<Box<dyn FnOnce() + Send>>>);

#[cfg(test)]
impl std::fmt::Debug for SettleBoundaryHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SettleBoundaryHook(..)")
    }
}

/// One wallet's in-broadcast fence map, shared by every [`WalletGeneration`]
/// registered under that `wallet_id` so pending spends survive wallet recreation
/// within the same process (not persisted across process restart).
#[derive(Debug, Default)]
pub(crate) struct InBroadcastFences {
    fences: Mutex<HashMap<OutPoint, InBroadcastFence>>,
}

impl InBroadcastFences {
    fn lock(&self) -> MutexGuard<'_, HashMap<OutPoint, InBroadcastFence>> {
        lock_unpoisoned(&self.fences)
    }
}

/// Two-phase broadcast fence for one outpoint:
/// - `dispatching > 0`: live [`InBroadcastPin`] inside a broadcaster await.
/// - `pending`: transaction may be on the network; retired ONLY by observed
///   spend ([`WalletGeneration::observe_spent`]), never by elapsed height or time.
/// - `observed_spent`: suppresses re-opening `pending` when spend observation
///   beats broadcaster return (common on SPV).
#[derive(Debug, Default)]
struct InBroadcastFence {
    dispatching: u32,
    pending: bool,
    observed_spent: bool,
}

impl InBroadcastFence {
    fn blocks(&self) -> bool {
        self.dispatching > 0 || self.pending
    }

    fn open_pending(&mut self) {
        if !self.observed_spent {
            self.pending = true;
        }
    }

    fn observe_spent(&mut self) {
        self.observed_spent = true;
        self.pending = false;
    }

    fn is_clear(&self) -> bool {
        self.dispatching == 0 && !self.pending
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum PendingSpendSettle {
    /// Conservative default: covers accepted, ambiguous, cancelled, and unwound dispatches.
    #[default]
    Pending,
    /// Definitive pre-send failure: transaction provably never reached the network.
    Released,
}

impl Default for WalletGeneration {
    fn default() -> Self {
        Self::new()
    }
}

impl WalletGeneration {
    /// Fresh generation with an isolated fence map (production registration
    /// uses [`with_fences`](Self::with_fences) to inherit per-wallet fences).
    pub fn new() -> Self {
        Self::with_fences(Arc::new(InBroadcastFences::default()))
    }

    /// Fresh generation sharing `fences` with prior/future generations of the same wallet.
    pub(crate) fn with_fences(fences: Arc<InBroadcastFences>) -> Self {
        Self {
            balance: WalletBalance::new(),
            lifecycle: Arc::new(RwLock::new(())),
            in_broadcast: fences,
            #[cfg(test)]
            settle_boundary_hook: SettleBoundaryHook::default(),
        }
    }

    pub fn balance(&self) -> &WalletBalance {
        &self.balance
    }

    /// Shared lifecycle gate for payment operations. Must be taken BEFORE
    /// `wallet_manager`'s lock and is non-reentrant.
    pub async fn payment_guard(&self) -> RwLockReadGuard<'_, ()> {
        self.lifecycle.read().await
    }

    /// Owned variant of [`payment_guard`](Self::payment_guard).
    pub(crate) async fn payment_guard_owned(&self) -> OwnedRwLockReadGuard<()> {
        Arc::clone(&self.lifecycle).read_owned().await
    }

    /// Exclusive lifecycle gate for wallet removal and deferred-state sweep.
    pub async fn teardown_guard(&self) -> OwnedRwLockWriteGuard<()> {
        Arc::clone(&self.lifecycle).write_owned().await
    }

    fn in_broadcast_lock(&self) -> MutexGuard<'_, HashMap<OutPoint, InBroadcastFence>> {
        self.in_broadcast.lock()
    }

    /// Pin `transaction`'s inputs as in-broadcast until the returned
    /// [`InBroadcastPin`] drops. Installed atomically with the freshness check
    /// under `wallet_manager.read()`, and outlives that guard across the
    /// broadcaster await.
    pub(crate) fn pin_in_broadcast(self: &Arc<Self>, transaction: &Transaction) -> InBroadcastPin {
        let outpoints: Vec<OutPoint> = transaction
            .input
            .iter()
            .map(|input| input.previous_output)
            .collect();
        {
            let mut pinned = self.in_broadcast_lock();
            for outpoint in &outpoints {
                pinned.entry(*outpoint).or_default().dispatching += 1;
            }
        }
        InBroadcastPin {
            generation: Arc::clone(self),
            outpoints,
            settle: PendingSpendSettle::Pending,
        }
    }

    /// First input of `transaction` currently fenced by a broadcast dispatch,
    /// pruning cleared entries as a side effect. Takes no clock: fences retire
    /// only on observed spend.
    pub(crate) fn in_broadcast_conflict(&self, transaction: &Transaction) -> Option<OutPoint> {
        let mut pinned = self.in_broadcast_lock();
        pinned.retain(|_, fence| fence.blocks());
        transaction
            .input
            .iter()
            .map(|input| input.previous_output)
            .find(|outpoint| pinned.contains_key(outpoint))
    }

    /// Retire pending-spend fences for outpoints this wallet observed spent
    /// (by its own transaction or a competing one). Sync and non-blocking for
    /// use inside SPV's synchronous event handler.
    pub(crate) fn observe_spent(&self, outpoints: impl IntoIterator<Item = OutPoint>) {
        let mut pinned = self.in_broadcast_lock();
        for outpoint in outpoints {
            let Some(fence) = pinned.get_mut(&outpoint) else {
                continue;
            };
            fence.observe_spent();
            if fence.is_clear() {
                pinned.remove(&outpoint);
            }
        }
    }

    /// Atomically decrements `dispatching` and applies `settle` under one
    /// `in_broadcast` lock hold so the dispatching→pending handoff is never
    /// observable half-done.
    fn unpin_in_broadcast(&self, outpoints: &[OutPoint], settle: PendingSpendSettle) {
        let mut pinned = self.in_broadcast_lock();
        for outpoint in outpoints {
            let Some(fence) = pinned.get_mut(outpoint) else {
                debug_assert!(false, "unpin of an outpoint that was never pinned");
                continue;
            };
            fence.dispatching = fence.dispatching.saturating_sub(1);
            #[cfg(test)]
            self.fire_settle_boundary_hook();
            if settle == PendingSpendSettle::Pending {
                fence.open_pending();
            }
            if fence.is_clear() {
                pinned.remove(outpoint);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn in_broadcast_fence_state(
        &self,
        outpoint: &OutPoint,
    ) -> Option<(u32, bool, bool)> {
        self.in_broadcast_lock()
            .get(outpoint)
            .map(|fence| (fence.dispatching, fence.pending, fence.observed_spent))
    }

    /// Test harness for elapsed-time regressions: fences carry no deadline, so
    /// this mutates nothing and reports whether `outpoint` is pending.
    #[cfg(test)]
    pub(crate) fn test_elapse_time_based_release(&self, outpoint: &OutPoint) -> bool {
        self.in_broadcast_lock()
            .get(outpoint)
            .is_some_and(|fence| fence.pending)
    }

    #[cfg(test)]
    pub(crate) fn on_next_settle_boundary(&self, hook: Box<dyn FnOnce() + Send>) {
        *lock_unpoisoned(&self.settle_boundary_hook.0) = Some(hook);
    }

    #[cfg(test)]
    pub(crate) fn try_probe_in_broadcast(&self, outpoint: &OutPoint) -> InBroadcastProbe {
        match self.in_broadcast.fences.try_lock() {
            Err(TryLockError::WouldBlock) => InBroadcastProbe::TransitionInProgress,
            Err(TryLockError::Poisoned(poisoned)) => {
                Self::probe_entry(poisoned.into_inner().get(outpoint))
            }
            Ok(pinned) => Self::probe_entry(pinned.get(outpoint)),
        }
    }

    #[cfg(test)]
    fn probe_entry(fence: Option<&InBroadcastFence>) -> InBroadcastProbe {
        match fence {
            Some(fence) if fence.blocks() => InBroadcastProbe::Fenced,
            _ => InBroadcastProbe::Free,
        }
    }

    #[cfg(test)]
    fn fire_settle_boundary_hook(&self) {
        if let Some(hook) = lock_unpoisoned(&self.settle_boundary_hook.0).take() {
            hook();
        }
    }
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InBroadcastProbe {
    TransitionInProgress,
    Fenced,
    Free,
}

/// RAII guard for one dispatch's in-broadcast input fence.
///
/// Defaults to [`PendingSpendSettle::Pending`] on drop so cancelled or unwound
/// dispatches remain fenced until an observed spend; only a definitive pre-send
/// failure narrows it via [`settle_released`](Self::settle_released) or
/// [`settle_released_on_drop`](Self::settle_released_on_drop).
pub(crate) struct InBroadcastPin {
    generation: Arc<WalletGeneration>,
    outpoints: Vec<OutPoint>,
    settle: PendingSpendSettle,
}

impl InBroadcastPin {
    pub(crate) fn is_on(&self, generation: &Arc<WalletGeneration>) -> bool {
        Arc::ptr_eq(&self.generation, generation)
    }

    /// End the dispatching hold and leave the pending-spend fence open (same as dropping).
    pub(crate) fn settle_pending_spend(self) {
        drop(self);
    }

    /// Free the fenced outpoints outright; call ONLY on a definitive pre-send failure.
    pub(crate) fn settle_released(mut self) {
        self.settle_released_on_drop();
        drop(self);
    }

    /// Record the released verdict without lowering the dispatching hold yet, so
    /// awaited cleanup runs under the fence and cancellation inside it still releases.
    pub(crate) fn settle_released_on_drop(&mut self) {
        self.settle = PendingSpendSettle::Released;
    }
}

impl Drop for InBroadcastPin {
    fn drop(&mut self) {
        self.generation
            .unpin_in_broadcast(&self.outpoints, self.settle);
    }
}

impl Deref for WalletGeneration {
    type Target = WalletBalance;

    fn deref(&self) -> &WalletBalance {
        &self.balance
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{mpsc, Arc};

    use dashcore::Transaction;

    use super::{InBroadcastFences, InBroadcastProbe, WalletGeneration};
    use crate::wallet::core::test_helpers::{dummy_outpoint, spending_tx};

    fn settle_dispatched(generation: &Arc<WalletGeneration>, tx: &Transaction) {
        generation.pin_in_broadcast(tx).settle_pending_spend();
    }

    #[test]
    fn should_flag_pinned_inputs_and_settle_according_to_verdict() {
        let generation = Arc::new(WalletGeneration::new());
        let (a, b, unrelated) = (
            dummy_outpoint(1, 0),
            dummy_outpoint(1, 1),
            dummy_outpoint(2, 0),
        );

        let pin = generation.pin_in_broadcast(&spending_tx(&[a, b]));
        assert!(!generation.test_elapse_time_based_release(&a));
        assert_eq!(
            generation.in_broadcast_conflict(&spending_tx(&[a])),
            Some(a)
        );
        assert_eq!(
            generation.in_broadcast_conflict(&spending_tx(&[b])),
            Some(b)
        );
        assert_eq!(
            generation.in_broadcast_conflict(&spending_tx(&[unrelated, a])),
            Some(a)
        );
        assert_eq!(
            generation.in_broadcast_conflict(&spending_tx(&[unrelated])),
            None
        );

        pin.settle_released();
        assert_eq!(
            generation.in_broadcast_conflict(&spending_tx(&[a, b])),
            None
        );

        // Plain drop keeps the fence (cancellation/unwind default).
        let c = dummy_outpoint(3, 0);
        let tx_c = spending_tx(&[c]);
        drop(generation.pin_in_broadcast(&tx_c));
        assert_eq!(generation.in_broadcast_conflict(&tx_c), Some(c));

        // Recording release on drop keeps the hold while live, then frees on drop.
        let d = dummy_outpoint(20, 0);
        let tx_d = spending_tx(&[d]);
        let mut pin_d = generation.pin_in_broadcast(&tx_d);
        pin_d.settle_released_on_drop();
        assert_eq!(generation.in_broadcast_conflict(&tx_d), Some(d));
        drop(pin_d);
        assert_eq!(generation.in_broadcast_conflict(&tx_d), None);
    }

    #[test]
    fn should_retire_pending_fence_only_on_observed_spend_not_elapsed_time_or_reads() {
        let generation = Arc::new(WalletGeneration::new());
        let (a, b, other) = (
            dummy_outpoint(4, 0),
            dummy_outpoint(5, 0),
            dummy_outpoint(9, 0),
        );
        let tx_a = spending_tx(&[a]);
        let tx_b = spending_tx(&[b]);
        settle_dispatched(&generation, &tx_a);
        settle_dispatched(&generation, &tx_b);

        // Repeated conflict queries and elapsed-time hook never retire a pending fence.
        for _ in 0..100 {
            assert_eq!(generation.in_broadcast_conflict(&tx_a), Some(a));
        }
        assert!(generation.test_elapse_time_based_release(&a));
        assert_eq!(generation.in_broadcast_conflict(&tx_a), Some(a));

        // Unrelated observations are no-ops.
        generation.observe_spent([other, dummy_outpoint(9, 1)]);
        generation.observe_spent([]);
        assert_eq!(generation.in_broadcast_conflict(&tx_a), Some(a));

        // Own spend clears `a`; competing spend clears `b`.
        generation.observe_spent([a]);
        assert_eq!(generation.in_broadcast_conflict(&tx_a), None);

        let competing = spending_tx(&[b, dummy_outpoint(7, 0)]);
        generation.observe_spent(competing.input.iter().map(|i| i.previous_output));
        assert_eq!(generation.in_broadcast_conflict(&tx_b), None);
    }

    #[test]
    fn should_handle_mid_dispatch_observation_counting_and_reaping() {
        let generation = Arc::new(WalletGeneration::new());
        let (a, b, c, held) = (
            dummy_outpoint(10, 0),
            dummy_outpoint(13, 0),
            dummy_outpoint(14, 0),
            dummy_outpoint(18, 0),
        );
        let (tx_a, tx_b, tx_c, tx_held) = (
            spending_tx(&[a]),
            spending_tx(&[b]),
            spending_tx(&[c]),
            spending_tx(&[held]),
        );

        // Mid-dispatch observation suppresses pending phase without dropping live hold.
        let pin = generation.pin_in_broadcast(&tx_a);
        generation.observe_spent([a]);
        assert_eq!(
            generation.in_broadcast_fence_state(&a),
            Some((1, false, true))
        );
        assert_eq!(generation.in_broadcast_conflict(&tx_a), Some(a));
        pin.settle_pending_spend();
        assert_eq!(generation.in_broadcast_conflict(&tx_a), None);
        assert_eq!(generation.in_broadcast_fence_state(&a), None);

        // Pins are reference-counted per outpoint.
        let first = generation.pin_in_broadcast(&tx_b);
        let second = generation.pin_in_broadcast(&tx_b);
        first.settle_released();
        assert_eq!(generation.in_broadcast_conflict(&tx_b), Some(b));
        second.settle_released();
        assert_eq!(generation.in_broadcast_conflict(&tx_b), None);

        // Sequential settles keep the pending fence open.
        settle_dispatched(&generation, &tx_c);
        settle_dispatched(&generation, &tx_c);
        assert_eq!(
            generation.in_broadcast_fence_state(&c),
            Some((0, true, false))
        );
        assert_eq!(generation.in_broadcast_conflict(&tx_c), Some(c));

        // Reaping on unrelated read leaves held fences intact.
        settle_dispatched(&generation, &tx_held);
        assert_eq!(
            generation.in_broadcast_conflict(&spending_tx(&[dummy_outpoint(17, 0)])),
            None
        );
        assert_eq!(generation.in_broadcast_conflict(&tx_held), Some(held));
    }

    #[test]
    fn should_share_fences_across_generations_of_same_wallet_only() {
        let fences = Arc::new(InBroadcastFences::default());
        let first = Arc::new(WalletGeneration::with_fences(Arc::clone(&fences)));
        let other_wallet = Arc::new(WalletGeneration::new());
        let a = dummy_outpoint(15, 0);
        let tx = spending_tx(&[a]);

        settle_dispatched(&first, &tx);
        assert_eq!(first.in_broadcast_conflict(&tx), Some(a));
        assert_eq!(other_wallet.in_broadcast_conflict(&tx), None);

        let recreated = Arc::new(WalletGeneration::with_fences(fences));
        assert_eq!(recreated.in_broadcast_conflict(&tx), Some(a));
        recreated.observe_spent([a]);
        assert_eq!(recreated.in_broadcast_conflict(&tx), None);
    }

    #[test]
    fn should_never_expose_half_done_settle_handoff_and_fire_hook_once() {
        let generation = Arc::new(WalletGeneration::new());
        let a = dummy_outpoint(18, 0);
        let tx = spending_tx(&[a]);

        let pin = generation.pin_in_broadcast(&tx);
        let (at_midpoint_tx, at_midpoint_rx) = mpsc::channel::<()>();
        let (observed_tx, observed_rx) = mpsc::channel::<InBroadcastProbe>();
        let observer = std::thread::spawn({
            let generation = Arc::clone(&generation);
            move || {
                at_midpoint_rx.recv().expect("midpoint signal");
                observed_tx
                    .send(generation.try_probe_in_broadcast(&a))
                    .expect("publish observation");
            }
        });

        generation.on_next_settle_boundary(Box::new(move || {
            at_midpoint_tx.send(()).expect("wake observer");
            assert_ne!(
                observed_rx.recv().expect("observation"),
                InBroadcastProbe::Free,
                "dispatching→pending handoff must not expose an unfenced gap"
            );
        }));

        pin.settle_pending_spend();
        observer.join().expect("observer thread");
        assert_eq!(generation.in_broadcast_conflict(&tx), Some(a));

        // Hook is one-shot.
        let fired = Arc::new(AtomicUsize::new(0));
        let tx2 = spending_tx(&[dummy_outpoint(19, 0)]);
        generation.on_next_settle_boundary(Box::new({
            let fired = Arc::clone(&fired);
            move || {
                fired.fetch_add(1, Ordering::SeqCst);
            }
        }));
        settle_dispatched(&generation, &tx2);
        settle_dispatched(&generation, &tx2);
        assert_eq!(fired.load(Ordering::SeqCst), 1);
    }
}
