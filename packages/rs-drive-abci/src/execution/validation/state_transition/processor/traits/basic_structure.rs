use crate::error::execution::ExecutionError;
use crate::error::Error;
use dpp::dashcore::Network;
use dpp::identity::state_transition::AssetLockProved;
use dpp::state_transition::{StateTransition, StateTransitionStructureValidation};
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;

/// Validates the structure of the asset lock proof a funding transition mints credits from.
///
/// Every route that turns a Core asset lock into Platform credits owes this check. It binds the
/// instant lock to the transaction attached to the proof and validates that transaction's shape,
/// which is what makes the credited output actually backed by the locked coins. Signature
/// verification alone does not: a quorum signs the lock's own txid, not the attached transaction.
fn validate_asset_lock_proof_structure<T: AssetLockProved>(
    state_transition: &T,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    state_transition
        .asset_lock_proof()
        .validate_structure(platform_version)
        .map_err(Error::Protocol)
}

/// A trait for validating state transitions within a blockchain.
pub(crate) trait StateTransitionBasicStructureValidationV0 {
    /// Validates the structure of a transaction by checking its basic elements.
    ///
    /// # Arguments
    ///
    /// * `network_type` - The network we are on, mainnet/testnet/a devnet/a regtest.
    /// * `platform_version` - The platform version.
    ///
    /// # Returns
    ///
    /// * `Result<SimpleConsensusValidationResult, Error>` - A result with either a SimpleConsensusValidationResult or an Error.
    fn validate_basic_structure(
        &self,
        network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;

    /// True if the state transition has basic structure validation.
    /// Currently only data contract update does not
    fn has_basic_structure_validation(&self, _platform_version: &PlatformVersion) -> bool {
        true
    }
}

impl StateTransitionBasicStructureValidationV0 for StateTransition {
    fn validate_basic_structure(
        &self,
        network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match self {
            StateTransition::MasternodeVote(_) => {
                // no basic structure validation
                Ok(SimpleConsensusValidationResult::new())
            }
            StateTransition::IdentityCreate(st) => {
                st.validate_basic_structure(network_type, platform_version)
            }
            StateTransition::IdentityUpdate(st) => {
                st.validate_basic_structure(network_type, platform_version)
            }
            StateTransition::IdentityKeyLimitsUpdate(st) => {
                st.validate_basic_structure(network_type, platform_version)
            }
            StateTransition::ContractUserModeration(st) => {
                st.validate_basic_structure(network_type, platform_version)
            }
            StateTransition::ContractFeeClaim(st) => {
                st.validate_basic_structure(network_type, platform_version)
            }
            StateTransition::IdentityTopUp(st) => {
                st.validate_basic_structure(network_type, platform_version)
            }
            StateTransition::IdentityCreditWithdrawal(st) => {
                st.validate_basic_structure(network_type, platform_version)
            }
            StateTransition::Batch(st) => {
                st.validate_basic_structure(network_type, platform_version)
            }
            StateTransition::IdentityCreditTransfer(st) => {
                st.validate_basic_structure(network_type, platform_version)
            }
            StateTransition::DataContractCreate(st) => {
                if platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .contract_create_state_transition
                    .basic_structure
                    .is_some()
                {
                    st.validate_basic_structure(network_type, platform_version)
                } else {
                    Ok(SimpleConsensusValidationResult::new())
                }
            }
            StateTransition::DataContractUpdate(st) => {
                if platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .contract_update_state_transition
                    .basic_structure
                    .is_some()
                {
                    st.validate_basic_structure(network_type, platform_version)
                } else {
                    Ok(SimpleConsensusValidationResult::new())
                }
            }
            StateTransition::IdentityCreditTransferToAddresses(st) => {
                match platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .identity_credit_transfer_to_addresses_state_transition
                    .basic_structure
                {
                    Some(0) => {
                        // There is nothing expensive to add as validation methods to the execution context
                        Ok(st.validate_structure(platform_version))
                    }
                    Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                        method: "identity create from addresses transition: validate_basic_structure"
                            .to_string(),
                        known_versions: vec![0],
                        received: version,
                    })),
                    None => Err(Error::Execution(ExecutionError::VersionNotActive {
                        method: "identity create from addresses transition: validate_basic_structure"
                            .to_string(),
                        known_versions: vec![0],
                    })),
                }
            }
            StateTransition::IdentityCreateFromAddresses(st) => {
                match platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .identity_create_from_addresses_state_transition
                    .basic_structure
                {
                    Some(0) => {
                        // There is nothing expensive to add as validation methods to the execution context
                        Ok(st.validate_structure(platform_version))
                    }
                    Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                        method: "identity create from addresses transition: validate_basic_structure"
                            .to_string(),
                        known_versions: vec![0],
                        received: version,
                    })),
                    None => Err(Error::Execution(ExecutionError::VersionNotActive {
                        method: "identity create from addresses transition: validate_basic_structure"
                            .to_string(),
                        known_versions: vec![0],
                    })),
                }
            }
            StateTransition::IdentityTopUpFromAddresses(st) => {
                match platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .identity_top_up_from_addresses_state_transition
                    .basic_structure
                {
                    Some(0) => {
                        // There is nothing expensive to add as validation methods to the execution context
                        Ok(st.validate_structure(platform_version))
                    }
                    Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                        method: "identity create from addresses transition: validate_basic_structure"
                            .to_string(),
                        known_versions: vec![0],
                        received: version,
                    })),
                    None => Err(Error::Execution(ExecutionError::VersionNotActive {
                        method: "identity create from addresses transition: validate_basic_structure"
                            .to_string(),
                        known_versions: vec![0],
                    })),
                }
            }
            StateTransition::AddressFundsTransfer(st) => {
                match platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .address_funds_transfer
                    .basic_structure
                {
                    Some(0) => {
                        // There is nothing expensive to add as validation methods to the execution context
                        Ok(st.validate_structure(platform_version))
                    }
                    Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                        method: "identity create from addresses transition: validate_basic_structure"
                            .to_string(),
                        known_versions: vec![0],
                        received: version,
                    })),
                    None => Err(Error::Execution(ExecutionError::VersionNotActive {
                        method: "identity create from addresses transition: validate_basic_structure"
                            .to_string(),
                        known_versions: vec![0],
                    })),
                }
            }
            StateTransition::AddressFundingFromAssetLock(st) => {
                match platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .address_funds_from_asset_lock
                    .basic_structure
                {
                    Some(0) => {
                        // The asset lock proof must be validated before anything downstream reads
                        // the credited output: an instant lock only authenticates its own txid.
                        let result = validate_asset_lock_proof_structure(st, platform_version)?;
                        if !result.is_valid() {
                            return Ok(result);
                        }

                        // There is nothing expensive to add as validation methods to the execution context
                        Ok(st.validate_structure(platform_version))
                    }
                    Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                        method: "identity create from addresses transition: validate_basic_structure"
                            .to_string(),
                        known_versions: vec![0],
                        received: version,
                    })),
                    None => Err(Error::Execution(ExecutionError::VersionNotActive {
                        method: "identity create from addresses transition: validate_basic_structure"
                            .to_string(),
                        known_versions: vec![0],
                    })),
                }
            }
            StateTransition::AddressCreditWithdrawal(st) => {
                match platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .address_credit_withdrawal
                    .basic_structure
                {
                    Some(0) => {
                        // There is nothing expensive to add as validation methods to the execution context
                        Ok(st.validate_structure(platform_version))
                    }
                    Some(version) => {
                        Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                            method:
                                "address credit withdrawal transition: validate_basic_structure"
                                    .to_string(),
                            known_versions: vec![0],
                            received: version,
                        }))
                    }
                    None => Err(Error::Execution(ExecutionError::VersionNotActive {
                        method: "address credit withdrawal transition: validate_basic_structure"
                            .to_string(),
                        known_versions: vec![0],
                    })),
                }
            }
            StateTransition::Shield(st) => {
                match platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .shield_state_transition
                    .basic_structure
                {
                    Some(0) => Ok(st.validate_structure(platform_version)),
                    Some(version) => {
                        Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                            method: "shield transition: validate_basic_structure".to_string(),
                            known_versions: vec![0],
                            received: version,
                        }))
                    }
                    None => Err(Error::Execution(ExecutionError::VersionNotActive {
                        method: "shield transition: validate_basic_structure".to_string(),
                        known_versions: vec![0],
                    })),
                }
            }
            StateTransition::ShieldFromIdentity(st) => {
                match platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .shield_from_identity_state_transition
                    .basic_structure
                {
                    Some(0) => Ok(st.validate_structure(platform_version)),
                    Some(version) => {
                        Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                            method: "shield from identity transition: validate_basic_structure"
                                .to_string(),
                            known_versions: vec![0],
                            received: version,
                        }))
                    }
                    None => Err(Error::Execution(ExecutionError::VersionNotActive {
                        method: "shield from identity transition: validate_basic_structure"
                            .to_string(),
                        known_versions: vec![0],
                    })),
                }
            }
            StateTransition::ShieldedTransfer(st) => {
                match platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .shielded_transfer_state_transition
                    .basic_structure
                {
                    Some(0) => Ok(st.validate_structure(platform_version)),
                    Some(version) => {
                        Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                            method: "shielded transfer transition: validate_basic_structure"
                                .to_string(),
                            known_versions: vec![0],
                            received: version,
                        }))
                    }
                    None => Err(Error::Execution(ExecutionError::VersionNotActive {
                        method: "shielded transfer transition: validate_basic_structure"
                            .to_string(),
                        known_versions: vec![0],
                    })),
                }
            }
            StateTransition::Unshield(st) => {
                match platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .unshield_state_transition
                    .basic_structure
                {
                    Some(0) => Ok(st.validate_structure(platform_version)),
                    Some(version) => {
                        Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                            method: "unshield transition: validate_basic_structure".to_string(),
                            known_versions: vec![0],
                            received: version,
                        }))
                    }
                    None => Err(Error::Execution(ExecutionError::VersionNotActive {
                        method: "unshield transition: validate_basic_structure".to_string(),
                        known_versions: vec![0],
                    })),
                }
            }
            StateTransition::IdentityTopUpFromShieldedPool(st) => {
                match platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .identity_top_up_from_shielded_pool_state_transition
                    .basic_structure
                {
                    Some(0) => Ok(st.validate_structure(platform_version)),
                    Some(version) => {
                        Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                            method: "identity top up from shielded pool transition: validate_basic_structure".to_string(),
                            known_versions: vec![0],
                            received: version,
                        }))
                    }
                    None => Err(Error::Execution(ExecutionError::VersionNotActive {
                        method: "identity top up from shielded pool transition: validate_basic_structure".to_string(),
                        known_versions: vec![0],
                    })),
                }
            }
            StateTransition::TokenShieldedTransferWithShieldedFee(st) => {
                match platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .token_shielded_transfer_with_shielded_fee_state_transition
                    .basic_structure
                {
                    Some(0) => Ok(st.validate_structure(platform_version)),
                    Some(version) => {
                        Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                            method: "token shielded transfer with shielded fee transition: validate_basic_structure".to_string(),
                            known_versions: vec![0],
                            received: version,
                        }))
                    }
                    None => Err(Error::Execution(ExecutionError::VersionNotActive {
                        method: "token shielded transfer with shielded fee transition: validate_basic_structure".to_string(),
                        known_versions: vec![0],
                    })),
                }
            }
            StateTransition::TokenUnshieldWithShieldedFee(st) => {
                match platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .token_unshield_with_shielded_fee_state_transition
                    .basic_structure
                {
                    Some(0) => Ok(st.validate_structure(platform_version)),
                    Some(version) => {
                        Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                            method: "token unshield with shielded fee transition: validate_basic_structure".to_string(),
                            known_versions: vec![0],
                            received: version,
                        }))
                    }
                    None => Err(Error::Execution(ExecutionError::VersionNotActive {
                        method: "token unshield with shielded fee transition: validate_basic_structure".to_string(),
                        known_versions: vec![0],
                    })),
                }
            }
            StateTransition::TokenPurchaseFromShieldedPool(st) => {
                match platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .token_purchase_from_shielded_pool_state_transition
                    .basic_structure
                {
                    Some(0) => Ok(st.validate_structure(platform_version)),
                    Some(version) => {
                        Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                            method: "token purchase from shielded pool transition: validate_basic_structure".to_string(),
                            known_versions: vec![0],
                            received: version,
                        }))
                    }
                    None => Err(Error::Execution(ExecutionError::VersionNotActive {
                        method: "token purchase from shielded pool transition: validate_basic_structure".to_string(),
                        known_versions: vec![0],
                    })),
                }
            }
            StateTransition::PrivateDocumentCreateFromShieldedPool(st) => {
                match platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .private_document_create_from_shielded_pool_state_transition
                    .basic_structure
                {
                    Some(0) => Ok(st.validate_structure(platform_version)),
                    Some(version) => {
                        Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                            method: "private document create from shielded pool transition: validate_basic_structure".to_string(),
                            known_versions: vec![0],
                            received: version,
                        }))
                    }
                    None => Err(Error::Execution(ExecutionError::VersionNotActive {
                        method: "private document create from shielded pool transition: validate_basic_structure".to_string(),
                        known_versions: vec![0],
                    })),
                }
            }
            StateTransition::ShieldFromAssetLock(st) => {
                match platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .shield_from_asset_lock_state_transition
                    .basic_structure
                {
                    Some(0) => {
                        // The asset lock proof must be validated before anything downstream reads
                        // the credited output: an instant lock only authenticates its own txid.
                        let result = validate_asset_lock_proof_structure(st, platform_version)?;
                        if !result.is_valid() {
                            return Ok(result);
                        }

                        Ok(st.validate_structure(platform_version))
                    }
                    Some(version) => {
                        Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                            method: "shield from asset lock transition: validate_basic_structure"
                                .to_string(),
                            known_versions: vec![0],
                            received: version,
                        }))
                    }
                    None => Err(Error::Execution(ExecutionError::VersionNotActive {
                        method: "shield from asset lock transition: validate_basic_structure"
                            .to_string(),
                        known_versions: vec![0],
                    })),
                }
            }
            StateTransition::ShieldedWithdrawal(st) => {
                match platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .shielded_withdrawal_state_transition
                    .basic_structure
                {
                    Some(0) => Ok(st.validate_structure(platform_version)),
                    Some(version) => {
                        Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                            method: "shielded withdrawal transition: validate_basic_structure"
                                .to_string(),
                            known_versions: vec![0],
                            received: version,
                        }))
                    }
                    None => Err(Error::Execution(ExecutionError::VersionNotActive {
                        method: "shielded withdrawal transition: validate_basic_structure"
                            .to_string(),
                        known_versions: vec![0],
                    })),
                }
            }
            StateTransition::IdentityCreateFromShieldedPool(st) => {
                match platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .identity_create_from_shielded_pool_state_transition
                    .basic_structure
                {
                    Some(0) => Ok(st.validate_structure(platform_version)),
                    Some(version) => {
                        Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                            method:
                                "identity create from shielded pool transition: validate_basic_structure"
                                    .to_string(),
                            known_versions: vec![0],
                            received: version,
                        }))
                    }
                    None => Err(Error::Execution(ExecutionError::VersionNotActive {
                        method:
                            "identity create from shielded pool transition: validate_basic_structure"
                                .to_string(),
                        known_versions: vec![0],
                    })),
                }
            }
        }
    }
    fn has_basic_structure_validation(&self, platform_version: &PlatformVersion) -> bool {
        match self {
            StateTransition::DataContractCreate(_) => {
                // Added in protocol version 9 (version 2.0)
                platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .contract_create_state_transition
                    .basic_structure
                    .is_some()
            }
            StateTransition::DataContractUpdate(_) => {
                // Added in protocol version 9  (version 2.0)
                platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .contract_update_state_transition
                    .basic_structure
                    .is_some()
            }
            StateTransition::Batch(_)
            | StateTransition::IdentityCreate(_)
            | StateTransition::IdentityTopUp(_)
            | StateTransition::IdentityCreditWithdrawal(_)
            | StateTransition::IdentityUpdate(_)
            | StateTransition::IdentityKeyLimitsUpdate(_)
            | StateTransition::ContractUserModeration(_)
            | StateTransition::ContractFeeClaim(_)
            | StateTransition::IdentityCreditTransfer(_)
            | StateTransition::AddressFundsTransfer(_)
            | StateTransition::IdentityCreditTransferToAddresses(_)
            | StateTransition::IdentityCreateFromAddresses(_)
            | StateTransition::IdentityTopUpFromAddresses(_)
            | StateTransition::AddressFundingFromAssetLock(_)
            | StateTransition::AddressCreditWithdrawal(_) => true,
            StateTransition::Shield(_) => platform_version
                .drive_abci
                .validation_and_processing
                .state_transitions
                .shield_state_transition
                .basic_structure
                .is_some(),
            StateTransition::ShieldFromIdentity(_) => platform_version
                .drive_abci
                .validation_and_processing
                .state_transitions
                .shield_from_identity_state_transition
                .basic_structure
                .is_some(),
            StateTransition::ShieldedTransfer(_) => platform_version
                .drive_abci
                .validation_and_processing
                .state_transitions
                .shielded_transfer_state_transition
                .basic_structure
                .is_some(),
            StateTransition::Unshield(_) => platform_version
                .drive_abci
                .validation_and_processing
                .state_transitions
                .unshield_state_transition
                .basic_structure
                .is_some(),
            StateTransition::IdentityTopUpFromShieldedPool(_) => platform_version
                .drive_abci
                .validation_and_processing
                .state_transitions
                .identity_top_up_from_shielded_pool_state_transition
                .basic_structure
                .is_some(),
            StateTransition::TokenShieldedTransferWithShieldedFee(_) => platform_version
                .drive_abci
                .validation_and_processing
                .state_transitions
                .token_shielded_transfer_with_shielded_fee_state_transition
                .basic_structure
                .is_some(),
            StateTransition::TokenUnshieldWithShieldedFee(_) => platform_version
                .drive_abci
                .validation_and_processing
                .state_transitions
                .token_unshield_with_shielded_fee_state_transition
                .basic_structure
                .is_some(),
            StateTransition::TokenPurchaseFromShieldedPool(_) => platform_version
                .drive_abci
                .validation_and_processing
                .state_transitions
                .token_purchase_from_shielded_pool_state_transition
                .basic_structure
                .is_some(),
            StateTransition::PrivateDocumentCreateFromShieldedPool(_) => platform_version
                .drive_abci
                .validation_and_processing
                .state_transitions
                .private_document_create_from_shielded_pool_state_transition
                .basic_structure
                .is_some(),
            StateTransition::ShieldFromAssetLock(_) => platform_version
                .drive_abci
                .validation_and_processing
                .state_transitions
                .shield_from_asset_lock_state_transition
                .basic_structure
                .is_some(),
            StateTransition::ShieldedWithdrawal(_) => platform_version
                .drive_abci
                .validation_and_processing
                .state_transitions
                .shielded_withdrawal_state_transition
                .basic_structure
                .is_some(),
            StateTransition::IdentityCreateFromShieldedPool(_) => platform_version
                .drive_abci
                .validation_and_processing
                .state_transitions
                .identity_create_from_shielded_pool_state_transition
                .basic_structure
                .is_some(),
            StateTransition::MasternodeVote(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use dpp::state_transition::batch_transition::BatchTransition;
    use dpp::state_transition::batch_transition::BatchTransitionV0;
    use dpp::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
    use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
    use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
    use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
    use dpp::state_transition::identity_credit_withdrawal_transition::v0::IdentityCreditWithdrawalTransitionV0;
    use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
    use dpp::state_transition::identity_topup_transition::v0::IdentityTopUpTransitionV0;
    use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
    use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
    use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
    use dpp::state_transition::masternode_vote_transition::v0::MasternodeVoteTransitionV0;
    use dpp::state_transition::masternode_vote_transition::MasternodeVoteTransition;
    use dpp::ProtocolError;

    #[test]
    fn should_report_an_unknown_base_structure_generation_as_a_protocol_error() {
        let mut platform_version = PlatformVersion::latest().clone();
        platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_credit_transfer_state_transition
            .basic_structure = Some(u16::MAX);
        let transition = StateTransition::IdentityCreditTransfer(
            IdentityCreditTransferTransition::V0(Default::default()),
        );
        let result = transition.validate_basic_structure(Network::Regtest, &platform_version);
        assert!(
            matches!(
                result,
                Err(Error::Protocol(ProtocolError::UnknownVersionMismatch {
                    received: u16::MAX,
                    ..
                }))
            ),
            "{result:?}"
        );
    }

    mod base_structure {
        use super::*;
        use crate::execution::validation::state_transition::authorization::tests::transitions_with_signatures_or_bundles;
        use dpp::consensus::codes::ErrorWithCode;
        use dpp::dashcore::hashes::Hash;
        use dpp::dashcore::transaction::special_transaction::TransactionPayload;
        use dpp::dashcore::{PrivateKey, ScriptBuf, TxIn, Txid};
        use dpp::data_contract::accessors::v0::DataContractV0Setters;
        use dpp::data_contract::accessors::v1::DataContractV1Setters;
        use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
        use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Setters;
        use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_function::DistributionFunction;
        use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_recipient::TokenDistributionRecipient;
        use dpp::data_contract::associated_token::token_perpetual_distribution::reward_distribution_type::RewardDistributionType;
        use dpp::data_contract::associated_token::token_perpetual_distribution::v0::TokenPerpetualDistributionV0;
        use dpp::data_contract::associated_token::token_perpetual_distribution::TokenPerpetualDistribution;
        use dpp::data_contract::config::moderation::ContractModerationReason;
        use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
        use dpp::data_contract::TokenConfiguration;
        use dpp::identity::core_script::CoreScript;
        use dpp::identity::state_transition::asset_lock_proof::AssetLockProof;
        use dpp::identity::{KeyType, Purpose, SecurityLevel};
        use dpp::prelude::Identifier;
        use dpp::state_transition::address_credit_withdrawal_transition::AddressCreditWithdrawalTransition;
        use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
        use dpp::state_transition::contract_fee_claim_transition::ContractFeeClaimTransition;
        use dpp::state_transition::contract_user_moderation_transition::v0::ContractUserModerationTransitionV0;
        use dpp::state_transition::contract_user_moderation_transition::{
            ContractUserModerationAction as Action, ContractUserModerationTransition,
        };
        use dpp::state_transition::data_contract_create_transition::DataContractCreateTransitionV0;
        use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransitionV0;
        use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
        use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
        use dpp::state_transition::identity_key_limits_update_transition::v0::IdentityKeyLimitsUpdateTransitionV0;
        use dpp::state_transition::identity_key_limits_update_transition::IdentityKeyLimitsUpdateTransition;
        use dpp::state_transition::identity_topup_from_addresses_transition::IdentityTopUpFromAddressesTransition;
        use dpp::state_transition::public_key_in_creation::v1::IdentityPublicKeyInCreationV1;
        use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
        use dpp::state_transition::{StateTransitionBaseStructureValidation, StateTransitionType};
        use dpp::tests::fixtures::{
            get_data_contract_fixture, get_token_conventions_with_localizations_fixture,
            raw_instant_asset_lock_proof_fixture,
        };
        use dpp::withdrawal::Pooling;
        use platform_version::version::LATEST_VERSION;
        use std::collections::BTreeSet;

        fn limits(total_budget: Option<u64>) -> StateTransition {
            StateTransition::IdentityKeyLimitsUpdate(IdentityKeyLimitsUpdateTransition::V0(
                IdentityKeyLimitsUpdateTransitionV0 {
                    total_budget,
                    ..Default::default()
                },
            ))
        }

        fn moderation(action: Action) -> StateTransition {
            StateTransition::ContractUserModeration(ContractUserModerationTransition::V0(
                ContractUserModerationTransitionV0 {
                    action,
                    ..Default::default()
                },
            ))
        }

        fn claim() -> StateTransition {
            StateTransition::ContractFeeClaim(ContractFeeClaimTransition::V0(Default::default()))
        }

        fn assert_codes(
            transition: StateTransition,
            expected: &[u32],
            platform_version: &PlatformVersion,
        ) {
            assert_network_codes(transition, Network::Regtest, expected, platform_version)
        }

        fn assert_network_codes(
            transition: StateTransition,
            network: Network,
            expected: &[u32],
            platform_version: &PlatformVersion,
        ) {
            let result = transition
                .validate_basic_structure(network, platform_version)
                .unwrap();
            assert_eq!(
                result
                    .errors
                    .iter()
                    .map(ErrorWithCode::code)
                    .collect::<Vec<_>>(),
                expected,
                "protocol {} on {network:?}: {transition:?}",
                platform_version.protocol_version
            );
        }

        fn distribution_contract(
            interval: u64,
            platform_version: &PlatformVersion,
        ) -> DataContractInSerializationFormat {
            let mut contract =
                get_data_contract_fixture(None, 1, platform_version.protocol_version)
                    .data_contract_owned();
            let mut token = TokenConfigurationV0::default_most_restrictive();
            token.conventions = get_token_conventions_with_localizations_fixture(1);
            token.distribution_rules.set_perpetual_distribution(Some(
                TokenPerpetualDistribution::V0(TokenPerpetualDistributionV0 {
                    distribution_type: RewardDistributionType::BlockBasedDistribution {
                        interval,
                        function: DistributionFunction::FixedAmount { amount: 1 },
                    },
                    distribution_recipient: TokenDistributionRecipient::Identity(Identifier::new(
                        [1; 32],
                    )),
                }),
            ));
            contract.set_tokens([(0, TokenConfiguration::V0(token))].into());
            DataContractInSerializationFormat::try_from_data_contract_for_transition(
                &contract,
                platform_version,
            )
            .unwrap()
        }

        fn contracts(data_contract: DataContractInSerializationFormat) -> [StateTransition; 2] {
            [
                StateTransition::DataContractCreate(
                    DataContractCreateTransitionV0 {
                        data_contract: data_contract.clone(),
                        identity_nonce: 1,
                        user_fee_increase: 0,
                        signature_public_key_id: 0,
                        signature: Default::default(),
                    }
                    .into(),
                ),
                StateTransition::DataContractUpdate(
                    DataContractUpdateTransitionV0 {
                        data_contract,
                        identity_contract_nonce: 1,
                        user_fee_increase: 0,
                        signature_public_key_id: 0,
                        signature: Default::default(),
                    }
                    .into(),
                ),
            ]
        }

        fn check_contracts(platform_version: &PlatformVersion) {
            let networks = [
                (Network::Mainnet, 100),
                (Network::Testnet, 5),
                (Network::Devnet, 2),
                (Network::Regtest, 1),
            ];
            for interval in [1, 2, 5, 100] {
                let [create, update] = contracts(distribution_contract(interval, platform_version));
                for (network, minimum) in networks {
                    let expected: &[u32] = if interval < minimum { &[10272] } else { &[] };
                    assert_network_codes(create.clone(), network, expected, platform_version);

                    // From protocol version 16, state validation uses the stored contract
                    // to check intervals only for tokens the update adds.
                    let update_expected = if platform_version.protocol_version >= 16 {
                        &[]
                    } else {
                        expected
                    };
                    assert_network_codes(
                        update.clone(),
                        network,
                        update_expected,
                        platform_version,
                    );
                }
            }

            // An update may carry a later contract version. Only creation requires version one.
            let mut contract =
                get_data_contract_fixture(None, 1, platform_version.protocol_version)
                    .data_contract_owned();
            contract.set_version(2);
            let [create, update] = contracts(
                DataContractInSerializationFormat::try_from_data_contract_for_transition(
                    &contract,
                    platform_version,
                )
                .unwrap(),
            );
            let old_version = PlatformVersion::get(1).unwrap();
            let old_config =
                DataContractInSerializationFormat::try_from_data_contract_for_transition(
                    &get_data_contract_fixture(None, 1, 1).data_contract_owned(),
                    old_version,
                )
                .unwrap();
            for (network, _) in networks {
                assert_network_codes(create.clone(), network, &[10212], platform_version);
                assert_network_codes(update.clone(), network, &[], platform_version);
                let expected: &[u32] = if platform_version.protocol_version >= 12 {
                    &[40002]
                } else {
                    &[]
                };
                for transition in contracts(old_config.clone()) {
                    assert_network_codes(transition, network, expected, platform_version);
                }
            }
        }

        fn check_funding(platform_version: &PlatformVersion) {
            // One fixed key, so every protocol version judges the same funding transaction.
            let one_time_key = PrivateKey::from_byte_array(&[7; 32], Network::Testnet)
                .expect("expected a private key");
            let proof = raw_instant_asset_lock_proof_fixture(Some(one_time_key), None);
            let identity_id = AssetLockProof::Instant(proof.clone())
                .create_identifier()
                .unwrap();
            let check = |proof, expected: &[u32]| {
                let asset_lock_proof = AssetLockProof::Instant(proof);
                assert_codes(
                    StateTransition::IdentityTopUp(IdentityTopUpTransition::V0(
                        IdentityTopUpTransitionV0 {
                            asset_lock_proof: asset_lock_proof.clone(),
                            ..Default::default()
                        },
                    )),
                    expected,
                    platform_version,
                );
                assert_codes(
                    StateTransition::IdentityCreate(IdentityCreateTransition::V0(
                        IdentityCreateTransitionV0 {
                            asset_lock_proof,
                            identity_id,
                            ..Default::default()
                        },
                    )),
                    expected,
                    platform_version,
                );
            };
            check(proof.clone(), &[]);
            let mut mismatch = proof.clone();
            mismatch.instant_lock.txid = Txid::all_zeros();
            check(mismatch, &[10502]);
            let mut missing_output = proof.clone();
            missing_output.output_index = 1;
            check(missing_output, &[10505]);
            let mut missing_payload = proof.clone();
            missing_payload.transaction.special_transaction_payload = None;
            missing_payload.instant_lock.txid = missing_payload.transaction.txid();
            check(missing_payload, &[10509]);
            let mut invalid_script = proof.clone();
            let Some(TransactionPayload::AssetLockPayloadType(payload)) = invalid_script
                .transaction
                .special_transaction_payload
                .as_mut()
            else {
                panic!("expected an asset lock")
            };
            payload.credit_outputs[0].script_pubkey = ScriptBuf::new();
            invalid_script.instant_lock.txid = invalid_script.transaction.txid();
            check(invalid_script, &[10510]);
            if platform_version.protocol_version >= 11 {
                let mut too_many = proof.clone();
                too_many.transaction.input = vec![TxIn::default(); 101];
                too_many.instant_lock.txid = too_many.transaction.txid();
                check(too_many, &[10534]);
            }
            let create = |public_keys| {
                StateTransition::IdentityCreate(IdentityCreateTransition::V0(
                    IdentityCreateTransitionV0 {
                        asset_lock_proof: AssetLockProof::Instant(proof.clone()),
                        public_keys,
                        ..Default::default()
                    },
                ))
            };
            // Even a mismatched id must not mask the key count error.
            assert_codes(
                create(vec![IdentityPublicKeyInCreation::V0(Default::default()); 7]),
                &[40205],
                platform_version,
            );
            let wrong_id: &[u32] = if platform_version.protocol_version >= 15 {
                &[10102]
            } else {
                &[]
            };
            assert_codes(create(vec![]), wrong_id, platform_version);
        }

        fn check_updates(platform_version: &PlatformVersion) {
            let check = |disable_public_keys, add_public_keys, expected: &[u32]| {
                assert_codes(
                    StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(
                        IdentityUpdateTransitionV0 {
                            disable_public_keys,
                            add_public_keys,
                            ..Default::default()
                        },
                    )),
                    expected,
                    platform_version,
                )
            };
            let key = IdentityPublicKeyInCreation::V0(Default::default());
            check(vec![0], vec![], &[]);
            check(vec![], vec![], &[10526]);
            check((0..11).collect(), vec![], &[40205]);
            check(vec![0, 0], vec![], &[10501]);
            check(vec![0; 11], vec![], &[40205, 10501]);
            check(vec![0], vec![key.clone()], &[10516]);
            check(vec![], vec![key.clone(); 7], &[40205]);
            check(vec![], vec![key; 2], &[10501]);

            let key = IdentityPublicKeyInCreationV1 {
                key_type: KeyType::ECDSA_SECP256K1,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                ..Default::default()
            };
            check(
                vec![],
                vec![
                    IdentityPublicKeyInCreation::V1(key.clone()),
                    IdentityPublicKeyInCreation::V1(IdentityPublicKeyInCreationV1 {
                        id: 1,
                        ..key.clone()
                    }),
                ],
                &[10500],
            );
            let added =
                |key, code| check(vec![], vec![IdentityPublicKeyInCreation::V1(key)], &[code]);
            added(
                IdentityPublicKeyInCreationV1 {
                    purpose: Purpose::TRANSFER,
                    ..key.clone()
                },
                10519,
            );
            if platform_version.protocol_version >= 14 {
                added(
                    IdentityPublicKeyInCreationV1 {
                        security_level: SecurityLevel::MASTER,
                        total_budget: Some(1),
                        ..key.clone()
                    },
                    10536,
                );
                added(
                    IdentityPublicKeyInCreationV1 {
                        total_budget: Some(0),
                        ..key.clone()
                    },
                    10537,
                );
                added(
                    IdentityPublicKeyInCreationV1 {
                        key_type: KeyType::ECDSA_HASH160,
                        ..key.clone()
                    },
                    10511,
                );
                added(
                    IdentityPublicKeyInCreationV1 {
                        key_type: KeyType::ML_KEM_768,
                        ..key.clone()
                    },
                    10540,
                );
                added(
                    IdentityPublicKeyInCreationV1 {
                        key_type: KeyType::ECDSA_P384,
                        ..key.clone()
                    },
                    10541,
                );
            }
            if platform_version.protocol_version >= 16 {
                added(
                    IdentityPublicKeyInCreationV1 {
                        expires_at: Some(1),
                        ..key
                    },
                    10542,
                );
            }
        }

        fn check_withdrawals(platform_version: &PlatformVersion) {
            let check = |withdrawal, expected: &[u32]| {
                assert_codes(
                    StateTransition::IdentityCreditWithdrawal(
                        IdentityCreditWithdrawalTransition::V1(withdrawal),
                    ),
                    expected,
                    platform_version,
                )
            };
            let valid = IdentityCreditWithdrawalTransitionV1 {
                amount: 3_000_000,
                core_fee_per_byte: 1,
                ..Default::default()
            };
            if platform_version.protocol_version <= 3 {
                check(valid, &[10006]);
                check(Default::default(), &[10006]);
                return;
            }
            check(valid.clone(), &[]);
            check(
                IdentityCreditWithdrawalTransitionV1 {
                    amount: 1,
                    ..valid.clone()
                },
                &[10525],
            );
            check(
                IdentityCreditWithdrawalTransitionV1 {
                    amount: u64::MAX,
                    ..valid.clone()
                },
                &[10525],
            );
            check(
                IdentityCreditWithdrawalTransitionV1 {
                    pooling: Pooling::Standard,
                    ..valid.clone()
                },
                &[10523],
            );
            check(
                IdentityCreditWithdrawalTransitionV1 {
                    amount: 1,
                    pooling: Pooling::Standard,
                    ..valid.clone()
                },
                &[10525, 10523],
            );
            check(
                IdentityCreditWithdrawalTransitionV1 {
                    core_fee_per_byte: 4,
                    ..valid.clone()
                },
                &[10522],
            );
            check(
                IdentityCreditWithdrawalTransitionV1 {
                    output_script: Some(CoreScript::new(ScriptBuf::new())),
                    ..valid.clone()
                },
                &[10521],
            );
            if platform_version.protocol_version >= 14 {
                check(
                    IdentityCreditWithdrawalTransitionV1 {
                        core_fee_per_byte: 10_946,
                        ..valid.clone()
                    },
                    &[10522],
                );
                check(
                    IdentityCreditWithdrawalTransitionV1 {
                        amount: 1_000_000,
                        ..valid
                    },
                    &[10525],
                );
            }
        }

        #[test]
        fn should_keep_the_base_structure_answers_of_every_shipped_version() {
            // Pin the node's ordered answers independently of the implementation it calls.
            for version in 1..=LATEST_VERSION {
                let platform_version = PlatformVersion::get(version).unwrap();
                let check = |transition, expected: &[u32]| {
                    assert_codes(transition, expected, platform_version)
                };
                let other = Identifier::new([1; 32]);
                let transfer = |recipient_id, amount| {
                    StateTransition::IdentityCreditTransfer(IdentityCreditTransferTransition::V0(
                        IdentityCreditTransferTransitionV0 {
                            recipient_id,
                            amount,
                            ..Default::default()
                        },
                    ))
                };
                check(transfer(other, 100_000), &[]);
                check(transfer(other, 99_999), &[10524]);
                check(transfer(Default::default(), 0), &[10528]);
                check_funding(platform_version);
                check_updates(platform_version);
                check_withdrawals(platform_version);
                if version >= 9 {
                    check_contracts(platform_version);
                }
                if version >= 14 {
                    check(claim(), &[]);
                    check(limits(Some(1)), &[]);
                    check(limits(None), &[10539]);
                    check(limits(Some(0)), &[10537]);
                    check(moderation(Action::Unban { identity_id: other }), &[]);
                    check(
                        moderation(Action::Unban {
                            identity_id: Default::default(),
                        }),
                        &[10901],
                    );
                    check(
                        moderation(Action::Suspend {
                            identity_id: other,
                            until: u64::MAX,
                            reason: Default::default(),
                        }),
                        &[10700],
                    );
                    check(
                        moderation(Action::Ban {
                            identity_id: other,
                            reason: ContractModerationReason::from_text("x".repeat(1025)),
                        }),
                        &[10903],
                    );
                    check(
                        moderation(Action::Ban {
                            identity_id: other,
                            reason: ContractModerationReason::default()
                                .with_documents(vec![Default::default()]),
                        }),
                        &[10904],
                    );
                    check(
                        moderation(Action::ChangeDocumentFields {
                            document_type_name: "post".into(),
                            document_id: other,
                            fields: Default::default(),
                            reason: Default::default(),
                        }),
                        &[10905],
                    );
                }
            }
        }

        // Some node stages are enabled even before a generation exists. Compare consensus
        // errors only where a generation is selected. Batch always has one, and votes have
        // no structure rules at any version.
        fn has_generation(
            transition: &StateTransition,
            platform_version: &PlatformVersion,
        ) -> bool {
            let slots = &platform_version
                .drive_abci
                .validation_and_processing
                .state_transitions;
            let slot = match transition {
                StateTransition::Batch(_) | StateTransition::MasternodeVote(_) => return true,
                StateTransition::IdentityCreate(_) => &slots.identity_create_state_transition,
                StateTransition::IdentityUpdate(_) => &slots.identity_update_state_transition,
                StateTransition::IdentityKeyLimitsUpdate(_) => {
                    &slots.identity_key_limits_update_state_transition
                }
                StateTransition::IdentityTopUp(_) => &slots.identity_top_up_state_transition,
                StateTransition::IdentityCreditWithdrawal(_) => {
                    &slots.identity_credit_withdrawal_state_transition
                }
                StateTransition::IdentityCreditTransfer(_) => {
                    &slots.identity_credit_transfer_state_transition
                }
                StateTransition::IdentityCreditTransferToAddresses(_) => {
                    &slots.identity_credit_transfer_to_addresses_state_transition
                }
                StateTransition::DataContractCreate(_) => &slots.contract_create_state_transition,
                StateTransition::DataContractUpdate(_) => &slots.contract_update_state_transition,
                StateTransition::ContractUserModeration(_) => {
                    &slots.contract_user_moderation_state_transition
                }
                StateTransition::ContractFeeClaim(_) => &slots.contract_fee_claim_state_transition,
                StateTransition::IdentityCreateFromAddresses(_) => {
                    &slots.identity_create_from_addresses_state_transition
                }
                StateTransition::IdentityTopUpFromAddresses(_) => {
                    &slots.identity_top_up_from_addresses_state_transition
                }
                StateTransition::AddressCreditWithdrawal(_) => &slots.address_credit_withdrawal,
                StateTransition::AddressFundingFromAssetLock(_) => {
                    &slots.address_funds_from_asset_lock
                }
                StateTransition::AddressFundsTransfer(_) => &slots.address_funds_transfer,
                StateTransition::Shield(_) => &slots.shield_state_transition,
                StateTransition::ShieldedTransfer(_) => &slots.shielded_transfer_state_transition,
                StateTransition::Unshield(_) => &slots.unshield_state_transition,
                StateTransition::ShieldFromAssetLock(_) => {
                    &slots.shield_from_asset_lock_state_transition
                }
                StateTransition::ShieldedWithdrawal(_) => {
                    &slots.shielded_withdrawal_state_transition
                }
                StateTransition::IdentityCreateFromShieldedPool(_) => {
                    &slots.identity_create_from_shielded_pool_state_transition
                }
                StateTransition::ShieldFromIdentity(_) => {
                    &slots.shield_from_identity_state_transition
                }
                StateTransition::IdentityTopUpFromShieldedPool(_) => {
                    &slots.identity_top_up_from_shielded_pool_state_transition
                }
                StateTransition::TokenShieldedTransferWithShieldedFee(_) => {
                    &slots.token_shielded_transfer_with_shielded_fee_state_transition
                }
                StateTransition::TokenUnshieldWithShieldedFee(_) => {
                    &slots.token_unshield_with_shielded_fee_state_transition
                }
                StateTransition::TokenPurchaseFromShieldedPool(_) => {
                    &slots.token_purchase_from_shielded_pool_state_transition
                }
                StateTransition::PrivateDocumentCreateFromShieldedPool(_) => {
                    &slots.private_document_create_from_shielded_pool_state_transition
                }
            };
            slot.basic_structure.is_some()
        }

        #[test]
        fn should_match_the_node_base_structure_errors_for_every_kind_and_generation() {
            let mut transitions = transitions_with_signatures_or_bundles();
            transitions.extend([
                StateTransition::IdentityCreateFromAddresses(
                    IdentityCreateFromAddressesTransition::V0(Default::default()),
                ),
                StateTransition::IdentityTopUpFromAddresses(
                    IdentityTopUpFromAddressesTransition::V0(Default::default()),
                ),
                StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                    Default::default(),
                )),
                StateTransition::AddressCreditWithdrawal(AddressCreditWithdrawalTransition::V0(
                    Default::default(),
                )),
            ]);
            let mut covered = BTreeSet::new();
            for version in 1..=LATEST_VERSION {
                let platform_version = PlatformVersion::get(version).unwrap();
                for transition in &transitions {
                    if !has_generation(transition, platform_version) {
                        continue;
                    }
                    covered.insert(transition.state_transition_type() as u8);
                    let node = transition
                        .validate_basic_structure(Network::Testnet, platform_version)
                        .unwrap();
                    let client = transition
                        .validate_base_structure(Network::Testnet, platform_version)
                        .unwrap();
                    assert_eq!(
                        client.errors,
                        node.errors,
                        "{} at protocol {version}",
                        transition.name()
                    );
                }
            }
            assert_eq!(
                covered,
                (0..=u8::MAX)
                    .filter(|n| StateTransitionType::try_from(*n).is_ok())
                    .collect()
            );
        }

        #[test]
        fn should_check_five_block_distributions_on_the_requested_network() {
            let platform_version = PlatformVersion::latest();
            let [create, update] = contracts(distribution_contract(5, platform_version));
            for (transition, expected) in [(create, &[10272][..]), (update, &[])] {
                let mainnet = transition
                    .validate_base_structure(Network::Mainnet, platform_version)
                    .unwrap();
                assert_eq!(
                    mainnet
                        .errors
                        .iter()
                        .map(ErrorWithCode::code)
                        .collect::<Vec<_>>(),
                    expected
                );
                let testnet = transition
                    .validate_base_structure(Network::Testnet, platform_version)
                    .unwrap();
                assert!(testnet.is_valid(), "{testnet:?}");
            }
        }

        #[test]
        fn should_skip_contract_rules_before_the_node_selects_a_generation() {
            let transitions = contracts(distribution_contract(5, PlatformVersion::latest()));
            for version in 1..=8 {
                let platform_version = PlatformVersion::get(version).unwrap();
                for transition in &transitions {
                    assert!(transition
                        .validate_base_structure(Network::Mainnet, platform_version)
                        .unwrap()
                        .is_valid());
                    assert!(transition
                        .validate_basic_structure(Network::Mainnet, platform_version)
                        .unwrap()
                        .is_valid());
                }
            }
        }

        #[test]
        fn should_report_a_kind_with_no_selected_generation_as_not_active() {
            let platform_version = PlatformVersion::get(13).unwrap();
            for transition in [limits(None), moderation(Action::default()), claim()] {
                assert!(transition.has_basic_structure_validation(platform_version));
                assert!(matches!(
                    transition.validate_basic_structure(Network::Regtest, platform_version),
                    Err(Error::Execution(ExecutionError::VersionNotActive { .. }))
                ));
            }
        }
    }

    mod asset_lock_proof_structure {
        use super::*;
        use crate::execution::validation::state_transition::state_transitions::test_helpers::create_output_address_for;
        use dpp::address_funds::AddressFundsFeeStrategyStep;
        use dpp::consensus::basic::BasicError;
        use dpp::consensus::ConsensusError;
        use dpp::dashcore::hashes::Hash;
        use dpp::dashcore::transaction::special_transaction::TransactionPayload;
        use dpp::dashcore::{OutPoint, ScriptBuf, Txid};
        use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
        use dpp::identity::state_transition::asset_lock_proof::AssetLockProof;
        use dpp::shielded::SerializedAction;
        use dpp::state_transition::address_funding_from_asset_lock_transition::v0::AddressFundingFromAssetLockTransitionV0;
        use dpp::state_transition::address_funding_from_asset_lock_transition::AddressFundingFromAssetLockTransition;
        use dpp::state_transition::shield_from_asset_lock_transition::v0::ShieldFromAssetLockTransitionV0;
        use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
        use dpp::tests::fixtures::raw_instant_asset_lock_proof_fixture;
        use platform_version::version::feature_initial_protocol_versions::{
            ADDRESS_FUNDS_INITIAL_PROTOCOL_VERSION, SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
        };
        use platform_version::version::LATEST_VERSION;

        // Exercise the basic validation boundary shared by first-time CheckTx and consensus.
        // Signatures and Orchard proof bytes are placeholders: these tests never submit or
        // execute a transition and do not require Core or a signing quorum. The address an
        // asset lock funds is one `platform_version` may credit, so a valid proof yields a
        // valid transition at every version.
        fn funding_transitions(
            proof: AssetLockProof,
            platform_version: &PlatformVersion,
        ) -> Vec<(StateTransition, u32)> {
            vec![
                (
                    StateTransition::IdentityCreate(IdentityCreateTransition::V0(
                        IdentityCreateTransitionV0 {
                            // The identity id the asset lock derives, which basic structure
                            // checks from protocol version 15. A proof without the output
                            // derives none, and basic structure refuses it before that check.
                            identity_id: proof.create_identifier().unwrap_or_default(),
                            asset_lock_proof: proof.clone(),
                            ..Default::default()
                        },
                    )),
                    1,
                ),
                (
                    StateTransition::IdentityTopUp(IdentityTopUpTransition::V0(
                        IdentityTopUpTransitionV0 {
                            asset_lock_proof: proof.clone(),
                            ..Default::default()
                        },
                    )),
                    1,
                ),
                (
                    StateTransition::AddressFundingFromAssetLock(
                        AddressFundingFromAssetLockTransition::V0(
                            AddressFundingFromAssetLockTransitionV0 {
                                asset_lock_proof: proof.clone(),
                                outputs: [(create_output_address_for(1, platform_version), None)]
                                    .into(),
                                fee_strategy: vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                                ..Default::default()
                            },
                        ),
                    ),
                    ADDRESS_FUNDS_INITIAL_PROTOCOL_VERSION,
                ),
                (
                    StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V0(
                        ShieldFromAssetLockTransitionV0 {
                            asset_lock_proof: proof,
                            actions: vec![SerializedAction {
                                nullifier: [1; 32],
                                rk: [2; 32],
                                cmx: [3; 32],
                                encrypted_note: vec![4; 216],
                                cv_net: [5; 32],
                                spend_auth_sig: [0; 64],
                            }],
                            value_balance: 1_000_000,
                            anchor: [7; 32],
                            proof: vec![0; 100],
                            binding_signature: [0; 64],
                            surplus_output: None,
                            signature: Default::default(),
                        },
                    )),
                    SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
                ),
            ]
        }

        fn assert_proof_result(
            proof: AssetLockProof,
            check: impl Fn(&SimpleConsensusValidationResult) -> bool,
        ) {
            for protocol_version in 1..=LATEST_VERSION {
                let platform_version = PlatformVersion::get(protocol_version).unwrap();
                for (transition, initial_version) in
                    funding_transitions(proof.clone(), platform_version)
                {
                    if protocol_version < initial_version {
                        continue;
                    }
                    assert!(transition.has_basic_structure_validation(platform_version));
                    let result = transition
                        .validate_basic_structure(Network::Regtest, platform_version)
                        .expect("basic validation should return a consensus result");
                    assert!(
                        check(&result),
                        "unexpected result for {transition:?} at protocol {protocol_version}: {result:?}"
                    );
                }
            }
        }

        #[test]
        fn should_reject_mismatched_instant_lock_for_every_funding_transition() {
            let mut proof = raw_instant_asset_lock_proof_fixture(None, None);
            proof.instant_lock.txid = Txid::all_zeros();
            assert_proof_result(AssetLockProof::Instant(proof), |result| {
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::IdentityAssetLockProofLockedTransactionMismatchError(_)
                    )]
                )
            });
        }

        #[test]
        fn should_accept_matching_instant_proof_structure_for_every_funding_transition() {
            let proof = raw_instant_asset_lock_proof_fixture(None, None);
            assert_proof_result(AssetLockProof::Instant(proof), |result| result.is_valid());
        }

        #[test]
        fn should_preserve_chain_proof_structure_validation_for_every_funding_transition() {
            let proof = AssetLockProof::Chain(ChainAssetLockProof {
                core_chain_locked_height: 100,
                out_point: OutPoint::new(Txid::all_zeros(), 0),
            });
            assert_proof_result(proof, |result| result.is_valid());
        }

        #[test]
        fn should_reject_missing_asset_lock_output_for_every_funding_transition() {
            let mut proof = raw_instant_asset_lock_proof_fixture(None, None);
            proof.output_index = 1;
            assert_proof_result(AssetLockProof::Instant(proof), |result| {
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::IdentityAssetLockTransactionOutputNotFoundError(_)
                    )]
                )
            });
        }

        #[test]
        fn should_reject_missing_asset_lock_payload_for_every_funding_transition() {
            let mut proof = raw_instant_asset_lock_proof_fixture(None, None);
            proof.transaction.special_transaction_payload = None;
            proof.instant_lock.txid = proof.transaction.txid();
            assert_proof_result(AssetLockProof::Instant(proof), |result| {
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::InvalidIdentityAssetLockTransactionError(_)
                    )]
                )
            });
        }

        #[test]
        fn should_reject_non_p2pkh_asset_lock_output_for_every_funding_transition() {
            let mut proof = raw_instant_asset_lock_proof_fixture(None, None);
            let Some(TransactionPayload::AssetLockPayloadType(payload)) =
                proof.transaction.special_transaction_payload.as_mut()
            else {
                panic!("fixture must contain an asset lock payload");
            };
            payload.credit_outputs[0].script_pubkey = ScriptBuf::new();
            proof.instant_lock.txid = proof.transaction.txid();
            assert_proof_result(AssetLockProof::Instant(proof), |result| {
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::InvalidIdentityAssetLockTransactionOutputError(_)
                    )]
                )
            });
        }

        #[test]
        fn should_preserve_inactive_and_unknown_basic_structure_versions() {
            for (transition, initial_version) in funding_transitions(
                AssetLockProof::Chain(ChainAssetLockProof {
                    core_chain_locked_height: 100,
                    out_point: OutPoint::new(Txid::all_zeros(), 0),
                }),
                PlatformVersion::latest(),
            ) {
                if initial_version == 1 {
                    continue;
                }
                for version in [None, Some(u16::MAX)] {
                    let mut platform_version = PlatformVersion::latest().clone();
                    let versions = &mut platform_version
                        .drive_abci
                        .validation_and_processing
                        .state_transitions;
                    match &transition {
                        StateTransition::AddressFundingFromAssetLock(_) => {
                            versions.address_funds_from_asset_lock.basic_structure = version;
                        }
                        StateTransition::ShieldFromAssetLock(_) => {
                            versions
                                .shield_from_asset_lock_state_transition
                                .basic_structure = version;
                        }
                        _ => unreachable!(),
                    }
                    let result =
                        transition.validate_basic_structure(Network::Regtest, &platform_version);
                    match version {
                        None => assert!(matches!(
                            result,
                            Err(Error::Execution(ExecutionError::VersionNotActive { .. }))
                        )),
                        Some(_) => assert!(matches!(
                            result,
                            Err(Error::Execution(
                                ExecutionError::UnknownVersionMismatch { .. }
                            ))
                        )),
                    }
                }
            }
        }
    }

    mod has_basic_structure_validation {
        use super::*;

        #[test]
        fn should_return_true_for_always_validated_transitions() {
            let platform_version = &platform_version::version::v1::PLATFORM_V1;
            let transitions: Vec<(&str, StateTransition)> = vec![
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
                    "IdentityTopUp",
                    StateTransition::IdentityTopUp(IdentityTopUpTransition::V0(
                        IdentityTopUpTransitionV0::default(),
                    )),
                ),
                (
                    "IdentityCreditWithdrawal",
                    StateTransition::IdentityCreditWithdrawal(
                        IdentityCreditWithdrawalTransition::V0(
                            IdentityCreditWithdrawalTransitionV0::default(),
                        ),
                    ),
                ),
                (
                    "IdentityUpdate",
                    StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(
                        IdentityUpdateTransitionV0::default(),
                    )),
                ),
                (
                    "IdentityCreditTransfer",
                    StateTransition::IdentityCreditTransfer(IdentityCreditTransferTransition::V0(
                        IdentityCreditTransferTransitionV0::default(),
                    )),
                ),
            ];
            for (name, st) in transitions {
                assert!(
                    st.has_basic_structure_validation(platform_version),
                    "expected true for {}",
                    name
                );
            }
        }

        #[test]
        fn should_return_false_for_masternode_vote() {
            let platform_version = &platform_version::version::v1::PLATFORM_V1;
            let st = StateTransition::MasternodeVote(MasternodeVoteTransition::V0(
                MasternodeVoteTransitionV0::default(),
            ));
            assert!(!st.has_basic_structure_validation(platform_version));
        }
    }

    /// Every route that mints Platform credits from a Core asset lock must reject a proof whose
    /// instant lock authenticates a different transaction than the one attached to it.
    ///
    /// A quorum signs the lock's own txid and nothing else, so a lock paired with an unrelated
    /// transaction is a valid signature over an object that says nothing about the output being
    /// credited. Skipping this check on any one route lets an attacker mint unbacked credits.
    mod asset_lock_transaction_binding {
        use super::*;

        use dpp::address_funds::PlatformAddress;
        use dpp::consensus::basic::BasicError;
        use dpp::consensus::ConsensusError;
        use dpp::identity::state_transition::asset_lock_proof::{
            AssetLockProof, InstantAssetLockProof,
        };
        use dpp::state_transition::address_funding_from_asset_lock_transition::v0::AddressFundingFromAssetLockTransitionV0;
        use dpp::state_transition::address_funding_from_asset_lock_transition::AddressFundingFromAssetLockTransition;
        use dpp::state_transition::shield_from_asset_lock_transition::v0::ShieldFromAssetLockTransitionV0;
        use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
        use dpp::state_transition::StateTransitionBaseStructureValidation;
        use dpp::tests::fixtures::instant_asset_lock_proof_fixture;
        use std::collections::BTreeMap;

        /// Says whether a transition funds Platform from a Core asset lock.
        ///
        /// The match is deliberately exhaustive: adding a state transition variant stops this
        /// function compiling, which forces whoever adds it to answer the question. Everything
        /// answering `true` needs a case in [`transitions_funded_by_an_asset_lock`].
        fn is_funded_by_an_asset_lock(state_transition: &StateTransition) -> bool {
            match state_transition {
                StateTransition::IdentityCreate(_)
                | StateTransition::IdentityTopUp(_)
                | StateTransition::AddressFundingFromAssetLock(_)
                | StateTransition::ShieldFromAssetLock(_) => true,
                StateTransition::DataContractCreate(_)
                | StateTransition::DataContractUpdate(_)
                | StateTransition::Batch(_)
                | StateTransition::IdentityCreditWithdrawal(_)
                | StateTransition::IdentityUpdate(_)
                | StateTransition::IdentityKeyLimitsUpdate(_)
                | StateTransition::ContractUserModeration(_)
                | StateTransition::ContractFeeClaim(_)
                | StateTransition::IdentityCreditTransfer(_)
                | StateTransition::MasternodeVote(_)
                | StateTransition::ShieldFromIdentity(_)
                | StateTransition::IdentityCreditTransferToAddresses(_)
                | StateTransition::IdentityCreateFromAddresses(_)
                | StateTransition::IdentityTopUpFromAddresses(_)
                | StateTransition::AddressFundsTransfer(_)
                | StateTransition::AddressCreditWithdrawal(_)
                | StateTransition::Shield(_)
                | StateTransition::ShieldedTransfer(_)
                | StateTransition::IdentityTopUpFromShieldedPool(_)
                | StateTransition::TokenShieldedTransferWithShieldedFee(_)
                | StateTransition::TokenUnshieldWithShieldedFee(_)
                | StateTransition::TokenPurchaseFromShieldedPool(_)
                | StateTransition::PrivateDocumentCreateFromShieldedPool(_)
                | StateTransition::Unshield(_)
                | StateTransition::ShieldedWithdrawal(_)
                | StateTransition::IdentityCreateFromShieldedPool(_) => false,
            }
        }

        /// An instant proof whose lock commits to one transaction while a different one is attached.
        fn mismatched_instant_asset_lock_proof() -> AssetLockProof {
            let AssetLockProof::Instant(locked) = instant_asset_lock_proof_fixture(None, None)
            else {
                panic!("the fixture should produce an instant asset lock proof");
            };
            let AssetLockProof::Instant(attached) = instant_asset_lock_proof_fixture(None, None)
            else {
                panic!("the fixture should produce an instant asset lock proof");
            };

            assert_ne!(
                locked.instant_lock().txid,
                attached.transaction().txid(),
                "the two fixture transactions must differ for this to be a mismatch"
            );

            AssetLockProof::Instant(InstantAssetLockProof::new(
                locked.instant_lock().clone(),
                attached.transaction().clone(),
                attached.output_index(),
            ))
        }

        /// One transition per asset-lock-funded variant, each carrying a mismatched proof.
        fn transitions_funded_by_an_asset_lock() -> Vec<(&'static str, StateTransition)> {
            vec![
                (
                    "IdentityCreate",
                    StateTransition::IdentityCreate(IdentityCreateTransition::V0(
                        IdentityCreateTransitionV0 {
                            asset_lock_proof: mismatched_instant_asset_lock_proof(),
                            ..Default::default()
                        },
                    )),
                ),
                (
                    "IdentityTopUp",
                    StateTransition::IdentityTopUp(IdentityTopUpTransition::V0(
                        IdentityTopUpTransitionV0 {
                            asset_lock_proof: mismatched_instant_asset_lock_proof(),
                            ..Default::default()
                        },
                    )),
                ),
                (
                    "AddressFundingFromAssetLock",
                    StateTransition::AddressFundingFromAssetLock(
                        AddressFundingFromAssetLockTransition::V0(
                            AddressFundingFromAssetLockTransitionV0 {
                                asset_lock_proof: mismatched_instant_asset_lock_proof(),
                                outputs: BTreeMap::from([(
                                    PlatformAddress::P2pkh([1u8; 20]),
                                    None,
                                )]),
                                ..Default::default()
                            },
                        ),
                    ),
                ),
                (
                    "ShieldFromAssetLock",
                    StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V0(
                        ShieldFromAssetLockTransitionV0 {
                            asset_lock_proof: mismatched_instant_asset_lock_proof(),
                            actions: vec![],
                            value_balance: 1_000,
                            anchor: [7u8; 32],
                            proof: vec![8u8; 100],
                            binding_signature: [9u8; 64],
                            surplus_output: None,
                            signature: Default::default(),
                        },
                    )),
                ),
            ]
        }

        #[test]
        fn every_asset_lock_funded_transition_rejects_a_locked_transaction_mismatch() {
            let platform_version = PlatformVersion::latest();

            for (name, state_transition) in transitions_funded_by_an_asset_lock() {
                assert!(
                    is_funded_by_an_asset_lock(&state_transition),
                    "{} is listed as asset lock funded but the roster disagrees",
                    name
                );

                let result = state_transition
                    .validate_basic_structure(Network::Testnet, platform_version)
                    .unwrap_or_else(|e| panic!("{} should validate basic structure: {}", name, e));

                let client = state_transition
                    .validate_base_structure(Network::Testnet, platform_version)
                    .unwrap();
                assert_eq!(client.errors, result.errors, "{name}");

                assert_matches::assert_matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::IdentityAssetLockProofLockedTransactionMismatchError(_)
                    )],
                    "{} accepted an instant lock that authenticates a different transaction",
                    name
                );
            }
        }
    }
}
