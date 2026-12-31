//! The steps shared by every spend the wallet sends as a pending operation: what comes before it
//! is signed, and what the proved reads say of it once it was handed to the network.

use std::future::Future;

use super::*;
use crate::broadcast_outcome::carries_consensus_rejection;
use crate::outbox::admission::{Admission, Arrival};
use crate::outbox::record::{IntentKey, LandedBy, OperationId, OperationState};
use crate::outbox::resolve::{OutcomeSource, Resolution, WaitProof};
use crate::outbox::store::OutboxStoreError;
use crate::wallet::identity::network::SpendAnswer;
use crate::WalletResult;

#[cfg(test)]
mod overlap_tests;

/// Where a spend that was handed to the network stands, when nothing proves that it failed.
pub(super) enum SentSpend {
    /// It executed. What the network answered comes with it, and what showed that it
    /// executed: a proved block that holds the transition, or its effect in proved state.
    Executed {
        /// What the network answered.
        answer: SpendAnswer,
        /// What showed that it executed, as its record keeps it.
        by: LandedBy,
    },
    /// Its outcome is not proved yet: its record stays open.
    Open {
        /// What the network answered.
        answer: SpendAnswer,
        /// Whether a proved read showed a nonce it was signed with unused.
        nonce_proved_unused: bool,
    },
}

impl PlatformWallet {
    /// `sign` a new spend, once every earlier operation of the wallet that is the same request
    /// (`intent`) or holds one of `gates` is settled from the proved reads of `source`.
    ///
    /// `sign` starts only then, so what it reads (nonces above all) is what the settled ones
    /// left. It does not run under the lifecycle gate, since it may await the host. Nothing
    /// reaches the network here, so every error is a refusal before dispatch.
    ///
    /// Of the calls for one request, one at a time is past the start of this and has no record
    /// yet: `sign` is given the [`Admission`], and recording the spend is what uses it up. A call
    /// that waited for another then meets that one's record.
    ///
    /// The call is noted in the first step of this, before anything is awaited, and nothing may be
    /// awaited between the public call and this either: a spend of the same request recorded,
    /// executed and closed meanwhile would be missed, and paid again. A call that has to await
    /// something first (a signer, its `gates`) takes the steps itself: [`Self::arrive_for`], what
    /// it awaits, [`Self::let_in`] and [`Self::sign_admitted`].
    pub(super) async fn sign_after_earlier_operations<T, Signed>(
        &self,
        source: &impl OutcomeSource,
        intent: IntentKey,
        gates: &[Gate],
        sign: impl FnOnce(Admission) -> Signed,
    ) -> WalletResult<T>
    where
        Signed: Future<Output = WalletResult<T>>,
    {
        let admission = self
            .outbox()
            .admit(self.wallet_id(), intent)
            .await
            .map_err(unread_store)?;
        // Asked after the wait, during which the wallet may have been removed.
        self.require_current_generation().await?;
        self.sign_admitted(source, admission, gates, sign).await
    }

    /// Note a call for the request `intent`, without waiting for anything ([`Arrival`]).
    pub(crate) fn arrive_for(&self, intent: IntentKey) -> WalletResult<Arrival> {
        self.outbox()
            .arrive(self.wallet_id(), intent)
            .map_err(unread_store)
    }

    /// Wait for the turn of the call that arrived ([`Arrival::admitted`]), and refuse it when the
    /// wallet is gone by then.
    pub(super) async fn let_in(&self, arrival: Arrival) -> WalletResult<Admission> {
        let admission = arrival.admitted().await;
        self.require_current_generation().await?;
        Ok(admission)
    }

    /// Record an operation of the call that arrived as executed and closed: what a call leaves
    /// behind that ran to its end.
    #[cfg(any(test, feature = "test-utils"))]
    pub(super) async fn execute_arrived_for_test(&self, arrival: Arrival) {
        let admission = self.let_in(arrival).await.expect("the wallet is there");
        self.outbox().execute_for_test(admission);
    }

    /// The part of [`Self::sign_after_earlier_operations`] that follows its turn.
    pub(super) async fn sign_admitted<T, Signed>(
        &self,
        source: &impl OutcomeSource,
        admission: Admission,
        gates: &[Gate],
        sign: impl FnOnce(Admission) -> Signed,
    ) -> WalletResult<T>
    where
        Signed: Future<Output = WalletResult<T>>,
    {
        // An earlier spend of the same intent whose outcome is not known is settled first:
        // while it may still execute, a second one would be a second payment.
        self.settle_operations_before(source, &admission, gates)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        // An error building or signing the transition keeps its diagnostic.
        let signed = sign(admission)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        self.require_current_generation().await?;
        Ok(signed)
    }

    /// Refuse a spend of a wallet that was removed, or registered again under its id.
    async fn require_current_generation(&self) -> WalletResult<()> {
        if self.core().is_current_generation().await {
            return Ok(());
        }
        Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
            self.wallet_id(),
        )))
    }

    /// Resolve the spend `operation`, which the network answered with `answer`, from the proved
    /// reads of `source`: the same ones a restart resolves its record from.
    ///
    /// `noun` is what a message calls the spend, `nothing_moved` what it says of one that failed
    /// and paid its fee, and `failure` the error an SDK error of the spend ends with. One proved
    /// not to have executed is that error.
    pub(super) async fn resolve_sent_spend(
        &self,
        source: &impl OutcomeSource,
        operation: OperationId,
        answer: SpendAnswer,
        noun: &str,
        nothing_moved: &str,
        failure: impl FnOnce(dash_sdk::Error) -> PlatformWalletError,
    ) -> WalletResult<SentSpend> {
        // The proof of the result wait decides nothing: it shows the state the spend affects,
        // not that this transition executed. The receipt that can come with it does show that.
        let proof = match &answer {
            SpendAnswer::Waited(Ok(waited)) => Some(WaitProof {
                result: &waited.result,
                metadata: &waited.wait.metadata,
                receipt: waited.wait.receipt,
            }),
            SpendAnswer::Waited(Err(_)) | SpendAnswer::RefusedOnArrival(_) => None,
        };
        let resolved = self.outbox().resolve(source, self, operation, proof).await;
        let nonce_proved_unused = matches!(resolved, Ok(Resolution::StillPossible));
        if let Ok(Resolution::NotApplied { outcome, error }) = &resolved {
            tracing::warn!(%operation, ?outcome, %error,
                "the outcome of a {noun} is proved and not in the wallet's state yet");
        }
        match resolved {
            // Proved executed. One whose balance is not stored yet is executed all the same:
            // its record stays open and stores the balance later.
            Ok(
                Resolution::Closed(OperationState::Landed { by, .. })
                | Resolution::NotApplied {
                    outcome: OperationState::Landed { by, .. },
                    ..
                },
            ) => return Ok(SentSpend::Executed { answer, by }),
            // Proved included with an error. As above, one whose balance is not stored yet
            // failed all the same.
            Ok(
                Resolution::Closed(OperationState::FailedPaid { height, code })
                | Resolution::NotApplied {
                    outcome: OperationState::FailedPaid { height, code },
                    ..
                },
            ) => {
                return Err(proved_failure(
                    failure,
                    answer.into_error(),
                    format!(
                        "the {noun} was included in block {height} with error code {code}; \
                         its fee was paid and {nothing_moved}"
                    ),
                )
                // It was sent and it cost a fee, whatever the reason reads as.
                .after_dispatch());
            }
            Ok(Resolution::Closed(OperationState::CannotLand { .. })) => {
                return Err(proved_failure(
                    failure,
                    answer.into_error(),
                    format!("the {noun} did not execute and no longer can"),
                ));
            }
            Ok(
                still_open @ (Resolution::Closed(
                    OperationState::Recorded
                    | OperationState::Dispatched
                    | OperationState::AttemptFailedPaid { .. }
                    | OperationState::Unattributed { .. }
                    | OperationState::Abandoned,
                )
                | Resolution::StillPossible
                | Resolution::AttemptFailedPaid { .. }
                | Resolution::NotYetAttributed { .. }
                | Resolution::NotApplied { .. }),
            ) => {
                tracing::debug!(%operation, ?still_open,
                    "the outcome of a {noun} is not proved and stored yet");
            }
            Err(error) => {
                tracing::warn!(%operation, %error, "a {noun} could not be resolved yet");
            }
        }
        Ok(SentSpend::Open {
            answer,
            nonce_proved_unused,
        })
    }
}

/// The store of the pending operations could not be read, so nothing was signed.
fn unread_store(error: OutboxStoreError) -> PlatformWalletError {
    PlatformWalletError::PendingOperationStore(error.to_string()).before_dispatch()
}

/// The error of a spend proved not to have moved anything, as `proved` words it.
///
/// A consensus refusal a node answered, on arrival or to the result wait, names the reason,
/// and is returned as it is, so a host still gets its typed error. The SDK marks one the wait
/// reported as unconfirmed, which the proof settles. Any other wait error says less than the
/// proof does and is kept only as a detail.
fn proved_failure(
    failure: impl FnOnce(dash_sdk::Error) -> PlatformWalletError,
    answered: Option<dash_sdk::Error>,
    proved: String,
) -> PlatformWalletError {
    let answered = answered.map(|error| match error {
        dash_sdk::Error::StateTransitionResultUnconfirmed(reported)
            if carries_consensus_rejection(&reported) =>
        {
            *reported
        }
        error => error,
    });
    failure(match answered {
        Some(refusal) if carries_consensus_rejection(&refusal) => refusal,
        Some(error) => {
            dash_sdk::Error::Generic(format!("{proved} (the result wait answered: {error})"))
        }
        None => dash_sdk::Error::Generic(proved),
    })
}
