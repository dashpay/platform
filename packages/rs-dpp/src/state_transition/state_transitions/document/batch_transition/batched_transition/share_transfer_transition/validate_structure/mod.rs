use crate::consensus::basic::state_transition::StateTransitionNotActiveError;
use crate::data_contract::config::fee_shares::{
    ContractFeeShares, CONTRACT_FEE_SHARES_FEATURE_NAME,
};
use crate::state_transition::batch_transition::share_transfer_transition::validate_structure::v0::ShareTransferTransitionStructureValidationV0;
use crate::state_transition::batch_transition::share_transfer_transition::ShareTransferTransition;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_value::Identifier;
use platform_version::version::feature_initial_protocol_versions::CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION;
use platform_version::version::PlatformVersion;

mod v0;

/// The pure-data rules of a fee share transfer.
pub trait ShareTransferTransitionStructureValidation {
    /// Holds the transfer to its pure-data rules.
    ///
    /// # Parameters
    /// * `owner_id`: The identity that signs the batch, whose shares move.
    /// * `platform_version`: Selects the generation of the rules and holds the most shares a
    ///   contract may declare.
    ///
    /// # Returns
    /// * `Ok(SimpleConsensusValidationResult)`: valid, the first rule broken, or
    ///   `StateTransitionNotActiveError` where the platform version does not select fee shares
    ///   (`validate_fee_shares`) or these rules. Decoding refuses such a batch first
    ///   (`StateTransition::check_active_version`); this is the same answer for a batch built
    ///   in memory.
    /// * `Err(ProtocolError)` when the generation is unknown.
    fn validate_structure(
        &self,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>;
}

impl ShareTransferTransitionStructureValidation for ShareTransferTransition {
    fn validate_structure(
        &self,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let not_active = || {
            Ok(SimpleConsensusValidationResult::new_with_error(
                StateTransitionNotActiveError::new(
                    CONTRACT_FEE_SHARES_FEATURE_NAME,
                    platform_version.protocol_version,
                    CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION,
                )
                .into(),
            ))
        };
        if !ContractFeeShares::is_active_at(platform_version) {
            return not_active();
        }
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .share_transfer_transition_structure_validation
        {
            Some(0) => self.validate_structure_v0(owner_id, platform_version),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "ShareTransferTransition::validate_structure".to_string(),
                known_versions: vec![0],
                received: version,
            }),
            None => not_active(),
        }
    }
}
