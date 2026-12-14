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

// The tests drive the engine through a scripted kind, which reads no
// evidence and never fails, so what only a real kind reads is unused there.
#![cfg_attr(
    test,
    allow(
        dead_code,
        reason = "the scripted test kind reads no evidence and never fails"
    )
)]

pub(crate) mod crash_point;
pub(crate) mod kind;
pub(crate) mod policy;
pub(crate) mod record;
pub(crate) mod resolve;
pub(crate) mod sqlite_store;
pub(crate) mod store;
#[cfg(test)]
mod tests;
pub(crate) mod view;

use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use dash_sdk::platform::transition::broadcast_request::checked_broadcast_request;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dashcore::Network;
use dpp::serialization::{PlatformDeserializableTrusted, PlatformSerializable};
use dpp::state_transition::StateTransition;
use dpp::util::hash::hash_single;

use self::crash_point::Stage;
use self::kind::{DurablyApplied, OperationKind};
use self::policy::ResumePolicy;
use self::record::{
    Attempt, DispatchState, Gate, IntentKey, NewOperation, OperationId, OperationState,
    OperationSummary, PendingOperation,
};
use self::sqlite_store::SqliteOutboxStore;
use self::store::{
    InMemoryOutboxStore, InsertOutcome, OutboxStore, OutboxStoreError, UnavailableOutboxStore,
};
use self::view::{PendingOperationInfo, PendingOperationStoreStatus};
use crate::broadcast_outcome::{
    broadcast_tracking_delivery_checked, BroadcastDelivery, DispatchStopped,
};
use crate::error::PlatformWalletError;
use crate::wallet::platform_wallet::WalletId;

/// The time, in seconds since the Unix epoch.
pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Where a wallet manager keeps the operations it sent and does not know the
/// outcome of.
///
/// [`Self::in_memory`] forgets them when the process ends.
/// [`Self::open_path`] keeps them in a file, so an operation interrupted by
/// a restart is still known after it.
pub struct PendingOperationStore(pub(crate) Arc<dyn OutboxStore>);

impl PendingOperationStore {
    /// A store that lives as long as the process.
    pub fn in_memory() -> Self {
        Self(Arc::new(InMemoryOutboxStore::new()))
    }

    /// Open, or create, the store in the SQLite file at `path`, for
    /// `network`.
    ///
    /// The file belongs to this store alone: it is not a host's database,
    /// and one live store has it open at a time. It holds signed transitions
    /// and no key material. Opening is refused while another store has the
    /// file open, for a file created for another network, and for a file a
    /// newer build wrote with a schema this one does not know.
    pub fn open_path(
        path: impl AsRef<Path>,
        network: Network,
    ) -> Result<Self, PendingOperationStoreError> {
        SqliteOutboxStore::open_path(path.as_ref(), network)
            .map(|store| Self(Arc::new(store)))
            .map_err(PendingOperationStoreError)
    }

    /// [`Self::open_path`], or, when the file does not open, a store that is
    /// unavailable for that reason ([`Self::unavailable`]).
    ///
    /// For a host that must still build its manager when this side file is
    /// damaged or held by another manager: the wallets load, sync and
    /// receive, and what needs the store is refused until a manager is built
    /// that opens the file. The manager reports which of the two it got
    /// ([`PendingOperationStoreStatus`]).
    pub fn open_path_or_unavailable(path: impl AsRef<Path>, network: Network) -> Self {
        Self::open_path(path, network).unwrap_or_else(|error| {
            tracing::error!(%error, "the pending operation store could not be opened");
            Self::unavailable(error.to_string())
        })
    }

    /// A store that keeps nothing and refuses everything, because of
    /// `reason`. Never a store in memory under another name: an operation
    /// that would be recorded is refused before it is signed.
    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self(Arc::new(UnavailableOutboxStore::new(reason.into())))
    }
}

/// Why a [`PendingOperationStore`] could not be opened.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct PendingOperationStoreError(OutboxStoreError);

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

/// A recorded operation of which nothing was dispatched yet.
///
/// Dropped before its dispatch is claimed (the signature failed, the caller
/// was cancelled), it withdraws its record, releasing the intent key and the
/// gates.
pub(crate) struct Reservation {
    store: Arc<dyn OutboxStore>,
    id: OperationId,
    /// Whether dropping still withdraws the record.
    withdraw_on_drop: bool,
}

impl Reservation {
    /// The id of the recorded operation.
    pub(crate) fn id(&self) -> OperationId {
        self.id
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
            // It stays recorded, holding its intent key, until the store is
            // next opened, which drops what was never dispatched.
            Err(error) => tracing::warn!(
                operation = %self.id,
                %error,
                "a pending operation that was never dispatched could not be withdrawn"
            ),
        }
    }
}

/// An operation whose bytes were handed to the network.
#[derive(Debug)]
pub(crate) struct Sent {
    /// The operation.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "its sender took the id at the reservation")
    )]
    pub(crate) id: OperationId,
    /// The hash of the bytes that were sent, the id the network knows the
    /// transition by.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "no sender waits by the hash yet")
    )]
    pub(crate) hash: [u8; 32],
    /// What the dispatches proved.
    pub(crate) delivery: SentDelivery,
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
    /// The wallet's records were purged before the first dispatch. Nothing
    /// was sent.
    #[error("the wallet was removed before the transition was sent")]
    WalletRemoved,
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
    /// The store failed between two dispatches, after one that may have
    /// delivered the transition. The record stays dispatched.
    #[error("the pending operation store failed after a dispatch: {0}")]
    StoreAfterDispatch(OutboxStoreError),
}

/// Told of each operation as it is closed.
pub(crate) type ClosedObserver = Arc<dyn Fn(&PendingOperationInfo) + Send + Sync>;

/// Called as a stage of an operation is reached.
#[cfg(test)]
pub(crate) type StageHook = Box<dyn Fn(Stage) + Send + Sync>;

/// The engine: one per wallet manager, over the manager's store.
pub(crate) struct Outbox {
    store: Arc<dyn OutboxStore>,
    /// Told of each operation as it is closed.
    observer: Option<ClosedObserver>,
    /// Called as a stage of an operation is reached: where a test takes a
    /// copy of the store's file, as a kill at that stage would leave it.
    #[cfg(test)]
    stage_hook: std::sync::Mutex<Option<StageHook>>,
}

impl Outbox {
    /// The engine over `store`.
    pub(crate) fn new(store: Arc<dyn OutboxStore>) -> Self {
        Self {
            store,
            observer: None,
            #[cfg(test)]
            stage_hook: std::sync::Mutex::new(None),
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
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Box::new(hook));
    }

    /// A stage of an operation is reached. A development build asked to stop
    /// at it stops here ([`crash_point`]).
    pub(crate) fn reached(&self, stage: Stage) {
        #[cfg(test)]
        if let Some(hook) = self
            .stage_hook
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
            .store
            .summaries(wallet_id)?
            .iter()
            .map(|summary| PendingOperationInfo::of(summary, &ResumePolicy::DEFAULT))
            .collect())
    }

    /// Give up on an open operation of the wallet: one that is dispatched,
    /// or one this build cannot read. It is closed without an outcome and
    /// holds nothing from here on; its bytes may have executed or may still
    /// execute.
    pub(crate) fn abandon(
        &self,
        wallet_id: WalletId,
        id: OperationId,
    ) -> Result<(), OutboxStoreError> {
        self.store.abandon(wallet_id, id, now())?;
        self.announce_closed(wallet_id, id);
        Ok(())
    }

    /// Close an operation whose outcome is durably in the wallet's state,
    /// and tell the observer, once: closing what is closed tells nobody.
    fn close(&self, id: OperationId) -> Result<(), OutboxStoreError> {
        let open = self.store.get(id)?.filter(PendingOperation::is_open);
        self.store.mark_applied(id, now())?;
        if let Some(record) = open {
            self.announce_closed(record.wallet_id, id);
        }
        Ok(())
    }

    /// Tell the observer of the closed operation `id`.
    fn announce_closed(&self, wallet_id: WalletId, id: OperationId) {
        let Some(observer) = &self.observer else {
            return;
        };
        let summary: Option<OperationSummary> = match self.store.summaries(wallet_id) {
            Ok(all) => all.into_iter().find(|summary| summary.id == id),
            Err(error) => {
                tracing::warn!(operation = %id, %error,
                    "a closed pending operation could not be read to announce it");
                None
            }
        };
        if let Some(summary) = summary {
            observer(&PendingOperationInfo::of(&summary, &ResumePolicy::DEFAULT));
        }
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
    pub(crate) fn reserve(
        &self,
        wallet_id: WalletId,
        kind: OperationKind,
        intent_key: IntentKey,
        gates: Vec<Gate>,
    ) -> Result<Reservation, ReserveError> {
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
                id,
                withdraw_on_drop: true,
            }),
            InsertOutcome::IntentHeld { by } => Err(ReserveError::InProgress { by }),
            InsertOutcome::GateHeld { gate, by } => Err(ReserveError::GateHeld { gate, by }),
        }
    }

    /// Refuse a spend from a resource an open operation of the wallet holds.
    pub(crate) fn ensure_gates_free(
        &self,
        wallet_id: WalletId,
        gates: &[Gate],
    ) -> Result<(), ReserveError> {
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
        let mut reservation = self
            .reserve(wallet_id, kind, intent_key, gates)
            .expect("reserved");
        let id = reservation.id();
        self.store
            .record_attempt(
                id,
                Attempt {
                    hash: hash_single(&bytes),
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

    /// Remove every record of the wallet. The caller holds the wallet's
    /// teardown gate, so none of its operations is being sent.
    pub(crate) fn purge_wallet(&self, wallet_id: WalletId) -> Result<usize, OutboxStoreError> {
        self.store.purge_wallet(wallet_id)
    }

    /// Send the signed transition of a reserved operation.
    ///
    /// Its exact bytes are stored before anything is dispatched, and the
    /// record is marked dispatched, durably, before the first dispatch. A
    /// store that cannot write either stops the send with nothing sent.
    pub(crate) async fn send_recorded(
        &self,
        sdk: &dash_sdk::Sdk,
        mut reservation: Reservation,
        state_transition: &StateTransition,
        settings: Option<PutSettings>,
    ) -> Result<Sent, SendError> {
        let id = reservation.id;
        let bytes = checked_broadcast_request(state_transition, sdk.version())
            .map_err(SendError::NeverSent)?
            .state_transition;
        if !decodes_back(&bytes) {
            return Err(SendError::NotReplayable);
        }
        let hash = hash_single(&bytes);
        let stored = |error| match error {
            OutboxStoreError::NotFound(_) => SendError::WalletRemoved,
            other => SendError::Store(other),
        };
        self.store
            .record_attempt(
                id,
                Attempt {
                    bytes,
                    hash,
                    protocol_version: sdk.version().protocol_version,
                    dispatch: DispatchState::NotYet,
                },
            )
            .map_err(stored)?;
        self.reached(Stage::BytesStored);

        let mut claimed = false;
        let delivery = broadcast_tracking_delivery_checked(sdk, state_transition, settings, || {
            if claimed {
                return Ok(());
            }
            self.store.claim_dispatch(id, now())?;
            claimed = true;
            self.reached(Stage::DispatchClaimed);
            Ok::<(), OutboxStoreError>(())
        })
        .await;
        // From the claim on the bytes may be on the network, and the record
        // is no longer the reservation's to withdraw.
        reservation.withdraw_on_drop = !claimed;
        if claimed && !matches!(delivery, Ok(BroadcastDelivery::NeverDelivered(_))) {
            self.reached(Stage::Dispatched);
        }

        match delivery {
            Ok(BroadcastDelivery::Admitted) => {
                self.note_delivery(id, DispatchState::Admitted);
                Ok(Sent {
                    id,
                    hash,
                    delivery: SentDelivery::Admitted,
                })
            }
            Ok(BroadcastDelivery::MaybeDelivered(error)) => {
                self.note_delivery(id, DispatchState::MaybeSent);
                Ok(Sent {
                    id,
                    hash,
                    delivery: SentDelivery::MaybeDelivered(error),
                })
            }
            Ok(BroadcastDelivery::NeverDelivered(never_sent)) => {
                if !claimed {
                    // The reservation withdraws the record as it drops.
                    return Err(SendError::NeverSent(never_sent));
                }
                match self.store.withdraw(id) {
                    Ok(()) | Err(OutboxStoreError::NotFound(_)) => {
                        Err(SendError::NeverSent(never_sent))
                    }
                    Err(store) => Err(SendError::NotWithdrawn { never_sent, store }),
                }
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

    /// Note what the dispatches proved. The record is already marked
    /// dispatched, which is what a restart needs; this only refines it.
    fn note_delivery(&self, id: OperationId, dispatch: DispatchState) {
        if let Err(error) = self.store.note_delivery(id, dispatch) {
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
