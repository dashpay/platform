use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::validation::state_transition::authorization::address_input_declaration::declared_verification_operations;
use crate::execution::validation::state_transition::authorization::shielded_bundle::put_back_shielded_witness;
use crate::execution::validation::state_transition::authorization::AddressInputDeclaration;
use crate::execution::validation::state_transition::processor::address_witnesses::validate_address_witnesses_with_stored_public_keys;
use dpp::address_funds::{AddressPublicKey, AddressWitness, PlatformAddress};
use dpp::consensus::signature::InvalidStateTransitionSignatureError;
use dpp::serialization::Signable;
use dpp::state_transition::{StateTransition, StateTransitionWitnessSigned};
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use std::collections::BTreeMap;

/// Verifies the witnesses of the address inputs of a state transition.
pub trait AddressWitnessAuthorization {
    /// Valid, or the refusal without a fee of address witnesses that do not authorize
    /// `transition`, the transition execution reads: a witness that does not verify over the
    /// signable bytes of `transition` for the input address it spends, with
    /// `stored_public_keys`, the keys execution read for the inputs whose declaration uses the
    /// stored key; or witnesses that do not match `declarations`, the declarations of the inputs
    /// of `transition` execution charged for. The hashing fee length `signable_bytes_len` is
    /// the length of the legacy signable bytes or of the entire split transaction.
    /// The witnesses authorize `transition`, as declared, and nothing else.
    fn authorize_address_witnesses(
        &self,
        transition: &StateTransition,
        declarations: &[AddressInputDeclaration],
        signable_bytes_len: usize,
        stored_public_keys: &BTreeMap<PlatformAddress, AddressPublicKey>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl AddressWitnessAuthorization for StateTransition {
    /// The legacy form carries the witnesses. They are verified for the inputs of
    /// `transition` with the witnesses put back, over its signable bytes with the witness of
    /// the shielded bundle of a shield put back too, which the witnesses sign, by the
    /// verification generations 0 and 1 of the address witness check make, with their errors,
    /// so for the transition they were taken from this is that check. Witnesses that verify yet
    /// do not match the declarations are refused: execution charges what verifying the declared
    /// witnesses costs and stores the public keys they ask to have stored, so the witnesses
    /// must be those, over signable bytes of the length execution charged for.
    fn authorize_address_witnesses(
        &self,
        transition: &StateTransition,
        declarations: &[AddressInputDeclaration],
        signable_bytes_len: usize,
        stored_public_keys: &BTreeMap<PlatformAddress, AddressPublicKey>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let witnesses = self.address_witnesses();
        let mut witnessed_transition = transition.clone();
        if !put_back_shielded_witness(self, &mut witnessed_transition) {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                InvalidStateTransitionSignatureError::new(
                    "the shielded bundle witness does not match the transition".to_string(),
                )
                .into(),
            ));
        }
        let signable_bytes = witnessed_transition.signable_bytes()?;
        set_address_witnesses(&mut witnessed_transition, witnesses.to_vec())?;
        let Some(witness_result) = validate_address_witnesses_with_stored_public_keys(
            &witnessed_transition,
            &signable_bytes,
            stored_public_keys,
            platform_version,
        )?
        else {
            return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "only a transition that spends from addresses is asked for its address witnesses",
            )));
        };
        if !witness_result.validation_result.is_valid() {
            return Ok(witness_result.validation_result);
        }

        // Structure first, then the operations: the two differ only in the `P2sh` checks,
        // which only the operations of the verification count.
        let witnesses_match_declarations = witnesses.len() == declarations.len()
            && witnesses
                .iter()
                .zip(declarations)
                .all(|(witness, declaration)| {
                    AddressInputDeclaration::of_legacy_witness(witness, declaration.p2sh_checks())
                        == *declaration
                })
            && declared_verification_operations(declarations, signable_bytes_len).as_ref()
                == Some(&witness_result.operations);
        if witnesses_match_declarations {
            Ok(SimpleConsensusValidationResult::new())
        } else {
            Ok(SimpleConsensusValidationResult::new_with_error(
                InvalidStateTransitionSignatureError::new(
                    "the address witnesses do not match their declarations".to_string(),
                )
                .into(),
            ))
        }
    }
}

/// Sets the address witnesses of `state_transition`, a transition that spends from addresses.
pub(super) fn set_address_witnesses(
    state_transition: &mut StateTransition,
    witnesses: Vec<AddressWitness>,
) -> Result<(), Error> {
    match state_transition {
        StateTransition::AddressFundsTransfer(st) => st.set_witnesses(witnesses),
        StateTransition::AddressFundingFromAssetLock(st) => st.set_witnesses(witnesses),
        StateTransition::AddressCreditWithdrawal(st) => st.set_witnesses(witnesses),
        StateTransition::IdentityCreateFromAddresses(st) => st.set_witnesses(witnesses),
        StateTransition::IdentityTopUpFromAddresses(st) => st.set_witnesses(witnesses),
        StateTransition::Shield(st) => st.set_witnesses(witnesses),
        StateTransition::DataContractCreate(_)
        | StateTransition::DataContractUpdate(_)
        | StateTransition::Batch(_)
        | StateTransition::IdentityCreate(_)
        | StateTransition::IdentityTopUp(_)
        | StateTransition::IdentityCreditWithdrawal(_)
        | StateTransition::IdentityUpdate(_)
        | StateTransition::IdentityKeyLimitsUpdate(_)
        | StateTransition::ContractUserModeration(_)
        | StateTransition::ContractFeeClaim(_)
        | StateTransition::SmartContract(_)
        | StateTransition::IdentityCreditTransfer(_)
        | StateTransition::MasternodeVote(_)
        | StateTransition::IdentityCreditTransferToAddresses(_)
        | StateTransition::ShieldedTransfer(_)
        | StateTransition::Unshield(_)
        | StateTransition::ShieldFromAssetLock(_)
        | StateTransition::ShieldedWithdrawal(_)
        | StateTransition::IdentityCreateFromShieldedPool(_)
        | StateTransition::ShieldFromIdentity(_)
        | StateTransition::IdentityTopUpFromShieldedPool(_)
        | StateTransition::TokenShieldedTransferWithShieldedFee(_)
        | StateTransition::TokenUnshieldWithShieldedFee(_)
        | StateTransition::TokenPurchaseFromShieldedPool(_)
        | StateTransition::PrivateDocumentCreateFromShieldedPool(_) => {
            return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "only a transition that spends from addresses has address witnesses",
            )))
        }
    }
    Ok(())
}
