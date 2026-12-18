//! Per-wallet-*generation* shared state: the identity marker every handle to
//! one generation shares, that generation's lifecycle gate, and the
//! in-broadcast outpoint pins that fence a mid-dispatch transaction's inputs
//! against concurrent re-selection.

use std::collections::HashMap;
use std::ops::Deref;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use dashcore::{OutPoint, Transaction};
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock, RwLockReadGuard};
use zeroize::Zeroizing;

use super::balance::WalletBalance;

/// The state one wallet *generation* shares across every handle that names it.
///
/// A "generation" is one live in-memory instance of a logical wallet. Removing a wallet and
/// re-creating it under the same `wallet_id` produces a *different* generation: same id, same
/// shared multi-wallet `WalletManager` `Arc`, fresh `WalletGeneration`. `PlatformWalletManager`
/// builds exactly one of these per registration and clones the `Arc` into `PlatformWalletInfo`,
/// `PlatformWallet` and `CoreWallet`, so `Arc::ptr_eq` on it is the canonical generation identity
/// (see [`CoreWallet::is_same_generation`](super::CoreWallet::is_same_generation)).
///
/// # Why the balance and the lifecycle gate live in the *same* object
///
/// They are one indivisible fact — "which generation is this?" — and splitting them into two `Arc`s
/// threaded separately through ~15 construction sites would let a future site clone the identity
/// marker but mint a *fresh* gate. Two handles would then compare as the same generation while
/// excluding each other through different locks: teardown would take one gate, an in-flight payment
/// would hold the other, and the exclusion would silently vanish with nothing to fail. Keeping them
/// in one `Arc` makes that divergence unrepresentable — same generation is the same gate, by
/// construction.
///
/// [`Deref`] to [`WalletBalance`] keeps every existing lock-free balance read
/// (`generation.confirmed()`, `info.balance.locked()`, …) working unchanged.
#[derive(Debug)]
pub struct WalletGeneration {
    balance: WalletBalance,
    lifecycle: Arc<RwLock<()>>,
    in_broadcast: Arc<InBroadcastFences>,
    /// This session's key exchange wrapping key: per generation, so a wallet re-created under
    /// the same id asks the host's secure store again.
    key_exchange_wrapping_key: KeyExchangeWrappingKeySlot,
    /// Held for a whole key exchange sync, and for a whole read of the private contact requests
    /// written under exchanges: no two interleave on one wallet. Nothing a host calls on its UI
    /// path takes it (a secret's use, a find, an identity's removal or load).
    key_exchange_reads: tokio::sync::Mutex<()>,
    #[cfg(test)]
    settle_boundary_hook: SettleBoundaryHook,
}

/// Holder for the session's key exchange wrapping key, a newtype so [`WalletGeneration`] keeps
/// its derived [`Debug`] without printing the key.
///
/// The key is held with the session's epoch, which every forget advances: a key the host's store
/// gave before a forget returned is not kept after it ([`WalletGeneration::keep_key_exchange_wrapping_key`]).
/// `acquiring` lets one caller at a time ask the store, so two first uses never make two keys.
#[derive(Default)]
struct KeyExchangeWrappingKeySlot {
    held: Mutex<HeldWrappingKey>,
    acquiring: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct HeldWrappingKey {
    key: Option<Zeroizing<[u8; 32]>>,
    epoch: u64,
}

impl std::fmt::Debug for KeyExchangeWrappingKeySlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeyExchangeWrappingKeySlot(..)")
    }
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
    /// Dispatches currently *inside* the broadcaster await for this outpoint. Never expires while
    /// non-zero: a suspended dispatch keeps its inputs fenced no matter what else happens.
    dispatching: u32,
    pending: bool,
    observed_spent: bool,
}

impl InBroadcastFence {
    fn blocks(&self) -> bool {
        self.dispatching > 0 || self.pending
    }

    fn open_pending(&mut self) {
        if self.observed_spent {
            return;
        }
        self.pending = true;
    }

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
            key_exchange_wrapping_key: KeyExchangeWrappingKeySlot::default(),
            key_exchange_reads: tokio::sync::Mutex::new(()),
            #[cfg(test)]
            settle_boundary_hook: SettleBoundaryHook::default(),
        }
    }

    /// The key exchange wrapping key this session holds, if the host's secure store gave it.
    pub(crate) fn key_exchange_wrapping_key(&self) -> Option<Zeroizing<[u8; 32]>> {
        self.key_exchange_wrapping_key
            .held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .key
            .clone()
    }

    /// The session's epoch, which [`Self::forget_key_exchange_wrapping_key`] advances: read
    /// before asking the host's store, and handed to [`Self::keep_key_exchange_wrapping_key`].
    pub(crate) fn key_exchange_wrapping_key_epoch(&self) -> u64 {
        self.key_exchange_wrapping_key
            .held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .epoch
    }

    /// Holds `key` as this session's key exchange wrapping key, if no forget has happened since
    /// `epoch` was read; whether it holds it. A key the store gave while the host locked the
    /// wallet is not kept, nor used.
    pub(crate) fn keep_key_exchange_wrapping_key(
        &self,
        key: Zeroizing<[u8; 32]>,
        epoch: u64,
    ) -> bool {
        let mut held = self
            .key_exchange_wrapping_key
            .held
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if held.epoch != epoch {
            return false;
        }
        held.key = Some(key);
        true
    }

    /// Waits for, then holds, the wallet's key exchange reads (`key_exchange_reads`): released
    /// when the guard drops, a failed or cancelled read included.
    pub(crate) async fn lock_key_exchange_reads(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.key_exchange_reads.lock().await
    }

    /// Lets one caller at a time ask the host's store for the wrapping key: held across the ask,
    /// so that a second first use finds the key the first one got rather than making another.
    pub(crate) async fn acquire_key_exchange_wrapping_key(
        &self,
    ) -> tokio::sync::MutexGuard<'_, ()> {
        self.key_exchange_wrapping_key.acquiring.lock().await
    }

    /// Drops this session's key exchange wrapping key (zeroized) and advances the epoch, so the
    /// next use asks the host's secure store again and a key an ask still in flight gets is not
    /// kept.
    pub(crate) fn forget_key_exchange_wrapping_key(&self) {
        let mut held = self
            .key_exchange_wrapping_key
            .held
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        held.key = None;
        held.epoch = held.epoch.wrapping_add(1);
    }

    /// This generation's lock-free balance.
    pub fn balance(&self) -> &WalletBalance {
        &self.balance
    }

    /// Enter this generation's lifecycle gate as a *payment* operation.
    ///
    /// Shared: any number of payment operations on this generation (and every operation on every
    /// *other* generation) run concurrently. What it excludes is this generation's own teardown
    /// ([`teardown_guard`](Self::teardown_guard)), which is what makes a liveness observation
    /// ([`CoreWallet::is_current_generation`](super::CoreWallet::is_current_generation)) safe to
    /// act on: held across both the check and the action it gates, a removal cannot interleave
    /// between them.
    ///
    /// Callers must hold it across the check *and* the publication/network step, and must not
    /// already hold it (the `RwLock` is not reentrant, and because tokio's is write-preferring a
    /// queued teardown would deadlock the re-entry).
    ///
    /// # Lock ordering
    ///
    /// Always taken BEFORE the wallet-manager `RwLock`, never while holding it. Teardown takes it
    /// and then awaits the manager write lock; payment operations take it and then await the
    /// manager read lock. The order is total, so the two locks cannot deadlock.
    pub async fn payment_guard(&self) -> RwLockReadGuard<'_, ()> {
        self.lifecycle.read().await
    }

    pub(crate) async fn payment_guard_owned(&self) -> OwnedRwLockReadGuard<()> {
        Arc::clone(&self.lifecycle).read_owned().await
    }

    /// [`Self::payment_guard_owned`] without waiting: `None` when a teardown
    /// holds the gate or is queued for it (the lock is write-preferring, so a
    /// queued teardown takes the permits a reader would need).
    ///
    /// For a payment that reaches the gate already holding a lock that ranks
    /// after it, such as an asset-lock funding holding `shield_guard`:
    /// waiting there behind a queued teardown inverts the order, since the
    /// teardown can wait on an operation that waits on that lock. A `None`
    /// means the generation is being removed, which such a caller handles as
    /// it handles a removed one.
    pub(crate) fn try_payment_guard_owned(&self) -> Option<OwnedRwLockReadGuard<()>> {
        Arc::clone(&self.lifecycle).try_read_owned().ok()
    }

    /// Enter this generation's lifecycle gate as a *teardown*.
    ///
    /// Four operations take the gate *before* they sign and hold it through the signature, so
    /// teardown does wait for their signer: a DashPay profile write, and the shielded spends that
    /// sign with a host signer (a shield from a platform account, a shield from an identity, an
    /// identity created from the shielded pool). A funded asset-lock build holds it too, from
    /// before the build through its signature and broadcast, and a resume through its dispatch.
    /// Their signer must therefore return in bounded time; the FFI's signer gives up after its
    /// completion timeout.
    ///
    /// Returns an *owned* guard so it can outlive the `Arc<WalletGeneration>`
    /// binding it was taken from — the remover resolves the current generation in
    /// a retry loop and must carry the guard out of the iteration that found it.
    pub async fn teardown_guard(&self) -> OwnedRwLockWriteGuard<()> {
        Arc::clone(&self.lifecycle).write_owned().await
    }

    /// Recovers from a poisoned mutex rather than panicking: the guarded data is a plain count map
    /// with no invariant a partial write could break, and panicking here would strand every later
    /// build and dispatch on this generation. (Same policy as key-wallet's `ReservationSet`.)
    fn in_broadcast_lock(&self) -> MutexGuard<'_, HashMap<OutPoint, InBroadcastFence>> {
        self.in_broadcast.lock()
    }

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

    pub(crate) fn in_broadcast_conflict(&self, transaction: &Transaction) -> Option<OutPoint> {
        let mut pinned = self.in_broadcast_lock();
        pinned.retain(|_, fence| fence.blocks());
        transaction
            .input
            .iter()
            .map(|input| input.previous_output)
            .find(|outpoint| pinned.contains_key(outpoint))
    }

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

    /// Fence every coin in `outpoints` that a chain truncation handed back.
    ///
    /// The transaction that spent such a coin was mined once. The wallet has
    /// dropped its record, but the network still relays it and will normally
    /// mine it again, so a new spend of the coin would conflict with a
    /// transaction on the wire. The pending-spend phase therefore opens again
    /// and ends the way it always does: when the spend is observed. This
    /// holds for coins this generation never dispatched too — a spend made
    /// by another instance of the same wallet comes back identically.
    ///
    /// The cost: when the undone spend is never mined again, nothing reports
    /// the coin spent, and a send that selects it fails with the in-broadcast
    /// conflict until the wallet is restarted.
    pub(crate) fn fence_restored(&self, outpoints: impl IntoIterator<Item = OutPoint>) {
        let mut pinned = self.in_broadcast_lock();
        for outpoint in outpoints {
            let fence = pinned.entry(outpoint).or_default();
            fence.observed_spent = false;
            fence.pending = true;
        }
    }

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

    /// The generation this pin was taken on. A dispatch takes its
    /// [`payment_guard`](WalletGeneration::payment_guard) and checks it is
    /// still current before sending.
    pub(crate) fn generation(&self) -> &Arc<WalletGeneration> {
        &self.generation
    }

    pub(crate) fn settle_pending_spend(self) {
        drop(self);
    }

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
