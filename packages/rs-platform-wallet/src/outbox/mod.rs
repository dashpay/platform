//! Operations the wallet sent and does not know the outcome of.
//!
//! The network may execute a transition whose answer the wallet never saw:
//! the process was killed, the connection dropped, the wait timed out. The
//! engine here makes that one case, handled once: the exact signed bytes are
//! stored before the first dispatch, the same bytes are what is sent again
//! (the network never executes or charges the same bytes twice), and an
//! operation's outcome is read from proved state and written to the wallet
//! durably before its record is closed.
//!
//! While a record is open it holds its intent key and its gates, so the
//! wallet neither starts the same operation twice nor signs a second spend
//! from a resource whose first spend may still execute.
//!
//! An operation keeps only what is its own ([`kind`]): recognising its
//! outcome, and writing it.
//!
//! Where the records are kept is the manager's host's choice: a store is an
//! implementation of [`store::OutboxStore`], and this crate has only the one
//! that keeps them in memory. The types a store reads and writes are public
//! for that; the engine itself is not.

pub(crate) mod admission;
pub mod conformance;
pub(crate) mod crash_point;
pub mod kind;
pub(crate) mod policy;
pub mod record;
pub(crate) mod resolve;
pub mod row;
pub mod store;
#[cfg(any(test, feature = "test-utils"))]
pub mod store_contract;
#[cfg(test)]
pub(crate) mod tests;
pub mod view;

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use dash_sdk::platform::transition::broadcast_request::{
    checked_raw_broadcast_request, decode_submission, BroadcastRequestForStateTransition,
};
use dash_sdk::platform::transition::put_settings::PutSettings;
use dpp::consensus::ConsensusError;
use dpp::serialization::{PlatformDeserializableTrusted, PlatformSerializable};
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::StateTransition;
#[cfg(any(test, feature = "test-utils"))]
use dpp::util::hash::hash_single;
use dpp::version::PlatformVersion;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

#[cfg(any(test, feature = "test-utils"))]
use self::admission::Admission;
use self::admission::Turns;
use self::crash_point::Stage;
use self::kind::{ApplyError, DurablyApplied, HandlerContext, OperationKind};
#[cfg(any(test, feature = "test-utils"))]
use self::kind::{Attribution, Probe};
use self::policy::ResumePolicy;
#[cfg(any(test, feature = "test-utils"))]
use self::record::LandedBy;
use self::record::{
    Attempt, DispatchState, Gate, IntentKey, NewOperation, OperationId, OperationState,
    OperationSummary, PendingOperation,
};
use self::store::{InMemoryOutboxStore, InsertOutcome, OutboxStore, OutboxStoreError};
use self::view::{PendingOperationInfo, PendingOperationStoreStatus};
use crate::broadcast_outcome::{
    broadcast_stored_tracked, BroadcastDelivery, DispatchStopped, TrackedBroadcast,
};
use crate::error::PlatformWalletError;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;

/// The time, in seconds since the Unix epoch.
pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Why an operation was not reserved.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ReserveError {
    /// An open operation of the wallet already holds the intent key: the
    /// same operation is in progress.
    #[error("the operation is already in progress as {by}")]
    InProgress {
        /// The operation that holds the key.
        by: OperationId,
    },
    /// An open operation of the wallet holds a resource this one spends.
    #[error("{gate:?} is held by the pending operation {by}")]
    GateHeld {
        /// The resource.
        gate: Gate,
        /// The operation that holds it.
        by: OperationId,
    },
    /// The store failed. Nothing was recorded.
    #[error(transparent)]
    Store(OutboxStoreError),
}

impl From<ReserveError> for PlatformWalletError {
    fn from(error: ReserveError) -> Self {
        match error {
            ReserveError::InProgress { by } | ReserveError::GateHeld { by, .. } => {
                PlatformWalletError::PendingOperationInProgress {
                    operation: by.to_string(),
                }
            }
            ReserveError::Store(error) => {
                PlatformWalletError::PendingOperationStore(error.to_string())
            }
        }
    }
}

/// The operations whose reservation was dropped while the store could not
/// withdraw them: nobody signs them any more, and they still hold their
/// intent key and their gates.
type Unwithdrawn = Arc<Mutex<Vec<OperationId>>>;

/// A recorded operation of which nothing was dispatched yet.
///
/// Dropped before its dispatch is claimed (the signature failed, the caller
/// was cancelled), it withdraws its record, releasing the intent key and the
/// gates.
pub(crate) struct Reservation {
    store: Arc<dyn OutboxStore>,
    /// Where a withdrawal the store failed is left for the engine to try
    /// again.
    unwithdrawn: Unwithdrawn,
    id: OperationId,
    /// The wallet the operation was recorded for.
    wallet_id: WalletId,
    /// Whether dropping still withdraws the record.
    withdraw_on_drop: bool,
    /// Run once the dispatch is claimed ([`Self::on_dispatch_claimed`]).
    on_dispatch_claimed: Option<Box<dyn FnOnce() + Send>>,
}

impl Reservation {
    /// The id of the recorded operation.
    pub(crate) fn id(&self) -> OperationId {
        self.id
    }

    /// Run `tell` once, when the record is durably marked dispatched and
    /// nothing of it is sent yet: where an operation tells the host that it
    /// is pending. Told earlier, a stop would leave the host with a pending
    /// entry of an operation nothing remembers. From the claim on the record
    /// outlives a stop, and its outcome settles what the host was told; when
    /// nothing was sent, [`OperationKind::retract`] does, before the record is
    /// withdrawn.
    #[cfg(feature = "shielded")]
    pub(crate) fn on_dispatch_claimed(&mut self, tell: impl FnOnce() + Send + 'static) {
        self.on_dispatch_claimed = Some(Box::new(tell));
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if !self.withdraw_on_drop {
            return;
        }
        match self.store.withdraw(self.id) {
            // A purge took it with its wallet.
            Ok(()) | Err(OutboxStoreError::NotFound(_)) => {}
            // It stays recorded, holding its intent key and its gates,
            // until the engine withdraws it before its next reservation, or
            // the store is next opened, which drops what was never
            // dispatched.
            Err(error @ OutboxStoreError::Storage(_)) => {
                tracing::warn!(
                    operation = %self.id,
                    %error,
                    "a pending operation that was never dispatched could not be withdrawn yet"
                );
                self.unwithdrawn
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(self.id);
            }
            Err(
                error @ (OutboxStoreError::NotAllowed { .. } | OutboxStoreError::Unreadable(_)),
            ) => {
                tracing::warn!(
                    operation = %self.id,
                    %error,
                    "a pending operation that was never dispatched could not be withdrawn"
                )
            }
        }
    }
}

/// An operation whose bytes were handed to the network.
#[derive(Debug)]
pub(crate) struct Sent {
    /// The operation.
    pub(crate) id: OperationId,
    /// The transaction ID, excluding the separate witness.
    pub(crate) hash: [u8; 32],
    /// What the dispatches proved.
    pub(crate) delivery: SentDelivery,
    /// Platform's refusal, when it is the reason the send ended: the first node a dispatch
    /// reached answered with it, and no dispatch of these bytes before it may have delivered
    /// them ([`TrackedBroadcast::refusal`]), a rebroadcast that ran beside the send included
    /// ([`Outbox::refusal_as_reason`]). It is that node's word and not a proof, so `delivery`
    /// stays [`SentDelivery::MaybeDelivered`] and the record stays as it is. It says nothing
    /// of an earlier attempt of the operation, signed as other bytes
    /// ([`Outbox::send_further_attempt`]).
    pub(crate) refusal: Option<Box<ConsensusError>>,
}

/// What the dispatches of a sent operation proved.
#[derive(Debug)]
pub(crate) enum SentDelivery {
    /// A node admitted the transition, or already held it.
    Admitted,
    /// A dispatch may have delivered it, with the last error.
    MaybeDelivered(dash_sdk::Error),
}

/// Why an operation was not sent.
#[derive(Debug, thiserror::Error)]
pub(crate) enum SendError {
    /// No dispatch was sent, and the record is withdrawn: the transition
    /// never left the wallet.
    #[error("the transition was not sent: {0}")]
    NeverSent(dash_sdk::Error),
    /// The signed bytes do not decode back to the same bytes, so they could
    /// not be sent again later. Nothing was sent.
    #[error("the signed transition does not decode back to the bytes it was signed as")]
    NotReplayable,
    /// The record could not be written before the first dispatch. Nothing
    /// was sent.
    #[error("the pending operation could not be recorded, so nothing was sent: {0}")]
    Store(OutboxStoreError),
    /// The wallet was removed, or re-created under its id, before the first
    /// dispatch. Nothing was sent.
    #[error("the wallet was removed before the transition was sent")]
    WalletRemoved,
    /// The operation was recorded for another wallet. Nothing was sent.
    #[error("the pending operation belongs to another wallet")]
    OtherWallet,
    /// No dispatch was sent, but the record, already marked dispatched,
    /// could not be withdrawn: a later rebroadcast may still send it.
    #[error(
        "the transition was not sent ({never_sent}), and its record could not be withdrawn \
         ({store}), so it may be sent later"
    )]
    NotWithdrawn {
        /// Why no dispatch was sent.
        never_sent: dash_sdk::Error,
        /// Why the record stays.
        store: OutboxStoreError,
    },
    /// No dispatch was sent, but what the wallet's state says of the
    /// operation could not be put right, so the record, already marked
    /// dispatched, was not withdrawn: a later rebroadcast may still send it.
    #[error(
        "the transition was not sent ({never_sent}), and its record was not withdrawn, as the \
         wallet's state still shows it ({error}), so it may be sent later"
    )]
    NotRetracted {
        /// Why no dispatch was sent.
        never_sent: dash_sdk::Error,
        /// What stopped the write.
        error: ApplyError,
    },
    /// The store failed between two dispatches, after one that may have
    /// delivered the transition. The record stays dispatched.
    #[error("the pending operation store failed after a dispatch: {0}")]
    StoreAfterDispatch(OutboxStoreError),
}

/// Why the record of an operation of which nothing was sent stays.
enum TakeBackError {
    /// The store failed, or the record refuses to be withdrawn.
    Store(OutboxStoreError),
    /// The kind could not write that nothing was sent.
    NotRetracted(ApplyError),
}

/// Why a further attempt of a dispatched operation was not sent.
///
/// Whatever the reason, the record stays dispatched as it was: an earlier
/// attempt may have reached a node, so a further attempt that fails never
/// withdraws the record.
#[derive(Debug, thiserror::Error)]
pub(crate) enum FurtherAttemptError {
    /// The transition was refused before anything of it was stored. Nothing
    /// was sent.
    #[error("the further attempt was not sent: {0}")]
    Refused(dash_sdk::Error),
    /// The signed bytes do not decode back to the same bytes, so they could
    /// not be sent again later. Nothing was stored or sent.
    #[error("the signed transition does not decode back to the bytes it was signed as")]
    NotReplayable,
    /// The store holds no such operation, the record refuses the attempt
    /// (its kind takes none, it spends different inputs, it duplicates an
    /// attempt, the attempt limit was reached, or the operation is no longer
    /// dispatched), or the store failed. Nothing was sent. If the store kept the
    /// bytes, they are the operation's latest attempt and a later
    /// rebroadcast sends them, unless an earlier attempt is known to have
    /// failed and paid for it.
    #[error("the further attempt could not be recorded, so nothing was sent: {0}")]
    Store(OutboxStoreError),
    /// The wallet was removed, or re-created under its id. Nothing was sent.
    #[error("the wallet was removed before the further attempt was sent")]
    WalletRemoved,
    /// The operation was recorded for another wallet. Nothing was sent.
    #[error("the pending operation belongs to another wallet")]
    OtherWallet,
    /// The bytes are stored as the operation's latest attempt and no
    /// dispatch of them was sent. A later rebroadcast sends them.
    #[error("the further attempt is recorded and was not sent yet: {0}")]
    NeverDelivered(dash_sdk::Error),
}

/// A signed transition as it is broadcast, checked to be one the wallet can
/// send again from its stored bytes.
struct Submission {
    /// The bytes that are stored and broadcast.
    raw: RawStateTransition,
    /// The transition they decode to.
    transition: StateTransition,
    /// The transaction ID, excluding the separate witness.
    hash: [u8; 32],
}

/// Why a signed transition is not one the wallet can record and send.
enum NotSubmittable {
    /// The SDK could not build its broadcast request, or refused it.
    Refused(dash_sdk::Error),
    /// Its bytes do not decode back to the same bytes.
    NotReplayable,
}

impl Submission {
    /// `signed` as it is broadcast at `version`.
    fn of(
        signed: &(impl BroadcastRequestForStateTransition + Sync),
        version: &PlatformVersion,
    ) -> Result<Self, NotSubmittable> {
        let request = signed
            .broadcast_request_for_state_transition()
            .map_err(NotSubmittable::Refused)?;
        let raw = RawStateTransition {
            transaction: request.state_transition,
            witness: (!request.witness.is_empty()).then_some(request.witness),
        };
        checked_raw_broadcast_request(&raw, version).map_err(NotSubmittable::Refused)?;
        let transition = decode_submission(&raw, version)
            .map_err(|_| NotSubmittable::NotReplayable)?
            .into_transition();
        if raw.witness.is_none() && !decodes_back(&raw.transaction) {
            return Err(NotSubmittable::NotReplayable);
        }
        let hash = raw.id();
        Ok(Self {
            raw,
            transition,
            hash,
        })
    }

    /// The attempt the transition is recorded as, before any dispatch.
    fn attempt(&self, version: &PlatformVersion) -> Attempt {
        Attempt {
            bytes: self.raw.transaction.clone(),
            witness: self.raw.witness.clone(),
            hash: self.hash,
            protocol_version: version.protocol_version,
            dispatch: DispatchState::NotYet,
        }
    }
}

/// Told of each operation as it is closed.
pub(crate) type ClosedObserver = Arc<dyn Fn(&PendingOperationInfo) + Send + Sync>;

/// Called as a stage of an operation is reached.
#[cfg(test)]
pub(crate) type StageHook = Box<dyn Fn(Stage) + Send + Sync>;

/// One lock per operation, for as long as something holds it or waits for it.
#[derive(Default)]
struct OperationLocks(Mutex<HashMap<OperationId, Arc<AsyncMutex<()>>>>);

impl OperationLocks {
    fn of(&self, id: OperationId) -> Arc<AsyncMutex<()>> {
        let mut locks = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        locks.retain(|_, lock| Arc::strong_count(lock) > 1);
        Arc::clone(locks.entry(id).or_default())
    }
}

/// The engine: one per wallet manager, over the manager's store.
pub(crate) struct Outbox {
    store: Arc<dyn OutboxStore>,
    /// Told of each operation as it is closed.
    observer: Option<ClosedObserver>,
    /// Called as a stage of an operation is reached: where a test takes a
    /// copy of the store's rows, as a kill at that stage would leave them.
    #[cfg(test)]
    stage_hook: Mutex<Option<StageHook>>,
    /// One lock per operation being resolved: an outcome is applied by one
    /// resolver at a time.
    resolving: OperationLocks,
    /// One lock per operation a call is signing attempts of
    /// ([`Self::try_attempts_turn`]).
    attempting: OperationLocks,
    /// One lock per operation a further attempt of which is being sent
    /// ([`Self::is_sending_further`]). Taken under `changing`, with the
    /// attempt it is for.
    sending_further: OperationLocks,
    /// One turn per request that is being prepared: one call for it at a time
    /// looks at the earlier operations and records its own ([`Self::admit`]).
    turns: Turns,
    /// Held while a record is read and then changed on what was read, so
    /// of two callers that close the same operation one finds it closed and
    /// tells nobody, and of two that find its bytes due one sends them. An
    /// attempt is claimed or recorded, and the host told of it, under it too,
    /// so that giving up, which reads the record under it, either finds both
    /// or comes first.
    ///
    /// Taken after an operation's resolving lock and the generation payment
    /// guard, and never held while one of them is taken
    /// ([`Self::send_further_attempt`]).
    changing: Mutex<()>,
    /// Withdrawals the store failed, tried again before the engine next
    /// reserves, lists or checks gates.
    unwithdrawn: Unwithdrawn,
    /// The open operations whose identity nonce this process offered to the
    /// identity's next transition. Forgotten in a restart, as the offer is.
    nonce_offered: Mutex<BTreeSet<OperationId>>,
    /// When this process first found the inputs of an open operation consumed
    /// with nothing to show by what, in seconds since the Unix epoch
    /// ([`resolve::ATTRIBUTION_RECHECK_GAP`]).
    first_found_consumed: Mutex<HashMap<OperationId, u64>>,
}

impl Outbox {
    /// The engine over `store`.
    pub(crate) fn new(store: Arc<dyn OutboxStore>) -> Self {
        Self {
            store,
            observer: None,
            #[cfg(test)]
            stage_hook: Mutex::new(None),
            resolving: OperationLocks::default(),
            attempting: OperationLocks::default(),
            sending_further: OperationLocks::default(),
            turns: Turns::default(),
            changing: Mutex::new(()),
            unwithdrawn: Unwithdrawn::default(),
            nonce_offered: Mutex::default(),
            first_found_consumed: Mutex::default(),
        }
    }

    /// The engine telling `observer` of each operation as it is closed.
    pub(crate) fn observed_by(mut self, observer: ClosedObserver) -> Self {
        self.observer = Some(observer);
        self
    }

    /// Call `hook` as each stage of an operation is reached.
    #[cfg(test)]
    pub(crate) fn on_stage(&self, hook: impl Fn(Stage) + Send + Sync + 'static) {
        *self
            .stage_hook
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Box::new(hook));
    }

    /// A stage of an operation is reached. A development build asked to stop
    /// at it stops here ([`crash_point`]).
    pub(crate) fn reached(&self, stage: Stage) {
        #[cfg(test)]
        if let Some(hook) = self
            .stage_hook
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            hook(stage);
        }
        crash_point::reached(stage);
    }

    /// Where the engine keeps its records.
    pub(crate) fn store_status(&self) -> PendingOperationStoreStatus {
        self.store.status()
    }

    /// Every operation of the wallet the store holds, open or closed, oldest
    /// first, as a host is shown them.
    pub(crate) fn operations(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<PendingOperationInfo>, OutboxStoreError> {
        Ok(self
            .summaries(wallet_id)?
            .iter()
            .map(|summary| PendingOperationInfo::of(summary, &ResumePolicy::DEFAULT))
            .collect())
    }

    /// Every operation of the wallet the store holds, open or closed, oldest
    /// first, as the store lists it.
    pub(crate) fn summaries(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<OperationSummary>, OutboxStoreError> {
        self.withdraw_leftovers();
        self.store.summaries(wallet_id)
    }

    /// Give up on a dispatched operation of the wallet. It is closed
    /// without an outcome and holds nothing from here on; its bytes may
    /// have executed or may still execute.
    ///
    /// An operation the record's own rule refuses is refused here, before
    /// the store is asked. A sender claims its dispatch outside this lock,
    /// so the store could otherwise accept, a moment later, what the copy
    /// read here refused, and close the operation with nobody told.
    ///
    /// What giving up leaves in the wallet's state is written before
    /// ([`Self::give_up`]), for the `written` attempts the record had then.
    /// With more of them by now the operation stays as it is, and the answer
    /// is `false`: nothing is written for the others yet. `None` is for a
    /// record nothing could be written for.
    fn abandon_written(
        &self,
        wallet_id: WalletId,
        id: OperationId,
        written: Option<usize>,
    ) -> Result<bool, OutboxStoreError> {
        let at = now();
        // What the record becomes, worked out before the store is asked, so
        // that telling the observer needs no read after the change. A record
        // this build cannot read is taken from the store's listing, which
        // describes it by its plain values, and closed on those.
        let closed = {
            let _changing = self.changing();
            let before = match self.store.get(id) {
                Ok(Some(mut record)) if record.wallet_id == wallet_id => {
                    record
                        .abandon(at)
                        .map_err(|refused| OutboxStoreError::not_allowed(id, refused))?;
                    // A record only ever gains attempts.
                    if written.is_some_and(|written| written != record.attempts.len()) {
                        return Ok(false);
                    }
                    Some(OperationSummary::of(&record))
                }
                // None, or another wallet's: the store answers for both.
                Ok(_) => None,
                Err(OutboxStoreError::Unreadable(_)) => self
                    .store
                    .summaries(wallet_id)?
                    .into_iter()
                    .find(|summary| summary.id == id && summary.open)
                    .map(|summary| OperationSummary {
                        state: Some(OperationState::Abandoned),
                        open: false,
                        closed_at: Some(at),
                        ..summary
                    }),
                Err(error) => return Err(error),
            };
            self.store.abandon(wallet_id, id, at)?;
            before
        };
        self.forget_notes(id);
        if let (Some(summary), Some(observer)) = (closed, &self.observer) {
            observer(&PendingOperationInfo::of(&summary, &ResumePolicy::DEFAULT));
        }
        Ok(true)
    }

    /// Close the operation `id` as given up on, with nothing written for it.
    #[cfg(test)]
    pub(crate) fn abandon(
        &self,
        wallet_id: WalletId,
        id: OperationId,
    ) -> Result<(), OutboxStoreError> {
        self.abandon_written(wallet_id, id, None).map(drop)
    }

    /// Close an operation whose outcome is durably in the wallet's state,
    /// and tell the observer, once: closing what is closed tells nobody.
    pub(super) fn close(&self, id: OperationId) -> Result<(), OutboxStoreError> {
        let at = now();
        let closed = {
            let _changing = self.changing();
            let open = self.store.get(id)?.filter(PendingOperation::is_open);
            self.store.mark_applied(id, at)?;
            // The record as the store now holds it, by the same rule the
            // store applied: no read after the change, which could fail and
            // lose the announcement of a change that was made.
            // Should the record have changed since it was read, so that the
            // rule no longer applies to the copy, the closed record is read
            // again: it was open, and it is announced.
            open.and_then(|mut record| match record.mark_applied(at) {
                Ok(()) => Some(record),
                Err(_) => match self.store.get(id) {
                    Ok(record) => record,
                    Err(error) => {
                        tracing::warn!(operation = %id, %error,
                            "a pending operation was closed and could not be read again; \
                             its handlers are not told");
                        None
                    }
                },
            })
        };
        self.forget_notes(id);
        if let Some(record) = closed {
            self.announce(&OperationSummary::of(&record));
        }
        Ok(())
    }

    /// Drop what this process noted of the operation `id`, which is closed.
    fn forget_notes(&self, id: OperationId) {
        self.nonce_offered().remove(&id);
        self.first_found_consumed().remove(&id);
    }

    fn first_found_consumed(&self) -> MutexGuard<'_, HashMap<OperationId, u64>> {
        self.first_found_consumed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Note that a look at `at` found the inputs of the open operation `id`
    /// consumed with nothing to show by what. Returns when the first such
    /// look of this process was.
    fn note_found_consumed(&self, id: OperationId, at: u64) -> u64 {
        *self.first_found_consumed().entry(id).or_insert(at)
    }

    /// Leave the operation `id` as a look `age` seconds ago that found its
    /// inputs consumed, with nothing to show by what, would have.
    #[cfg(test)]
    pub(crate) fn found_consumed_ago(&self, id: OperationId, age: u64) {
        self.first_found_consumed().insert(id, now() - age);
    }

    fn nonce_offered(&self) -> MutexGuard<'_, BTreeSet<OperationId>> {
        self.nonce_offered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Note that the identity nonce of the open operation `id` is offered to
    /// the identity's next transition.
    pub(crate) fn note_nonce_offered(&self, id: OperationId) {
        self.nonce_offered().insert(id);
    }

    /// Whether this process offered the identity nonce of the operation `id`
    /// to the identity's next transition.
    pub(crate) fn is_nonce_offered(&self, id: OperationId) -> bool {
        self.nonce_offered().contains(&id)
    }

    /// Whether another operation of the wallet, open or closed, is proved to
    /// be in a block with the input of `record`, as `input` reads it: a nonce
    /// that Platform lets one transition use, whether that transition
    /// succeeds or fails and pays. `record` can then no longer execute.
    ///
    /// `false` says nothing: the input may have been used by a transition the
    /// wallet keeps no record of. A record this build cannot read is passed
    /// over.
    pub(crate) fn another_operation_used<Input: PartialEq>(
        &self,
        record: &PendingOperation,
        input: impl Fn(&PendingOperation) -> Option<Input>,
    ) -> Result<bool, OutboxStoreError> {
        let Some(used) = input(record) else {
            return Ok(false);
        };
        for summary in self.store.summaries(record.wallet_id)? {
            let in_a_block = matches!(
                summary.state,
                Some(OperationState::Landed { .. } | OperationState::FailedPaid { .. })
            );
            if summary.id == record.id || !in_a_block || !summary.readable {
                continue;
            }
            let other = self.store.get(summary.id)?;
            if other.as_ref().and_then(&input).as_ref() == Some(&used) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The lock a record is read and then changed under.
    fn changing(&self) -> MutexGuard<'_, ()> {
        self.changing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Tell the observer of a closed operation.
    fn announce(&self, summary: &OperationSummary) {
        if let Some(observer) = &self.observer {
            observer(&PendingOperationInfo::of(summary, &ResumePolicy::DEFAULT));
        }
    }

    /// The lock a resolver of the operation `id` holds from before it reads
    /// the record until it is done with it.
    pub(crate) fn resolving_lock(&self, id: OperationId) -> Arc<AsyncMutex<()>> {
        self.resolving.of(id)
    }

    /// The right to sign attempts of the operation `id`, for as long as it is
    /// held; `None` while another call has it. Two calls would ask the host's
    /// signer for the same attempt.
    ///
    /// It is held over waits without a bound, so nothing waits for it.
    pub(crate) fn try_attempts_turn(&self, id: OperationId) -> Option<OwnedMutexGuard<()>> {
        self.attempting.of(id).try_lock_owned().ok()
    }

    /// Whether a further attempt of the operation `id` is being sent: from
    /// its record until its send is over.
    ///
    /// Nothing waits for it. A rebroadcast that finds it so sends nothing and
    /// counts nothing, so the bytes stay due, and the next look at the
    /// operation sends them. Beside that send it could have a node hold bytes
    /// that the send is then told of as refused.
    ///
    /// Asked under [`Self::changing`], as the lock is taken under it: a
    /// rebroadcast either counts its send of the attempt before, or finds the
    /// further one.
    fn is_sending_further(&self, id: OperationId) -> bool {
        self.sending_further.of(id).try_lock().is_err()
    }

    /// An engine over a store of its own, in memory: what a wallet handle
    /// built outside a manager has.
    pub(crate) fn in_memory() -> Self {
        Self::new(Arc::new(InMemoryOutboxStore::new()))
    }

    /// The store the engine keeps its records in.
    pub(crate) fn store(&self) -> &Arc<dyn OutboxStore> {
        &self.store
    }

    /// Record an operation before it is signed, taking its intent key and
    /// its gates, or refuse it while an open operation holds one of them.
    ///
    /// Private to the outbox: a request records with [`Self::reserve_admitted`], so that no call
    /// overlapping it can record the same one.
    fn reserve(
        &self,
        wallet_id: WalletId,
        kind: OperationKind,
        intent_key: IntentKey,
        mut gates: Vec<Gate>,
    ) -> Result<Reservation, ReserveError> {
        // Once each and in one order, whatever the store.
        gates.sort_unstable();
        gates.dedup();
        self.withdraw_leftovers();
        let outcome = self
            .store
            .insert(NewOperation {
                wallet_id,
                kind,
                intent_key,
                gates,
                created_at: now(),
            })
            .map_err(ReserveError::Store)?;
        match outcome {
            InsertOutcome::Inserted(id) => Ok(Reservation {
                store: Arc::clone(&self.store),
                unwithdrawn: Arc::clone(&self.unwithdrawn),
                id,
                wallet_id,
                withdraw_on_drop: true,
                on_dispatch_claimed: None,
            }),
            InsertOutcome::IntentHeld { by } => Err(ReserveError::InProgress { by }),
            InsertOutcome::GateHeld { gate, by } => Err(ReserveError::GateHeld { gate, by }),
        }
    }

    /// Withdraw the operations whose reservation was dropped while the store
    /// failed, so a store that works again gives back what they hold. One
    /// the store still cannot withdraw is kept for the next call. Run
    /// before the engine reserves, lists or checks gates, so a request that
    /// settles earlier operations first does not meet a record nobody is
    /// signing.
    fn withdraw_leftovers(&self) {
        let leftovers = std::mem::take(
            &mut *self
                .unwithdrawn
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        for id in leftovers {
            if let Err(OutboxStoreError::Storage(error)) = self.store.withdraw(id) {
                tracing::warn!(operation = %id, %error,
                    "a pending operation that was never dispatched could not be withdrawn yet");
                self.unwithdrawn
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(id);
            }
        }
    }

    /// Refuse a spend from a resource an open operation of the wallet holds.
    pub(crate) fn ensure_gates_free(
        &self,
        wallet_id: WalletId,
        gates: &[Gate],
    ) -> Result<(), ReserveError> {
        self.withdraw_leftovers();
        match self
            .store
            .gate_holder(wallet_id, gates)
            .map_err(ReserveError::Store)?
        {
            Some((gate, by)) => Err(ReserveError::GateHeld { gate, by }),
            None => Ok(()),
        }
    }

    /// The wallet's open operations, oldest first.
    pub(crate) fn open_operations(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<PendingOperation>, OutboxStoreError> {
        self.withdraw_leftovers();
        self.store.open_operations(wallet_id)
    }

    /// Record the outcome of a dispatched operation that its sender proved
    /// itself, and close it: `_applied` is the proof that the outcome is
    /// durably in the wallet's state.
    pub(crate) fn close_applied(
        &self,
        id: OperationId,
        outcome: OperationState,
        _applied: DurablyApplied,
    ) -> Result<(), OutboxStoreError> {
        self.record_outcome(id, outcome)?;
        self.reached(Stage::Applied);
        match self.close(id) {
            // The user gave up on it while its sender waited: it stays
            // abandoned, and the wallet's state holds the result.
            Err(OutboxStoreError::NotAllowed { .. }) => Ok(()),
            closed => closed,
        }
    }

    /// Record the outcome of a dispatched operation that is not in the
    /// wallet's state yet: the record stays open, and resolving it applies
    /// the outcome.
    pub(crate) fn record_outcome(
        &self,
        id: OperationId,
        outcome: OperationState,
    ) -> Result<(), OutboxStoreError> {
        match self.store.set_outcome(id, outcome) {
            // A resolution running beside the sender recorded an outcome
            // first, from its own proved read. It stands.
            Err(OutboxStoreError::NotAllowed { .. }) => Ok(()),
            stored => stored,
        }
    }

    /// Record an operation and bring it to
    /// [`OperationState::Dispatched`] with `bytes` stored, as a send that
    /// claimed its dispatch leaves it.
    #[cfg(test)]
    pub(crate) fn dispatched_for_test(
        &self,
        wallet_id: WalletId,
        kind: OperationKind,
        intent_key: IntentKey,
        gates: Vec<Gate>,
        bytes: Vec<u8>,
    ) -> OperationId {
        let reservation = self
            .reserve(wallet_id, kind, intent_key, gates)
            .expect("reserved");
        self.dispatch_for_test(reservation, bytes)
    }

    /// Record an operation of the call that was let in, and close it as executed.
    #[cfg(any(test, feature = "test-utils"))]
    pub(crate) fn execute_for_test(&self, admission: Admission) {
        let probe = OperationKind::Probe(Probe {
            attribution: Attribution::Unknown,
            stores: false,
            further_attempts: false,
        });
        let reservation = self
            .reserve_admitted(admission, probe, Vec::new())
            .expect("reserved");
        let id = self.dispatch_for_test(reservation, vec![1]);
        let executed = OperationState::Landed {
            height: 1,
            by: LandedBy::Hash,
        };
        self.close_applied(id, executed, DurablyApplied::nothing_to_store())
            .expect("closed");
    }

    #[cfg(any(test, feature = "test-utils"))]
    fn dispatch_for_test(&self, mut reservation: Reservation, bytes: Vec<u8>) -> OperationId {
        let id = reservation.id();
        self.store
            .record_attempt(
                id,
                Attempt {
                    hash: hash_single(&bytes),
                    witness: None,
                    bytes,
                    protocol_version: 12,
                    dispatch: DispatchState::NotYet,
                },
            )
            .expect("attempt recorded");
        self.store.claim_dispatch(id, now()).expect("claimed");
        reservation.withdraw_on_drop = false;
        id
    }

    /// Remove every record of the wallet, and what this process noted of
    /// them. The caller holds the wallet's teardown gate, so none of its
    /// operations is being sent.
    pub(crate) fn purge_wallet(&self, wallet_id: WalletId) -> Result<usize, OutboxStoreError> {
        // Only an open operation has notes. A store that cannot list them
        // does not stop the removal: it leaves a few bytes in memory.
        let open = self.store.open_operations(wallet_id).unwrap_or_default();
        let purged = self.store.purge_wallet(wallet_id)?;
        for operation in open {
            self.forget_notes(operation.id);
        }
        Ok(purged)
    }

    /// Send the signed transition of a reserved operation.
    ///
    /// Its exact bytes are stored before anything is dispatched, and the
    /// record is marked dispatched, durably, before the first dispatch. A
    /// store that cannot write either stops the send with nothing sent.
    ///
    /// Nothing is sent for a wallet that was removed, also when the operation
    /// was reserved after the removal purged the wallet's records, or through
    /// a handle kept from before it. The send takes the wallet's generation
    /// payment guard itself and holds it until it is over, so a removal
    /// waits for it. The caller must not hold the guard.
    pub(crate) async fn send_recorded(
        &self,
        sdk: &dash_sdk::Sdk,
        wallet: &PlatformWallet,
        mut reservation: Reservation,
        signed: &(impl BroadcastRequestForStateTransition + Sync),
        settings: Option<PutSettings>,
        version: &PlatformVersion,
    ) -> Result<Sent, SendError> {
        let id = reservation.id;
        if reservation.wallet_id != wallet.wallet_id() {
            return Err(SendError::OtherWallet);
        }
        // Held across the generation check and every dispatch it allows.
        let _generation = wallet.core().generation_payment_guard().await;
        if !wallet.core().is_current_generation().await {
            return Err(SendError::WalletRemoved);
        }
        let submission = Submission::of(signed, version).map_err(|error| match error {
            NotSubmittable::Refused(error) => SendError::NeverSent(error),
            NotSubmittable::NotReplayable => SendError::NotReplayable,
        })?;
        let attempt = submission.attempt(version);
        let Submission {
            raw,
            transition: state_transition,
            hash,
        } = submission;
        let stored = |error| match error {
            OutboxStoreError::NotFound(_) => SendError::WalletRemoved,
            other @ (OutboxStoreError::NotAllowed { .. }
            | OutboxStoreError::Unreadable(_)
            | OutboxStoreError::Storage(_)) => SendError::Store(other),
        };
        self.store.record_attempt(id, attempt).map_err(stored)?;
        self.reached(Stage::BytesStored);

        // From the claim on the bytes may be on the network, and the record
        // is no longer the reservation's to withdraw. The reservation learns
        // it inside the check, so a send cancelled while a dispatch is in
        // flight leaves the record dispatched.
        let unclaimed = &mut reservation.withdraw_on_drop;
        let on_claimed = &mut reservation.on_dispatch_claimed;
        let broadcast = broadcast_stored_tracked(
            sdk,
            &state_transition,
            &raw,
            settings,
            || {
                if !*unclaimed {
                    return Ok(());
                }
                {
                    // One step with what the host is told, as for a further
                    // attempt: giving up reads the record under this lock.
                    let _changing = self.changing();
                    self.store.claim_dispatch(id, now())?;
                    *unclaimed = false;
                    if let Some(tell) = on_claimed.take() {
                        tell();
                    }
                }
                self.reached(Stage::DispatchClaimed);
                Ok::<(), OutboxStoreError>(())
            },
            version,
        )
        .await;
        let claimed = !reservation.withdraw_on_drop;
        let (delivery, refusal) = match broadcast {
            Ok(TrackedBroadcast { delivery, refusal }) => (Ok(delivery), refusal),
            Err(stopped) => (Err(stopped), None),
        };
        if claimed && !matches!(delivery, Ok(BroadcastDelivery::NeverDelivered(_))) {
            self.reached(Stage::Dispatched);
        }

        match delivery {
            Ok(BroadcastDelivery::Admitted) => {
                self.note_delivery(id, &hash, DispatchState::Admitted);
                Ok(Sent {
                    id,
                    hash,
                    delivery: SentDelivery::Admitted,
                    refusal: None,
                })
            }
            Ok(BroadcastDelivery::MaybeDelivered(error)) => {
                self.note_delivery(id, &hash, DispatchState::MaybeSent);
                Ok(Sent {
                    id,
                    hash,
                    delivery: SentDelivery::MaybeDelivered(error),
                    refusal: self.refusal_as_reason(id, &hash, refusal),
                })
            }
            Ok(BroadcastDelivery::NeverDelivered(never_sent)) => {
                if !claimed {
                    // The reservation withdraws the record as it drops.
                    return Err(SendError::NeverSent(never_sent));
                }
                Err(match self.take_back(wallet, id).await {
                    Ok(()) => SendError::NeverSent(never_sent),
                    Err(TakeBackError::Store(store)) => {
                        SendError::NotWithdrawn { never_sent, store }
                    }
                    Err(TakeBackError::NotRetracted(error)) => {
                        SendError::NotRetracted { never_sent, error }
                    }
                })
            }
            Err(DispatchStopped {
                error,
                may_have_been_delivered: false,
            }) => Err(stored(error)),
            Err(DispatchStopped {
                error,
                may_have_been_delivered: true,
            }) => Err(SendError::StoreAfterDispatch(error)),
        }
    }

    /// Take back the claimed dispatch of the operation `id`, of which nothing
    /// was sent: its kind first puts right what the wallet's state says of it
    /// ([`OperationKind::retract`]), then the record is withdrawn. While the
    /// first is not durable the record stays, and its outcome settles the
    /// state as any other's does. The other way round, a stop in between would
    /// leave the activity row of a shield pending with nothing to settle it.
    ///
    /// A stop between the two, or a withdrawal the store refuses, leaves the
    /// row of a shield failed and its record dispatched, so its bytes are sent
    /// again. The shielded scan confirms the row if they execute.
    ///
    /// The caller holds the lifecycle gate of the wallet's generation.
    async fn take_back(
        &self,
        wallet: &PlatformWallet,
        id: OperationId,
    ) -> Result<(), TakeBackError> {
        let record = match self.store.get(id) {
            Ok(Some(record)) => record,
            // Withdrawn already, as the withdrawal below would find.
            Ok(None) => return Ok(()),
            Err(error) => return Err(TakeBackError::Store(error)),
        };
        // Refused before anything is written: a rebroadcast that ran beside
        // the send may have delivered the bytes.
        record
            .check_withdraw()
            .map_err(|refused| TakeBackError::Store(OutboxStoreError::not_allowed(id, refused)))?;
        let context = HandlerContext {
            wallet,
            executed: None,
        };
        let _retracted = record
            .kind
            .retract(context, &record)
            .await
            .map_err(TakeBackError::NotRetracted)?;
        match self.store.withdraw(id) {
            Ok(()) | Err(OutboxStoreError::NotFound(_)) => Ok(()),
            Err(
                error @ (OutboxStoreError::NotAllowed { .. }
                | OutboxStoreError::Unreadable(_)
                | OutboxStoreError::Storage(_)),
            ) => Err(TakeBackError::Store(error)),
        }
    }

    /// Sign-and-send again for an operation that is already dispatched: store
    /// `signed` as its next attempt and send it.
    ///
    /// For example, a node may refuse the split form of an address top-up.
    /// [`PendingOperation::record_attempt`] checks that the signed attempts
    /// exclude each other before allowing a further dispatch.
    ///
    /// The exact bytes are stored, and marked as possibly sent, before the
    /// first dispatch. Unlike [`Self::send_recorded`], nothing here ever
    /// withdraws the record: an earlier attempt may have reached a node.
    /// When no dispatch of this attempt was sent it is noted as not sent and
    /// stays the operation's latest attempt, and the resume loop sends it.
    /// Once an earlier attempt is found to have failed and paid for it, no
    /// further dispatch is made, and one that was not sent by then leaves
    /// nothing to wait for.
    ///
    /// The attempt is recorded under the lock a resolver of the operation
    /// holds, so a resolution either closed the operation first, and the
    /// attempt is refused with nothing sent, or reads the record with the
    /// attempt in it.
    ///
    /// `once_recorded` is run once, when the attempt is durably recorded and
    /// nothing of it is sent yet: where an operation tells the host of what
    /// this attempt changed, as [`Reservation::on_dispatch_claimed`] does for
    /// the first one. The record outlives a stop, and its outcome settles what
    /// the host was told. Nor can the hook stop the send: the attempt is
    /// recorded, so it goes out also when the host did not take what it was
    /// told. For the same reason nothing that can fail comes before it: an
    /// attempt whose dispatch is then not noted is sent later. It is not run
    /// for an attempt that is not recorded. It runs under the
    /// record's resolving lock, the generation payment guard and the lock the
    /// engine changes its records under, so it must wait for none of them, and
    /// must not call the outbox.
    ///
    /// The attempt and what the host is told of it are one step beside
    /// [`Self::give_up`]: that writes what it leaves for both, or closes the
    /// operation first, and then the attempt is refused and the host told
    /// nothing.
    ///
    /// It takes the wallet's generation payment guard itself, as
    /// [`Self::send_recorded`] does. The caller must not hold it.
    #[allow(clippy::too_many_arguments)] // what is sent, how, and what the host is told
    pub(crate) async fn send_further_attempt(
        &self,
        sdk: &dash_sdk::Sdk,
        wallet: &PlatformWallet,
        id: OperationId,
        signed: &(impl BroadcastRequestForStateTransition + Sync),
        settings: Option<PutSettings>,
        once_recorded: impl FnOnce() + Send,
        version: &PlatformVersion,
    ) -> Result<Sent, FurtherAttemptError> {
        // In the order a resolver takes them: its lock, then the guard.
        let resolving = self.resolving_lock(id);
        let recording = resolving.lock().await;
        // Held across the generation check and every dispatch it allows.
        let _generation = wallet.core().generation_payment_guard().await;
        if !wallet.core().is_current_generation().await {
            return Err(FurtherAttemptError::WalletRemoved);
        }
        let record = self
            .store
            .get(id)
            .map_err(FurtherAttemptError::Store)?
            .ok_or(FurtherAttemptError::Store(OutboxStoreError::NotFound(id)))?;
        if record.wallet_id != wallet.wallet_id() {
            return Err(FurtherAttemptError::OtherWallet);
        }
        // A reservation is sent by `send_recorded`, which claims its first
        // dispatch; an attempt added here would be claimed in place of the
        // one that sender broadcasts.
        if record.state != OperationState::Dispatched {
            return Err(FurtherAttemptError::Store(OutboxStoreError::NotAllowed {
                id,
                action: "sending a further attempt of an operation that is not dispatched",
                state: record.state,
            }));
        }
        let submission = Submission::of(signed, version).map_err(|error| match error {
            NotSubmittable::Refused(error) => FurtherAttemptError::Refused(error),
            NotSubmittable::NotReplayable => FurtherAttemptError::NotReplayable,
        })?;
        let _sending = {
            // A rebroadcast reads the latest attempt and counts its send as
            // one step under this lock; the attempt list must not grow in
            // between, or the send of one attempt is counted on another.
            //
            // Lock order: the resolving lock, the generation guard, then this
            // one, and under it those of the store and of the host's storage,
            // which the hook takes. Nothing that holds one of the last two
            // calls the engine.
            let _changing = self.changing();
            self.store
                .record_attempt(id, submission.attempt(version))
                .map_err(FurtherAttemptError::Store)?;
            self.reached(Stage::BytesStored);
            once_recorded();
            // `None` while another further attempt is still being sent: its
            // own hold keeps rebroadcasts away for as long.
            self.sending_further.of(id).try_lock_owned().ok()
        };
        // From here the bytes may be on the network. The record is already
        // dispatched, which is what a restart needs; this says the same of
        // the attempt.
        self.store
            .note_delivery(id, DispatchState::MaybeSent)
            .map_err(FurtherAttemptError::Store)?;
        self.reached(Stage::DispatchClaimed);
        drop(recording);

        let TrackedBroadcast { delivery, refusal } = broadcast_stored_tracked(
            sdk,
            &submission.transition,
            &submission.raw,
            settings,
            || self.check_no_attempt_failed(id),
            version,
        )
        .await
        .or_else(|stop| match stop {
            DispatchStopped {
                error,
                may_have_been_delivered: false,
            } => {
                self.note_delivery(id, &submission.hash, DispatchState::NotYet);
                Err(FurtherAttemptError::Store(error))
            }
            DispatchStopped {
                error,
                may_have_been_delivered: true,
            } => Ok(
                BroadcastDelivery::MaybeDelivered(dash_sdk::Error::Generic(error.to_string()))
                    .into(),
            ),
        })?;
        match delivery {
            BroadcastDelivery::Admitted => {
                self.reached(Stage::Dispatched);
                self.note_delivery(id, &submission.hash, DispatchState::Admitted);
                Ok(Sent {
                    id,
                    hash: submission.hash,
                    delivery: SentDelivery::Admitted,
                    refusal: None,
                })
            }
            BroadcastDelivery::MaybeDelivered(error) => {
                self.reached(Stage::Dispatched);
                Ok(Sent {
                    id,
                    hash: submission.hash,
                    delivery: SentDelivery::MaybeDelivered(error),
                    refusal: self.refusal_as_reason(id, &submission.hash, refusal),
                })
            }
            BroadcastDelivery::NeverDelivered(never_sent) => {
                self.note_delivery(id, &submission.hash, DispatchState::NotYet);
                Err(FurtherAttemptError::NeverDelivered(never_sent))
            }
        }
    }

    /// Refuse a dispatch of the operation `id` once one of its attempts is
    /// known to have failed and paid for it. A resolver can find that while a
    /// send is under way.
    fn check_no_attempt_failed(&self, id: OperationId) -> Result<(), OutboxStoreError> {
        match self.store.get(id)? {
            Some(PendingOperation {
                state: state @ OperationState::AttemptFailedPaid { .. },
                ..
            }) => Err(OutboxStoreError::NotAllowed {
                id,
                action: "sending again after an attempt failed and was paid for",
                state,
            }),
            Some(_) | None => Ok(()),
        }
    }

    /// `refusal`, which the tracker gave as the reason a send of the attempt `hash` ended, when
    /// the record agrees that no other send of those bytes ran beside it.
    ///
    /// The tracker sees the dispatches of its own send only. A rebroadcast can run beside a
    /// send that is still under way, and a node it reached may hold the bytes: the refusal can
    /// then be its effect (the address nonce it used). A rebroadcast is counted on the record
    /// before its dispatch, so a record that counts none had none before the refusal came
    /// back. A record that counts one, whose attempt a node admitted, that was resolved
    /// meanwhile or that cannot be read gives no reason, and the caller waits for the result.
    fn refusal_as_reason(
        &self,
        id: OperationId,
        hash: &[u8; 32],
        refusal: Option<Box<ConsensusError>>,
    ) -> Option<Box<ConsensusError>> {
        let refusal = refusal?;
        let record = match self.store.get(id) {
            Ok(Some(record)) => record,
            // Purged with its wallet since.
            Ok(None) => return None,
            Err(error) => {
                tracing::warn!(operation = %id, %error,
                    "a pending operation could not be read to judge why its send ended; its \
                     result is waited for");
                return None;
            }
        };
        let sent_by_this_send_only = record.state == OperationState::Dispatched
            && record.rebroadcasts == 0
            && record.attempts.last().is_some_and(|latest| {
                latest.hash == *hash
                    && match latest.dispatch {
                        DispatchState::MaybeSent => true,
                        DispatchState::NotYet
                        | DispatchState::Admitted
                        | DispatchState::Refused => false,
                    }
            });
        sent_by_this_send_only.then_some(refusal)
    }

    /// Note what a node answered to the attempt `hash`. The record is already
    /// marked dispatched, which is what a restart needs; this only refines
    /// it.
    ///
    /// A store notes a delivery on the latest attempt. A send of an earlier
    /// one that ends after a further attempt was recorded says nothing of
    /// that one, so its note is dropped: the earlier attempt stays one that
    /// may have been sent.
    pub(crate) fn note_delivery(&self, id: OperationId, hash: &[u8; 32], dispatch: DispatchState) {
        let _changing = self.changing();
        let noted = self.store.get(id).and_then(|record| {
            let latest = record.as_ref().and_then(|record| record.attempts.last());
            if latest.is_some_and(|latest| latest.hash == *hash) {
                self.store.note_delivery(id, dispatch)
            } else {
                Ok(())
            }
        });
        if let Err(error) = noted {
            tracing::warn!(
                operation = %id,
                %error,
                "a pending operation's delivery could not be noted"
            );
        }
    }
}

/// Whether `bytes` decode to a transition that encodes to the same bytes:
/// what a later rebroadcast, which decodes the stored bytes, relies on.
fn decodes_back(bytes: &[u8]) -> bool {
    StateTransition::deserialize_from_bytes_trusted(bytes)
        .and_then(|transition| transition.serialize_to_bytes())
        .is_ok_and(|again| again == bytes)
}
