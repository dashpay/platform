use crate::consensus::basic::identity::{
    IdentityCreditTransferToSelfError, InvalidIdentityCreditTransferAmountError,
};

// use dpp::platform_value::
use crate::state_transition::identity_credit_transfer_transition::accessors::IdentityCreditTransferTransitionAccessorsV0;
use crate::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use crate::validation::SimpleConsensusValidationResult;
use crate::version::PlatformVersion;
use crate::ProtocolError;

impl IdentityCreditTransferTransition {
    pub(super) fn validate_base_structure_v0(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let result = SimpleConsensusValidationResult::new();

        if self.identity_id() == self.recipient_id() {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                IdentityCreditTransferToSelfError::default().into(),
            ));
        }

        // Every table holds the 100,000 credits that were written here, so no protocol version
        // changes what it accepts
        let min_amount = platform_version
            .system_limits
            .min_identity_credit_transfer_amount;
        if self.amount() < min_amount {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                InvalidIdentityCreditTransferAmountError::new(self.amount(), min_amount).into(),
            ));
        }

        Ok(result)
    }
}
