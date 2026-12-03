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
//! A `$ref` of a definition names one of the contract's definitions, `#/$defs/<name>`, and
//! nothing else. Registration refuses a definition holding any other `$ref`
//! (`try_from_schema/typed_schema_check`), and the walk of the properties and the builder of
//! the validator refuse one wherever they meet it, so a property a `$ref` reaches is always
//! read from the contract's typed definition. A schema may still point a `$ref` anywhere in
//! its JSON; its definition may not.
//!
//! Still read from the written-back schema, with the contract's written-back `$defs`:
//!
//! * the walk of the repeated keys and the depth check of registration, which also bill the
//!   size of the schema (`refuse_a_repeated_doctype_key`,
//!   `validate_schema_depth_and_account_for_size`);
//! * the shape the walk of the properties follows: the written property each typed one is
//!   paired with (`in_position_order`), an object's members, and a `$ref`, resolved in the
//!   schema for the walk's cycle check before the definition it names is read
//!   (`insert_values`, `insert_values_nested`);
//! * the schemas a few checks read through `$ref`s into `$defs`: the key id properties of an
//!   `encryptedFor` (`validate_encrypted_for_declarations`), the bounds of the property a type
//!   sums (`apply_summed_value_width` and the summed value bound checks), and the properties a
//!   rule or a condition of `immutable` reads (`validate_property_constraint_reads`,
//!   `parse_replace_condition`).
//! * `permissions`, which generation 5 reads.
//!
//! The validator of documents is built from the definition at registration
//! (`ValidationSchema::try_from_definition`). The document type keeps the schema, as one built
//! from a schema does, and a document type loaded without full validation builds its validator
//! from that schema when a document first needs it.
//!
//! Registration checks a definition as a definition (`try_from_schema/typed_schema_check`),
//! with the rules the schema check makes of the schema it writes back to and an error of its
//! own, and bills the size of what it was given: the bytes the definition and the contract's
//! definitions encode to, where a schema is billed the values it holds.

use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use crate::data_contract::document_type::DocumentType;
use crate::data_contract::errors::DataContractError;
use crate::data_contract::{TokenConfiguration, TokenContractPosition};
use crate::validation::operations::ProtocolValidationOperation;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use bincode::enc::write::SizeWriter;
use bincode::Encode;
use platform_serialization::PLATFORM_BINCODE_CONFIG;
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
        // refusal of the contract, as the depth check of the schema parse is. Registration
        // records the size of the definition it was given all the same, as that depth check
        // records the size it measured before it refuses
        let written = definition.to_schema(platform_version).and_then(|schema| {
            let schema_defs = schema_definitions
                .map(|definitions| definitions.to_schema_defs(platform_version))
                .transpose()?;
            Ok((schema, schema_defs))
        });
        let (schema, schema_defs) = match written {
            Ok(written) => written,
            Err(error) => {
                if full_validation {
                    // A definition too deep to encode has no size to record
                    if let Ok(size) = registered_size(definition, schema_definitions) {
                        validation_operations.extend(std::iter::once(
                            ProtocolValidationOperation::DocumentTypeSchemaValidationForSize(size),
                        ));
                    }
                }
                return Err(refusal_of_the_contract(error));
            }
        };
        // Only registration records the size it read
        let size = if full_validation {
            registered_size(definition, schema_definitions)?
        } else {
            0
        };
        let mut validation_operations = DefinitionSizeBilling {
            operations: validation_operations,
            size,
        };
        let definitions = schema_definitions.map(|SchemaDefinitions::V0(definitions)| definitions);
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .class_method_versions
            .try_from_schema
        {
            // Generation 4 reads no `permissions`. Registration refuses the schema declaring
            // them, once its depth check has recorded the size; without its rules the parse
            // would pass the keyword over and build a type without the rules the definition
            // holds, so they are refused on every read, registration recording the size first
            4 if definition_v0.permissions.is_some() => {
                if full_validation {
                    validation_operations.extend(std::iter::once(
                        ProtocolValidationOperation::DocumentTypeSchemaValidationForSize(size),
                    ));
                }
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
                &mut validation_operations,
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
                &mut validation_operations,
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

/// The size registration records for `definition` and the contract's `schema_definitions`:
/// the bytes the two encode to.
fn registered_size(
    definition: &DocumentTypeDefinition,
    schema_definitions: Option<&SchemaDefinitions>,
) -> Result<u64, ProtocolError> {
    Ok(encoded_size(definition)?.saturating_add(
        schema_definitions
            .map(encoded_size)
            .transpose()?
            .unwrap_or_default(),
    ))
}

/// The bytes `value` encodes to, counted without writing them.
fn encoded_size(value: &impl Encode) -> Result<u64, ProtocolError> {
    let mut written = SizeWriter::default();
    bincode::encode_into_writer(value, &mut written, PLATFORM_BINCODE_CONFIG).map_err(|error| {
        ProtocolError::PlatformSerializationError(format!(
            "unable to size a document type definition: {error}"
        ))
    })?;
    Ok(written.bytes_written as u64)
}

/// The operations a parse of a definition records, forwarded as they come, except the size
/// registration bills (`DocumentTypeSchemaValidationForSize`): the parse measures the schema
/// the definition writes back to, in values, and what registration was given is the
/// definition, so the operation is recorded with the bytes the definition and the contract's
/// definitions encode to.
struct DefinitionSizeBilling<'a, E> {
    operations: &'a mut E,
    size: u64,
}

impl<E: Extend<ProtocolValidationOperation>> Extend<ProtocolValidationOperation>
    for DefinitionSizeBilling<'_, E>
{
    fn extend<I: IntoIterator<Item = ProtocolValidationOperation>>(&mut self, operations: I) {
        let size = self.size;
        self.operations
            .extend(operations.into_iter().map(|operation| match operation {
                ProtocolValidationOperation::DocumentTypeSchemaValidationForSize(_) => {
                    ProtocolValidationOperation::DocumentTypeSchemaValidationForSize(size)
                }
                operation => operation,
            }));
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
