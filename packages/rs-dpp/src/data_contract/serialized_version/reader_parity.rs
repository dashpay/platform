//! The answers of every reader of a contract that is not parsed yet, to compare a contract in
//! format version 3 with the schemas its definitions write back to.

use super::v1::DataContractInSerializationFormatV1;
use super::DataContractInSerializationFormat;
use crate::consensus::ConsensusError;
use crate::data_contract::config::moderation::elected::{
    ElectedModerators, InterimModerators, ModerationAbility, DEFAULT_ELECTION_WINDOW_SECONDS,
};
use crate::data_contract::config::moderation::{
    ContractModerationConfig, ContractModerators, DocumentTypeModeratorAbilities,
};
use crate::data_contract::document_type::schema::MemberPositionOrderError;
use crate::data_contract::methods::validate_schema_patterns::{
    pattern_walk_of_definitions, pattern_walk_of_schemas,
};
use crate::data_contract::DataContract;
use crate::validation::SimpleConsensusValidationResult;
use dashcore::Network;
use platform_version::version::PlatformVersion;
use std::collections::{BTreeMap, BTreeSet};

/// What each reader answers for one contract.
#[derive(Debug, PartialEq)]
pub(crate) struct ReaderAnswers {
    pub(crate) required_since: Option<(String, String, u32)>,
    pub(crate) has_document_type: Vec<bool>,
    /// For each document type: whether moderators delete, delete settled documents, change
    /// fields, and whether it grants an ability.
    pub(crate) moderator_abilities: Vec<(String, [bool; 4])>,
    pub(crate) has_document_type_with_moderator_abilities: bool,
    /// The moderation declarations of [`moderation_declarations`], each checked.
    pub(crate) moderation: Vec<Vec<ConsensusError>>,
    pub(crate) declared_moderation: Vec<ConsensusError>,
    pub(crate) charging_moderators: Option<String>,
    pub(crate) member_position_order: Option<MemberPositionOrderError>,
    pub(crate) registration_cost: u64,
    pub(crate) pattern_walk: Vec<String>,
    /// The pattern rule in consensus, and in the mempool at the latest version and before the
    /// rule.
    pub(crate) patterns: Vec<Vec<ConsensusError>>,
}

fn errors(result: SimpleConsensusValidationResult) -> Vec<ConsensusError> {
    result.errors
}

/// The latest protocol version, and the last before the pattern rule.
fn versions() -> (&'static PlatformVersion, &'static PlatformVersion) {
    (
        PlatformVersion::latest(),
        PlatformVersion::get(14).expect("expected protocol version 14"),
    )
}

/// What every reader answers for `format`.
pub(crate) fn answers(format: &DataContractInSerializationFormat) -> ReaderAnswers {
    let (latest, before_the_rule) = versions();
    let names: Vec<String> = format.document_type_names().into_iter().cloned().collect();
    let (moderator_abilities, moderation) = match format.document_definitions() {
        Some(definitions) => (
            abilities_of(definitions),
            moderation_declarations(&names)
                .iter()
                .map(|declaration| {
                    errors(
                        declaration
                            .validate_document_types(definitions, Network::Mainnet, latest)
                            .expect("expected the declaration to be checked"),
                    )
                })
                .collect(),
        ),
        None => (
            abilities_of(format.document_schemas()),
            moderation_declarations(&names)
                .iter()
                .map(|declaration| {
                    errors(
                        declaration
                            .validate(format.document_schemas(), Network::Mainnet, latest)
                            .expect("expected the declaration to be checked"),
                    )
                })
                .collect(),
        ),
    };
    let patterns = match format.document_definitions() {
        Some(definitions) => vec![
            DataContract::validate_definition_patterns(definitions, format.definitions(), latest),
            format.validate_schema_patterns_for_mempool(latest),
            format.validate_schema_patterns_for_mempool(before_the_rule),
        ],
        None => vec![
            DataContract::validate_schema_patterns(
                format.document_schemas(),
                format.schema_defs(),
                latest,
            ),
            format.validate_schema_patterns_for_mempool(latest),
            format.validate_schema_patterns_for_mempool(before_the_rule),
        ],
    }
    .into_iter()
    .map(|result| errors(result.expect("expected the pattern rule to run")))
    .collect();
    let pattern_walk = match format.document_definitions() {
        Some(definitions) => pattern_walk_of_definitions(definitions, format.definitions()),
        None => pattern_walk_of_schemas(format.document_schemas(), format.schema_defs()),
    };
    ReaderAnswers {
        required_since: format
            .first_property_required_since_after_creation()
            .map(|found| {
                (
                    found.document_type_name.clone(),
                    found.property_name.to_string(),
                    found.required_since,
                )
            }),
        has_document_type: names
            .iter()
            .map(String::as_str)
            .chain(["missing"])
            .map(|name| format.has_document_type(name))
            .collect(),
        moderator_abilities,
        has_document_type_with_moderator_abilities: format
            .has_document_type_with_moderator_abilities(),
        moderation,
        declared_moderation: errors(
            format
                .validate_moderation_declaration(Network::Mainnet, latest)
                .expect("expected the declaration to be checked"),
        ),
        charging_moderators: format.first_document_type_charging_moderators().cloned(),
        member_position_order: format.first_member_position_order_error_of_registration(latest),
        registration_cost: format
            .registration_cost(latest)
            .expect("expected a registration cost"),
        pattern_walk,
        patterns,
    }
}

fn abilities_of<T: DocumentTypeModeratorAbilities>(
    document_types: &BTreeMap<String, T>,
) -> Vec<(String, [bool; 4])> {
    document_types
        .iter()
        .map(|(name, document_type)| {
            (
                name.clone(),
                [
                    document_type.lets_moderators_delete(),
                    document_type.lets_moderators_delete_settled(),
                    document_type.lets_moderators_change_fields(),
                    document_type.grants_moderator_abilities(),
                ],
            )
        })
        .collect()
}

/// Moderation declarations that read every part of a contract's document types: no list, so
/// a type must grant an ability; an elected team given each ability on every type, which a
/// type must back, and whose types must give the team the fields and the settled deletions they
/// keep; and an elected team moderating a type the contract does not have.
pub(crate) fn moderation_declarations(names: &[String]) -> Vec<ContractModerationConfig> {
    let elected = |abilities: &[ModerationAbility], names: &[String]| ContractModerationConfig {
        banlist: true,
        suspensions: false,
        warnings: false,
        moderators: ContractModerators::Elected(Box::new(ElectedModerators {
            join_window: DEFAULT_ELECTION_WINDOW_SECONDS,
            vote_window: DEFAULT_ELECTION_WINDOW_SECONDS,
            challenge_cool_down: None,
            election_delay: None,
            max_added_moderators: 0,
            moderated_document_types: names
                .iter()
                .map(|name| {
                    (
                        name.clone(),
                        abilities.iter().copied().collect::<BTreeSet<_>>(),
                    )
                })
                .collect(),
            interim: InterimModerators::ContractOwner,
            owner_protected: false,
        })),
    };
    vec![
        ContractModerationConfig {
            banlist: false,
            suspensions: false,
            warnings: false,
            moderators: ContractModerators::ContractOwner,
        },
        elected(&[ModerationAbility::Ban], names),
        elected(&[ModerationAbility::DeleteDocuments], names),
        elected(&[ModerationAbility::ChangeDocumentFields], names),
        elected(
            &[
                ModerationAbility::DeleteDocuments,
                ModerationAbility::ChangeDocumentFields,
            ],
            names,
        ),
        elected(&[ModerationAbility::Ban], &["missing".to_string()]),
    ]
}

/// `format`, a contract in format version 3, in format version 1 with the schemas and `$defs`
/// its definitions write back to.
pub(crate) fn written_back(
    format: &DataContractInSerializationFormat,
) -> DataContractInSerializationFormat {
    let platform_version = PlatformVersion::latest();
    let DataContractInSerializationFormat::V3(v3) = format else {
        panic!("expected format version 3");
    };
    DataContractInSerializationFormatV1 {
        id: v3.id,
        config: v3.config.clone(),
        version: v3.version,
        owner_id: v3.owner_id,
        schema_defs: v3.definitions.as_ref().map(|definitions| {
            definitions
                .to_schema_defs(platform_version)
                .expect("expected the definitions to write")
        }),
        document_schemas: v3
            .document_definitions
            .iter()
            .map(|(name, definition)| {
                (
                    name.clone(),
                    definition
                        .to_schema(platform_version)
                        .expect("expected the definition to write"),
                )
            })
            .collect(),
        created_at: v3.created_at,
        updated_at: v3.updated_at,
        created_at_block_height: v3.created_at_block_height,
        updated_at_block_height: v3.updated_at_block_height,
        created_at_epoch: v3.created_at_epoch,
        updated_at_epoch: v3.updated_at_epoch,
        groups: v3.groups.clone(),
        tokens: v3.tokens.clone(),
        keywords: v3.keywords.clone(),
        description: v3.description.clone(),
    }
    .into()
}
