//! The payments an earlier process stored and may not have sent.
//!
//! [`CoreWallet::send_stored`](crate::CoreWallet::send_stored) writes the row. A row that outlives
//! its process belongs to a payment whose record never reached the store: the process ended during
//! the send. The load applies such a transaction to the wallet, which takes its coins again, and
//! has it sent. One stored too long ago is given up instead, like a recorded send of that age
//! ([`is_past_replay_limit`]): its coins are free, and the user may have paid in another way since.
//! Each row is replaced by the record of its transaction, or deleted, unless the store refuses that;
//! then the next load does it. The record takes the time of the row, so the age of the payment goes
//! on from there.
//!
//! The row of a payment that misses a coin is deleted before the wallet stores anything else. The
//! user sees such a payment as gone and may pay again, and the coin can still come: with the coin
//! in the store and the row still there, a later load would send the first payment too.
//!
//! A wallet that is registered without a load, by an import of its phrase, starts with no coins and
//! no history, so it sends nothing of an earlier registration and deletes its rows in the same way.
//! The chain brings back what the network has.
//!
//! The store is not asked whether it has a record of the transaction. The record would have taken
//! the row with it, and a host keeps one record for all its wallets: the one it has can be that of
//! another wallet, which the payment went to. The coins tell: a payment this wallet has recorded
//! holds them already.

use std::collections::BTreeSet;
use std::sync::Arc;

use dashcore::{OutPoint, Transaction, Txid};
use key_wallet::transaction_checking::transaction_context::TransactionContext;
use key_wallet::transaction_checking::wallet_checker::WalletTransactionChecker;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;
use key_wallet_manager::WalletManager;

use crate::changeset::core_bridge::recorded_send_changeset;
use crate::changeset::{
    CoreChangeSet, PendingBroadcast, PersistenceCapabilities, PersistenceError,
    PlatformWalletChangeSet, PlatformWalletPersistence, WalletCommits,
};
use crate::manager::run_blocking_load;
use crate::util::now_secs;
use crate::wallet::asset_lock::unsettled_spends::holds_all_inputs;
use crate::wallet::core::stored_send::is_past_replay_limit;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

/// The rows of one wallet.
#[derive(Debug, Default)]
pub(super) struct StoredSends {
    rows: FoundRows,
    /// Those that may be sent, the oldest first.
    to_send: Vec<PendingBroadcast>,
}

/// What becomes of the rows a load found.
#[derive(Debug, Default)]
pub(super) struct FoundRows {
    /// Every row, for the store to delete.
    pub(super) all: BTreeSet<Txid>,
    /// Those of payments that miss a coin.
    skipped: BTreeSet<Txid>,
    /// Those applied to the wallet, for the store to record, with the time of the row. A parent
    /// comes before its child.
    applied: Vec<(Txid, u64)>,
}

/// What [`StoredSends::replay`] did.
#[derive(Debug, Default)]
pub(super) struct ReplayedSends {
    pub(super) rows: FoundRows,
    /// The applied ones, in the order they can be sent in, each with the time of its row.
    pub(super) transactions: Vec<(Transaction, u64)>,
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
        let now = now_secs();
        let (too_old, to_send): (Vec<_>, Vec<_>) = stored
            .rows
            .into_iter()
            .partition(|row| is_past_replay_limit(row.first_seen(), now));
        for row in &too_old {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                txid = %row.transaction.txid(),
                stored_at_ms = row.stored_at_ms,
                "load: a stored payment is too old to be sent; its row is deleted and its coins \
                 are free"
            );
        }
        sends.to_send = to_send;
        sends.to_send.sort_by_key(|row| row.stored_at_ms);
        Ok(sends)
    }

    /// Apply every transaction whose inputs are all still coins of the wallet, a parent before its
    /// child.
    ///
    /// A payment spends only coins the wallet had. One that misses an input is recorded already,
    /// lost the coin to another transaction, spends the change of a payment that was given up, or
    /// spends a coin whose own record had not reached the store when the process ended. The wallet
    /// cannot tell these apart, so it does not apply the payment: its other coins stay spendable.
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
            .to_send
            .iter()
            .position(|row| holds_all_inputs(wallet_info, &row.transaction))
        {
            let row = self.to_send.remove(next);
            let first_seen = row.first_seen();
            let transaction = row.transaction;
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
            replayed.rows.applied.push((transaction.txid(), first_seen));
            replayed.transactions.push((transaction, first_seen));
        }
        for row in self.to_send {
            tracing::warn!(
                txid = %row.transaction.txid(),
                "load: a stored payment spends a coin the wallet does not have now, so its row is \
                 deleted and not sent: the payment is recorded already, the coin went to another \
                 transaction, or the store never got the coin"
            );
            replayed.rows.skipped.insert(row.transaction.txid());
        }
        replayed
    }
}

impl FoundRows {
    /// What the wallet has to store before anything else: the deletion of every row whose payment
    /// misses a coin.
    pub(super) fn to_store_first(&self) -> PlatformWalletChangeSet {
        deletion_of(&self.skipped)
    }
}

/// What a wallet that is registered without a load has to store before anything else: the deletion
/// of every row an earlier registration of it left.
pub(in crate::manager) async fn forget_stored_sends<P: PlatformWalletPersistence + 'static>(
    persister: &Arc<P>,
    wallet_id: WalletId,
) -> Result<PlatformWalletChangeSet, PersistenceError> {
    let rows = StoredSends::read(persister, wallet_id).await?.rows.all;
    if !rows.is_empty() {
        tracing::warn!(
            wallet_id = %hex::encode(wallet_id),
            ?rows,
            "registration: payments stored before the wallet was registered anew are not sent; \
             their rows are deleted"
        );
    }
    Ok(deletion_of(&rows))
}

/// Empty for no rows.
fn deletion_of(rows: &BTreeSet<Txid>) -> PlatformWalletChangeSet {
    if rows.is_empty() {
        return PlatformWalletChangeSet::default();
    }
    PlatformWalletChangeSet {
        core: Some(CoreChangeSet {
            pending_broadcasts: rows.iter().map(|txid| (*txid, None)).collect(),
            ..CoreChangeSet::default()
        }),
        ..PlatformWalletChangeSet::default()
    }
}

/// Delete every row in `rows`, and have the record of an applied transaction stored with that,
/// unless the wallet does not hold it any more. Reads the record and stores it under the wallets'
/// lock, so nothing the wallet learns later is overwritten. The registration owes the deletions of
/// [`FoundRows::to_store_first`] already; they are written here too.
///
/// The rows come with the commits of the registration that replayed them. One that was removed
/// since keeps its rows, also when the wallet is registered again: that registration did not read
/// them.
pub(super) fn replace_rows_with_records(
    wallets: &WalletManager<PlatformWalletInfo>,
    rows: Vec<(Arc<WalletCommits>, FoundRows)>,
) {
    for (commits, found) in rows {
        let FoundRows {
            mut all,
            skipped,
            applied,
        } = found;
        if commits.is_retired() {
            continue;
        }
        if !skipped.is_empty() {
            if let Err(error) = commits.settle() {
                tracing::warn!(
                    wallet_id = %hex::encode(commits.wallet_id()),
                    ?skipped,
                    %error,
                    "load: the wallet could not store everything it has to; the rows of payments \
                     that miss a coin may still be there"
                );
            }
        }
        all.retain(|txid| !skipped.contains(txid));
        let Some(info) = wallets.get_wallet_info(&commits.wallet_id()) else {
            continue;
        };
        for (txid, _) in &applied {
            all.remove(txid);
        }
        for (txid, first_seen) in applied {
            let record = recorded_send_changeset(info, &txid).map(|mut record| {
                record.first_seen.insert(txid, first_seen);
                record
            });
            // A store that has a child without its parent has no coin to link the spend to, and may
            // not hand the child back at the next load. So the rows after a refused one stay.
            if !replace_row(&commits, txid, record.unwrap_or_default()) {
                break;
            }
        }
        for txid in all {
            replace_row(&commits, txid, CoreChangeSet::default());
        }
    }
}

/// Have the row of `txid` deleted in one changeset with `core`. Whether the store took it.
fn replace_row(commits: &WalletCommits, txid: Txid, mut core: CoreChangeSet) -> bool {
    core.pending_broadcasts.insert(txid, None);
    let changeset = PlatformWalletChangeSet {
        core: Some(core),
        ..PlatformWalletChangeSet::default()
    };
    let replaced = commits.commit_or_owe(changeset);
    if let Err(error) = &replaced {
        tracing::warn!(
            wallet_id = %hex::encode(commits.wallet_id()),
            %txid,
            %error,
            "load: the row of a stored payment was not replaced; the next load does it"
        );
    }
    replaced.is_ok()
}

#[cfg(test)]
mod tests;
