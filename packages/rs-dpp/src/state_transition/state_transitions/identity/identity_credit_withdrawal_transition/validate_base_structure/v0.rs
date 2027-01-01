use crate::consensus::basic::{BasicError, UnsupportedFeatureError};
use crate::consensus::ConsensusError;
use crate::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use crate::validation::SimpleConsensusValidationResult;
use crate::version::PlatformVersion;
use crate::ProtocolError;

impl IdentityCreditWithdrawalTransition {
    pub(super) fn validate_base_structure_v0(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        // This is basically disabled, return that it is not enabled

        let error = SimpleConsensusValidationResult::new_with_error(ConsensusError::BasicError(
            BasicError::UnsupportedFeatureError(UnsupportedFeatureError::new(
                "identity credit withdrawals".to_string(),
                platform_version.protocol_version,
            )),
        ));

        Ok(error)
    }
}
