//! Where pending operations are kept.
//!
//! A store decides where a record lives and how it survives a restart. What
//! a record may become is defined once, on
//! [`PendingOperation`](super::record::PendingOperation). Calls are
//! synchronous and short, and are never held across an `.await`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dpp::util::hash::hash_single;

use super::record::{
    Attempt, DispatchState, Gate, NewOperation, NotAllowed, OperationId, OperationState,
    OperationSummary, PendingOperation,
};
use super::view::PendingOperationStoreStatus;
use crate::wallet::platform_wallet::WalletId;

/// How long a closed operation is kept before a store drops it.
pub(crate) const CLOSED_RETENTION: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Why a store could not do what it was asked.
#[derive(Debug, thiserror::Error)]
pub(crate) enum OutboxStoreError {
    /// The store holds no operation with this id: it was purged with its
    /// wallet, withdrawn, or never recorded.
    #[error("no pending operation {0}")]
    NotFound(OperationId),
    /// The operation's state does not allow the change.
    #[error("pending operation {id} is {state:?}, which does not allow {action}")]
    NotAllowed {
        /// The operation.
        id: OperationId,
        /// What was asked.
        action: &'static str,
        /// The state that refuses it.
        state: OperationState,
    },
    /// The operation is stored in a form this build cannot read. It keeps
    /// its intent key and its gates.
    #[error("pending operation {0} cannot be read by this build")]
    Unreadable(OperationId),
    /// Another live store, in this process or another, has the file open.
    #[error("the pending operation store {} is already open", path.display())]
    AlreadyOpen {
        /// The path the caller gave.
        path: PathBuf,
    },
    /// The file belongs to another network.
    #[error("the pending operation store was created for {found}, not for {expected}")]
    WrongNetwork {
        /// The network the file names.
        found: String,
        /// The network asked for.
        expected: String,
    },
    /// The file was written by a build with a newer schema.
    #[error("the pending operation store has schema version {0}, which this build does not know")]
    UnknownSchema(String),
    /// The backend failed.
    #[error("pending operation store: {0}")]
    Storage(String),
    /// The store's file could not be opened when the manager was built, so
    /// the manager keeps no pending operations until it is built again.
    #[error("the pending operation store is unavailable: {0}")]
    Unavailable(String),
}

impl OutboxStoreError {
    /// The refusal of `change` for the operation `id`.
    pub(crate) fn not_allowed(id: OperationId, change: NotAllowed) -> Self {
        OutboxStoreError::NotAllowed {
            id,
            action: change.action,
            state: change.state,
        }
    }
}

/// What recording a new operation came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InsertOutcome {
    /// It is recorded under this id.
    Inserted(OperationId),
    /// An open operation of the wallet already holds its intent key.
    IntentHeld {
        /// The operation that holds it.
        by: OperationId,
    },
    /// An open operation of the wallet already holds one of its gates.
    GateHeld {
        /// The gate.
        gate: Gate,
        /// The operation that holds it.
        by: OperationId,
    },
}

/// A store of pending operations.
///
/// Every change by id answers [`OutboxStoreError::NotFound`] for an operation
/// the store does not hold, so an operation whose wallet was removed since it
/// started writes nothing.
pub(crate) trait OutboxStore: Send + Sync + 'static {
    /// Where the store keeps its records.
    fn status(&self) -> PendingOperationStoreStatus;

    /// Record `new`, unless an open operation of its wallet holds its intent
    /// key or one of its gates. The check and the insert are one step: of two
    /// concurrent calls with the same key, one is refused.
    fn insert(&self, new: NewOperation) -> Result<InsertOutcome, OutboxStoreError>;

    /// Keep `attempt`'s bytes, before anything is dispatched.
    fn record_attempt(&self, id: OperationId, attempt: Attempt) -> Result<(), OutboxStoreError>;

    /// Mark the operation dispatched. It must be durable before the first
    /// dispatch is sent: a record still [`OperationState::Recorded`] is one
    /// whose bytes never left the wallet.
    fn claim_dispatch(&self, id: OperationId, at: u64) -> Result<(), OutboxStoreError>;

    /// Note what the dispatches of the latest attempt proved.
    fn note_delivery(
        &self,
        id: OperationId,
        dispatch: DispatchState,
    ) -> Result<(), OutboxStoreError>;

    /// Remove an operation of which nothing final is known, with its gates.
    fn withdraw(&self, id: OperationId) -> Result<(), OutboxStoreError>;

    /// Set the outcome of a dispatched operation.
    fn set_outcome(&self, id: OperationId, outcome: OperationState)
        -> Result<(), OutboxStoreError>;

    /// Close the operation, releasing its intent key and its gates.
    fn mark_applied(&self, id: OperationId, at: u64) -> Result<(), OutboxStoreError>;

    /// Count one more send of the same bytes.
    fn note_rebroadcast(&self, id: OperationId, at: u64) -> Result<(), OutboxStoreError>;

    /// Close an open operation of `wallet_id` without an outcome, releasing
    /// its intent key and its gates: one that is dispatched, or one this
    /// build cannot read and so can never resolve. Its bytes are kept.
    fn abandon(
        &self,
        wallet_id: WalletId,
        id: OperationId,
        at: u64,
    ) -> Result<(), OutboxStoreError>;

    /// Every operation of the wallet the store holds, open or closed, oldest
    /// first, including those this build cannot read.
    fn summaries(&self, wallet_id: WalletId) -> Result<Vec<OperationSummary>, OutboxStoreError>;

    /// The operation with this id, open or closed.
    fn get(&self, id: OperationId) -> Result<Option<PendingOperation>, OutboxStoreError>;

    /// The wallet's open operations this build can read, oldest first.
    fn open_operations(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<PendingOperation>, OutboxStoreError>;

    /// The first of `gates` an open operation of the wallet holds, and that
    /// operation.
    fn gate_holder(
        &self,
        wallet_id: WalletId,
        gates: &[Gate],
    ) -> Result<Option<(Gate, OperationId)>, OutboxStoreError>;

    /// Remove every operation of the wallet, open or closed, returning how
    /// many there were.
    fn purge_wallet(&self, wallet_id: WalletId) -> Result<usize, OutboxStoreError>;
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A store that keeps its records in memory: what a manager uses when its
/// host gave it no file. A restart forgets every record, which is the
/// wallet's behaviour without the engine.
#[derive(Default)]
pub(crate) struct InMemoryOutboxStore {
    operations: Mutex<BTreeMap<OperationId, PendingOperation>>,
    minted: AtomicU64,
}

impl InMemoryOutboxStore {
    /// An empty store.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// An id no operation of this store has had.
    fn mint(&self, new: &NewOperation) -> OperationId {
        let count = self.minted.fetch_add(1, Ordering::Relaxed);
        let mut seed = new.wallet_id.to_vec();
        seed.extend_from_slice(&count.to_le_bytes());
        seed.extend_from_slice(&new.created_at.to_le_bytes());
        seed.extend_from_slice(new.intent_key.as_str().as_bytes());
        let hash = hash_single(seed);
        let mut id = [0u8; 16];
        id.copy_from_slice(&hash[..16]);
        OperationId(id)
    }

    fn change(
        &self,
        id: OperationId,
        change: impl FnOnce(&mut PendingOperation) -> Result<(), NotAllowed>,
    ) -> Result<(), OutboxStoreError> {
        let mut operations = locked(&self.operations);
        let operation = operations
            .get_mut(&id)
            .ok_or(OutboxStoreError::NotFound(id))?;
        // Changed on a copy, so a refused change leaves the record as it was.
        let mut changed = operation.clone();
        change(&mut changed).map_err(|refused| OutboxStoreError::not_allowed(id, refused))?;
        *operation = changed;
        Ok(())
    }
}

impl OutboxStore for InMemoryOutboxStore {
    fn status(&self) -> PendingOperationStoreStatus {
        PendingOperationStoreStatus::InMemory
    }

    fn insert(&self, new: NewOperation) -> Result<InsertOutcome, OutboxStoreError> {
        let mut operations = locked(&self.operations);
        let horizon = new.created_at.saturating_sub(CLOSED_RETENTION.as_secs());
        operations.retain(|_, operation| operation.closed_at.is_none_or(|at| at >= horizon));
        for operation in operations.values() {
            if !operation.is_open() || operation.wallet_id != new.wallet_id {
                continue;
            }
            if operation.intent_key == new.intent_key {
                return Ok(InsertOutcome::IntentHeld { by: operation.id });
            }
        }
        for gate in &new.gates {
            let holder = operations.values().find(|operation| {
                operation.is_open()
                    && operation.wallet_id == new.wallet_id
                    && operation.gates.contains(gate)
            });
            if let Some(holder) = holder {
                return Ok(InsertOutcome::GateHeld {
                    gate: *gate,
                    by: holder.id,
                });
            }
        }
        let id = self.mint(&new);
        operations.insert(id, PendingOperation::recorded(id, new));
        Ok(InsertOutcome::Inserted(id))
    }

    fn record_attempt(&self, id: OperationId, attempt: Attempt) -> Result<(), OutboxStoreError> {
        self.change(id, |operation| operation.record_attempt(attempt))
    }

    fn claim_dispatch(&self, id: OperationId, at: u64) -> Result<(), OutboxStoreError> {
        self.change(id, |operation| operation.claim_dispatch(at))
    }

    fn note_delivery(
        &self,
        id: OperationId,
        dispatch: DispatchState,
    ) -> Result<(), OutboxStoreError> {
        self.change(id, |operation| operation.note_delivery(dispatch))
    }

    fn withdraw(&self, id: OperationId) -> Result<(), OutboxStoreError> {
        let mut operations = locked(&self.operations);
        let operation = operations.get(&id).ok_or(OutboxStoreError::NotFound(id))?;
        operation
            .check_withdraw()
            .map_err(|refused| OutboxStoreError::not_allowed(id, refused))?;
        operations.remove(&id);
        Ok(())
    }

    fn set_outcome(
        &self,
        id: OperationId,
        outcome: OperationState,
    ) -> Result<(), OutboxStoreError> {
        self.change(id, |operation| operation.set_outcome(outcome))
    }

    fn mark_applied(&self, id: OperationId, at: u64) -> Result<(), OutboxStoreError> {
        self.change(id, |operation| operation.mark_applied(at))
    }

    fn note_rebroadcast(&self, id: OperationId, at: u64) -> Result<(), OutboxStoreError> {
        self.change(id, |operation| operation.note_rebroadcast(at))
    }

    fn abandon(
        &self,
        wallet_id: WalletId,
        id: OperationId,
        at: u64,
    ) -> Result<(), OutboxStoreError> {
        if locked(&self.operations)
            .get(&id)
            .is_none_or(|operation| operation.wallet_id != wallet_id)
        {
            return Err(OutboxStoreError::NotFound(id));
        }
        self.change(id, |operation| operation.abandon(at))
    }

    fn summaries(&self, wallet_id: WalletId) -> Result<Vec<OperationSummary>, OutboxStoreError> {
        let mut all: Vec<OperationSummary> = locked(&self.operations)
            .values()
            .filter(|operation| operation.wallet_id == wallet_id)
            .map(OperationSummary::of)
            .collect();
        all.sort_by_key(|operation| (operation.created_at, operation.id));
        Ok(all)
    }

    fn get(&self, id: OperationId) -> Result<Option<PendingOperation>, OutboxStoreError> {
        Ok(locked(&self.operations).get(&id).cloned())
    }

    fn open_operations(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<PendingOperation>, OutboxStoreError> {
        let mut open: Vec<PendingOperation> = locked(&self.operations)
            .values()
            .filter(|operation| operation.is_open() && operation.wallet_id == wallet_id)
            .cloned()
            .collect();
        open.sort_by_key(|operation| (operation.created_at, operation.id));
        Ok(open)
    }

    fn gate_holder(
        &self,
        wallet_id: WalletId,
        gates: &[Gate],
    ) -> Result<Option<(Gate, OperationId)>, OutboxStoreError> {
        let operations = locked(&self.operations);
        Ok(gates.iter().find_map(|gate| {
            operations
                .values()
                .find(|operation| {
                    operation.is_open()
                        && operation.wallet_id == wallet_id
                        && operation.gates.contains(gate)
                })
                .map(|holder| (*gate, holder.id))
        }))
    }

    fn purge_wallet(&self, wallet_id: WalletId) -> Result<usize, OutboxStoreError> {
        let mut operations = locked(&self.operations);
        let before = operations.len();
        operations.retain(|_, operation| operation.wallet_id != wallet_id);
        Ok(before - operations.len())
    }
}

/// The store of a manager whose file could not be opened: it holds nothing
/// and refuses everything, so an operation that would be recorded is refused
/// before it is signed, and nothing is kept in memory in the file's place.
pub(crate) struct UnavailableOutboxStore {
    reason: String,
}

impl UnavailableOutboxStore {
    /// The store that refuses everything because of `reason`.
    pub(crate) fn new(reason: String) -> Self {
        Self { reason }
    }

    fn refuse<T>(&self) -> Result<T, OutboxStoreError> {
        Err(OutboxStoreError::Unavailable(self.reason.clone()))
    }
}

impl OutboxStore for UnavailableOutboxStore {
    fn status(&self) -> PendingOperationStoreStatus {
        PendingOperationStoreStatus::Unavailable(self.reason.clone())
    }

    fn insert(&self, _new: NewOperation) -> Result<InsertOutcome, OutboxStoreError> {
        self.refuse()
    }

    fn record_attempt(&self, _id: OperationId, _attempt: Attempt) -> Result<(), OutboxStoreError> {
        self.refuse()
    }

    fn claim_dispatch(&self, _id: OperationId, _at: u64) -> Result<(), OutboxStoreError> {
        self.refuse()
    }

    fn note_delivery(
        &self,
        _id: OperationId,
        _dispatch: DispatchState,
    ) -> Result<(), OutboxStoreError> {
        self.refuse()
    }

    fn withdraw(&self, _id: OperationId) -> Result<(), OutboxStoreError> {
        self.refuse()
    }

    fn set_outcome(
        &self,
        _id: OperationId,
        _outcome: OperationState,
    ) -> Result<(), OutboxStoreError> {
        self.refuse()
    }

    fn mark_applied(&self, _id: OperationId, _at: u64) -> Result<(), OutboxStoreError> {
        self.refuse()
    }

    fn note_rebroadcast(&self, _id: OperationId, _at: u64) -> Result<(), OutboxStoreError> {
        self.refuse()
    }

    fn abandon(
        &self,
        _wallet_id: WalletId,
        _id: OperationId,
        _at: u64,
    ) -> Result<(), OutboxStoreError> {
        self.refuse()
    }

    fn summaries(&self, _wallet_id: WalletId) -> Result<Vec<OperationSummary>, OutboxStoreError> {
        self.refuse()
    }

    fn get(&self, _id: OperationId) -> Result<Option<PendingOperation>, OutboxStoreError> {
        self.refuse()
    }

    fn open_operations(
        &self,
        _wallet_id: WalletId,
    ) -> Result<Vec<PendingOperation>, OutboxStoreError> {
        self.refuse()
    }

    fn gate_holder(
        &self,
        _wallet_id: WalletId,
        _gates: &[Gate],
    ) -> Result<Option<(Gate, OperationId)>, OutboxStoreError> {
        self.refuse()
    }

    fn purge_wallet(&self, _wallet_id: WalletId) -> Result<usize, OutboxStoreError> {
        self.refuse()
    }
}
