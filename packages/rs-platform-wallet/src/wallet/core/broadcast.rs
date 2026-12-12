use dashcore::Transaction;
use key_wallet::account::account_type::StandardAccountType;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::ReservationToken;

use super::SignedCoreTransaction;
use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use crate::wallet::reservations::{broadcast_releasing_on_rejection, reservation_expired};
use crate::{CoreWallet, PlatformWalletError};

/// Outcome of [`CoreWallet::dispatch_unexpired`] — the guarded
/// age-check-and-send. `Stale` means the broadcaster was never touched.
pub(crate) enum GuardedDispatch {
    /// The reservation aged past the bound; nothing was sent.
    Stale,
    /// The broadcaster was reached; its verbatim outcome.
    Sent(Result<dashcore::Txid, BroadcastError>),
}

impl<B: TransactionBroadcaster + ?Sized> CoreWallet<B> {
    /// Age-check AND pin under the wallet-manager READ lock, then dispatch
    /// immediately after releasing it, keeping the pin until the broadcaster
    /// returns.
    pub(crate) async fn dispatch_unexpired(
        &self,
        reservation_height: u32,
        transaction: &Transaction,
    ) -> GuardedDispatch {
        let in_broadcast_pin = {
            let wm = self.wallet_manager.read().await;
            let info = wm.get_wallet_info(&self.wallet_id);
            let height = info.map(|info| info.core_wallet.last_processed_height());
            if reservation_expired(reservation_height, height) {
                return GuardedDispatch::Stale;
            }
            info.map(|info| info.generation.pin_in_broadcast(transaction))
        };
        let outcome = self.broadcaster.broadcast(transaction).await;
        if let Some(pin) = in_broadcast_pin {
            if matches!(
                outcome,
                Err(crate::broadcaster::BroadcastError::Rejected { .. })
            ) {
                pin.settle_released();
            } else {
                pin.settle_pending_spend();
            }
        }
        GuardedDispatch::Sent(outcome)
    }

    /// Broadcast an atomically finalized transaction. A definitive rejection
    /// releases its reservation; an ambiguous `MaybeSent` outcome retains it.
    ///
    /// The release is owner-guarded by the finalized transaction's
    /// [`reservation_token`](SignedCoreTransaction::reservation_token): the
    /// broadcast is `.await`ed, and during that await key-wallet's TTL sweep can
    /// reclaim this build's reservation and a concurrent build re-reserve the
    /// same inputs under a new token. Releasing by outpoint alone would then
    /// free that other build's inputs (the release/re-reserve double-spend
    /// window); presenting the token frees only inputs this build still owns.
    ///
    /// # Reservation age guard
    ///
    /// A finalized-transaction handle can be pinned by the host for an
    /// arbitrary time between `finalize` and this broadcast. If the wallet's
    /// `last_processed_height` advances at least
    /// [`RESERVATION_MAX_AGE_BLOCKS`](crate::wallet::reservations::RESERVATION_MAX_AGE_BLOCKS)
    /// blocks past the height the funding reservation was stamped at
    /// ([`SignedCoreTransaction::reservation_height`]), key-wallet's own
    /// `ReservationSet` TTL could already have swept those inputs and let an
    /// unrelated build re-select them. Broadcasting then would spend against a
    /// newer, unrelated reservation, so the send is refused with
    /// [`PlatformWalletError::StaleReservation`] **before** the broadcaster is
    /// touched — mirroring the deferred registry token's
    /// [`broadcast`](crate::SignedPaymentRegistry::broadcast) guard, off the
    /// same bound and the same `last_processed_height` clock, and running after
    /// the FFI layer's generation-identity check just as the registry does.
    ///
    /// The refusal also reconciles the reservation, exactly like the registry's
    /// stale-token branch: the FFI wrapper has already consumed the opaque
    /// handle by the time this runs (and the host bindings clear their local
    /// handles before entering the ABI), so a follow-up
    /// [`abandon_transaction`](Self::abandon_transaction) is unreachable from
    /// the caller's side. Abandoning here releases owner-guarded
    /// (`release_reservation_if_owner`), which is safe at ANY age — between the
    /// guard bound and key-wallet's TTL the reservation is typically STILL this
    /// build's, so the release is what lets the instructed immediate rebuild
    /// reselect the inputs instead of stranding them until the TTL backstop.
    /// Only a token-less build (never reached on the funded finalize path)
    /// skips, leaving the aged reservation for the TTL to reclaim.
    pub async fn broadcast_finalized_transaction(
        &self,
        transaction: &SignedCoreTransaction,
    ) -> Result<dashcore::Txid, PlatformWalletError> {
        // The age check happens at dispatch time, inside
        // [`Self::dispatch_unexpired`] — not out here, where it would go
        // stale before the send (sync catch-up can age the reservation and
        // a concurrent finalization can sweep + re-reserve the same inputs
        // in the gap, letting the old signed transaction hit the wire
        // against reassigned UTXOs). The check also installs the
        // in-broadcast pin that fences the inputs against exactly that
        // sweep + re-reserve until the broadcaster returns; why the manager
        // guard itself must not span the broadcaster await is documented on
        // `dispatch_unexpired`. Reconciliation retakes manager locks after
        // it returns.
        match self
            .dispatch_unexpired(transaction.reservation_height(), transaction.transaction())
            .await
        {
            GuardedDispatch::Stale => {
                self.abandon_transaction(transaction).await;
                Err(PlatformWalletError::StaleReservation)
            }
            GuardedDispatch::Sent(Ok(txid)) => Ok(txid),
            GuardedDispatch::Sent(Err(error)) => {
                if matches!(error, crate::broadcaster::BroadcastError::Rejected { .. }) {
                    self.release_transaction_reservation(
                        transaction.funding_accounts(),
                        transaction.transaction(),
                        transaction.reservation_token(),
                    )
                    .await;
                }
                Err(error.into())
            }
        }
    }

    /// Broadcast a signed transaction to the network.
    ///
    /// Transactions can be built and signed with key-wallet's
    /// [`TransactionBuilder`](key_wallet::wallet::managed_wallet_info::transaction_builder::TransactionBuilder)
    /// before being passed here; this method only broadcasts the
    /// caller-supplied signed transaction.
    ///
    /// Returns the transaction ID on success.
    ///
    /// This plain form does **not** reconcile the funding account's UTXO
    /// reservation on failure. Prefer
    /// [`broadcast_transaction_releasing_reservation`](Self::broadcast_transaction_releasing_reservation)
    /// for the build-then-broadcast send path, where a `build_signed`
    /// reserved the selected inputs and a failed broadcast must release them.
    pub async fn broadcast_transaction(
        &self,
        transaction: &Transaction,
    ) -> Result<dashcore::Txid, PlatformWalletError> {
        self.broadcaster
            .broadcast(transaction)
            .await
            .map_err(Into::into)
    }

    /// Broadcast a signed transaction, reconciling the funding account's UTXO
    /// reservation on failure.
    pub async fn broadcast_transaction_releasing_reservation(
        &self,
        account_type: StandardAccountType,
        account_index: u32,
        transaction: &Transaction,
    ) -> Result<dashcore::Txid, PlatformWalletError> {
        broadcast_releasing_on_rejection(
            self.broadcaster.as_ref(),
            &self.wallet_manager,
            &self.wallet_id,
            account_type,
            account_index,
            transaction,
        )
        .await
        .map_err(Into::into)
    }

    /// Broadcast a raw signed `transaction` for the deferred-payment
    /// [`SignedPaymentRegistry`](crate::SignedPaymentRegistry), reconciling the
    /// funding reservation on failure.
    pub(crate) async fn broadcast_payment_releasing_reservation(
        &self,
        accounts: &[key_wallet::account::AccountType],
        transaction: &Transaction,
        token: Option<ReservationToken>,
        reservation_height: u32,
    ) -> Result<dashcore::Txid, PlatformWalletError> {
        match self
            .dispatch_unexpired(reservation_height, transaction)
            .await
        {
            GuardedDispatch::Stale => Err(PlatformWalletError::StaleReservation),
            GuardedDispatch::Sent(Ok(txid)) => Ok(txid),
            GuardedDispatch::Sent(Err(error)) => {
                if matches!(error, BroadcastError::Rejected { .. }) {
                    self.release_transaction_reservation(accounts, transaction, token)
                        .await;
                }
                Err(error.into())
            }
        }
    }
}

#[cfg(test)]
mod tests;
