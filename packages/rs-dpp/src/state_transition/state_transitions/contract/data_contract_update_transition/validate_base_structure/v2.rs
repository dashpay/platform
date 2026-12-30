use crate::consensus::basic::contract_moderation::DocumentActionFeesWithoutModerationError;
use crate::data_contract::associated_token::token_configuration::validate_token_configurations;
use crate::data_contract::config::v2::DataContractConfigGettersV2;
use crate::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use crate::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use crate::validation::SimpleConsensusValidationResult;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use dashcore::Network;

impl DataContractUpdateTransition {
    /// Generation 2 (protocol version 14): generation 1, and a config that declares
    /// moderation must be well formed (a list or a document type moderators can delete, a
    /// non-empty moderator set within the limit). Whether a list may be turned off is judged against the stored contract by
    /// the state validation's config update rules, and that a newly named moderator exists
    /// by the state validation too.
    pub(super) fn validate_base_structure_v2(
        &self,
        network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let v1_result = self.validate_base_structure_v1(network_type, platform_version)?;
        if !v1_result.is_valid() {
            return Ok(v1_result);
        }

        // Read from the raw schemas of format versions 0 and 1 as it always was, and from the
        // typed definitions of format version 3 with the same answer. A contract declaring no
        // moderation passes.
        let result = self
            .data_contract()
            .validate_moderation_declaration(network_type, platform_version)?;
        if !result.is_valid() {
            return Ok(result);
        }

        // Document action fees: a document type may only charge for the moderators when the
        // contract declares moderation, since the moderation team is who that pot is for.
        if self.data_contract().config().moderation().is_none() {
            if let Some(document_type_name) = self
                .data_contract()
                .first_document_type_charging_moderators()
            {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    DocumentActionFeesWithoutModerationError::new(document_type_name.clone())
                        .into(),
                ));
            }
        }

        // The token configurations the contract declares: a token that opts into a shielded
        // pool must leave its freeze, unfreeze and destroy-frozen-funds rules unassigned,
        // since notes in a pool have no owner to freeze.
        Ok(validate_token_configurations(
            self.data_contract().tokens(),
            platform_version,
        ))
    }
}
