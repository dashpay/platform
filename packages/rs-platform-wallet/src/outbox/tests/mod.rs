//! Tests of the engine, with no network and no device.

mod manager;
mod resolve;
mod resume;
mod send;
mod sqlite;
mod store_contract;

use std::sync::{Arc, Mutex};

use dpp::address_funds::PlatformAddress;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
use dpp::state_transition::StateTransition;
use dpp::util::hash::hash_single;

use super::kind::{Attribution, OperationKind, Probe};
use super::record::{
    Attempt, DispatchState, Gate, IntentKey, NewOperation, OperationId, OperationState,
    OperationSummary, PendingOperation,
};
use super::store::{InsertOutcome, OutboxStore, OutboxStoreError};
use super::view::PendingOperationStoreStatus;
use crate::wallet::platform_wallet::WalletId;

/// A wallet id.
const WALLET: WalletId = [1; 32];
/// Another wallet id.
const OTHER_WALLET: WalletId = [2; 32];
/// When the test operations are recorded.
const CREATED_AT: u64 = 1_800_000_000;

/// A probe kind whose handler answers `attribution` and stores nothing.
fn probe(attribution: Attribution) -> OperationKind {
    OperationKind::Probe(Probe {
        attribution,
        stores: false,
    })
}

/// A probe kind whose handler answers `attribution` and stores a changeset
/// when it applies an outcome.
fn storing_probe(attribution: Attribution) -> OperationKind {
    OperationKind::Probe(Probe {
        attribution,
        stores: true,
    })
}

/// The gate on the Platform address numbered `n`.
fn gate(n: u8) -> Gate {
    Gate::PlatformAddress(PlatformAddress::P2pkh([n; 20]))
}

/// An operation of `wallet_id` to record.
fn operation(wallet_id: WalletId, intent: &str, gates: &[Gate]) -> NewOperation {
    NewOperation {
        wallet_id,
        kind: probe(Attribution::Unknown),
        intent_key: IntentKey::new(intent),
        gates: gates.to_vec(),
        created_at: CREATED_AT,
    }
}

/// Record `new`, which nothing refuses.
fn inserted(store: &dyn OutboxStore, new: NewOperation) -> OperationId {
    match store.insert(new).expect("insert") {
        InsertOutcome::Inserted(id) => id,
        refused => panic!("expected the insert to be taken, got {refused:?}"),
    }
}

/// A transition that is broadcast in every build and spends from no Platform
/// address.
fn transition() -> StateTransition {
    IdentityCreditWithdrawalTransitionV1 {
        amount: 1_000_000,
        nonce: 1,
        ..Default::default()
    }
    .into()
}

/// The attempt [`transition`] is recorded as.
fn attempt() -> Attempt {
    let bytes = transition().serialize_to_bytes().expect("serialize");
    Attempt {
        hash: hash_single(&bytes),
        bytes,
        protocol_version: 12,
        dispatch: DispatchState::NotYet,
    }
}

/// Record an operation of `wallet_id` with `kind` and bring it to
/// [`OperationState::Dispatched`], as a send that claimed its dispatch
/// leaves it.
fn dispatched(store: &dyn OutboxStore, wallet_id: WalletId, kind: OperationKind) -> OperationId {
    let id = inserted(
        store,
        NewOperation {
            kind,
            ..operation(wallet_id, "intent", &[gate(1)])
        },
    );
    store.record_attempt(id, attempt()).expect("record attempt");
    store
        .claim_dispatch(id, CREATED_AT + 1)
        .expect("claim dispatch");
    id
}

/// The operation `id`, which the store holds.
fn stored(store: &dyn OutboxStore, id: OperationId) -> PendingOperation {
    store
        .get(id)
        .expect("get")
        .expect("the operation is stored")
}

/// A store that records which calls it took, and fails the one it is told
/// to.
struct ScriptedStore {
    inner: Arc<dyn OutboxStore>,
    calls: Mutex<Vec<&'static str>>,
    failing: Mutex<Option<&'static str>>,
}

impl ScriptedStore {
    fn over(inner: Arc<dyn OutboxStore>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            calls: Mutex::default(),
            failing: Mutex::default(),
        })
    }

    /// Fail every later call of `method`, until told otherwise.
    fn fail(&self, method: &'static str) {
        *self.failing.lock().expect("failing") = Some(method);
    }

    /// Fail nothing from here on.
    fn heal(&self) {
        *self.failing.lock().expect("failing") = None;
    }

    /// The calls taken so far, in order.
    fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().expect("calls").clone()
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
        self.inner.summaries(wallet_id)
    }

    fn insert(&self, new: NewOperation) -> Result<InsertOutcome, OutboxStoreError> {
        self.call("insert")?;
        self.inner.insert(new)
    }

    fn record_attempt(&self, id: OperationId, attempt: Attempt) -> Result<(), OutboxStoreError> {
        self.call("record_attempt")?;
        self.inner.record_attempt(id, attempt)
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
        self.inner.withdraw(id)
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
        self.inner.note_rebroadcast(id, at)
    }

    fn get(&self, id: OperationId) -> Result<Option<PendingOperation>, OutboxStoreError> {
        self.inner.get(id)
    }

    fn open_operations(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<PendingOperation>, OutboxStoreError> {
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
