use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::address_funding_from_asset_lock::StateTransitionStructureKnownInStateValidationForAddressFundingFromAssetLockTransition;
use crate::execution::validation::state_transition::identity_create::StateTransitionStructureKnownInStateValidationForIdentityCreateTransitionV0;
use crate::execution::validation::state_transition::identity_create_from_addresses::StateTransitionStructureKnownInStateValidationForIdentityCreateFromAddressesTransitionV0;
use dpp::block::block_info::BlockInfo;
use dpp::dashcore::Network;
use dpp::identity::PartialIdentity;
use dpp::prelude::ConsensusValidationResult;
use dpp::serialization::Signable;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive::state_transition_action::StateTransitionAction;

/// A trait for validating state transitions within a blockchain.
pub(crate) trait StateTransitionStructureKnownInStateValidationV0 {
    /// Validates the structure of a transaction by checking its basic elements.
    ///
    /// # Arguments
    ///
    /// * `action` - An optional reference to the state transition action.
    /// * `platform_version` - The platform version.
    ///
    /// # Returns
    ///
    /// * `Result<SimpleConsensusValidationResult, Error>` - A result with either a SimpleConsensusValidationResult or an Error.
    fn validate_advanced_structure_from_state(
        &self,
        block_info: &BlockInfo,
        network: Network,
        action: &StateTransitionAction,
        maybe_identity: Option<&PartialIdentity>,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;

    /// This means we should transform into the action before validation of the structure
    fn has_advanced_structure_validation_with_state(&self) -> bool;
    /// This means we should transform into the action before validation of the advanced structure,
    /// and that we must even do this on check_tx
    fn requires_advanced_structure_validation_with_state_on_check_tx(&self) -> bool;
}

impl StateTransitionStructureKnownInStateValidationV0 for StateTransition {
    fn validate_advanced_structure_from_state(
        &self,
        block_info: &BlockInfo,
        network: Network,
        action: &StateTransitionAction,
        maybe_identity: Option<&PartialIdentity>,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        match self {
            StateTransition::Batch(st) => st.validate_advanced_structure_from_state(
                block_info,
                network,
                action,
                maybe_identity,
                execution_context,
                platform_version,
            ),
            StateTransition::IdentityCreate(st) => {
                let signable_bytes = self.signable_bytes()?;
                let StateTransitionAction::IdentityCreateAction(identity_create_action) = action
                else {
                    return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                        "action must be a identity create transition action",
                    )));
                };
                // A transition in the legacy form carries the proofs of possession and
                // authorizes itself
                st.validate_advanced_structure_from_state_for_identity_create_transition(
                    identity_create_action,
                    signable_bytes,
                    self,
                    execution_context,
                    platform_version,
                )
            }
            StateTransition::MasternodeVote(st) => st.validate_advanced_structure_from_state(
                block_info,
                network,
                action,
                maybe_identity,
                execution_context,
                platform_version,
            ),
            StateTransition::AddressFundingFromAssetLock(st) => {
                let StateTransitionAction::AddressFundingFromAssetLock(address_funding_action) =
                    action.clone()
                else {
                    return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                        "action must be an address funding from asset lock action",
                    )));
                };
                st.validate_advanced_structure_from_state_for_address_funding_from_asset_lock_transition(
                    address_funding_action,
                    execution_context,
                    platform_version,
                )
            }
            StateTransition::IdentityCreateFromAddresses(st) => {
                let signable_bytes = self.signable_bytes()?;
                let StateTransitionAction::IdentityCreateFromAddressesAction(
                    identity_create_from_addresses_action,
                ) = action
                else {
                    return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                        "action must be an identity create from addresses transition action",
                    )));
                };
                st.validate_advanced_structure_from_state_for_identity_create_from_addresses_transition(
                    identity_create_from_addresses_action,
                    signable_bytes,
                    self,
                    execution_context,
                    platform_version,
                )
            }
            _ => Ok(ConsensusValidationResult::new()),
        }
    }

    /// This means we should transform into the action before validation of the advanced structure
    fn has_advanced_structure_validation_with_state(&self) -> bool {
        matches!(
            self,
            StateTransition::Batch(_)
                | StateTransition::IdentityCreate(_)
                | StateTransition::MasternodeVote(_)
                | StateTransition::AddressFundingFromAssetLock(_)
                | StateTransition::IdentityCreateFromAddresses(_)
        )
    }

    /// This means we should transform into the action before validation of the advanced structure,
    /// and that we must even do this on check_tx
    ///
    /// An identity create from addresses is checked here because a block refuses one whose key
    /// proofs of possession fail, unpaid from protocol version 14, as the address witnesses do
    /// not sign those proofs. Admission is not consensus, so every protocol version gets this.
    ///
    /// An identity create is checked here because a block refuses one whose key structure or key
    /// proofs of possession fail, or, up to protocol version 14, whose identity id is not the one
    /// its asset lock derives; from protocol version 15 basic structure checks the identity id.
    /// From protocol version 14 the identity id and proof of possession failures are refused
    /// unpaid, as the asset lock signature covers neither field. Admission is not consensus, so
    /// every protocol version gets this.
    ///
    /// A masternode vote is checked here for the same reason: a block refuses a vote with the
    /// wrong voting key unpaid. Its state validation, which check_tx also runs, needs the action.
    fn requires_advanced_structure_validation_with_state_on_check_tx(&self) -> bool {
        matches!(
            self,
            StateTransition::Batch(_)
                | StateTransition::IdentityCreate(_)
                | StateTransition::IdentityCreateFromAddresses(_)
                | StateTransition::MasternodeVote(_)
        )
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

    fn make_data_contract_update_st() -> StateTransition {
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::tests::fixtures::get_data_contract_fixture;
        use platform_version::TryIntoPlatformVersioned;
        let platform_version = platform_version::version::PlatformVersion::latest();
        let created_data_contract =
            get_data_contract_fixture(None, 1, platform_version.protocol_version);
        let data_contract = created_data_contract.data_contract().clone();
        let transition: dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition =
            (data_contract, 2u64).try_into_platform_versioned(platform_version).unwrap();
        transition.into()
    }

    use dpp::state_transition::batch_transition::BatchTransition;
    use dpp::state_transition::batch_transition::BatchTransitionV0;
    use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
    use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
    use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
    use dpp::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
    use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
    use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
    use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
    use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
    use dpp::state_transition::masternode_vote_transition::MasternodeVoteTransition;
    use dpp::state_transition::masternode_vote_transition::v0::MasternodeVoteTransitionV0;
    use dpp::state_transition::state_transitions::identity::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
    use dpp::state_transition::state_transitions::identity::identity_create_from_addresses_transition::v0::IdentityCreateFromAddressesTransitionV0;
    use dpp::state_transition::state_transitions::address_funds::address_funding_from_asset_lock_transition::AddressFundingFromAssetLockTransition;
    use dpp::state_transition::state_transitions::address_funds::address_funding_from_asset_lock_transition::v0::AddressFundingFromAssetLockTransitionV0;

    mod has_advanced_structure_validation_with_state {
        use super::*;

        #[test]
        fn should_return_true_for_batch_identity_create_masternode_vote_and_address_funding() {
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
                    "MasternodeVote",
                    StateTransition::MasternodeVote(MasternodeVoteTransition::V0(
                        MasternodeVoteTransitionV0::default(),
                    )),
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
                    "IdentityCreateFromAddresses",
                    StateTransition::IdentityCreateFromAddresses(
                        IdentityCreateFromAddressesTransition::V0(
                            IdentityCreateFromAddressesTransitionV0::default(),
                        ),
                    ),
                ),
            ];
            for (name, st) in transitions {
                assert!(
                    st.has_advanced_structure_validation_with_state(),
                    "expected true for {}",
                    name
                );
            }
        }

        #[test]
        fn should_return_false_for_other_transitions() {
            let transitions: Vec<(&str, StateTransition)> = vec![
                ("DataContractCreate", make_data_contract_create_st()),
                ("DataContractUpdate", make_data_contract_update_st()),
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
                    !st.has_advanced_structure_validation_with_state(),
                    "expected false for {}",
                    name
                );
            }
        }
    }

    mod requires_advanced_structure_validation_with_state_on_check_tx {
        use super::*;

        #[test]
        fn should_return_true_only_for_batch_identity_creates_and_masternode_vote() {
            let batch = StateTransition::Batch(BatchTransition::V0(BatchTransitionV0::default()));
            assert!(batch.requires_advanced_structure_validation_with_state_on_check_tx());
            let identity_create = StateTransition::IdentityCreate(IdentityCreateTransition::V0(
                IdentityCreateTransitionV0::default(),
            ));
            assert!(identity_create.requires_advanced_structure_validation_with_state_on_check_tx());
            let identity_create_from_addresses = StateTransition::IdentityCreateFromAddresses(
                IdentityCreateFromAddressesTransition::V0(
                    IdentityCreateFromAddressesTransitionV0::default(),
                ),
            );
            assert!(identity_create_from_addresses
                .requires_advanced_structure_validation_with_state_on_check_tx());
            let masternode_vote = StateTransition::MasternodeVote(MasternodeVoteTransition::V0(
                MasternodeVoteTransitionV0::default(),
            ));
            assert!(masternode_vote.requires_advanced_structure_validation_with_state_on_check_tx());
        }

        #[test]
        fn should_return_false_for_other_transitions() {
            let transitions: Vec<(&str, StateTransition)> = vec![
                ("DataContractCreate", make_data_contract_create_st()),
                (
                    "AddressFundingFromAssetLock",
                    StateTransition::AddressFundingFromAssetLock(
                        AddressFundingFromAssetLockTransition::V0(
                            AddressFundingFromAssetLockTransitionV0::default(),
                        ),
                    ),
                ),
            ];
            for (name, st) in transitions {
                assert!(
                    !st.requires_advanced_structure_validation_with_state_on_check_tx(),
                    "expected false for {}",
                    name
                );
            }
        }
    }
}
