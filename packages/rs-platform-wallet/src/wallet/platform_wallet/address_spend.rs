//! A spend from the wallet's Platform addresses, sent as a pending operation, and the write of
//! its outcome.

use std::future::Future;

use dash_sdk::error::StaleNodeError;
use dash_sdk::platform::FetchMany;
use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dpp::state_transition::address_credit_withdrawal_transition::accessors::AddressCreditWithdrawalTransitionAccessorsV0;
use dpp::state_transition::address_funds_transfer_transition::accessors::AddressFundsTransferTransitionAccessorsV0;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::shield_transition::ShieldTransition;
use dpp::state_transition::{StateTransition, StateTransitionWitnessSigned};

use super::recorded_spend::SentSpend;
use super::*;
use crate::outbox::admission::{Admission, Arrival};
use crate::outbox::kind::{ApplyError, DurablyApplied};
use crate::outbox::record::{OperationId, OperationState, PendingOperation};
use crate::outbox::resolve::{latest_transition, OutcomeSource};
use crate::wallet::identity::network::{unconfirmed, SpendAnswer, WaitedResult};
use crate::wallet::platform_addresses::{
    address_lookup_batches, AddressSpend, InputSelection, SignedAddressSpend,
};
use crate::write_evidence::Written;
use crate::{PlatformAddressChangeSet, WalletResult};

/// A spend from Platform addresses, from the first step of the call for it ([`Arrival`]).
///
/// Sending one takes this, so the call cannot await anything (a signer, its addresses) without
/// counting the spends of the same request that are recorded meanwhile.
pub(in crate::wallet) struct BegunAddressSpend {
    spend: AddressSpend,
    arrival: Arrival,
}

impl BegunAddressSpend {
    /// The spend that was begun.
    #[cfg(feature = "shielded")]
    pub(in crate::wallet) fn spend(&self) -> AddressSpend {
        self.spend
    }

    /// The payment account the spend is of.
    pub(in crate::wallet) fn account_index(&self) -> u32 {
        self.spend.account_index()
    }
}

impl PlatformWallet {
    /// Begin `spend`, before anything is awaited for it.
    pub(in crate::wallet) fn begin_address_spend(
        &self,
        spend: AddressSpend,
    ) -> WalletResult<BegunAddressSpend> {
        let arrival = self.arrive_for(spend.intent_key())?;
        Ok(BegunAddressSpend { spend, arrival })
    }

    /// Record the spend `begun` as executed and closed.
    #[cfg(any(test, feature = "test-utils"))]
    pub(in crate::wallet) async fn execute_address_spend_for_test(&self, begun: BegunAddressSpend) {
        self.execute_arrived_for_test(begun.arrival).await;
    }

    /// Send the spend `begun` from `inputs`, which `sign` builds, records and signs, and wait for
    /// its result.
    ///
    /// The addresses it holds while it looks for earlier operations
    /// ([`PlatformAddressWallet::gates_of_inputs`]) are worked out here, once the call has its
    /// turn.
    ///
    /// The changes the proof of its result made to the wallet's address balances are returned
    /// with the evidence of its wait ([`SpendAnswer::into_evidence`]). A spend that other proved
    /// reads showed to have executed returns no change: its balances are in the wallet's state,
    /// or are written there later ([`Self::apply_address_spend_outcome`]).
    pub(in crate::wallet) async fn spend_from_addresses<Signed>(
        &self,
        begun: BegunAddressSpend,
        inputs: InputSelection,
        sign: impl FnOnce(Admission, InputSelection) -> Signed,
    ) -> WalletResult<Written<PlatformAddressChangeSet>>
    where
        Signed: Future<Output = WalletResult<SignedAddressSpend>>,
    {
        let spend = begun.spend;
        self.spend_from_addresses_with(self.sdk(), begun, inputs, sign, async |signed| {
            self.send_signed_address_spend(spend, signed).await
        })
        .await
    }

    /// [`Self::spend_from_addresses`], with the proved reads coming from `source` and the signed
    /// spend sent by `send`: a seam so a test can script both.
    ///
    /// `sign` starts once the earlier operations are settled, and reads the nonces then: one
    /// settled as failed may have used the nonces read before it. Neither step runs under the
    /// lifecycle gate: `sign` may await the host, and `send` and the resolution take the gate
    /// themselves.
    pub(super) async fn spend_from_addresses_with<T, Signed>(
        &self,
        source: &impl OutcomeSource,
        begun: BegunAddressSpend,
        inputs: InputSelection,
        sign: impl FnOnce(Admission, InputSelection) -> Signed,
        send: impl AsyncFnOnce(T) -> WalletResult<(OperationId, SpendAnswer)>,
    ) -> WalletResult<Written<PlatformAddressChangeSet>>
    where
        Signed: Future<Output = WalletResult<T>>,
    {
        let BegunAddressSpend { spend, arrival } = begun;
        let admission = self.let_in(arrival).await?;
        let gates = self
            .platform()
            .gates_of_inputs(spend.account_index(), &inputs)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let signed = self
            .sign_admitted(source, admission, &gates, |admission| {
                sign(admission, inputs)
            })
            .await?;
        let (operation, answer) = send(signed).await?;

        // What the proof of the result shows of the addresses is so, whatever became of the
        // spend, and the host is given it now.
        let shown = match &answer {
            SpendAnswer::Waited(Ok(waited)) => self.record_waited_addresses(spend, waited).await,
            SpendAnswer::Waited(Err(_)) | SpendAnswer::RefusedOnArrival(_) => {
                PlatformAddressChangeSet::default()
            }
        };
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
        match sent {
            SentSpend::Executed { answer, by } => Ok(Written {
                value: shown,
                evidence: answer.into_evidence(spend.step(), by),
            }),
            // The node answered the wait, and no proved read shows the transition yet (a node
            // behind the block, or one that keeps no result to look it up by).
            SentSpend::Open {
                answer: SpendAnswer::Waited(Ok(_)),
                ..
            } => Err(unconfirmed(dash_sdk::Error::Generic(format!(
                "the node answered the {noun}'s result, and no proof shows yet that it executed"
            )))),
            // The node's word is no proof, so the record keeps its hold on the addresses.
            SentSpend::Open {
                answer: SpendAnswer::RefusedOnArrival(refusal),
                ..
            } => Err(spend.refused_on_arrival(refusal)),
            // A refusal the wait reported is unconfirmed like any other failed wait: another
            // node may hold the spend.
            SentSpend::Open {
                answer: SpendAnswer::Waited(Err(error)),
                ..
            } => Err(unconfirmed(error)),
        }
    }

    /// Send a signed spend through the wallet's pending operations and wait for its result
    /// ([`Self::send_recorded_and_wait`]).
    pub(super) async fn send_signed_address_spend(
        &self,
        spend: AddressSpend,
        signed: SignedAddressSpend,
    ) -> WalletResult<(OperationId, SpendAnswer)> {
        let SignedAddressSpend {
            raw,
            version,
            reservation,
        } = signed;
        self.send_recorded_and_wait(
            reservation,
            &raw,
            None,
            spend.noun(),
            |error| spend.failure(error),
            version,
        )
        .await
    }

    /// Write what the proof of a result wait shows of the wallet's addresses to its state, and
    /// return what that changed.
    async fn record_waited_addresses(
        &self,
        spend: AddressSpend,
        waited: &WaitedResult,
    ) -> PlatformAddressChangeSet {
        let StateTransitionProofResult::VerifiedAddressInfos(addresses) = &waited.result else {
            tracing::warn!(result = ?waited.result,
                "the proof of an {} shows no address balances", spend.noun());
            return PlatformAddressChangeSet::default();
        };
        let infos = AddressInfos::from_iter(addresses.iter().map(|(&address, info)| {
            (
                address,
                info.map(|(nonce, balance)| AddressInfo {
                    address,
                    nonce,
                    balance,
                }),
            )
        }));
        self.platform()
            .reconcile_address_infos(&infos, waited.wait.metadata.height, spend.noun())
            .await
    }

    /// Write the outcome of a spend from Platform addresses to the wallet's state.
    ///
    /// One that a block holds changed the addresses it names, by what it moved and the fee when
    /// it executed and by the fee alone when it failed: they are read again, proved, and stored.
    /// So they are for one whose outcome is not known, which may have changed them too: the user
    /// is told to check the balance before spending again, and must not be shown the one from
    /// before. Any other outcome changes nothing the wallet tracks.
    pub(crate) async fn apply_address_spend_outcome(
        &self,
        record: &PendingOperation,
        outcome: &OperationState,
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
                let addresses = addresses_of(record)
                    .ok_or_else(|| {
                        PlatformWalletError::PendingOperationStore(format!(
                            "the stored bytes of the operation {} are not the spend from Platform \
                             addresses it was recorded for",
                            record.id
                        ))
                    })
                    .map_err(|error| ApplyError::Handler(Box::new(error)))?;
                let limit = self.sdk().version().drive_abci.query.max_returned_elements as usize;
                for batch in address_lookup_batches(addresses, limit) {
                    let (infos, metadata): (AddressInfos, _) =
                        AddressInfo::fetch_many_with_metadata(self.sdk(), batch, None)
                            .await
                            .map_err(handler)?;
                    // A node behind the block that holds the spend, or that used its nonces,
                    // proves the balances from before it, and storing those would close the
                    // record over stale rows.
                    if metadata.height < *height {
                        return Err(handler(dash_sdk::Error::StaleNode(
                            StaleNodeError::Height {
                                expected_height: *height,
                                received_height: metadata.height,
                                tolerance_blocks: 0,
                            },
                        )));
                    }
                    if !self
                        .platform()
                        .reconcile_address_infos_durably(&infos, metadata.height, "address spend")
                        .await
                    {
                        return Err(ApplyError::NotStored);
                    }
                }
                // Every write answered durable itself.
                Ok(DurablyApplied::nothing_to_store())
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

/// The Platform addresses a spend takes from and pays to, from the bytes its record stores.
fn addresses_of(record: &PendingOperation) -> Option<BTreeSet<PlatformAddress>> {
    match latest_transition(record).ok()? {
        (_, StateTransition::AddressFundsTransfer(transfer), _) => Some(
            transfer
                .inputs()
                .keys()
                .chain(transfer.outputs().keys())
                .copied()
                .collect(),
        ),
        (_, StateTransition::AddressCreditWithdrawal(withdrawal), _) => Some(
            withdrawal
                .inputs()
                .keys()
                .copied()
                .chain(withdrawal.output().map(|(change, _)| *change))
                .collect(),
        ),
        (_, StateTransition::Shield(ShieldTransition::V0(shield)), _) => {
            Some(shield.inputs.keys().copied().collect())
        }
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod fixture;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod withdrawal_tests;
