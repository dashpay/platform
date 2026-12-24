use crate::identity::state_transition::AssetLockProved;
use crate::state_transition::{
    StateTransition, StateTransitionBaseStructureValidation, StateTransitionStructureValidation,
};
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use dashcore::Network;
use platform_version::version::PlatformVersion;

impl StateTransitionBaseStructureValidation for StateTransition {
    fn validate_base_structure(
        &self,
        network: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let slots = &platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions;
        let proof = match self {
            // The node skips the contract stage before the corresponding slot is active.
            Self::DataContractCreate(_)
                if slots
                    .contract_create_state_transition
                    .basic_structure
                    .is_none() =>
            {
                return Ok(SimpleConsensusValidationResult::new());
            }
            Self::DataContractUpdate(_)
                if slots
                    .contract_update_state_transition
                    .basic_structure
                    .is_none() =>
            {
                return Ok(SimpleConsensusValidationResult::new());
            }
            Self::DataContractCreate(st) => {
                return st.validate_base_structure(network, platform_version)
            }
            Self::DataContractUpdate(st) => {
                return st.validate_base_structure(network, platform_version)
            }
            Self::IdentityCreate(st) => {
                return st.validate_base_structure(network, platform_version)
            }
            Self::IdentityTopUp(st) => {
                return st.validate_base_structure(network, platform_version)
            }
            Self::IdentityCreditWithdrawal(st) => {
                return st.validate_base_structure(network, platform_version)
            }
            Self::IdentityUpdate(st) => {
                return st.validate_base_structure(network, platform_version)
            }
            Self::IdentityCreditTransfer(st) => {
                return st.validate_base_structure(network, platform_version)
            }
            Self::IdentityKeyLimitsUpdate(st) => {
                return st.validate_base_structure(network, platform_version)
            }
            Self::ContractUserModeration(st) => {
                return st.validate_base_structure(network, platform_version)
            }
            Self::ContractFeeClaim(st) => {
                return st.validate_base_structure(network, platform_version)
            }
            Self::Batch(st) => return st.validate_base_structure(platform_version),
            Self::MasternodeVote(_) => return Ok(SimpleConsensusValidationResult::new()),
            Self::AddressFundingFromAssetLock(st) => Some(st.asset_lock_proof()),
            Self::ShieldFromAssetLock(st) => Some(st.asset_lock_proof()),
            Self::IdentityCreditTransferToAddresses(_)
            | Self::IdentityCreateFromAddresses(_)
            | Self::IdentityTopUpFromAddresses(_)
            | Self::AddressFundsTransfer(_)
            | Self::AddressCreditWithdrawal(_)
            | Self::Shield(_)
            | Self::ShieldedTransfer(_)
            | Self::Unshield(_)
            | Self::ShieldedWithdrawal(_)
            | Self::IdentityCreateFromShieldedPool(_)
            | Self::ShieldFromIdentity(_)
            | Self::IdentityTopUpFromShieldedPool(_)
            | Self::TokenShieldedTransferWithShieldedFee(_)
            | Self::TokenUnshieldWithShieldedFee(_)
            | Self::TokenPurchaseFromShieldedPool(_)
            | Self::PrivateDocumentCreateFromShieldedPool(_) => None,
        };

        // The node checks the lock against the attached transaction before the transition body.
        if let Some(proof) = proof {
            let result = proof.validate_structure(platform_version)?;
            if !result.is_valid() {
                return Ok(result);
            }
        }
        Ok(self.validate_structure(platform_version))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state_transition::contract_fee_claim_transition::ContractFeeClaimTransition;
    use crate::state_transition::contract_user_moderation_transition::ContractUserModerationTransition;
    use crate::state_transition::identity_key_limits_update_transition::IdentityKeyLimitsUpdateTransition;

    #[test]
    fn should_report_a_kind_without_a_selected_generation_as_not_supported() {
        let platform_version = PlatformVersion::get(13).unwrap();
        for transition in [
            StateTransition::IdentityKeyLimitsUpdate(IdentityKeyLimitsUpdateTransition::V0(
                Default::default(),
            )),
            StateTransition::ContractUserModeration(ContractUserModerationTransition::V0(
                Default::default(),
            )),
            StateTransition::ContractFeeClaim(ContractFeeClaimTransition::V0(Default::default())),
        ] {
            assert!(matches!(
                transition.validate_base_structure(Network::Regtest, platform_version),
                Err(ProtocolError::NotSupported(_))
            ));
        }
    }
}
