//! Shared persisters for tests: one that records what it is handed and
//! commits it as a buffered backend does, and one that holds another
//! persister's writes at a gate.
//!
//! Both pass the persistence conformance kit
//! ([`persistence_conformance`](super::persistence_conformance)), so a test
//! built on them sees the store, flush and failure behaviour the contract
//! asks of a real backend, not a behaviour of its own.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use dashcore::{Network, Txid};
use dpp::prelude::Identifier;
use key_wallet::managed_account::transaction_record::TransactionRecord;

use crate::changeset::changeset::DpnsNameStateEntry;
use crate::changeset::traits::{
    ListedCoreTxid, PersistenceError, PersistenceErrorKind, StoreAndCommitError,
};
use crate::changeset::{
    ClientStartState, PersistenceCapabilities, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::masternode::TrackedMasternode;
use crate::wallet::platform_wallet::WalletId;

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn refused(kind: PersistenceErrorKind, what: &'static str) -> PersistenceError {
    PersistenceError::backend_with_kind(kind, what)
}

/// What a [`RecordingPersister`] has committed, kept apart from the persister
/// so that a second persister opened over it sees what the first one wrote and
/// nothing the first one only buffered: a restart, in a test.
#[derive(Default)]
pub struct RecordingStore {
    committed: Mutex<BTreeMap<WalletId, Vec<PlatformWalletChangeSet>>>,
}

impl RecordingStore {
    /// The changesets committed for `wallet_id`, in the order they were
    /// stored.
    pub fn committed(&self, wallet_id: &WalletId) -> Vec<PlatformWalletChangeSet> {
        locked(&self.committed)
            .get(wallet_id)
            .cloned()
            .unwrap_or_default()
    }
}

type Buffer = BTreeMap<WalletId, Vec<PlatformWalletChangeSet>>;
type StartStateFactory = Box<dyn Fn() -> ClientStartState + Send + Sync>;
type StoreHook = Box<dyn Fn(WalletId, &PlatformWalletChangeSet) + Send + Sync>;
type FlushHook = Box<dyn Fn(WalletId) + Send + Sync>;

/// A persister that records every changeset and keeps the contract of a
/// buffering backend: a store is buffered, a flush commits the wallet's
/// buffer in order, a write that fails transiently keeps the buffer and one
/// that fails for good drops it and counts the drop. Told to take a store
/// again after a transient failure, it keeps nothing of that store instead.
///
/// It attests no capability unless told to, and its `load` hands back an
/// empty start state unless given one: it records changesets, it does not
/// rebuild a wallet from them.
pub struct RecordingPersister {
    store: Arc<RecordingStore>,
    commits_inline: bool,
    offers_one_step: bool,
    reissuable: bool,
    persists_durably_flag: bool,
    stores_dashpay_backfill_flag: bool,
    capabilities: PersistenceCapabilities,
    start_state: Option<StartStateFactory>,
    on_store_hook: Option<StoreHook>,
    on_flush_hook: Option<FlushHook>,
    buffer: Mutex<Buffer>,
    dropped: Mutex<BTreeMap<WalletId, u64>>,
    stored: Mutex<Vec<(WalletId, PlatformWalletChangeSet)>>,
    flushes: AtomicUsize,
    next_store_failure: Mutex<VecDeque<PersistenceErrorKind>>,
    next_write_failure: Mutex<VecDeque<PersistenceErrorKind>>,
    next_load_failure: Mutex<VecDeque<PersistenceErrorKind>>,
    core_tx_records: Mutex<BTreeMap<(WalletId, Txid), TransactionRecord>>,
    dpns_name_states: Mutex<BTreeMap<(WalletId, Identifier, String), DpnsNameStateEntry>>,
}

impl Default for RecordingPersister {
    fn default() -> Self {
        Self::new()
    }
}

impl RecordingPersister {
    /// A buffering persister over a store of its own.
    pub fn new() -> Self {
        Self::over(Arc::default())
    }

    /// A buffering persister over `store`, with an empty buffer.
    pub fn over(store: Arc<RecordingStore>) -> Self {
        Self {
            store,
            commits_inline: false,
            offers_one_step: false,
            reissuable: false,
            persists_durably_flag: true,
            stores_dashpay_backfill_flag: false,
            capabilities: PersistenceCapabilities::NONE,
            start_state: None,
            on_store_hook: None,
            on_flush_hook: None,
            buffer: Mutex::default(),
            dropped: Mutex::default(),
            stored: Mutex::default(),
            flushes: AtomicUsize::new(0),
            next_store_failure: Mutex::default(),
            next_write_failure: Mutex::default(),
            next_load_failure: Mutex::default(),
            core_tx_records: Mutex::default(),
            dpns_name_states: Mutex::default(),
        }
    }

    /// Commit every store before it returns, as a backend whose `store` is
    /// the write does.
    pub fn committing_inline(mut self) -> Self {
        self.commits_inline = true;
        self
    }

    /// Offer `store_and_commit`.
    pub fn offering_store_and_commit(mut self) -> Self {
        self.offers_one_step = true;
        self
    }

    /// Commit every store before it returns and keep nothing of one that
    /// failed transiently, so that the caller may issue the same changeset
    /// again. Attests that, and the atomic changesets it depends on.
    pub fn reissuing_a_store_after_a_transient_failure(mut self) -> Self {
        self.commits_inline = true;
        self.reissuable = true;
        self
    }

    /// Attest `capabilities`.
    pub fn attesting(mut self, capabilities: PersistenceCapabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    /// Hand back what `start_state` builds from every `load`.
    pub fn loading(
        mut self,
        start_state: impl Fn() -> ClientStartState + Send + Sync + 'static,
    ) -> Self {
        self.start_state = Some(Box::new(start_state));
        self
    }

    /// The store this persister commits to.
    pub fn store_handle(&self) -> Arc<RecordingStore> {
        Arc::clone(&self.store)
    }

    /// Every changeset handed to `store` or `store_and_commit`, refused ones
    /// included, in order.
    pub fn stored(&self) -> Vec<(WalletId, PlatformWalletChangeSet)> {
        locked(&self.stored).clone()
    }

    /// The changesets committed for `wallet_id`, in order.
    pub fn committed(&self, wallet_id: &WalletId) -> Vec<PlatformWalletChangeSet> {
        self.store.committed(wallet_id)
    }

    /// The changesets buffered for `wallet_id` and not yet committed.
    pub fn buffered(&self, wallet_id: &WalletId) -> Vec<PlatformWalletChangeSet> {
        locked(&self.buffer)
            .get(wallet_id)
            .cloned()
            .unwrap_or_default()
    }

    /// How many times `flush` was called.
    pub fn flush_count(&self) -> usize {
        self.flushes.load(Ordering::SeqCst)
    }

    /// Refuse the next `store` (or `store_and_commit`) with `kind`, before
    /// anything of it is buffered.
    pub fn fail_next_store(&self, kind: PersistenceErrorKind) {
        locked(&self.next_store_failure).push_back(kind);
    }

    /// Fail the next commit of a buffer with `kind`: the next `flush`, or the
    /// next store of a persister that commits inline or in one step.
    pub fn fail_next_write(&self, kind: PersistenceErrorKind) {
        locked(&self.next_write_failure).push_back(kind);
    }

    /// Fail the next `load` with `kind`.
    pub fn fail_next_load(&self, kind: PersistenceErrorKind) {
        locked(&self.next_load_failure).push_back(kind);
    }

    /// Configure `persists_durably()` return value.
    pub fn with_persists_durably(mut self, durable: bool) -> Self {
        self.persists_durably_flag = durable;
        self
    }

    /// Configure `stores_dashpay_backfill()` return value.
    pub fn with_stores_dashpay_backfill(mut self, stores: bool) -> Self {
        self.stores_dashpay_backfill_flag = stores;
        self
    }

    /// Attach a hook called on every `store` / `store_and_commit`.
    pub fn on_store(
        mut self,
        hook: impl Fn(WalletId, &PlatformWalletChangeSet) + Send + Sync + 'static,
    ) -> Self {
        self.on_store_hook = Some(Box::new(hook));
        self
    }

    /// Attach a hook called on every `flush`.
    pub fn on_flush(mut self, hook: impl Fn(WalletId) + Send + Sync + 'static) -> Self {
        self.on_flush_hook = Some(Box::new(hook));
        self
    }

    /// Insert a Core transaction record returned by `get_core_tx_record` and `list_wallet_core_txids`.
    pub fn insert_core_tx_record(&self, wallet_id: WalletId, record: TransactionRecord) {
        locked(&self.core_tx_records).insert((wallet_id, record.txid), record);
    }

    /// Insert a DPNS name state returned by `get_dpns_name_state`.
    pub fn insert_dpns_name_state(
        &self,
        wallet_id: WalletId,
        identity_id: Identifier,
        label: impl Into<String>,
        entry: DpnsNameStateEntry,
    ) {
        locked(&self.dpns_name_states).insert((wallet_id, identity_id, label.into()), entry);
    }

    fn stage(
        &self,
        buffer: &mut Buffer,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if let Some(hook) = &self.on_store_hook {
            hook(wallet_id, &changeset);
        }
        locked(&self.stored).push((wallet_id, changeset.clone()));
        if let Some(kind) = locked(&self.next_store_failure).pop_front() {
            return Err(refused(kind, "the store was refused"));
        }
        buffer.entry(wallet_id).or_default().push(changeset);
        Ok(())
    }

    /// Commit the wallet's buffer. `reissued` says the caller will issue the
    /// changeset again after a transient failure, so nothing of it is kept:
    /// true only for the `store` of a persister told to take a store again.
    fn commit(
        &self,
        buffer: &mut Buffer,
        wallet_id: WalletId,
        reissued: bool,
    ) -> Result<(), PersistenceError> {
        match locked(&self.next_write_failure).pop_front() {
            Some(PersistenceErrorKind::Transient) if reissued => {
                // Only the changeset this store staged: an earlier one-step
                // commit that failed transiently left its own for a flush.
                if let Some(changesets) = buffer.get_mut(&wallet_id) {
                    changesets.pop();
                    if changesets.is_empty() {
                        buffer.remove(&wallet_id);
                    }
                }
                Err(refused(
                    PersistenceErrorKind::Transient,
                    "the write failed, and nothing of it is kept",
                ))
            }
            Some(PersistenceErrorKind::Transient) => Err(refused(
                PersistenceErrorKind::Transient,
                "the write failed, and the buffer is kept",
            )),
            Some(kind) => {
                if buffer.remove(&wallet_id).is_some() {
                    *locked(&self.dropped).entry(wallet_id).or_default() += 1;
                }
                Err(refused(kind, "the write failed, and the buffer is dropped"))
            }
            None => {
                if let Some(changesets) = buffer.remove(&wallet_id) {
                    locked(&self.store.committed)
                        .entry(wallet_id)
                        .or_default()
                        .extend(changesets);
                }
                Ok(())
            }
        }
    }
}

impl PlatformWalletPersistence for RecordingPersister {
    fn store_commits_inline(&self) -> bool {
        self.commits_inline
    }

    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        if self.reissuable {
            return self
                .capabilities
                .union(PersistenceCapabilities::ATOMIC_CHANGESETS);
        }
        self.capabilities
    }

    fn store_transient_is_reissuable(&self) -> bool {
        self.reissuable
    }

    fn stores_dashpay_backfill(&self) -> bool {
        self.stores_dashpay_backfill_flag
    }

    fn persists_durably(&self) -> bool {
        self.persists_durably_flag
    }

    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        // One hold of the buffer from the staging to the commit: no flush
        // drains the changeset in between.
        let mut buffer = locked(&self.buffer);
        self.stage(&mut buffer, wallet_id, changeset)?;
        if self.commits_inline {
            self.commit(&mut buffer, wallet_id, self.reissuable)?;
        }
        Ok(())
    }

    fn flush(&self, wallet_id: WalletId) -> Result<(), PersistenceError> {
        self.flushes.fetch_add(1, Ordering::SeqCst);
        if let Some(hook) = &self.on_flush_hook {
            hook(wallet_id);
        }
        self.commit(&mut locked(&self.buffer), wallet_id, false)
    }

    fn offers_store_and_commit(&self) -> bool {
        self.offers_one_step
    }

    fn store_and_commit(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), StoreAndCommitError> {
        if !self.offers_one_step {
            locked(&self.stored).push((wallet_id, changeset));
            return Err(StoreAndCommitError::NotStaged(PersistenceError::backend(
                "this persister does not offer an atomic store and commit",
            )));
        }
        let mut buffer = locked(&self.buffer);
        self.stage(&mut buffer, wallet_id, changeset)
            .map_err(StoreAndCommitError::NotStaged)?;
        self.commit(&mut buffer, wallet_id, false)
            .map_err(StoreAndCommitError::NotCommitted)
    }

    fn buffered_writes_dropped(&self, wallet_id: WalletId) -> Option<u64> {
        Some(
            locked(&self.dropped)
                .get(&wallet_id)
                .copied()
                .unwrap_or_default(),
        )
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        if let Some(kind) = locked(&self.next_load_failure).pop_front() {
            return Err(refused(kind, "the load failed"));
        }
        Ok(self
            .start_state
            .as_ref()
            .map(|build| build())
            .unwrap_or_default())
    }

    fn get_core_tx_record(
        &self,
        wallet_id: WalletId,
        txid: &Txid,
    ) -> Result<Option<TransactionRecord>, PersistenceError> {
        Ok(locked(&self.core_tx_records)
            .get(&(wallet_id, *txid))
            .cloned())
    }

    fn list_wallet_core_txids(
        &self,
        wallet_id: WalletId,
    ) -> Result<Option<Vec<ListedCoreTxid>>, PersistenceError> {
        let map = locked(&self.core_tx_records);
        if map.is_empty() {
            return Ok(None);
        }
        let rows = map
            .iter()
            .filter(|((wid, _), _)| *wid == wallet_id)
            .map(|((_, txid), rec)| ListedCoreTxid {
                txid: *txid,
                spends_wallet_input: !rec.input_details.is_empty(),
            })
            .collect();
        Ok(Some(rows))
    }

    fn get_dpns_name_state(
        &self,
        wallet_id: WalletId,
        wallet_identity_id: &Identifier,
        normalized_label: &str,
    ) -> Result<Option<DpnsNameStateEntry>, PersistenceError> {
        Ok(locked(&self.dpns_name_states)
            .get(&(wallet_id, *wallet_identity_id, normalized_label.to_string()))
            .cloned())
    }
}

#[derive(Default)]
struct GateState {
    closed: bool,
    waiting: usize,
}

/// Holds the writes of a [`GatedPersister`] while it is closed. Cloned handles
/// share one gate.
#[derive(Clone, Default)]
pub struct Gate {
    state: Arc<(Mutex<GateState>, Condvar)>,
}

impl Gate {
    /// Hold every `store`, `store_and_commit` and `flush` that arrives from
    /// now on.
    pub fn close(&self) {
        locked(&self.state.0).closed = true;
    }

    /// Let the held writes through, and every later one.
    pub fn open(&self) {
        locked(&self.state.0).closed = false;
        self.state.1.notify_all();
    }

    /// Block until `count` writes are held at the gate.
    pub fn wait_for_held(&self, count: usize) {
        let mut state = locked(&self.state.0);
        while state.waiting < count {
            state = self
                .state
                .1
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn pass(&self) {
        let mut state = locked(&self.state.0);
        if !state.closed {
            return;
        }
        state.waiting += 1;
        self.state.1.notify_all();
        while state.closed {
            state = self
                .state
                .1
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        state.waiting -= 1;
    }
}

/// Another persister behind a [`Gate`]: its writes wait while the gate is
/// closed, and everything else goes straight to it. For tests of what runs
/// beside a write that has not returned.
pub struct GatedPersister<P> {
    inner: P,
    gate: Gate,
}

impl<P> GatedPersister<P> {
    /// `inner` behind a gate that starts open.
    pub fn new(inner: P) -> Self {
        Self {
            inner,
            gate: Gate::default(),
        }
    }

    /// The gate, to close and open from the test.
    pub fn gate(&self) -> Gate {
        self.gate.clone()
    }

    /// The persister behind the gate.
    pub fn inner(&self) -> &P {
        &self.inner
    }
}

impl<P: PlatformWalletPersistence> PlatformWalletPersistence for GatedPersister<P> {
    fn store_commits_inline(&self) -> bool {
        self.inner.store_commits_inline()
    }

    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        self.inner.persistence_capabilities()
    }

    fn store_transient_is_reissuable(&self) -> bool {
        self.inner.store_transient_is_reissuable()
    }

    fn stores_dashpay_backfill(&self) -> bool {
        self.inner.stores_dashpay_backfill()
    }

    fn persists_durably(&self) -> bool {
        self.inner.persists_durably()
    }

    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.gate.pass();
        self.inner.store(wallet_id, changeset)
    }

    fn flush(&self, wallet_id: WalletId) -> Result<(), PersistenceError> {
        self.gate.pass();
        self.inner.flush(wallet_id)
    }

    fn reset_platform_address_state(&self, wallet_id: WalletId) -> Result<(), PersistenceError> {
        self.inner.reset_platform_address_state(wallet_id)
    }

    fn offers_store_and_commit(&self) -> bool {
        self.inner.offers_store_and_commit()
    }

    fn store_and_commit(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), StoreAndCommitError> {
        self.gate.pass();
        self.inner.store_and_commit(wallet_id, changeset)
    }

    fn buffered_writes_dropped(&self, wallet_id: WalletId) -> Option<u64> {
        self.inner.buffered_writes_dropped(wallet_id)
    }

    fn persist_tracked_masternodes(
        &self,
        network: Network,
        records: &[TrackedMasternode],
    ) -> Result<(), PersistenceError> {
        self.inner.persist_tracked_masternodes(network, records)
    }

    fn load_tracked_masternodes(
        &self,
        network: Network,
    ) -> Result<Vec<TrackedMasternode>, PersistenceError> {
        self.inner.load_tracked_masternodes(network)
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        self.inner.load()
    }

    fn get_core_tx_record(
        &self,
        wallet_id: WalletId,
        txid: &Txid,
    ) -> Result<Option<TransactionRecord>, PersistenceError> {
        self.inner.get_core_tx_record(wallet_id, txid)
    }

    fn list_wallet_core_txids(
        &self,
        wallet_id: WalletId,
    ) -> Result<Option<Vec<ListedCoreTxid>>, PersistenceError> {
        self.inner.list_wallet_core_txids(wallet_id)
    }

    fn get_dpns_name_state(
        &self,
        wallet_id: WalletId,
        wallet_identity_id: &Identifier,
        normalized_label: &str,
    ) -> Result<Option<DpnsNameStateEntry>, PersistenceError> {
        self.inner
            .get_dpns_name_state(wallet_id, wallet_identity_id, normalized_label)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_hold_a_store_at_a_closed_gate_until_it_opens() {
        let persister = Arc::new(GatedPersister::new(RecordingPersister::new()));
        let gate = persister.gate();
        gate.close();

        let writer = {
            let persister = Arc::clone(&persister);
            std::thread::spawn(move || {
                persister
                    .store([1; 32], PlatformWalletChangeSet::default())
                    .expect("the store goes through once the gate opens");
            })
        };

        gate.wait_for_held(1);
        assert!(persister.inner().stored().is_empty());

        gate.open();
        writer.join().expect("the writer finishes");
        assert_eq!(persister.inner().stored().len(), 1);
    }

    #[test]
    fn should_record_a_refused_store_without_buffering_it() {
        let persister = RecordingPersister::new();
        persister.fail_next_store(PersistenceErrorKind::Constraint);

        let refusal = persister
            .store([2; 32], PlatformWalletChangeSet::default())
            .expect_err("the store is refused");

        assert_eq!(refusal.kind(), Some(PersistenceErrorKind::Constraint));
        assert_eq!(persister.stored().len(), 1);
        assert!(persister.buffered(&[2; 32]).is_empty());
    }

    #[test]
    fn should_keep_the_buffer_of_a_one_step_commit_that_failed_transiently() {
        let persister = RecordingPersister::new()
            .reissuing_a_store_after_a_transient_failure()
            .offering_store_and_commit();
        persister.fail_next_write(PersistenceErrorKind::Transient);

        let failure = persister
            .store_and_commit([3; 32], PlatformWalletChangeSet::default())
            .expect_err("the commit fails");

        assert!(matches!(failure, StoreAndCommitError::NotCommitted(_)));
        assert_eq!(persister.buffered(&[3; 32]).len(), 1);
        persister.flush([3; 32]).expect("the flush writes it");
        assert_eq!(persister.committed(&[3; 32]).len(), 1);
    }
}
