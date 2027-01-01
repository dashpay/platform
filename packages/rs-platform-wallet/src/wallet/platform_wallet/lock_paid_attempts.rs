//! What the operations that an asset lock pays for share when one is signed and sent more than once:
//! what a refused attempt needs to pass, how long a call waits for it, when a resume signs an open
//! operation again, and the errors a call ends with. The attempts of one operation spend one lock,
//! so at most one of them executes.

use std::time::Duration;

use dash_sdk::platform::transition::asset_lock_submission::{
    as_asset_lock_proof_cl_height_too_low, chain_lock_proof_covers_archive_shortfall,
    needs_chain_lock_proof,
};
use dashcore::OutPoint;
use dpp::consensus::codes::ErrorWithCode;
use dpp::identity::state_transition::OptionallyAssetLockProved;
use dpp::prelude::AssetLockProof;

use super::PlatformWallet;
use crate::broadcast_outcome::carries_consensus_rejection;
use crate::error::PlatformWalletError;
use crate::outbox::policy::ResumePolicy;
use crate::outbox::record::{
    Attempt, DispatchState, LandedBy, OperationId, OperationState, PendingOperation,
    PAID_FAILURE_CODE_NOT_KNOWN,
};
use crate::outbox::resolve::{OutcomeSource, Resolution, WaitProof};
use crate::outbox::store::OutboxStoreError;
use crate::outbox::FurtherAttemptError;
#[cfg(feature = "shielded")]
use crate::wallet::asset_lock::orchestration::CL_FALLBACK_TIMEOUT;
use crate::wallet::asset_lock::unfinished::OutpointRead;
use crate::wallet::identity::network::{unconfirmed, SpendAnswer};
use crate::WalletResult;

/// How many times one call tries a ChainLock proof Platform cannot check yet, before it gives up
/// on it. A try asks how far Platform's Core chain is, or sends the operation.
pub(super) const CORE_HEIGHT_CHECKS: u32 = 8;

/// The time between two of [`CORE_HEIGHT_CHECKS`].
pub(super) const CORE_HEIGHT_CHECK_INTERVAL: Duration = Duration::from_secs(30);

/// How long a resume waits for a ChainLock proof when Platform did not answer its read of the lock:
/// long enough to take a proof the wallet can already make.
#[cfg(feature = "shielded")]
pub(super) const UNANSWERED_CHAIN_LOCK_WAIT: Duration = Duration::from_secs(10);

/// What an operation that a node refused needs to pass once it is signed again.
pub(super) enum NeedsToPass {
    /// A ChainLock proof in place of its InstantSend one.
    ChainLockProof {
        /// What the node answered, for the log.
        refusal: String,
    },
    /// Nodes that know Core up to the height `needed` of its ChainLock proof. The one that refused
    /// it knew it up to `known`.
    CoreHeight { known: u32, needed: u32 },
}

/// What proved reads show of an operation that was sent.
pub(super) enum Judged {
    /// How it ended.
    Known(LockPaidOutcome),
    /// Nothing yet.
    NotKnown {
        /// Whether another attempt may be sent: it may still execute, and no attempt of it is known
        /// to have been paid for.
        takes_another_attempt: bool,
    },
}

/// How an operation that an asset lock pays for ended.
pub(super) enum LockPaidOutcome {
    Executed {
        height: u64,
        /// What showed it.
        by: LandedBy,
    },
    /// It failed in a block, and its lock was charged.
    FailedPaid { height: u64, code: u32 },
    /// It can no longer execute: something else used its lock.
    LockUsed,
}

impl PlatformWallet {
    /// The refusal of a call whose wallet is gone.
    pub(super) fn removed(&self) -> PlatformWalletError {
        PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id()))
    }

    /// What proved reads, and `wait`, the proof of the result wait when it gave one, show of the
    /// open `operation`. `noun` is what the log calls it.
    pub(super) async fn judge_attempts(
        &self,
        source: &impl OutcomeSource,
        operation: OperationId,
        wait: Option<WaitProof<'_>>,
        noun: &str,
    ) -> Judged {
        match self.outbox().resolve(source, self, operation, wait).await {
            // Proved executed. One the wallet's state does not hold yet is executed all the same:
            // its record stays open and stores the outcome later.
            Ok(
                Resolution::Closed(OperationState::Landed { height, by })
                | Resolution::NotApplied {
                    outcome: OperationState::Landed { height, by },
                    ..
                },
            ) => Judged::Known(LockPaidOutcome::Executed { height, by }),
            Ok(
                Resolution::Closed(OperationState::FailedPaid { height, code })
                | Resolution::NotApplied {
                    outcome: OperationState::FailedPaid { height, code },
                    ..
                },
            ) => Judged::Known(LockPaidOutcome::FailedPaid { height, code }),
            Ok(
                Resolution::Closed(OperationState::CannotLand { .. })
                | Resolution::NotApplied {
                    outcome: OperationState::CannotLand { .. },
                    ..
                },
            ) => Judged::Known(LockPaidOutcome::LockUsed),
            Ok(Resolution::StillPossible) => Judged::NotKnown {
                takes_another_attempt: true,
            },
            Ok(
                still_open @ (Resolution::Closed(
                    OperationState::Recorded
                    | OperationState::Dispatched
                    | OperationState::AttemptFailedPaid { .. }
                    | OperationState::Unattributed { .. }
                    | OperationState::Abandoned,
                )
                | Resolution::AttemptFailedPaid { .. }
                | Resolution::NotYetAttributed { .. }
                | Resolution::NotApplied { .. }),
            ) => {
                tracing::debug!(%operation, ?still_open,
                    "a {noun}'s outcome is not proved and stored yet");
                Judged::NotKnown {
                    takes_another_attempt: false,
                }
            }
            Err(error) => {
                tracing::warn!(%operation, %error, "a {noun} could not be resolved yet");
                Judged::NotKnown {
                    takes_another_attempt: false,
                }
            }
        }
    }

    /// What an operation sent with `proof` and answered with `answer` needs to pass once it is
    /// signed again. `None` when it was not refused, or for a reason no other attempt answers.
    ///
    /// The answer is one node's word. It ends no attempt, and proves nothing of what it refused.
    pub(super) fn needs_to_pass(
        &self,
        answer: &SpendAnswer,
        proof: &AssetLockProof,
    ) -> Option<NeedsToPass> {
        let refusal = match answer {
            // How the SDK reports one that the result wait answered.
            SpendAnswer::Waited(Err(dash_sdk::Error::StateTransitionResultUnconfirmed(
                refusal,
            ))) => refusal.as_ref(),
            SpendAnswer::RefusedOnArrival(refusal) | SpendAnswer::Waited(Err(refusal)) => refusal,
            SpendAnswer::Waited(Ok(_)) => return None,
        };
        if needs_chain_lock_proof(refusal, proof)
            || chain_lock_proof_covers_archive_shortfall(refusal, proof, self.sdk().version())
        {
            return Some(NeedsToPass::ChainLockProof {
                refusal: refusal.to_string(),
            });
        }
        as_asset_lock_proof_cl_height_too_low(refusal).map(|behind| NeedsToPass::CoreHeight {
            known: behind.current_core_chain_locked_height(),
            needed: behind.proof_core_chain_locked_height(),
        })
    }

    /// Whether an operation that `needs` this to pass may pass signed again now. One that needs a
    /// node to know more of Core may once [`CORE_HEIGHT_CHECK_INTERVAL`] is over, which is one of
    /// `waits_left`. `noun` is what the log calls the operation.
    pub(super) async fn may_pass_signed_again(
        &self,
        needs: Option<&NeedsToPass>,
        waits_left: &mut u32,
        noun: &str,
    ) -> bool {
        match needs {
            None => false,
            Some(NeedsToPass::ChainLockProof { refusal }) => {
                tracing::warn!(%refusal,
                    "a node refused the InstantSend proof of a {noun}; signing it again \
                     with a ChainLock proof");
                true
            }
            Some(NeedsToPass::CoreHeight { .. }) if *waits_left == 0 => false,
            Some(NeedsToPass::CoreHeight { known, needed }) => {
                *waits_left -= 1;
                tracing::warn!(
                    known,
                    needed,
                    "a node does not know the Core height of a {noun}'s ChainLock proof \
                     yet; signing it again after a wait"
                );
                tokio::time::sleep(CORE_HEIGHT_CHECK_INTERVAL).await;
                true
            }
        }
    }

    /// The error of a resume whose attempt, the first of the call, was not sent as `error` says.
    pub(super) fn attempt_not_sent(
        &self,
        operation: OperationId,
        error: FurtherAttemptError,
    ) -> PlatformWalletError {
        match error {
            FurtherAttemptError::Refused(error) => {
                PlatformWalletError::Sdk(error).before_dispatch()
            }
            // It is recorded, and the wallet sends it by itself later.
            FurtherAttemptError::NeverDelivered(error) => unconfirmed(error),
            FurtherAttemptError::WalletRemoved => self.removed(),
            FurtherAttemptError::Store(OutboxStoreError::NotAllowed { .. }) => {
                in_progress(operation)
            }
            error @ (FurtherAttemptError::Store(_)
            | FurtherAttemptError::OtherWallet
            | FurtherAttemptError::NotReplayable) => {
                PlatformWalletError::PendingOperationStore(error.to_string()).before_dispatch()
            }
        }
    }

    /// Wait until Platform knows the Core height of `proof`, when it is a ChainLock proof: a node
    /// behind it refuses the transition. `lock` is the last read of the lock at `out_point`; the
    /// newest one is returned. Each wait is one of `waits_left`. `noun` is what the log calls the
    /// operation.
    ///
    /// Only a proved height shows that Platform is behind. When there is none to begin with, the
    /// read having failed or not being served, nothing is waited for.
    pub(super) async fn wait_for_platform_to_know(
        &self,
        proof: &AssetLockProof,
        out_point: &OutPoint,
        mut lock: OutpointRead,
        waits_left: &mut u32,
        noun: &str,
    ) -> WalletResult<OutpointRead> {
        let AssetLockProof::Chain(proof) = proof else {
            return Ok(lock);
        };
        let needed = proof.core_chain_locked_height;
        loop {
            let known = match &lock {
                OutpointRead::Proved {
                    core_chain_locked_height,
                    ..
                } => *core_chain_locked_height,
                OutpointRead::Failed | OutpointRead::NotServed => return Ok(lock),
            };
            if known >= needed {
                return Ok(lock);
            }
            if *waits_left == 0 {
                return Err(PlatformWalletError::AssetLockProofWait(format!(
                    "Platform knows Core up to height {known}, and the ChainLock proof of asset \
                     lock {out_point} needs height {needed}; nothing was signed or sent. Resume \
                     the lock once Platform has caught up"
                ))
                .before_dispatch());
            }
            *waits_left -= 1;
            tracing::info!(outpoint = %out_point, known, needed,
                "Platform does not know the Core height of a {noun}'s ChainLock proof yet; \
                 waiting");
            tokio::time::sleep(CORE_HEIGHT_CHECK_INTERVAL).await;
            lock = self.read_lock_again(out_point, lock).await;
        }
    }

    /// Platform's record of the lock at `out_point`, read again after it gave `last`. A read that
    /// fails, or is answered from an older block, takes nothing back of what `last` proved: how far
    /// Platform's Core chain is, and what the lock was charged for.
    pub(super) async fn read_lock_again(
        &self,
        out_point: &OutPoint,
        last: OutpointRead,
    ) -> OutpointRead {
        let proved_at = |read: &OutpointRead| match read {
            OutpointRead::Proved { height, .. } => Some(*height),
            OutpointRead::Failed | OutpointRead::NotServed => None,
        };
        let read = self.asset_locks().read_outpoint(out_point).await;
        // A read that proved nothing comes before every height.
        if proved_at(&read) < proved_at(&last) {
            last
        } else {
            read
        }
    }
}

/// Whether nothing but the user moves the open operation `record`, so that a resume signs it
/// again: the wallet does not send its bytes any more, a node refused them for a reason another
/// attempt answers, or no node is known to have taken their InstantSend proof, which nodes refuse
/// for good once it is a few minutes old.
///
/// The last one is for a call that ended before it was told of the refusal.
pub(super) fn is_left_to_the_user(record: &PendingOperation) -> bool {
    let has_an_instant_send_proof = |attempt: &Attempt| {
        attempt.transition().is_some_and(|signed| {
            matches!(
                signed.optional_asset_lock_proof(),
                Some(AssetLockProof::Instant(_))
            )
        })
    };
    ResumePolicy::DEFAULT.is_stalled(record.rebroadcasts)
        || record
            .attempts
            .last()
            .is_some_and(|last| match last.dispatch {
                DispatchState::Refused => true,
                DispatchState::Admitted => false,
                DispatchState::NotYet | DispatchState::MaybeSent => has_an_instant_send_proof(last),
            })
}

/// How long a call that sent nothing yet waits for a ChainLock proof only because nodes may refuse
/// the InstantSend proof of an earlier shield: at most `cl_wait`, and always with an end.
///
/// The user waits for the call, and ending it loses nothing: the lock stays to be resumed. Where
/// `lock`, its last read, got no answer, a shield over a proof that comes later could not be sent
/// either.
#[cfg(feature = "shielded")]
pub(super) fn bounded_chain_lock_wait(cl_wait: Option<Duration>, lock: &OutpointRead) -> Duration {
    let longest = match lock {
        OutpointRead::Failed => UNANSWERED_CHAIN_LOCK_WAIT,
        OutpointRead::Proved { .. } | OutpointRead::NotServed => CL_FALLBACK_TIMEOUT,
    };
    cl_wait.map_or(longest, |wait| wait.min(longest))
}

/// The refusal of a call beside the open operation `operation`.
pub(super) fn in_progress(operation: OperationId) -> PlatformWalletError {
    PlatformWalletError::PendingOperationInProgress {
        operation: operation.to_string(),
    }
}

/// The error of an operation that was answered with `answer` and that no proof tells the outcome of.
/// `noun` is what a message calls it.
pub(super) fn outcome_not_known(answer: SpendAnswer, noun: &str) -> PlatformWalletError {
    match answer {
        SpendAnswer::Waited(Ok(_)) => unconfirmed(dash_sdk::Error::Generic(format!(
            "the node answered the {noun}'s result, and no proof shows yet that it executed"
        ))),
        // The node's word is no proof, so the record keeps its hold on the lock.
        SpendAnswer::RefusedOnArrival(refusal) => PlatformWalletError::Sdk(refusal),
        // A refusal the wait reported too: another node may hold the operation.
        SpendAnswer::Waited(Err(error)) => unconfirmed(error),
    }
}

/// The error of an operation proved to have failed in the block at `height`, which its lock was
/// charged for. The lock keeps the rest of its value and is named as held. `noun` is what the
/// message calls the operation, and `undone` what it says did not happen.
///
/// A consensus refusal a node answered, on arrival or to the result wait, names the reason, and is
/// kept, so that a host still gets its typed error. The SDK marks one the wait reported as
/// unconfirmed, which the proof settles. `code` is [`PAID_FAILURE_CODE_NOT_KNOWN`] when the failure
/// is proved by the lock alone, which does not say why. A refusal with another code than a known one
/// is of another attempt than the one that failed.
pub(super) fn paid_failure(
    out_point: &OutPoint,
    height: u64,
    code: u32,
    answered: Option<dash_sdk::Error>,
    noun: &str,
    undone: &str,
) -> PlatformWalletError {
    let answered = answered.map(|error| match error {
        dash_sdk::Error::StateTransitionResultUnconfirmed(reported) => *reported,
        error => error,
    });
    let is_of_the_failure = |refusal: &dash_sdk::Error| {
        code == PAID_FAILURE_CODE_NOT_KNOWN
            || refusal
                .consensus_error()
                .is_none_or(|refusal| refusal.code() == code)
    };
    let source = match answered {
        Some(refusal) if carries_consensus_rejection(&refusal) && is_of_the_failure(&refusal) => {
            refusal
        }
        Some(_) | None => {
            let code = match code {
                PAID_FAILURE_CODE_NOT_KNOWN => "an unknown error code".to_string(),
                code => format!("error code {code}"),
            };
            dash_sdk::Error::Generic(format!(
                "the {noun} was included in block {height} with {code}; its fee was taken from asset \
                 lock {out_point} and {undone}"
            ))
        }
    };
    PlatformWalletError::PaymentAlreadyDispatched {
        held_lock: Some(*out_point),
        source: Box::new(PlatformWalletError::Sdk(source)),
    }
}
