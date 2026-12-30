//! Withdraw credits from an identity.

use super::signing_key::SignerRef;
use crate::WalletResult;
use std::future::ready;

use dashcore::Address as DashAddress;
use dpp::consensus::ConsensusError;
use dpp::dashcore::Network;
use dpp::fee::Credits;
use dpp::identity::core_script::CoreScript;
use dpp::identity::Identity;
use dpp::identity::IdentityPublicKey;
use dpp::identity::Purpose;
use dpp::prelude::{Identifier, UserFeeIncrease};
use dpp::state_transition::identity_credit_withdrawal_transition::methods::{
    validate_withdrawal_output_script, IdentityCreditWithdrawalTransitionMethodsV0,
    PreferredKeyPurposeForSigningWithdrawal,
};
use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use dpp::state_transition::proof_result::{
    StateTransitionProofGuarantee, StateTransitionProofResult,
};
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::StateTransitionBaseStructureValidation;
use dpp::version::PlatformVersion;
use dpp::withdrawal::Pooling;

use dpp::identity::signer::Signer;

use dash_sdk::dash_platform_queries::transition::validation::ensure_valid_state_transition_structure;
use dash_sdk::platform::identity_withdrawals::IdentityWithdrawal as IdentityWithdrawalDocument;
use dash_sdk::platform::transition::broadcast_request::checked_broadcast_request;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::withdraw_from_identity::WithdrawFromIdentityWithWaitResult;
use dash_sdk::platform::transition::DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE;

use crate::error::{promote_identity_insufficient_balance_or, PlatformWalletError};
use crate::outbox::crash_point::Stage;
use crate::outbox::kind::{IdentityWithdrawal, OperationKind};
use crate::outbox::record::{IntentKey, OperationId};
use crate::outbox::{Reservation, SendError, Sent, SentDelivery};
use crate::wallet::PlatformWallet;
use crate::write_evidence::{split_wait, WaitResult, WriteStep, Written};

use super::key_selection::{
    check_signing_key_eligibility, SigningScope, PLATFORM_SIGNING_KEY_TYPES,
};
use super::signing_key::{
    credit_signing_key, wallet_credit_signing_key, SigningAttempts, CREDIT_SIGNING_LEVELS,
};
use super::*;

impl IdentityWallet {
    /// Build and sign a withdrawal of `amount` credits of `identity_id` to `to_address`, and
    /// record it as a pending operation before the host is asked to sign.
    ///
    /// The transition is built here, not by the SDK's `withdraw`, which signs and broadcasts
    /// in one call: the signed bytes have to be stored before the first dispatch
    /// ([`Self::send_signed_withdrawal`]). It pays the SDK's
    /// [`DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE`] and takes the identity's next nonce, once,
    /// whichever key ends up signing.
    ///
    /// From the record until it is closed, a second withdrawal of this identity is refused.
    /// Dropped unsent (the signer refused, the caller went away), the reservation withdraws
    /// the record.
    pub(crate) async fn sign_withdrawal<S>(
        &self,
        identity_id: &Identifier,
        amount: u64,
        to_address: &DashAddress,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<SignedWithdrawal>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let identity = self.identity_snapshot(identity_id).await?;

        let signer = &SigningAttempts::new(signer);
        let identity = &identity;
        let stopped = &self.core.sdk.stopped_key_types();
        let select = || {
            ready(
                wallet_credit_signing_key(identity, signer, "a credit withdrawal", stopped)
                    .cloned(),
            )
        };
        // Before the record: an identity with no key to sign with records nothing.
        let first_key = select().await?;
        let output_script = CoreScript::new(to_address.script_pubkey());
        let user_fee_increase = settings
            .and_then(|settings| settings.user_fee_increase)
            .unwrap_or_default();
        // Before the record too, and before the signer is asked: a withdrawal the network's
        // structure rules refuse is not sent, so it leaves no record to hold the identity's
        // next withdrawal.
        let structure = WithdrawalStructure {
            identity_id: *identity_id,
            amount,
            output_script: &output_script,
            user_fee_increase,
            network: self.core.sdk.network,
        };
        let checked = self.core.sdk.version();
        if let Err(refusal) = structure.ensure_the_network_takes_it(checked) {
            // The SDK may still be at an older protocol version than the network runs, before
            // its first answer or when it is pinned, and the limits differ by version (the
            // maximum grew at 16). The network judges by its own, so a refusal stands only once
            // its version agrees. When the network cannot be asked now, the newest version a
            // verified answer has shown this SDK stands in; with none, the refusal stays.
            let network = match self.network_platform_version_now().await {
                Ok(network) => Some(network),
                Err(_) => self
                    .core
                    .sdk
                    .protocol_version_info()
                    .verified_version
                    .and_then(|verified| PlatformVersion::get(verified).ok()),
            };
            match network {
                Some(network) if network.protocol_version != checked.protocol_version => {
                    structure.ensure_the_network_takes_it(network)?
                }
                Some(_) | None => return Err(refusal),
            }
        }

        // The lifecycle gate is held across the liveness check and the insert, and released
        // before the signer is asked: a removal purges the wallet's records under its teardown
        // gate, and a record inserted after that purge would hold the identity's withdrawal
        // against a wallet re-created under the same id.
        let reservation = {
            let _lifecycle = self.core.generation().payment_guard().await;
            {
                self.core.ledger().read().await.map_err(|_| {
                    PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.core.wallet_id))
                })?;
            }
            self.core.outbox.reserve(
                self.core.wallet_id,
                OperationKind::IdentityCreditWithdrawal(IdentityWithdrawal {
                    identity_id: *identity_id,
                }),
                withdrawal_intent_key(identity_id),
                Vec::new(),
            )?
        };
        self.core.outbox.reached(Stage::Reserved);

        let nonce = self
            .core
            .sdk
            .get_identity_nonce(*identity_id, true, settings)
            .await
            .map_err(withdrawal_failure)?;
        // The nonce read, or the read of the network's version above, can teach the SDK a
        // newer protocol version, whose rules then apply. Nothing was signed or sent yet: the
        // reservation withdraws the record as it drops.
        let version = self.core.sdk.version();
        if version.protocol_version != checked.protocol_version {
            structure.ensure_the_network_takes_it(version)?;
        }
        let output_script = &output_script;
        let state_transition = signer
            .sign_with_a_usable_key_after(first_key, select, |signing_key| async move {
                let state_transition = IdentityCreditWithdrawalTransition::try_from_identity(
                    identity,
                    Some(output_script.clone()),
                    amount,
                    Pooling::Never,
                    DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE,
                    user_fee_increase,
                    SignerRef(signer),
                    Some(&signing_key),
                    PreferredKeyPurposeForSigningWithdrawal::TransferPreferred,
                    nonce,
                    version,
                    None,
                )
                .await
                .map_err(|e| withdrawal_failure(e.into()))?;
                ensure_valid_state_transition_structure(&state_transition, version)
                    .map_err(|e| withdrawal_failure(e.into()))?;
                Ok::<_, PlatformWalletError>(state_transition)
            })
            .await?;
        let request =
            checked_broadcast_request(&state_transition, version).map_err(withdrawal_failure)?;
        Ok(SignedWithdrawal {
            raw: RawStateTransition {
                transaction: request.state_transition,
                witness: (!request.witness.is_empty()).then_some(request.witness),
            },
            version,
            settings,
            reservation,
        })
    }

    /// Send a signed withdrawal through the wallet's pending operations
    /// ([`crate::outbox::Outbox::send_recorded`]) and wait for its result.
    ///
    /// The transition's exact bytes are stored, and its record marked dispatched, before the
    /// first dispatch; a store that cannot write either sends nothing, and nothing is sent for
    /// a removed wallet. The send takes the wallet generation's lifecycle gate itself, so the
    /// caller must not hold it.
    ///
    /// What the wait answered is returned, not judged: a withdrawal's result proof shows the
    /// identity's balance, not that this transition executed, so the record is closed only by
    /// the proved reads of [`crate::outbox::Outbox::resolve`].
    ///
    /// A node that refuses the withdrawal by Platform's rules as it arrives is not waited on
    /// when its refusal is the reason the send ended ([`Sent::refusal`]). A refusal that
    /// follows a dispatch that may have been delivered can be the effect of that delivery, so
    /// the result is waited for, as after any other send that may have been delivered.
    pub(crate) async fn send_signed_withdrawal(
        &self,
        wallet: &PlatformWallet,
        signed: SignedWithdrawal,
    ) -> WalletResult<SentWithdrawal> {
        let SignedWithdrawal {
            raw,
            version,
            settings,
            reservation,
        } = signed;
        let operation = reservation.id();
        let sent = self
            .core
            .outbox
            .send_recorded(&self.core.sdk, wallet, reservation, &raw, settings, version)
            .await;
        let maybe_delivered = match sent {
            Ok(Sent {
                id,
                hash,
                delivery,
                refusal,
            }) => {
                if id != operation || hash != raw.id() {
                    return Err(unconfirmed(dash_sdk::Error::Generic(
                        "the recorded withdrawal does not match the submission".to_string(),
                    )));
                }
                match delivery {
                    SentDelivery::Admitted => None,
                    // No other node was given the withdrawal, so none holds a result to wait
                    // for. The answer is not proved, so the record stays as it is.
                    SentDelivery::MaybeDelivered(error) if refusal.is_some() => {
                        return Ok(SentWithdrawal {
                            operation,
                            answer: WithdrawalAnswer::RefusedOnArrival(error),
                        })
                    }
                    SentDelivery::MaybeDelivered(error) => Some(error),
                }
            }
            Err(SendError::NeverSent(error)) => {
                return Err(withdrawal_failure(error).before_dispatch())
            }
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
                    "an unsent withdrawal could not be withdrawn from the pending operations; \
                     it may be sent later");
                return Err(unconfirmed(dash_sdk::Error::Generic(format!(
                    "the withdrawal was not sent ({never_sent}), but its record could not be \
                     withdrawn and its bytes may be sent later"
                ))));
            }
            Err(SendError::StoreAfterDispatch(error)) => {
                Some(dash_sdk::Error::Generic(error.to_string()))
            }
        };
        if let Some(error) = &maybe_delivered {
            tracing::warn!(%operation, %error,
                "a withdrawal's broadcast may have been delivered; waiting for its result");
        }
        let waited = self
            .core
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
                WaitedWithdrawal {
                    proved_balance: match result {
                        StateTransitionProofResult::VerifiedPartialIdentity(partial) => {
                            partial.balance
                        }
                        _ => None,
                    },
                    wait,
                }
            });
        Ok(SentWithdrawal {
            operation,
            answer: WithdrawalAnswer::Waited(waited),
        })
    }

    /// Every withdrawal of `identity_id` to Core, each listed once, most recently updated
    /// first, read with proofs as the withdrawals system contract stood at one block height:
    /// each one's amount, destination, status, and the asset unlock transaction that carries
    /// it once Platform pooled it. A read whose pages keep coming back at different heights
    /// fails after a few walks and can be tried again; see
    /// [`Sdk::fetch_all_identity_withdrawals`](dash_sdk::Sdk::fetch_all_identity_withdrawals).
    pub async fn identity_withdrawals(
        &self,
        identity_id: &Identifier,
    ) -> WalletResult<Vec<IdentityWithdrawalDocument>> {
        Ok(self
            .core
            .sdk
            .fetch_all_identity_withdrawals(*identity_id)
            .await?)
    }

    /// Withdraw credits using an externally-provided identity and signer. Returns the identity's
    /// balance with what the wait for the withdrawal established
    /// ([`WriteStep::IdentityCreditWithdrawal`]).
    #[allow(clippy::too_many_arguments)]
    pub async fn withdraw_credits_with_signer<S: Signer<IdentityPublicKey> + Send>(
        &self,
        identity: &Identity,
        to_address: Option<DashAddress>,
        amount: u64,
        signing_withdrawal_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<Written<u64>, dash_sdk::Error> {
        check_withdrawal_destination(to_address.as_ref(), signing_withdrawal_key_to_use)?;

        let allow_owner = signing_withdrawal_key_to_use.is_some() || to_address.is_none();
        let signer = &SigningAttempts::new(&signer);
        let to_address = &to_address;
        let stopped = &self.core.sdk.stopped_key_types();
        signer
            .sign_with_a_usable_key(
                || {
                    ready(
                        credit_signing_key(
                            identity,
                            signing_withdrawal_key_to_use,
                            signer,
                            allow_owner,
                            stopped,
                        )
                        .cloned(),
                    )
                },
                |signing_key| async move {
                    identity
                        .withdraw_with_wait_result(
                            &self.core.sdk,
                            to_address.clone(),
                            amount,
                            None, // core_fee_per_byte: the SDK's DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE
                            Some(&signing_key),
                            SignerRef(signer),
                            settings,
                        )
                        .await
                },
            )
            .await
            .map(|waited| Written::waited(WriteStep::IdentityCreditWithdrawal, waited))
    }
}

/// What a node's stateless structure rules read of a withdrawal, known before anything is signed.
struct WithdrawalStructure<'a> {
    identity_id: Identifier,
    amount: u64,
    output_script: &'a CoreScript,
    user_fee_increase: UserFeeIncrease,
    network: Network,
}

impl WithdrawalStructure<'_> {
    /// Refuse the withdrawal when a node at `version` would refuse it for its structure: an
    /// amount under the minimum or over the maximum, or an output script the network does not
    /// pay to. The verdict is the node's own
    /// ([`StateTransitionBaseStructureValidation::validate_base_structure`]): the rules are
    /// defined once, in `dpp`, and neither copied nor reworded here.
    ///
    /// They read no nonce, key or signature, so they are asked of the withdrawal before it has
    /// any. A node can still refuse it on arrival for what only it knows, the balance for one.
    fn ensure_the_network_takes_it(&self, version: &PlatformVersion) -> WalletResult<()> {
        let unsigned =
            IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1 {
                identity_id: self.identity_id,
                amount: self.amount,
                core_fee_per_byte: DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE,
                pooling: Pooling::Never,
                output_script: Some(self.output_script.clone()),
                nonce: 0,
                user_fee_increase: self.user_fee_increase,
                signature_public_key_id: 0,
                signature: Default::default(),
            });
        let verdict = unsigned
            .validate_base_structure(self.network, version)
            .map_err(|error| withdrawal_failure(error.into()))?;
        if verdict.is_valid() {
            Ok(())
        } else {
            Err(withdrawal_failure(verdict.into()).before_dispatch())
        }
    }
}

/// The intent key of a credit withdrawal of `identity_id`: one such withdrawal of an identity is
/// in flight per wallet at a time.
pub(crate) fn withdrawal_intent_key(identity_id: &Identifier) -> IntentKey {
    IntentKey::new(format!("identity-withdrawal:{identity_id}"))
}

/// An identity credit withdrawal, built and signed and not yet sent: the output of
/// [`IdentityWallet::sign_withdrawal`], the input of
/// [`IdentityWallet::send_signed_withdrawal`]. The split lets the composite sign (the host's
/// signer may prompt) outside the wallet generation's lifecycle gate, which the send takes
/// itself.
pub(crate) struct SignedWithdrawal {
    raw: RawStateTransition,
    version: &'static PlatformVersion,
    settings: Option<PutSettings>,
    /// The withdrawal's pending operation, recorded and not yet dispatched.
    reservation: Reservation,
}

/// A withdrawal whose bytes were handed to the network.
pub(crate) struct SentWithdrawal {
    /// The withdrawal's pending operation, dispatched.
    pub(crate) operation: OperationId,
    pub(crate) answer: WithdrawalAnswer,
}

/// What the network answered a withdrawal it was handed. No answer closes the record.
pub(crate) enum WithdrawalAnswer {
    /// Platform's rules refused it at the first node it reached, and no dispatch before that
    /// one may have been delivered ([`Sent::refusal`]). Its result was not waited for.
    RefusedOnArrival(dash_sdk::Error),
    /// What the result wait answered: what it established, or why there is no result.
    ///
    /// The error can be a consensus refusal too, as the node that answered the wait reports
    /// it. Another node may hold the withdrawal, so without a proof its outcome is not known.
    Waited(Result<WaitedWithdrawal, dash_sdk::Error>),
}

/// What a withdrawal's result wait established.
pub(crate) struct WaitedWithdrawal {
    /// The identity's balance at the block of the wait's proof, when the proof carried one.
    pub(crate) proved_balance: Option<Credits>,
    /// The rest of what the wait established: the block of its proof among it.
    pub(crate) wait: WaitResult,
}

impl WithdrawalAnswer {
    /// Why the withdrawal has no result, when that is what was answered.
    pub(crate) fn into_error(self) -> Option<dash_sdk::Error> {
        match self {
            Self::RefusedOnArrival(error) => Some(error),
            Self::Waited(waited) => waited.err(),
        }
    }
}

/// The error a withdrawal's SDK failure ends with.
pub(crate) fn withdrawal_failure(error: dash_sdk::Error) -> PlatformWalletError {
    promote_identity_insufficient_balance_or(
        error,
        PlatformWalletError::identity_failure("Failed to withdraw credits"),
    )
}

/// A withdrawal that was handed to the network and whose outcome is not known.
pub(crate) fn unconfirmed(error: dash_sdk::Error) -> PlatformWalletError {
    PlatformWalletError::Sdk(if error.is_state_transition_result_unconfirmed() {
        error
    } else {
        dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(error))
    })
}

pub(crate) fn check_withdrawal_destination(
    to_address: Option<&DashAddress>,
    signing_key: Option<&IdentityPublicKey>,
) -> Result<(), dash_sdk::Error> {
    if let Some((address, key)) = to_address.zip(signing_key) {
        check_signing_key_eligibility(
            key,
            &[Purpose::TRANSFER, Purpose::OWNER],
            &CREDIT_SIGNING_LEVELS,
            &PLATFORM_SIGNING_KEY_TYPES,
            SigningScope::NonBatch,
        )?;
        let output_script = CoreScript::new(address.script_pubkey());
        validate_withdrawal_output_script(key, Some(&output_script))
            .map_err(ConsensusError::from)?;
    }
    Ok(())
}

/// Select the OWNER-purpose `IdentityPublicKey` on a masternode identity whose key material matches
/// `owner_key_hash160` — the hash160 of the wallet-derived provider owner key.
///
/// Match rule: enabled, purpose `OWNER`, key type `ECDSA_HASH160`, and 20-byte data equal to
/// `owner_key_hash160` (a masternode's owner key is registered as the hash160 in the ProRegTx).
/// Returns `None` when no such key exists — the caller **must not broadcast** in that case: signing
/// an identity-credit-withdrawal with a key the identity doesn't recognise produces an invalid
/// transition (rejected, but still a wasted attempt), so a distinct error is surfaced instead.
pub fn select_owner_withdrawal_key<'a, I>(
    identity_keys: I,
    owner_key_hash160: &[u8; 20],
) -> Option<&'a IdentityPublicKey>
where
    I: IntoIterator<Item = &'a IdentityPublicKey>,
{
    select_hash160_key(identity_keys, Purpose::OWNER, owner_key_hash160)
}

/// Select the TRANSFER-purpose `IdentityPublicKey` on a masternode identity whose key material
/// matches `payout_key_hash160` — the pubkey hash of the node's registered P2PKH payout script.
///
/// Same contract as [`select_owner_withdrawal_key`]: pure, and `None` means
/// "do not broadcast".
pub fn select_transfer_withdrawal_key<'a, I>(
    identity_keys: I,
    payout_key_hash160: &[u8; 20],
) -> Option<&'a IdentityPublicKey>
where
    I: IntoIterator<Item = &'a IdentityPublicKey>,
{
    select_hash160_key(identity_keys, Purpose::TRANSFER, payout_key_hash160)
}

fn select_hash160_key<'a, I>(
    identity_keys: I,
    purpose: Purpose,
    key_hash160: &[u8; 20],
) -> Option<&'a IdentityPublicKey>
where
    I: IntoIterator<Item = &'a IdentityPublicKey>,
{
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::KeyType;
    identity_keys.into_iter().find(|key| {
        !key.is_disabled()
            && key.purpose() == purpose
            && key.key_type() == KeyType::ECDSA_HASH160
            && key.data().as_slice() == key_hash160.as_slice()
    })
}

#[cfg(test)]
mod masternode_withdrawal_tests {
    use super::{select_owner_withdrawal_key, select_transfer_withdrawal_key};
    use dpp::identity::identity_public_key::accessors::v0::{
        IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
    };
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};

    fn make_key(id: u32, purpose: Purpose, key_type: KeyType, data: Vec<u8>) -> IdentityPublicKey {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            purpose,
            security_level: SecurityLevel::CRITICAL,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: dpp::platform_value::BinaryData::new(data),
            disabled_at: None,
        })
    }

    #[test]
    fn should_skip_disabled_masternode_signing_keys() {
        let hash = [7; 20];
        for purpose in [Purpose::OWNER, Purpose::TRANSFER] {
            let mut disabled = make_key(0, purpose, KeyType::ECDSA_HASH160, hash.to_vec());
            disabled.set_disabled_at(1);
            let enabled = make_key(1, purpose, KeyType::ECDSA_HASH160, hash.to_vec());
            let select = |keys| match purpose {
                Purpose::OWNER => select_owner_withdrawal_key(keys, &hash),
                _ => select_transfer_withdrawal_key(keys, &hash),
            };
            assert!(select(vec![&disabled]).is_none());
            assert_eq!(select(vec![&disabled, &enabled]), Some(&enabled));
        }
    }

    #[test]
    fn selects_the_matching_owner_hash160_key_over_decoys() {
        let owner_hash = [0x11u8; 20];
        let other_hash = [0x22u8; 20];
        let keys = [
            make_key(
                0,
                Purpose::TRANSFER,
                KeyType::ECDSA_HASH160,
                owner_hash.to_vec(),
            ),
            make_key(
                1,
                Purpose::OWNER,
                KeyType::ECDSA_SECP256K1,
                owner_hash.to_vec(),
            ),
            make_key(
                2,
                Purpose::OWNER,
                KeyType::ECDSA_HASH160,
                other_hash.to_vec(),
            ),
            make_key(
                3,
                Purpose::OWNER,
                KeyType::ECDSA_HASH160,
                owner_hash.to_vec(),
            ),
        ];

        let selected = select_owner_withdrawal_key(keys.iter(), &owner_hash);
        assert!(selected.is_some());
        assert_eq!(selected.unwrap().id(), 3);
    }

    #[test]
    fn returns_none_when_no_owner_key_matches() {
        let owner_hash = [0x11u8; 20];
        let keys = [
            make_key(
                0,
                Purpose::TRANSFER,
                KeyType::ECDSA_HASH160,
                owner_hash.to_vec(),
            ),
            make_key(
                1,
                Purpose::OWNER,
                KeyType::ECDSA_HASH160,
                [0x22u8; 20].to_vec(),
            ),
        ];
        assert!(select_owner_withdrawal_key(keys.iter(), &owner_hash).is_none());
    }

    #[test]
    fn transfer_selector_only_matches_transfer_hash160_keys() {
        let payout_hash = [0x33u8; 20];
        let keys = [
            make_key(
                0,
                Purpose::OWNER,
                KeyType::ECDSA_HASH160,
                payout_hash.to_vec(),
            ),
            make_key(
                1,
                Purpose::TRANSFER,
                KeyType::ECDSA_SECP256K1,
                payout_hash.to_vec(),
            ),
            make_key(
                2,
                Purpose::TRANSFER,
                KeyType::ECDSA_HASH160,
                payout_hash.to_vec(),
            ),
        ];
        let selected = select_transfer_withdrawal_key(keys.iter(), &payout_hash);
        assert_eq!(selected.map(|k| k.id()), Some(2));
        assert!(select_transfer_withdrawal_key(keys.iter(), &[0x44u8; 20]).is_none());
        assert_eq!(
            select_owner_withdrawal_key(keys.iter(), &payout_hash).map(|k| k.id()),
            Some(0)
        );
    }
}
