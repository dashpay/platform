//! Generation 0 of building a document type from its definition, for protocol version 16.
//!
//! The document type a definition builds is the one its schema builds through the generation of
//! the schema parser the protocol version registers schemas with, the `try_from_schema` slot of
//! its tables: generation 4, or generation 5, which also reads `permissions`. Any other is an
//! internal error, so the two entry points can not build one definition into two document
//! types. A definition declaring `permissions` is refused where generation 4 is selected, on
//! every read: registration refuses the schema it writes back, and no read builds a type that
//! dropped the rules the definition holds. This generation reaches that by sections: what it
//! reads from the definition's typed fields it hands to the stages that apply it, and what it
//! does not read yet it reads from the schema the definition writes back, with the parser. Each
//! section moved from the second kind to the first is held to the parser by the tests beside
//! this module, which build every document type both ways.
//!
//! Read from the definition's typed fields so far, the type-level keywords
//! (`try_from_schema/typed_keywords.rs`, and the readers it hands on to):
//!
//! * the flags: `documentsKeepHistory`, `keepsTransferHistory`, `keepsPurchaseHistory`,
//!   `keepsPricingHistory`, `documentsMutable`, `canBeDeleted`, `canBeErased`, `transferable`,
//!   `tradeMode`, `creationRestrictionMode`;
//! * `signatureSecurityLevelRequirement` and the two bounded key requirements;
//! * the aggregates: `documentsCountable`, `rangeCountable`, `documentsSummable`,
//!   `rangeSummable`, `documentsAverageable`, `rangeAverageable`;
//! * `indexOnly`, `entryPayload`, `ttl`, `private`, `actionFees`, `tokenCost`,
//!   `moderatorAbilities`;
//! * `immutable`, with the conditions of its entries;
//! * of the properties (`try_from_schema/typed_properties.rs`): which the type has and the
//!   order of their positions, and which are required, at any depth, or transient;
//! * each property itself, into an object's members and through a `$ref`: its type and its
//!   bounds, a typed array with the constraints on its elements, `requiredSince`, `maxBytes`,
//!   `distinctFrom`, `encryptedFor` and `generatedFrom`;
//! * the indexes (`Index::try_from_definition_for_platform_version`);
//! * what a value refers to (`try_from_schema/typed_references.rs`, and
//!   `try_from_schema/dynamic_reference/typed.rs` for a target the referring document names):
//!   `refersTo` on a property and on the elements of a typed array, `ownerRefersTo` and
//!   `creatorRefersTo`;
//! * the rule language (`property_constraints/typed.rs`): `propertyConstraints`,
//!   `deleteConstraints`, `retractedWhen` and the conditions of `immutable`.
//!
//! Still read from the written-back schema: a property a `$ref` reaches through the literal
//! of a `const` or an `enum`, which a definition holds as a literal; `permissions`, through
//! generation 5; and, built from that schema, the schema check of registration and the
//! validator of documents. The document type also keeps the schema, as one built from a schema
//! does.

use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use crate::data_contract::document_type::DocumentType;
use crate::data_contract::errors::DataContractError;
use crate::data_contract::{TokenConfiguration, TokenContractPosition};
use crate::validation::operations::ProtocolValidationOperation;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::Identifier;
use std::collections::BTreeMap;

impl DocumentType {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn try_from_definition_v0(
        data_contract_id: Identifier,
        data_contract_system_version: u16,
        contract_config_version: u16,
        name: &str,
        definition: &DocumentTypeDefinition,
        schema_definitions: Option<&SchemaDefinitions>,
        token_configurations: &BTreeMap<TokenContractPosition, TokenConfiguration>,
        data_contact_config: &DataContractConfig,
        full_validation: bool,
        validation_operations: &mut impl Extend<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let DocumentTypeDefinition::V0(definition_v0) = definition;
        // A definition whose schema nests deeper than a schema registers does not write: a
        // refusal of the contract, as the depth check of the schema parse is
        let schema = definition
            .to_schema(platform_version)
            .map_err(refusal_of_the_contract)?;
        let schema_defs = schema_definitions
            .map(|definitions| definitions.to_schema_defs(platform_version))
            .transpose()
            .map_err(refusal_of_the_contract)?;
        let definitions = schema_definitions.map(|SchemaDefinitions::V0(definitions)| definitions);
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .class_method_versions
            .try_from_schema
        {
            // Generation 4 reads no `permissions`. Registration refuses the schema declaring
            // them; without its rules the parse would pass the keyword over and build a type
            // without the rules the definition holds, so they are refused on every read
            4 if definition_v0.permissions.is_some() => {
                Err(consensus_or_protocol_data_contract_error(
                    DataContractError::InvalidContractStructure(format!(
                        "document type \"{name}\" declares permissions, which protocol version {} \
                     does not read",
                        platform_version.protocol_version
                    )),
                ))
            }
            4 => DocumentType::try_from_definition_through_generation_4(
                data_contract_id,
                data_contract_system_version,
                contract_config_version,
                name,
                definition_v0,
                definitions,
                schema,
                schema_defs.as_ref(),
                token_configurations,
                data_contact_config,
                full_validation,
                validation_operations,
                platform_version,
            ),
            5 => DocumentType::try_from_definition_through_generation_5(
                data_contract_id,
                data_contract_system_version,
                contract_config_version,
                name,
                definition_v0,
                definitions,
                schema,
                schema_defs.as_ref(),
                token_configurations,
                data_contact_config,
                full_validation,
                validation_operations,
                platform_version,
            ),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentType::try_from_definition_v0 (try_from_schema)".to_string(),
                known_versions: vec![4, 5],
                received: version,
            }),
        }
    }
}

/// An error of the contract's structure as registration reports one: a consensus error where
/// the rules of registration are compiled. Any other error is passed on as it is.
fn refusal_of_the_contract(error: ProtocolError) -> ProtocolError {
    match error {
        ProtocolError::DataContractError(error) => consensus_or_protocol_data_contract_error(error),
        error => error,
    }
}
