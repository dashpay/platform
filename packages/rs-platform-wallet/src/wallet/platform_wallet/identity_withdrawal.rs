//! A withdrawal of an identity's credits to a Core address, sent as a pending operation: the
//! composite a host calls, and what tells the withdrawal's own outcome and writes it.

use std::future::Future;
use std::time::Duration;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::error::StaleNodeError;
use dash_sdk::platform::documents::document_query::DocumentQuery;
use dash_sdk::platform::identity_withdrawals::IdentityWithdrawal as IdentityWithdrawalDocument;
use dash_sdk::platform::transition::broadcast_request::decode_submission;
use dash_sdk::platform::{Document, Fetch};
use dash_sdk::query_types::IdentityBalance;
use dashcore::Address as DashAddress;
use dpp::identity::core_script::CoreScript;
use dpp::prelude::IdentityNonce;
use dpp::state_transition::identity_credit_withdrawal_transition::accessors::IdentityCreditWithdrawalTransitionAccessorsV0;
use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::StateTransition;
use dpp::system_data_contracts::withdrawals_contract;
use dpp::system_data_contracts::withdrawals_contract::v1::document_types::withdrawal;
use dpp::version::PlatformVersion;

use super::*;
use crate::broadcast_outcome::carries_consensus_rejection;
use crate::outbox::kind::{
    ApplyError, Attribution, DurablyApplied, Evidence, IdentityWithdrawal, OperationKind,
};
use crate::outbox::record::{DispatchState, OperationId, OperationState, PendingOperation};
use crate::outbox::resolve::{OutcomeSource, Resolution};
use crate::wallet::identity::network::{
    unconfirmed_withdrawal, withdrawal_failure, withdrawal_intent_key, SentWithdrawal,
    WaitedWithdrawal, WithdrawalAnswer,
};
use crate::write_evidence::{AbsentWait, WriteEvidence, WriteStep, Written};
use crate::WalletResult;

/// How long after the bytes of a withdrawal no node admitted were last handed to the network
/// its nonce is left alone, before the identity's next transition is given it
/// ([`PlatformWallet::unadmitted_withdrawal_nonce`]): long enough for a send that is
/// still under way to end, and for a node that takes the bytes after all to put them in a
/// block.
const UNADMITTED_WITHDRAWAL_SETTLE_TIME: Duration = Duration::from_secs(60);

/// What is known of the last send of a withdrawal whose nonce may be given to the identity's
/// next transition ([`PlatformWallet::free_withdrawal_nonce`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LastSend {
    /// It is over: a node answered it with a consensus refusal, and no dispatch before that
    /// one may have been delivered ([`WithdrawalAnswer::RefusedOnArrival`]).
    RefusedJustNow,
    /// Whatever the record says of it, judged at this time, in seconds since the Unix epoch.
    AsRecordedAt(u64),
}

/// The nonce of an open withdrawal no node admitted, found free for the identity's next
/// transition ([`PlatformWallet::unadmitted_withdrawal_nonce`]).
#[derive(Debug, Clone, Copy)]
pub(crate) struct UnadmittedWithdrawalNonce {
    operation: OperationId,
    identity_id: Identifier,
    nonce: IdentityNonce,
}

impl PlatformWallet {
    /// Withdraw `amount` credits of the identity `identity_id`, which this wallet manages, to
    /// the Core address `to_address`, signing with `signer`.
    ///
    /// The withdrawal is a pending operation. Its signed bytes are stored before they are first
    /// sent, the same bytes are what is sent again after a restart, and its record is closed
    /// only once proved reads show what became of it and the identity's balance is stored.
    /// While the record is open, a second withdrawal of the same identity is refused.
    ///
    /// # Errors
    ///
    /// - [`PlatformWalletError::PendingOperationInProgress`]: an earlier withdrawal of this
    ///   identity was sent and its outcome is not known yet. Nothing was signed.
    /// - [`PlatformWalletError::EarlierOperationExecuted`]: an earlier withdrawal of this
    ///   identity, whose outcome the caller had not heard, turns out to have executed. Nothing
    ///   was signed; asking again withdraws again.
    /// - [`PlatformWalletError::EarlierOperationUnattributed`]: an earlier withdrawal of this
    ///   identity was closed by this call with nothing to show whether it executed. Nothing
    ///   was signed; the refusal is made once, and asking again withdraws.
    /// - [`PlatformWalletError::PendingOperationStore`]: the record could not be written, so
    ///   nothing was sent.
    /// - An unconfirmed result ([`dash_sdk::Error::StateTransitionResultUnconfirmed`]): the
    ///   withdrawal was sent and no proof shows its outcome yet, whatever the node answered
    ///   the result wait. Its record stays open and the wallet keeps looking; the host hears
    ///   of it when it is resolved.
    /// - A node's own refusal of the transition as it arrived is returned as it is, unless an
    ///   earlier dispatch of the same bytes may have been delivered: the result is then waited
    ///   for, and is unconfirmed as above when nothing proves it. The refusal is not proved, so
    ///   the record stays open until proved reads settle it or the user gives up on it. The
    ///   identity's next transition signs over the refused withdrawal's nonce
    ///   ([`Self::unadmitted_withdrawal_nonce`]), and once that one executed the reads
    ///   show that the withdrawal no longer can.
    ///
    /// # The evidence
    ///
    /// A withdrawal succeeds once proved reads show that it executed; its result wait decides
    /// nothing. The evidence ([`WriteStep::IdentityCreditWithdrawal`]) is what that wait
    /// established when it returned a verified result, and
    /// [`AbsentWait::ProvedByLaterRead`] when it returned none.
    pub async fn withdraw_identity_credits<S>(
        &self,
        identity_id: &Identifier,
        amount: u64,
        to_address: &DashAddress,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<()>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        self.withdraw_identity_credits_with(
            self.sdk(),
            identity_id,
            self.identity()
                .sign_withdrawal(identity_id, amount, to_address, signer, settings),
            async |signed| self.identity().send_signed_withdrawal(self, signed).await,
        )
        .await
    }

    /// A withdrawal of `identity_id` around its two steps, neither started: `sign` (build and
    /// sign, where the host's signer may prompt) and `send` (broadcast and result wait), with
    /// the proved reads coming from `source`.
    ///
    /// Neither step runs under the lifecycle gate: `sign` may await the host, and the real
    /// `send` and the resolution take the gate themselves. A seam so a test can script the
    /// proved reads and the steps.
    pub(crate) async fn withdraw_identity_credits_with<T>(
        &self,
        source: &impl OutcomeSource,
        identity_id: &Identifier,
        sign: impl Future<Output = WalletResult<T>>,
        send: impl AsyncFnOnce(T) -> WalletResult<SentWithdrawal>,
    ) -> WalletResult<Written<()>> {
        let removed =
            || PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id()));
        if !self.core().is_current_generation().await {
            return Err(removed());
        }
        // An earlier withdrawal of this identity whose outcome is not known is settled first:
        // while it may still execute, a second one would be a second payment.
        self.settle_earlier_operations_from(source, Some(&withdrawal_intent_key(identity_id)), &[])
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        // Nothing reached the network before `send`: an error building or signing the
        // withdrawal is a refusal before dispatch, keeping its diagnostic.
        let signed = sign.await.map_err(PlatformWalletError::before_dispatch)?;
        if !self.core().is_current_generation().await {
            return Err(removed());
        }
        let SentWithdrawal { operation, answer } = send(signed).await?;

        // The same proved reads a restart resolves the record from. The result wait decides
        // nothing: its proof shows the identity's balance, not that this transition executed.
        let resolved = self.outbox().resolve(source, self, operation, None).await;
        let nonce_proved_unused = matches!(resolved, Ok(Resolution::StillPossible));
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
                let step = WriteStep::IdentityCreditWithdrawal;
                return Ok(Written {
                    value: (),
                    evidence: match answer {
                        WithdrawalAnswer::Waited(Ok(waited)) => {
                            WriteEvidence::waited(step, waited.wait)
                        }
                        WithdrawalAnswer::Waited(Err(_))
                        | WithdrawalAnswer::RefusedOnArrival(_) => {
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
                    answer.into_error(),
                    format!(
                        "the withdrawal was included in block {height} with error code {code}; \
                         its fee was paid and nothing was withdrawn"
                    ),
                ));
            }
            Ok(Resolution::Closed(OperationState::CannotLand { .. })) => {
                return Err(proved_failure(
                    answer.into_error(),
                    "the withdrawal did not execute and no longer can".to_string(),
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
                    "a withdrawal's outcome is not proved and stored yet");
            }
            Err(error) => {
                tracing::warn!(%operation, %error, "a withdrawal could not be resolved yet");
            }
        }
        match answer {
            // The node answered the wait, and no proved read shows the withdrawal yet (a node
            // behind the block). The wait's proof shows the identity's balance, which is
            // stored, not that this transition executed: the outcome is still unconfirmed.
            WithdrawalAnswer::Waited(Ok(WaitedWithdrawal {
                proved_balance,
                wait,
            })) => {
                if let Some(balance) = proved_balance {
                    let metadata = wait.metadata;
                    let lifecycle = self.core().generation_payment_guard().await;
                    if self.core().is_current_generation().await {
                        self.identity()
                            .record_proved_balance(identity_id, balance, metadata, &lifecycle)
                            .await;
                    }
                }
                Err(unconfirmed_withdrawal(dash_sdk::Error::Generic(
                    "the node answered the withdrawal's result, and no proof shows yet that it \
                     executed"
                        .to_string(),
                )))
            }
            WithdrawalAnswer::RefusedOnArrival(refusal) => {
                // The node's word is no proof, so the record keeps its hold. What ends the hold
                // is the nonce being used, and the identity's next transition is given it.
                if nonce_proved_unused {
                    if let Some(free) =
                        self.free_withdrawal_nonce(operation, LastSend::RefusedJustNow)
                    {
                        self.give_nonce_to_next_transition(free);
                    }
                }
                Err(withdrawal_failure(refusal))
            }
            // A refusal the wait reported is unconfirmed like any other failed wait: another
            // node may hold the withdrawal.
            WithdrawalAnswer::Waited(Err(error)) => Err(unconfirmed_withdrawal(error)),
        }
    }

    /// The nonce of the open withdrawal `operation`, when the identity's next transition may
    /// sign over it ([`Self::give_nonce_to_next_transition`]): no node admitted the withdrawal,
    /// and a proved read just showed that it may still execute, so its nonce is unused.
    ///
    /// A withdrawal a node refuses when it arrives (an amount below the minimum, a balance
    /// that does not cover it) keeps its record: the refusal is no proof, and the signed
    /// bytes could execute later, after a top-up for one. While the record is open every
    /// further withdrawal of the identity is refused, and the record closes once proved reads
    /// show its nonce used and its document absent. Left alone the SDK never hands that nonce
    /// out again, so nothing would use it until the identity had made 24 more transitions.
    ///
    /// Nothing is settled here, and nothing is called settled: the record stays as it is.
    /// Platform executes one transition per identity nonce, so of the withdrawal and the
    /// transition that takes its nonce at most one executes, and the same proved reads as
    /// before tell which. The next withdrawal is still refused until they have.
    ///
    /// Only for a withdrawal no node admitted. One a node admitted is expected to execute,
    /// and a transition on its nonce would compete with it. The same distance is kept from
    /// bytes that may be on their way: at `now`, they must have been handed to the network
    /// [`UNADMITTED_WITHDRAWAL_SETTLE_TIME`] ago or longer. An operation of another kind is
    /// left as it is.
    ///
    /// A pass that sends the bytes again asks before it sends, because the send moves the
    /// time they were last handed to the network, and gives the nonce after, unless a node
    /// admitted them.
    pub(crate) fn unadmitted_withdrawal_nonce(
        &self,
        operation: OperationId,
        now: u64,
    ) -> Option<UnadmittedWithdrawalNonce> {
        self.free_withdrawal_nonce(operation, LastSend::AsRecordedAt(now))
    }

    /// Have the identity's next transition sign over `free`
    /// ([`dash_sdk::Sdk::reuse_identity_nonce`]).
    pub(crate) fn give_nonce_to_next_transition(&self, free: UnadmittedWithdrawalNonce) {
        let UnadmittedWithdrawalNonce {
            operation,
            identity_id,
            nonce,
        } = free;
        tracing::debug!(%operation, identity = %identity_id, nonce,
            "the identity's next transition is given the nonce of a withdrawal no node admitted");
        self.sdk().reuse_identity_nonce(identity_id, nonce);
    }

    /// [`Self::unadmitted_withdrawal_nonce`], for a send known to be over because the node's
    /// refusal just came back, or for one judged by what the record says of it.
    fn free_withdrawal_nonce(
        &self,
        operation: OperationId,
        last_send: LastSend,
    ) -> Option<UnadmittedWithdrawalNonce> {
        let record = match self.outbox().store().get(operation) {
            Ok(Some(record)) => record,
            // Closed or purged since it was resolved.
            Ok(None) => return None,
            // A later look asks again.
            Err(error) => {
                tracing::warn!(%operation, %error,
                    "an open withdrawal could not be read, so its nonce stays unused for now");
                return None;
            }
        };
        let withdrawal = match &record.kind {
            OperationKind::IdentityCreditWithdrawal(withdrawal) => withdrawal,
            // It spends address nonces, and there is no transition to give one to: while the
            // record is open, its gates refuse every other spend from those addresses.
            OperationKind::IdentityTopUpFromAddresses(_) => return None,
            // Its asset lock pays, and it spends no nonce.
            OperationKind::IdentityCreateFromAssetLock(_) => return None,
            #[cfg(any(test, feature = "test-utils"))]
            OperationKind::Probe(_) => return None,
        };
        if record.wallet_id != self.wallet_id()
            || !record.is_open()
            || record.state != OperationState::Dispatched
            || record
                .attempts
                .iter()
                .any(|attempt| attempt.dispatch != DispatchState::MaybeSent)
        {
            return None;
        }
        if let LastSend::AsRecordedAt(now) = last_send {
            let last_sent = record.last_attempt_at.unwrap_or(record.created_at);
            if now.saturating_sub(last_sent) < UNADMITTED_WITHDRAWAL_SETTLE_TIME.as_secs() {
                return None;
            }
        }
        let Some(signed) = signed_withdrawal(&record) else {
            tracing::error!(%operation, identity = %withdrawal.identity_id,
                "the stored bytes of a withdrawal do not decode to a withdrawal, so its nonce \
                 stays unused");
            return None;
        };
        if signed.identity_id() != withdrawal.identity_id {
            tracing::error!(%operation, identity = %withdrawal.identity_id,
                signed_for = %signed.identity_id(),
                "the stored bytes of a withdrawal are another identity's, so its nonce stays \
                 unused");
            return None;
        }
        Some(UnadmittedWithdrawalNonce {
            operation,
            identity_id: withdrawal.identity_id,
            nonce: signed.nonce(),
        })
    }

    /// Whether `evidence` shows that the withdrawal the record holds executed.
    ///
    /// A withdrawal that executes stores a `withdrawal` document whose id comes from the
    /// identity, the nonce and the output script ([`withdrawal_document_id`]). Once the nonce is
    /// used, by this transition or by another on the same nonce, a proved read of that document
    /// at or above the height the nonce was used by tells the two apart: present with the
    /// signed amount and Core fee rate, the withdrawal executed; absent, it did not.
    ///
    /// The document's owner may delete it once the withdrawal reached a final status. A record
    /// still unresolved by then would read the withdrawal as not executed. This wallet deletes
    /// no withdrawal document, and the resume loop resolves a record long before Core
    /// completes the payout, so this is accepted.
    pub(crate) async fn attribute_identity_withdrawal(
        &self,
        withdrawal: &IdentityWithdrawal,
        record: &PendingOperation,
        evidence: Evidence<'_>,
    ) -> Result<Attribution, PlatformWalletError> {
        let consumed_by_height = match evidence {
            Evidence::GatesConsumed { consumed_by_height } => consumed_by_height,
            // The wait's proof shows the identity's balance, not that this transition ran, and
            // the nonce always gives a generic answer.
            Evidence::WaitProof { .. } | Evidence::NoGenericAnswer => {
                return Ok(Attribution::Unknown)
            }
        };
        let Some(signed) = signed_withdrawal(record) else {
            tracing::error!(operation = %record.id,
                "the stored bytes of a withdrawal do not decode to a withdrawal");
            return Ok(Attribution::Unknown);
        };
        // Without a script Drive pays the identity's own key, which the bytes do not name.
        let (Some(output_script), true) = (
            signed.output_script(),
            signed.identity_id() == withdrawal.identity_id,
        ) else {
            return Ok(Attribution::Unknown);
        };
        let (stored, metadata) =
            read_withdrawal_document(self.sdk(), &signed, &output_script).await?;
        // A node behind the block that used the nonce shows the documents from before it,
        // which tells nothing. Asked again, however old the record is.
        if metadata.height < consumed_by_height {
            tracing::debug!(identity = %withdrawal.identity_id, consumed_by_height,
                proved_at = metadata.height,
                "the withdrawal document was read before the block that used the nonce");
            return Ok(Attribution::ReadBehind);
        }
        Ok(
            if stored.is_some_and(|stored| is_stored_by(&stored, &signed)) {
                Attribution::Landed {
                    height: metadata.height,
                }
            } else {
                Attribution::NotLanded
            },
        )
    }

    /// Write the outcome of the withdrawal `withdrawal` to the wallet's state.
    ///
    /// A withdrawal a block holds changed the identity's balance, by the amount and the fee
    /// when it executed and by the fee alone when it failed: the balance is read again,
    /// proved, and stored. Any other outcome changes nothing the wallet tracks.
    pub(crate) async fn apply_identity_withdrawal_outcome(
        &self,
        withdrawal: &IdentityWithdrawal,
        outcome: &OperationState,
        lifecycle: &RwLockReadGuard<'_, ()>,
    ) -> Result<DurablyApplied, ApplyError> {
        match outcome {
            OperationState::Landed { height, .. } | OperationState::FailedPaid { height, .. } => {
                let handler = |error: dash_sdk::Error| {
                    ApplyError::Handler(Box::new(PlatformWalletError::from(error)))
                };
                let (balance, metadata) =
                    IdentityBalance::fetch_with_metadata(self.sdk(), withdrawal.identity_id, None)
                        .await
                        .map_err(handler)?;
                let balance = balance.ok_or_else(|| {
                    ApplyError::Handler(Box::new(PlatformWalletError::IdentityBalanceUnavailable(
                        withdrawal.identity_id,
                    )))
                })?;
                // A node behind the block that holds the withdrawal proves the balance from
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
                    .record_proved_balance(&withdrawal.identity_id, balance, metadata, lifecycle)
                    .await;
                if stored {
                    // The write answered durable itself.
                    Ok(DurablyApplied::nothing_to_store())
                } else {
                    Err(ApplyError::NotStored)
                }
            }
            OperationState::CannotLand { .. }
            | OperationState::Unattributed { .. }
            | OperationState::Abandoned => Ok(DurablyApplied::nothing_to_store()),
            // Not outcomes: nothing to write, and nothing to close.
            OperationState::Recorded
            | OperationState::Dispatched
            | OperationState::AttemptFailedPaid { .. } => Err(ApplyError::NotStored),
        }
    }
}

/// The error of a withdrawal proved not to have withdrawn anything, as `proved` words it.
///
/// A consensus refusal a node answered, on arrival or to the result wait, names the reason,
/// and is returned as it is, so a host still gets its typed error. Any other wait error says
/// less than the proof does and is kept only as a detail.
fn proved_failure(answered: Option<dash_sdk::Error>, proved: String) -> PlatformWalletError {
    withdrawal_failure(match answered {
        Some(refusal) if carries_consensus_rejection(&refusal) => refusal,
        Some(error) => {
            dash_sdk::Error::Generic(format!("{proved} (the result wait answered: {error})"))
        }
        None => dash_sdk::Error::Generic(proved),
    })
}

/// The withdrawal the record's latest attempt was signed as, from its stored bytes.
fn signed_withdrawal(record: &PendingOperation) -> Option<IdentityCreditWithdrawalTransition> {
    let attempt = record.attempts.last()?;
    let version = PlatformVersion::get(attempt.protocol_version).ok()?;
    let raw = RawStateTransition {
        transaction: attempt.bytes.clone(),
        witness: attempt.witness.clone(),
    };
    match decode_submission(&raw, version).ok()? {
        StateTransition::IdentityCreditWithdrawal(withdrawal) => Some(withdrawal),
        _ => None,
    }
}

/// A proved read of the `withdrawal` document that `signed` stores when it executes and pays
/// `output_script`, with the metadata of the read. One that is there is `signed`'s own only
/// when [`is_stored_by`] says so.
pub(crate) async fn read_withdrawal_document(
    sdk: &dash_sdk::Sdk,
    signed: &IdentityCreditWithdrawalTransition,
    output_script: &CoreScript,
) -> WalletResult<(Option<IdentityWithdrawalDocument>, ResponseMetadata)> {
    let document_id = withdrawal_document_id(&signed.identity_id(), signed.nonce(), output_script);
    let contract = sdk
        .fetch_system_data_contract(withdrawals_contract::ID)
        .await?
        .ok_or_else(|| {
            dash_sdk::Error::MissingDependency(
                "withdrawals contract".to_string(),
                format!("{}", withdrawals_contract::ID),
            )
        })?;
    let query = DocumentQuery::new(contract, withdrawal::NAME)
        .map_err(dash_sdk::Error::from)?
        .with_document_id(&document_id);
    let (document, metadata) = Document::fetch_with_metadata(sdk, query, None).await?;
    let stored = document
        .map(|document| IdentityWithdrawalDocument::try_from_document(&document, sdk.network))
        .transpose()?;
    Ok((stored, metadata))
}

/// Whether `signed` stored the document `stored`, found under its id. Another withdrawal on
/// the same nonce to the same script has the same id; only one of the two executed, and the
/// amounts tell which.
pub(crate) fn is_stored_by(
    stored: &IdentityWithdrawalDocument,
    signed: &IdentityCreditWithdrawalTransition,
) -> bool {
    stored.amount == signed.amount() && stored.core_fee_per_byte == signed.core_fee_per_byte()
}

/// The id of the `withdrawal` document an identity credit withdrawal stores when it executes.
///
/// Drive derives it in `IdentityCreditWithdrawalTransitionActionV0`, for both versions of the
/// transition, from the nonce in big-endian bytes followed by the output script. This must
/// stay the same derivation.
pub(crate) fn withdrawal_document_id(
    identity_id: &Identifier,
    nonce: IdentityNonce,
    output_script: &CoreScript,
) -> Identifier {
    let mut entropy = nonce.to_be_bytes().to_vec();
    entropy.extend_from_slice(output_script.as_bytes());
    Document::generate_document_id_v0(
        &withdrawals_contract::ID,
        identity_id,
        withdrawal::NAME,
        &entropy,
    )
}

#[cfg(test)]
pub(crate) mod tests;
