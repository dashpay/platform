use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::execution_operation::signature_verification_operation::SignatureVerificationOperation;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::authorization::{
    declared_verification_operations, AddressInputDeclaration, ExecutionInput,
    StateTransitionAuthorization, TransitionForm,
};
use dpp::address_funds::{AddressPublicKey, AddressWitnessVerificationOperations, PlatformAddress};
use dpp::consensus::basic::state_transition::TransitionOverMaxInputsError;
use dpp::consensus::basic::BasicError;
use dpp::consensus::signature::InvalidStateTransitionSignatureError;
use dpp::fee::Credits;
use dpp::prelude::AddressNonce;
use dpp::serialization::Signable;
use dpp::state_transition::{
    StateTransition, StateTransitionWitnessValidation, WitnessValidationResult,
};
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;
use std::collections::BTreeMap;

/// A trait for validating address witnesses within a state transition.
pub(crate) trait StateTransitionAddressWitnessValidationV0 {
    /// Validates the address witnesses for this state transition.
    ///
    /// From protocol version 16 a witness of a `P2pqkh` address may leave its public key out.
    /// The public keys stored for the input addresses with such a witness are read first, and
    /// each of those witnesses is verified with the key stored for its address. One whose
    /// address has no stored key does not verify.
    ///
    /// # Arguments
    ///
    /// * `drive` – The drive the stored public keys are read from. Read only from protocol
    ///   version 16, and only for a transition with a witness that leaves its key out.
    /// * `transaction` – The transaction the stored public keys are read in.
    /// * `execution_context` – The execution context to track operations for fee calculation.
    /// * `platform_version` – The active platform version.
    ///
    /// # Returns
    ///
    /// Returns a [`SimpleConsensusValidationResult`] on success
    /// or an [`Error`] if validation fails.
    fn validate_address_witnesses(
        &self,
        drive: &Drive,
        transaction: TransactionArg,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

pub(crate) trait StateTransitionHasAddressWitnessValidationV0 {
    /// True if the state transition has address witness validation.
    fn has_address_witness_validation(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error>;
}

/// A transition in the legacy form carries its witnesses and authorizes itself.
impl StateTransitionAddressWitnessValidationV0 for StateTransition {
    fn validate_address_witnesses(
        &self,
        drive: &Drive,
        transaction: TransactionArg,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        validate_address_witnesses(
            AddressWitnessesToCheck::LegacyForm(self),
            drive,
            transaction,
            execution_context,
            platform_version,
        )
    }
}

/// The transition whose address witnesses are checked, as the caller holds it.
#[derive(Clone, Copy)]
pub(crate) enum AddressWitnessesToCheck<'a> {
    /// A transition in the legacy form, which carries its witnesses and authorizes itself: what
    /// check tx admits and generation 0 of the processing executes
    LegacyForm(&'a StateTransition),
    /// The execution input of a transition, whose witnesses `authorization` verifies
    ExecutionInput {
        execution_input: &'a ExecutionInput,
        authorization: &'a dyn StateTransitionAuthorization,
    },
}

impl<'a> AddressWitnessesToCheck<'a> {
    /// The transition in the legacy form, for the generations that verify the witnesses it
    /// carries. An execution input carries none, and no protocol version selects such a
    /// generation with the processing that executes one.
    fn legacy_form(self) -> Result<&'a StateTransition, Error> {
        match self {
            AddressWitnessesToCheck::LegacyForm(state_transition) => Ok(state_transition),
            AddressWitnessesToCheck::ExecutionInput { .. } => {
                Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "generations 0 and 1 of the address witness check verify the witnesses a transition carries, and an execution input carries none",
                )))
            }
        }
    }
}

/// Checks the address witnesses of `witnesses_to_check` by the generation `platform_version`
/// selects.
pub(crate) fn validate_address_witnesses(
    witnesses_to_check: AddressWitnessesToCheck,
    drive: &Drive,
    transaction: TransactionArg,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    match platform_version
        .drive_abci
        .validation_and_processing
        .validate_address_witnesses
    {
        // Generation 0 reads no state, so it takes neither the drive nor the transaction.
        0 => validate_address_witnesses_v0(
            witnesses_to_check.legacy_form()?,
            execution_context,
            platform_version,
        ),
        1 => validate_address_witnesses_v1(
            witnesses_to_check.legacy_form()?,
            drive,
            transaction,
            execution_context,
            platform_version,
        ),
        2 => match witnesses_to_check {
            // The legacy form is its own authorization, and execution reads it without its
            // witnesses, as generation 1 of the processing does
            AddressWitnessesToCheck::LegacyForm(state_transition) => validate_address_witnesses_v2(
                &ExecutionInput::from_legacy_form(state_transition, 0, platform_version)?,
                state_transition,
                drive,
                transaction,
                execution_context,
                platform_version,
            ),
            AddressWitnessesToCheck::ExecutionInput {
                execution_input,
                authorization,
            } => validate_address_witnesses_v2(
                execution_input,
                authorization,
                drive,
                transaction,
                execution_context,
                platform_version,
            ),
        },
        version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            method: "StateTransition::validate_address_witnesses".to_string(),
            known_versions: vec![0, 1, 2],
            received: version,
        })),
    }
}

/// Generation 0: every witness is verified from the transition alone. No stored public key
/// is read, so a witness that leaves its key out does not verify here; no protocol version
/// that selects this generation decodes one.
fn validate_address_witnesses_v0(
    state_transition: &StateTransition,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    if let Some(over_the_limit) = refuse_over_the_input_limit(state_transition, platform_version) {
        return Ok(over_the_limit);
    }
    // In place in this shipped generation: the witnesses were verified by the same dpp
    // method before it took the stored public keys, and with none it verifies as it did.
    verify_address_witnesses(
        state_transition,
        &BTreeMap::new(),
        execution_context,
        platform_version,
    )
}

/// Generation 1 (protocol version 16): generation 0, with the stored public keys of the
/// inputs whose witness leaves its key out read first, so that those witnesses verify with
/// the key stored for their address.
fn validate_address_witnesses_v1(
    state_transition: &StateTransition,
    drive: &Drive,
    transaction: TransactionArg,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    // Before the read: the limit bounds the stored public keys read below, which nobody is
    // charged for when the transition is refused.
    if let Some(over_the_limit) = refuse_over_the_input_limit(state_transition, platform_version) {
        return Ok(over_the_limit);
    }
    let stored_public_keys = fetch_stored_public_keys_of_inputs(
        state_transition,
        drive,
        transaction,
        execution_context,
        platform_version,
    )?;
    verify_address_witnesses(
        state_transition,
        &stored_public_keys,
        execution_context,
        platform_version,
    )
}

/// Generation 2: generation 1 over the execution input, with the witnesses verified by the
/// authorization step.
///
/// Execution reads the inputs, the declaration of each input and the public keys stored for
/// the inputs whose declaration uses them, in generation 1's order, and refuses a transition
/// with more inputs than the limit or with another number of declarations than of inputs, with
/// generation 1's errors. It then asks the authorization step to verify the witnesses, where
/// generation 1 verified them, and charges what verifying them costs from the declarations: the
/// same operations the verification counts for witnesses that match them. A refusal of the
/// authorization step is returned as it is, without a fee.
fn validate_address_witnesses_v2(
    execution_input: &ExecutionInput,
    authorization: &dyn StateTransitionAuthorization,
    drive: &Drive,
    transaction: TransactionArg,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let state_transition = execution_input.state_transition();
    if let Some(over_the_limit) = refuse_over_the_input_limit(state_transition, platform_version) {
        return Ok(over_the_limit);
    }
    let Some(inputs) = state_transition.inputs() else {
        // This state transition doesn't have address witness validation
        return Ok(SimpleConsensusValidationResult::new());
    };
    let declarations = execution_input.address_input_declarations();
    let stored_public_keys = fetch_declared_stored_public_keys(
        inputs,
        declarations,
        drive,
        transaction,
        execution_context,
        platform_version,
    )?;
    let signable_bytes_len = match execution_input.form() {
        // A legacy shield signs its bundle witness. Execution zeroes its bytes
        // but preserves their encoded length, so the signed length is unchanged.
        TransitionForm::Legacy => state_transition.signable_bytes()?.len(),
        TransitionForm::Split => execution_input.split_transaction_len()?,
    };
    if declarations.len() != inputs.len() {
        // The error the verification of the witnesses gives
        return Ok(SimpleConsensusValidationResult::new_with_error(
            InvalidStateTransitionSignatureError::new(format!(
                "Number of witnesses ({}) does not match number of inputs ({})",
                declarations.len(),
                inputs.len()
            ))
            .into(),
        ));
    }

    let result = authorization.authorize_address_witnesses(
        state_transition,
        declarations,
        signable_bytes_len,
        &stored_public_keys,
        platform_version,
    )?;
    if !result.is_valid() {
        return Ok(result);
    }

    let Some(operations) = declared_verification_operations(declarations, signable_bytes_len)
    else {
        return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
            "an authorized address witness names a key type no witness of its form is verified with",
        )));
    };
    add_witness_verification_operations_to_context(
        &operations,
        execution_context,
        platform_version,
    );
    Ok(result)
}

/// Reads the public keys stored for the `P2pqkh` input addresses whose declaration uses the
/// stored key, and counts the read for the fee, as generation 1 reads them for the witnesses
/// that leave the public key out. Nothing is read when there is none. The caller has held the
/// inputs to `max_address_inputs`.
fn fetch_declared_stored_public_keys(
    inputs: &BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    declarations: &[AddressInputDeclaration],
    drive: &Drive,
    transaction: TransactionArg,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, AddressPublicKey>, Error> {
    let addresses: Vec<&PlatformAddress> = inputs
        .keys()
        .zip(declarations)
        .filter(|(address, declaration)| {
            address.is_p2pqkh() && declaration.uses_stored_public_key()
        })
        .map(|(address, _)| address)
        .collect();
    if addresses.is_empty() {
        return Ok(BTreeMap::new());
    }
    execution_context.add_operation(ValidationOperation::RetrieveAddressPublicKeys(
        addresses.len().min(u16::MAX as usize) as u16,
    ));
    Ok(drive.fetch_address_public_keys(addresses, transaction, platform_version)?)
}

/// Refuses a transition with more inputs than `max_address_inputs`, before any witness is
/// verified; the same check stays in `validate_address_balances_and_nonces` and in basic
/// structure validation. This sits in every generation at every protocol version because it
/// cannot change consensus: a transition over the limit was already refused unpaid (with the
/// signature error or with this one), and an unpaid refusal never lands in a committed block
/// (the proposer removes it and `process_proposal` rejects a block that carries one). Only
/// which unpaid error it gets changes.
fn refuse_over_the_input_limit(
    state_transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> Option<SimpleConsensusValidationResult> {
    let inputs = state_transition.inputs()?;
    let max_inputs = platform_version.dpp.state_transitions.max_address_inputs;
    (inputs.len() > max_inputs as usize).then(|| {
        SimpleConsensusValidationResult::new_with_error(
            BasicError::TransitionOverMaxInputsError(TransitionOverMaxInputsError::new(
                inputs.len().min(u16::MAX as usize) as u16,
                max_inputs,
            ))
            .into(),
        )
    })
}

/// Verifies the address witnesses of `state_transition` with the stored public keys at hand,
/// and counts what verifying them took for the fee. A transition without address witness
/// validation is valid.
fn verify_address_witnesses(
    state_transition: &StateTransition,
    stored_public_keys: &BTreeMap<PlatformAddress, AddressPublicKey>,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let signable_bytes = state_transition.signable_bytes()?;
    let Some(witness_result) = validate_address_witnesses_with_stored_public_keys(
        state_transition,
        &signable_bytes,
        stored_public_keys,
        platform_version,
    )?
    else {
        // This state transition doesn't have address witness validation
        return Ok(SimpleConsensusValidationResult::new());
    };

    // Add operations to execution context for fee calculation
    add_witness_verification_operations_to_context(
        &witness_result.operations,
        execution_context,
        platform_version,
    );

    Ok(witness_result.validation_result)
}

/// Reads the public keys stored for the `P2pqkh` input addresses of `state_transition` whose
/// witness leaves the public key out, and counts the read for the fee. A transition without
/// such a witness reads nothing. The caller has held the inputs to `max_address_inputs`, so at
/// most that many keys are read.
fn fetch_stored_public_keys_of_inputs(
    state_transition: &StateTransition,
    drive: &Drive,
    transaction: TransactionArg,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, AddressPublicKey>, Error> {
    let Some(inputs) = state_transition.inputs() else {
        return Ok(BTreeMap::new());
    };
    let addresses: Vec<&PlatformAddress> = inputs
        .keys()
        .zip(state_transition.address_witnesses())
        .filter(|(address, witness)| address.is_p2pqkh() && witness.uses_stored_public_key())
        .map(|(address, _)| address)
        .collect();
    if addresses.is_empty() {
        return Ok(BTreeMap::new());
    }
    execution_context.add_operation(ValidationOperation::RetrieveAddressPublicKeys(
        addresses.len().min(u16::MAX as usize) as u16,
    ));
    Ok(drive.fetch_address_public_keys(addresses, transaction, platform_version)?)
}

/// Verifies the address witnesses of `state_transition` against its signable bytes, with the
/// stored public keys the caller read for its inputs. `None` for a transition that has no
/// address witness validation.
pub(in crate::execution::validation::state_transition) fn validate_address_witnesses_with_stored_public_keys(
    state_transition: &StateTransition,
    signable_bytes: &[u8],
    stored_public_keys: &BTreeMap<PlatformAddress, AddressPublicKey>,
    platform_version: &PlatformVersion,
) -> Result<Option<WitnessValidationResult>, Error> {
    let witness_result = match state_transition {
        StateTransition::AddressFundsTransfer(st) => {
            st.validate_witnesses(signable_bytes, stored_public_keys, platform_version)
        }
        StateTransition::IdentityCreateFromAddresses(st) => {
            st.validate_witnesses(signable_bytes, stored_public_keys, platform_version)
        }
        StateTransition::IdentityTopUpFromAddresses(st) => {
            st.validate_witnesses(signable_bytes, stored_public_keys, platform_version)
        }
        StateTransition::AddressCreditWithdrawal(st) => {
            st.validate_witnesses(signable_bytes, stored_public_keys, platform_version)
        }
        StateTransition::AddressFundingFromAssetLock(st) => {
            st.validate_witnesses(signable_bytes, stored_public_keys, platform_version)
        }
        StateTransition::Shield(st) => {
            st.validate_witnesses(signable_bytes, stored_public_keys, platform_version)
        }
        // These state transitions don't have address witness validation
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
        | StateTransition::ShieldFromIdentity(_)
        | StateTransition::IdentityCreditTransferToAddresses(_)
        | StateTransition::ShieldedTransfer(_)
        | StateTransition::IdentityTopUpFromShieldedPool(_)
        | StateTransition::TokenShieldedTransferWithShieldedFee(_)
        | StateTransition::TokenUnshieldWithShieldedFee(_)
        | StateTransition::TokenPurchaseFromShieldedPool(_)
        | StateTransition::PrivateDocumentCreateFromShieldedPool(_)
        | StateTransition::Unshield(_)
        | StateTransition::ShieldFromAssetLock(_)
        | StateTransition::ShieldedWithdrawal(_)
        | StateTransition::IdentityCreateFromShieldedPool(_) => {
            return Ok(None);
        }
    }?;

    Ok(Some(witness_result))
}

/// Converts address witness verification operations into fee operations and adds them to the context.
fn add_witness_verification_operations_to_context(
    operations: &AddressWitnessVerificationOperations,
    execution_context: &mut StateTransitionExecutionContext,
    _platform_version: &PlatformVersion,
) {
    // Add ECDSA signature verification operations
    // Each verification uses the ECDSA_SECP256K1 key type cost
    if operations.ecdsa_signature_verifications > 0 {
        for _ in 0..operations.ecdsa_signature_verifications {
            execution_context.add_operation(ValidationOperation::SignatureVerification(
                SignatureVerificationOperation::new(dpp::identity::KeyType::ECDSA_SECP256K1),
            ));
        }
    }

    // Add hash operations for message digest (sha256d of signable bytes)
    // This is separate from signature verifications because with P2SH optimization,
    // the hash is computed once and reused for all signature verifications
    if operations.message_hash_count > 0 {
        // SHA256 has 64-byte blocks. For double_sha256:
        // - First SHA256: ceil((len + 9) / 64) blocks (9 bytes for length + padding)
        // - Second SHA256: 1 block (32-byte input from first hash)
        let first_sha256_blocks = (operations.signable_bytes_len + 9).div_ceil(64) as u16;
        let second_sha256_blocks = 1u16;
        let blocks_per_double_sha256 = first_sha256_blocks + second_sha256_blocks;
        execution_context.add_operation(ValidationOperation::DoubleSha256(
            operations.message_hash_count * blocks_per_double_sha256,
        ));
    }

    // Add hash operations for pubkey hash verifications
    // Hash160 = RIPEMD160(SHA256(pubkey))
    // - SHA256 of 33-byte compressed pubkey = 1 block
    // - RIPEMD160 of 32-byte SHA256 output = 1 block
    if operations.pubkey_hash_verifications > 0 {
        execution_context.add_operation(ValidationOperation::SingleSha256(
            operations.pubkey_hash_verifications,
        ));
        execution_context.add_operation(ValidationOperation::Ripemd160(
            operations.pubkey_hash_verifications,
        ));
    }

    // Add the signature verifications of P2PQKH witnesses, each at the verification cost of
    // the key type that signed. These schemes take the signable bytes as they are, so there is
    // no hash of the message to charge.
    for (key_type, verifications) in &operations.keyed_signature_verifications {
        for _ in 0..*verifications {
            execution_context.add_operation(ValidationOperation::SignatureVerification(
                SignatureVerificationOperation::new(*key_type),
            ));
        }
    }

    // Add the hashing of the public keys P2PQKH witnesses carry: the SHA-256 of a domain tag,
    // the key type and the key, by its blocks. A witness verified with the stored public key
    // hashes nothing.
    if operations.public_key_hash_blocks > 0 {
        execution_context.add_operation(ValidationOperation::SingleSha256(
            operations.public_key_hash_blocks,
        ));
    }

    // Add hash operations for script hash verifications
    // Hash160 = RIPEMD160(SHA256(script))
    // - SHA256 of script (typically ~105 bytes for 2-of-3 multisig) = 2 blocks
    // - RIPEMD160 of 32-byte SHA256 output = 1 block
    if operations.script_hash_verifications > 0 {
        // Script is typically 2 blocks for SHA256 (105 bytes for 2-of-3 multisig)
        execution_context.add_operation(ValidationOperation::SingleSha256(
            operations.script_hash_verifications * 2,
        ));
        execution_context.add_operation(ValidationOperation::Ripemd160(
            operations.script_hash_verifications,
        ));
    }
}

impl StateTransitionHasAddressWitnessValidationV0 for StateTransition {
    fn has_address_witness_validation(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .has_address_witness_validation
        {
            0 => {
                // Preferably use match without wildcard arm to avoid missing cases
                // in the future when new state transitions are added
                let has_address_witness_validation = match self {
                    StateTransition::AddressFundsTransfer(_)
                    | StateTransition::IdentityCreateFromAddresses(_)
                    | StateTransition::IdentityTopUpFromAddresses(_)
                    | StateTransition::AddressCreditWithdrawal(_)
                    | StateTransition::AddressFundingFromAssetLock(_)
                    | StateTransition::Shield(_) => true,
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
                    | StateTransition::ShieldFromIdentity(_)
                    | StateTransition::IdentityCreditTransferToAddresses(_)
                    | StateTransition::ShieldedTransfer(_)
                    | StateTransition::IdentityTopUpFromShieldedPool(_)
                    | StateTransition::TokenShieldedTransferWithShieldedFee(_)
                    | StateTransition::TokenUnshieldWithShieldedFee(_)
                    | StateTransition::TokenPurchaseFromShieldedPool(_)
                    | StateTransition::PrivateDocumentCreateFromShieldedPool(_)
                    | StateTransition::Unshield(_)
                    | StateTransition::ShieldFromAssetLock(_)
                    | StateTransition::ShieldedWithdrawal(_)
                    | StateTransition::IdentityCreateFromShieldedPool(_) => false,
                };

                Ok(has_address_witness_validation)
            }
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "StateTransition::has_address_witness_validation".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn make_data_contract_create_st() -> StateTransition {
        use dpp::tests::fixtures::get_data_contract_fixture;
        use platform_version::TryIntoPlatformVersioned;
        let platform_version = platform_version::version::PlatformVersion::latest();
        let created_data_contract =
            get_data_contract_fixture(None, 1, platform_version.protocol_version);
        let transition: dpp::state_transition::data_contract_create_transition::DataContractCreateTransition =
            created_data_contract.try_into_platform_versioned(platform_version).unwrap();
        transition.into()
    }

    use dpp::version::DefaultForPlatformVersion;
    use dpp::state_transition::batch_transition::BatchTransition;
    use dpp::state_transition::batch_transition::BatchTransitionV0;
    use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
    use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
    use dpp::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
    use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
    use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
    use dpp::state_transition::masternode_vote_transition::MasternodeVoteTransition;
    use dpp::state_transition::masternode_vote_transition::v0::MasternodeVoteTransitionV0;
    use dpp::state_transition::state_transitions::identity::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
    use dpp::state_transition::state_transitions::identity::identity_create_from_addresses_transition::v0::IdentityCreateFromAddressesTransitionV0;
    use dpp::state_transition::state_transitions::identity::identity_topup_from_addresses_transition::IdentityTopUpFromAddressesTransition;
    use dpp::state_transition::state_transitions::identity::identity_topup_from_addresses_transition::v0::IdentityTopUpFromAddressesTransitionV0;
    use dpp::state_transition::state_transitions::address_funds::address_funds_transfer_transition::AddressFundsTransferTransition;
    use dpp::state_transition::state_transitions::address_funds::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
    use dpp::state_transition::state_transitions::address_funds::address_funding_from_asset_lock_transition::AddressFundingFromAssetLockTransition;
    use dpp::state_transition::state_transitions::address_funds::address_funding_from_asset_lock_transition::v0::AddressFundingFromAssetLockTransitionV0;
    use dpp::state_transition::state_transitions::address_funds::address_credit_withdrawal_transition::AddressCreditWithdrawalTransition;
    use dpp::state_transition::state_transitions::address_funds::address_credit_withdrawal_transition::v0::AddressCreditWithdrawalTransitionV0;
    use dpp::state_transition::shield_transition::ShieldTransition;
    use dpp::state_transition::shield_transition::v0::ShieldTransitionV0;

    mod has_address_witness_validation {
        use super::*;

        #[test]
        fn should_return_true_for_address_based_transitions() {
            let platform_version = &platform_version::version::v8::PLATFORM_V8;
            let transitions: Vec<(&str, StateTransition)> = vec![
                (
                    "AddressFundsTransfer",
                    StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                        AddressFundsTransferTransitionV0::default(),
                    )),
                ),
                (
                    "IdentityCreateFromAddresses",
                    StateTransition::IdentityCreateFromAddresses(
                        IdentityCreateFromAddressesTransition::V0(
                            IdentityCreateFromAddressesTransitionV0::default(),
                        ),
                    ),
                ),
                (
                    "IdentityTopUpFromAddresses",
                    StateTransition::IdentityTopUpFromAddresses(
                        IdentityTopUpFromAddressesTransition::V0(
                            IdentityTopUpFromAddressesTransitionV0::default(),
                        ),
                    ),
                ),
                (
                    "AddressCreditWithdrawal",
                    StateTransition::AddressCreditWithdrawal(
                        AddressCreditWithdrawalTransition::V0(
                            AddressCreditWithdrawalTransitionV0::default(),
                        ),
                    ),
                ),
                (
                    "AddressFundingFromAssetLock",
                    StateTransition::AddressFundingFromAssetLock(
                        AddressFundingFromAssetLockTransition::V0(
                            AddressFundingFromAssetLockTransitionV0::default(),
                        ),
                    ),
                ),
                (
                    "Shield",
                    StateTransition::Shield(ShieldTransition::V0(ShieldTransitionV0 {
                        inputs: Default::default(),
                        actions: vec![],
                        amount: 0,
                        anchor: [0u8; 32],
                        proof: vec![],
                        binding_signature: [0u8; 64],
                        fee_strategy: vec![],
                        user_fee_increase: 0,
                        input_witnesses: vec![],
                    })),
                ),
            ];
            for (name, st) in transitions {
                assert!(
                    st.has_address_witness_validation(platform_version).unwrap(),
                    "expected true for {}",
                    name
                );
            }
        }

        #[test]
        fn should_return_false_for_identity_based_transitions() {
            let platform_version = &platform_version::version::v8::PLATFORM_V8;
            let transitions: Vec<(&str, StateTransition)> = vec![
                ("DataContractCreate", make_data_contract_create_st()),
                (
                    "Batch",
                    StateTransition::Batch(BatchTransition::V0(BatchTransitionV0::default())),
                ),
                (
                    "IdentityCreate",
                    StateTransition::IdentityCreate(IdentityCreateTransition::V0(
                        IdentityCreateTransitionV0::default(),
                    )),
                ),
                (
                    "IdentityCreditTransfer",
                    StateTransition::IdentityCreditTransfer(IdentityCreditTransferTransition::V0(
                        IdentityCreditTransferTransitionV0::default(),
                    )),
                ),
                (
                    "MasternodeVote",
                    StateTransition::MasternodeVote(MasternodeVoteTransition::V0(
                        MasternodeVoteTransitionV0::default(),
                    )),
                ),
            ];
            for (name, st) in transitions {
                assert!(
                    !st.has_address_witness_validation(platform_version).unwrap(),
                    "expected false for {}",
                    name
                );
            }
        }
    }

    mod validate_address_witnesses {
        use super::*;
        use crate::execution::validation::state_transition::state_transitions::test_helpers::{
            create_platform_address, TestAddressSigner,
        };
        use assert_matches::assert_matches;
        use dpp::address_funds::AddressFundsFeeStrategyStep;
        use dpp::address_funds::{P2pqkhWitnessForm, PlatformAddress};
        use dpp::block::block_info::BlockInfo;
        use dpp::consensus::ConsensusError;
        use dpp::fee::fee_result::FeeResult;
        use dpp::identity::KeyType;
        use dpp::state_transition::address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0;
        use drive::util::batch::drive_op_batch::AddressFundsOperationType;
        use drive::util::batch::DriveOperation;
        use drive::util::test_helpers::setup::setup_drive_with_initial_state_structure;
        use std::collections::BTreeMap;

        /// A drive at the latest protocol version, with nothing in it but its structure.
        fn drive() -> Drive {
            setup_drive_with_initial_state_structure(None)
        }

        #[test]
        fn should_return_valid_for_non_address_transition() {
            let platform_version = &platform_version::version::v8::PLATFORM_V8;
            let st = StateTransition::Batch(BatchTransition::V0(BatchTransitionV0::default()));
            let mut exec_ctx = StateTransitionExecutionContext::default_for_platform_version(
                platform_version::version::PlatformVersion::latest(),
            )
            .unwrap();
            let result = st
                .validate_address_witnesses(&drive(), None, &mut exec_ctx, platform_version)
                .expect("should not error");
            assert!(result.is_valid());
        }

        /// A transfer from `input_count` addresses with every input signed.
        async fn signed_transfer(
            input_count: u8,
            platform_version: &PlatformVersion,
        ) -> StateTransition {
            let mut signer = TestAddressSigner::new();
            let mut inputs = BTreeMap::new();
            for i in 1..=input_count {
                inputs.insert(signer.add_p2pkh([i; 32]), (1, 1_000_000));
            }
            let mut outputs = BTreeMap::new();
            outputs.insert(
                create_platform_address(100),
                1_000_000 * u64::from(input_count),
            );
            AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create signed transition")
        }

        fn signature_verifications(exec_ctx: &StateTransitionExecutionContext) -> usize {
            exec_ctx
                .operations_slice()
                .iter()
                .filter(|operation| {
                    matches!(operation, ValidationOperation::SignatureVerification(_))
                })
                .count()
        }

        #[tokio::test]
        async fn should_refuse_over_the_input_limit_without_verifying_any_witness() {
            for platform_version in [
                PlatformVersion::latest(),
                PlatformVersion::get(13).expect("expected protocol version 13"),
            ] {
                // Every witness is valid, so any refusal comes from the limit alone.
                let st = signed_transfer(17, platform_version).await;
                let mut exec_ctx =
                    StateTransitionExecutionContext::default_for_platform_version(platform_version)
                        .unwrap();
                let result = st
                    .validate_address_witnesses(&drive(), None, &mut exec_ctx, platform_version)
                    .expect("should not error");
                assert_matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(BasicError::TransitionOverMaxInputsError(e))]
                        if e.actual_inputs() == 17 && e.max_inputs() == 16,
                    "at protocol version {}",
                    platform_version.protocol_version
                );
                assert_eq!(signature_verifications(&exec_ctx), 0);
            }
        }

        #[tokio::test]
        async fn should_verify_every_witness_at_the_input_limit() {
            for platform_version in [
                PlatformVersion::latest(),
                PlatformVersion::get(13).expect("expected protocol version 13"),
            ] {
                let st = signed_transfer(16, platform_version).await;
                let mut exec_ctx =
                    StateTransitionExecutionContext::default_for_platform_version(platform_version)
                        .unwrap();
                let result = st
                    .validate_address_witnesses(&drive(), None, &mut exec_ctx, platform_version)
                    .expect("should not error");
                assert!(
                    result.is_valid(),
                    "at protocol version {}: {:?}",
                    platform_version.protocol_version,
                    result.errors
                );
                assert_eq!(signature_verifications(&exec_ctx), 16);
            }
        }

        /// A `verify_hash_signature` version this build does not know is an internal error, not
        /// a witness that does not verify: it must not become an unpaid consensus refusal.
        #[tokio::test]
        async fn should_return_an_internal_error_for_an_unknown_hash_signature_version() {
            let mut platform_version = PlatformVersion::latest().clone();
            platform_version
                .dpp
                .state_transition_method_versions
                .verify_hash_signature = 99;
            let st = signed_transfer(1, PlatformVersion::latest()).await;
            let mut exec_ctx =
                StateTransitionExecutionContext::default_for_platform_version(&platform_version)
                    .unwrap();
            let result =
                st.validate_address_witnesses(&drive(), None, &mut exec_ctx, &platform_version);
            assert_matches!(
                result,
                Err(Error::Protocol(
                    dpp::ProtocolError::UnknownVersionMismatch { received: 99, .. }
                ))
            );
        }
        /// A transfer from the P2PQKH address of seed 1, an ML-DSA-65 key, with a witness in
        /// `form`, and the signer that made it.
        async fn signed_p2pqkh_transfer(
            form: P2pqkhWitnessForm,
        ) -> (TestAddressSigner, PlatformAddress, StateTransition) {
            let mut signer = TestAddressSigner::new();
            let input = signer.add_p2pqkh([1; 32]);
            signer.set_p2pqkh_witness_form(&input, form);
            let st = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                [(input, (1, 1_000_000))].into(),
                [(create_platform_address(100), 1_000_000)].into(),
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                PlatformVersion::latest(),
            )
            .await
            .expect("should create signed transition");
            (signer, input, st)
        }

        fn fee_of(exec_ctx: &StateTransitionExecutionContext) -> u64 {
            let mut fee_result = FeeResult::default();
            ValidationOperation::add_many_to_fee_result(
                exec_ctx.operations_slice(),
                &mut fee_result,
                PlatformVersion::latest(),
            )
            .expect("expected to add the operations up");
            assert_eq!(fee_result.storage_fee, 0);
            fee_result.processing_fee
        }

        /// What a P2PQKH witness is charged for, form by form. One that carries an ML-DSA-65
        /// key: the verification of its signature and the 31 SHA-256 blocks of hashing the
        /// key to the address, 255,100 credits. One that leaves the key out: the read of the
        /// stored key and the verification, 110,000 credits.
        #[tokio::test]
        async fn should_charge_a_p2pqkh_witness_for_what_its_form_makes_a_node_do() {
            let platform_version = PlatformVersion::latest();
            let verification = ValidationOperation::SignatureVerification(
                SignatureVerificationOperation::new(KeyType::ML_DSA_65),
            );

            for form in [
                P2pqkhWitnessForm::CarriesPublicKey,
                P2pqkhWitnessForm::CarriesPublicKeyToStore,
            ] {
                let (_, _, st) = signed_p2pqkh_transfer(form).await;
                let mut exec_ctx =
                    StateTransitionExecutionContext::default_for_platform_version(platform_version)
                        .unwrap();
                let result = st
                    .validate_address_witnesses(&drive(), None, &mut exec_ctx, platform_version)
                    .expect("should not error");
                assert!(result.is_valid(), "{:?}", result.errors);
                assert_eq!(
                    exec_ctx.operations_slice(),
                    [verification.clone(), ValidationOperation::SingleSha256(31)]
                );
                assert_eq!(fee_of(&exec_ctx), 100_000 + 100 + 31 * 5_000);
            }

            let (signer, input, st) =
                signed_p2pqkh_transfer(P2pqkhWitnessForm::UsesStoredPublicKey).await;
            let drive = drive();
            drive
                .apply_drive_operations(
                    vec![DriveOperation::AddressFundsOperation(
                        AddressFundsOperationType::StoreAddressPublicKey {
                            address: input,
                            public_key: signer.p2pqkh_public_key(&input),
                        },
                    )],
                    true,
                    &BlockInfo::default(),
                    None,
                    platform_version,
                )
                .expect("expected to store the public key");
            let mut exec_ctx =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .unwrap();
            let result = st
                .validate_address_witnesses(&drive, None, &mut exec_ctx, platform_version)
                .expect("should not error");
            assert!(result.is_valid(), "{:?}", result.errors);
            assert_eq!(
                exec_ctx.operations_slice(),
                [
                    ValidationOperation::RetrieveAddressPublicKeys(1),
                    verification
                ]
            );
            assert_eq!(fee_of(&exec_ctx), 10_000 + 100_000);
        }

        /// Generation 0 of the check, which every protocol version before 16 selects, reads no
        /// stored public key: a witness that leaves its key out does not verify there, with
        /// the key stored or not, and nothing is read for it.
        #[tokio::test]
        async fn should_read_no_stored_public_key_in_generation_0() {
            let (signer, input, st) =
                signed_p2pqkh_transfer(P2pqkhWitnessForm::UsesStoredPublicKey).await;
            let drive = drive();
            drive
                .apply_drive_operations(
                    vec![DriveOperation::AddressFundsOperation(
                        AddressFundsOperationType::StoreAddressPublicKey {
                            address: input,
                            public_key: signer.p2pqkh_public_key(&input),
                        },
                    )],
                    true,
                    &BlockInfo::default(),
                    None,
                    PlatformVersion::latest(),
                )
                .expect("expected to store the public key");

            let mut generation_0 = PlatformVersion::latest().clone();
            generation_0
                .drive_abci
                .validation_and_processing
                .validate_address_witnesses = 0;
            let mut exec_ctx =
                StateTransitionExecutionContext::default_for_platform_version(&generation_0)
                    .unwrap();
            let result = st
                .validate_address_witnesses(&drive, None, &mut exec_ctx, &generation_0)
                .expect("should not error");
            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::SignatureError(_)]
            );
            assert!(exec_ctx.operations_slice().is_empty());
        }

        /// An unknown generation of the check is an internal error.
        #[tokio::test]
        async fn should_return_an_internal_error_for_an_unknown_generation() {
            let mut platform_version = PlatformVersion::latest().clone();
            platform_version
                .drive_abci
                .validation_and_processing
                .validate_address_witnesses = 3;
            let st = signed_transfer(1, PlatformVersion::latest()).await;
            let mut exec_ctx =
                StateTransitionExecutionContext::default_for_platform_version(&platform_version)
                    .unwrap();
            let result =
                st.validate_address_witnesses(&drive(), None, &mut exec_ctx, &platform_version);
            assert_matches!(
                result,
                Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                    received: 3,
                    ..
                }))
            );
        }
    }
}
