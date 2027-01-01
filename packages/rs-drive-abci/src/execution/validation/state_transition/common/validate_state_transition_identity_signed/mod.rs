use dpp::identity::PartialIdentity;
use dpp::state_transition::StateTransition;
use dpp::validation::ConsensusValidationResult;
use dpp::version::{PlatformVersion};
use drive::drive::Drive;
use drive::grovedb::TransactionArg;
use crate::error::Error;
use crate::error::execution::ExecutionError;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::authorization::IdentitySignatureAuthorization;
use crate::execution::validation::state_transition::common::validate_state_transition_identity_signed::v0::ValidateStateTransitionIdentitySignatureV0;

pub mod v0;
mod v1;
use v1::ValidateStateTransitionIdentitySignatureV1;
mod v2;
use v2::ValidateStateTransitionIdentitySignatureV2;
mod v3;
pub(in crate::execution) use v3::recheck_batch_key;
use v3::ValidateStateTransitionIdentitySignatureV3;

pub trait ValidateStateTransitionIdentitySignature {
    /// Fetches the identity with the key that signed the transition, refuses a key that may
    /// not sign it, charges the retrieval and the verification, and has the signature
    /// verified. `authorization` verifies it from generation 3; generations 0 to 2 verify the
    /// signature the transition carries.
    ///
    /// Generation 3 also charges for hashing the bytes the signature is checked over, by
    /// their SHA-256 blocks: the signable bytes of a transition in the legacy form, and
    /// `split_transaction_len`, the length of the whole transaction, for one in the split
    /// form. `split_transaction_len` is `None` for a transition in the legacy form.
    /// Generations 0 to 2 charge no such hash and are not handed the length.
    #[allow(clippy::too_many_arguments)] // Keep explicit versioned validation inputs.
    fn validate_state_transition_identity_signed(
        &self,
        drive: &Drive,
        request_balance: bool,
        request_revision: bool,
        authorization: &dyn IdentitySignatureAuthorization,
        split_transaction_len: Option<usize>,
        transaction: TransactionArg,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<PartialIdentity>, Error>;
}

impl ValidateStateTransitionIdentitySignature for StateTransition {
    fn validate_state_transition_identity_signed(
        &self,
        drive: &Drive,
        request_balance: bool,
        request_revision: bool,
        authorization: &dyn IdentitySignatureAuthorization,
        split_transaction_len: Option<usize>,
        transaction: TransactionArg,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<PartialIdentity>, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .common_validation_methods
            .validate_state_transition_identity_signed
        {
            0 => self.validate_state_transition_identity_signed_v0(
                drive,
                request_balance,
                request_revision,
                transaction,
                execution_context,
                platform_version,
            ),
            1 => self.validate_state_transition_identity_signed_v1(
                drive,
                request_balance,
                request_revision,
                transaction,
                execution_context,
                platform_version,
            ),
            2 => self.validate_state_transition_identity_signed_v2(
                drive,
                request_balance,
                request_revision,
                transaction,
                execution_context,
                platform_version,
            ),
            3 => self.validate_state_transition_identity_signed_v3(
                drive,
                request_balance,
                request_revision,
                authorization,
                split_transaction_len,
                transaction,
                execution_context,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "StateTransition::validate_state_transition_identity_signature".to_string(),
                known_versions: vec![0, 1, 2, 3],
                received: version,
            })),
        }
    }
}
