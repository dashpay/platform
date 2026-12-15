use super::{
    AddressInputDeclaration, AddressWitnessAuthorization, AssetLockSignatureAuthorization,
    BatchBundleToCheck, BatchShieldedBundleAuthorization, ExecutionInput,
    IdentitySignatureAuthorization, ProofOfPossessionAuthorization, ShieldedBundleAuthorization,
    StateTransitionAuthorization,
};
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::validation::state_transition::shielded_common::{
    verify_bundles_strict, ShieldedBundleInput, ShieldedBundleVerificationFailure,
    FLAGS_OUTPUTS_ONLY, FLAGS_SPENDS_AND_OUTPUTS,
};
use dpp::address_funds::{AddressPublicKey, PlatformAddress};
use dpp::consensus::signature::InvalidStateTransitionSignatureError;
use dpp::consensus::state::shielded::invalid_shielded_proof_error::InvalidShieldedProofError;
use dpp::consensus::state::state_error::StateError;
use dpp::identity::{IdentityPublicKey, KeyID};
use dpp::state_transition::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::IdentityTopUpFromShieldedPoolTransition;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
use dpp::state_transition::shielded_withdrawal_transition::ShieldedWithdrawalTransition;
use dpp::state_transition::split_form::{split_signed_part, SplitStateTransitionV0};
use dpp::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::TokenShieldedTransferWithShieldedFeeTransition;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::TokenUnshieldWithShieldedFeeTransition;
use dpp::state_transition::unshield_transition::UnshieldTransition;
use dpp::state_transition::StateTransition;
use dpp::util::hash::hash_double;
use dpp::util::witness_signature::{
    verify_bls, verify_ecdsa_p384, verify_ml_dsa_44, verify_ml_dsa_65, verify_ml_dsa_65_ecdsa_p384,
    verify_secp256k1, verify_slh_dsa_sha2_128s, Secp256k1Signer, SignatureScheme,
};
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use std::collections::BTreeMap;

use ShieldedBundleVerificationFailure::SignatureInvalid;

/// Authorization of a decoded standalone split transaction whose only ordinary slots
/// are proofs of possession. A pruned transaction can be executed but cannot authorize.
pub struct SplitShieldedBundleAuthorization<'a>(pub &'a SplitStateTransitionV0);

/// Only a proof failure after all signatures verified is attributable to the signers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitAuthorizationOutcome {
    /// Every slot verified.
    Authorized,
    /// A key being added did not authorize its addition.
    InvalidProofOfPossession(KeyID),
    /// A structural or signature refusal, or a failure of a signed proof.
    InvalidBundle(ShieldedBundleVerificationFailure),
}

impl SplitShieldedBundleAuthorization<'_> {
    /// Bind the witness to the exact input execution reads before verifying any slot.
    pub fn authorize_detailed(
        &self,
        transition: &StateTransition,
        platform_version: &PlatformVersion,
    ) -> Result<SplitAuthorizationOutcome, Error> {
        let split = self.0;
        // The decoded fields are public. Rebuilding the signed part also binds the
        // proof hashes if a caller changed a proof or the content after decoding.
        if !split.witness_present
            || ExecutionInput::from_split_form(split, platform_version)?.state_transition()
                != transition
            || !split_signed_part(&split.transition, platform_version)
                .is_ok_and(|bytes| bytes == split.signed_part)
        {
            return Ok(SplitAuthorizationOutcome::InvalidBundle(SignatureInvalid));
        }

        if let StateTransition::IdentityCreateFromShieldedPool(
            IdentityCreateFromShieldedPoolTransition::V0(create),
        ) = &split.transition
        {
            for key in &create.public_keys {
                if !verify_possession(key, &split.signed_part) {
                    return Ok(SplitAuthorizationOutcome::InvalidProofOfPossession(
                        key.id(),
                    ));
                }
            }
        }

        let sighashes = split.bundle_sighashes()?;
        Ok(match verify_joined_bundles(&split.transition, &sighashes) {
            Ok(()) => SplitAuthorizationOutcome::Authorized,
            Err(error) => SplitAuthorizationOutcome::InvalidBundle(error),
        })
    }
}

/// Only unique keys have possession slots. Identity keys use the empty context
/// for post-quantum signatures and double SHA-256 for recoverable secp256k1.
fn verify_possession(key: &IdentityPublicKeyInCreation, message: &[u8]) -> bool {
    let signature = key.signature().as_slice();
    if !key.key_type().is_unique_key_type() {
        return signature.is_empty();
    }
    let public_key = key.data().as_slice();
    let Some(scheme) = SignatureScheme::for_key_type(key.key_type()) else {
        return false;
    };
    match scheme {
        SignatureScheme::Secp256k1 => verify_secp256k1(
            &hash_double(message),
            signature,
            Secp256k1Signer::PublicKey(public_key),
        )
        .is_ok(),
        SignatureScheme::Bls12381 => verify_bls(message, signature, public_key).is_ok(),
        SignatureScheme::EcdsaP384 => verify_ecdsa_p384(message, signature, public_key).is_ok(),
        SignatureScheme::MlDsa44 => verify_ml_dsa_44(message, signature, public_key, &[]).is_ok(),
        SignatureScheme::MlDsa65 => verify_ml_dsa_65(message, signature, public_key, &[]).is_ok(),
        SignatureScheme::SlhDsaSha2128s => {
            verify_slh_dsa_sha2_128s(message, signature, public_key, &[]).is_ok()
        }
        SignatureScheme::MlDsa65EcdsaP384 => {
            verify_ml_dsa_65_ecdsa_p384(message, signature, public_key, &[]).is_ok()
        }
    }
}

impl ShieldedBundleAuthorization for SplitShieldedBundleAuthorization<'_> {
    fn authorize_shielded_bundles(
        &self,
        transition: &StateTransition,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        Ok(
            match self.authorize_detailed(transition, platform_version)? {
                SplitAuthorizationOutcome::Authorized => SimpleConsensusValidationResult::new(),
                SplitAuthorizationOutcome::InvalidProofOfPossession(id) => {
                    SimpleConsensusValidationResult::new_with_error(
                        InvalidStateTransitionSignatureError::new(format!(
                            "invalid proof of possession for key {id}"
                        ))
                        .into(),
                    )
                }
                SplitAuthorizationOutcome::InvalidBundle(error) => {
                    SimpleConsensusValidationResult::new_with_error(
                        StateError::InvalidShieldedProofError(InvalidShieldedProofError::new(
                            error.to_string(),
                        ))
                        .into(),
                    )
                }
            },
        )
    }
}

// The processor accepts one authorization object for all witness classes. These
// kinds authorize their proofs of possession together with the bundle and have
// no other slots. A request for another check is a dispatch error.
impl StateTransitionAuthorization for SplitShieldedBundleAuthorization<'_> {}

fn unexpected_slot() -> Error {
    Error::Execution(ExecutionError::CorruptedCodeExecution(
        "unexpected ordinary authorization for a standalone split shielded bundle",
    ))
}

impl BatchShieldedBundleAuthorization for SplitShieldedBundleAuthorization<'_> {
    fn authorize_batch_shielded_bundle(
        &self,
        _: BatchBundleToCheck<'_>,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        Err(unexpected_slot())
    }
}

impl IdentitySignatureAuthorization for SplitShieldedBundleAuthorization<'_> {
    fn authorize_identity_signature(
        &self,
        _: &StateTransition,
        _: &IdentityPublicKey,
        _: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        Err(unexpected_slot())
    }
}

impl AssetLockSignatureAuthorization for SplitShieldedBundleAuthorization<'_> {
    fn authorize_asset_lock_signature(
        &self,
        _: &[u8],
        _: &[u8],
        _: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        Err(unexpected_slot())
    }
}

impl AddressWitnessAuthorization for SplitShieldedBundleAuthorization<'_> {
    fn authorize_address_witnesses(
        &self,
        _: &StateTransition,
        _: &[AddressInputDeclaration],
        _: usize,
        _: &BTreeMap<PlatformAddress, AddressPublicKey>,
        _: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        Err(unexpected_slot())
    }
}

impl ProofOfPossessionAuthorization for SplitShieldedBundleAuthorization<'_> {
    fn authorize_proofs_of_possession(
        &self,
        _: &[IdentityPublicKeyInCreation],
        _: &[u8],
        _: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        Err(unexpected_slot())
    }
}

/// The kind fixes the public inputs, including the direction of the token balance.
/// Submit both bundles together so even the last fee signature precedes the first proof.
fn verify_joined_bundles(
    transition: &StateTransition,
    sighashes: &[[u8; 32]],
) -> Result<(), ShieldedBundleVerificationFailure> {
    let balance = |value| i64::try_from(value).map_err(|_| SignatureInvalid);
    macro_rules! spend {
        ($st:ident, $amount:ident, $hash:ident) => {
            verify_bundles_strict(&[ShieldedBundleInput {
                actions: &$st.actions,
                flags: FLAGS_SPENDS_AND_OUTPUTS,
                value_balance: balance($st.$amount)?,
                anchor: &$st.anchor,
                proof: &$st.proof,
                binding_signature: &$st.binding_signature,
                sighash: $hash,
            }])
        };
    }
    macro_rules! token_and_fee {
        ($st:ident, $flags:expr, $amount:expr, $token:ident, $fee:ident) => {
            verify_bundles_strict(&[
                ShieldedBundleInput {
                    actions: &$st.token_actions,
                    flags: $flags,
                    value_balance: $amount,
                    anchor: &$st.token_anchor,
                    proof: &$st.token_proof,
                    binding_signature: &$st.token_binding_signature,
                    sighash: $token,
                },
                ShieldedBundleInput {
                    actions: &$st.fee_actions,
                    flags: FLAGS_SPENDS_AND_OUTPUTS,
                    value_balance: balance($st.credit_amount)?,
                    anchor: &$st.fee_anchor,
                    proof: &$st.fee_proof,
                    binding_signature: &$st.fee_binding_signature,
                    sighash: $fee,
                },
            ])
        };
    }
    match (transition, sighashes) {
        (StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(st)), [hash]) => {
            spend!(st, value_balance, hash)
        }
        (StateTransition::Unshield(UnshieldTransition::V0(st)), [hash]) => {
            spend!(st, unshielding_amount, hash)
        }
        (StateTransition::ShieldedWithdrawal(ShieldedWithdrawalTransition::V0(st)), [hash]) => {
            spend!(st, unshielding_amount, hash)
        }
        (
            StateTransition::IdentityCreateFromShieldedPool(
                IdentityCreateFromShieldedPoolTransition::V0(st),
            ),
            [hash],
        ) => spend!(st, denomination, hash),
        (
            StateTransition::IdentityTopUpFromShieldedPool(
                IdentityTopUpFromShieldedPoolTransition::V0(st),
            ),
            [hash],
        ) => spend!(st, top_up_amount, hash),
        (
            StateTransition::PrivateDocumentCreateFromShieldedPool(
                PrivateDocumentCreateFromShieldedPoolTransition::V0(st),
            ),
            [hash],
        ) => spend!(st, value_balance, hash),
        (
            StateTransition::PrivateDocumentCreateFromShieldedPool(
                PrivateDocumentCreateFromShieldedPoolTransition::V1(st),
            ),
            [hash],
        ) => spend!(st, value_balance, hash),
        (
            StateTransition::TokenShieldedTransferWithShieldedFee(
                TokenShieldedTransferWithShieldedFeeTransition::V0(st),
            ),
            [token, fee],
        ) => token_and_fee!(st, FLAGS_SPENDS_AND_OUTPUTS, 0, token, fee),
        (
            StateTransition::TokenUnshieldWithShieldedFee(
                TokenUnshieldWithShieldedFeeTransition::V0(st),
            ),
            [token, fee],
        ) => token_and_fee!(
            st,
            FLAGS_SPENDS_AND_OUTPUTS,
            balance(st.amount)?,
            token,
            fee
        ),
        (
            StateTransition::TokenPurchaseFromShieldedPool(
                TokenPurchaseFromShieldedPoolTransition::V0(st),
            ),
            [token, fee],
        ) => token_and_fee!(
            st,
            FLAGS_OUTPUTS_ONLY,
            -balance(st.token_count)?,
            token,
            fee
        ),
        _ => Err(SignatureInvalid),
    }
}
