//! Event handler that releases in-broadcast input fences when the wallet
//! OBSERVES the fenced outpoints spent.
//!
//! This is the evidence half of the broadcast fence
//! ([`WalletGeneration::pin_in_broadcast`](super::WalletGeneration::pin_in_broadcast)).
//! The dispatch side installs a fence when a transaction may have reached the
//! network; this side takes it down when the wallet can actually see that the
//! outpoints are spent.

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

use arc_swap::ArcSwap;
use dash_spv::EventHandler;
use dashcore::OutPoint;

use crate::changeset::core_bridge::spent_outpoints;
use crate::events::{PlatformEventHandler, WalletEvent};
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;

/// Releases a wallet generation's in-broadcast fences as the wallet observes
/// the fenced outpoints spent.
///
/// # Why the fence needs this at all
///
/// A dispatch that returns anything but a definitive pre-send rejection leaves
/// its inputs fenced, because the broadcaster's return says "this may be on the
/// network", not "this wallet has seen the spend" — and on the
/// `DapiBroadcaster` path the two are far apart, since `sdk.execute` injects
/// nothing into local wallet state. Something has to end that fence, and
/// elapsed `last_processed_height` cannot be it: catch-up advances the chain
/// clock over blocks mined *before* the transaction was submitted, so an
/// ordinary historical sync would retire a fence without a shred of evidence
/// about the transaction it was protecting.
///
/// So the fence ends on the observation instead, and this handler is where the
/// observation arrives.
///
/// # Which events, and why these are the right ones
///
/// The two variants that carry spend-bearing transaction records, which are
/// exactly the two [`build_core_changeset`](crate::changeset::core_bridge)
/// derives [`CoreChangeSet::spent_utxos`](crate::changeset::CoreChangeSet)
/// from:
///
/// * [`WalletEvent::TransactionDetected`] — first sighting, typically the
///   mempool relay of the transaction this very wallet just dispatched. On the
///   DAPI path this is the moment the wallet learns its own send exists.
/// * [`WalletEvent::BlockProcessed`] — the `inserted` records, i.e. spends
///   arriving in a block (including the dispatch's own transaction confirming
///   without ever having been seen in the mempool).
///
/// `TransactionInstantLocked` and `ChainLockProcessed` are deliberately not
/// handled: they promote the finality of a record the wallet already has, and
/// the spend was already observed when that record first arrived. Handling them
/// would re-derive the same outpoints for no change.
///
/// Both spend shapes release, and the fence does not care which it saw — the
/// dispatch's own transaction, or a competing transaction spending the same
/// outpoint. After either one the outpoint is out of this wallet's selectable
/// set, so there is no re-selection left to race. See
/// [`WalletGeneration::observe_spent`](super::WalletGeneration::observe_spent).
///
/// # Lock discipline
///
/// Mirrors [`BalanceUpdateHandler`](super::BalanceUpdateHandler), for the same
/// reason: `on_wallet_event` is synchronous and runs inside SPV's block
/// processing, which holds the wallet-manager WRITE lock for the whole batch.
/// Resolving the generation through *that* lock would deadlock or silently drop
/// every event during initial sync, so this handler holds a handle on the
/// manager's `wallets` map instead. That map is an [`ArcSwap`], so the lookup
/// is wait-free and INFALLIBLE: a manager lifecycle write (wallet insert /
/// remove / load) publishes a new map without ever making a reader fail or
/// block. Releasing the fence then takes only the generation's `in_broadcast`
/// `std::sync::Mutex` for a few hash operations and never awaits.
///
/// The infallibility is what makes a deferral queue unnecessary here. Over a
/// `tokio::sync::RwLock` map, a `try_read` losing to a lifecycle writer would
/// have to queue the observation for the next delivered event — dropping it
/// is unacceptable, since `TransactionDetected` can be the ONLY spend-bearing
/// event a dispatch ever produces (InstantLock promotions carry no record
/// here by design, and an evicted or never-confirmed transaction inserts no
/// `BlockProcessed` record) and the pending-spend fence has no deadline
/// behind it, so one lost observation would fence an input for the manager's
/// lifetime. With a read that cannot fail there is no such window and nothing
/// to queue: every observation is applied at delivery.
///
/// One outcome stays terminal, deliberately: a wallet id that resolves to no
/// entry in the map is unregistered — a resolution, not contention, with
/// nothing to retry against.
///
/// The map is held through a [`Weak`], as in `BalanceUpdateHandler` and for
/// the same reason: a strong clone closes a cycle through the SPV runtime
/// that keeps every registered wallet, and its persister, alive after the
/// manager is dropped. The manager owns the map, and never replaces it, for
/// its whole lifetime, so the upgrade cannot fail while the manager exists.
/// It fails only after the manager, every coordinator and any `TxoReconciler`
/// holding the map have dropped, and SPV can still deliver events then only
/// after a dirty drop (no `shutdown`) or a shutdown whose SPV stop did not
/// complete. An observation for a wallet the host still holds is then
/// ignored, so its fences stay up until the process restarts. That is the
/// fail-safe direction: a fenced outpoint stays unselectable.
pub struct SpendObservationHandler {
    wallets: Weak<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
}

impl SpendObservationHandler {
    /// The caller must keep `wallets` alive for as long as the handler
    /// should observe spends: the handler holds only a [`Weak`] on it.
    pub fn new(wallets: &Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>) -> Self {
        Self {
            wallets: Arc::downgrade(wallets),
        }
    }

    /// Apply `observation` to its wallet's generation.
    ///
    /// The wallets-map read is a wait-free `ArcSwap` load — it cannot fail or
    /// block, so while the manager exists the observation is never deferred
    /// and never dropped. A wallet absent from the loaded map is unregistered:
    /// resolved, not contended. A map that no longer exists is the dirty-drop
    /// case in the type docs.
    fn observe(&self, wallet_id: WalletId, outpoints: Vec<OutPoint>) {
        // The wallets map, NOT the SPV-contended wallet_manager lock — see
        // the type docs.
        let Some(wallets) = self.wallets.upgrade() else {
            return;
        };
        if let Some(wallet) = wallets.load().get(&wallet_id) {
            wallet.generation().observe_spent(outpoints);
        }
    }
}

impl EventHandler for SpendObservationHandler {
    fn on_wallet_event(&self, event: &WalletEvent) {
        let Some(wallet_id) = observing_wallet(event) else {
            return;
        };
        let outpoints = observed_spends(event);
        if outpoints.is_empty() {
            return;
        }
        self.observe(*wallet_id, outpoints);
    }
}

impl PlatformEventHandler for SpendObservationHandler {}

/// The wallet whose fences `event` can retire, or `None` for a variant that
/// carries no spend.
fn observing_wallet(event: &WalletEvent) -> Option<&WalletId> {
    match event {
        WalletEvent::TransactionDetected { wallet_id, .. }
        | WalletEvent::BlockProcessed { wallet_id, .. } => Some(wallet_id),
        WalletEvent::TransactionInstantLocked { .. }
        | WalletEvent::ChainLockProcessed { .. }
        | WalletEvent::SyncHeightAdvanced { .. }
        | WalletEvent::TransactionsSwept { .. }
        | WalletEvent::ChainTruncated { .. } => None,
    }
}

/// Project a [`WalletEvent`] into the outpoints of ours it reports spent.
///
/// Split out of the handler so the projection — which decides *what counts as
/// observing a spend*, the fence's entire release condition — is unit-testable
/// without standing up a `PlatformWallet` and a manager, and so the dispatch
/// tests can drive the real projection rather than a hand-rolled stand-in.
///
/// Built on [`spent_outpoints`], the same per-record input walk that produces
/// [`CoreChangeSet::spent_utxos`](crate::changeset::CoreChangeSet), so the
/// fence and the persisted spent set cannot diverge.
pub(crate) fn observed_spends(event: &WalletEvent) -> Vec<dashcore::OutPoint> {
    match event {
        // First sighting — typically the mempool relay of the transaction this
        // wallet just dispatched. On the DAPI path this is the moment the
        // wallet learns its own send exists.
        WalletEvent::TransactionDetected { record, .. } => spent_outpoints(record).collect(),
        // Spends arriving in a block, including a dispatch's own transaction
        // confirming without ever having been seen in the mempool.
        //
        // `inserted` only: `updated` and `matured` re-emit records the wallet
        // already holds, whose spends were observed when they first arrived.
        WalletEvent::BlockProcessed { inserted, .. } => {
            inserted.iter().flat_map(spent_outpoints).collect()
        }
        // Finality promotions of records the wallet already holds, and a bare
        // watermark advance. No new spend in any of them — and note that the
        // watermark is precisely the "chain moved" signal that must NOT touch
        // a fence.
        WalletEvent::TransactionInstantLocked { .. }
        | WalletEvent::ChainLockProcessed { .. }
        | WalletEvent::SyncHeightAdvanced { .. } => Vec::new(),
        // A sweep names dead transactions, and the coins it DOES report —
        // `released_outpoints` — are the ones that came back free, the
        // opposite of a spend. The inputs it kept spent are exactly the ones
        // it does not name: the event carries txids, not records, so the held
        // set cannot be derived here at all. When the winner that settled
        // them is wallet-relevant, its own `TransactionDetected` /
        // `BlockProcessed` reports those spends and retires the fence
        // through the arms above; when it is not, this wallet never observes
        // the spend from any event, which is a gap this handler cannot close
        // without the loser's inputs travelling on the event.
        WalletEvent::TransactionsSwept { .. } => Vec::new(),
        // A truncation reports coins that became unspent again
        // (`restored_outpoints`), the opposite of a spend.
        // TODO(#5380): a fence already retired by a spend the truncation
        // undid is not re-armed.
        WalletEvent::ChainTruncated { .. } => Vec::new(),
    }
}

#[cfg(test)]
mod tests;
