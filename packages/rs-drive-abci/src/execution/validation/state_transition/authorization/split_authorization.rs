use super::{
    declared_verification_operations, AddressInputDeclaration, AddressWitnessAuthorization,
    AssetLockSignatureAuthorization, AssetLockTransitionRef, BatchBundleToCheck,
    BatchShieldedBundleAuthorization, ExecutionInput, IdentitySignatureAuthorization,
    ProofOfPossessionAuthorization, StateTransitionAuthorization,
};
use crate::error::execution::ExecutionError;
use crate::error::Error;
use dpp::address_funds::{AddressPublicKey, PlatformAddress};
use dpp::consensus::signature::{
    BasicBLSError, BasicECDSAError, BasicECDSAP384Error, BasicMLDSA44Error,
    BasicMLDSAECDSAP384Error, BasicMLDSAError, BasicSLHDSAError,
    InvalidStateTransitionSignatureError, SignatureError, SignatureShouldNotBePresentError,
};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{IdentityPublicKey, KeyType};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::split_form::{
    split_signed_part, verify_asset_lock_key_entry, verify_identity_key_entry, SlotDeclaration,
    SlotMessageBuffer, SplitStateTransitionV0,
};
use dpp::state_transition::StateTransition;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::ptr;

/// Authorization of ordinary slots, address slots and shielded bundles of a decoded split transaction.
/// A pruned transaction supplies an execution input but cannot authorize it.
pub struct SplitStateTransitionAuthorization<'a> {
    split: &'a SplitStateTransitionV0,
    version: &'a PlatformVersion,
    bound: OnceCell<ExecutionInput>,
}

impl StateTransitionAuthorization for SplitStateTransitionAuthorization<'_> {}

impl<'a> SplitStateTransitionAuthorization<'a> {
    /// Share one binding across the slot checks for this immutable transaction and version.
    pub fn new(split: &'a SplitStateTransitionV0, version: &'a PlatformVersion) -> Self {
        Self {
            split,
            version,
            bound: OnceCell::new(),
        }
    }

    pub(super) fn split(&self) -> &SplitStateTransitionV0 {
        self.split
    }

    /// Bind decoded fields, including proofs, before trusting them. A caller using
    /// another version table must pass its own checks, even at the same protocol number.
    pub(super) fn try_bound_input(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Cow<'_, ExecutionInput>>, ProtocolError> {
        let cacheable = ptr::eq(platform_version, self.version);
        if cacheable {
            if let Some(input) = self.bound.get() {
                return Ok(Some(Cow::Borrowed(input)));
            }
        }
        let split = self.split;
        if !split.matches_signed_part(platform_version)? {
            return Ok(None);
        }
        match ExecutionInput::from_split_form(split, platform_version) {
            Ok(input) if cacheable => Ok(Some(Cow::Borrowed(self.bound.get_or_init(|| input)))),
            Ok(input) => Ok(Some(Cow::Owned(input))),
            Err(ProtocolError::ConsensusError(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// A stripped batch cannot reproduce the proof hashes in the signed part. Compare
    /// the normalized bytes instead, including document values such as NaN.
    pub(super) fn binds_transition(
        &self,
        transition: &StateTransition,
        platform_version: &PlatformVersion,
    ) -> Result<bool, ProtocolError> {
        let Some(input) = self.try_bound_input(platform_version)? else {
            return Ok(false);
        };
        let expected = input.state_transition();
        // Re-encoding the cleared proof would declare a different proof hash.
        if matches!(expected, StateTransition::ShieldFromIdentity(_)) {
            return Ok(expected == transition);
        }
        if input.has_split_batch_bundles() {
            return Ok(matches!(transition, StateTransition::Batch(_))
                && expected.serialize_to_bytes().is_ok_and(|bytes| {
                    transition
                        .serialize_to_bytes()
                        .is_ok_and(|actual| actual == bytes)
                }));
        }
        Ok(
            expected.state_transition_type() == transition.state_transition_type()
                && expected.signature_public_key_id() == transition.signature_public_key_id()
                && split_signed_part(transition, platform_version)
                    .is_ok_and(|bytes| bytes == self.split.signed_part),
        )
    }

    pub(super) fn binds_asset_lock(
        &self,
        executed: &AssetLockTransitionRef<'_>,
        signable_bytes_hash: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        let input = self.try_bound_input(platform_version)?;
        if let Some(bound) = &input {
            if AssetLockTransitionRef::from_transition(bound.state_transition()).as_ref()
                != Some(executed)
            {
                return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "executed transition does not match the split asset lock input",
                )));
            }
        }
        Ok(input
            .and_then(|input| input.signable_bytes_hash())
            .is_some_and(|hash| hash.as_slice() == signable_bytes_hash))
    }

    pub(super) fn invalid_possession(&self) -> Option<&IdentityPublicKeyInCreation> {
        let split = self.split;
        // Only keys with a proof occupy a slot. A leading identity or asset lock
        // signature also counts towards the position in the declaration sequence.
        let mut positions = split.slots.iter().enumerate().filter_map(|(index, slot)| {
            matches!(slot, SlotDeclaration::ProofOfPossession { .. }).then_some(index)
        });
        let mut messages = None;
        split
            .transition
            .public_keys_in_creation()
            .iter()
            .find(|key| {
                if !key.key_type().is_unique_key_type() {
                    return !key.signature().is_empty();
                }
                let Some(index) = positions.next() else {
                    return true;
                };
                messages
                    .get_or_insert_with(|| SlotMessageBuffer::new(&split.signed_part))
                    .verify_proof_of_possession_entry(
                        index,
                        key.key_type(),
                        key.data().as_slice(),
                        key.signature().as_slice(),
                    )
                    .is_err()
            })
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
        let split = self.split;
        if transition.signature_public_key_id() == Some(signing_key.id())
            && self.binds_transition(transition, platform_version)?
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
        executed: AssetLockTransitionRef<'_>,
        signable_bytes_hash: &[u8],
        public_key_hash: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let split = self.split;
        let bound = self.binds_asset_lock(&executed, signable_bytes_hash, platform_version)?;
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
        | KeyType::ML_DSA_65_ECDSA_P384_HASH256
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
        if let Some(key) = self
            .split
            .transition
            .public_keys_in_creation()
            .iter()
            .find(|key| !key.key_type().is_unique_key_type() && !key.signature().is_empty())
        {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                possession_error(key).into(),
            ));
        }
        if signable_bytes != self.split.signed_part
            || !self
                .try_bound_input(platform_version)?
                .is_some_and(|input| {
                    input.state_transition().public_keys_in_creation_field() == Some(added_keys)
                })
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
            "a split batch compares its members against its execution input",
        )))
    }
}

impl AddressWitnessAuthorization for SplitStateTransitionAuthorization<'_> {
    fn authorize_address_witnesses(
        &self,
        transition: &StateTransition,
        declarations: &[AddressInputDeclaration],
        signable_bytes_len: usize,
        stored_public_keys: &BTreeMap<PlatformAddress, AddressPublicKey>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let split = self.split;
        let Some(inputs) = transition.inputs() else {
            return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "only a transition that spends from addresses is asked for its address witnesses",
            )));
        };
        // The bound input checks the input, slot and witness counts before the zip.
        if signable_bytes_len != split.transaction_len()
            || !self
                .try_bound_input(platform_version)?
                .is_some_and(|input| {
                    input.state_transition() == transition
                        && input.address_input_declarations() == declarations
                })
            || declared_verification_operations(declarations, signable_bytes_len).is_none()
        {
            return Ok(invalid_signature());
        }
        let slots = split
            .slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| match slot {
                SlotDeclaration::Address(address) => Some((index, address)),
                _ => None,
            });
        let mut messages = SlotMessageBuffer::new(&split.signed_part);
        for ((address, (index, slot)), witness) in inputs
            .keys()
            .zip(slots)
            .zip(split.transition.address_witnesses())
        {
            if messages
                .verify_address_entry(
                    index,
                    address,
                    slot,
                    witness,
                    stored_public_keys.get(address),
                    platform_version,
                )
                .is_err()
            {
                return Ok(invalid_signature());
            }
        }
        Ok(SimpleConsensusValidationResult::new())
    }
}
