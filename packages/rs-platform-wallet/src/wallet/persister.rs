//! Per-wallet persistence handles.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use dashcore::{Address, OutPoint, Txid};
use key_wallet::account::AccountType;
use key_wallet::managed_account::address_pool::AddressPoolType;
use key_wallet::managed_account::transaction_record::TransactionRecord;

use crate::changeset::flush_ledger::{keeps_a_buffer, FlushLedgers};
use crate::changeset::{
    ClientStartState, DpnsNameStateEntry, FlushLedger, PersistenceCapabilities, PersistenceError,
    PersistenceErrorKind, PlatformWalletChangeSet, PlatformWalletPersistence, StoreAndCommitError,
};
use crate::error::PlatformWalletError;
use crate::wallet::platform_wallet::WalletId;
use dpp::prelude::Identifier;

/// Transient tx-record misses collapsed during one wait or sweep, reported as
/// a single line when it ends.
#[derive(Debug, Default)]
pub(crate) struct TransientMissTally {
    misses: usize,
}

impl TransientMissTally {
    #[cfg(test)]
    pub(crate) fn misses(&self) -> usize {
        self.misses
    }
}

impl Drop for TransientMissTally {
    fn drop(&mut self) {
        if self.misses > 0 {
            tracing::debug!(
                transient_misses = self.misses,
                "Core tx-record reads hit transient backend failures during this pass; \
                 each was read as a miss and will be retried"
            );
        }
    }
}

/// Per-wallet persistence handle.
#[derive(Clone)]
pub struct WalletPersister {
    wallet_id: WalletId,
    inner: Arc<dyn PlatformWalletPersistence>,
    contact_payment_gate: Arc<tokio::sync::Mutex<()>>,
    /// Orders the raising of the hold on unrestored private payments
    /// ([`Self::hold_until_private_payments_restored`]) against a held
    /// public request's repeat broadcast ([`Self::held_request_dispatch`]):
    /// the broadcast holds it shared from its check of the hold through its
    /// dispatch, and the raise takes it alone. So a repeat broadcast is
    /// either decided after the hold stands, and not made, or wholly made
    /// before it. Shared by the clones the wallet and its views hold.
    held_request_dispatch: Arc<tokio::sync::RwLock<()>>,
    /// Commitments of private contact request entries a private sync read
    /// back and recorded durably, whose records in the shielded store's
    /// private payment journal are to be discharged: the wallet's view
    /// notes them, and whoever holds the store discharges them (the shielded
    /// coordinator's sync pass, a restoration, a private payment). Shared by
    /// the clones the wallet and the coordinator hold. In memory only: a
    /// record left undischarged by a restart holds nothing, as the request
    /// it pays for is recorded. Only a shielded build keeps a journal to
    /// discharge, so only it keeps them.
    #[cfg(feature = "shielded")]
    read_back_private_entries: Arc<std::sync::Mutex<BTreeSet<[u8; 32]>>>,
    /// Commitments of private contact request entries a private sync read
    /// back and recorded, whose records' flush failed: noted read back
    /// (`read_back_private_entries`) once a later flush succeeds
    /// ([`Self::note_read_back_once_durable`]), at the wallet's next private
    /// sync, send or reservation. Shared by the clones the wallet and the
    /// coordinator hold. In memory only: a restart loses them with the
    /// records the failed flush did not keep.
    #[cfg(feature = "shielded")]
    unflushed_read_back_private_entries: Arc<std::sync::Mutex<BTreeSet<[u8; 32]>>>,
    /// The commitments of the private contact request payments whose journal
    /// records were discharged in this session (read back, never delivered,
    /// or proven expired). Shared by the clones the wallet and the
    /// coordinator hold. In memory only, as are the reservations they guard.
    discharged_private_entries: Arc<std::sync::Mutex<DischargedPrivateEntries>>,
    /// Whether the reservations of this wallet's unconfirmed private contact
    /// request payments from an earlier process may still be unrestored:
    /// raised at load for a wallet that bound a shielded account before, and
    /// lowered once a restoration from the shielded store succeeds. While it
    /// is up, public contact requests are neither sent nor accepted. Shared by
    /// the clones the wallet and its views hold. In memory only.
    private_payments_unrestored: Arc<AtomicBool>,
    /// The marker each identity's position record was last stored with in
    /// this session (`PrivateContactRequestsPosition::private_payments_unresolved`):
    /// a record whose marker, its identity's and the journal's together,
    /// differs from it is stored again. Absent when none was stored, when the
    /// last store or its flush failed, or once any flush of the wallet id's
    /// records failed for good since it was noted
    /// ([`StoredPrivateMarkers`]). Shared by the clones the wallet and the
    /// coordinator hold. In memory only.
    stored_private_markers: Arc<std::sync::Mutex<StoredPrivateMarkers>>,
    flush_ledger: Arc<FlushLedger>,
    #[cfg(feature = "shielded")]
    flush_losses_at_start: u64,
    /// The largest size of DashPay's private contact request store a page
    /// this wallet read proved, in this process
    /// ([`Self::private_store_size_proved`]). In memory only.
    private_store_size_proved: Arc<AtomicU64>,
    /// Why the last restoration of this wallet's private payments failed,
    /// while no later one succeeded (`PlatformWalletError::PrivateContactPaymentsNotRestored`
    /// then holds for it, not only for one not run yet). Shared by the
    /// clones the wallet and its views hold. In memory only.
    private_payment_restore_failure: Arc<std::sync::Mutex<Option<String>>>,
    #[cfg(feature = "shielded")]
    private_payment_restore_retry: Arc<std::sync::Mutex<Option<PrivatePaymentRestoreRetry>>>,
}

#[cfg(feature = "shielded")]
pub(crate) type PrivatePaymentRestoreRetry = Arc<
    dyn Fn(WalletPersister) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
        + Send
        + Sync,
>;

/// The commitments [`WalletPersister::note_discharged_private_entries`] noted, and the pairs the
/// journal's unresolved payments hold, all updated under one lock.
#[derive(Default)]
struct DischargedPrivateEntries {
    unreleased: BTreeSet<[u8; 32]>,
    session: BTreeSet<[u8; 32]>,
    /// The (sender, recipient) pair of each private contact request payment the shielded store's
    /// journal keeps, by its entry's commitment
    /// ([`WalletPersister::note_journaled_private_payments`]): the wallet's hold on the pair, which
    /// no identity's removal drops. A commitment in `session` is never added, and one noted there
    /// is removed, so a discharged payment holds nothing. Only a shielded build journals: empty
    /// otherwise.
    journaled: BTreeMap<[u8; 32], (Identifier, Identifier)>,
}

/// The marker each identity's position record was last stored with
/// ([`WalletPersister::note_private_marker_stored`]), with how many flushes of the wallet id's
/// records had failed for good when they were noted. One more since dropped what the backend had
/// buffered, whoever made that flush, and a store noted here may still have been in it: so none is
/// known stored any longer, and all are forgotten ([`WalletPersister::stored_markers`]).
#[derive(Default)]
struct StoredPrivateMarkers {
    markers: BTreeMap<Identifier, bool>,
    losses: u64,
}

/// Why records stored for a wallet are not known to be durable
/// ([`WalletPersister::store_durably`], [`WalletPersister::flush_durably`]).
#[derive(Debug, thiserror::Error)]
pub(crate) enum NotDurable {
    /// A flush of the wallet id's records failed for good, the backend dropping what it buffered:
    /// since before the store, for a store made durable, and since the handle was made otherwise
    /// (`WalletPersister::buffered_writes_lost`).
    #[error(
        "a flush of the wallet's records failed for good, and the backend dropped what it \
         had buffered"
    )]
    Lost,
    /// The store this call made failed, so nothing was flushed. From a backend that commits a store
    /// in one step ([`PlatformWalletPersistence::store_and_commit`]) it says more: the changeset
    /// was refused before it was staged, so none of it is buffered and none of it is on disk, and
    /// after a transient failure it may be issued again.
    #[error("{0}")]
    Store(PersistenceError),
    /// The flush this call made failed, or the commit of a store made in one step: a transient
    /// failure keeps what the backend buffered, any other drops it.
    #[error("{0}")]
    Flush(PersistenceError),
    /// Another flush of the wallet id's records has not returned, or
    /// returned while the call ran.
    #[error(
        "another flush of the wallet's records is in progress, or returned while this one \
         ran, so what was flushed may not be everything stored, or may not be what was \
         written last"
    )]
    OtherFlushUnsettled,
}

fn losses_of(
    ledger: &FlushLedger,
    backend: &dyn PlatformWalletPersistence,
    wallet_id: WalletId,
) -> u64 {
    let dropped_unseen = if keeps_a_buffer(backend) {
        backend.buffered_writes_dropped(wallet_id).unwrap_or(0)
    } else {
        0
    };
    ledger.lost().saturating_add(dropped_unseen)
}

/// What was counted for a wallet when it was read, before a store that is
/// then made durable: the losses ([`WalletPersister::losses`]), and in its
/// [`FlushLedger`] the flushes that failed at all and those that returned.
#[derive(Clone, Copy)]
struct FlushesSoFar {
    lost: u64,
    failed: u64,
    returned: u64,
}

impl WalletPersister {
    /// A handle for `wallet_id`'s records on `inner`.
    pub fn new(wallet_id: WalletId, inner: Arc<dyn PlatformWalletPersistence>) -> Self {
        let flush_ledger = FlushLedgers::of_backend(&inner).of(wallet_id);
        #[cfg(feature = "shielded")]
        let flush_losses_at_start = losses_of(&flush_ledger, inner.as_ref(), wallet_id);
        Self {
            wallet_id,
            inner,
            contact_payment_gate: Arc::new(tokio::sync::Mutex::new(())),
            held_request_dispatch: Arc::default(),
            #[cfg(feature = "shielded")]
            read_back_private_entries: Arc::default(),
            #[cfg(feature = "shielded")]
            unflushed_read_back_private_entries: Arc::default(),
            discharged_private_entries: Arc::default(),
            private_payments_unrestored: Arc::default(),
            stored_private_markers: Arc::default(),
            #[cfg(feature = "shielded")]
            flush_losses_at_start,
            flush_ledger,
            private_store_size_proved: Arc::default(),
            private_payment_restore_failure: Arc::default(),
            #[cfg(feature = "shielded")]
            private_payment_restore_retry: Arc::default(),
        }
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn note_private_payment_restore(&self, failure: Option<String>) {
        *self
            .private_payment_restore_failure
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = failure;
    }

    pub(crate) fn private_payment_restore_failure(&self) -> Option<String> {
        self.private_payment_restore_failure
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn set_private_payment_restore_retry(&self, retry: PrivatePaymentRestoreRetry) {
        *self
            .private_payment_restore_retry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(retry);
    }

    #[cfg(feature = "shielded")]
    pub(crate) async fn retry_private_payment_restore(&self) -> bool {
        let retry = self
            .private_payment_restore_retry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        match retry {
            Some(retry) => {
                retry(self.clone()).await;
                true
            }
            None => false,
        }
    }

    pub(crate) fn note_private_marker_stored(&self, owner: Identifier, marker: Option<bool>) {
        let mut stored = self.stored_markers();
        match marker {
            Some(marker) => stored.markers.insert(owner, marker),
            None => stored.markers.remove(&owner),
        };
    }

    pub(crate) fn store_private_marker_record(
        &self,
        owner: Identifier,
        marker: bool,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        let losses_before = self.losses();
        let outcome = self.store(changeset);
        let mut stored = self.stored_markers();
        if outcome.is_ok() && stored.losses == losses_before {
            stored.markers.insert(owner, marker);
        } else {
            stored.markers.remove(&owner);
        }
        drop(stored);
        outcome
    }

    fn stored_markers(&self) -> std::sync::MutexGuard<'_, StoredPrivateMarkers> {
        let mut stored = self
            .stored_private_markers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let losses = self.losses();
        if stored.losses != losses {
            stored.markers.clear();
            stored.losses = losses;
        }
        stored
    }

    pub(crate) fn private_marker_stored(&self, owner: &Identifier) -> Option<bool> {
        self.stored_markers().markers.get(owner).copied()
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn note_read_back_private_entries(
        &self,
        commitments: impl IntoIterator<Item = [u8; 32]>,
    ) {
        self.read_back_entries().extend(commitments);
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn note_read_back_once_durable(
        &self,
        commitments: impl IntoIterator<Item = [u8; 32]>,
    ) {
        let pending = {
            let mut unflushed = self.unflushed_read_back_entries();
            unflushed.extend(commitments);
            std::mem::take(&mut *unflushed)
        };
        if pending.is_empty() {
            return;
        }
        match self.flush_durably() {
            Ok(()) => self.note_read_back_private_entries(pending),
            Err(NotDurable::Flush(error)) if error.is_transient() => {
                tracing::warn!(
                    %error,
                    kept = pending.len(),
                    "private requests read back are not durably recorded; their journal \
                     records stay until a later flush succeeds"
                );
                self.unflushed_read_back_entries().extend(pending);
            }
            Err(NotDurable::OtherFlushUnsettled) => {
                tracing::warn!(
                    kept = pending.len(),
                    "private requests read back while another flush of this wallet's records \
                     is in progress, returned meanwhile, or failed keeping what it took, are \
                     not noted yet; a later call notes them"
                );
                self.unflushed_read_back_entries().extend(pending);
            }
            Err(NotDurable::Flush(error) | NotDurable::Store(error)) => {
                tracing::error!(
                    %error,
                    dropped = pending.len(),
                    "private requests read back are not durably recorded, and the backend \
                     dropped what it buffered; their journal records stay"
                );
            }
            Err(NotDurable::Lost) => tracing::warn!(
                dropped = pending.len(),
                "private requests read back after this wallet's records were lost are not \
                 noted; their journal records stay for the next process"
            ),
        }
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn read_back_awaiting_flush(&self, commitment: &[u8; 32]) -> bool {
        self.unflushed_read_back_entries().contains(commitment)
    }

    #[cfg(feature = "shielded")]
    fn unflushed_read_back_entries(&self) -> std::sync::MutexGuard<'_, BTreeSet<[u8; 32]>> {
        self.unflushed_read_back_private_entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn take_read_back_private_entries(&self) -> BTreeSet<[u8; 32]> {
        std::mem::take(&mut *self.read_back_entries())
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn note_discharged_private_entries(
        &self,
        commitments: impl IntoIterator<Item = [u8; 32]>,
    ) {
        let mut discharged = self.discharged_entries();
        for commitment in commitments {
            discharged.unreleased.insert(commitment);
            discharged.session.insert(commitment);
            discharged.journaled.remove(&commitment);
        }
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn note_journaled_private_payments(
        &self,
        payments: impl IntoIterator<Item = ([u8; 32], Identifier, Identifier)>,
    ) {
        let mut entries = self.discharged_entries();
        for (commitment, sender, recipient) in payments {
            if !entries.session.contains(&commitment) {
                entries.journaled.insert(commitment, (sender, recipient));
            }
        }
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn forget_journaled_private_payments(&self, commitments: &[[u8; 32]]) {
        let mut entries = self.discharged_entries();
        for commitment in commitments {
            entries.journaled.remove(commitment);
        }
    }

    pub(crate) fn private_sender_journaled(&self, sender: &Identifier) -> Option<Identifier> {
        self.discharged_entries()
            .journaled
            .values()
            .find(|(journaled_sender, _)| journaled_sender == sender)
            .map(|(_, recipient)| *recipient)
    }

    pub(crate) fn private_pair_journaled(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
    ) -> bool {
        self.discharged_entries()
            .journaled
            .values()
            .any(|pair| *pair == (*sender, *recipient))
    }

    pub(crate) fn private_entry_discharged(&self, commitment: &[u8; 32]) -> bool {
        self.discharged_entries().session.contains(commitment)
    }

    pub(crate) fn has_unreleased_discharged_private_entries(&self) -> bool {
        !self.discharged_entries().unreleased.is_empty()
    }

    pub(crate) fn take_unreleased_discharged_private_entries(&self) -> BTreeSet<[u8; 32]> {
        std::mem::take(&mut self.discharged_entries().unreleased)
    }

    fn discharged_entries(&self) -> std::sync::MutexGuard<'_, DischargedPrivateEntries> {
        self.discharged_private_entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn has_read_back_private_entries(&self) -> bool {
        !self.read_back_entries().is_empty()
    }

    #[cfg(feature = "shielded")]
    pub(crate) async fn hold_until_private_payments_restored(&self) {
        self.hold_until_private_payments_restored_while(|| Some(()))
            .await;
    }

    /// [`Self::hold_until_private_payments_restored`], for a caller whose reason to hold may be
    /// overtaken while the raise waits its turn: once the raise may go ahead, `still_unrestored`
    /// answers with the caller's lock on what could overtake it, kept until the hold is raised, or
    /// with `None` when it was overtaken and nothing is raised. Whoever releases the hold
    /// ([`Self::private_payments_restored`]) for that reason does so under the same lock, so a
    /// raise and a release never cross: the raise either sees the release or comes wholly before
    /// it.
    #[cfg(feature = "shielded")]
    pub(crate) async fn hold_until_private_payments_restored_while<G>(
        &self,
        still_unrestored: impl FnOnce() -> Option<G>,
    ) {
        if self.private_payments_unrestored() {
            return;
        }
        let _no_repeat_broadcast = self.held_request_dispatch.write().await;
        let Some(_not_overtaken) = still_unrestored() else {
            return;
        };
        self.private_payments_unrestored
            .store(true, Ordering::Release);
    }

    pub(crate) async fn held_request_dispatch(&self) -> tokio::sync::RwLockReadGuard<'_, ()> {
        self.held_request_dispatch.read().await
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn private_payments_restored(&self) {
        self.private_payments_unrestored
            .store(false, Ordering::Release);
    }

    pub(crate) fn private_payments_unrestored(&self) -> bool {
        self.private_payments_unrestored.load(Ordering::Acquire)
    }

    #[cfg(feature = "shielded")]
    fn read_back_entries(&self) -> std::sync::MutexGuard<'_, BTreeSet<[u8; 32]>> {
        self.read_back_private_entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) async fn lock_contact_payments(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.contact_payment_gate.lock().await
    }

    pub(crate) fn store(&self, changeset: PlatformWalletChangeSet) -> Result<(), PersistenceError> {
        self.inner
            .store(self.wallet_id, self.as_the_backend_keeps_it(changeset))
    }

    fn as_the_backend_keeps_it(
        &self,
        mut changeset: PlatformWalletChangeSet,
    ) -> PlatformWalletChangeSet {
        if !self.persists_outbound_account_markers() {
            if let Some(contacts) = changeset.contacts.as_mut() {
                for established in contacts.established.values_mut() {
                    established.external_account_reference = None;
                }
            }
        }
        changeset
    }

    pub(crate) fn persists_outbound_account_markers(&self) -> bool {
        crate::changeset::persists_outbound_account_markers(self.inner.as_ref())
    }

    pub(crate) fn offers_store_and_commit(&self) -> bool {
        self.inner.offers_store_and_commit()
    }

    pub(crate) fn classify_store_failure(&self, error: PersistenceError) -> PlatformWalletError {
        PlatformWalletError::from_store_failure(self.inner.as_ref(), error)
    }

    pub(crate) fn classify_not_durable(&self, not_durable: NotDurable) -> PlatformWalletError {
        match not_durable {
            NotDurable::Store(error) if self.inner.offers_store_and_commit() => {
                PlatformWalletError::from_unstaged_store_failure(error)
            }
            NotDurable::Store(error) => self.classify_store_failure(error),
            NotDurable::Flush(error) => PlatformWalletError::from_flush_failure(error),
            NotDurable::Lost => PlatformWalletError::from_flush_failure(
                PersistenceError::backend_with_kind(PersistenceErrorKind::Fatal, not_durable),
            ),
            NotDurable::OtherFlushUnsettled => PlatformWalletError::from_flush_failure(
                PersistenceError::backend_with_kind(PersistenceErrorKind::Transient, not_durable),
            ),
        }
    }

    pub(crate) fn reset_platform_address_state(&self) -> Result<(), PersistenceError> {
        self.inner.reset_platform_address_state(self.wallet_id)
    }

    pub(crate) fn flush(&self) -> Result<(), PersistenceError> {
        self.flush_ledger.flush(self.inner.as_ref(), self.wallet_id)
    }

    /// Record `identity` as the recipient of this wallet's asset lock at
    /// `out_point`, the recipient alone and at once
    /// ([`PlatformWalletPersistence::assign_asset_lock_identity_recipient`]):
    /// `Ok` once committed, and any `Err` leaves nothing to commit later.
    /// Counted in the flush ledger like a flush: the backend writes what was
    /// buffered first, so a failure for good there is a loss the others must
    /// see.
    pub(crate) fn assign_asset_lock_identity_recipient(
        &self,
        out_point: OutPoint,
        identity: Identifier,
    ) -> Result<(), PersistenceError> {
        self.flush_ledger.assign_identity_recipient(
            self.inner.as_ref(),
            self.wallet_id,
            out_point,
            identity,
        )
    }

    /// Clear the stored used mark of this wallet's unsent address
    /// ([`PlatformWalletPersistence::release_unsent_pool_address`]), at once,
    /// counted in the flush ledger as a recipient assignment is.
    pub(crate) fn release_unsent_pool_address(
        &self,
        account_type: &AccountType,
        pool_type: AddressPoolType,
        index: u32,
        address: &Address,
    ) -> Result<(), PersistenceError> {
        self.flush_ledger.release_unsent_pool_address(
            self.inner.as_ref(),
            self.wallet_id,
            account_type,
            pool_type,
            index,
            address,
        )
    }

    pub(crate) fn store_durably(
        &self,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), NotDurable> {
        if self.inner.offers_store_and_commit() {
            return self.store_and_commit(changeset);
        }
        let before = self.flushes_so_far();
        self.store(changeset).map_err(NotDurable::Store)?;
        self.flush_what_was_stored(before)
    }

    pub(crate) fn withdraw_durably(
        &self,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), NotDurable> {
        if self.inner.offers_store_and_commit() {
            return self.store_and_commit(changeset);
        }
        let before = self.flushes_so_far();
        self.store(changeset).map_err(NotDurable::Store)?;
        if !self.store_commits_inline()
            && (self.flush_ledger.in_flight() != 0
                || self.flush_ledger.returned() != before.returned)
        {
            return Err(NotDurable::OtherFlushUnsettled);
        }
        self.flush_what_was_stored(before)
    }

    /// How many times what was buffered under this wallet's id was dropped: by a flush counted in
    /// the ledger that failed for good, or by a drain of the backend the ledger does not see, which
    /// the backend reports ([`PlatformWalletPersistence::buffered_writes_dropped`]). Compared,
    /// never read as a number: a flush the wallet made is in both counts.
    fn losses(&self) -> u64 {
        losses_of(&self.flush_ledger, self.inner.as_ref(), self.wallet_id)
    }

    fn flushes_so_far(&self) -> FlushesSoFar {
        FlushesSoFar {
            lost: self.losses(),
            failed: self.flush_ledger.failed(),
            returned: self.flush_ledger.returned(),
        }
    }

    fn flush_what_was_stored(&self, before: FlushesSoFar) -> Result<(), NotDurable> {
        if self.store_commits_inline() {
            return Ok(());
        }
        let flushed = self.flush();
        let another_in_progress = self.flush_ledger.in_flight() != 0;
        if let Err(error) = flushed {
            return Err(self.not_durable_after_its_flush_failed(
                error,
                another_in_progress,
                before,
            ));
        }
        if another_in_progress {
            return Err(NotDurable::OtherFlushUnsettled);
        }
        if self.losses() != before.lost {
            return Err(NotDurable::Lost);
        }
        if self.flush_ledger.failed() != before.failed {
            return Err(NotDurable::OtherFlushUnsettled);
        }
        if self.flush_ledger.returned() != before.returned + 1 {
            return Err(NotDurable::OtherFlushUnsettled);
        }
        Ok(())
    }

    fn store_and_commit(&self, changeset: PlatformWalletChangeSet) -> Result<(), NotDurable> {
        self.flush_ledger
            .store_and_commit(
                self.inner.as_ref(),
                self.wallet_id,
                self.as_the_backend_keeps_it(changeset),
            )
            .map_err(|not_committed| match not_committed {
                StoreAndCommitError::NotStaged(error) => NotDurable::Store(error),
                StoreAndCommitError::NotCommitted(error) => NotDurable::Flush(error),
            })
    }

    fn not_durable_after_its_flush_failed(
        &self,
        error: PersistenceError,
        another_in_progress: bool,
        before: FlushesSoFar,
    ) -> NotDurable {
        let another_returned = self.flush_ledger.returned() != before.returned + 1;
        let answer = if !error.is_transient() {
            (another_in_progress || another_returned).then_some(NotDurable::Lost)
        } else if another_in_progress {
            Some(NotDurable::OtherFlushUnsettled)
        } else if self.losses() != before.lost {
            Some(NotDurable::Lost)
        } else {
            another_returned.then_some(NotDurable::OtherFlushUnsettled)
        };
        match answer {
            Some(answer) => {
                tracing::warn!(
                    %error,
                    %answer,
                    "a flush made to make a store durable failed, and may not be the flush \
                     that took what was stored"
                );
                answer
            }
            None => NotDurable::Flush(error),
        }
    }

    /// Make every record stored for this wallet before the call durable, and answer `Ok` only once
    /// it is: at once for a backend that keeps no buffer ([`keeps_a_buffer`]), after a flush that
    /// succeeds otherwise, and never once a flush of the wallet id's records failed for good since
    /// this handle was made ([`Self::buffered_writes_lost`]).
    #[cfg(feature = "shielded")]
    pub(crate) fn flush_durably(&self) -> Result<(), NotDurable> {
        if !keeps_a_buffer(self.inner.as_ref()) {
            return Ok(());
        }
        if self.buffered_writes_lost() {
            return Err(NotDurable::Lost);
        }
        let failed_before = self.flush_ledger.failed();
        let returned_before = self.flush_ledger.returned();
        self.flush().map_err(NotDurable::Flush)?;
        if self.flush_ledger.in_flight() != 0 {
            return Err(NotDurable::OtherFlushUnsettled);
        }
        if self.buffered_writes_lost() {
            return Err(NotDurable::Lost);
        }
        if self.flush_ledger.failed() != failed_before {
            return Err(NotDurable::OtherFlushUnsettled);
        }
        if self.flush_ledger.returned() != returned_before + 1 {
            return Err(NotDurable::OtherFlushUnsettled);
        }
        Ok(())
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn buffered_writes_lost(&self) -> bool {
        self.losses() != self.flush_losses_at_start
    }

    pub(crate) fn note_private_store_size_proved(&self, size: u64) {
        self.private_store_size_proved
            .fetch_max(size, Ordering::SeqCst);
    }

    pub(crate) fn private_store_size_proved(&self) -> u64 {
        self.private_store_size_proved.load(Ordering::SeqCst)
    }

    pub(crate) fn store_commits_inline(&self) -> bool {
        self.inner.store_commits_inline()
    }

    pub(crate) fn persists_backfill_coverage(&self) -> bool {
        crate::changeset::persists_backfill_coverage(self.inner.as_ref())
    }

    pub(crate) fn persistence_capabilities(&self) -> PersistenceCapabilities {
        self.inner.persistence_capabilities()
    }

    pub(crate) fn persists_p2pqkh_addresses(&self) -> bool {
        self.persistence_capabilities()
            .contains(PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES)
    }

    pub(crate) fn persists_private_contact_scan_state(&self) -> bool {
        self.persistence_capabilities()
            .contains(PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART)
    }

    pub(crate) fn load(&self) -> Result<ClientStartState, PersistenceError> {
        self.inner.load()
    }

    pub(crate) fn get_core_tx_record(
        &self,
        txid: &Txid,
    ) -> Result<Option<TransactionRecord>, PersistenceError> {
        self.inner.get_core_tx_record(self.wallet_id, txid)
    }

    pub(crate) fn get_core_tx_record_or_transient_miss(
        &self,
        txid: &Txid,
        tally: &mut TransientMissTally,
    ) -> Result<Option<TransactionRecord>, PersistenceError> {
        match self.get_core_tx_record(txid) {
            Err(e) if e.is_transient() => {
                tally.misses += 1;
                tracing::trace!(
                    %txid,
                    error = %e,
                    "Core tx-record read hit a transient backend failure; reading as a miss"
                );
                Ok(None)
            }
            other => other,
        }
    }

    /// Enumerate the persisted Core transaction ids scoped to this wallet, tagged with the host's
    /// wallet-funded verdict. Used by DashPay sent-payment reconstruction to fetch the full records
    /// via [`Self::get_core_tx_record`]. `None` means the backend does not support wallet-scoped
    /// enumeration (never "empty table").
    pub(crate) fn list_wallet_core_txids(
        &self,
    ) -> Result<Option<Vec<crate::changeset::traits::ListedCoreTxid>>, PersistenceError> {
        self.inner.list_wallet_core_txids(self.wallet_id)
    }

    pub(crate) fn get_dpns_name_state(
        &self,
        wallet_identity_id: &Identifier,
        normalized_label: &str,
    ) -> Result<Option<DpnsNameStateEntry>, PersistenceError> {
        self.inner
            .get_dpns_name_state(self.wallet_id, wallet_identity_id, normalized_label)
    }
}

/// No-op platform persistence for standalone wallets.
pub struct NoPlatformPersistence;

impl PlatformWalletPersistence for NoPlatformPersistence {
    /// Nothing is ever written, so nothing survives a restart. (Redundant
    /// with the trait's fail-closed default — kept explicit as documentation.)
    fn persists_durably(&self) -> bool {
        false
    }

    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

#[cfg(test)]
mod tests;
