//! Event handler that releases in-broadcast input fences when the wallet
//! OBSERVES the fenced outpoints spent, and tells a send in flight that its
//! transaction was swept.

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

use arc_swap::ArcSwap;
use dash_spv::EventHandler;

use crate::changeset::core_bridge::spent_outpoints;
use crate::events::{PlatformEventHandler, WalletEvent};
use crate::wallet::core::WalletGeneration;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;

/// Release a generation's broadcast fences when the wallet observes the inputs spent.
///
/// Dispatch is not observation: a DAPI send may reach the network long before the local wallet sees
/// it. Height advances during catch-up are not evidence either. A mempool detection or a newly
/// inserted block record retires the fence whether the spender was our transaction or a competitor.
/// InstantLock and ChainLock promotions carry no new spend.
///
/// A sweep is not a new spend either. It says that a transaction of the wallet lost, which the send
/// of that transaction, if it still waits, reports.
///
/// # Lock order
///
/// SPV can invoke this handler while holding the manager write lock. Resolve the generation through
/// the published wallet directory, never by reacquiring that lock. A failed try-lock could lose the
/// only spend event and strand the fence indefinitely. A missing ID is an unregistered wallet, not
/// contention. Updating the generation's fence set is synchronous.
///
/// Holding the directory weakly prevents an ownership cycle through SPV. If the directory is gone
/// after an incomplete shutdown, a late event cannot release a surviving handle's fence. The input
/// stays unavailable until restart.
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

    fn with_generation(&self, wallet_id: &WalletId, tell: impl FnOnce(&WalletGeneration)) {
        let Some(wallets) = self.wallets.upgrade() else {
            return;
        };
        if let Some(wallet) = wallets.load().get(wallet_id) {
            tell(wallet.generation());
        }
    }
}

impl EventHandler for SpendObservationHandler {
    fn on_wallet_event(&self, event: &WalletEvent) {
        if let WalletEvent::TransactionsSwept {
            wallet_id,
            txids,
            superseded_by,
            ..
        } = event
        {
            self.with_generation(wallet_id, |generation| {
                generation
                    .sends_in_flight()
                    .note_swept(txids, *superseded_by)
            });
            return;
        }
        let Some(wallet_id) = observing_wallet(event) else {
            return;
        };
        let outpoints = observed_spends(event);
        if outpoints.is_empty() {
            return;
        }
        self.with_generation(wallet_id, |generation| generation.observe_spent(outpoints));
    }
}

impl PlatformEventHandler for SpendObservationHandler {}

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

pub(crate) fn observed_spends(event: &WalletEvent) -> Vec<dashcore::OutPoint> {
    match event {
        WalletEvent::TransactionDetected { record, .. } => spent_outpoints(record).collect(),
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
        WalletEvent::TransactionsSwept { .. } => Vec::new(),
        // A truncation reports coins that became unspent again
        // (`restored_outpoints`), the opposite of a spend. A fence that spend
        // retired is not armed again: the wallet offers the coin for a new
        // payment, and of two payments spending it only one can confirm.
        WalletEvent::ChainTruncated { .. } => Vec::new(),
    }
}

#[cfg(test)]
mod tests;
