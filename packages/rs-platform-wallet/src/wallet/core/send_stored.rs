//! A payment goes to the store before it goes to the network.
//!
//! The wallet records a transaction only when it is sent, and the store gets that record later
//! still. A process killed in between forgets a transaction the network may have, and offers its
//! coins to the next payment. So the signed transaction is stored first, in a row of its own
//! (`CoreChangeSet::pending_broadcasts`), and a load finds it there.
//!
//! What removes the row:
//! - the send itself, when the transaction did not leave the device or has lost to another;
//! - the record of the transaction, or the sweep of it, in the same changeset
//!   ([`core_bridge`](crate::changeset::core_bridge));
//! - the next load, for every row still there. It sends the transaction, unless another one has a
//!   coin of it or the row is older than a send is replayed for
//!   ([`is_past_replay_limit`](crate::wallet::core::stored_send::is_past_replay_limit)).
//!
//! An answer that frees the coins ([`BroadcastError::frees_inputs`]) is given only once the row is
//! gone. The user may then pay again with other coins, and a row would bring the first payment back.
//! So a row that may be there after all is deleted first, and if that fails the answer is
//! [`BroadcastError::MaybeSent`].

use std::collections::BTreeMap;

use dashcore::{Transaction, Txid};

use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use crate::changeset::{
    CoreChangeSet, PendingBroadcast, PersistenceCapabilities, PersistenceError,
    PersistenceErrorKind, PlatformWalletChangeSet,
};
use crate::outbox::crash_point::Stage;
use crate::util::now_ms;
use crate::wallet::persister::WalletPersister;
use crate::CoreWallet;

impl<B: TransactionBroadcaster + ?Sized> CoreWallet<B> {
    /// [`send`](Self::send) a payment of this wallet, with the transaction stored first if the
    /// backend can ([`PersistenceCapabilities::DURABLE_SENDS`]).
    ///
    /// A transaction that cannot be stored is not sent, and fails as
    /// [`BroadcastError::Rejected`]. So does one that did not leave the device, and one that lost
    /// to another as [`BroadcastError::Superseded`], both once the row is gone. While the row may
    /// still be there the answer is [`BroadcastError::MaybeSent`]: the next load would send the
    /// transaction, so its coins stay taken.
    ///
    /// Stores and reads the wallet, so the caller must not hold its lock.
    pub(crate) async fn send_stored(
        &self,
        transaction: &Transaction,
    ) -> Result<Txid, BroadcastError> {
        let txid = transaction.txid();
        let store = self.persister().filter(|persister| {
            persister
                .persistence_capabilities()
                .contains(PersistenceCapabilities::DURABLE_SENDS)
        });
        let Some(store) = store else {
            return self.send(transaction).await;
        };
        // Sent before: its record is stored, or on its way there.
        if self.has_recorded(&txid).await {
            return self.send(transaction).await;
        }

        // Its store takes nothing any more, so there is no row to answer for.
        if store.is_retired() {
            return Err(BroadcastError::Rejected {
                reason: "the wallet was removed, so the transaction was not sent".to_string(),
            });
        }

        self.generation().note_stored_send(txid);
        let row = PendingBroadcast {
            transaction: transaction.clone(),
            stored_at_ms: now_ms(),
        };
        if let Err(error) = store.store(row_change(txid, Some(row))) {
            return Err(not_stored(store, txid, &error));
        }
        self.outbox.reached(Stage::PaymentRowStored);

        let outcome = self.send(transaction).await;
        self.outbox.reached(Stage::PaymentSent);
        // Otherwise the network has it, or may have: the row stays until the record takes it.
        if outcome.as_ref().is_err_and(BroadcastError::frees_inputs) {
            if let Err(error) = store.store(row_change(txid, None)) {
                return Err(may_be_sent_by_the_next_load(txid, &error));
            }
        }
        outcome
    }

    async fn has_recorded(&self, txid: &Txid) -> bool {
        self.ledger().read().await.is_ok_and(|info| {
            info.core_wallet
                .accounts
                .all_accounts()
                .iter()
                .any(|account| account.has_transaction(txid))
        })
    }
}

/// A changeset that stores `row` for `txid`, or deletes the row of it.
fn row_change(txid: Txid, row: Option<PendingBroadcast>) -> PlatformWalletChangeSet {
    PlatformWalletChangeSet {
        core: Some(CoreChangeSet {
            pending_broadcasts: BTreeMap::from([(txid, row)]),
            ..CoreChangeSet::default()
        }),
        ..PlatformWalletChangeSet::default()
    }
}

/// The answer for a transaction whose row was refused with `error`, so that it was not sent.
fn not_stored(store: &WalletPersister, txid: Txid, error: &PersistenceError) -> BroadcastError {
    // After any other refusal a load may find the row all the same: a host reports a failed commit,
    // and a failed rollback, as `Fatal`.
    let kept_nothing = matches!(
        error.kind(),
        Some(PersistenceErrorKind::Transient | PersistenceErrorKind::Constraint)
    );
    if !kept_nothing {
        if let Err(error) = store.store(row_change(txid, None)) {
            return may_be_sent_by_the_next_load(txid, &error);
        }
    }
    tracing::warn!(%txid, %error, "a payment could not be stored, so it was not sent");
    BroadcastError::Rejected {
        reason: format!("the transaction could not be stored, so it was not sent: {error}"),
    }
}

fn may_be_sent_by_the_next_load(txid: Txid, error: &PersistenceError) -> BroadcastError {
    tracing::error!(
        %txid,
        %error,
        "a payment was not sent, or lost to another, but its stored copy could not be deleted"
    );
    BroadcastError::MaybeSent {
        reason: format!(
            "the transaction was not sent now, or lost to another one, but its stored copy could \
             not be deleted, so the wallet may send it when it is loaded again: {error}"
        ),
    }
}

#[cfg(test)]
mod tests;
