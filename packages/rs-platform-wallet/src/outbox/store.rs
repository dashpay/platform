//! Where pending operations are kept.
//!
//! A store decides where a record lives and how it survives a restart. What
//! a record may become is defined once, on
//! [`PendingOperation`](super::record::PendingOperation). The wallet ships
//! the store that keeps nothing across a restart ([`InMemoryOutboxStore`]);
//! one that does lives with the host's other storage and implements
//! [`OutboxStore`] over the same database.

use std::collections::BTreeMap;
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
pub const CLOSED_RETENTION: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Why a store could not do what it was asked.
#[derive(Debug, thiserror::Error)]
pub enum OutboxStoreError {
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
    /// The backend failed. Nothing the call asked for is stored.
    #[error("pending operation store: {0}")]
    Storage(String),
}

impl OutboxStoreError {
    /// The refusal of `change` for the operation `id`.
    pub fn not_allowed(id: OperationId, change: NotAllowed) -> Self {
        OutboxStoreError::NotAllowed {
            id,
            action: change.action,
            state: change.state,
        }
    }
}

/// What recording a new operation came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsertOutcome {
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

/// A store of pending operations: the operations a wallet manager sent, or
/// is about to send, and does not know the outcome of.
///
/// A manager is given its store when it is built
/// (`PlatformWalletManager::with_pending_operation_store`) and uses it for
/// every wallet it holds. A store that keeps its records across a restart is
/// implemented beside the host's other storage, over the same database:
/// `platform-wallet-storage` has the SQLite one, and a Rust host with a
/// database of its own implements this trait over it.
///
/// A mobile host (Swift, Kotlin) is not expected to implement this trait
/// method by method: that would put the rules of a record in the host's
/// language. It supplies a plain row store through FFI, and an adapter in
/// this crate implements this trait over it, with the rows in the stored
/// form the record types give ([`OperationKind::tag`] and
/// [`OperationKind::payload`], [`OperationState::encode`], [`Gate::kind_tag`]
/// and [`Gate::resource`], [`DispatchState::tag`]), the same form the SQLite
/// store writes.
///
/// # What an implementation must do
///
/// - **Every call that changes something is durable before it returns.**
///   The engine sends a transition as soon as
///   [`claim_dispatch`](Self::claim_dispatch) returns, so a claim a power
///   loss can still undo is a transition on the network with no record of
///   it. A store that buffers, or that answers before its write is synced
///   to disk, breaks this.
/// - **A call is one atomic step.** It takes effect whole or not at all, and
///   a concurrent call sees it either way. For
///   [`insert`](Self::insert) that covers the check of the intent key and
///   the gates together with the insert: of two concurrent calls that would
///   collide, exactly one is taken.
/// - **Calls are synchronous and short, and never call back into the
///   wallet.** The engine calls a store from async code without yielding and
///   while it holds its own locks, so a store that waits on the wallet, or
///   on anything that waits on it, deadlocks.
/// - **What a record may become is not the store's to decide.** A change is
///   made by reading the record, applying the function of
///   [`PendingOperation`] that has the call's name (`record_attempt`,
///   `claim_dispatch`, `note_delivery`, `set_outcome`, `mark_applied`,
///   `note_rebroadcast`, `abandon`; `check_withdraw` for
///   [`withdraw`](Self::withdraw)) and writing the result. What that
///   function refuses is answered as [`OutboxStoreError::NotAllowed`]
///   ([`OutboxStoreError::not_allowed`]), with the record left as it was.
/// - **Every change by id answers [`OutboxStoreError::NotFound`] for an
///   operation the store does not hold**, so an operation whose wallet was
///   removed since it started writes nothing.
/// - **A record this build cannot read stays, and stays in the way.** A
///   stored kind, state or gate whose `decode` answers `None`, or an attempt
///   whose bytes do not hash to the hash stored with them, makes the record
///   unreadable: it is answered as [`OutboxStoreError::Unreadable`] by id,
///   left out of [`open_operations`](Self::open_operations), and while it
///   is open its intent key and its gates still refuse an
///   [`insert`](Self::insert). While its dispatch is claimed and it is not
///   closed, only [`purge_wallet`](Self::purge_wallet) removes it: its
///   bytes may be on the network, and a build that reads it resolves it.
///   A store that keeps a record as one opaque value (the adapter over a
///   host's rows) can meet one it cannot decode at all, written by a later
///   build or damaged. That one does not stop the wallet's other
///   operations: it holds its own intent key and gates, it is listed as
///   open and unreadable, and [`abandon`](Self::abandon) removes it. The
///   adapter's module states the details.
/// - **A store that outlives the process cleans up when it is opened**: it
///   drops every record whose dispatch was never claimed (stored state
///   [`STATE_RECORDED`](super::record::STATE_RECORDED): nothing of it left the wallet) and every closed
///   record older than [`CLOSED_RETENTION`]. This goes by the stored state
///   tag and the closing time alone, so it takes an unreadable record of
///   either sort too: neither has anything left to resolve.
///
/// `platform_wallet::outbox::store_contract` (feature `test-utils`) holds
/// the tests every store passes; an implementation runs them against itself
/// with `outbox_store_contract_tests!`.
pub trait OutboxStore: Send + Sync + 'static {
    /// Where the store keeps its records, for a host to show.
    fn status(&self) -> PendingOperationStoreStatus;

    /// Record `new` as [`PendingOperation::recorded`] under an id no
    /// operation of this store has had, unless an open operation of its
    /// wallet holds its intent key or one of its gates. The check and the
    /// insert are one step: of two concurrent calls with the same key, one
    /// is refused.
    fn insert(&self, new: NewOperation) -> Result<InsertOutcome, OutboxStoreError>;

    /// Keep `attempt`'s bytes, before any dispatch of them: the first
    /// attempt of a recorded operation, or a further one of a dispatched
    /// operation whose kind allows it
    /// ([`PendingOperation::record_attempt`] has the rule).
    fn record_attempt(&self, id: OperationId, attempt: Attempt) -> Result<(), OutboxStoreError>;

    /// Mark the operation dispatched. It must be durable before this
    /// returns, because the first dispatch is sent next: a record still
    /// [`OperationState::Recorded`] is one whose bytes never left the
    /// wallet.
    fn claim_dispatch(&self, id: OperationId, at: u64) -> Result<(), OutboxStoreError>;

    /// Note what the dispatches of the latest attempt proved
    /// ([`PendingOperation::note_delivery`] has the rule).
    fn note_delivery(
        &self,
        id: OperationId,
        dispatch: DispatchState,
    ) -> Result<(), OutboxStoreError>;

    /// Remove an operation of which nothing final is known, which no node
    /// admitted or refused, and which was neither sent again nor signed
    /// again since its dispatch ([`PendingOperation::check_withdraw`]), with
    /// its gates.
    fn withdraw(&self, id: OperationId) -> Result<(), OutboxStoreError>;

    /// Set the outcome of a dispatched operation, or note that one of its
    /// attempts failed and was paid for while another may still execute
    /// ([`OperationState::AttemptFailedPaid`], which is not final).
    fn set_outcome(&self, id: OperationId, outcome: OperationState)
        -> Result<(), OutboxStoreError>;

    /// Close the operation, releasing its intent key and its gates.
    fn mark_applied(&self, id: OperationId, at: u64) -> Result<(), OutboxStoreError>;

    /// Count one more send of the latest attempt's bytes.
    fn note_rebroadcast(&self, id: OperationId, at: u64) -> Result<(), OutboxStoreError>;

    /// Close a dispatched operation of `wallet_id` without an outcome
    /// ([`PendingOperation::abandon`]), releasing its intent key and its
    /// gates; its bytes are kept. An operation of another wallet is answered
    /// as [`OutboxStoreError::NotFound`]. An open record this build cannot
    /// read is closed the same way on its plain values: another build wrote
    /// it, so no send of this process holds it. One that is already closed
    /// is answered as [`OutboxStoreError::Unreadable`]. An open record the
    /// store cannot decode at all has no form to be closed in, so it is
    /// removed instead.
    fn abandon(
        &self,
        wallet_id: WalletId,
        id: OperationId,
        at: u64,
    ) -> Result<(), OutboxStoreError>;

    /// Every operation of the wallet the store holds, open or closed, oldest
    /// first (by `created_at`, then by id), including those this build
    /// cannot read: those are listed by their plain values, with
    /// [`OperationSummary::readable`] false. An open record the store cannot
    /// decode at all is listed first, with its id and its wallet's id as
    /// its only values: no kind, no state, and zero for its times. A store
    /// that cannot tell even the id of an open record fails the call rather
    /// than leave the record out.
    fn summaries(&self, wallet_id: WalletId) -> Result<Vec<OperationSummary>, OutboxStoreError>;

    /// The operation with this id, open or closed.
    fn get(&self, id: OperationId) -> Result<Option<PendingOperation>, OutboxStoreError>;

    /// The wallet's open operations this build can read, oldest first (by
    /// `created_at`, then by id).
    fn open_operations(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<PendingOperation>, OutboxStoreError>;

    /// The first of `gates` an open operation of the wallet holds, and that
    /// operation. While the wallet has an open record whose gates the store
    /// cannot tell, and no readable operation holds one of `gates`, the
    /// answer is [`OutboxStoreError::Unreadable`] with that record's id: the
    /// gates are neither free nor known to be held.
    fn gate_holder(
        &self,
        wallet_id: WalletId,
        gates: &[Gate],
    ) -> Result<Option<(Gate, OperationId)>, OutboxStoreError>;

    /// Remove every operation of the wallet, open or closed, readable or
    /// not, returning how many there were.
    fn purge_wallet(&self, wallet_id: WalletId) -> Result<usize, OutboxStoreError>;
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A store that keeps its records in memory: what a manager uses when its
/// host gave it no other. A restart forgets every record, which is the
/// wallet's behaviour without the engine.
#[derive(Default)]
pub struct InMemoryOutboxStore {
    operations: Mutex<BTreeMap<OperationId, PendingOperation>>,
    minted: AtomicU64,
}

impl InMemoryOutboxStore {
    /// An empty store.
    pub fn new() -> Self {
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

    /// Put `attempt` in the place of the latest one of `id`, which was sent, with no check: a
    /// damaged row, or one a later build wrote, can hold what [`OutboxStore::record_attempt`]
    /// refuses.
    #[cfg(test)]
    pub(crate) fn replace_sent_attempt(&self, id: OperationId, attempt: Attempt) {
        let mut operations = locked(&self.operations);
        let attempts = &mut operations.get_mut(&id).expect("recorded").attempts;
        let sent = attempts.last_mut().expect("sent");
        *sent = Attempt {
            dispatch: sent.dispatch,
            ..attempt
        };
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
