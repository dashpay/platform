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
    ///
    /// The age check orders against key-wallet's `ReservationSet` TTL
    /// sweep — it runs inside coin selection, which mutates wallet state
    /// under the manager WRITE lock — and `last_processed_height`
    /// advancement (same lock): a reservation that passes the check under
    /// this guard cannot already have been swept, because key-wallet's TTL
    /// exceeds `RESERVATION_MAX_AGE_BLOCKS` on the same height clock, and
    /// self-releases only run on this transaction's own rejection/abandon
    /// paths, which are sequenced after this call returns. That proof of
    /// still-held ownership is what authorizes the pin taken in the same
    /// guarded section (the pin's owner check).
    ///
    /// The guard is deliberately DROPPED before the broadcaster await. The
    /// production `SpvBroadcaster` waits on dash-spv's mempool pipeline,
    /// and that pipeline's local-transaction handler takes `wallet.write()`
    /// on this same manager lock before it can process the very
    /// echo/IS-lock/confirmation events the wait needs — held across the
    /// await, the guard starves the pipeline and every dispatch rides the
    /// full acceptance timeout to an ambiguous verdict while the whole
    /// manager stalls behind tokio's write-preferring queue. (Same
    /// lock-free shape as `broadcast_releasing_on_rejection`.)
    ///
    /// What spans the await instead is the **in-broadcast pin**
    /// ([`WalletGeneration::pin_in_broadcast`](super::WalletGeneration::pin_in_broadcast)),
    /// installed on the manager-registered generation while the guard was
    /// still held. Both production broadcasters can suspend *before*
    /// submission (the SPV path awaits configuration, event subscription and
    /// the network lock ahead of its local dispatch), catch-up can advance
    /// the clock by many blocks in that gap, and async scheduling puts no
    /// bound on it — so a freshness check alone is not an ordering
    /// invariant against the TTL sweep + re-reserve race. The pin is: it
    /// has no TTL while the dispatch is in flight, and every coin-selection
    /// choke point refuses a build whose selection picked a pinned input
    /// (under the same write lock the sweep runs under).
    ///
    /// # Where the fence is released, and why that point is safe
    ///
    /// The pin is *not* simply dropped when the broadcaster returns. That
    /// return means "the transaction may now be on the network", not "this
    /// wallet has observed the spend", and the two differ per broadcaster:
    /// `SpvBroadcaster` injects into dash-spv's local mempool pipeline, so the
    /// inputs leave this wallet's selectable set within milliseconds;
    /// `DapiBroadcaster::broadcast` only awaits `sdk.execute` and injects
    /// nothing, so on that path the inputs are still selectable while the
    /// transaction is in flight. So:
    ///
    /// * **Definitive pre-send rejection** (`BroadcastError::Rejected`) — the
    ///   transaction provably did not reach the network. The fence is dropped
    ///   immediately here, and the caller releases the reservation in the same
    ///   breath, so an instant rebuild can reselect the inputs.
    /// * **Anything else** (accepted, or an ambiguous `MaybeSent`) — the pin is
    ///   converted to a **pending-spend fence** that lasts until this wallet
    ///   OBSERVES the outpoints spent
    ///   ([`WalletGeneration::observe_spent`](super::WalletGeneration::observe_spent)),
    ///   by the dispatch's own transaction or by a competing one.
    ///
    /// # Why the fence waits for an observation instead of a height bound
    ///
    /// A pending-spend phase bounded at `last_processed_height + N` is unsound
    /// wherever the height is sampled — before the await, after it, after it
    /// under a still-held guard. Any such bound can be consumed by a routine
    /// historical catch-up: the wallet advances that height by thousands of
    /// blocks in seconds, and those blocks were mined BEFORE this transaction
    /// was submitted, so they are not evidence that it has been seen or
    /// dropped. On the `DapiBroadcaster` path — which returns from
    /// `sdk.execute` without injecting anything into local wallet state — the
    /// input then becomes reselectable while the transaction is in flight.
    ///
    /// The release condition is therefore evidence, not elapsed chain: the
    /// outpoint is freed when the wallet sees it spent. That is a fact about
    /// this transaction rather than about the chain's past, and it arrives on
    /// both broadcaster paths — SPV within milliseconds via its local mempool
    /// pipeline, DAPI when the transaction is relayed back or lands in a block.
    ///
    /// There is NO backstop timeout behind that, and deliberately so. A
    /// monotonic deadline as a liveness valve would not help: a clock catch-up
    /// cannot fast-forward is still not evidence about this transaction, and
    /// once it lapsed the next build could sign a conflicting spend of inputs
    /// the original might still take. A transaction the wallet never observes
    /// at all — evicted
    /// for fee, conflicted away unseen — therefore holds its inputs for the rest
    /// of the process. That is the correct trade: those are exactly the inputs a
    /// possibly-live signed transaction spends. See the
    /// [`in_broadcast`](super::WalletGeneration) field docs for the invariant
    /// and for the two liveness shapes that may shorten the wait without
    /// weakening it.
    ///
    /// # Why there is no post-await manager guard
    ///
    /// A height-bounded fence would need one: its height would have to be
    /// sampled and installed inside a single manager read guard, or a writer
    /// queued behind it could advance the clock in between and the fence
    /// would land already lapsed. With no clock to sample at all there is
    /// nothing for a height writer to interleave with — the settle sets a flag
    /// inside the `in_broadcast` critical section. So it needs no manager
    /// lock, and this method touches the wallet-manager lock exactly once,
    /// before the send, which also spares every dispatch a lock acquisition.
    ///
    /// A wallet no longer in the manager skips the pin (there is no
    /// registered generation to fence builds on — they cannot fund from a
    /// removed wallet); liveness is the FFI layer's generation check,
    /// established before this runs.
    ///
    /// Callers do their stale/rejection reconciliation AFTER this returns:
    /// those paths retake manager locks.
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
            // Pin BEFORE the guard drops: check-and-pin is one atomic step,
            // and freshness under this guard proves the reservation is still
            // ours to pin (see the method docs). The pin outlives the guard,
            // and — unless the send is definitively rejected — outlives the
            // broadcaster return too, as a pending-spend fence.
            //
            // `height` is NOT handed to the pin, and no height is sampled for
            // it later either. It authorizes the freshness check and nothing
            // else; the fence answers to observed spends and to NO clock of any
            // kind — not chain height, not wall time — because nothing that
            // merely elapses is evidence about this transaction (see the method
            // docs).
            info.map(|info| info.generation.pin_in_broadcast(transaction))
            // Guard dropped here — holding it across the await starves the
            // SPV pipeline that must complete the wait; the pin, not the
            // guard, covers check-to-wire.
        };
        let outcome = self.broadcaster.broadcast(transaction).await;
        // The pin already fences by default, so the inputs stay held on EVERY
        // exit from the await above — including one this code never observes:
        // the dispatching future being cancelled, or an unwind, mid-`broadcast`.
        // Neither says anything about whether the transaction reached the
        // network, and freeing the inputs there lets an immediate reselection
        // double-spend a transaction already on the wire.
        //
        // Only a definitive pre-send rejection proves nothing was sent, so it is
        // the one outcome that releases. An ambiguous `MaybeSent` stays fenced.
        if let Some(pin) = in_broadcast_pin {
            if matches!(
                outcome,
                Err(crate::broadcaster::BroadcastError::Rejected { .. })
            ) {
                // Provably nothing on the wire: free the outpoints outright, so
                // an immediate rebuild can reselect them.
                pin.settle_released();
            } else {
                // EVERY non-rejection outcome — accepted or ambiguous
                // `MaybeSent` — opens the pending-spend phase, which holds the
                // outpoints until the wallet observes them spent. No manager
                // guard is taken: there is no height to sample, so there is
                // nothing for a concurrent height writer to interleave with.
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
    /// Delegates to the injected [`TransactionBroadcaster`] which may use
    /// SPV (P2P) or DAPI (gRPC) depending on how the wallet was constructed.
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
    ///
    /// `build_signed` reserves the selected inputs in the funding account's
    /// `ReservationSet` and leaves the reservation held on success (expecting
    /// this broadcast). On a definitive rejection the reservation is released
    /// so an immediate retry can reselect those inputs; on an ambiguous
    /// failure it is kept. See
    /// [`broadcast_releasing_on_rejection`](crate::wallet::reservations::broadcast_releasing_on_rejection)
    /// for the full rationale.
    ///
    /// `account_type`/`account_index` identify the funding account handed to
    /// `set_funding` when the transaction was built.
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
    ///
    /// Same policy as
    /// [`broadcast_finalized_transaction`](Self::broadcast_finalized_transaction):
    /// a definitive [`BroadcastError::Rejected`] releases the reservation for an
    /// immediate rebuild; an ambiguous `MaybeSent` keeps it. Unlike the
    /// `StandardAccountType`-typed
    /// [`broadcast_transaction_releasing_reservation`](Self::broadcast_transaction_releasing_reservation)
    /// used by the immediate send path, this takes an [`AccountTypePreference`]
    /// so it ALSO reconciles a CoinJoin-funded deferred payment — one whose
    /// `build_signed`/`finalize` reserved the selected inputs but which has no
    /// `StandardAccountType`, and whose reservation would otherwise stay held
    /// until the TTL backstop.
    ///
    /// The release delegates to
    /// [`release_transaction_reservation`](Self::release_transaction_reservation),
    /// so it acts only on the wallet *generation* this handle names (a wallet
    /// re-created under the same id between build and broadcast cannot have its
    /// reservation freed by this token) AND — via `token` — only on inputs this
    /// build still owns. The deferred registry can hold the reservation across a
    /// long build→broadcast gap, so a TTL sweep re-reserving the same inputs
    /// under a new token is a real risk; the owner guard closes that
    /// release/re-reserve race.
    ///
    /// `accounts` are the concrete accounts that contributed the transaction's
    /// inputs (`SignedCoreTransaction::funding_accounts`) — a pooled send spans
    /// several, and key-wallet reserves per account, so a rejection must
    /// release on EVERY one of them. `token` is the [`ReservationToken`] that
    /// build stamped across all of them
    /// (`SignedCoreTransaction::reservation_token`), `None` only when the build
    /// reserved nothing.
    /// `reservation_height` is the height the funding reservation was
    /// stamped at; the age bound is re-checked ATOMICALLY with dispatch
    /// under the manager read guard ([`Self::dispatch_unexpired`]) — a
    /// pre-checked age is not an invariant, because catch-up can advance
    /// the clock and a concurrent finalization can sweep + re-reserve the
    /// inputs between a caller's check and the send. The same guarded
    /// section installs the in-broadcast pin that fences the inputs against
    /// that sweep + re-reserve for the whole broadcaster await — the same
    /// primitive as the finalized-handle path. On the stale outcome
    /// nothing was sent and NOTHING is released here: the caller owns the
    /// reconciliation policy (the registry reconciles owner-guarded).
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
