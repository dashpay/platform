//! Shared persisters for tests: one that records what it is handed and what
//! it commits, and one that holds another
//! persister's writes at a gate.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use dashcore::{Network, Txid};
use dpp::prelude::Identifier;
use key_wallet::managed_account::transaction_record::TransactionRecord;

use crate::changeset::changeset::DpnsNameStateEntry;
use crate::changeset::traits::{ListedCoreTxid, PersistenceError, PersistenceErrorKind};
use crate::changeset::{
    ChainTruncation, ClientStartState, PendingBroadcast, PersistenceCapabilities,
    PlatformWalletChangeSet, PlatformWalletPersistence, StoredPendingBroadcasts,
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
/// so that a second persister opened over it sees what the first one wrote: a
/// restart, in a test.
#[derive(Default)]
pub struct RecordingStore {
    committed: Mutex<BTreeMap<WalletId, Vec<PlatformWalletChangeSet>>>,
    damaged_pending_broadcasts: Mutex<BTreeSet<Txid>>,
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

    /// The transactions stored before they were sent whose row is still there.
    pub fn pending_broadcasts(&self, wallet_id: &WalletId) -> Vec<PendingBroadcast> {
        let mut rows = BTreeMap::new();
        for changeset in self.committed(wallet_id) {
            rows.extend(changeset.core.unwrap_or_default().pending_broadcasts);
        }
        rows.into_values().flatten().collect()
    }

    /// Make the row of `txid` one that a load cannot read.
    pub fn damage_pending_broadcast(&self, txid: Txid) {
        locked(&self.damaged_pending_broadcasts).insert(txid);
    }
}

/// One write a [`RecordingPersister`] took.
#[derive(Clone, Debug)]
pub enum RecordedWrite {
    /// A `store`.
    Changes(Box<PlatformWalletChangeSet>),
    /// A `store_chain_truncation`.
    Truncation(ChainTruncation),
}

type StartStateFactory = Box<dyn Fn() -> ClientStartState + Send + Sync>;

/// A persister that records every changeset it is handed and commits the ones it was not told to
/// refuse.
pub struct RecordingPersister {
    store: Arc<RecordingStore>,
    capabilities: PersistenceCapabilities,
    read_only: bool,
    removed_by_forks: Option<Vec<Txid>>,
    start_state: Option<StartStateFactory>,
    tracked_masternodes: Vec<TrackedMasternode>,
    stored: Mutex<Vec<(WalletId, PlatformWalletChangeSet)>>,
    writes: Mutex<Vec<RecordedWrite>>,
    next_answers: Mutex<VecDeque<Option<PersistenceErrorKind>>>,
    store_refusal: Mutex<Option<PersistenceErrorKind>>,
    panics_next: Mutex<bool>,
    next_load_failure: Mutex<Option<PersistenceErrorKind>>,
    next_pending_broadcasts_failure: Mutex<Option<PersistenceErrorKind>>,
}

impl Default for RecordingPersister {
    fn default() -> Self {
        Self::new()
    }
}

impl RecordingPersister {
    /// A persister over a store of its own.
    pub fn new() -> Self {
        Self::over(Arc::default())
    }

    /// A persister over `store`.
    pub fn over(store: Arc<RecordingStore>) -> Self {
        Self {
            store,
            capabilities: PersistenceCapabilities::NONE,
            read_only: false,
            removed_by_forks: None,
            start_state: None,
            tracked_masternodes: Vec::new(),
            stored: Mutex::default(),
            writes: Mutex::default(),
            next_answers: Mutex::default(),
            store_refusal: Mutex::default(),
            panics_next: Mutex::default(),
            next_load_failure: Mutex::default(),
            next_pending_broadcasts_failure: Mutex::default(),
        }
    }

    /// Attest `capabilities`.
    pub fn attesting(mut self, capabilities: PersistenceCapabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    /// Say that writes are refused, as a backend opened to recover a damaged database does. The
    /// persister still records what it is handed, so a test sees a write that was tried anyway.
    pub fn read_only(mut self) -> Self {
        self.read_only = true;
        self
    }

    /// Follow chain forks, and answer that `removed` went with each.
    pub fn following_forks(mut self, removed: Vec<Txid>) -> Self {
        self.removed_by_forks = Some(removed);
        self
    }

    /// Every write that was taken, truncations included, in order.
    pub fn writes(&self) -> Vec<RecordedWrite> {
        locked(&self.writes).clone()
    }

    fn refusal(&self) -> Option<PersistenceErrorKind> {
        if std::mem::take(&mut *locked(&self.panics_next)) {
            panic!("the store panicked");
        }
        match locked(&self.next_answers).pop_front() {
            Some(answer) => answer,
            None => *locked(&self.store_refusal),
        }
    }

    /// Hand back what `start_state` builds from every `load`.
    pub fn loading(
        mut self,
        start_state: impl Fn() -> ClientStartState + Send + Sync + 'static,
    ) -> Self {
        self.start_state = Some(Box::new(start_state));
        self
    }

    /// Hand back `rows` from every `load_tracked_masternodes`.
    pub fn tracking(mut self, rows: Vec<TrackedMasternode>) -> Self {
        self.tracked_masternodes = rows;
        self
    }

    /// The store this persister commits to.
    pub fn store_handle(&self) -> Arc<RecordingStore> {
        Arc::clone(&self.store)
    }

    /// Every changeset handed to `store`, refused ones included, in order.
    pub fn stored(&self) -> Vec<(WalletId, PlatformWalletChangeSet)> {
        locked(&self.stored).clone()
    }

    /// As [`Self::stored`], without the wallet each one was stored for.
    pub fn stored_changesets(&self) -> Vec<PlatformWalletChangeSet> {
        locked(&self.stored)
            .iter()
            .map(|(_, changeset)| changeset.clone())
            .collect()
    }

    /// Forget what [`Self::stored`] has recorded so far, so that a test reads
    /// only what a later step stores. The store keeps its own.
    pub fn clear_stored(&self) {
        locked(&self.stored).clear();
    }

    /// The changesets committed for `wallet_id`, in order.
    pub fn committed(&self, wallet_id: &WalletId) -> Vec<PlatformWalletChangeSet> {
        self.store.committed(wallet_id)
    }

    /// Refuse the next `store` with `kind`.
    pub fn fail_next_store(&self, kind: PersistenceErrorKind) {
        self.answer_next_writes([Some(kind)]);
    }

    /// Answer the next writes, truncations included, in this order: refuse one with the kind given,
    /// or take it when given `None`.
    pub fn answer_next_writes(
        &self,
        answers: impl IntoIterator<Item = Option<PersistenceErrorKind>>,
    ) {
        *locked(&self.next_answers) = answers.into_iter().collect();
    }

    /// Panic in the next write, truncations included.
    pub fn panic_in_next_write(&self) {
        *locked(&self.panics_next) = true;
    }

    /// Refuse every `store` from now on with the kind given, or take them
    /// again when given `None`.
    pub fn refuse_stores(&self, refusal: Option<PersistenceErrorKind>) {
        *locked(&self.store_refusal) = refusal;
    }

    /// Fail the next `load` with `kind`.
    pub fn fail_next_load(&self, kind: PersistenceErrorKind) {
        *locked(&self.next_load_failure) = Some(kind);
    }

    /// Fail the next `load_pending_broadcasts` with `kind`.
    pub fn fail_next_pending_broadcasts_load(&self, kind: PersistenceErrorKind) {
        *locked(&self.next_pending_broadcasts_failure) = Some(kind);
    }
}

impl PlatformWalletPersistence for RecordingPersister {
    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        self.capabilities
    }

    fn refuses_writes(&self) -> bool {
        self.read_only
    }

    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        locked(&self.stored).push((wallet_id, changeset.clone()));
        if let Some(kind) = self.refusal() {
            return Err(refused(kind, "the store was refused"));
        }
        locked(&self.writes).push(RecordedWrite::Changes(Box::new(changeset.clone())));
        locked(&self.store.committed)
            .entry(wallet_id)
            .or_default()
            .push(changeset);
        Ok(())
    }

    fn store_chain_truncation(
        &self,
        _wallet_id: WalletId,
        truncation: &ChainTruncation,
    ) -> Result<Option<Vec<Txid>>, PersistenceError> {
        let Some(removed) = &self.removed_by_forks else {
            return Ok(None);
        };
        if let Some(kind) = self.refusal() {
            return Err(refused(kind, "the truncation was refused"));
        }
        locked(&self.writes).push(RecordedWrite::Truncation(truncation.clone()));
        Ok(Some(removed.clone()))
    }

    fn load_tracked_masternodes(
        &self,
        _network: Network,
    ) -> Result<Vec<TrackedMasternode>, PersistenceError> {
        Ok(self.tracked_masternodes.clone())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        if let Some(kind) = locked(&self.next_load_failure).take() {
            return Err(refused(kind, "the load failed"));
        }
        Ok(self
            .start_state
            .as_ref()
            .map(|build| build())
            .unwrap_or_default())
    }

    fn load_pending_broadcasts(
        &self,
        wallet_id: WalletId,
    ) -> Result<StoredPendingBroadcasts, PersistenceError> {
        if let Some(kind) = locked(&self.next_pending_broadcasts_failure).take() {
            return Err(refused(kind, "the load of the pending broadcasts failed"));
        }
        let damaged = locked(&self.store.damaged_pending_broadcasts);
        let (unreadable, rows): (Vec<_>, Vec<_>) = self
            .store
            .pending_broadcasts(&wallet_id)
            .into_iter()
            .partition(|row| damaged.contains(&row.transaction.txid()));
        Ok(StoredPendingBroadcasts {
            rows,
            unreadable: unreadable
                .iter()
                .map(|row| row.transaction.txid())
                .collect(),
        })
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
    /// Hold every `store` that arrives from now on.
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
/// closed, and everything else goes straight to it.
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
    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        self.inner.persistence_capabilities()
    }

    fn stores_dashpay_backfill(&self) -> bool {
        self.inner.stores_dashpay_backfill()
    }

    fn store_chain_truncation(
        &self,
        wallet_id: WalletId,
        truncation: &ChainTruncation,
    ) -> Result<Option<Vec<Txid>>, PersistenceError> {
        self.gate.pass();
        self.inner.store_chain_truncation(wallet_id, truncation)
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

    fn reset_platform_address_state(&self, wallet_id: WalletId) -> Result<(), PersistenceError> {
        self.inner.reset_platform_address_state(wallet_id)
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

    fn load_pending_broadcasts(
        &self,
        wallet_id: WalletId,
    ) -> Result<StoredPendingBroadcasts, PersistenceError> {
        self.inner.load_pending_broadcasts(wallet_id)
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
        writer.join().unwrap();
        assert_eq!(persister.inner().stored().len(), 1);
    }

    #[test]
    fn should_record_a_refused_store_without_committing_it() {
        let persister = RecordingPersister::new();
        persister.fail_next_store(PersistenceErrorKind::Constraint);

        let refusal = persister
            .store([2; 32], PlatformWalletChangeSet::default())
            .unwrap_err();

        assert_eq!(refusal.kind(), Some(PersistenceErrorKind::Constraint));
        assert_eq!(persister.stored().len(), 1);
        assert!(persister.committed(&[2; 32]).is_empty());
    }

    #[test]
    fn should_refuse_every_store_until_told_to_take_them_again() {
        let persister = RecordingPersister::new();
        persister.refuse_stores(Some(PersistenceErrorKind::Fatal));

        for _ in 0..2 {
            let refusal = persister
                .store([4; 32], PlatformWalletChangeSet::default())
                .expect_err("the store is refused");
            assert_eq!(refusal.kind(), Some(PersistenceErrorKind::Fatal));
        }
        assert!(persister.committed(&[4; 32]).is_empty());

        persister.refuse_stores(None);
        persister
            .store([4; 32], PlatformWalletChangeSet::default())
            .expect("the store is taken again");
        assert_eq!(persister.committed(&[4; 32]).len(), 1);
        assert_eq!(persister.stored_changesets().len(), 3);

        persister.clear_stored();
        assert!(persister.stored().is_empty());
        assert_eq!(persister.committed(&[4; 32]).len(), 1);
    }
}
