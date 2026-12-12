//! Event handler retiring in-broadcast input fences when the wallet observes
//! the fenced outpoints spent.

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

use arc_swap::ArcSwap;
use dash_spv::EventHandler;
use dashcore::OutPoint;

use crate::changeset::core_bridge::spent_outpoints;
use crate::events::{PlatformEventHandler, WalletEvent};
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;

/// Releases a wallet's in-broadcast fences as the wallet observes fenced
/// outpoints spent (`TransactionDetected`, or `BlockProcessed::inserted`).
///
/// Mirrors [`BalanceUpdateHandler`](super::BalanceUpdateHandler): holds a
/// [`Weak`] reference to the manager's [`ArcSwap`] wallets map so synchronous
/// SPV event delivery is wait-free and infallible (never dropping an
/// observation during a lifecycle write, and never taking the SPV-contended
/// `wallet_manager` lock), while breaking the reference cycle on shutdown.
pub struct SpendObservationHandler {
    wallets: Weak<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
}

impl SpendObservationHandler {
    /// Caller must keep `wallets` alive for as long as spend observations should apply.
    pub fn new(wallets: &Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>) -> Self {
        Self {
            wallets: Arc::downgrade(wallets),
        }
    }

    fn observe(&self, wallet_id: WalletId, outpoints: Vec<OutPoint>) {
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
        if !outpoints.is_empty() {
            self.observe(*wallet_id, outpoints);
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

/// Project a [`WalletEvent`] into the outpoints of ours it reports spent, using
/// [`spent_outpoints`] so fence retirement agrees with `CoreChangeSet::spent_utxos`.
pub(crate) fn observed_spends(event: &WalletEvent) -> Vec<OutPoint> {
    match event {
        WalletEvent::TransactionDetected { record, .. } => spent_outpoints(record).collect(),
        // `inserted` only: `updated` and `matured` re-emit already-observed records.
        WalletEvent::BlockProcessed { inserted, .. } => {
            inserted.iter().flat_map(spent_outpoints).collect()
        }
        // Finality promotions, watermark advances, sweeps (report freed coins),
        // and truncations (report restored coins) carry no new spend.
        // TODO(#5380): a fence already retired by a spend a truncation undid is not re-armed.
        WalletEvent::TransactionInstantLocked { .. }
        | WalletEvent::ChainLockProcessed { .. }
        | WalletEvent::SyncHeightAdvanced { .. }
        | WalletEvent::TransactionsSwept { .. }
        | WalletEvent::ChainTruncated { .. } => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use dashcore::{Address as DashAddress, BlockHash, Network, Transaction, Txid};
    use key_wallet::account::{AccountType, StandardAccountType};
    use key_wallet::bip32::ChildIndex;
    use key_wallet::managed_account::transaction_record::{
        InputDetail, TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::transaction_router::TransactionType;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};
    use key_wallet::WalletCoreBalance;

    use super::*;
    use crate::wallet::core::test_helpers::{dummy_outpoint, spending_tx};

    const WALLET_ID: WalletId = [3u8; 32];

    fn record_claiming(tx: &Transaction, ours: &[u32]) -> TransactionRecord {
        TransactionRecord::new(
            tx.clone(),
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            TransactionContext::InBlock(BlockInfo::new(
                1_000,
                BlockHash::from([4u8; 32]),
                1_234_567_890,
            )),
            TransactionType::Standard,
            TransactionDirection::Outgoing,
            ours.iter()
                .map(|&index| InputDetail {
                    index,
                    value: 1_000,
                    address: DashAddress::dummy(Network::Testnet, 1),
                })
                .collect(),
            Vec::new(),
            0,
        )
    }

    fn detected(record: TransactionRecord) -> WalletEvent {
        WalletEvent::TransactionDetected {
            wallet_id: WALLET_ID,
            record: Box::new(record),
            balance: WalletCoreBalance::default(),
            account_balances: BTreeMap::new(),
            addresses_derived: Vec::new(),
            locked_outpoints: Vec::new(),
        }
    }

    fn block_processed(inserted: Vec<TransactionRecord>) -> WalletEvent {
        WalletEvent::BlockProcessed {
            wallet_id: WALLET_ID,
            height: 1_000,
            chain_lock: None,
            inserted,
            updated: Vec::new(),
            matured: Vec::new(),
            balance: WalletCoreBalance::default(),
            account_balances: BTreeMap::new(),
            addresses_derived: Vec::new(),
            locked_outpoints: Vec::new(),
        }
    }

    #[test]
    fn should_project_claimed_spends_for_detected_and_inserted_records() {
        let (a, b, c) = (
            dummy_outpoint(1, 0),
            dummy_outpoint(2, 0),
            dummy_outpoint(3, 0),
        );
        let tx = spending_tx(&[a, b]);

        assert_eq!(
            observed_spends(&detected(record_claiming(&tx, &[0, 1]))),
            [a, b]
        );
        // Unclaimed inputs and out-of-range indices are ignored.
        assert_eq!(observed_spends(&detected(record_claiming(&tx, &[0]))), [a]);
        assert!(observed_spends(&detected(record_claiming(&tx, &[7]))).is_empty());

        let first = spending_tx(&[a]);
        let second = spending_tx(&[c]);
        assert_eq!(
            observed_spends(&block_processed(vec![
                record_claiming(&first, &[0]),
                record_claiming(&second, &[0]),
            ])),
            [a, c]
        );
    }

    #[test]
    fn should_report_no_spend_for_watermark_and_truncation_events() {
        let events = [
            WalletEvent::SyncHeightAdvanced {
                wallet_id: WALLET_ID,
                height: 900_000,
            },
            WalletEvent::ChainTruncated {
                wallet_id: WALLET_ID,
                height: 900_000,
                txids: vec![Txid::from_byte_array([0x31; 32])],
                unconfirmed_txids: Vec::new(),
                restored_outpoints: vec![dummy_outpoint(1, 0), dummy_outpoint(2, 0)],
                balance: WalletCoreBalance::default(),
                account_balances: BTreeMap::new(),
            },
        ];
        for event in events {
            assert!(observed_spends(&event).is_empty());
            assert!(observing_wallet(&event).is_none());
        }
    }
}
