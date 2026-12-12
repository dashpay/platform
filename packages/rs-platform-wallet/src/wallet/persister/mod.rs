//! Per-wallet persistence handles wrapping a shared [`PlatformWalletPersistence`].

mod private_session;

use std::collections::BTreeSet;
use std::sync::Arc;

use dashcore::Txid;
use dpp::prelude::Identifier;
use key_wallet::managed_account::transaction_record::TransactionRecord;

use crate::changeset::flush_ledger::{keeps_a_buffer, FlushLedgers};
use crate::changeset::traits::ListedCoreTxid;
use crate::changeset::{
    persists_backfill_coverage, persists_outbound_account_markers, ClientStartState,
    DpnsNameStateEntry, FlushLedger, PersistenceCapabilities, PersistenceError,
    PersistenceErrorKind, PlatformWalletChangeSet, PlatformWalletPersistence, StoreAndCommitError,
};
use crate::error::PlatformWalletError;
use crate::wallet::platform_wallet::WalletId;

use private_session::PrivateContactSession;
#[cfg(feature = "shielded")]
pub(crate) use private_session::PrivatePaymentRestoreRetry;

/// Transient tx-record misses collapsed during one wait or sweep, logged once on drop.
#[derive(Debug, Default)]
pub(crate) struct TransientMissTally {
    misses: usize,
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

/// Per-wallet persistence handle binding a fixed `wallet_id` to a shared backend.
#[derive(Clone)]
pub struct WalletPersister {
    wallet_id: WalletId,
    inner: Arc<dyn PlatformWalletPersistence>,
    contact_payment_gate: Arc<tokio::sync::Mutex<()>>,
    flush_ledger: Arc<FlushLedger>,
    #[cfg(feature = "shielded")]
    flush_losses_at_start: u64,
    private: Arc<PrivateContactSession>,
}

/// Why records stored for a wallet are not known to be durable.
#[derive(Debug, thiserror::Error)]
pub(crate) enum NotDurable {
    /// A flush or backend drain dropped what was buffered for this wallet.
    #[error(
        "a flush of the wallet's records failed for good, and the backend dropped what it \
         had buffered"
    )]
    Lost,
    /// `store` (or unstaged `store_and_commit`) failed before flushing.
    #[error("{0}")]
    Store(PersistenceError),
    /// This call's `flush` (or `store_and_commit` commit) failed with no competing flush.
    #[error("{0}")]
    Flush(PersistenceError),
    /// Another flush is in progress or returned across this call, leaving durability unsettled.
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

#[derive(Clone, Copy)]
struct FlushesSoFar {
    lost: u64,
    failed: u64,
    returned: u64,
}

impl WalletPersister {
    /// Create a per-wallet handle sharing the backend-scoped [`FlushLedger`] for `wallet_id`.
    pub fn new(wallet_id: WalletId, inner: Arc<dyn PlatformWalletPersistence>) -> Self {
        let flush_ledger = FlushLedgers::of_backend(&inner).of(wallet_id);
        #[cfg(feature = "shielded")]
        let flush_losses_at_start = losses_of(&flush_ledger, inner.as_ref(), wallet_id);
        Self {
            wallet_id,
            inner,
            contact_payment_gate: Arc::new(tokio::sync::Mutex::new(())),
            flush_ledger,
            #[cfg(feature = "shielded")]
            flush_losses_at_start,
            private: Arc::default(),
        }
    }

    // -- Private contact request session state (delegated to `PrivateContactSession`) --

    #[cfg(feature = "shielded")]
    pub(crate) fn note_private_payment_restore(&self, failure: Option<String>) {
        self.private.note_restore(failure);
    }

    pub(crate) fn private_payment_restore_failure(&self) -> Option<String> {
        self.private.restore_failure()
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn set_private_payment_restore_retry(&self, retry: PrivatePaymentRestoreRetry) {
        self.private.set_restore_retry(retry);
    }

    #[cfg(feature = "shielded")]
    pub(crate) async fn retry_private_payment_restore(&self) -> bool {
        match self.private.restore_retry() {
            Some(retry) => {
                retry(self.clone()).await;
                true
            }
            None => false,
        }
    }

    pub(crate) fn note_private_marker_stored(&self, owner: Identifier, marker: Option<bool>) {
        self.private
            .note_marker_stored(owner, marker, self.losses());
    }

    pub(crate) fn store_private_marker_record(
        &self,
        owner: Identifier,
        marker: bool,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        let losses_before = self.losses();
        let outcome = self.store(changeset);
        self.private.finish_marker_store(
            owner,
            marker,
            outcome.is_ok(),
            losses_before,
            self.losses(),
        );
        outcome
    }

    pub(crate) fn private_marker_stored(&self, owner: &Identifier) -> Option<bool> {
        self.private.marker_stored(owner, self.losses())
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn note_read_back_private_entries(
        &self,
        commitments: impl IntoIterator<Item = [u8; 32]>,
    ) {
        self.private.note_read_back(commitments);
    }

    /// Note read-back commitments for journal discharge once their durable flush settles; retains
    /// them across transient/unsettled flushes and drops them if the backend dropped the buffer.
    #[cfg(feature = "shielded")]
    pub(crate) fn note_read_back_once_durable(
        &self,
        commitments: impl IntoIterator<Item = [u8; 32]>,
    ) {
        let pending = self.private.extend_and_take_unflushed(commitments);
        if pending.is_empty() {
            return;
        }
        match self.flush_durably() {
            Ok(()) => self.private.note_read_back(pending),
            Err(NotDurable::Flush(error)) if error.is_transient() => {
                tracing::warn!(
                    %error,
                    kept = pending.len(),
                    "private requests read back are not durably recorded; keeping until a later flush succeeds"
                );
                self.private.requeue_unflushed(pending);
            }
            Err(NotDurable::OtherFlushUnsettled) => {
                tracing::warn!(
                    kept = pending.len(),
                    "private requests read back while another flush is unsettled; keeping for a later call"
                );
                self.private.requeue_unflushed(pending);
            }
            Err(NotDurable::Flush(error) | NotDurable::Store(error)) => {
                tracing::error!(
                    %error,
                    dropped = pending.len(),
                    "private requests read back lost with dropped buffer; journal records stay"
                );
            }
            Err(NotDurable::Lost) => {
                tracing::warn!(
                    dropped = pending.len(),
                    "private requests read back after wallet records were lost are not noted"
                );
            }
        }
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn read_back_awaiting_flush(&self, commitment: &[u8; 32]) -> bool {
        self.private.read_back_awaiting_flush(commitment)
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn take_read_back_private_entries(&self) -> BTreeSet<[u8; 32]> {
        self.private.take_read_back()
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn has_read_back_private_entries(&self) -> bool {
        self.private.has_read_back()
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn note_discharged_private_entries(
        &self,
        commitments: impl IntoIterator<Item = [u8; 32]>,
    ) {
        self.private.note_discharged(commitments);
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn note_journaled_private_payments(
        &self,
        payments: impl IntoIterator<Item = ([u8; 32], Identifier, Identifier)>,
    ) {
        self.private.note_journaled(payments);
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn forget_journaled_private_payments(&self, commitments: &[[u8; 32]]) {
        self.private.forget_journaled(commitments);
    }

    pub(crate) fn private_sender_journaled(&self, sender: &Identifier) -> Option<Identifier> {
        self.private.private_sender_journaled(sender)
    }

    pub(crate) fn private_pair_journaled(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
    ) -> bool {
        self.private.private_pair_journaled(sender, recipient)
    }

    pub(crate) fn private_entry_discharged(&self, commitment: &[u8; 32]) -> bool {
        self.private.private_entry_discharged(commitment)
    }

    pub(crate) fn has_unreleased_discharged_private_entries(&self) -> bool {
        self.private.has_unreleased_discharged()
    }

    pub(crate) fn take_unreleased_discharged_private_entries(&self) -> BTreeSet<[u8; 32]> {
        self.private.take_unreleased_discharged()
    }

    #[cfg(feature = "shielded")]
    pub(crate) async fn hold_until_private_payments_restored(&self) {
        self.private.hold_until_restored_while(|| Some(())).await;
    }

    #[cfg(feature = "shielded")]
    pub(crate) async fn hold_until_private_payments_restored_while<G>(
        &self,
        still_unrestored: impl FnOnce() -> Option<G>,
    ) {
        self.private
            .hold_until_restored_while(still_unrestored)
            .await;
    }

    pub(crate) async fn held_request_dispatch(&self) -> tokio::sync::RwLockReadGuard<'_, ()> {
        self.private.held_request_dispatch().await
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn private_payments_restored(&self) {
        self.private.mark_restored();
    }

    pub(crate) fn private_payments_unrestored(&self) -> bool {
        self.private.payments_unrestored()
    }

    pub(crate) fn note_private_store_size_proved(&self, size: u64) {
        self.private.note_store_size_proved(size);
    }

    pub(crate) fn private_store_size_proved(&self) -> u64 {
        self.private.store_size_proved()
    }

    // -- Contact payment serialization & persistence operations --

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
        persists_outbound_account_markers(self.inner.as_ref())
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

    /// Store `changeset` and return `Ok(())` only once it is provably durable on disk.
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

    /// Like [`Self::store_durably`] for a withdrawal/removal changeset: refuses before flushing
    /// if a concurrent flush could still write the withdrawn record after it.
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

    fn verify_flush_settled(
        &self,
        another_in_progress: bool,
        lost_baseline: u64,
        failed_before: u64,
        returned_before: u64,
    ) -> Result<(), NotDurable> {
        if another_in_progress {
            return Err(NotDurable::OtherFlushUnsettled);
        }
        if self.losses() != lost_baseline {
            return Err(NotDurable::Lost);
        }
        if self.flush_ledger.failed() != failed_before
            || self.flush_ledger.returned() != returned_before + 1
        {
            return Err(NotDurable::OtherFlushUnsettled);
        }
        Ok(())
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
        self.verify_flush_settled(
            another_in_progress,
            before.lost,
            before.failed,
            before.returned,
        )
    }

    fn store_and_commit(&self, changeset: PlatformWalletChangeSet) -> Result<(), NotDurable> {
        self.flush_ledger
            .store_and_commit(
                self.inner.as_ref(),
                self.wallet_id,
                self.as_the_backend_keeps_it(changeset),
            )
            .map_err(|err| match err {
                StoreAndCommitError::NotStaged(e) => NotDurable::Store(e),
                StoreAndCommitError::NotCommitted(e) => NotDurable::Flush(e),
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
                    "a flush made to make a store durable failed, and may not be the flush that took what was stored"
                );
                answer
            }
            None => NotDurable::Flush(error),
        }
    }

    /// Flush all previously stored records for this wallet and confirm no buffered writes were
    /// dropped since this handle was created and no competing flush overlapped.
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
        self.verify_flush_settled(
            self.flush_ledger.in_flight() != 0,
            self.flush_losses_at_start,
            failed_before,
            returned_before,
        )
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn buffered_writes_lost(&self) -> bool {
        self.losses() != self.flush_losses_at_start
    }

    pub(crate) fn store_commits_inline(&self) -> bool {
        self.inner.store_commits_inline()
    }

    pub(crate) fn persists_backfill_coverage(&self) -> bool {
        persists_backfill_coverage(self.inner.as_ref())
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

    /// [`Self::get_core_tx_record`] collapsing transient backend failures to `Ok(None)` and
    /// tallying them for one-line debug reporting on drop.
    pub(crate) fn get_core_tx_record_or_transient_miss(
        &self,
        txid: &Txid,
        tally: &mut TransientMissTally,
    ) -> Result<Option<TransactionRecord>, PersistenceError> {
        match self.get_core_tx_record(txid) {
            Err(e) if e.is_transient() => {
                tally.misses += 1;
                tracing::trace!(%txid, error = %e, "Core tx-record read transient miss");
                Ok(None)
            }
            other => other,
        }
    }

    pub(crate) fn list_wallet_core_txids(
        &self,
    ) -> Result<Option<Vec<ListedCoreTxid>>, PersistenceError> {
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
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{mpsc, Mutex};
    use std::time::Duration;

    use super::*;
    use crate::changeset::{ContactChangeSet, SentContactRequestKey};
    use crate::test_support::persisters::RecordingPersister;
    use crate::util::lock_unpoisoned;
    use crate::wallet::identity::types::dashpay::{ContactRequest, EstablishedContact};

    const TIMEOUT: Duration = Duration::from_secs(10);

    #[derive(Clone)]
    struct Latch {
        tx: Arc<Mutex<mpsc::Sender<()>>>,
        rx: Arc<Mutex<mpsc::Receiver<()>>>,
    }

    impl Latch {
        fn new() -> Self {
            let (tx, rx) = mpsc::channel();
            Self {
                tx: Arc::new(Mutex::new(tx)),
                rx: Arc::new(Mutex::new(rx)),
            }
        }
        fn signal(&self) {
            lock_unpoisoned(&self.tx).send(()).expect("signal");
        }
        fn wait(&self) {
            lock_unpoisoned(&self.rx)
                .recv_timeout(TIMEOUT)
                .expect("wait");
        }
    }

    type StoreHook = Box<
        dyn Fn(&ScriptedBackend, &PlatformWalletChangeSet) -> Result<(), PersistenceError>
            + Send
            + Sync,
    >;
    type FlushHook = Box<dyn Fn(&ScriptedBackend) -> Result<(), PersistenceError> + Send + Sync>;
    type OneStepHook = Box<
        dyn Fn(&ScriptedBackend, &PlatformWalletChangeSet) -> Result<(), StoreAndCommitError>
            + Send
            + Sync,
    >;

    /// Configurable persistence double for concurrency, interleaving, and race tests.
    #[derive(Default)]
    struct ScriptedBackend {
        inline: bool,
        offers_one_step: bool,
        reports_drops: AtomicBool,
        stores: AtomicU64,
        flushes: AtomicU64,
        buffered: AtomicU64,
        written: AtomicU64,
        dropped: AtomicU64,
        buffer_seq: Mutex<Vec<u64>>,
        disk_seq: Mutex<Vec<u64>>,
        failures: Mutex<VecDeque<PersistenceError>>,
        on_store: Option<StoreHook>,
        on_flush: Option<FlushHook>,
        on_one_step: Option<OneStepHook>,
    }

    fn with_self_flush(
        f: impl Fn(&ScriptedBackend, &WalletPersister) -> Result<(), PersistenceError>
            + Send
            + Sync
            + 'static,
    ) -> (Arc<ScriptedBackend>, WalletPersister) {
        let slot: Arc<Mutex<Option<WalletPersister>>> = Arc::default();
        let s = Arc::clone(&slot);
        let backend = Arc::new(ScriptedBackend {
            on_flush: Some(Box::new(move |b| {
                let p = lock_unpoisoned(&s).clone().unwrap();
                f(b, &p)
            })),
            ..Default::default()
        });
        let p = WalletPersister::new([0; 32], Arc::clone(&backend) as _);
        *lock_unpoisoned(&slot) = Some(p.clone());
        (backend, p)
    }

    impl ScriptedBackend {
        fn commit_buffered(&self) -> Result<(), PersistenceError> {
            if let Some(err) = lock_unpoisoned(&self.failures).pop_front() {
                if !err.is_transient() {
                    self.buffered.store(0, Ordering::SeqCst);
                    self.dropped.fetch_add(1, Ordering::SeqCst);
                }
                return Err(err);
            }
            let n = self.buffered.swap(0, Ordering::SeqCst);
            self.written.fetch_add(n, Ordering::SeqCst);
            Ok(())
        }

        fn drop_buffer_as_host(&self) {
            self.buffered.store(0, Ordering::SeqCst);
            self.dropped.fetch_add(1, Ordering::SeqCst);
        }

        fn push_state(&self) -> u64 {
            let n = self.stores.fetch_add(1, Ordering::SeqCst) + 1;
            self.buffered.fetch_add(1, Ordering::SeqCst);
            lock_unpoisoned(&self.buffer_seq).push(n);
            n
        }

        fn take_states(&self) -> Vec<u64> {
            self.buffered.store(0, Ordering::SeqCst);
            std::mem::take(&mut *lock_unpoisoned(&self.buffer_seq))
        }

        fn write_states(&self, states: Vec<u64>) {
            self.written
                .fetch_add(states.len() as u64, Ordering::SeqCst);
            lock_unpoisoned(&self.disk_seq).extend(states);
        }

        fn last_on_disk(&self) -> Option<u64> {
            lock_unpoisoned(&self.disk_seq).last().copied()
        }
    }

    impl PlatformWalletPersistence for ScriptedBackend {
        fn store_commits_inline(&self) -> bool {
            self.inline
        }
        fn offers_store_and_commit(&self) -> bool {
            self.offers_one_step
        }
        fn buffered_writes_dropped(&self, _: WalletId) -> Option<u64> {
            self.reports_drops
                .load(Ordering::SeqCst)
                .then(|| self.dropped.load(Ordering::SeqCst))
        }
        fn store(&self, _: WalletId, cs: PlatformWalletChangeSet) -> Result<(), PersistenceError> {
            if let Some(h) = &self.on_store {
                return h(self, &cs);
            }
            self.push_state();
            if self.inline {
                self.commit_buffered()?;
            }
            Ok(())
        }
        fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
            if let Some(h) = &self.on_flush {
                return h(self);
            }
            self.flushes.fetch_add(1, Ordering::SeqCst);
            self.commit_buffered()
        }
        fn store_and_commit(
            &self,
            _: WalletId,
            cs: PlatformWalletChangeSet,
        ) -> Result<(), StoreAndCommitError> {
            if let Some(h) = &self.on_one_step {
                return h(self, &cs);
            }
            self.push_state();
            self.commit_buffered()
                .map_err(StoreAndCommitError::NotCommitted)
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    fn busy() -> PersistenceError {
        PersistenceError::backend_with_kind(PersistenceErrorKind::Transient, "disk busy")
    }

    fn fatal() -> PersistenceError {
        PersistenceError::backend("db corrupt")
    }

    /// Spawn a first flush that stalls holding state #1; returns `(backend, persister, join, release, returned)`.
    fn stalled_first_flush(
        offers_one_step: bool,
        second_releases_first: bool,
    ) -> (
        Arc<ScriptedBackend>,
        WalletPersister,
        std::thread::JoinHandle<Result<(), PersistenceError>>,
        Latch,
        Latch,
    ) {
        let (entered, release, returned) = (Latch::new(), Latch::new(), Latch::new());
        let (e1, r1, r2, d2) = (
            entered.clone(),
            release.clone(),
            release.clone(),
            returned.clone(),
        );
        let (r3, d3) = (release.clone(), returned.clone());
        let backend = Arc::new(ScriptedBackend {
            offers_one_step,
            on_flush: Some(Box::new(move |b| {
                let taken = b.take_states();
                match b.flushes.fetch_add(1, Ordering::SeqCst) {
                    0 => {
                        e1.signal();
                        r1.wait();
                        b.write_states(taken);
                    }
                    1 if second_releases_first => {
                        b.write_states(taken);
                        r2.signal();
                        d2.wait();
                    }
                    _ => b.write_states(taken),
                }
                Ok(())
            })),
            on_one_step: offers_one_step.then(|| {
                Box::new(move |b: &ScriptedBackend, _: &PlatformWalletChangeSet| {
                    r3.signal();
                    d3.wait();
                    let s = b.push_state();
                    let mut buf = b.take_states();
                    if !buf.contains(&s) {
                        buf.push(s);
                    }
                    b.write_states(buf);
                    Ok(())
                }) as OneStepHook
            }),
            ..Default::default()
        });
        let p = WalletPersister::new([0; 32], Arc::clone(&backend) as _);
        p.store(PlatformWalletChangeSet::default())
            .expect("store 1");
        let join = {
            let p = p.clone();
            let ret = returned.clone();
            std::thread::spawn(move || {
                let r = p.flush();
                ret.signal();
                r
            })
        };
        entered.wait();
        (backend, p, join, release, returned)
    }

    #[test]
    fn durability_attestation_defaults_to_fail_closed() {
        assert!(!NoPlatformPersistence.persists_durably());
        let bare = RecordingPersister::new().with_persists_durably(false);
        assert!(!bare.persists_durably());
    }

    #[test]
    fn should_not_answer_for_a_store_another_flush_dropped() {
        for in_store in [true, false] {
            let overtaken = Arc::new(AtomicBool::new(false));
            let fail_next = Arc::new(AtomicBool::new(false));
            let p_slot: Arc<Mutex<Option<WalletPersister>>> = Arc::default();
            let overtake = {
                let overtaken = Arc::clone(&overtaken);
                let fail_next = Arc::clone(&fail_next);
                let p_slot = Arc::clone(&p_slot);
                Arc::new(move || {
                    if !overtaken.swap(true, Ordering::SeqCst) {
                        fail_next.store(true, Ordering::SeqCst);
                        let p = lock_unpoisoned(&p_slot).clone().expect("p");
                        assert!(p.flush().is_err_and(|e| !e.is_transient()));
                        fail_next.store(false, Ordering::SeqCst);
                    }
                })
            };
            let o1 = Arc::clone(&overtake);
            let o2 = Arc::clone(&overtake);
            let fn2 = Arc::clone(&fail_next);
            let backend = Arc::new(ScriptedBackend {
                on_store: Some(Box::new(move |b, _| {
                    b.buffered.fetch_add(1, Ordering::SeqCst);
                    if in_store {
                        o1();
                    }
                    Ok(())
                })),
                on_flush: Some(Box::new(move |b| {
                    if fn2.load(Ordering::SeqCst) {
                        b.buffered.store(0, Ordering::SeqCst);
                        return Err(fatal());
                    }
                    o2();
                    b.commit_buffered()
                })),
                ..Default::default()
            });
            let p = WalletPersister::new([0; 32], Arc::clone(&backend) as _);
            *lock_unpoisoned(&p_slot) = Some(p.clone());

            assert!(matches!(
                p.store_durably(PlatformWalletChangeSet::default()),
                Err(NotDurable::Lost)
            ));
            assert_eq!(backend.written.load(Ordering::SeqCst), 0);
            assert!(p.store_durably(PlatformWalletChangeSet::default()).is_ok());
            assert_eq!(backend.written.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn should_use_one_step_commit_and_serialize_against_host_and_stalled_flushes() {
        // Host commit dropping plain stores cannot intercept store_and_commit.
        let host_commits = Arc::new(AtomicU64::new(0));
        let hc1 = Arc::clone(&host_commits);
        let hc2 = Arc::clone(&host_commits);
        let backend = Arc::new(ScriptedBackend {
            offers_one_step: true,
            on_store: Some(Box::new(move |b, _| {
                b.buffered.fetch_add(1, Ordering::SeqCst);
                b.drop_buffer_as_host();
                hc1.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })),
            on_one_step: Some(Box::new(move |b, _| {
                b.buffered.fetch_add(1, Ordering::SeqCst);
                b.commit_buffered()
                    .map_err(StoreAndCommitError::NotCommitted)?;
                b.drop_buffer_as_host();
                hc2.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })),
            ..Default::default()
        });
        let p = WalletPersister::new([0; 32], Arc::clone(&backend) as _);
        assert!(p.store_durably(PlatformWalletChangeSet::default()).is_ok());
        assert_eq!(
            (
                host_commits.load(Ordering::SeqCst),
                backend.written.load(Ordering::SeqCst)
            ),
            (1, 1)
        );

        // Both store_durably and withdraw_durably serialize behind a stalled flush when one-step is offered.
        for withdraw in [false, true] {
            let (b, p, stalled, _, _) = stalled_first_flush(true, true);
            let res = if withdraw {
                p.withdraw_durably(PlatformWalletChangeSet::default())
            } else {
                p.store_durably(PlatformWalletChangeSet::default())
            };
            assert!(stalled.join().unwrap().is_ok());
            assert!(res.is_ok(), "{res:?}");
            assert_eq!(b.last_on_disk(), Some(2));
        }
    }

    #[test]
    fn should_classify_one_step_and_plain_store_failures_and_strip_markers() {
        // NotStaged(transient) stays transient even without store_transient_is_reissuable.
        let rec = Arc::new(RecordingPersister::new().offering_store_and_commit());
        rec.fail_next_store(PersistenceErrorKind::Transient);
        let p = WalletPersister::new([0; 32], Arc::clone(&rec) as _);
        let err = p
            .store_durably(PlatformWalletChangeSet::default())
            .unwrap_err();
        assert!(matches!(&err, NotDurable::Store(e) if e.is_transient()));
        assert!(matches!(
            p.classify_not_durable(err),
            PlatformWalletError::PersisterStore(e) if e.is_transient()
        ));

        // NotCommitted(Transient/Fatal) -> PersisterFlush(same kind), no plain store/flush calls.
        for kind in [PersistenceErrorKind::Transient, PersistenceErrorKind::Fatal] {
            let rec = Arc::new(RecordingPersister::new().offering_store_and_commit());
            rec.fail_next_write(kind);
            let p = WalletPersister::new([0; 32], Arc::clone(&rec) as _);
            let err = p
                .store_durably(PlatformWalletChangeSet::default())
                .unwrap_err();
            assert!(matches!(&err, NotDurable::Flush(e) if e.kind() == Some(kind)));
            assert!(matches!(
                p.classify_not_durable(err),
                PlatformWalletError::PersisterFlush(e) if e.kind() == Some(kind)
            ));
            assert_eq!(rec.flush_count(), 0);
        }

        // withdraw_durably uses one-step too.
        let rec = Arc::new(RecordingPersister::new().offering_store_and_commit());
        rec.fail_next_write(PersistenceErrorKind::Transient);
        let p = WalletPersister::new([0; 32], Arc::clone(&rec) as _);
        assert!(matches!(
            p.withdraw_durably(PlatformWalletChangeSet::default()),
            Err(NotDurable::Flush(e)) if e.is_transient()
        ));
        assert!(p
            .withdraw_durably(PlatformWalletChangeSet::default())
            .is_ok());
        assert_eq!(rec.flush_count(), 0);

        // Without one-step, transient plain store is still narrowed to non-transient.
        let plain = Arc::new(RecordingPersister::new());
        plain.fail_next_store(PersistenceErrorKind::Transient);
        let p_plain = WalletPersister::new([0; 32], plain);
        let err = p_plain
            .store_durably(PlatformWalletChangeSet::default())
            .unwrap_err();
        assert!(matches!(
            p_plain.classify_not_durable(err),
            PlatformWalletError::PersisterStore(e) if !e.is_transient()
        ));

        // One-step strips outbound-account markers when backend cannot persist them.
        let rec = Arc::new(RecordingPersister::new().offering_store_and_commit());
        let p = WalletPersister::new([0; 32], Arc::clone(&rec) as _);
        let (owner, contact) = (Identifier::from([1; 32]), Identifier::from([2; 32]));
        let req = |s, r| ContactRequest::new(s, r, 1, 2, 7, vec![7; 96], 100_000, 0);
        let mut est = EstablishedContact::new(contact, req(owner, contact), req(contact, owner));
        est.external_account_reference = Some(7);
        let mut contacts = ContactChangeSet::default();
        contacts.established.insert(
            SentContactRequestKey {
                owner_id: owner,
                recipient_id: contact,
            },
            est,
        );
        assert!(!p.persists_outbound_account_markers());
        p.store_durably(contacts.into()).expect("commit");
        let stored = &rec.stored()[0].1;
        assert!(stored
            .contacts
            .as_ref()
            .unwrap()
            .established
            .values()
            .all(|e| e.external_account_reference.is_none()));

        // One-step fatal commit notifies sibling handles via shared ledger.
        let wid = [4; 32];
        let rec = Arc::new(RecordingPersister::new().offering_store_and_commit());
        rec.fail_next_write(PersistenceErrorKind::Fatal);
        let p1 = WalletPersister::new(wid, Arc::clone(&rec) as _);
        let p2 = WalletPersister::new(wid, rec);
        let owner = Identifier::from([9; 32]);
        p2.note_private_marker_stored(owner, Some(true));
        assert!(matches!(
            p1.store_durably(PlatformWalletChangeSet::default()),
            Err(NotDurable::Flush(e)) if !e.is_transient()
        ));
        assert_eq!(p2.private_marker_stored(&owner), None);
        #[cfg(feature = "shielded")]
        assert!(matches!(p2.flush_durably(), Err(NotDurable::Lost)));
    }

    #[cfg(feature = "shielded")]
    #[test]
    fn should_handle_inline_one_step_buffer_drops_and_in_flight_commits() {
        // Transient one-step failure on inline backend keeps buffer until a flush succeeds.
        let wid = [7; 32];
        let rec = Arc::new(
            RecordingPersister::new()
                .committing_inline()
                .offering_store_and_commit(),
        );
        rec.fail_next_write(PersistenceErrorKind::Transient);
        rec.fail_next_write(PersistenceErrorKind::Transient);
        let p1 = WalletPersister::new(wid, Arc::clone(&rec) as _);
        let p2 = WalletPersister::new(wid, Arc::clone(&rec) as _);
        assert!(matches!(
            p1.store_durably(PlatformWalletChangeSet::default()),
            Err(NotDurable::Flush(e)) if e.is_transient()
        ));
        assert_eq!(
            (rec.buffered(&wid).len(), rec.committed(&wid).len()),
            (1, 0)
        );
        assert!(matches!(p2.flush_durably(), Err(NotDurable::Flush(e)) if e.is_transient()));
        assert!(p2.flush_durably().is_ok());
        assert_eq!(
            (rec.buffered(&wid).len(), rec.committed(&wid).len()),
            (0, 1)
        );

        // Fatal flush drops what transient one-step left buffered.
        let wid = [8; 32];
        let rec = Arc::new(
            RecordingPersister::new()
                .committing_inline()
                .offering_store_and_commit(),
        );
        rec.fail_next_write(PersistenceErrorKind::Transient);
        rec.fail_next_write(PersistenceErrorKind::Fatal);
        let p1 = WalletPersister::new(wid, Arc::clone(&rec) as _);
        let p2 = WalletPersister::new(wid, Arc::clone(&rec) as _);
        assert!(p1
            .store_durably(PlatformWalletChangeSet::default())
            .is_err());
        assert!(p1.flush().is_err_and(|e| !e.is_transient()));
        assert!(matches!(p1.flush_durably(), Err(NotDurable::Lost)));
        assert!(matches!(p2.flush_durably(), Err(NotDurable::Lost)));

        // Unseen drop from plain inline store reported via buffered_writes_dropped.
        let wid = [10; 32];
        let rec = Arc::new(
            RecordingPersister::new()
                .committing_inline()
                .offering_store_and_commit(),
        );
        rec.fail_next_write(PersistenceErrorKind::Transient);
        rec.fail_next_write(PersistenceErrorKind::Fatal);
        let p1 = WalletPersister::new(wid, Arc::clone(&rec) as _);
        let p2 = WalletPersister::new(wid, Arc::clone(&rec) as _);
        let owner = Identifier::from([3; 32]);
        p2.note_private_marker_stored(owner, Some(true));
        assert!(p1
            .store_durably(PlatformWalletChangeSet::default())
            .is_err());
        assert!(rec.store(wid, PlatformWalletChangeSet::default()).is_err());
        assert_eq!(p2.private_marker_stored(&owner), None);
        assert!(matches!(p1.flush_durably(), Err(NotDurable::Lost)));
        assert!(matches!(p2.flush_durably(), Err(NotDurable::Lost)));

        // flush_durably during an in-flight one-step commit reports OtherFlushUnsettled.
        let wid = [9; 32];
        let (entered, release) = (Latch::new(), Latch::new());
        let (e1, r1) = (entered.clone(), release.clone());
        let backend = Arc::new(ScriptedBackend {
            inline: true,
            offers_one_step: true,
            on_one_step: Some(Box::new(move |b, _| {
                b.push_state();
                e1.signal();
                r1.wait();
                b.commit_buffered()
                    .map_err(StoreAndCommitError::NotCommitted)
            })),
            ..Default::default()
        });
        let p1 = WalletPersister::new(wid, Arc::clone(&backend) as _);
        let p2 = WalletPersister::new(wid, backend);
        let t = std::thread::spawn(move || p1.store_durably(PlatformWalletChangeSet::default()));
        entered.wait();
        assert!(matches!(
            p2.flush_durably(),
            Err(NotDurable::OtherFlushUnsettled)
        ));
        release.signal();
        assert!(t.join().unwrap().is_ok());

        // Pure inline backend (no one-step): failed flush notification never counts as lost.
        let inline = Arc::new(RecordingPersister::new().committing_inline());
        inline.fail_next_write(PersistenceErrorKind::Fatal);
        let p = WalletPersister::new([0; 32], inline);
        assert!(p.flush().is_err());
        assert!(!p.buffered_writes_lost());
        assert!(p.flush_durably().is_ok());
        p.note_read_back_once_durable([[1; 32]]);
        assert!(p.has_read_back_private_entries());
    }

    #[test]
    fn should_forget_markers_on_fatal_flush_or_host_drop_and_not_note_overtaken_stores() {
        let wid = [3; 32];
        let rec = Arc::new(RecordingPersister::new());
        rec.fail_next_write(PersistenceErrorKind::Transient);
        rec.fail_next_write(PersistenceErrorKind::Fatal);
        let p1 = WalletPersister::new(wid, Arc::clone(&rec) as _);
        let p2 = WalletPersister::new(wid, rec);
        let owner = Identifier::from([9; 32]);

        p1.note_private_marker_stored(owner, Some(true));
        assert!(p2.flush().is_err_and(|e| e.is_transient()));
        assert_eq!(p1.private_marker_stored(&owner), Some(true));
        assert!(p2.flush().is_err_and(|e| !e.is_transient()));
        assert_eq!(p1.private_marker_stored(&owner), None);
        p1.note_private_marker_stored(owner, Some(false));
        assert_eq!(p1.private_marker_stored(&owner), Some(false));

        // Overtaken inside store_private_marker_record -> marker not noted.
        let armed = Arc::new(AtomicBool::new(false));
        let p_slot: Arc<Mutex<Option<WalletPersister>>> = Arc::default();
        let a1 = Arc::clone(&armed);
        let s1 = Arc::clone(&p_slot);
        let backend = Arc::new(ScriptedBackend {
            on_store: Some(Box::new(move |_, _| {
                if a1.load(Ordering::SeqCst) {
                    let p = lock_unpoisoned(&s1).clone().unwrap();
                    assert!(p.flush().is_err_and(|e| !e.is_transient()));
                }
                Ok(())
            })),
            on_flush: Some(Box::new(|_| Err(fatal()))),
            ..Default::default()
        });
        let p = WalletPersister::new([0; 32], backend);
        *lock_unpoisoned(&p_slot) = Some(p.clone());
        p.store_private_marker_record(owner, true, PlatformWalletChangeSet::default())
            .expect("ok");
        assert_eq!(p.private_marker_stored(&owner), Some(true));
        armed.store(true, Ordering::SeqCst);
        p.store_private_marker_record(owner, false, PlatformWalletChangeSet::default())
            .expect("store ok");
        assert_eq!(p.private_marker_stored(&owner), None);

        // Unseen host drops reported via buffered_writes_dropped reject store_durably and clear markers.
        let host_fails = Arc::new(AtomicBool::new(true));
        let hf = Arc::clone(&host_fails);
        let backend = Arc::new(ScriptedBackend {
            reports_drops: AtomicBool::new(true),
            on_store: Some(Box::new(move |b, _| {
                b.buffered.fetch_add(1, Ordering::SeqCst);
                if hf.load(Ordering::SeqCst) {
                    b.drop_buffer_as_host();
                }
                Ok(())
            })),
            ..Default::default()
        });
        let p = WalletPersister::new([0; 32], Arc::clone(&backend) as _);
        assert!(matches!(
            p.store_durably(PlatformWalletChangeSet::default()),
            Err(NotDurable::Lost)
        ));
        assert_eq!(backend.written.load(Ordering::SeqCst), 0);
        #[cfg(feature = "shielded")]
        assert!(matches!(p.flush_durably(), Err(NotDurable::Lost)));
        p.store_private_marker_record(owner, true, PlatformWalletChangeSet::default())
            .expect("store");
        assert_eq!(p.private_marker_stored(&owner), None);

        host_fails.store(false, Ordering::SeqCst);
        assert!(p.store_durably(PlatformWalletChangeSet::default()).is_ok());
        assert_eq!(backend.written.load(Ordering::SeqCst), 1);
        p.store_private_marker_record(owner, true, PlatformWalletChangeSet::default())
            .expect("store");
        assert_eq!(p.private_marker_stored(&owner), Some(true));
        backend.drop_buffer_as_host();
        assert_eq!(p.private_marker_stored(&owner), None);
    }

    #[test]
    fn should_reject_when_competing_flush_puts_back_stalls_fails_or_returns_late() {
        let cs = PlatformWalletChangeSet::default;
        // Competing flush puts buffer back transiently during our flush.
        let overlapped = Arc::new(AtomicBool::new(false));
        let inner_fail = Arc::new(AtomicBool::new(false));
        let (ov, inf) = (Arc::clone(&overlapped), Arc::clone(&inner_fail));
        let (backend, p) = with_self_flush(move |b, p| {
            if inf.load(Ordering::SeqCst) {
                return Err(busy());
            }
            if !ov.swap(true, Ordering::SeqCst) {
                inf.store(true, Ordering::SeqCst);
                assert!(p.flush().is_err_and(|e| e.is_transient()));
                inf.store(false, Ordering::SeqCst);
                return Ok(());
            }
            b.commit_buffered()
        });
        assert!(matches!(
            p.store_durably(cs()),
            Err(NotDurable::OtherFlushUnsettled)
        ));
        assert_eq!(backend.written.load(Ordering::SeqCst), 0);
        assert!(p.store_durably(cs()).is_ok());
        assert_eq!(backend.written.load(Ordering::SeqCst), 2);

        #[cfg(feature = "shielded")]
        {
            overlapped.store(false, Ordering::SeqCst);
            p.store(cs()).unwrap();
            p.note_read_back_once_durable([[1; 32]]);
            assert!(!p.has_read_back_private_entries() && p.read_back_awaiting_flush(&[1; 32]));
            assert!(!p.buffered_writes_lost());
            p.note_read_back_once_durable([]);
            assert!(p.has_read_back_private_entries());
        }

        // Stalled flush in progress: store_durably succeeds or fails -> unsettled/lost, never raw Flush.
        let (fail_for_good, fail_later) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let (entered, release) = (Latch::new(), Latch::new());
        let (e1, r1, ffg, fl) = (
            entered.clone(),
            release.clone(),
            Arc::clone(&fail_for_good),
            Arc::clone(&fail_later),
        );
        let backend = Arc::new(ScriptedBackend {
            on_flush: Some(Box::new(move |b| {
                if b.flushes.fetch_add(1, Ordering::SeqCst) == 0 {
                    e1.signal();
                    r1.wait();
                    return Ok(());
                }
                if !fl.load(Ordering::SeqCst) {
                    return Ok(());
                }
                Err(if ffg.load(Ordering::SeqCst) {
                    fatal()
                } else {
                    busy()
                })
            })),
            ..Default::default()
        });
        let p = WalletPersister::new([0; 32], backend);
        let t = {
            let p = p.clone();
            std::thread::spawn(move || p.flush())
        };
        entered.wait();
        assert!(matches!(
            p.store_durably(cs()),
            Err(NotDurable::OtherFlushUnsettled)
        ));
        fail_later.store(true, Ordering::SeqCst);
        assert!(matches!(
            p.store_durably(cs()),
            Err(NotDurable::OtherFlushUnsettled)
        ));
        fail_for_good.store(true, Ordering::SeqCst);
        assert!(matches!(p.store_durably(cs()), Err(NotDurable::Lost)));
        release.signal();
        assert!(t.join().unwrap().is_ok());
        assert!(matches!(p.store_durably(cs()), Err(NotDurable::Flush(e)) if !e.is_transient()));
        fail_for_good.store(false, Ordering::SeqCst);
        assert!(matches!(p.store_durably(cs()), Err(NotDurable::Flush(e)) if e.is_transient()));
        fail_later.store(false, Ordering::SeqCst);
        assert!(p.store_durably(cs()).is_ok());

        // Another flush returns during our failing flush.
        let (crossing, other_fatal, own_fatal) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let (cr, of, owf) = (
            Arc::clone(&crossing),
            Arc::clone(&other_fatal),
            Arc::clone(&own_fatal),
        );
        let (_, p) = with_self_flush(move |_, p| {
            if cr.load(Ordering::SeqCst) {
                return if of.load(Ordering::SeqCst) {
                    Err(fatal())
                } else {
                    Ok(())
                };
            }
            cr.store(true, Ordering::SeqCst);
            let _ = p.flush();
            cr.store(false, Ordering::SeqCst);
            Err(if owf.load(Ordering::SeqCst) {
                fatal()
            } else {
                busy()
            })
        });
        assert!(matches!(
            p.store_durably(cs()),
            Err(NotDurable::OtherFlushUnsettled)
        ));
        other_fatal.store(true, Ordering::SeqCst);
        assert!(matches!(p.store_durably(cs()), Err(NotDurable::Lost)));
        other_fatal.store(false, Ordering::SeqCst);
        own_fatal.store(true, Ordering::SeqCst);
        assert!(matches!(p.store_durably(cs()), Err(NotDurable::Lost)));
    }

    #[test]
    fn should_reject_out_of_order_late_flush_for_store_withdraw_and_flush_durably() {
        // withdraw_durably refuses before flushing while another flush is stalled; store_durably
        // flushes and still refuses because the older flush returns late and overwrites disk.
        let (b, p, stalled, _, _) = stalled_first_flush(false, true);
        assert!(matches!(
            p.withdraw_durably(PlatformWalletChangeSet::default()),
            Err(NotDurable::OtherFlushUnsettled)
        ));
        assert_eq!(
            b.flushes.load(Ordering::SeqCst),
            1,
            "withdrawal skipped flush"
        );

        let stored = p.store_durably(PlatformWalletChangeSet::default());
        assert!(stalled.join().unwrap().is_ok());
        assert_eq!(b.last_on_disk(), Some(1), "older state landed last");
        assert!(matches!(stored, Err(NotDurable::OtherFlushUnsettled)));
        assert!(p.store_durably(PlatformWalletChangeSet::default()).is_ok());
        assert_eq!(b.last_on_disk(), Some(4));

        #[cfg(feature = "shielded")]
        {
            let (b, p, stalled, _, _) = stalled_first_flush(false, true);
            p.store(PlatformWalletChangeSet::default()).unwrap();
            let flushed = p.flush_durably();
            assert!(stalled.join().unwrap().is_ok());
            assert_eq!(b.last_on_disk(), Some(1));
            assert!(matches!(flushed, Err(NotDurable::OtherFlushUnsettled)));
        }

        // Withdrawal rejected when two flushes return during its store (older record written last).
        let (e1, r1, d1, s2, d2) = (
            Latch::new(),
            Latch::new(),
            Latch::new(),
            Latch::new(),
            Latch::new(),
        );
        let (e1c, r1c, d1c, s2c, d2c) =
            (e1.clone(), r1.clone(), d1.clone(), s2.clone(), d2.clone());
        let (r1s, d1s) = (r1.clone(), d1.clone());
        let backend = Arc::new(ScriptedBackend {
            on_store: Some(Box::new(move |b, _| {
                let n = b.push_state();
                if n == 2 {
                    s2c.signal();
                    d2c.wait();
                    r1s.signal();
                    d1s.wait();
                }
                Ok(())
            })),
            on_flush: Some(Box::new(move |b| {
                let taken = b.take_states();
                if b.flushes.fetch_add(1, Ordering::SeqCst) == 0 {
                    e1c.signal();
                    r1c.wait();
                }
                b.write_states(taken);
                Ok(())
            })),
            ..Default::default()
        });
        let p = WalletPersister::new([0; 32], Arc::clone(&backend) as _);
        p.store(PlatformWalletChangeSet::default()).unwrap();
        let t1 = {
            let p = p.clone();
            std::thread::spawn(move || {
                let r = p.flush();
                d1c.signal();
                r
            })
        };
        e1.wait();
        let t2 = {
            let p = p.clone();
            std::thread::spawn(move || {
                s2.wait();
                let r = p.flush();
                d2.signal();
                r
            })
        };
        let withdrawn = p.withdraw_durably(PlatformWalletChangeSet::default());
        assert!(t1.join().unwrap().is_ok() && t2.join().unwrap().is_ok());
        assert_eq!(*lock_unpoisoned(&backend.disk_seq), vec![2, 1]);
        assert!(matches!(withdrawn, Err(NotDurable::OtherFlushUnsettled)));
        assert_eq!(backend.flushes.load(Ordering::SeqCst), 2);
        assert!(p
            .withdraw_durably(PlatformWalletChangeSet::default())
            .is_ok());
        assert_eq!(backend.last_on_disk(), Some(3));
    }

    #[cfg(feature = "shielded")]
    #[test]
    fn should_handle_read_back_reentrancy_overtaking_and_stalled_flushes() {
        let reentered = Arc::new(AtomicBool::new(false));
        let fail_flush = Arc::new(AtomicBool::new(true));
        let (re, ff) = (Arc::clone(&reentered), Arc::clone(&fail_flush));
        let (_, p) = with_self_flush(move |_, p| {
            if !re.swap(true, Ordering::SeqCst) {
                p.note_read_back_once_durable([[2; 32]]);
            }
            if ff.load(Ordering::SeqCst) {
                Err(busy())
            } else {
                Ok(())
            }
        });
        p.note_read_back_once_durable([[1; 32]]);
        assert!(!p.has_read_back_private_entries());
        fail_flush.store(false, Ordering::SeqCst);
        p.note_read_back_once_durable([]);
        assert_eq!(
            p.take_read_back_private_entries(),
            BTreeSet::from([[1; 32], [2; 32]])
        );

        let (_, p) = with_self_flush(|b, p| match b.flushes.fetch_add(1, Ordering::SeqCst) {
            0 => {
                assert!(p.flush().is_err());
                Ok(())
            }
            1 => Err(fatal()),
            _ => Ok(()),
        });
        p.note_read_back_once_durable([[1; 32]]);
        assert!(p.buffered_writes_lost() && !p.has_read_back_private_entries());

        let (entered, release) = (Latch::new(), Latch::new());
        let (e1, r1) = (entered.clone(), release.clone());
        let backend = Arc::new(ScriptedBackend {
            on_flush: Some(Box::new(move |b| {
                if b.flushes.fetch_add(1, Ordering::SeqCst) == 0 {
                    e1.signal();
                    r1.wait();
                    return Err(fatal());
                }
                Ok(())
            })),
            ..Default::default()
        });
        let p = WalletPersister::new([0; 32], backend);
        let failing = {
            let p = p.clone();
            std::thread::spawn(move || p.flush())
        };
        entered.wait();
        p.note_read_back_once_durable([[1; 32]]);
        assert!(!p.has_read_back_private_entries() && p.read_back_awaiting_flush(&[1; 32]));
        release.signal();
        assert!(failing.join().unwrap().is_err_and(|e| !e.is_transient()));
        p.note_read_back_once_durable([]);
        assert!(
            p.buffered_writes_lost()
                && !p.has_read_back_private_entries()
                && !p.read_back_awaiting_flush(&[1; 32])
        );
    }
}
