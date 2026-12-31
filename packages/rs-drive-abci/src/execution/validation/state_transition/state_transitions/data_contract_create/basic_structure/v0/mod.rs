use crate::error::Error;
use dpp::consensus::basic::data_contract::{
    InvalidDataContractVersionError, InvalidTokenBaseSupplyError,
    NewTokensDestinationIdentityOptionRequiredError, NonContiguousContractTokenPositionsError,
};
use dpp::dashcore::Network;
use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Getters;
use dpp::data_contract::associated_token::token_perpetual_distribution::methods::v0::TokenPerpetualDistributionV0Accessors;
use dpp::data_contract::change_control_rules::authorized_action_takers::AuthorizedActionTakers;
use dpp::data_contract::{TokenContractPosition, INITIAL_DATA_CONTRACT_VERSION};
use dpp::prelude::DataContract;
use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;

pub(in crate::execution::validation::state_transition::state_transitions::data_contract_create) trait DataContractCreateStateTransitionBasicStructureValidationV0
{
    fn validate_basic_structure_v0(
        &self,
        network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl DataContractCreateStateTransitionBasicStructureValidationV0 for DataContractCreateTransition {
    fn validate_basic_structure_v0(
        &self,
        network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        if self.data_contract().version() != INITIAL_DATA_CONTRACT_VERSION {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                InvalidDataContractVersionError::new(
                    INITIAL_DATA_CONTRACT_VERSION,
                    self.data_contract().version(),
                )
                .into(),
            ));
        }

        let groups = self.data_contract().groups();
        if !groups.is_empty() {
            let validation_result = DataContract::validate_groups(groups, platform_version)?;

            if !validation_result.is_valid() {
                return Ok(validation_result);
            }
        }

        for (expected_position, (token_contract_position, token_configuration)) in
            self.data_contract().tokens().iter().enumerate()
        {
            if expected_position as TokenContractPosition != *token_contract_position {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    NonContiguousContractTokenPositionsError::new(
                        expected_position as TokenContractPosition,
                        *token_contract_position,
                    )
                    .into(),
                ));
            }

            if token_configuration.base_supply() > i64::MAX as u64 {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    InvalidTokenBaseSupplyError::new(token_configuration.base_supply()).into(),
                ));
            }

            let validation_result = token_configuration
                .conventions()
                .validate_localizations(platform_version)?;
            if !validation_result.is_valid() {
                return Ok(validation_result);
            }

            let validation_result = token_configuration.validate_token_config_groups_exist(
                self.data_contract().groups(),
                platform_version,
            )?;
            if !validation_result.is_valid() {
                return Ok(validation_result);
            }

            if let Some(perpetual_distribution) = token_configuration
                .distribution_rules()
                .perpetual_distribution()
            {
                // we validate the interval (that it's more than one hour or over 100 blocks)
                // also that if it is time based we are using minute intervals
                let validation_result = perpetual_distribution
                    .distribution_type()
                    .validate_structure_interval(network_type, platform_version)?;

                if !validation_result.is_valid() {
                    return Ok(validation_result);
                }

                // We use 0 as the start moment to show that we are starting now with no offset
                let validation_result = perpetual_distribution
                    .distribution_type()
                    .function()
                    .validate(0, platform_version)?;

                if !validation_result.is_valid() {
                    return Ok(validation_result);
                }
            }

            // Version 1 distribution rules are rejected below protocol version 14, and from
            // there on they must carry a once-per-identity distribution with a valid amount.
            let validation_result = token_configuration
                .distribution_rules()
                .validate_once_per_identity_distribution(platform_version)?;
            if !validation_result.is_valid() {
                return Ok(validation_result);
            }

            if token_configuration
                .distribution_rules()
                .new_tokens_destination_identity()
                .is_none()
                && !token_configuration
                    .distribution_rules()
                    .minting_allow_choosing_destination()
                && !(token_configuration
                    .distribution_rules()
                    .minting_allow_choosing_destination_rules()
                    .authorized_to_make_change_action_takers()
                    == &AuthorizedActionTakers::NoOne
                    && token_configuration
                        .distribution_rules()
                        .minting_allow_choosing_destination_rules()
                        .admin_action_takers()
                        == &AuthorizedActionTakers::NoOne)
            {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    NewTokensDestinationIdentityOptionRequiredError::new(
                        self.data_contract().id(),
                        *token_contract_position,
                    )
                    .into(),
                ));
            }
        }

        // Every table holds the limits on keywords and descriptions that were written here, so no
        // protocol version changes what it accepts
        let contract_id = self.data_contract().id();
        let validation_result = DataContract::validate_keywords(
            self.data_contract().keywords(),
            contract_id,
            contract_id,
            platform_version,
        );
        if !validation_result.is_valid() {
            return Ok(validation_result);
        }

        // The method counts bytes at every protocol version up to 15, as this generation always
        // did, and characters from 16, which runs this generation through generation 3
        if let Some(description) = self.data_contract().description() {
            let validation_result = DataContract::validate_new_contract_description(
                description,
                contract_id,
                platform_version,
            )?;
            if !validation_result.is_valid() {
                return Ok(validation_result);
            }
        }

        Ok(SimpleConsensusValidationResult::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_matches::assert_matches;

    mod validate_basic_structure {
        use super::*;
        use dpp::consensus::basic::BasicError;
        use dpp::consensus::ConsensusError;
        use dpp::data_contract::accessors::v0::DataContractV0Setters;
        use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
        use dpp::data_contract::INITIAL_DATA_CONTRACT_VERSION;
        use dpp::prelude::IdentityNonce;
        use dpp::state_transition::data_contract_create_transition::DataContractCreateTransitionV0;
        use dpp::tests::fixtures::get_data_contract_fixture;
        use platform_version::version::PlatformVersion;
        use platform_version::TryIntoPlatformVersioned;

        #[test]
        fn should_return_invalid_result_if_contract_version_is_not_initial() {
            let platform_version = PlatformVersion::latest();
            let identity_nonce = IdentityNonce::default();

            let mut data_contract =
                get_data_contract_fixture(None, identity_nonce, platform_version.protocol_version)
                    .data_contract_owned();

            data_contract.set_version(6);

            let data_contract_for_serialization =
                DataContractInSerializationFormat::try_from_data_contract_for_transition(
                    &data_contract,
                    platform_version,
                )
                .expect("failed to convert data contract");

            let transition: DataContractCreateTransition = DataContractCreateTransitionV0 {
                data_contract: data_contract_for_serialization,
                identity_nonce,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            }
            .into();

            let result = transition
                .validate_basic_structure_v0(Network::Testnet, &platform_version)
                .expect("failed to validate advanced structure");

            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(BasicError::InvalidDataContractVersionError(e))] if e.expected_version() == INITIAL_DATA_CONTRACT_VERSION && e.version() == 6
            );
        }
    }

    /// The limits on a new contract's keywords and description, at their edges, at every protocol
    /// version whose contracts have them.
    mod keyword_and_description_limits {
        use crate::execution::validation::state_transition::processor::basic_structure::StateTransitionBasicStructureValidationV0;
        use dpp::consensus::basic::data_contract::{
            DuplicateKeywordsError, InvalidDescriptionLengthError, InvalidKeywordCharacterError,
            InvalidKeywordLengthError, TooManyKeywordsError,
        };
        use dpp::consensus::ConsensusError;
        use dpp::dashcore::Network;
        use dpp::data_contract::accessors::v0::DataContractV0Setters;
        use dpp::data_contract::accessors::v1::DataContractV1Setters;
        use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
        use dpp::prelude::{DataContract, Identifier};
        use dpp::state_transition::data_contract_create_transition::{
            DataContractCreateTransition, DataContractCreateTransitionV0,
        };
        use dpp::tests::fixtures::get_data_contract_fixture;
        use platform_version::version::{PlatformVersion, LATEST_VERSION};
        use std::ops::RangeInclusive;

        /// Contracts have keywords and a description from protocol version 9.
        const VERSIONS_WITH_KEYWORDS: RangeInclusive<u32> = 9..=LATEST_VERSION;

        /// A new contract's description is counted in bytes at these protocol versions.
        const VERSIONS_COUNTING_BYTES: RangeInclusive<u32> = 9..=15;

        /// And in characters at these.
        const VERSIONS_COUNTING_CHARACTERS: RangeInclusive<u32> = 16..=LATEST_VERSION;

        const CONTRACT_ID: Identifier = Identifier::new([1; 32]);

        fn assert_create_errors(
            protocol_versions: RangeInclusive<u32>,
            change: impl Fn(&mut DataContract),
            expected: &[ConsensusError],
        ) {
            for protocol_version in protocol_versions {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("expected a version");
                let mut data_contract =
                    get_data_contract_fixture(None, 0, protocol_version).data_contract_owned();
                data_contract.set_id(CONTRACT_ID);
                change(&mut data_contract);
                let transition: DataContractCreateTransition = DataContractCreateTransitionV0 {
                    data_contract:
                        DataContractInSerializationFormat::try_from_data_contract_for_transition(
                            &data_contract,
                            platform_version,
                        )
                        .expect("expected the contract to be carried"),
                    identity_nonce: 0,
                    user_fee_increase: 0,
                    signature_public_key_id: 0,
                    signature: Default::default(),
                }
                .into();

                let result = transition
                    .validate_basic_structure(Network::Testnet, platform_version)
                    .expect("expected the basic structure to be judged");
                assert_eq!(
                    result.errors, expected,
                    "protocol version {protocol_version}"
                );
            }
        }

        fn assert_keywords_errors(keywords: &[&str], expected: &[ConsensusError]) {
            assert_create_errors(
                VERSIONS_WITH_KEYWORDS,
                |contract| contract.set_keywords(keywords.iter().map(|k| k.to_string()).collect()),
                expected,
            );
        }

        fn assert_description_errors(
            protocol_versions: RangeInclusive<u32>,
            description: &str,
            expected: &[ConsensusError],
        ) {
            assert_create_errors(
                protocol_versions,
                |contract| contract.set_description(Some(description.to_string())),
                expected,
            );
        }

        #[test]
        fn should_take_fifty_keywords_of_three_to_fifty_bytes_in_a_new_contract() {
            let numbered: Vec<String> = (0..51).map(|number| format!("keyword{number}")).collect();
            let numbered: Vec<&str> = numbered.iter().map(String::as_str).collect();
            assert_keywords_errors(&numbered[..50], &[]);
            assert_keywords_errors(
                &numbered,
                &[TooManyKeywordsError::new(CONTRACT_ID, 51).into()],
            );

            // A character of 3 bytes is a keyword on its own, and 17 of them are too long
            for keyword in ["abc", &"x".repeat(50), "字"] {
                assert_keywords_errors(&[keyword], &[]);
            }
            for keyword in ["ab", &"x".repeat(51), &"字".repeat(17)] {
                assert_keywords_errors(
                    &[keyword],
                    &[InvalidKeywordLengthError::new(CONTRACT_ID, keyword.to_string()).into()],
                );
            }
        }

        #[test]
        fn should_refuse_the_first_keyword_breaking_a_rule_for_the_first_rule_it_breaks_in_a_new_contract(
        ) {
            // Too short comes before the space it holds
            assert_keywords_errors(
                &["fine", "a ", "fine"],
                &[InvalidKeywordLengthError::new(CONTRACT_ID, "a ".to_string()).into()],
            );
            assert_keywords_errors(
                &["with space", "with space"],
                &[InvalidKeywordCharacterError::new(CONTRACT_ID, "with space".to_string()).into()],
            );
            assert_keywords_errors(
                &["same", "same", "ab"],
                &[DuplicateKeywordsError::new(CONTRACT_ID, "same".to_string()).into()],
            );
            // Keywords come before the description
            assert_create_errors(
                VERSIONS_WITH_KEYWORDS,
                |contract| {
                    contract.set_keywords(vec!["ab".to_string()]);
                    contract.set_description(Some("ab".to_string()));
                },
                &[InvalidKeywordLengthError::new(CONTRACT_ID, "ab".to_string()).into()],
            );
        }

        fn description_length_error(description: &str) -> ConsensusError {
            InvalidDescriptionLengthError::new(CONTRACT_ID, description.to_string()).into()
        }

        #[test]
        fn should_take_a_description_of_three_to_a_hundred_bytes_in_a_new_contract_up_to_protocol_version_15(
        ) {
            // 2 characters taking 8 bytes are within the limits
            for description in ["abc", &"x".repeat(100), "🦀🦀", &"🦀".repeat(25)] {
                assert_description_errors(VERSIONS_COUNTING_BYTES, description, &[]);
            }
            // And 26 characters taking 104 bytes are not
            for description in ["ab", &"x".repeat(101), &"🦀".repeat(26)] {
                assert_description_errors(
                    VERSIONS_COUNTING_BYTES,
                    description,
                    &[description_length_error(description)],
                );
            }
        }

        #[test]
        fn should_take_a_description_of_three_to_a_hundred_characters_in_a_new_contract_from_protocol_version_16(
        ) {
            // 100 characters taking 400 bytes are within the limits
            for description in ["abc", &"x".repeat(100), "🦀🦀🦀", &"🦀".repeat(100)] {
                assert_description_errors(VERSIONS_COUNTING_CHARACTERS, description, &[]);
            }
            // And 2 characters taking 8 bytes are not
            for description in ["ab", &"x".repeat(101), "🦀🦀", &"🦀".repeat(101)] {
                assert_description_errors(
                    VERSIONS_COUNTING_CHARACTERS,
                    description,
                    &[description_length_error(description)],
                );
            }
        }
    }
}
