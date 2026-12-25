use crate::address_funds::{
    AddressPublicKey, AddressWitnessVerificationOperations, PlatformAddress,
};
use crate::consensus::signature::InvalidStateTransitionSignatureError;
use crate::serialization::Signable;
use crate::state_transition::StateTransitionWitnessSigned;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

/// Result of witness validation, containing both the validation result and the operations performed.
pub struct WitnessValidationResult {
    /// The consensus validation result (empty on success, contains errors on failure)
    pub validation_result: SimpleConsensusValidationResult,
    /// The operations performed during validation (for fee calculation)
    pub operations: AddressWitnessVerificationOperations,
}

impl WitnessValidationResult {
    /// Create a new result with the given validation result and operations
    pub fn new(
        validation_result: SimpleConsensusValidationResult,
        operations: AddressWitnessVerificationOperations,
    ) -> Self {
        Self {
            validation_result,
            operations,
        }
    }

    /// Create a new error result with no operations tracked
    pub fn new_with_error(error: crate::consensus::ConsensusError) -> Self {
        Self {
            validation_result: SimpleConsensusValidationResult::new_with_error(error),
            operations: AddressWitnessVerificationOperations::new(),
        }
    }
}

/// Trait for validating input witnesses against signable bytes.
///
/// This trait is implemented by state transitions that have inputs and input_witnesses,
/// where each input address must have a corresponding valid witness (signature).
pub trait StateTransitionWitnessValidation: StateTransitionWitnessSigned + Signable {
    /// Validates that all input witnesses are valid for the given signable bytes.
    ///
    /// This method verifies that:
    /// 1. The number of witnesses matches the number of inputs
    /// 2. Each witness correctly signs for its corresponding input address
    ///
    /// A witness that leaves the public key out (`AddressWitness::P2pqkhStoredKey`) is verified
    /// with the key stored for its address, which the caller has read.
    ///
    /// # Arguments
    /// * `signable_bytes` - The bytes that were signed (typically from `state_transition.signable_bytes()`)
    /// * `stored_public_keys` - The stored public key of each input address that has one.
    ///   Only the addresses whose witness leaves the public key out are looked up; such a
    ///   witness whose address is absent does not verify. A caller with no state at hand
    ///   passes an empty map
    /// * `platform_version` - Selects `verify_hash_signature` for P2PKH witnesses and
    ///   `verify_p2sh_witness` for P2SH witnesses
    ///
    /// # Returns
    /// * `Ok(WitnessValidationResult)` - Contains validation result and operations performed
    /// * `Err(ProtocolError::UnknownVersionMismatch)` - This build does not know the selected
    ///   `verify_hash_signature` or `verify_p2sh_witness` version
    fn validate_witnesses(
        &self,
        signable_bytes: &[u8],
        stored_public_keys: &BTreeMap<PlatformAddress, AddressPublicKey>,
        platform_version: &PlatformVersion,
    ) -> Result<WitnessValidationResult, ProtocolError> {
        let inputs = self.inputs();
        let witnesses = self.witnesses();

        // Verify witness count matches input count before zipping
        if inputs.len() != witnesses.len() {
            return Ok(WitnessValidationResult::new_with_error(
                InvalidStateTransitionSignatureError::new(format!(
                    "Number of witnesses ({}) does not match number of inputs ({})",
                    witnesses.len(),
                    inputs.len()
                ))
                .into(),
            ));
        }

        let mut total_operations = AddressWitnessVerificationOperations::new();

        // Validate each witness against its corresponding input address
        for (i, (address, witness)) in inputs.keys().zip(witnesses.iter()).enumerate() {
            match address.verify_bytes_against_witness(
                witness,
                stored_public_keys.get(address),
                signable_bytes,
                platform_version,
            ) {
                Ok(operations) => {
                    total_operations.combine(&operations);
                }
                // A version this build does not know is an internal error, not a witness that
                // does not verify. The verification returns it only from the
                // `verify_hash_signature` and `verify_p2sh_witness` dispatchers, and every
                // protocol version selects a known generation of both, so no witness that maps to
                // a consensus error below is turned into this one.
                Err(e @ ProtocolError::UnknownVersionMismatch { .. }) => return Err(e),
                Err(e) => {
                    return Ok(WitnessValidationResult::new_with_error(
                        InvalidStateTransitionSignatureError::new(format!(
                            "Witness {} verification failed: {}",
                            i, e
                        ))
                        .into(),
                    ));
                }
            }
        }

        Ok(WitnessValidationResult::new(
            SimpleConsensusValidationResult::new(),
            total_operations,
        ))
    }
}
