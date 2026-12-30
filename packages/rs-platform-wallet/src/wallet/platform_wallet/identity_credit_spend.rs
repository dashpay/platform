//! A spend of an identity's credits, sent as a pending operation: the composite a withdrawal to
//! a Core address and a transfer to another identity share, and the write of its outcome.

use std::future::Future;

use dash_sdk::error::StaleNodeError;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::IdentityBalance;

use super::*;
use crate::broadcast_outcome::carries_consensus_rejection;
use crate::outbox::kind::{ApplyError, DurablyApplied};
use crate::outbox::record::OperationState;
use crate::outbox::resolve::{OutcomeSource, Resolution, WaitProof};
use crate::wallet::identity::network::{unconfirmed, CreditSpend, SentCreditSpend, SpendAnswer};
use crate::write_evidence::{AbsentWait, WriteEvidence, Written};
use crate::WalletResult;

impl PlatformWallet {
    /// `spend` around its two steps, neither started: `sign` (build and sign, where the host's
    /// signer may prompt) and `send` (broadcast and result wait), with the proved reads coming
    /// from `source`.
    ///
    /// Neither step runs under the lifecycle gate: `sign` may await the host, and the real
    /// `send` and the resolution take the gate themselves. A seam so a test can script the
    /// proved reads and the steps.
    ///
    /// A spend succeeds once it is proved executed, by the receipt of its result wait or by
    /// proved reads; the proof of that wait decides nothing. The evidence it hands back
    /// ([`CreditSpend::step`]) is what that wait established when it returned a verified result,
    /// and [`AbsentWait::ProvedByLaterRead`] when it returned none: the wait failed, or the node
    /// that refused the transition on arrival was not waited on.
    pub(super) async fn spend_identity_credits_with<T>(
        &self,
        source: &impl OutcomeSource,
        spend: CreditSpend,
        sign: impl Future<Output = WalletResult<T>>,
        send: impl AsyncFnOnce(T) -> WalletResult<SentCreditSpend>,
    ) -> WalletResult<Written<()>> {
        let removed =
            || PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id()));
        if !self.core().is_current_generation().await {
            return Err(removed());
        }
        // An earlier spend of the same intent whose outcome is not known is settled first:
        // while it may still execute, a second one would be a second payment.
        self.settle_earlier_operations_from(source, Some(&spend.intent_key()), &[])
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        // Nothing reached the network before `send`: an error building or signing the
        // transition is a refusal before dispatch, keeping its diagnostic.
        let signed = sign.await.map_err(PlatformWalletError::before_dispatch)?;
        if !self.core().is_current_generation().await {
            return Err(removed());
        }
        let SentCreditSpend { operation, answer } = send(signed).await?;

        // The same proved reads a restart resolves the record from. The proof of the result
        // wait decides nothing: it shows the identity's balance, not that this transition
        // executed. The receipt that can come with it does show that.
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
        let noun = spend.noun();
        match resolved {
            // Proved executed. One whose balance is not stored yet is executed all the same:
            // its record stays open and stores the balance later.
            Ok(
                Resolution::Closed(OperationState::Landed { .. })
                | Resolution::NotApplied {
                    outcome: OperationState::Landed { .. },
                    ..
                },
            ) => {
                let step = spend.step();
                return Ok(Written {
                    value: (),
                    evidence: match answer {
                        SpendAnswer::Waited(Ok(waited)) => WriteEvidence::waited(step, waited.wait),
                        SpendAnswer::Waited(Err(_)) | SpendAnswer::RefusedOnArrival(_) => {
                            WriteEvidence::absent(step, AbsentWait::ProvedByLaterRead)
                        }
                    },
                });
            }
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
                    &spend,
                    answer.into_error(),
                    format!(
                        "the {noun} was included in block {height} with error code {code}; \
                         its fee was paid and {}",
                        spend.nothing_moved()
                    ),
                ));
            }
            Ok(Resolution::Closed(OperationState::CannotLand { .. })) => {
                return Err(proved_failure(
                    &spend,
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
        match answer {
            // The node answered the wait, and no proved read shows the transition yet (a node
            // behind the block). The wait's proof shows the identity's balance, which is
            // stored, not that this transition executed: the outcome is still unconfirmed.
            SpendAnswer::Waited(Ok(waited)) => {
                if let Some(balance) = waited.payer_balance() {
                    let lifecycle = self.core().generation_payment_guard().await;
                    if self.core().is_current_generation().await {
                        self.identity()
                            .record_proved_balance(
                                spend.identity_id(),
                                balance,
                                waited.wait.metadata,
                                &lifecycle,
                            )
                            .await;
                    }
                }
                Err(unconfirmed(dash_sdk::Error::Generic(format!(
                    "the node answered the {noun}'s result, and no proof shows yet that it \
                     executed"
                ))))
            }
            SpendAnswer::RefusedOnArrival(refusal) => {
                // The node's word is no proof, so the record keeps its hold. What ends the hold
                // is the nonce being used, and the identity's next transition is offered it.
                if nonce_proved_unused {
                    if let Some(free) = self.identity().refused_nonce(operation) {
                        self.identity().offer_nonce_to_next_transition(free);
                    }
                }
                Err(spend.failure(refusal))
            }
            // A refusal the wait reported is unconfirmed like any other failed wait: another
            // node may hold the spend.
            SpendAnswer::Waited(Err(error)) => Err(unconfirmed(error)),
        }
    }

    /// Write the outcome of a transition that spends credits of `identity_id` to the wallet's
    /// state.
    ///
    /// One that a block holds changed the identity's balance, by what it moved and the fee when
    /// it executed and by the fee alone when it failed: the balance is read again, proved, and
    /// stored. So it is for one whose outcome is not known, which may have changed it too: the
    /// user is told to check the balance before spending again, and must not be shown the one
    /// from before. Any other outcome changes nothing the wallet tracks.
    pub(crate) async fn apply_identity_balance_outcome(
        &self,
        identity_id: &Identifier,
        outcome: &OperationState,
        lifecycle: &RwLockReadGuard<'_, ()>,
    ) -> Result<DurablyApplied, ApplyError> {
        match outcome {
            OperationState::Landed { height, .. }
            | OperationState::FailedPaid { height, .. }
            | OperationState::Unattributed {
                consumed_by_height: height,
            } => {
                let handler = |error: dash_sdk::Error| {
                    ApplyError::Handler(Box::new(PlatformWalletError::from(error)))
                };
                let (balance, metadata) =
                    IdentityBalance::fetch_with_metadata(self.sdk(), *identity_id, None)
                        .await
                        .map_err(handler)?;
                let balance = balance.ok_or_else(|| {
                    ApplyError::Handler(Box::new(PlatformWalletError::IdentityBalanceUnavailable(
                        *identity_id,
                    )))
                })?;
                // A node behind the block that holds the transition proves the balance from
                // before it, and storing that would close the record over a stale balance.
                if metadata.height < *height {
                    return Err(handler(dash_sdk::Error::StaleNode(
                        StaleNodeError::Height {
                            expected_height: *height,
                            received_height: metadata.height,
                            tolerance_blocks: 0,
                        },
                    )));
                }
                let (_, stored) = self
                    .identity()
                    .record_proved_balance(identity_id, balance, metadata, lifecycle)
                    .await;
                if stored {
                    // The write answered durable itself.
                    Ok(DurablyApplied::nothing_to_store())
                } else {
                    Err(ApplyError::NotStored)
                }
            }
            OperationState::CannotLand { .. } | OperationState::Abandoned => {
                Ok(DurablyApplied::nothing_to_store())
            }
            // Not outcomes: nothing to write, and nothing to close.
            OperationState::Recorded
            | OperationState::Dispatched
            | OperationState::AttemptFailedPaid { .. } => Err(ApplyError::NotStored),
        }
    }
}

/// The error of a spend proved not to have moved anything, as `proved` words it.
///
/// A consensus refusal a node answered, on arrival or to the result wait, names the reason,
/// and is returned as it is, so a host still gets its typed error. The SDK marks one the wait
/// reported as unconfirmed, which the proof settles. Any other wait error says less than the
/// proof does and is kept only as a detail.
fn proved_failure(
    spend: &CreditSpend,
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
    spend.failure(match answered {
        Some(refusal) if carries_consensus_rejection(&refusal) => refusal,
        Some(error) => {
            dash_sdk::Error::Generic(format!("{proved} (the result wait answered: {error})"))
        }
        None => dash_sdk::Error::Generic(proved),
    })
}

#[cfg(test)]
pub(crate) mod fixture;

#[cfg(test)]
mod tests;
