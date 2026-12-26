use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::execution_operation::signature_verification_operation::SignatureVerificationOperation;
use crate::execution::types::execution_operation::{
    sha256_block_count, RetrieveIdentityInfo, ValidationOperation,
};
use crate::execution::types::signing_key_bounds::SigningKeyBounds;
use crate::execution::types::signing_key_limits::SigningKeyLimits;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::authorization::IdentitySignatureAuthorization;
use crate::execution::validation::state_transition::common::validate_state_transition_identity_signed::v0::{
    convert_to_consensus_signature_error, SUPPORTED_KEY_TYPES,
};
use dpp::consensus::signature::{
    ContractBoundedKeyNonBatchError, IdentityNotFoundError, InvalidIdentityPublicKeyTypeError,
    InvalidSignaturePublicKeyPurposeError, InvalidSignaturePublicKeySecurityLevelError,
    MissingPublicKeyError, PublicKeyBudgetExhaustedError, PublicKeyIsDisabledError,
    PublicKeyWithLimitsCannotSignDataContractTransitionError,
    PublicKeyWithLimitsCannotUpdateKeyLimitsError, SignatureError,
};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::{IdentityPublicKey, PartialIdentity, Purpose};
use dpp::serialization::Signable;
use dpp::smart_contract::action::SmartContractAction;
use dpp::state_transition::smart_contract_transition::accessors::SmartContractTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::validation::{ConsensusValidationResult, SimpleConsensusValidationResult};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive::drive::identity::key::fetch::IdentityKeysRequest;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;

pub(super) trait ValidateStateTransitionIdentitySignatureV3 {
    #[allow(clippy::too_many_arguments)] // Keep explicit versioned validation inputs.
    fn validate_state_transition_identity_signed_v3(
        &self,
        drive: &Drive,
        request_identity_balance: bool,
        request_identity_revision: bool,
        authorization: &dyn IdentitySignatureAuthorization,
        split_transaction_len: Option<usize>,
        transaction: TransactionArg,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<PartialIdentity>, Error>;
}

impl ValidateStateTransitionIdentitySignatureV3 for StateTransition {
    /// Generation 2's checks, in its order, with the signature verified by `authorization`
    /// instead of read from the transition.
    ///
    /// The fetch of the identity with its signing key, every refusal of a key that may not sign
    /// the transition, and the charges for the retrieval and for verifying a signature of the
    /// key's type are execution's, and read nothing the witness holds. Only the verification
    /// is the authorization step's, at the point where generation 2 verified the signature it
    /// read: after the key checks, before the checks of a contract-bound or a limited key. So a
    /// transition refused for several reasons is refused for the same one, and every refusal
    /// is without a fee, as in generation 2.
    ///
    /// One charge generation 2 does not make: the hashing of the bytes the signature is
    /// checked over, by their SHA-256 blocks, beside the charge for verifying it. It is what
    /// the transforms of the transitions an asset lock funds charge for their signature. The
    /// bytes are the signable bytes of a transition in the legacy form, and the whole
    /// transaction, `split_transaction_len`, of one in the split form. Like every charge of
    /// this check it is dropped with a refusal made here, and paid with whatever a transition
    /// that passes the check pays, a later refusal with a fee included.
    fn validate_state_transition_identity_signed_v3(
        &self,
        drive: &Drive,
        request_identity_balance: bool,
        request_identity_revision: bool,
        authorization: &dyn IdentitySignatureAuthorization,
        split_transaction_len: Option<usize>,
        transaction: TransactionArg,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<PartialIdentity>, Error> {
        let key_id =
            self.signature_public_key_id()
                .ok_or(ProtocolError::CorruptedCodeExecution(
                    "state_transition does not have a public key Id to verify".to_string(),
                ))?;

        let Some(owner_id) = self.owner_id() else {
            return Err(ProtocolError::CorruptedCodeExecution(
                "state_transition must have an owner id to be identity signed".to_string(),
            )
            .into());
        };

        let allowed_purposes =
            self.purpose_requirement()
                .ok_or(ProtocolError::CorruptedCodeExecution(
                    "state_transition does not have a key purpose requirement".to_string(),
                ))?;

        let key_request = IdentityKeysRequest::new_specific_key_query(owner_id.as_bytes(), key_id);

        let maybe_partial_identity = match (request_identity_balance, request_identity_revision) {
            (true, true) => {
                // An identity update
                execution_context.add_operation(ValidationOperation::RetrieveIdentity(
                    RetrieveIdentityInfo::one_key_and_balance_and_revision(),
                ));
                drive.fetch_identity_balance_with_keys_and_revision(
                    key_request,
                    transaction,
                    platform_version,
                )?
            }
            (true, false) => {
                // Most state transitions
                execution_context.add_operation(ValidationOperation::RetrieveIdentity(
                    RetrieveIdentityInfo::one_key_and_balance(),
                ));
                drive.fetch_identity_balance_with_keys(
                    key_request,
                    transaction,
                    platform_version,
                )?
            }
            (false, true) => {
                // No state transition requests this
                execution_context.add_operation(ValidationOperation::RetrieveIdentity(
                    RetrieveIdentityInfo::one_key_and_revision(),
                ));
                drive.fetch_identity_revision_with_keys(
                    key_request,
                    transaction,
                    platform_version,
                )?
            }
            (false, false) => {
                // A masternode vote
                execution_context.add_operation(ValidationOperation::RetrieveIdentity(
                    RetrieveIdentityInfo::one_key(),
                ));
                drive.fetch_identity_keys_as_partial_identity(
                    key_request,
                    transaction,
                    platform_version,
                )?
            }
        };

        let Some(partial_identity) = maybe_partial_identity else {
            return Ok(ConsensusValidationResult::new_with_error(
                SignatureError::IdentityNotFoundError(IdentityNotFoundError::new(owner_id)).into(),
            ));
        };

        if !partial_identity.not_found_public_keys.is_empty() {
            return Ok(ConsensusValidationResult::new_with_error(
                SignatureError::MissingPublicKeyError(MissingPublicKeyError::new(key_id)).into(),
            ));
        }

        let Some(public_key) = partial_identity.loaded_public_keys.get(&key_id) else {
            return Ok(ConsensusValidationResult::new_with_error(
                SignatureError::MissingPublicKeyError(MissingPublicKeyError::new(key_id)).into(),
            ));
        };

        if !SUPPORTED_KEY_TYPES.contains(&public_key.key_type()) {
            return Ok(ConsensusValidationResult::new_with_error(
                SignatureError::InvalidIdentityPublicKeyTypeError(
                    InvalidIdentityPublicKeyTypeError::new(public_key.key_type()),
                )
                .into(),
            ));
        }

        if !allowed_purposes.contains(&public_key.purpose()) {
            return Ok(ConsensusValidationResult::new_with_error(
                SignatureError::InvalidSignaturePublicKeyPurposeError(
                    InvalidSignaturePublicKeyPurposeError::new(
                        public_key.purpose(),
                        allowed_purposes,
                    ),
                )
                .into(),
            ));
        }

        let security_levels = self
            .security_level_requirement(public_key.purpose())
            .ok_or(ProtocolError::CorruptedCodeExecution(
                "state_transition does not have security level".to_string(),
            ))?;

        if !security_levels.contains(&public_key.security_level()) {
            return Ok(ConsensusValidationResult::new_with_error(
                SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                    InvalidSignaturePublicKeySecurityLevelError::new(
                        public_key.security_level(),
                        security_levels,
                    ),
                )
                .into(),
            ));
        }

        if public_key.is_disabled() {
            return Ok(ConsensusValidationResult::new_with_error(
                SignatureError::PublicKeyIsDisabledError(PublicKeyIsDisabledError::new(
                    public_key.id(),
                ))
                .into(),
            ));
        }

        // Charged by the key type, which the state holds, whatever the witness carries
        execution_context.add_operation(ValidationOperation::SignatureVerification(
            SignatureVerificationOperation::new(public_key.key_type()),
        ));

        let hash_operation =
            signed_bytes_hash_operation(self, split_transaction_len, platform_version)?;
        if !hash_operation.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(
                hash_operation.errors,
            ));
        }
        execution_context.add_operation(hash_operation.into_data()?);

        let authorization_result =
            authorization.authorize_identity_signature(self, public_key, platform_version)?;
        if !authorization_result.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(
                authorization_result.errors,
            ));
        }

        // A contract-bound AUTHENTICATION key may only act inside its contract; batch members
        // are checked against the bounds in batch advanced-structure validation, and the call of a
        // contract in its state validation.
        if let Some(bounds) = public_key
            .contract_bounds()
            .filter(|_| public_key.purpose() == Purpose::AUTHENTICATION)
        {
            match self {
                StateTransition::Batch(_) => {}
                StateTransition::SmartContract(transition)
                    if matches!(transition.action(), SmartContractAction::Call(_)) =>
                {
                    execution_context.set_signing_key_bounds(SigningKeyBounds {
                        key_id: public_key.id(),
                        bounds: bounds.clone(),
                    });
                }
                _ => {
                    return Ok(ConsensusValidationResult::new_with_error(
                        ContractBoundedKeyNonBatchError::new(public_key.id()).into(),
                    ))
                }
            }
        }

        // Only a key without limits may raise the limits of a key, so a limited key can never
        // top itself up. Refused before the remaining budget is read and billed.
        if public_key.has_limits() && matches!(self, StateTransition::IdentityKeyLimitsUpdate(_)) {
            return Ok(ConsensusValidationResult::new_with_error(
                PublicKeyWithLimitsCannotUpdateKeyLimitsError::new(public_key.id()).into(),
            ));
        }

        let limits = record_key_limits(
            drive,
            &partial_identity,
            public_key,
            transaction,
            execution_context,
            platform_version,
        )?;
        if !limits.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(limits.errors));
        }

        // A data contract and its code commit its owner beyond the transition that sets them up
        // or changes them, so only a key without limits may sign one.
        let changes_contract = match self {
            StateTransition::DataContractCreate(_) | StateTransition::DataContractUpdate(_) => true,
            StateTransition::SmartContract(transition) => transition.action().changes_code(),
            _ => false,
        };
        if public_key.has_limits() && changes_contract {
            return Ok(ConsensusValidationResult::new_with_error(
                PublicKeyWithLimitsCannotSignDataContractTransitionError::new(public_key.id())
                    .into(),
            ));
        }

        Ok(ConsensusValidationResult::new_with_data(partial_identity))
    }
}

/// Admission re-reads the budget, even for a legacy key whose signature and
/// disabled status are left to block execution. Meter the same operations as
/// first admission so every recheck holds the same reserve.
pub(in crate::execution) fn recheck_batch_key(
    st: &StateTransition,
    drive: &Drive,
    context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<PartialIdentity>, Error> {
    let id = st
        .signature_public_key_id()
        .ok_or(ExecutionError::CorruptedCodeExecution(
            "missing batch signing key id",
        ))?;
    let owner = st.owner_id().ok_or(ExecutionError::CorruptedCodeExecution(
        "missing batch owner",
    ))?;
    let request = IdentityKeysRequest::new_specific_key_query(owner.as_bytes(), id);
    context.add_operation(ValidationOperation::RetrieveIdentity(
        RetrieveIdentityInfo::one_key_and_balance(),
    ));
    let Some(identity) = drive.fetch_identity_balance_with_keys(request, None, platform_version)?
    else {
        return Ok(ConsensusValidationResult::new_with_error(
            SignatureError::IdentityNotFoundError(IdentityNotFoundError::new(owner)).into(),
        ));
    };
    if let Some(key) = identity.loaded_public_keys.get(&id) {
        context.add_operation(ValidationOperation::SignatureVerification(
            SignatureVerificationOperation::new(key.key_type()),
        ));
        // Only a batch in the legacy form is rechecked here
        let hash_operation = signed_bytes_hash_operation(st, None, platform_version)?;
        if !hash_operation.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(
                hash_operation.errors,
            ));
        }
        context.add_operation(hash_operation.into_data()?);
        let limits = record_key_limits(drive, &identity, key, None, context, platform_version)?;
        if !limits.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(limits.errors));
        }
    }
    Ok(ConsensusValidationResult::new_with_data(identity))
}

/// The charge for hashing the bytes the identity signature of `state_transition` is checked
/// over: a double SHA-256 of their whole blocks, as the count `platform_version` selects
/// counts them.
///
/// The bytes are the signable bytes of a transition in the legacy form, and the whole
/// transaction, `split_transaction_len` bytes, of one in the split form: the lengths the
/// transforms of the asset lock funded transitions and the address witness check count. A
/// transition whose signable bytes cannot be encoded is refused without a fee, with the error
/// the verification of its signature gives.
fn signed_bytes_hash_operation(
    state_transition: &StateTransition,
    split_transaction_len: Option<usize>,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<ValidationOperation>, Error> {
    let hashed_len = match split_transaction_len {
        Some(transaction_len) => transaction_len,
        None => match state_transition.signable_bytes() {
            Ok(signable_bytes) => signable_bytes.len(),
            Err(error) => {
                return Ok(ConsensusValidationResult::new_with_error(
                    convert_to_consensus_signature_error(error)?,
                ));
            }
        },
    };
    Ok(ConsensusValidationResult::new_with_data(
        ValidationOperation::DoubleSha256(sha256_block_count(hashed_len, platform_version)?),
    ))
}

fn record_key_limits(
    drive: &Drive,
    partial_identity: &PartialIdentity,
    public_key: &IdentityPublicKey,
    transaction: TransactionArg,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    // A limited signing key's limits are recorded for fee validation, which judges the
    // expiry and whether the rest of the budget covers the fee; a spent budget is refused
    // here.
    if public_key.has_limits() {
        let remaining_budget = if public_key.total_budget().is_some() {
            // Priced like the retrieval of one more key of the identity.
            execution_context.add_operation(ValidationOperation::RetrieveIdentity(
                RetrieveIdentityInfo::one_key(),
            ));
            let remaining_budget = drive
                .fetch_identity_key_remaining_budget(
                    partial_identity.id.to_buffer(),
                    public_key.id(),
                    transaction,
                    platform_version,
                )?
                .ok_or_else(|| {
                    Error::Execution(ExecutionError::CorruptedDriveResponse(format!(
                        "key {} of identity {} is budgeted but has no remaining budget in state",
                        public_key.id(),
                        partial_identity.id
                    )))
                })?;
            if remaining_budget == 0 {
                return Ok(ConsensusValidationResult::new_with_error(
                    PublicKeyBudgetExhaustedError::new(public_key.id()).into(),
                ));
            }
            Some(remaining_budget)
        } else {
            None
        };

        execution_context.set_signing_key_limits(SigningKeyLimits {
            key_id: public_key.id(),
            expires_at: public_key.expires_at(),
            remaining_budget,
        });
    }

    Ok(SimpleConsensusValidationResult::new())
}
