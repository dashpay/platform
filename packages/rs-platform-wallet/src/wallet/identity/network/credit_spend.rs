//! Signing and sending a transition that spends an identity's credits over its identity nonce, as
//! a pending operation of the wallet: what a withdrawal to a Core address and a transfer to
//! another identity share.

use std::future::{ready, Future};

use dash_sdk::dash_platform_queries::transition::validation::ensure_valid_state_transition_structure;
use dash_sdk::platform::transition::broadcast_request::checked_broadcast_request;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dpp::consensus::ConsensusError;
use dpp::dashcore::Network;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::prelude::{Identifier, IdentityNonce};
use dpp::state_transition::proof_result::{
    StateTransitionProofGuarantee, StateTransitionProofResult,
};
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::{StateTransition, StateTransitionBaseStructureValidation};
use dpp::version::PlatformVersion;

use super::signing_key::{wallet_credit_signing_key, SigningAttempts};
use super::*;
use crate::error::{promote_identity_insufficient_balance_or, PlatformWalletError};
use crate::outbox::crash_point::Stage;
use crate::outbox::kind::{IdentityCreditTransfer, IdentityWithdrawal, OperationKind};
use crate::outbox::record::{IntentKey, OperationId};
use crate::outbox::{Reservation, SendError, Sent, SentDelivery};
use crate::wallet::PlatformWallet;
use crate::write_evidence::{split_wait, WaitResult, WriteStep};
use crate::WalletResult;

/// A spend of an identity's credits that the wallet keeps as a pending operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CreditSpend {
    /// To a Core address.
    Withdrawal(IdentityWithdrawal),
    /// To another identity.
    Transfer(IdentityCreditTransfer),
}

impl CreditSpend {
    /// The identity whose credits are spent.
    pub(crate) fn identity_id(&self) -> &Identifier {
        match self {
            CreditSpend::Withdrawal(withdrawal) => &withdrawal.identity_id,
            CreditSpend::Transfer(transfer) => &transfer.identity_id,
        }
    }

    /// The intent key of the spend: of each sort, one spend of an identity is in flight per
    /// wallet at a time, wherever it goes.
    pub(crate) fn intent_key(&self) -> IntentKey {
        IntentKey::new(match self {
            CreditSpend::Withdrawal(IdentityWithdrawal { identity_id }) => {
                format!("identity-withdrawal:{identity_id}")
            }
            CreditSpend::Transfer(IdentityCreditTransfer { identity_id, .. }) => {
                format!("identity-credit-transfer:{identity_id}")
            }
        })
    }

    fn kind(self) -> OperationKind {
        match self {
            CreditSpend::Withdrawal(withdrawal) => {
                OperationKind::IdentityCreditWithdrawal(withdrawal)
            }
            CreditSpend::Transfer(transfer) => OperationKind::IdentityCreditTransfer(transfer),
        }
    }

    /// What a message calls the spend.
    pub(crate) fn noun(&self) -> &'static str {
        match self {
            CreditSpend::Withdrawal(_) => "withdrawal",
            CreditSpend::Transfer(_) => "credit transfer",
        }
    }

    /// What an error that finds no key to sign the spend with calls it.
    fn transition(&self) -> &'static str {
        match self {
            CreditSpend::Withdrawal(_) => "a credit withdrawal",
            CreditSpend::Transfer(_) => "a credit transfer",
        }
    }

    /// The name of the spend's one state transition where its evidence is written.
    pub(crate) fn step(&self) -> WriteStep {
        match self {
            CreditSpend::Withdrawal(_) => WriteStep::IdentityCreditWithdrawal,
            CreditSpend::Transfer(_) => WriteStep::IdentityCreditTransfer,
        }
    }

    /// What a message says of a spend that failed and paid its fee.
    pub(crate) fn nothing_moved(&self) -> &'static str {
        match self {
            CreditSpend::Withdrawal(_) => "nothing was withdrawn",
            CreditSpend::Transfer(_) => "nothing was transferred",
        }
    }

    /// The error an SDK failure of the spend ends with.
    pub(crate) fn failure(&self, error: dash_sdk::Error) -> PlatformWalletError {
        match self {
            CreditSpend::Withdrawal(_) => promote_identity_insufficient_balance_or(
                error,
                PlatformWalletError::identity_failure("Failed to withdraw credits"),
            ),
            CreditSpend::Transfer(_) => {
                PlatformWalletError::signed_write_failure("Failed to transfer credits")(error)
            }
        }
    }

    /// Refuse `unsigned` when a node at `version` would refuse it for its structure, an amount
    /// out of bounds for one. The verdict is the node's own
    /// ([`StateTransitionBaseStructureValidation::validate_base_structure`]): the rules are
    /// defined once, in `dpp`, and neither copied nor reworded here.
    ///
    /// They read no nonce, key or signature, so they are asked of the spend before it has any. A
    /// node can still refuse it on arrival for what only it knows, the balance for one.
    fn ensure_the_network_takes(
        &self,
        unsigned: &impl StateTransitionBaseStructureValidation,
        network: Network,
        version: &PlatformVersion,
    ) -> WalletResult<()> {
        let verdict = unsigned
            .validate_base_structure(network, version)
            .map_err(|error| self.failure(error.into()))?;
        if verdict.is_valid() {
            Ok(())
        } else {
            Err(self.failure(verdict.into()).before_dispatch())
        }
    }
}

/// A spend of an identity's credits, built and signed and not yet sent: the output of
/// [`IdentityWallet::sign_credit_spend`], the input of
/// [`IdentityWallet::send_signed_credit_spend`]. The split lets the composite sign (the host's
/// signer may prompt) outside the wallet generation's lifecycle gate, which the send takes
/// itself.
pub(crate) struct SignedCreditSpend {
    spend: CreditSpend,
    raw: RawStateTransition,
    version: &'static PlatformVersion,
    settings: Option<PutSettings>,
    /// Its pending operation, recorded and not yet dispatched.
    reservation: Reservation,
}

/// A spend of an identity's credits whose bytes were handed to the network.
pub(crate) struct SentCreditSpend {
    /// Its pending operation, dispatched.
    pub(crate) operation: OperationId,
    pub(crate) answer: SpendAnswer,
}

/// What the network answered a spend it was handed. No answer closes the record.
pub(crate) enum SpendAnswer {
    /// Platform's rules refused it at the first node it reached, and no dispatch before that
    /// one may have been delivered ([`Sent::refusal`]). Its result was not waited for.
    RefusedOnArrival(dash_sdk::Error),
    /// What the result wait answered, or why there is no result. What its proof tells of the
    /// spend is for the operation's kind to say.
    ///
    /// The error can be a consensus refusal too, as the node that answered the wait reports
    /// it. Another node may hold the spend, so without a proof its outcome is not known.
    Waited(Result<WaitedResult, dash_sdk::Error>),
}

impl SpendAnswer {
    /// Why the spend has no result, when that is what was answered.
    pub(crate) fn into_error(self) -> Option<dash_sdk::Error> {
        match self {
            SpendAnswer::RefusedOnArrival(error) => Some(error),
            SpendAnswer::Waited(waited) => waited.err(),
        }
    }
}

/// The proved answer of a result wait.
pub(crate) struct WaitedResult {
    pub(crate) result: StateTransitionProofResult,
    /// The rest of what the wait established: the metadata of its proof and, when the node's
    /// answer carried it, the verified block result of the transition among it. It is what the
    /// spend hands back as its evidence once it is proved executed.
    pub(crate) wait: WaitResult,
}

impl WaitedResult {
    /// The balance the proof shows of the identity that paid.
    pub(crate) fn payer_balance(&self) -> Option<Credits> {
        match &self.result {
            StateTransitionProofResult::VerifiedPartialIdentity(payer)
            | StateTransitionProofResult::VerifiedBalanceTransfer(payer, _) => payer.balance,
            _ => None,
        }
    }
}

impl IdentityWallet {
    /// Build and sign `spend` of `identity`'s credits, and record it as a pending operation
    /// before the host is asked to sign.
    ///
    /// The transition is built here, not by the SDK's own calls, which sign and broadcast in one
    /// go: the signed bytes have to be stored before the first dispatch
    /// ([`Self::send_signed_credit_spend`]). It takes the identity's next nonce, once, whichever
    /// key ends up signing. `unsigned` is the transition with neither nonce nor signature, for
    /// the structure rules, and `build` signs it with the key, the nonce and the protocol
    /// version it is given, in the form a node at that version takes.
    ///
    /// From the record until it is closed, a second spend of the same intent is refused. Dropped
    /// unsent (the signer refused, the caller went away), the reservation withdraws the record.
    /// When nothing was signed, the identity's next transition is offered the nonce.
    pub(super) async fn sign_credit_spend<S, Built>(
        &self,
        spend: CreditSpend,
        identity: &Identity,
        signer: &SigningAttempts<'_, S>,
        settings: Option<PutSettings>,
        unsigned: &impl StateTransitionBaseStructureValidation,
        build: impl Fn(IdentityPublicKey, IdentityNonce, &'static PlatformVersion) -> Built,
    ) -> WalletResult<SignedCreditSpend>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        Built: Future<Output = Result<RawStateTransition, dash_sdk::Error>>,
    {
        let stopped = &self.core.sdk.stopped_key_types();
        let select = || {
            ready(wallet_credit_signing_key(identity, signer, spend.transition(), stopped).cloned())
        };
        // Before the record: an identity with no key to sign with records nothing.
        let first_key = select().await?;
        // Before the record too, and before the signer is asked: a spend the network's structure
        // rules refuse is not sent, so it leaves no record to hold the identity's next one.
        let checked = self.core.sdk.version();
        self.refuse_what_the_network_refuses(&spend, unsigned, checked)
            .await?;

        let reservation = self.reserve_credit_spend(spend).await?;
        self.core.outbox.reached(Stage::Reserved);

        let nonce = self
            .next_identity_nonce(spend.identity_id(), settings, |error| spend.failure(error))
            .await?;
        // The nonce read, or the read of the network's version above, can teach the SDK a
        // newer protocol version, whose rules then apply. Nothing was signed or sent yet: the
        // reservation withdraws the record as it drops.
        let version = self.core.sdk.version();
        let build = &build;
        let signed = async {
            if version.protocol_version != checked.protocol_version {
                spend.ensure_the_network_takes(unsigned, self.core.sdk.network, version)?;
            }
            signer
                .sign_with_a_usable_key_after(first_key, select, |signing_key| async move {
                    build(signing_key, nonce, version)
                        .await
                        .map_err(|error| spend.failure(error))
                })
                .await
        }
        .await;
        let raw = signed.inspect_err(|_| {
            // Nothing that holds the nonce left the wallet. Without this each refusal of the
            // host's signer would leave a gap, and Platform takes a limited number of them.
            self.core
                .sdk
                .reuse_identity_nonce(*spend.identity_id(), nonce);
        })?;
        Ok(SignedCreditSpend {
            spend,
            raw,
            version,
            settings,
            reservation,
        })
    }

    /// Refuse a spend whose structure the network refuses, judged at `checked`, the SDK's
    /// protocol version.
    async fn refuse_what_the_network_refuses(
        &self,
        spend: &CreditSpend,
        unsigned: &impl StateTransitionBaseStructureValidation,
        checked: &PlatformVersion,
    ) -> WalletResult<()> {
        let network = self.core.sdk.network;
        let Err(refusal) = spend.ensure_the_network_takes(unsigned, network, checked) else {
            return Ok(());
        };
        // The SDK may still be at an older protocol version than the network runs, before its
        // first answer or when it is pinned, and the limits differ by version (the maximum
        // withdrawal grew at 16). The network judges by its own, so a refusal stands only once
        // its version agrees. When the network cannot be asked now, the newest version a
        // verified answer has shown this SDK stands in; with none, the refusal stays.
        let runs = match self.network_platform_version_now().await {
            Ok(runs) => Some(runs),
            Err(error) => {
                tracing::debug!(%error,
                    "the network's protocol version could not be read; judging a refused {} by \
                     the newest version a verified answer has shown",
                    spend.noun());
                self.core
                    .sdk
                    .protocol_version_info()
                    .verified_version
                    .and_then(|verified| PlatformVersion::get(verified).ok())
            }
        };
        match runs {
            Some(runs) if runs.protocol_version != checked.protocol_version => {
                spend.ensure_the_network_takes(unsigned, network, runs)
            }
            Some(_) | None => Err(refusal),
        }
    }

    /// Record `spend` as a pending operation, or refuse it while an earlier one of the same
    /// intent is open.
    ///
    /// The lifecycle gate is held across the liveness check and the insert, and released before
    /// the signer is asked: a removal purges the wallet's records under its teardown gate, and a
    /// record inserted after that purge would hold the identity's next spend against a wallet
    /// re-created under the same id.
    async fn reserve_credit_spend(&self, spend: CreditSpend) -> WalletResult<Reservation> {
        let _lifecycle = self.core.generation().payment_guard().await;
        {
            self.core.ledger().read().await.map_err(|_| {
                PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.core.wallet_id))
            })?;
        }
        Ok(self.core.outbox.reserve(
            self.core.wallet_id,
            spend.kind(),
            spend.intent_key(),
            Vec::new(),
        )?)
    }

    /// Send a signed spend through the wallet's pending operations
    /// ([`crate::outbox::Outbox::send_recorded`]) and wait for its result.
    ///
    /// The transition's exact bytes are stored, and its record marked dispatched, before the
    /// first dispatch; a store that cannot write either sends nothing, and nothing is sent for
    /// a removed wallet. The send takes the wallet generation's lifecycle gate itself, so the
    /// caller must not hold it.
    ///
    /// What the wait answered is returned, not judged: the result proof shows the balance of the
    /// identity that paid, not that this transition executed, which only the receipt that may
    /// come with it does. [`crate::outbox::Outbox::resolve`] alone closes the record. A node that
    /// refused the transition is not waited on when its refusal is the reason the send ended
    /// ([`result_unless_refused`]).
    pub(crate) async fn send_signed_credit_spend(
        &self,
        wallet: &PlatformWallet,
        signed: SignedCreditSpend,
    ) -> WalletResult<SentCreditSpend> {
        let SignedCreditSpend {
            spend,
            raw,
            version,
            settings,
            reservation,
        } = signed;
        let noun = spend.noun();
        let operation = reservation.id();
        let sent = self
            .core
            .outbox
            .send_recorded(&self.core.sdk, wallet, reservation, &raw, settings, version)
            .await;
        let (delivery, refusal) = match sent {
            Ok(Sent {
                id,
                hash,
                delivery,
                refusal,
            }) => {
                if id != operation || hash != raw.id() {
                    return Err(unconfirmed(dash_sdk::Error::Generic(format!(
                        "the recorded {noun} does not match the submission"
                    ))));
                }
                (delivery, refusal)
            }
            Err(SendError::NeverSent(error)) => return Err(spend.failure(error).before_dispatch()),
            Err(SendError::WalletRemoved) => {
                return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                    self.core.wallet_id,
                )))
            }
            Err(
                error @ (SendError::NotReplayable | SendError::Store(_) | SendError::OtherWallet),
            ) => {
                return Err(
                    PlatformWalletError::PendingOperationStore(error.to_string()).before_dispatch(),
                )
            }
            // Nothing was sent, but the record stays and its bytes may be sent later: not a
            // transition that never left the wallet, and no result to wait for now.
            Err(SendError::NotWithdrawn { never_sent, store }) => {
                tracing::warn!(%operation, error = %store,
                    "an unsent {noun} could not be withdrawn from the pending operations; \
                     it may be sent later");
                return Err(unconfirmed(dash_sdk::Error::Generic(format!(
                    "the {noun} was not sent ({never_sent}), but its record could not be \
                     withdrawn and its bytes may be sent later"
                ))));
            }
            Err(SendError::StoreAfterDispatch(error)) => (
                SentDelivery::MaybeDelivered(dash_sdk::Error::Generic(error.to_string())),
                None,
            ),
        };
        let answer = result_unless_refused(operation, noun, delivery, refusal, || async {
            self.core
                .sdk
                .wait_for_raw_outcome_in_version(
                    &raw,
                    StateTransitionProofGuarantee::AffectedState,
                    settings,
                    version,
                )
                .await
                .map(|wait| {
                    let (result, wait) = split_wait(wait);
                    WaitedResult { result, wait }
                })
        })
        .await;
        Ok(SentCreditSpend { operation, answer })
    }
}

/// What a sent spend was answered: its result, from `wait`, or the refusal its send ended with.
///
/// `wait` does not run when `refusal` is the reason the send ended ([`Sent::refusal`]): the only
/// node the bytes reached answered with it, so no node holds a result to wait for. The answer is
/// not proved, so the record stays as it is.
///
/// A refusal that is not the reason can be the effect of an earlier dispatch that was delivered
/// (the nonce it used), so it is not the answer, and the result is waited for.
async fn result_unless_refused<Fut>(
    operation: OperationId,
    noun: &str,
    delivery: SentDelivery,
    refusal: Option<Box<ConsensusError>>,
    wait: impl FnOnce() -> Fut,
) -> SpendAnswer
where
    Fut: Future<Output = Result<WaitedResult, dash_sdk::Error>>,
{
    match delivery {
        SentDelivery::Admitted => {}
        SentDelivery::MaybeDelivered(error) if refusal.is_some() => {
            return SpendAnswer::RefusedOnArrival(error)
        }
        SentDelivery::MaybeDelivered(error) => {
            tracing::warn!(%operation, %error,
                "the broadcast of a {noun} may have been delivered; waiting for its result");
        }
    }
    SpendAnswer::Waited(wait().await)
}

/// The bytes to send of `signed`, which carries its signature in its body, checked as a node at
/// `version` checks them on arrival.
pub(super) fn legacy_form(
    signed: &StateTransition,
    version: &PlatformVersion,
) -> Result<RawStateTransition, dash_sdk::Error> {
    ensure_valid_state_transition_structure(signed, version)?;
    Ok(RawStateTransition {
        transaction: checked_broadcast_request(signed, version)?.state_transition,
        witness: None,
    })
}

/// A transition that was handed to the network and whose outcome is not known.
pub(crate) fn unconfirmed(error: dash_sdk::Error) -> PlatformWalletError {
    PlatformWalletError::Sdk(if error.is_state_transition_result_unconfirmed() {
        error
    } else {
        dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(error))
    })
}

#[cfg(test)]
mod tests;
