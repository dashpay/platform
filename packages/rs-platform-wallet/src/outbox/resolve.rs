//! Finding out what became of a dispatched operation, and writing it to the
//! wallet's state.
//!
//! Only proved answers decide. A node's own word (pending, unknown, a commit
//! no block backs) and every error of the hash lookup are passed over, and
//! no node's answer to a rebroadcast changes a record: a node that refuses
//! the bytes it already executed answers the same as one that refuses bytes
//! that never ran.

use std::time::Duration;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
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
use super::record::{CannotLandReason, LandedBy, OperationId, OperationState, PendingOperation};
use super::store::OutboxStoreError;
use super::{now, Outbox};
use crate::broadcast_outcome::{broadcast_stored_checked, BroadcastDelivery};
use crate::error::PlatformWalletError;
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
pub(crate) const ATTRIBUTION_WINDOW: Duration = Duration::from_secs(24 * 60 * 60);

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
}

/// Where resolving an operation left it.
#[derive(Debug)]
pub(crate) enum Resolution {
    /// Its outcome is known and durably in the wallet's state. The record is
    /// closed, and its intent key and gates are free.
    Closed(OperationState),
    /// It has not executed and still may. The record stays dispatched.
    StillPossible,
    /// Its inputs are consumed, so it can no longer execute, and nothing
    /// shows yet whether it did. The record stays dispatched and keeps its
    /// intent key and gates, so a later resolution can still prove it; past
    /// [`ATTRIBUTION_WINDOW`] it is closed as
    /// [`OperationState::Unattributed`].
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

/// Why an operation could not be resolved. Its record is unchanged.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ResolveError {
    /// The store holds no such operation.
    #[error("no pending operation {0}")]
    NotFound(OperationId),
    /// The operation belongs to another wallet.
    #[error("pending operation {0} belongs to another wallet")]
    OtherWallet(OperationId),
    /// Nothing of the operation was dispatched, so there is nothing to
    /// resolve.
    #[error("pending operation {0} was never dispatched")]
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

/// What the reads said of a dispatched operation.
enum Finding {
    /// Its outcome.
    Outcome(OperationState),
    /// It may still execute.
    StillPossible,
    /// Its inputs are consumed, and a later read may still show by what.
    NotYetAttributed { consumed_by_height: u64 },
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
        let context = HandlerContext { wallet };
        let outcome = match record.state {
            OperationState::Recorded => return Err(ResolveError::NotDispatched(id)),
            OperationState::Dispatched => match self.find(source, context, &record, wait).await? {
                Finding::StillPossible => return Ok(Resolution::StillPossible),
                Finding::NotYetAttributed { consumed_by_height } => {
                    return Ok(Resolution::NotYetAttributed { consumed_by_height })
                }
                Finding::Outcome(outcome) => {
                    self.store()
                        .set_outcome(id, outcome)
                        .map_err(ResolveError::Store)?;
                    self.reached(Stage::OutcomeKnown);
                    // The handler sees the record as a later resolve reads it.
                    record.state = outcome;
                    outcome
                }
            },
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

        // Held across the generation check and the write it allows, so a
        // teardown cannot complete in between.
        let generation = wallet.core().generation_payment_guard().await;
        if !wallet.core().is_current_generation().await {
            return Ok(Resolution::NotApplied {
                outcome,
                error: ApplyError::WalletRemoved,
            });
        }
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

    /// Send the stored bytes of a dispatched operation once more, when
    /// `policy` says they are due at `now`; `None` when they are not.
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
    /// says so of the record as it stands.
    ///
    /// The network executes the same bytes at most once, so this is always
    /// safe. Whatever the node answers, the record's state stays as it was:
    /// only [`Self::resolve`] decides an outcome.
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
            if !due(&record) {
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
        Ok(Some(
            broadcast_stored_checked(
                sdk,
                &transition,
                &raw,
                None,
                || Ok::<_, std::convert::Infallible>(()),
                version,
            )
            .await
            .unwrap_or_else(|stop| match stop.error {}),
        ))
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

    /// What the proved reads say of a dispatched operation.
    async fn find(
        &self,
        source: &impl OutcomeSource,
        context: HandlerContext<'_>,
        record: &PendingOperation,
        wait: Option<WaitProof<'_>>,
    ) -> Result<Finding, ResolveError> {
        let attribute = |evidence| async move {
            record
                .kind
                .attribute(context, record, evidence)
                .await
                .map_err(|error| ResolveError::Handler(Box::new(error)))
        };

        if let Some(WaitProof { result, metadata }) = wait {
            match attribute(Evidence::WaitProof { result, metadata }).await? {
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
                | Attribution::InputConsumed { .. } => {}
            }
        }

        // Every attempt is asked about: any of them may be the one in a
        // block. One that executed decides the operation, whatever became
        // of the others: a paid failure takes only part of what the attempts
        // share (an asset lock after a failed identity create), so another
        // attempt can still have executed after it. With none executed, a
        // paid failure closes the operation: its attempts differ in their
        // proof or their fee and not in what they ask for, so another would
        // fail the same way and pay again, and closing stops the wallet
        // from sending it. Not while the lookup of another attempt gave no
        // answer, though: that one may be the attempt that executed, and a
        // later resolution asks again.
        let mut failed_paid = None;
        let mut unanswered = false;
        for attempt in &record.attempts {
            // A block may contain split transactions, including ones whose
            // witnesses have been pruned. Match the transaction leaf directly.
            let raw = RawStateTransition {
                transaction: attempt.bytes.clone(),
                witness: None,
            };
            if raw.id() != attempt.hash {
                return Err(ResolveError::NotReplayable(record.id));
            }
            match source.receipt(&raw).await {
                Ok(Some(receipt)) if receipt.proved_included_paid() => {
                    failed_paid.get_or_insert(OperationState::FailedPaid {
                        height: receipt.block_height,
                        code: receipt.code,
                    });
                }
                Ok(Some(receipt)) => {
                    return Ok(Finding::Outcome(OperationState::Landed {
                        height: receipt.block_height,
                        by: LandedBy::Hash,
                    }))
                }
                Ok(None) => {}
                // A network that does not serve the lookup yet, or a node
                // that did not answer: the inputs still decide.
                Err(error) => {
                    unanswered = true;
                    tracing::debug!(
                        operation = %record.id,
                        %error,
                        "the status lookup by hash gave no answer"
                    );
                }
            }
        }
        if let (Some(outcome), false) = (failed_paid, unanswered) {
            return Ok(Finding::Outcome(outcome));
        }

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
                match attribute(Evidence::GatesConsumed { consumed_by_height }).await? {
                    Attribution::Landed { height } => OperationState::Landed {
                        height,
                        by: LandedBy::Handler,
                    },
                    Attribution::NotLanded => OperationState::CannotLand {
                        reason: CannotLandReason::EffectAbsent,
                    },
                    // The engine's own read already gave the height.
                    Attribution::Unknown | Attribution::InputConsumed { .. } => {
                        return Ok(consumed_unattributed(record, consumed_by_height))
                    }
                }
            }
            // No generic read judges this transition (an asset lock funds
            // it, say): only its handler can.
            Err(dash_sdk::Error::InvalidRequest(_)) => {
                match attribute(Evidence::NoGenericAnswer).await? {
                    Attribution::Landed { height } => OperationState::Landed {
                        height,
                        by: LandedBy::Handler,
                    },
                    Attribution::NotLanded => OperationState::CannotLand {
                        reason: CannotLandReason::EffectAbsent,
                    },
                    Attribution::Unknown => return Ok(Finding::StillPossible),
                    // The handler read the input itself and found it
                    // consumed: as when the engine's own read finds it so
                    // and the handler cannot tell by what.
                    Attribution::InputConsumed { by_height } => {
                        return Ok(consumed_unattributed(record, by_height))
                    }
                }
            }
            Err(error) => return Err(ResolveError::Source(error)),
        };
        Ok(Finding::Outcome(outcome))
    }
}

/// What is found of an operation whose inputs are consumed with nothing to
/// show by what: asked about again while [`ATTRIBUTION_WINDOW`] lasts, then
/// closed as [`OperationState::Unattributed`].
fn consumed_unattributed(record: &PendingOperation, consumed_by_height: u64) -> Finding {
    if now().saturating_sub(record.created_at) < ATTRIBUTION_WINDOW.as_secs() {
        Finding::NotYetAttributed { consumed_by_height }
    } else {
        Finding::Outcome(OperationState::Unattributed { consumed_by_height })
    }
}

/// The transition of the operation's latest attempt, from its stored bytes.
fn latest_transition(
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
    Ok((raw, transition, version))
}
