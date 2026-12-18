use super::{
    AddressInputDeclaration, AddressWitnessAuthorization, AssetLockSignatureAuthorization,
    AssetLockTransitionRef, BatchBundleToCheck, BatchShieldedBundleAuthorization,
    IdentitySignatureAuthorization, ProofOfPossessionAuthorization, ShieldedBundleAuthorization,
    StateTransitionAuthorization,
};
use crate::error::Error;
use dpp::address_funds::{AddressPublicKey, PlatformAddress};
use dpp::identity::IdentityPublicKey;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::StateTransition;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use std::collections::BTreeMap;

/// A committed split transaction whose authorization Tenderdash attests to.
/// Execution still resolves and meters the keys and validates all public inputs.
pub(in crate::execution) struct WitnessOmitted;

impl IdentitySignatureAuthorization for WitnessOmitted {
    fn authorize_identity_signature(
        &self,
        _transition: &StateTransition,
        _signing_key: &IdentityPublicKey,
        _platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        Ok(SimpleConsensusValidationResult::new())
    }
}

impl AssetLockSignatureAuthorization for WitnessOmitted {
    fn authorize_asset_lock_signature(
        &self,
        _executed: AssetLockTransitionRef<'_>,
        _signable_bytes_hash: &[u8],
        _public_key_hash: &[u8],
        _platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        Ok(SimpleConsensusValidationResult::new())
    }
}

impl AddressWitnessAuthorization for WitnessOmitted {
    fn authorize_address_witnesses(
        &self,
        _transition: &StateTransition,
        _declarations: &[AddressInputDeclaration],
        _signable_bytes_len: usize,
        _stored_public_keys: &BTreeMap<PlatformAddress, AddressPublicKey>,
        _platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        Ok(SimpleConsensusValidationResult::new())
    }
}

impl ProofOfPossessionAuthorization for WitnessOmitted {
    fn authorize_proofs_of_possession(
        &self,
        _added_keys: &[IdentityPublicKeyInCreation],
        _signable_bytes: &[u8],
        _platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        Ok(SimpleConsensusValidationResult::new())
    }
}

impl BatchShieldedBundleAuthorization for WitnessOmitted {
    fn authorize_batch_shielded_bundle(
        &self,
        _bundle: BatchBundleToCheck<'_>,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        Ok(SimpleConsensusValidationResult::new())
    }
}

impl ShieldedBundleAuthorization for WitnessOmitted {
    fn authorize_shielded_bundles(
        &self,
        _transition: &StateTransition,
        _platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        Ok(SimpleConsensusValidationResult::new())
    }
}

impl StateTransitionAuthorization for WitnessOmitted {}
