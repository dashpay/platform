use crate::consensus::basic::contract_moderation::{
    FeeShareTransferToOurselfError, InvalidFeeShareAmountError,
};
use crate::state_transition::batch_transition::share_base_transition::share_base_transition_accessors::ShareBaseTransitionAccessors;
use crate::state_transition::batch_transition::share_base_transition::v0::v0_methods::ShareBaseTransitionV0Methods;
use crate::state_transition::batch_transition::share_transfer_transition::v0::v0_methods::ShareTransferTransitionV0Methods;
use crate::state_transition::batch_transition::share_transfer_transition::ShareTransferTransition;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_value::Identifier;
use platform_version::version::PlatformVersion;

pub(super) trait ShareTransferTransitionStructureValidationV0 {
    fn validate_structure_v0(
        &self,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>;
}

impl ShareTransferTransitionStructureValidationV0 for ShareTransferTransition {
    /// A transfer moves at least one share and no more than a contract can have
    /// (`SystemLimits::max_contract_fee_shares`), and never to the identity that signs it:
    /// such a transfer would settle and write one holding twice for nothing.
    fn validate_structure_v0(
        &self,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let contract_id = self.base().data_contract_id();
        let max_shares = platform_version.system_limits.max_contract_fee_shares;
        if self.shares() == 0 || self.shares() > max_shares {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                InvalidFeeShareAmountError::new(contract_id, self.shares(), max_shares).into(),
            ));
        }

        if self.recipient_id() == owner_id {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                FeeShareTransferToOurselfError::new(contract_id, owner_id).into(),
            ));
        }

        Ok(SimpleConsensusValidationResult::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consensus::basic::BasicError;
    use crate::consensus::codes::ErrorWithCode;
    use crate::consensus::ConsensusError;
    use crate::state_transition::batch_transition::share_base_transition::v0::ShareBaseTransitionV0;
    use crate::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
    use crate::state_transition::batch_transition::share_transfer_transition::validate_structure::ShareTransferTransitionStructureValidation;
    use crate::state_transition::batch_transition::share_transfer_transition::ShareTransferTransitionV0;
    use assert_matches::assert_matches;

    const OWNER: [u8; 32] = [1; 32];
    const RECIPIENT: [u8; 32] = [2; 32];
    const CONTRACT: [u8; 32] = [3; 32];

    fn transfer(recipient: [u8; 32], shares: u32) -> ShareTransferTransition {
        ShareTransferTransition::V0(ShareTransferTransitionV0 {
            base: ShareBaseTransition::V0(ShareBaseTransitionV0 {
                identity_contract_nonce: 1,
                data_contract_id: Identifier::from(CONTRACT),
            }),
            recipient_id: Identifier::from(recipient),
            shares,
        })
    }

    fn validate(transition: &ShareTransferTransition) -> SimpleConsensusValidationResult {
        transition
            .validate_structure(Identifier::from(OWNER), PlatformVersion::latest())
            .expect("expected the structure to be judged")
    }

    #[test]
    fn should_accept_a_transfer_of_one_share_and_of_every_share_a_contract_can_have() {
        let max_shares = PlatformVersion::latest()
            .system_limits
            .max_contract_fee_shares;
        assert!(validate(&transfer(RECIPIENT, 1)).is_valid());
        assert!(validate(&transfer(RECIPIENT, max_shares)).is_valid());
    }

    #[test]
    fn should_refuse_a_transfer_of_no_shares() {
        let result = validate(&transfer(RECIPIENT, 0));
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(BasicError::InvalidFeeShareAmountError(error))]
                if error.shares() == 0 && error.contract_id() == Identifier::from(CONTRACT)
        );
        assert_eq!(result.errors[0].code(), 10907);
    }

    #[test]
    fn should_refuse_a_transfer_of_more_shares_than_a_contract_can_have() {
        let max_shares = PlatformVersion::latest()
            .system_limits
            .max_contract_fee_shares;
        for shares in [max_shares + 1, u32::MAX] {
            let result = validate(&transfer(RECIPIENT, shares));
            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(BasicError::InvalidFeeShareAmountError(error))]
                    if error.shares() == shares && error.max_shares() == max_shares
            );
        }
    }

    #[test]
    fn should_refuse_a_transfer_to_the_signer() {
        let result = validate(&transfer(OWNER, 5));
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(BasicError::FeeShareTransferToOurselfError(error))]
                if error.identity_id() == Identifier::from(OWNER)
                    && error.contract_id() == Identifier::from(CONTRACT)
        );
        assert_eq!(result.errors[0].code(), 10908);
    }

    #[test]
    fn should_refuse_a_transfer_as_not_active_where_fee_shares_are_not_selected() {
        // Every protocol version before 16, where fee shares start
        for protocol_version in 1..16 {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected the protocol version");
            let result = transfer(RECIPIENT, 1)
                .validate_structure(Identifier::from(OWNER), platform_version)
                .expect("expected the structure to be judged");
            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(error))]
                    if error.state_transition_type() == "ContractFeeShares"
            );
            assert_eq!(result.errors[0].code(), 10603);
        }
    }
}
