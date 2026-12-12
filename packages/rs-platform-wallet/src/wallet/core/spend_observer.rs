//! Event handler that releases in-broadcast input fences when the wallet
//! OBSERVES the fenced outpoints spent.

use std::collections::BTreeMap;
use std::sync::Arc;

use arc_swap::ArcSwap;
use dash_spv::EventHandler;

use super::EventTargets;
use crate::changeset::core_bridge::spent_outpoints;
use crate::events::{PlatformEventHandler, WalletEvent};
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;

/// Release a generation's broadcast fences when the wallet observes the inputs spent.
///
/// Dispatch is not observation: a DAPI send may reach the network long before the local wallet sees
/// it. Height advances during catch-up are not evidence either. A mempool detection or a newly
/// inserted block record retires the fence whether the spender was our transaction or a competitor.
/// InstantLock and ChainLock promotions carry no new spend.
///
/// # Lock order
///
/// SPV can invoke this handler while holding the manager write lock. Resolve the generation through
/// the published event targets, never by reacquiring that lock. A failed try-lock could lose the
/// only spend event and strand the fence indefinitely. A missing ID is an unregistered wallet, not
/// contention. Updating the generation's fence set is synchronous.
pub struct SpendObservationHandler {
    pub(crate) targets: Arc<EventTargets>,
}

impl SpendObservationHandler {
    pub fn new(wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>) -> Self {
        Self {
            targets: EventTargets::new(wallets),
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
        if let Some(generation) = self.targets.generation(wallet_id) {
            generation.observe_spent(outpoints);
        }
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
        // (`restored_outpoints`), the opposite of a spend.
        // TODO(#5380): a fence already retired by a spend the truncation
        // undid is not re-armed.
        WalletEvent::ChainTruncated { .. } => Vec::new(),
    }
}

#[cfg(test)]
mod tests;
