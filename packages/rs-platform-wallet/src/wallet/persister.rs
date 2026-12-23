//! Per-wallet persistence handles.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use dashcore::{Address, OutPoint, Txid};
use key_wallet::account::AccountType;
use key_wallet::managed_account::address_pool::AddressPoolType;
use key_wallet::managed_account::transaction_record::TransactionRecord;

use crate::changeset::{
    ClientStartState, CommitQueue, DpnsNameStateEntry, PersistenceCapabilities, PersistenceError,
    PersistenceErrorKind, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::wallet::core::WalletGeneration;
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
    queue: Arc<CommitQueue>,
    /// The registration this handle stores for, when it was made for one
    /// ([`Self::for_registration`]). Once that registration is retired the handle stores nothing
    /// more: the wallet's id may name another registration by then, or none, and its records are
    /// no longer this handle's to write.
    registration: Option<Arc<WalletGeneration>>,
    payments: Arc<PaymentState>,
}

#[derive(Default)]
struct PaymentState {
    contact_payment_gate: tokio::sync::Mutex<()>,
    held_request_dispatch: tokio::sync::RwLock<()>,
    #[cfg(feature = "shielded")]
    read_back_private_entries: std::sync::Mutex<BTreeSet<[u8; 32]>>,
    /// The commitments of the private contact request payments whose journal
    /// records were discharged in this session (read back, never delivered,
    /// or proven expired). Shared by the clones the wallet and the
    /// coordinator hold. In memory only, as are the reservations they guard.
    discharged_private_entries: std::sync::Mutex<DischargedPrivateEntries>,
    private_payments_unrestored: AtomicBool,
    /// The marker each identity's position record was last stored with.
    stored_private_markers: std::sync::Mutex<BTreeMap<Identifier, bool>>,
    private_store_size_proved: AtomicU64,
    private_payment_restore_failure: std::sync::Mutex<Option<String>>,
    #[cfg(feature = "shielded")]
    private_payment_restore_retry: std::sync::Mutex<Option<PrivatePaymentRestoreRetry>>,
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

impl WalletPersister {
    /// A handle for `wallet_id`'s records on `backend`, with a queue of its own.
    pub fn new(wallet_id: WalletId, backend: Arc<dyn PlatformWalletPersistence>) -> Self {
        Self::on_queue(wallet_id, Arc::new(CommitQueue::new(backend)))
    }

    /// A handle for `wallet_id`'s records on a queue it shares.
    pub(crate) fn on_queue(wallet_id: WalletId, queue: Arc<CommitQueue>) -> Self {
        Self {
            wallet_id,
            queue,
            registration: None,
            payments: Arc::default(),
        }
    }

    /// A handle for the records of the wallet registered as `registration`, which stores nothing
    /// once that registration is retired.
    pub(crate) fn for_registration(
        wallet_id: WalletId,
        queue: Arc<CommitQueue>,
        registration: Arc<WalletGeneration>,
    ) -> Self {
        Self {
            registration: Some(registration),
            ..Self::on_queue(wallet_id, queue)
        }
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn note_private_payment_restore(&self, failure: Option<String>) {
        *self
            .payments
            .private_payment_restore_failure
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = failure;
    }

    pub(crate) fn private_payment_restore_failure(&self) -> Option<String> {
        self.payments
            .private_payment_restore_failure
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn set_private_payment_restore_retry(&self, retry: PrivatePaymentRestoreRetry) {
        *self
            .payments
            .private_payment_restore_retry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(retry);
    }

    #[cfg(feature = "shielded")]
    pub(crate) async fn retry_private_payment_restore(&self) -> bool {
        let retry = self
            .payments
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
            Some(marker) => stored.insert(owner, marker),
            None => stored.remove(&owner),
        };
    }

    pub(crate) fn store_private_marker_record(
        &self,
        owner: Identifier,
        marker: bool,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        let outcome = self.store_or_owe(changeset);
        self.note_private_marker_stored(owner, outcome.is_ok().then_some(marker));
        outcome
    }

    fn stored_markers(&self) -> std::sync::MutexGuard<'_, BTreeMap<Identifier, bool>> {
        self.payments
            .stored_private_markers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn private_marker_stored(&self, owner: &Identifier) -> Option<bool> {
        self.stored_markers().get(owner).copied()
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn note_read_back_private_entries(
        &self,
        commitments: impl IntoIterator<Item = [u8; 32]>,
    ) {
        self.read_back_entries().extend(commitments);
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
        self.payments
            .discharged_private_entries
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
        let _no_repeat_broadcast = self.payments.held_request_dispatch.write().await;
        let Some(_not_overtaken) = still_unrestored() else {
            return;
        };
        self.payments
            .private_payments_unrestored
            .store(true, Ordering::Release);
    }

    pub(crate) async fn held_request_dispatch(&self) -> tokio::sync::RwLockReadGuard<'_, ()> {
        self.payments.held_request_dispatch.read().await
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn private_payments_restored(&self) {
        self.payments
            .private_payments_unrestored
            .store(false, Ordering::Release);
    }

    pub(crate) fn private_payments_unrestored(&self) -> bool {
        self.payments
            .private_payments_unrestored
            .load(Ordering::Acquire)
    }

    #[cfg(feature = "shielded")]
    fn read_back_entries(&self) -> std::sync::MutexGuard<'_, BTreeSet<[u8; 32]>> {
        self.payments
            .read_back_private_entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) async fn lock_contact_payments(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.payments.contact_payment_gate.lock().await
    }

    /// Commit `changeset`, for a caller that applies it only on `Ok`: on `Err` nothing of it is on
    /// disk, now or later ([`CommitQueue::commit`]).
    pub(crate) fn store(&self, changeset: PlatformWalletChangeSet) -> Result<(), PersistenceError> {
        self.refuse_once_retired()?;
        self.queue
            .commit(self.wallet_id, self.as_the_backend_keeps_it(changeset))
    }

    /// Commit `changeset`, for a caller whose memory already holds it and keeps it: after a
    /// transient failure it is written before anything later of this wallet
    /// ([`CommitQueue::commit_or_owe`]).
    pub(crate) fn store_or_owe(
        &self,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.refuse_once_retired()?;
        self.queue
            .commit_or_owe(self.wallet_id, self.as_the_backend_keeps_it(changeset))
    }

    /// Write what the backend refused for now ([`CommitQueue::settle`]).
    pub(crate) fn settle(&self) -> Result<(), PersistenceError> {
        self.refuse_once_retired()?;
        self.queue.settle(self.wallet_id)
    }

    /// Whether everything this wallet holds in memory is on disk, for a caller about to drop the
    /// other record of it: a private payment's journal record goes only once the request that
    /// settles it is stored.
    #[cfg(feature = "shielded")]
    pub(crate) fn settled_or_logged(&self) -> bool {
        self.settle()
            .inspect_err(|error| {
                tracing::warn!(
                    wallet_id = %hex::encode(self.wallet_id),
                    %error,
                    "changes of this wallet are not stored yet; the journal records of its \
                     private payments stay until they are"
                )
            })
            .is_ok()
    }

    /// Refuse a changeset from a handle whose registration was retired, before anything of it
    /// reaches the backend: nothing is staged, so the caller may undo what it applied in memory.
    /// Not retryable: the registration does not come back.
    ///
    /// Exact for a store made under the wallet's ledger guard, which a removal waits for. A store
    /// made without one can pass this check as the removal begins and still reach the backend.
    fn refuse_once_retired(&self) -> Result<(), PersistenceError> {
        match &self.registration {
            Some(registration) if registration.is_retired() => {
                Err(PersistenceError::backend_with_kind(
                    PersistenceErrorKind::Fatal,
                    format!(
                        "wallet {} was removed; its handle stores nothing more",
                        hex::encode(self.wallet_id)
                    ),
                ))
            }
            _ => Ok(()),
        }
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
        crate::changeset::persists_outbound_account_markers(self.queue.backend())
    }

    pub(crate) fn reset_platform_address_state(&self) -> Result<(), PersistenceError> {
        self.queue.in_order(self.wallet_id, |backend| {
            backend.reset_platform_address_state(self.wallet_id)
        })
    }

    /// Record `identity` as the recipient of this wallet's asset lock at
    /// `out_point`, the recipient alone and at once
    /// ([`PlatformWalletPersistence::assign_asset_lock_identity_recipient`]).
    pub(crate) fn assign_asset_lock_identity_recipient(
        &self,
        out_point: OutPoint,
        identity: Identifier,
    ) -> Result<(), PersistenceError> {
        self.queue.in_order(self.wallet_id, |backend| {
            backend.assign_asset_lock_identity_recipient(self.wallet_id, out_point, identity)
        })
    }

    /// Clear the stored used mark of this wallet's unsent address
    /// ([`PlatformWalletPersistence::release_unsent_pool_address`]), at once.
    pub(crate) fn release_unsent_pool_address(
        &self,
        account_type: &AccountType,
        pool_type: AddressPoolType,
        index: u32,
        address: &Address,
    ) -> Result<(), PersistenceError> {
        self.queue.in_order(self.wallet_id, |backend| {
            backend.release_unsent_pool_address(
                self.wallet_id,
                account_type,
                pool_type,
                index,
                address,
            )
        })
    }

    pub(crate) fn note_private_store_size_proved(&self, size: u64) {
        self.payments
            .private_store_size_proved
            .fetch_max(size, Ordering::SeqCst);
    }

    pub(crate) fn private_store_size_proved(&self) -> u64 {
        self.payments
            .private_store_size_proved
            .load(Ordering::SeqCst)
    }

    pub(crate) fn persists_backfill_coverage(&self) -> bool {
        crate::changeset::persists_backfill_coverage(self.queue.backend())
    }

    pub(crate) fn persistence_capabilities(&self) -> PersistenceCapabilities {
        self.queue.backend().persistence_capabilities()
    }

    /// See [`PlatformWalletPersistence::refuses_writes`].
    pub(crate) fn refuses_writes(&self) -> bool {
        self.queue.backend().refuses_writes()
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
        self.queue.backend().load()
    }

    pub(crate) fn get_core_tx_record(
        &self,
        txid: &Txid,
    ) -> Result<Option<TransactionRecord>, PersistenceError> {
        self.queue
            .backend()
            .get_core_tx_record(self.wallet_id, txid)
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
        self.queue.backend().list_wallet_core_txids(self.wallet_id)
    }

    pub(crate) fn get_dpns_name_state(
        &self,
        wallet_identity_id: &Identifier,
        normalized_label: &str,
    ) -> Result<Option<DpnsNameStateEntry>, PersistenceError> {
        self.queue.backend().get_dpns_name_state(
            self.wallet_id,
            wallet_identity_id,
            normalized_label,
        )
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

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

#[cfg(test)]
mod tests;
