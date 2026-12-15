use super::{
    AddressInputDeclaration, AddressWitnessAuthorization, AssetLockSignatureAuthorization,
    BatchBundleToCheck, BatchShieldedBundleAuthorization, ExecutionInput,
    IdentitySignatureAuthorization, ProofOfPossessionAuthorization, StateTransitionAuthorization,
};
use crate::error::execution::ExecutionError;
use crate::error::Error;
use dpp::address_funds::{AddressPublicKey, PlatformAddress};
use dpp::consensus::basic::UnsupportedFeatureError;
use dpp::consensus::signature::{
    BasicBLSError, BasicECDSAError, BasicECDSAP384Error, BasicMLDSA44Error,
    BasicMLDSAECDSAP384Error, BasicMLDSAError, BasicSLHDSAError,
    InvalidStateTransitionSignatureError, SignatureError, SignatureShouldNotBePresentError,
};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{IdentityPublicKey, KeyType};
use dpp::state_transition::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
use dpp::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::split_form::{
    split_signed_part, verify_asset_lock_key_entry, verify_identity_key_entry,
    verify_proof_of_possession_entry, SplitStateTransitionV0,
};
use dpp::state_transition::StateTransition;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use std::collections::BTreeMap;

/// Authorization of the ordinary slots and standalone bundles of a decoded split transaction.
/// A pruned transaction supplies an execution input but cannot authorize it.
pub struct SplitStateTransitionAuthorization<'a>(pub &'a SplitStateTransitionV0);

impl StateTransitionAuthorization for SplitStateTransitionAuthorization<'_> {}

impl SplitStateTransitionAuthorization<'_> {
    /// Rebuild the signed part because a caller can change decoded fields, including
    /// proofs, after decoding. Each slot also checks the input supplied by execution.
    pub(super) fn bound_input(&self, platform_version: &PlatformVersion) -> Option<ExecutionInput> {
        let split = self.0;
        if !split.witness_present
            || split_signed_part(&split.transition, platform_version).ok()? != split.signed_part
        {
            return None;
        }
        ExecutionInput::from_split_form(split, platform_version).ok()
    }

    pub(super) fn invalid_possession(&self) -> Option<&IdentityPublicKeyInCreation> {
        let split = self.0;
        keys_in_creation(&split.transition)?.iter().find(|key| {
            if !key.key_type().is_unique_key_type() {
                return !key.signature().is_empty();
            }
            verify_proof_of_possession_entry(
                &split.signed_part,
                key.key_type(),
                key.data().as_slice(),
                key.signature().as_slice(),
            )
            .is_err()
        })
    }
}

fn keys_in_creation(transition: &StateTransition) -> Option<&[IdentityPublicKeyInCreation]> {
    match transition {
        StateTransition::IdentityCreate(create) => Some(create.public_keys()),
        StateTransition::IdentityUpdate(update) => Some(update.public_keys_to_add()),
        StateTransition::IdentityCreateFromShieldedPool(
            IdentityCreateFromShieldedPoolTransition::V0(create),
        ) => Some(&create.public_keys),
        StateTransition::DataContractCreate(_)
        | StateTransition::DataContractUpdate(_)
        | StateTransition::Batch(_)
        | StateTransition::IdentityTopUp(_)
        | StateTransition::IdentityCreditWithdrawal(_)
        | StateTransition::IdentityCreditTransfer(_)
        | StateTransition::MasternodeVote(_)
        | StateTransition::IdentityCreditTransferToAddresses(_)
        | StateTransition::IdentityKeyLimitsUpdate(_)
        | StateTransition::ContractUserModeration(_)
        | StateTransition::ContractFeeClaim(_)
        | StateTransition::IdentityCreateFromAddresses(_)
        | StateTransition::IdentityTopUpFromAddresses(_)
        | StateTransition::AddressFundsTransfer(_)
        | StateTransition::AddressFundingFromAssetLock(_)
        | StateTransition::AddressCreditWithdrawal(_)
        | StateTransition::Shield(_)
        | StateTransition::ShieldFromAssetLock(_)
        | StateTransition::ShieldFromIdentity(_)
        | StateTransition::ShieldedTransfer(_)
        | StateTransition::Unshield(_)
        | StateTransition::ShieldedWithdrawal(_)
        | StateTransition::IdentityTopUpFromShieldedPool(_)
        | StateTransition::PrivateDocumentCreateFromShieldedPool(_)
        | StateTransition::TokenShieldedTransferWithShieldedFee(_)
        | StateTransition::TokenUnshieldWithShieldedFee(_)
        | StateTransition::TokenPurchaseFromShieldedPool(_) => None,
    }
}

fn invalid_signature() -> SimpleConsensusValidationResult {
    SimpleConsensusValidationResult::new_with_error(
        InvalidStateTransitionSignatureError::new("invalid split authorization".to_string()).into(),
    )
}

impl IdentitySignatureAuthorization for SplitStateTransitionAuthorization<'_> {
    fn authorize_identity_signature(
        &self,
        transition: &StateTransition,
        signing_key: &IdentityPublicKey,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let split = self.0;
        if transition.signature_public_key_id() == Some(signing_key.id())
            && self
                .bound_input(platform_version)
                .is_some_and(|input| {
                    let expected = input.state_transition();
                    expected.state_transition_type() == transition.state_transition_type()
                        && expected.signature_public_key_id() == transition.signature_public_key_id()
                })
            // A document or vote may carry NaN, which is unequal to itself.
            // Signing mode omits the witness and preserves the exact content bytes.
            && split_signed_part(transition, platform_version)
                .is_ok_and(|bytes| bytes == split.signed_part)
            && split.transition.signature().is_some_and(|signature| {
                verify_identity_key_entry(
                    &split.signed_part,
                    signing_key.key_type(),
                    signing_key.data().as_slice(),
                    signature.as_slice(),
                )
                .is_ok()
            })
        {
            Ok(SimpleConsensusValidationResult::new())
        } else {
            Ok(invalid_signature())
        }
    }
}

impl AssetLockSignatureAuthorization for SplitStateTransitionAuthorization<'_> {
    fn authorize_asset_lock_signature(
        &self,
        signable_bytes_hash: &[u8],
        public_key_hash: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let split = self.0;
        // Only an asset-lock-funded input has this tag, computed from the signed part.
        let bound = self
            .bound_input(platform_version)
            .and_then(|input| input.signable_bytes_hash())
            .is_some_and(|hash| hash.as_slice() == signable_bytes_hash);
        if let (true, Ok(hash), Some(signature)) = (
            bound,
            public_key_hash.try_into(),
            split.transition.signature(),
        ) {
            if verify_asset_lock_key_entry(&split.signed_part, hash, signature.as_slice()).is_ok() {
                return Ok(SimpleConsensusValidationResult::new());
            }
        }
        Ok(SimpleConsensusValidationResult::new_with_error(
            SignatureError::BasicECDSAError(BasicECDSAError::new(
                "invalid split asset lock signature".to_string(),
            ))
            .into(),
        ))
    }
}

// Preserve the signature codes used by PlatformMessageSignable::verify_signature
// without invoking the legacy (less restrictive) verifier a second time.
fn possession_error(key: &IdentityPublicKeyInCreation) -> SignatureError {
    let message = format!("invalid proof of possession for key {}", key.id());
    match key.key_type() {
        KeyType::ECDSA_SECP256K1 => SignatureError::BasicECDSAError(BasicECDSAError::new(message)),
        KeyType::BLS12_381 => SignatureError::BasicBLSError(BasicBLSError::new(message)),
        KeyType::ECDSA_P384 => {
            SignatureError::BasicECDSAP384Error(BasicECDSAP384Error::new(message))
        }
        KeyType::ML_DSA_44 => SignatureError::BasicMLDSA44Error(BasicMLDSA44Error::new(message)),
        KeyType::ML_DSA_65 => SignatureError::BasicMLDSAError(BasicMLDSAError::new(message)),
        KeyType::SLH_DSA_SHA2_128S => {
            SignatureError::BasicSLHDSAError(BasicSLHDSAError::new(message))
        }
        KeyType::ML_DSA_65_ECDSA_P384 => {
            SignatureError::BasicMLDSAECDSAP384Error(BasicMLDSAECDSAP384Error::new(message))
        }
        KeyType::ECDSA_HASH160
        | KeyType::ML_DSA_65_HASH256
        | KeyType::BIP13_SCRIPT_HASH
        | KeyType::EDDSA_25519_HASH160
        | KeyType::ML_KEM_768
        | KeyType::ML_KEM_1024
        | KeyType::ML_KEM_768_ECDH_P384 => SignatureError::SignatureShouldNotBePresentError(
            SignatureShouldNotBePresentError::new(message),
        ),
    }
}

impl ProofOfPossessionAuthorization for SplitStateTransitionAuthorization<'_> {
    fn authorize_proofs_of_possession(
        &self,
        added_keys: &[IdentityPublicKeyInCreation],
        signable_bytes: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        // A key without a slot carrying a signature also prevents the signed part
        // from being encoded. Preserve its specific refusal before rebuilding it.
        if let Some(key) = keys_in_creation(&self.0.transition).and_then(|keys| {
            keys.iter()
                .find(|key| !key.key_type().is_unique_key_type() && !key.signature().is_empty())
        }) {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                possession_error(key).into(),
            ));
        }
        if signable_bytes != self.0.signed_part
            || !self
                .bound_input(platform_version)
                .is_some_and(|input| keys_in_creation(input.state_transition()) == Some(added_keys))
        {
            return Ok(invalid_signature());
        }
        Ok(match self.invalid_possession() {
            Some(key) => {
                SimpleConsensusValidationResult::new_with_error(possession_error(key).into())
            }
            None => SimpleConsensusValidationResult::new(),
        })
    }
}

impl BatchShieldedBundleAuthorization for SplitStateTransitionAuthorization<'_> {
    fn authorize_batch_shielded_bundle(
        &self,
        _: BatchBundleToCheck<'_>,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
            "split execution input must exclude batches with shielded bundles",
        )))
    }
}

impl AddressWitnessAuthorization for SplitStateTransitionAuthorization<'_> {
    fn authorize_address_witnesses(
        &self,
        _: &StateTransition,
        _: &[AddressInputDeclaration],
        _: usize,
        _: &BTreeMap<PlatformAddress, AddressPublicKey>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        Ok(SimpleConsensusValidationResult::new_with_error(
            UnsupportedFeatureError::new(
                "split address inputs".to_string(),
                platform_version.protocol_version,
            )
            .into(),
        ))
    }
}
