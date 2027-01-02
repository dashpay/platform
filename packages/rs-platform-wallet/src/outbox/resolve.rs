//! Finding out what became of a dispatched operation, and writing it to the
//! wallet's state.
//!
//! Only proved answers decide. A node's own word (pending, unknown, a commit
//! no block backs) and every error of the hash lookup are passed over, and
//! no node's answer to a rebroadcast decides an outcome: a node that refuses
//! the bytes it already executed answers the same as one that refuses bytes
//! that never ran. A node that admits them is noted on the attempt, and the
//! record's state stays as it was.

use std::time::Duration;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::error::ContextProviderError;
use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
use dash_sdk::platform::transition::broadcast_request::decode_submission;
use dash_sdk::platform::transition::outcome::{
    CannotExecuteReason, OutcomeEvidence, TransitionOutcome,
};
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;

use super::crash_point::Stage;
use super::kind::{ApplyError, Attribution, Evidence, HandlerContext};
use super::policy::ResumePolicy;
use super::record::{
    Attempt, CannotLandReason, DispatchState, LandedBy, OperationId, OperationState,
    PendingOperation, PAID_FAILURE_CODE_NOT_KNOWN,
};
use super::store::OutboxStoreError;
use super::{now, Outbox};
use crate::broadcast_outcome::{broadcast_stored_checked, BroadcastDelivery, DispatchStopped};
use crate::error::PlatformWalletError;
use crate::spv::platform_quorum_key_window;
use crate::wallet::PlatformWallet;

/// How long after it was recorded an operation whose inputs are consumed, and
/// whose handler cannot tell by what ([`Attribution::Unknown`] to consumed
/// gates, or [`Attribution::InputConsumed`]), is asked about again before it
/// is closed as [`OperationState::Unattributed`].
///
/// Until then it keeps its intent key: it may have executed, and closing it
/// would let the same payment be made twice and stop the reads that could
/// still prove it. The wait ends, because a network that does not serve the
/// lookup by hash would otherwise hold the key forever.
///
/// It is measured from when the operation was recorded, not from the first
/// look at it, so the first look at an old record may come after it. The wait
/// therefore ends only on a look that could have attributed the operation.
/// One that could not keeps the record open at any age: a lookup by hash
/// that failed for a reason that may pass ([`HashLookups::MayYetAnswer`]), or
/// a handler that read state from before the consuming block
/// ([`Attribution::ReadBehind`]). Nor does the look that is the first to find
/// the inputs consumed end it ([`ATTRIBUTION_RECHECK_GAP`]).
pub(crate) const ATTRIBUTION_WINDOW: Duration = Duration::from_secs(24 * 60 * 60);

/// How long after a look first found the inputs of an operation consumed,
/// with nothing to show by what, another look may close it as
/// [`OperationState::Unattributed`].
///
/// The bytes of an operation older than [`ATTRIBUTION_WINDOW`] can execute
/// only now: they are sent again whenever they are due. The node asked for
/// their hash may be behind the block, or not have indexed it yet, while
/// another proves the inputs consumed. Its answer is no failure, so nothing
/// tells it from the answer of a node that knows the whole chain. "On a later
/// look" is not enough: a request for the same operation looks at once,
/// whatever the resume loop's schedule says, and may ask the same node a
/// second later.
///
/// The engine notes the first such look in memory. A restart starts the gap
/// again, which only keeps the record open for longer.
pub(crate) const ATTRIBUTION_RECHECK_GAP: Duration = Duration::from_secs(10 * 60);

/// How old a record is when the quorum key of its block may be out of this
/// wallet's reach for good ([`block_key_is_gone`]).
///
/// The SPV client finds the keys of about five days of Core blocks
/// ([`platform_quorum_key_window`]). A day more, because Core blocks do not
/// come at an exact rate.
pub(crate) const QUORUM_KEY_RETENTION: Duration = Duration::from_secs(6 * 24 * 60 * 60);

/// The proved reads the resolver decides from. The production source is the
/// SDK; the engine's tests script one.
pub(crate) trait OutcomeSource {
    /// A proved block result for the exact transaction, even after witness pruning.
    async fn receipt(
        &self,
        raw: &RawStateTransition,
    ) -> Result<Option<VerifiedTransactionReceipt>, dash_sdk::Error>;

    /// What the transition's inputs show of it.
    async fn outcome(
        &self,
        transition: &StateTransition,
    ) -> Result<TransitionOutcome, dash_sdk::Error>;
}

impl OutcomeSource for dash_sdk::Sdk {
    async fn receipt(
        &self,
        raw: &RawStateTransition,
    ) -> Result<Option<VerifiedTransactionReceipt>, dash_sdk::Error> {
        self.verified_transition_receipt(raw, None).await
    }

    async fn outcome(
        &self,
        transition: &StateTransition,
    ) -> Result<TransitionOutcome, dash_sdk::Error> {
        self.state_transition_outcome(transition, OutcomeEvidence::default())
            .await
    }
}

/// The proof the result wait returned, in the process that sent the
/// operation.
#[derive(Clone, Copy)]
pub(crate) struct WaitProof<'a> {
    /// The proved result.
    pub(crate) result: &'a StateTransitionProofResult,
    /// The metadata of the proof.
    pub(crate) metadata: &'a ResponseMetadata,
    /// The verified block result of the attempt that was waited for, when the
    /// answer carried it: what [`OutcomeSource::receipt`] reads.
    pub(crate) receipt: Option<VerifiedTransactionReceipt>,
}

/// Where resolving an operation left it.
#[derive(Debug)]
pub(crate) enum Resolution {
    /// Its outcome is known and durably in the wallet's state. The record is
    /// closed, and its intent key and gates are free.
    Closed(OperationState),
    /// It has not executed and still may. The record stays dispatched.
    StillPossible,
    /// One of its attempts failed and paid for it, and another may still
    /// execute. The record stays open as
    /// [`OperationState::AttemptFailedPaid`]: nothing of it is sent any more,
    /// and a later resolution asks the same again.
    AttemptFailedPaid {
        /// The height of the block that holds the failed attempt, or of a
        /// later one.
        height: u64,
        /// The code of its error, or [`PAID_FAILURE_CODE_NOT_KNOWN`].
        code: u32,
    },
    /// Its inputs are consumed, so it can no longer execute, and nothing
    /// shows yet whether it did. The record stays open and keeps its
    /// intent key and gates, so a later resolution can still prove it; past
    /// [`ATTRIBUTION_WINDOW`], and [`ATTRIBUTION_RECHECK_GAP`] after the first
    /// look that found this, a look that could have attributed it, and did
    /// not, closes it as [`OperationState::Unattributed`].
    NotYetAttributed {
        /// The height by which its inputs were consumed.
        consumed_by_height: u64,
    },
    /// Its outcome is known and recorded, and is not in the wallet's state
    /// yet. The record stays open, and resolving it again applies it again.
    NotApplied {
        /// The outcome.
        outcome: OperationState,
        /// Why it was not applied.
        error: ApplyError,
    },
}

/// Why an operation could not be resolved. Its record has no outcome: it is
/// as it was, or notes the paid failure of one attempt
/// ([`OperationState::AttemptFailedPaid`]) found before a later read failed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ResolveError {
    /// The store holds no such operation.
    #[error("no pending operation {0}")]
    NotFound(OperationId),
    /// The operation belongs to another wallet.
    #[error("pending operation {0} belongs to another wallet")]
    OtherWallet(OperationId),
    /// Nothing of the operation was dispatched, so there is nothing to
    /// resolve; or, to a rebroadcast, its bytes are not sent any more.
    #[error("pending operation {0} is not dispatched")]
    NotDispatched(OperationId),
    /// The stored bytes do not decode to a transition.
    #[error("the stored bytes of pending operation {0} do not decode")]
    NotReplayable(OperationId),
    /// The wallet was removed, and its records go with it.
    #[error("the wallet of pending operation {0} was removed")]
    WalletRemoved(OperationId),
    /// A proved read failed.
    #[error(transparent)]
    Source(dash_sdk::Error),
    /// The operation's handler failed.
    #[error(transparent)]
    Handler(Box<PlatformWalletError>),
    /// The store failed.
    #[error(transparent)]
    Store(OutboxStoreError),
}

/// Why an operation was not given up on. Its record is as it was.
#[derive(Debug, thiserror::Error)]
pub(crate) enum GiveUpError {
    /// What giving up leaves in the wallet's state could not be written.
    #[error(transparent)]
    NotWritten(#[from] ApplyError),
    /// The record refused it, or the store failed.
    #[error(transparent)]
    Store(#[from] OutboxStoreError),
}

/// What the reads said of a dispatched operation.
enum Finding {
    /// One of its attempts executed, as its verified block result shows.
    Executed(VerifiedTransactionReceipt),
    /// Its outcome, which no block result shows.
    Outcome(OperationState),
    /// It may still execute.
    StillPossible,
    /// One attempt failed and paid for it, and another may still execute.
    AttemptFailedPaid(PaidFailure),
    /// Its inputs are consumed, and a later read may still show by what.
    NotYetAttributed { consumed_by_height: u64 },
}

/// What is proved of an attempt that failed and paid for it: its block
/// result, or what state shows of it
/// ([`Self::shown_by_state`]).
#[derive(Clone, Copy)]
struct PaidFailure {
    height: u64,
    code: u32,
}

impl PaidFailure {
    /// A failure that the operation's handler found by `by_height`, without
    /// the block that holds it.
    fn shown_by_state(by_height: u64) -> Self {
        Self {
            height: by_height,
            code: PAID_FAILURE_CODE_NOT_KNOWN,
        }
    }

    /// The failure as the outcome of the whole operation.
    fn outcome(self) -> OperationState {
        let Self { height, code } = self;
        OperationState::FailedPaid { height, code }
    }
}

/// What the lookups by hash showed of an operation's attempts.
enum Receipts {
    /// One of them executed.
    Executed(VerifiedTransactionReceipt),
    /// None of them is known to have executed.
    NoneExecuted {
        /// The paid failure an earlier look stored, or else the first one
        /// found.
        failed: Option<PaidFailure>,
        /// The hashes of the attempts with no block result.
        without_result: Vec<[u8; 32]>,
        /// Whether a later look may find a block result these lookups could
        /// not.
        lookups: HashLookups,
    },
}

/// Whether the lookups by hash of one look gave all the answer they can.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HashLookups {
    /// Each one answered, or failed in a way that asking again does not
    /// change ([`lookup_cannot_answer`], [`block_key_is_gone`]).
    Final,
    /// One of them failed for a reason that may pass (a node that timed out,
    /// a network whose version could not be confirmed): a later look may show
    /// an attempt in a block where this one could not.
    MayYetAnswer,
}

impl Outbox {
    /// Find out what became of the operation `id` of `wallet`, record it,
    /// and write it to the wallet's state.
    ///
    /// `wait` is the proof of the result wait, when the caller has one. The
    /// record is closed only once its outcome is durably in the wallet's
    /// state.
    ///
    /// It takes the wallet's generation payment guard itself. The caller
    /// must not hold it: a teardown queued between the two would wait for
    /// the caller's, and this one for the teardown.
    pub(crate) async fn resolve(
        &self,
        source: &impl OutcomeSource,
        wallet: &PlatformWallet,
        id: OperationId,
        wait: Option<WaitProof<'_>>,
    ) -> Result<Resolution, ResolveError> {
        // Taken before the record is read: a second resolver of the same
        // operation waits, then reads what the first one left.
        let resolving = self.resolving_lock(id);
        let _resolving = resolving.lock().await;
        let mut record = self.load(wallet, id)?;
        let context = HandlerContext {
            wallet,
            executed: None,
        };
        let mut executed = None;
        let outcome = match record.state {
            OperationState::Recorded => return Err(ResolveError::NotDispatched(id)),
            OperationState::Dispatched | OperationState::AttemptFailedPaid { .. } => {
                let outcome = match self.find(source, context, &mut record, wait).await? {
                    Finding::StillPossible => return Ok(Resolution::StillPossible),
                    Finding::AttemptFailedPaid(PaidFailure { height, code }) => {
                        return Ok(Resolution::AttemptFailedPaid { height, code })
                    }
                    Finding::NotYetAttributed { consumed_by_height } => {
                        return Ok(Resolution::NotYetAttributed { consumed_by_height })
                    }
                    Finding::Executed(receipt) => {
                        executed = Some(receipt);
                        OperationState::Landed {
                            height: receipt.block_height,
                            by: LandedBy::Hash,
                        }
                    }
                    Finding::Outcome(outcome) => outcome,
                };
                self.store()
                    .set_outcome(id, outcome)
                    .map_err(ResolveError::Store)?;
                self.reached(Stage::OutcomeKnown);
                // The handler sees the record as a later resolve reads it.
                record.state = outcome;
                outcome
            }
            outcome @ (OperationState::Landed { .. }
            | OperationState::FailedPaid { .. }
            | OperationState::CannotLand { .. }
            | OperationState::Unattributed { .. }
            | OperationState::Abandoned) => outcome,
        };
        // Applied, or given up on: nothing is written for it any more.
        if record.applied || !record.is_open() {
            return Ok(Resolution::Closed(outcome));
        }
        if executed.is_none()
            && matches!(outcome, OperationState::Landed { .. })
            && record.kind.wants_executed_receipt()
        {
            executed = Self::executed_receipt(source, &record).await;
        }

        // Held across the generation check and the write it allows, so a
        // teardown cannot complete in between.
        let generation = wallet.core().generation_payment_guard().await;
        if !wallet.core().is_current_generation().await {
            return Ok(Resolution::NotApplied {
                outcome,
                error: ApplyError::WalletRemoved,
            });
        }
        let context = HandlerContext { wallet, executed };
        match record
            .kind
            .apply(context, &record, &outcome, &generation)
            .await
        {
            Ok(_durably_applied) => {
                self.reached(Stage::Applied);
                self.close(id).map_err(ResolveError::Store)?;
                Ok(Resolution::Closed(outcome))
            }
            Err(error) => Ok(Resolution::NotApplied { outcome, error }),
        }
    }

    /// Give up on a dispatched operation ([`Self::abandon_written`]) once what
    /// that leaves in the wallet's state is written, as every outcome is before
    /// its record is closed: nothing would write it afterwards, so a stop in
    /// between would leave the activity row of a shield pending for good.
    ///
    /// A call that resumes the operation can record a further attempt while
    /// that is written, and tell the host of it. The operation is then not
    /// closed yet: what giving up leaves is written once more, for that attempt
    /// too. It waits neither for that call nor for a resolver, which can take as
    /// long as the network does.
    ///
    /// An operation this build cannot read tells nothing to write.
    pub(crate) async fn give_up(
        &self,
        wallet: &PlatformWallet,
        id: OperationId,
    ) -> Result<(), GiveUpError> {
        loop {
            let written = self.write_given_up(wallet, id).await?;
            if self.abandon_written(wallet.wallet_id(), id, written)? {
                return Ok(());
            }
        }
    }

    /// Write what giving up on the operation `id` leaves in the wallet's state.
    /// Returns how many attempts the record had, or `None` for one that is not
    /// there to be read, or not the wallet's.
    async fn write_given_up(
        &self,
        wallet: &PlatformWallet,
        id: OperationId,
    ) -> Result<Option<usize>, GiveUpError> {
        let mut record = {
            // A sender records an attempt and tells the host of it as one step
            // under this lock. Read in between, the record would already show
            // the attempt, and the host would be told of it only after what is
            // written here, which would leave its activity row pending.
            let _changing = self.changing();
            match self.store().get(id) {
                Ok(Some(record)) if record.wallet_id == wallet.wallet_id() => record,
                Ok(_) | Err(OutboxStoreError::Unreadable(_)) => return Ok(None),
                Err(error) => return Err(error.into()),
            }
        };
        record
            .abandon(now())
            .map_err(|refused| OutboxStoreError::not_allowed(id, refused))?;
        let generation = wallet.core().generation_payment_guard().await;
        if !wallet.core().is_current_generation().await {
            return Err(ApplyError::WalletRemoved.into());
        }
        record
            .kind
            .apply(
                HandlerContext {
                    wallet,
                    executed: None,
                },
                &record,
                &record.state,
                &generation,
            )
            .await?;
        Ok(Some(record.attempts.len()))
    }

    /// Send the stored bytes of a dispatched operation once more, when
    /// `policy` says they are due at `now`; `None` when they are not, and
    /// while a further attempt is being sent ([`Self::is_sending_further`]).
    ///
    /// Whether they are due is read from the record in the same step that
    /// counts the send, so two callers that both found the operation due
    /// send its bytes once between them, and the send limit holds.
    pub(crate) async fn rebroadcast_if_due(
        &self,
        sdk: &dash_sdk::Sdk,
        wallet: &PlatformWallet,
        id: OperationId,
        policy: &ResumePolicy,
        now: u64,
    ) -> Result<Option<BroadcastDelivery>, ResolveError> {
        self.rebroadcast(sdk, wallet, id, |record| {
            policy.rebroadcast_due(record.rebroadcasts, record.last_attempt_at, now)
        })
        .await
    }

    /// Send the stored bytes of a dispatched operation once more, whenever
    /// they were last sent.
    #[cfg(test)]
    pub(crate) async fn rebroadcast_once(
        &self,
        sdk: &dash_sdk::Sdk,
        wallet: &PlatformWallet,
        id: OperationId,
    ) -> Result<BroadcastDelivery, ResolveError> {
        self.rebroadcast(sdk, wallet, id, |_| true)
            .await?
            .ok_or(ResolveError::NotDispatched(id))
    }

    /// Send the stored bytes of a dispatched operation once more, if `due`
    /// says so of the record as it stands. One of which an attempt failed
    /// and was paid for is not sent again, and a send that is under way when
    /// that is found stops before its next dispatch.
    ///
    /// The network executes the same bytes at most once, so this is always
    /// safe. Whatever the node answers, the record's state stays as it was:
    /// only [`Self::resolve`] decides an outcome. A node that admits the
    /// bytes is noted on the attempt ([`DispatchState::Admitted`]), which
    /// decides nothing either: it tells whoever reads the record that the
    /// operation is expected to execute.
    async fn rebroadcast(
        &self,
        sdk: &dash_sdk::Sdk,
        wallet: &PlatformWallet,
        id: OperationId,
        due: impl FnOnce(&PendingOperation) -> bool,
    ) -> Result<Option<BroadcastDelivery>, ResolveError> {
        // Held until the dispatch is over, so the wallet's removal, which
        // purges the record, waits for it. The caller must not hold it.
        let _generation = wallet.core().generation_payment_guard().await;
        if !wallet.core().is_current_generation().await {
            return Err(ResolveError::WalletRemoved(id));
        }
        let (raw, transition, version) = {
            // Read, judged and counted as one step of this engine.
            let _changing = self.changing();
            let record = self.load(wallet, id)?;
            if record.state != OperationState::Dispatched {
                return Err(ResolveError::NotDispatched(id));
            }
            if self.is_sending_further(id) || !due(&record) {
                return Ok(None);
            }
            let stored = latest_transition(&record)?;
            // Noted before the dispatch: from here the first send, should it
            // still be running and end with nothing sent, cannot withdraw the
            // record. A record withdrawn first is not found, and nothing is
            // sent.
            self.store()
                .note_rebroadcast(id, now())
                .map_err(|error| match error {
                    OutboxStoreError::NotFound(id) => ResolveError::NotFound(id),
                    other @ (OutboxStoreError::NotAllowed { .. }
                    | OutboxStoreError::Unreadable(_)
                    | OutboxStoreError::Storage(_)) => ResolveError::Store(other),
                })?;
            stored
        };
        let check = || self.check_no_attempt_failed(id);
        let delivery = broadcast_stored_checked(sdk, &transition, &raw, None, check, version)
            .await
            .map_err(|DispatchStopped { error, .. }| match error {
                OutboxStoreError::NotAllowed { .. } => ResolveError::NotDispatched(id),
                other @ (OutboxStoreError::NotFound(_)
                | OutboxStoreError::Unreadable(_)
                | OutboxStoreError::Storage(_)) => ResolveError::Store(other),
            })?;
        match delivery {
            // As the first send notes it: the attempt is no longer one that
            // no node admitted. A record that was resolved, or given up on,
            // while the bytes were sent refuses the note, which is no error
            // of the send.
            BroadcastDelivery::Admitted => {
                self.note_delivery(id, &raw.id(), DispatchState::Admitted)
            }
            // Nothing to add: the attempt was marked as possibly sent before
            // the dispatch.
            BroadcastDelivery::MaybeDelivered(_) | BroadcastDelivery::NeverDelivered(_) => {}
        }
        Ok(Some(delivery))
    }

    fn load(
        &self,
        wallet: &PlatformWallet,
        id: OperationId,
    ) -> Result<PendingOperation, ResolveError> {
        let record = self
            .store()
            .get(id)
            .map_err(ResolveError::Store)?
            .ok_or(ResolveError::NotFound(id))?;
        if record.wallet_id != wallet.wallet_id() {
            return Err(ResolveError::OtherWallet(id));
        }
        Ok(record)
    }

    /// What the proved reads say of an operation that was dispatched.
    ///
    /// An attempt that executed decides the operation, whatever became of
    /// the others: a paid failure can take only part of what the attempts
    /// share (an asset lock after a failed identity create), so another
    /// attempt can have executed after it. For the same reason a paid
    /// failure is the operation's outcome only when no other attempt can
    /// execute: there is none, every one that was sent failed so, or the
    /// failure used up what they all spend. Until then the operation is
    /// judged by the other reads.
    async fn find(
        &self,
        source: &impl OutcomeSource,
        context: HandlerContext<'_>,
        record: &mut PendingOperation,
        wait: Option<WaitProof<'_>>,
    ) -> Result<Finding, ResolveError> {
        if let Some(WaitProof {
            result,
            metadata,
            receipt,
        }) = wait
        {
            // Proved already: a lookup that no node answers now must not
            // leave it unconfirmed.
            if let Some(receipt) = receipt.filter(|receipt| !receipt.proved_included_paid()) {
                return Ok(Finding::Executed(receipt));
            }
            match Self::attribute(context, record, Evidence::WaitProof { result, metadata }).await?
            {
                Attribution::Landed { height } => {
                    return Ok(Finding::Outcome(OperationState::Landed {
                        height,
                        by: LandedBy::Handler,
                    }))
                }
                // The proof shows state, not that these inputs are consumed:
                // the reads below decide.
                Attribution::NotLanded
                | Attribution::Unknown
                | Attribution::InputConsumed { .. }
                | Attribution::ReadBehind
                | Attribution::FailedPaid { .. }
                | Attribution::AttemptFailedPaid { .. } => {}
            }
        }

        let (failed, without_result, lookups) =
            match self.receipts(source, context.wallet, record).await? {
                Receipts::Executed(receipt) => return Ok(Finding::Executed(receipt)),
                Receipts::NoneExecuted {
                    failed,
                    without_result,
                    lookups,
                } => (failed, without_result, lookups),
            };
        let Some(failure) = failed else {
            let found = self.judge(source, context, record, lookups).await?;
            return self.note_failure_shown_by_state(record, found);
        };
        // An attempt that was handed to no node (the process stopped before
        // its first dispatch) is in no block, and the stored failure keeps it
        // from being sent.
        let another_may_execute = record.outlives_paid_failure()
            && record.attempts.iter().any(|attempt| {
                attempt.dispatch != DispatchState::NotYet && without_result.contains(&attempt.hash)
            });
        if !another_may_execute {
            return Ok(Finding::Outcome(failure.outcome()));
        }
        Ok(match self.judge(source, context, record, lookups).await? {
            // No attempt executed and none can: what is known of the
            // operation is the failure it paid for, with the code its block
            // gives.
            Finding::Outcome(
                OperationState::CannotLand { .. } | OperationState::FailedPaid { .. },
            ) => Finding::Outcome(failure.outcome()),
            // The failure kept is the one that is stored, or whose block
            // result was just read: state shows no more of it.
            Finding::StillPossible | Finding::AttemptFailedPaid(_) => {
                Finding::AttemptFailedPaid(failure)
            }
            found @ (Finding::Executed(_)
            | Finding::Outcome(_)
            | Finding::NotYetAttributed { .. }) => found,
        })
    }

    /// Ask the kind of `record` whether `evidence` shows its own outcome.
    async fn attribute(
        context: HandlerContext<'_>,
        record: &PendingOperation,
        evidence: Evidence<'_>,
    ) -> Result<Attribution, ResolveError> {
        record
            .kind
            .attribute(context, record, evidence)
            .await
            .map_err(|error| ResolveError::Handler(Box::new(error)))
    }

    /// Look up the block result of every attempt of `record`, by its hash: any
    /// of them may be the one in a block. The first one found to have executed
    /// ends the search, and the first paid failure is stored as it is found.
    async fn receipts(
        &self,
        source: &impl OutcomeSource,
        wallet: &PlatformWallet,
        record: &mut PendingOperation,
    ) -> Result<Receipts, ResolveError> {
        // The failure an earlier look stored is the one reported, and it
        // stands though its lookup gives no answer now. One stored without
        // its code gives way to the first that a block result shows.
        let mut failed = match record.state {
            OperationState::AttemptFailedPaid { height, code } => {
                Some(PaidFailure { height, code })
            }
            OperationState::Recorded
            | OperationState::Dispatched
            | OperationState::Landed { .. }
            | OperationState::FailedPaid { .. }
            | OperationState::CannotLand { .. }
            | OperationState::Unattributed { .. }
            | OperationState::Abandoned => None,
        };
        let mut without_result = Vec::new();
        let mut lookups = HashLookups::Final;
        for attempt in record.attempts.clone() {
            let raw = looked_up_by_hash(&attempt).ok_or(ResolveError::NotReplayable(record.id))?;
            match source.receipt(&raw).await {
                Ok(Some(receipt)) if receipt.proved_included_paid() => {
                    if failed.is_none_or(|stored| stored.code == PAID_FAILURE_CODE_NOT_KNOWN) {
                        let failure = PaidFailure {
                            height: receipt.block_height,
                            code: receipt.code,
                        };
                        self.note_paid_failure(record, failure)?;
                        failed = Some(failure);
                    }
                }
                Ok(Some(receipt)) => return Ok(Receipts::Executed(receipt)),
                Ok(None) => without_result.push(attempt.hash),
                // A network that does not serve the lookup yet, a block whose
                // proof this wallet can no longer verify, or a node that did
                // not answer: the inputs still decide. The first two are all
                // the answer there is.
                Err(error) => {
                    without_result.push(attempt.hash);
                    if !lookup_cannot_answer(&error)
                        && !block_key_is_gone(wallet, record, &error).await
                    {
                        lookups = HashLookups::MayYetAnswer;
                    }
                    tracing::debug!(
                        operation = %record.id,
                        %error,
                        "the status lookup by hash gave no answer"
                    );
                }
            }
        }
        Ok(Receipts::NoneExecuted {
            failed,
            without_result,
            lookups,
        })
    }

    /// The block result of the attempt of `record` that executed, looked up
    /// once more: what showed that it executed was its effect in proved state,
    /// or an earlier look. `None` when no lookup gives one; nothing waits for
    /// it.
    async fn executed_receipt(
        source: &impl OutcomeSource,
        record: &PendingOperation,
    ) -> Option<VerifiedTransactionReceipt> {
        for raw in record.attempts.iter().filter_map(looked_up_by_hash) {
            match source.receipt(&raw).await {
                Ok(receipt) => {
                    let executed = receipt.filter(|receipt| !receipt.proved_included_paid());
                    if executed.is_some() {
                        return executed;
                    }
                }
                Err(error) => tracing::debug!(
                    operation = %record.id,
                    %error,
                    "the block result of an executed operation could not be looked up"
                ),
            }
        }
        None
    }

    /// `found`, which the reads of state gave for `record`, with a paid
    /// failure of an attempt in it stored as one a block result shows is
    /// ([`Self::note_paid_failure`]).
    fn note_failure_shown_by_state(
        &self,
        record: &mut PendingOperation,
        found: Finding,
    ) -> Result<Finding, ResolveError> {
        let sent = |record: &PendingOperation| {
            let attempts = record.attempts.iter();
            attempts
                .filter(|attempt| attempt.dispatch != DispatchState::NotYet)
                .count()
        };
        match found {
            Finding::AttemptFailedPaid(failure) if record.outlives_paid_failure() => {
                self.note_paid_failure(record, failure)?;
                Ok(Finding::AttemptFailedPaid(failure))
            }
            // Nothing is left for another attempt to spend.
            Finding::AttemptFailedPaid(failure) => Ok(Finding::Outcome(failure.outcome())),
            // Every attempt that was sent failed. One that was handed to no
            // node could be sent until the failure is stored: judged by the
            // record as it is then.
            Finding::Outcome(OperationState::FailedPaid { height, code })
                if sent(record) < record.attempts.len() =>
            {
                let failure = PaidFailure { height, code };
                let judged = sent(record);
                self.note_paid_failure(record, failure)?;
                Ok(if sent(record) == judged {
                    Finding::Outcome(failure.outcome())
                } else {
                    Finding::AttemptFailedPaid(failure)
                })
            }
            found @ (Finding::Executed(_)
            | Finding::Outcome(_)
            | Finding::StillPossible
            | Finding::NotYetAttributed { .. }) => Ok(found),
        }
    }

    /// Store that an attempt of `record` failed and paid for it, when another
    /// may still execute after it.
    ///
    /// Before anything else is read: neither a read that fails nor a process
    /// that stops may leave the other attempt to be sent again, and to pay
    /// again.
    fn note_paid_failure(
        &self,
        record: &mut PendingOperation,
        PaidFailure { height, code }: PaidFailure,
    ) -> Result<(), ResolveError> {
        if !record.outlives_paid_failure() {
            return Ok(());
        }
        let id = record.id;
        let noted = OperationState::AttemptFailedPaid { height, code };
        self.store()
            .set_outcome(id, noted)
            .map_err(ResolveError::Store)?;
        record.state = noted;
        // A rebroadcast may have marked an attempt as sent since the record
        // was read. From here none can.
        record.attempts = self
            .store()
            .get(id)
            .map_err(ResolveError::Store)?
            .ok_or(ResolveError::NotFound(id))?
            .attempts;
        Ok(())
    }

    /// What the inputs of the operation, and its handler, show of it when no
    /// attempt is known to have executed. `lookups` says whether the lookups
    /// by hash that found none could have.
    async fn judge(
        &self,
        source: &impl OutcomeSource,
        context: HandlerContext<'_>,
        record: &PendingOperation,
        lookups: HashLookups,
    ) -> Result<Finding, ResolveError> {
        let (_, transition, _) = latest_transition(record)?;
        let outcome = match source.outcome(&transition).await {
            Ok(TransitionOutcome::CannotExecute(reason)) => OperationState::CannotLand {
                reason: match reason {
                    CannotExecuteReason::AnchorExpired => CannotLandReason::AnchorExpired,
                    CannotExecuteReason::InputUsed => CannotLandReason::InputUsed,
                },
            },
            Ok(TransitionOutcome::StillPossible { .. }) => return Ok(Finding::StillPossible),
            Ok(TransitionOutcome::ExecutedOrSuperseded { consumed_by_height }) => {
                match Self::attribute(
                    context,
                    record,
                    Evidence::GatesConsumed { consumed_by_height },
                )
                .await?
                {
                    Attribution::Landed { height } => OperationState::Landed {
                        height,
                        by: LandedBy::Handler,
                    },
                    Attribution::NotLanded => OperationState::CannotLand {
                        reason: CannotLandReason::EffectAbsent,
                    },
                    Attribution::FailedPaid { by_height } => {
                        PaidFailure::shown_by_state(by_height).outcome()
                    }
                    // The engine's own read already gave the height. Consumed
                    // inputs leave no attempt that may still execute, and a
                    // failure of one does not show what consumed them.
                    Attribution::Unknown
                    | Attribution::InputConsumed { .. }
                    | Attribution::AttemptFailedPaid { .. } => {
                        return Ok(self.consumed_unattributed(record, consumed_by_height, lookups))
                    }
                    // The handler looked at state from before the block that
                    // consumed the inputs: not a look the wait may end on.
                    Attribution::ReadBehind => {
                        return Ok(Finding::NotYetAttributed { consumed_by_height })
                    }
                }
            }
            // No generic read judges this transition (an asset lock funds
            // it, say): only its handler can.
            Err(dash_sdk::Error::InvalidRequest(_)) => {
                match Self::attribute(context, record, Evidence::NoGenericAnswer).await? {
                    Attribution::Landed { height } => OperationState::Landed {
                        height,
                        by: LandedBy::Handler,
                    },
                    Attribution::NotLanded => OperationState::CannotLand {
                        reason: CannotLandReason::EffectAbsent,
                    },
                    Attribution::FailedPaid { by_height } => {
                        PaidFailure::shown_by_state(by_height).outcome()
                    }
                    Attribution::AttemptFailedPaid { by_height } => {
                        return Ok(Finding::AttemptFailedPaid(PaidFailure::shown_by_state(
                            by_height,
                        )))
                    }
                    // Nothing shows the input consumed, and a read that was
                    // behind shows as little as one that could not tell.
                    Attribution::Unknown | Attribution::ReadBehind => {
                        return Ok(Finding::StillPossible)
                    }
                    // The handler read the input itself and found it
                    // consumed: as when the engine's own read finds it so
                    // and the handler cannot tell by what.
                    Attribution::InputConsumed { by_height } => {
                        return Ok(self.consumed_unattributed(record, by_height, lookups))
                    }
                }
            }
            Err(error) => return Err(ResolveError::Source(error)),
        };
        Ok(Finding::Outcome(outcome))
    }

    /// What is found of an operation whose inputs are consumed with nothing
    /// to show by what: asked about again while [`ATTRIBUTION_WINDOW`] lasts,
    /// then closed as [`OperationState::Unattributed`].
    ///
    /// It is closed only by a look whose lookups by hash gave all the answer
    /// they can, and not before [`ATTRIBUTION_RECHECK_GAP`] has passed since
    /// the first look that found this. The record may be older than the
    /// window the first time it is looked at (a process that stopped after
    /// sending and starts a day later), and a lookup that timed out, or was
    /// answered by a node behind the block, then says nothing of whether an
    /// attempt is in a block: closing on it would free the intent key of an
    /// operation that may have executed, and the same request could pay
    /// again.
    fn consumed_unattributed(
        &self,
        record: &PendingOperation,
        consumed_by_height: u64,
        lookups: HashLookups,
    ) -> Finding {
        let at = now();
        let first_found = self.note_found_consumed(record.id, at);
        let wait_is_over = at.saturating_sub(record.created_at) >= ATTRIBUTION_WINDOW.as_secs()
            && at.saturating_sub(first_found) >= ATTRIBUTION_RECHECK_GAP.as_secs();
        match lookups {
            HashLookups::Final if wait_is_over => {
                Finding::Outcome(OperationState::Unattributed { consumed_by_height })
            }
            HashLookups::Final | HashLookups::MayYetAnswer => {
                Finding::NotYetAttributed { consumed_by_height }
            }
        }
    }
}

/// Whether a lookup by hash failed in a way that asking again does not
/// change, so that the failure is all the answer the lookup gives.
///
/// The network does not serve the lookup: the SDK refused it from the
/// network's verified protocol version, not because that version could not
/// be learned. Or this SDK does not verify proofs, and is refused every
/// proved read. Every other failure may pass (a node that timed out or
/// answered what does not verify, no node reachable), and so does an error
/// the SDK gains later: taking one for final is what lets a record close with
/// its outcome unread.
fn lookup_cannot_answer(error: &dash_sdk::Error) -> bool {
    match error {
        dash_sdk::Error::ProtocolVersionNotActive { .. } => {
            !error.is_transient_protocol_version_refusal()
        }
        dash_sdk::Error::Config(_) => true,
        _ => false,
    }
}

/// Whether `error`, which a lookup by hash for `record` failed with, says that
/// no later look can verify the block either: the key of the quorum that
/// signed it is older than any this wallet still finds.
///
/// A node named a block for the attempt, so the operation may well have
/// executed. Without the key nothing proves it, and without this rule its
/// record would stay open, and hold its intent key, for as long as nodes name
/// that block.
///
/// The Core height in the error is the node's word, because the key is looked
/// up before anything of the answer is verified. So the age of the record
/// comes first: no block of the operation is older than its record, so for a
/// younger record the wallet may still find the key, whatever height the node
/// names. Then the height must be below all the keys the SPV client keeps, by
/// a list it holds for current. Above them, or while the client syncs, the key
/// may still come.
///
/// Only the typed error counts. A trusted source reports a key it does not
/// have without the height, so a wallet that verifies with one alone keeps
/// asking. A wallet that verifies with the SPV client and falls back to the
/// trusted service gets the typed error also when that service did not answer.
/// Asking the service again would not help: it lists the active quorums and
/// the set just before them, about one active window of the five this key is
/// older than.
async fn block_key_is_gone(
    wallet: &PlatformWallet,
    record: &PendingOperation,
    error: &dash_sdk::Error,
) -> bool {
    let Some(core_height) = core_height_without_key(error) else {
        return false;
    };
    if now().saturating_sub(record.created_at) < QUORUM_KEY_RETENTION.as_secs() {
        return false;
    }
    let newest_list = wallet
        .core()
        .broadcaster
        .current_masternode_list_height()
        .await;
    newest_list.is_some_and(|newest| {
        core_height.saturating_add(platform_quorum_key_window(wallet.network())) < newest
    })
}

/// The Core height a block answer named, when it could not be verified because
/// the SPV client holds no masternode list that covers the height.
fn core_height_without_key(error: &dash_sdk::Error) -> Option<u32> {
    match error {
        dash_sdk::Error::ContextProviderError(ContextProviderError::QuorumHistoryNotCovered(
            height,
        )) => Some(*height),
        dash_sdk::Error::NoAvailableAddressesToRetry(last) => core_height_without_key(last),
        _ => None,
    }
}

/// The transaction the block result of `attempt` is looked up by; `None` when
/// the stored bytes are not those of its hash.
///
/// A block may contain split transactions, including ones whose witnesses have
/// been pruned, so the transaction leaf is matched directly.
fn looked_up_by_hash(attempt: &Attempt) -> Option<RawStateTransition> {
    let raw = RawStateTransition {
        transaction: attempt.bytes.clone(),
        witness: None,
    };
    (raw.id() == attempt.hash).then_some(raw)
}

/// The operation's latest attempt, from its stored bytes: the pair that is sent, the transition
/// to read, and the version both were signed at.
pub(crate) fn latest_transition(
    record: &PendingOperation,
) -> Result<
    (
        RawStateTransition,
        StateTransition,
        &'static PlatformVersion,
    ),
    ResolveError,
> {
    let invalid = || ResolveError::NotReplayable(record.id);
    let attempt = record.attempts.last().ok_or_else(invalid)?;
    let raw = RawStateTransition {
        transaction: attempt.bytes.clone(),
        witness: attempt.witness.clone(),
    };
    if raw.id() != attempt.hash {
        return Err(invalid());
    }
    let version = PlatformVersion::get(attempt.protocol_version).map_err(|_| invalid())?;
    let transition = decode_submission(&raw, version).map_err(|_| invalid())?;
    Ok((raw, transition.into_transition(), version))
}
