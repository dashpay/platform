//! Tests of the engine, with no network and no device.

mod manager;
mod resolve;
mod resume;
mod send;
mod store_contract;

use std::sync::{Arc, Mutex};

use super::record::{
    Attempt, DispatchState, Gate, NewOperation, OperationId, OperationState, OperationSummary,
    PendingOperation,
};
use super::store::{InsertOutcome, OutboxStore, OutboxStoreError};
use super::store_contract::{
    asset_lock_attempt, asset_lock_transition, attempt, dispatched, dispatched_on_asset_lock,
    further_probe, gate, inserted, operation, out_point_gate, probe, stored, storing_probe,
    transition, OTHER_WALLET, WALLET,
};
use super::view::PendingOperationStoreStatus;
use crate::wallet::platform_wallet::WalletId;

/// A store that records which calls it took, and fails the one it is told
/// to.
pub(crate) struct ScriptedStore {
    inner: Arc<dyn OutboxStore>,
    calls: Mutex<Vec<&'static str>>,
    failing: Mutex<Option<&'static str>>,
    after: Mutex<Option<(&'static str, StoreHook)>>,
}

/// What a test has a store do right after a call it took.
type StoreHook = Box<dyn Fn(&dyn OutboxStore) + Send + Sync>;

impl ScriptedStore {
    pub(crate) fn over(inner: Arc<dyn OutboxStore>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            calls: Mutex::default(),
            failing: Mutex::default(),
            after: Mutex::default(),
        })
    }

    /// Fail every later call of `method`, until told otherwise.
    pub(crate) fn fail(&self, method: &'static str) {
        *self.failing.lock().expect("failing") = Some(method);
    }

    /// Run `hook` on the store right after each call of `method`
    /// (`record_attempt`, `note_rebroadcast`, `withdraw` or `get`), as another
    /// caller's change landing at that moment.
    pub(crate) fn after(
        &self,
        method: &'static str,
        hook: impl Fn(&dyn OutboxStore) + Send + Sync + 'static,
    ) {
        *self.after.lock().expect("hook") = Some((method, Box::new(hook)));
    }

    fn ran(&self, method: &'static str) {
        if let Some((after, hook)) = self.after.lock().expect("hook").as_ref() {
            if *after == method {
                hook(&*self.inner);
            }
        }
    }

    /// Fail nothing from here on.
    pub(crate) fn heal(&self) {
        *self.failing.lock().expect("failing") = None;
    }

    /// The calls taken so far, in order.
    fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().expect("calls").clone()
    }

    /// How many calls of `method` were taken so far.
    fn count(&self, method: &'static str) -> usize {
        let calls = self.calls();
        calls.iter().filter(|call| **call == method).count()
    }

    fn call(&self, method: &'static str) -> Result<(), OutboxStoreError> {
        self.calls.lock().expect("calls").push(method);
        if *self.failing.lock().expect("failing") == Some(method) {
            return Err(OutboxStoreError::Storage(format!("{method} failed")));
        }
        Ok(())
    }
}

impl OutboxStore for ScriptedStore {
    fn status(&self) -> PendingOperationStoreStatus {
        self.inner.status()
    }

    fn abandon(
        &self,
        wallet_id: WalletId,
        id: OperationId,
        at: u64,
    ) -> Result<(), OutboxStoreError> {
        self.call("abandon")?;
        self.inner.abandon(wallet_id, id, at)
    }

    fn summaries(&self, wallet_id: WalletId) -> Result<Vec<OperationSummary>, OutboxStoreError> {
        self.call("summaries")?;
        self.inner.summaries(wallet_id)
    }

    fn insert(&self, new: NewOperation) -> Result<InsertOutcome, OutboxStoreError> {
        self.call("insert")?;
        self.inner.insert(new)
    }

    fn record_attempt(&self, id: OperationId, attempt: Attempt) -> Result<(), OutboxStoreError> {
        self.call("record_attempt")?;
        self.inner.record_attempt(id, attempt)?;
        self.ran("record_attempt");
        Ok(())
    }

    fn claim_dispatch(&self, id: OperationId, at: u64) -> Result<(), OutboxStoreError> {
        self.call("claim_dispatch")?;
        self.inner.claim_dispatch(id, at)
    }

    fn note_delivery(
        &self,
        id: OperationId,
        dispatch: DispatchState,
    ) -> Result<(), OutboxStoreError> {
        self.call("note_delivery")?;
        self.inner.note_delivery(id, dispatch)
    }

    fn withdraw(&self, id: OperationId) -> Result<(), OutboxStoreError> {
        self.call("withdraw")?;
        self.inner.withdraw(id)?;
        self.ran("withdraw");
        Ok(())
    }

    fn set_outcome(
        &self,
        id: OperationId,
        outcome: OperationState,
    ) -> Result<(), OutboxStoreError> {
        self.call("set_outcome")?;
        self.inner.set_outcome(id, outcome)
    }

    fn mark_applied(&self, id: OperationId, at: u64) -> Result<(), OutboxStoreError> {
        self.call("mark_applied")?;
        self.inner.mark_applied(id, at)
    }

    fn note_rebroadcast(&self, id: OperationId, at: u64) -> Result<(), OutboxStoreError> {
        self.call("note_rebroadcast")?;
        self.inner.note_rebroadcast(id, at)?;
        self.ran("note_rebroadcast");
        Ok(())
    }

    fn get(&self, id: OperationId) -> Result<Option<PendingOperation>, OutboxStoreError> {
        let record = self.inner.get(id);
        self.ran("get");
        record
    }

    fn open_operations(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<PendingOperation>, OutboxStoreError> {
        // Not recorded in `calls`: a read, which the tests that compare
        // the whole list of calls do not count.
        if *self.failing.lock().expect("failing") == Some("open_operations") {
            return Err(OutboxStoreError::Storage("open_operations failed".into()));
        }
        self.inner.open_operations(wallet_id)
    }

    fn gate_holder(
        &self,
        wallet_id: WalletId,
        gates: &[Gate],
    ) -> Result<Option<(Gate, OperationId)>, OutboxStoreError> {
        self.inner.gate_holder(wallet_id, gates)
    }

    fn purge_wallet(&self, wallet_id: WalletId) -> Result<usize, OutboxStoreError> {
        self.call("purge_wallet")?;
        self.inner.purge_wallet(wallet_id)
    }
}
