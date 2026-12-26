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
        // The kinds that return here select their generation themselves.
        let (generation, proof) = match self {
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
            Self::IdentityCreditTransferToAddresses(_) => (
                slots
                    .identity_credit_transfer_to_addresses_state_transition
                    .basic_structure,
                None,
            ),
            Self::IdentityCreateFromAddresses(_) => (
                slots
                    .identity_create_from_addresses_state_transition
                    .basic_structure,
                None,
            ),
            Self::IdentityTopUpFromAddresses(_) => (
                slots
                    .identity_top_up_from_addresses_state_transition
                    .basic_structure,
                None,
            ),
            Self::AddressFundsTransfer(_) => (slots.address_funds_transfer.basic_structure, None),
            Self::AddressFundingFromAssetLock(st) => (
                slots.address_funds_from_asset_lock.basic_structure,
                Some(st.asset_lock_proof()),
            ),
            Self::AddressCreditWithdrawal(_) => {
                (slots.address_credit_withdrawal.basic_structure, None)
            }
            Self::Shield(_) => (slots.shield_state_transition.basic_structure, None),
            Self::ShieldFromIdentity(_) => (
                slots.shield_from_identity_state_transition.basic_structure,
                None,
            ),
            Self::ShieldedTransfer(_) => (
                slots.shielded_transfer_state_transition.basic_structure,
                None,
            ),
            Self::Unshield(_) => (slots.unshield_state_transition.basic_structure, None),
            Self::IdentityTopUpFromShieldedPool(_) => (
                slots
                    .identity_top_up_from_shielded_pool_state_transition
                    .basic_structure,
                None,
            ),
            Self::TokenShieldedTransferWithShieldedFee(_) => (
                slots
                    .token_shielded_transfer_with_shielded_fee_state_transition
                    .basic_structure,
                None,
            ),
            Self::TokenUnshieldWithShieldedFee(_) => (
                slots
                    .token_unshield_with_shielded_fee_state_transition
                    .basic_structure,
                None,
            ),
            Self::TokenPurchaseFromShieldedPool(_) => (
                slots
                    .token_purchase_from_shielded_pool_state_transition
                    .basic_structure,
                None,
            ),
            Self::PrivateDocumentCreateFromShieldedPool(_) => (
                slots
                    .private_document_create_from_shielded_pool_state_transition
                    .basic_structure,
                None,
            ),
            Self::ShieldFromAssetLock(st) => (
                slots
                    .shield_from_asset_lock_state_transition
                    .basic_structure,
                Some(st.asset_lock_proof()),
            ),
            Self::ShieldedWithdrawal(_) => (
                slots.shielded_withdrawal_state_transition.basic_structure,
                None,
            ),
            Self::IdentityCreateFromShieldedPool(_) => (
                slots
                    .identity_create_from_shielded_pool_state_transition
                    .basic_structure,
                None,
            ),
        };

        // As for every other kind, the node's version tables say whether the rules exist.
        match generation {
            Some(0) => {}
            Some(received) => {
                return Err(ProtocolError::UnknownVersionMismatch {
                    method: format!("{}: validate_base_structure", self.name()),
                    known_versions: vec![0],
                    received,
                })
            }
            None => {
                return Err(ProtocolError::NotSupported(format!(
                    "{}::validate_base_structure",
                    self.name()
                )))
            }
        }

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
    use crate::state_transition::shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0;
    use crate::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;

    #[test]
    fn should_report_a_shielded_kind_without_a_selected_generation_as_not_supported() {
        // Shielding from an identity has no structure generation before protocol version 14.
        let platform_version = PlatformVersion::get(13).unwrap();
        let transition = StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(
            ShieldFromIdentityTransitionV0 {
                identity_id: Default::default(),
                amount: 0,
                actions: vec![],
                anchor: [0; 32],
                proof: vec![],
                binding_signature: [0; 64],
                nonce: 0,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            },
        ));
        let verdict = transition.validate_base_structure(Network::Regtest, platform_version);
        assert!(
            matches!(verdict, Err(ProtocolError::NotSupported(_))),
            "{verdict:?}"
        );
    }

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
