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
//! - the next load, for every row still there.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use dashcore::{Transaction, Txid};

use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use crate::changeset::{
    CoreChangeSet, PendingBroadcast, PersistenceCapabilities, PersistenceError,
    PersistenceErrorKind, PlatformWalletChangeSet,
};
use crate::outbox::crash_point::Stage;
use crate::wallet::persister::WalletPersister;
use crate::CoreWallet;

impl<B: TransactionBroadcaster + ?Sized> CoreWallet<B> {
    /// [`send`](Self::send) a payment of this wallet, with the transaction stored first if the
    /// backend can ([`PersistenceCapabilities::DURABLE_SENDS`]).
    ///
    /// A transaction that cannot be stored is not sent, and fails as
    /// [`BroadcastError::Rejected`]. So does one that did not leave the device, once its row is
    /// gone. While the row may still be there the answer is [`BroadcastError::MaybeSent`]: the next
    /// load would send the transaction, so its coins stay taken.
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
        match &outcome {
            Err(BroadcastError::Rejected { .. }) => {
                if let Err(error) = store.store(row_change(txid, None)) {
                    return Err(may_be_sent_by_the_next_load(txid, &error));
                }
            }
            Err(BroadcastError::Superseded { .. }) => delete_row_or_owe(store, txid),
            // The network has it, or may have: the row stays until the record takes it.
            Ok(_) | Err(BroadcastError::MaybeSent { .. }) => {}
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
    // The one refusal after which a load may find the row all the same.
    if error.kind() == Some(PersistenceErrorKind::Unsettled) {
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
        "a payment did not leave the device, but its stored copy could not be deleted"
    );
    BroadcastError::MaybeSent {
        reason: format!(
            "the transaction was not sent now, but its stored copy could not be deleted, so the \
             wallet may send it when it is loaded again: {error}"
        ),
    }
}

fn delete_row_or_owe(store: &WalletPersister, txid: Txid) {
    if let Err(error) = store.store_or_owe(row_change(txid, None)) {
        tracing::warn!(%txid, %error, "the stored copy of a sent transaction was not deleted yet");
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| u64::try_from(since.as_millis()).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
