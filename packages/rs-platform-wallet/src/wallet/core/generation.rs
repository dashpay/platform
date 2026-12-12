//! Per-wallet-*generation* shared state: the identity marker every handle to
//! one generation shares, that generation's lifecycle gate, and the
//! in-broadcast outpoint pins that fence a mid-dispatch transaction's inputs
//! against concurrent re-selection.

use std::collections::HashMap;
use std::ops::Deref;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use dashcore::{OutPoint, Transaction};
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock, RwLockReadGuard};

use super::balance::WalletBalance;

/// The state one wallet *generation* shares across every handle that names it.
///
/// A "generation" is one live in-memory instance of a logical wallet. Removing a
/// wallet and re-creating it under the same `wallet_id` produces a *different*
/// generation: same id, same shared multi-wallet `WalletManager` `Arc`, fresh
/// `WalletGeneration`. `PlatformWalletManager` builds exactly one of these per
/// registration and clones the `Arc` into `PlatformWalletInfo`, `PlatformWallet`
/// and `CoreWallet`, so `Arc::ptr_eq` on it is the canonical generation identity
/// (see [`CoreWallet::is_same_generation`](super::CoreWallet::is_same_generation)).
///
/// # Why the balance and the lifecycle gate live in the *same* object
///
/// They are one indivisible fact — "which generation is this?" — and splitting
/// them into two `Arc`s threaded separately through ~15 construction sites would
/// let a future site clone the identity marker but mint a *fresh* gate. Two
/// handles would then compare as the same generation while excluding each other
/// through different locks: teardown would take one gate, an in-flight payment
/// would hold the other, and the exclusion would silently vanish with nothing to
/// fail. Keeping them in one `Arc` makes that divergence unrepresentable —
/// same generation is the same gate, by construction.
///
/// [`Deref`] to [`WalletBalance`] keeps every existing lock-free balance read
/// (`generation.confirmed()`, `info.balance.locked()`, …) working unchanged.
#[derive(Debug)]
pub struct WalletGeneration {
    balance: WalletBalance,
    /// This generation's lifecycle gate — held across whole *operations* rather
    /// than around individual state mutations.
    lifecycle: Arc<RwLock<()>>,
    /// Outpoints currently fenced against re-selection because a broadcast
    /// dispatch owns them ([`pin_in_broadcast`](Self::pin_in_broadcast)).
    in_broadcast: Arc<InBroadcastFences>,
    #[cfg(test)]
    settle_boundary_hook: SettleBoundaryHook,
}

/// Holder for the test-only settle-boundary hook.
#[cfg(test)]
#[derive(Default)]
struct SettleBoundaryHook(Mutex<Option<Box<dyn FnOnce() + Send>>>);

#[cfg(test)]
impl std::fmt::Debug for SettleBoundaryHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SettleBoundaryHook(..)")
    }
}

/// One wallet's in-broadcast fence map, shared by every
/// [`WalletGeneration`] ever registered under that wallet's id.
#[derive(Debug, Default)]
pub(crate) struct InBroadcastFences {
    fences: Mutex<HashMap<OutPoint, InBroadcastFence>>,
}

impl InBroadcastFences {
    fn lock(&self) -> MutexGuard<'_, HashMap<OutPoint, InBroadcastFence>> {
        self.fences.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One outpoint's broadcast fence — see `WalletGeneration::in_broadcast`.
#[derive(Debug, Default)]
struct InBroadcastFence {
    /// Dispatches currently *inside* the broadcaster await for this outpoint.
    /// Never expires while non-zero: a suspended dispatch keeps its inputs
    /// fenced no matter what else happens.
    dispatching: u32,
    pending: bool,
    observed_spent: bool,
}

impl InBroadcastFence {
    fn blocks(&self) -> bool {
        self.dispatching > 0 || self.pending
    }

    /// Open the pending-spend phase.
    fn open_pending(&mut self) {
        if self.observed_spent {
            return;
        }
        self.pending = true;
    }

    /// Record that the wallet observed this outpoint spent and retire the
    /// pending-spend phase.
    fn observe_spent(&mut self) {
        self.observed_spent = true;
        self.pending = false;
    }

    fn is_clear(&self) -> bool {
        self.dispatching == 0 && !self.pending
    }
}

/// How one dispatch's pending-spend phase settles when its [`InBroadcastPin`]
/// is dropped — see [`WalletGeneration::pin_in_broadcast`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum PendingSpendSettle {
    /// The transaction may be on the network — the broadcaster returned
    /// something other than a definitive pre-send rejection, or the dispatch
    /// stopped without returning at all (cancelled or unwound mid-`broadcast`).
    /// Both open the pending-spend phase, which then waits for an observed
    /// spend.
    ///
    /// The two cases need no distinction. A height-derived bound would need
    /// one — a cancelled dispatch has no post-await sample to anchor on, so it
    /// would have to fence unanchored and borrow a later selection's clock —
    /// but with no bound to anchor there is nothing to sample, and a `Drop`
    /// that can reach neither a lock nor an await settles identically to a
    /// normal return.
    #[default]
    Pending,
    /// A definitive pre-send rejection — the one outcome that proves the
    /// transaction never reached the network. No pending-spend phase at all.
    Released,
}

impl Default for WalletGeneration {
    fn default() -> Self {
        Self::new()
    }
}

impl WalletGeneration {
    /// A fresh generation with fences of its own: zeroed balance, uncontended
    /// gate, nothing pinned.
    pub fn new() -> Self {
        Self::with_fences(Arc::new(InBroadcastFences::default()))
    }

    pub(crate) fn with_fences(fences: Arc<InBroadcastFences>) -> Self {
        Self {
            balance: WalletBalance::new(),
            lifecycle: Arc::new(RwLock::new(())),
            in_broadcast: fences,
            #[cfg(test)]
            settle_boundary_hook: SettleBoundaryHook::default(),
        }
    }

    /// This generation's lock-free balance.
    pub fn balance(&self) -> &WalletBalance {
        &self.balance
    }

    /// Enter this generation's lifecycle gate as a *payment* operation.
    ///
    /// Shared: any number of payment operations on this generation (and every
    /// operation on every *other* generation) run concurrently. What it excludes
    /// is this generation's own teardown ([`teardown_guard`](Self::teardown_guard)),
    /// which is what makes a liveness observation
    /// ([`CoreWallet::is_current_generation`](super::CoreWallet::is_current_generation))
    /// safe to act on: held across both the check and the action it gates, a
    /// removal cannot interleave between them.
    ///
    /// Callers must hold it across the check *and* the publication/network step,
    /// and must not already hold it (the `RwLock` is not reentrant, and because
    /// tokio's is write-preferring a queued teardown would deadlock the
    /// re-entry).
    ///
    /// # Lock ordering
    ///
    /// Always taken BEFORE the wallet-manager `RwLock`, never while holding it.
    /// Teardown takes it and then awaits the manager write lock; payment
    /// operations take it and then await the manager read lock. The order is
    /// total, so the two locks cannot deadlock.
    pub async fn payment_guard(&self) -> RwLockReadGuard<'_, ()> {
        self.lifecycle.read().await
    }

    pub(crate) async fn payment_guard_owned(&self) -> OwnedRwLockReadGuard<()> {
        Arc::clone(&self.lifecycle).read_owned().await
    }

    /// Enter this generation's lifecycle gate as a *teardown*.
    ///
    /// Acquiring it waits for payment operations that have already entered their
    /// liveness-check/publish section. It does **not** wait for an operation
    /// still awaiting an external signer where that operation acquires the gate
    /// only *after* the signature returns, as the Core payments, contact
    /// requests and name trades do, precisely so an open signing prompt cannot
    /// stall teardown. Such a late finalizer then observes the removed
    /// generation at its liveness check and abandons instead of publishing.
    ///
    /// Four operations take the gate *before* they sign and hold it through
    /// the signature, so teardown does wait for their signer: a DashPay profile
    /// write, and the shielded spends that sign with a host signer (a shield
    /// from a platform account, a shield from an identity, an identity created
    /// from the shielded pool). Their signer must therefore return in bounded
    /// time; the FFI's signer gives up after its completion timeout.
    ///
    /// Returns an *owned* guard so it can outlive the `Arc<WalletGeneration>`
    /// binding it was taken from — the remover resolves the current generation in
    /// a retry loop and must carry the guard out of the iteration that found it.
    pub async fn teardown_guard(&self) -> OwnedRwLockWriteGuard<()> {
        Arc::clone(&self.lifecycle).write_owned().await
    }

    /// Recovers from a poisoned mutex rather than panicking: the guarded data
    /// is a plain count map with no invariant a partial write could break, and
    /// panicking here would strand every later build and dispatch on this
    /// generation. (Same policy as key-wallet's `ReservationSet`.)
    fn in_broadcast_lock(&self) -> MutexGuard<'_, HashMap<OutPoint, InBroadcastFence>> {
        self.in_broadcast.lock()
    }

    /// Pin `transaction`'s inputs as **in-broadcast** until the returned
    /// [`InBroadcastPin`] is dropped.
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

    /// The first of `transaction`'s inputs that is currently fenced by a
    /// broadcast dispatch, or `None` when the selection is clear.
    pub(crate) fn in_broadcast_conflict(&self, transaction: &Transaction) -> Option<OutPoint> {
        let mut pinned = self.in_broadcast_lock();
        pinned.retain(|_, fence| fence.blocks());
        transaction
            .input
            .iter()
            .map(|input| input.previous_output)
            .find(|outpoint| pinned.contains_key(outpoint))
    }

    /// Release the pending-spend fence on every outpoint in `outpoints` that
    /// this wallet has just OBSERVED spent.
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

    /// End one dispatch's hold on `outpoints` — the [`InBroadcastPin`] release
    /// half of [`pin_in_broadcast`](Self::pin_in_broadcast).
    fn unpin_in_broadcast(&self, outpoints: &[OutPoint], settle: PendingSpendSettle) {
        let mut pinned = self.in_broadcast_lock();
        for outpoint in outpoints {
            let Some(fence) = pinned.get_mut(outpoint) else {
                // Unreachable by construction — every pin inserts before its
                // guard can remove — but a miscount must not panic a Drop.
                debug_assert!(false, "unpin of an outpoint that was never pinned");
                continue;
            };
            fence.dispatching = fence.dispatching.saturating_sub(1);
            #[cfg(test)]
            self.fire_settle_boundary_hook();
            match settle {
                PendingSpendSettle::Pending => fence.open_pending(),
                PendingSpendSettle::Released => {}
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

    #[cfg(test)]
    pub(crate) fn test_elapse_time_based_release(&self, outpoint: &OutPoint) -> bool {
        self.in_broadcast_lock()
            .get(outpoint)
            .is_some_and(|fence| fence.pending)
    }

    #[cfg(test)]
    pub(crate) fn on_next_settle_boundary(&self, hook: Box<dyn FnOnce() + Send>) {
        *self
            .settle_boundary_hook
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(hook);
    }

    #[cfg(test)]
    pub(crate) fn try_probe_in_broadcast(&self, outpoint: &OutPoint) -> InBroadcastProbe {
        match self.in_broadcast.fences.try_lock() {
            Err(std::sync::TryLockError::WouldBlock) => InBroadcastProbe::TransitionInProgress,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => {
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
        let hook = self
            .settle_boundary_hook
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(hook) = hook {
            hook();
        }
    }
}

/// What [`WalletGeneration::try_probe_in_broadcast`] saw.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InBroadcastProbe {
    TransitionInProgress,
    Fenced,
    Free,
}

/// RAII guard for one dispatch's in-broadcast input fence — see
/// [`WalletGeneration::pin_in_broadcast`]. Dropping it (normal return,
/// unwind, or the dispatching future being cancelled mid-await) ends exactly
/// the dispatching hold that call took, count-wise, never another dispatch's.
pub(crate) struct InBroadcastPin {
    generation: Arc<WalletGeneration>,
    outpoints: Vec<OutPoint>,
    settle: PendingSpendSettle,
}

impl InBroadcastPin {
    pub(crate) fn is_on(&self, generation: &Arc<WalletGeneration>) -> bool {
        Arc::ptr_eq(&self.generation, generation)
    }

    pub(crate) fn settle_pending_spend(self) {
        drop(self);
    }

    /// Free the outpoints outright, consuming the pin, instead of leaving the
    /// pending-spend fence it installs by default.
    pub(crate) fn settle_released(mut self) {
        self.settle_released_on_drop();
        drop(self);
    }

    /// Record the released verdict on the pin WITHOUT dropping it — the
    /// cancellation-safe half of [`settle_released`](Self::settle_released).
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
mod tests;
