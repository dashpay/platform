//! The payments an earlier process stored and may not have sent.
//!
//! [`CoreWallet::send_stored`](crate::CoreWallet::send_stored) writes the row. A row that outlives
//! its process belongs to a payment whose record never reached the store: the process ended during
//! the send. The load applies such a transaction to the wallet, which takes its coins again, and
//! has it sent. No row outlives the load: each is replaced by the record of its transaction, or
//! deleted.
//!
//! The store is not asked whether it has a record of the transaction. The record would have taken
//! the row with it, and a host keeps one record for all its wallets: the one it has can be that of
//! another wallet, which the payment went to. The coins tell: a payment this wallet has recorded
//! holds them already.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dashcore::{OutPoint, Transaction, Txid};
use key_wallet::transaction_checking::transaction_context::TransactionContext;
use key_wallet::transaction_checking::wallet_checker::WalletTransactionChecker;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;
use key_wallet_manager::WalletManager;

use crate::changeset::core_bridge::recorded_send_changeset;
use crate::changeset::{
    CommitQueue, PendingBroadcast, PersistenceCapabilities, PersistenceError,
    PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::manager::run_blocking_load;
use crate::wallet::asset_lock::unsettled_spends::holds_all_inputs;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

/// The rows of one wallet.
#[derive(Debug, Default)]
pub(super) struct StoredSends {
    rows: FoundRows,
    /// The readable ones, the oldest first.
    readable: Vec<PendingBroadcast>,
}

/// What becomes of the rows a load found.
#[derive(Debug, Default)]
pub(super) struct FoundRows {
    /// Every row, for the store to delete.
    pub(super) all: BTreeSet<Txid>,
    /// Those applied to the wallet, for the store to record.
    applied: BTreeSet<Txid>,
}

/// What [`StoredSends::replay`] did.
#[derive(Debug, Default)]
pub(super) struct ReplayedSends {
    pub(super) rows: FoundRows,
    /// The applied ones, in the order they can be sent in.
    pub(super) transactions: Vec<Transaction>,
    pub(super) locked_outpoints: Vec<OutPoint>,
}

impl StoredSends {
    pub(super) async fn read<P: PlatformWalletPersistence + 'static>(
        persister: &Arc<P>,
        wallet_id: WalletId,
    ) -> Result<Self, PersistenceError> {
        if !persister
            .persistence_capabilities()
            .contains(PersistenceCapabilities::DURABLE_SENDS)
        {
            return Ok(Self::default());
        }
        let persister = Arc::clone(persister);
        run_blocking_load(move || Self::read_blocking(persister.as_ref(), wallet_id)).await
    }

    fn read_blocking(
        persister: &dyn PlatformWalletPersistence,
        wallet_id: WalletId,
    ) -> Result<Self, PersistenceError> {
        let stored = persister.load_pending_broadcasts(wallet_id)?;
        let mut sends = Self::default();
        for txid in stored.unreadable {
            tracing::error!(
                wallet_id = %hex::encode(wallet_id),
                %txid,
                "load: a stored payment cannot be read; its row is deleted and it is not sent"
            );
            sends.rows.all.insert(txid);
        }
        sends
            .rows
            .all
            .extend(stored.rows.iter().map(|row| row.transaction.txid()));
        sends.readable = stored.rows;
        sends.readable.sort_by_key(|row| row.stored_at_ms);
        Ok(sends)
    }

    /// Apply every transaction whose inputs are all still coins of the wallet, a parent before its
    /// child.
    ///
    /// A payment spends only coins of the wallet, so one that misses an input is recorded already,
    /// or lost the coin to another transaction. It is not applied: its other coins stay spendable.
    pub(super) async fn replay(
        mut self,
        wallet: &mut Wallet,
        wallet_info: &mut ManagedWalletInfo,
    ) -> ReplayedSends {
        let mut replayed = ReplayedSends {
            rows: self.rows,
            ..ReplayedSends::default()
        };
        while let Some(next) = self
            .readable
            .iter()
            .position(|row| holds_all_inputs(wallet_info, &row.transaction))
        {
            let transaction = self.readable.remove(next).transaction;
            let result = wallet_info
                .check_core_transaction(
                    &transaction,
                    TransactionContext::Mempool,
                    wallet,
                    true,
                    true,
                )
                .await;
            replayed.locked_outpoints.extend(result.locked_outpoints);
            replayed.rows.applied.insert(transaction.txid());
            replayed.transactions.push(transaction);
        }
        for row in self.readable {
            tracing::warn!(
                txid = %row.transaction.txid(),
                "load: the coins of a stored payment are spent, by itself or by another \
                 transaction; its row is deleted"
            );
        }
        replayed
    }
}

/// Delete every row in `rows`, and have the record of an applied transaction stored with that,
/// unless the wallet does not hold it any more. Reads the record and stores it under the wallets'
/// lock, so nothing the wallet learns later is overwritten.
pub(super) fn replace_rows_with_records(
    queue: &CommitQueue,
    wallets: &WalletManager<PlatformWalletInfo>,
    rows: BTreeMap<WalletId, FoundRows>,
) {
    for (wallet_id, FoundRows { all, applied }) in rows {
        let (Some(commits), Some(info)) = (
            queue.registered(&wallet_id),
            wallets.get_wallet_info(&wallet_id),
        ) else {
            continue;
        };
        for txid in all {
            let record = applied
                .contains(&txid)
                .then(|| recorded_send_changeset(info, &txid))
                .flatten();
            let mut core = record.unwrap_or_default();
            core.pending_broadcasts.insert(txid, None);
            let changeset = PlatformWalletChangeSet {
                core: Some(core),
                ..PlatformWalletChangeSet::default()
            };
            if let Err(error) = commits.commit_or_owe(changeset) {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    %txid,
                    %error,
                    "load: the row of a stored payment was not replaced; the next load does it"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests;
