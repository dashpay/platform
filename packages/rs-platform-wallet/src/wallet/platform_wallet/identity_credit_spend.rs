//! A spend of an identity's credits, sent as a pending operation: the composite a withdrawal to
//! a Core address, a transfer to another identity, a transfer to Platform addresses and a shield
//! into the shielded pool share, and the write of its outcome.

use std::future::Future;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::error::StaleNodeError;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::IdentityBalance;

use super::recorded_spend::SentSpend;
use super::*;
use crate::outbox::admission::Admission;
use crate::outbox::kind::{ApplyError, DurablyApplied};
use crate::outbox::record::OperationState;
use crate::outbox::resolve::OutcomeSource;
use crate::wallet::identity::network::{unconfirmed, CreditSpend, SentCreditSpend, SpendAnswer};
use crate::write_evidence::Written;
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
    /// under [`CreditSpend::step`] is that of [`SpendAnswer::into_evidence`], which names what
    /// showed the spend executed as its record keeps it: a proved block that holds its own
    /// transition, or only its effect in proved state.
    pub(super) async fn spend_identity_credits_with<T, Signed>(
        &self,
        source: &impl OutcomeSource,
        spend: CreditSpend,
        sign: impl FnOnce(Admission) -> Signed,
        send: impl AsyncFnOnce(T) -> WalletResult<SentCreditSpend>,
    ) -> WalletResult<Written<()>>
    where
        Signed: Future<Output = WalletResult<T>>,
    {
        let signed = self
            .sign_after_earlier_operations(source, spend.intent_key(), &[], sign)
            .await?;
        let SentCreditSpend { operation, answer } = send(signed).await?;

        let noun = spend.noun();
        let sent = self
            .resolve_sent_spend(
                source,
                operation,
                answer,
                noun,
                spend.nothing_moved(),
                |error| spend.failure(error),
            )
            .await?;
        let (answer, nonce_proved_unused) = match sent {
            SentSpend::Executed { answer, by } => {
                return Ok(Written {
                    value: (),
                    evidence: answer.into_evidence(spend.step(), by),
                });
            }
            SentSpend::Open {
                answer,
                nonce_proved_unused,
            } => (answer, nonce_proved_unused),
        };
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
                Err(spend.refused_on_arrival(refusal))
            }
            // A refusal the wait reported is unconfirmed like any other failed wait: another
            // node may hold the spend.
            SpendAnswer::Waited(Err(error)) => Err(unconfirmed(error)),
        }
    }

    /// The balance to report of an identity once a spend of its credits is proved to have
    /// executed: the newest one the wallet holds, `proved` by the result wait among them. For a
    /// wallet removed since, the one from `before`.
    pub(super) async fn balance_after_spend(
        &self,
        identity_id: &Identifier,
        before: Credits,
        proved: Option<(Credits, ResponseMetadata)>,
    ) -> Credits {
        let lifecycle = self.core().generation_payment_guard().await;
        if let Some((balance, metadata)) = proved {
            if !self.core().is_current_generation().await {
                return balance;
            }
            let (newest, _) = self
                .identity()
                .record_proved_balance(identity_id, balance, metadata, &lifecycle)
                .await;
            return newest;
        }
        self.held_credit_balance(identity_id)
            .await
            .unwrap_or(before)
    }

    /// The balance this wallet holds of the identity `identity_id`, when it manages it.
    pub(super) async fn held_credit_balance(&self, identity_id: &Identifier) -> Option<Credits> {
        let info = self.ledger().read().await.ok()?;
        info.identity_manager
            .identity(identity_id)
            .map(|managed| managed.identity.balance())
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

#[cfg(test)]
pub(crate) mod fixture;

#[cfg(test)]
mod tests;
