//! Generation 0 of building a document type from its definition, for protocol version 16.
//!
//! The document type a definition builds is the one its schema builds through generation 4 of
//! the schema parser, which the tables selecting this generation register schemas with (a test
//! over the tables pins the pairing). A definition declaring `permissions`, which generation 4
//! does not read, is refused on every read: registration refuses the schema it writes back, and
//! no read builds a type that dropped the rules the definition holds. Generation 1 builds
//! through generation 5, which reads them. This generation reaches its build by sections: what
//! it reads from the definition's typed fields it hands to the stages that apply it, and what it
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
//! nothing else. Every reader of a property (the walk of the properties and the stages after
//! it) judges a `$ref` by that form first, before anything is resolved, and refuses any other
//! (`names_no_definition`). A `$ref` of that form is followed by the name of the contract's
//! definition, and refused where the walk of the schema the definition writes back to refuses
//! it: a name the contract has no definition of, and a definition reached again on the way to
//! it. A schema may still point a `$ref` anywhere in its JSON; its definition may not.
//!
//! Under the rules of registration two checks run before those readers, in this order, so the
//! first refusal of a `$ref` is theirs. The depth, `$ref` cycle and reference walk follows a
//! `$ref` as a JSON pointer, as the walk of the written-back schema does, so that it refuses
//! what that walk refuses with the same error, whatever the form of the `$ref`: `#` reaches the
//! root there, and a pointer that reaches nothing is refused as unresolved. It refuses a cycle
//! only where a `$ref` reaches a map or a list that an earlier `$ref` of the walk reached: a
//! value the walk came to through the maps and lists holding it is not counted, and a target
//! that holds no other value (a text, a number) is never recorded, so any number of `$ref`s may
//! reach it. The check of the definition (`try_from_schema/typed_schema_check`) then refuses
//! every `$ref` that is not `#/$defs/<name>`.
//!
//! Nothing in the build reads the schema the definition writes back to, nor the `$defs` the
//! contract's definitions write back to. The build is handed no schema and no `$defs`
//! (`schema_not_read`; a test hands it a decoy, `written_back_decoy`, and the document type does
//! not change), and every stage reads the definition and the contract's definitions:
//!
//! * no key is named twice in a definition, so the walk of repeated keys reads nothing
//!   (`definition_repeats_no_doctype_key`), and a definition holds no property type shorthand
//!   to expand;
//! * the depth, `$ref` cycle and reference walk of registration, with the size it bills, walks
//!   the definition and the contract's definitions in the shape they are written in
//!   (`validate_definition_depth_and_account_for_size`, `schema/validate_max_depth/definitions.rs`,
//!   `definition/v0/written.rs`), as a contract of tokens alone and `check_tx` do;
//! * the walk of the properties reads the definition's properties in the order of their
//!   positions, an object's members as the definition declares them, and a `$ref` by name
//!   (`parse_defined_properties`, `insert_defined_values`, `insert_defined_values_nested`);
//! * after the core parse, each stage that reads a property's schema finds the property in the
//!   definition (`defined_schema_at_path`, following a `$ref` by name with
//!   `resolve_defined_schema`): the `dependentRequired` of a private type
//!   (`apply_private_document`), the key id properties of an `encryptedFor`
//!   (`is_key_id_property`), the objects holding a property a `generatedFrom` reading state
//!   generates (`refuse_state_generated_defined_path`), the `enum` a rule or a condition of
//!   `immutable` or `retractedWhen` is checked against (`defined_enum_any`, through
//!   `validate_property_constraint_reads`), and the bounds of the property a type sums
//!   (`summed_property_schema_of`, for `apply_summed_value_width` and the summed value bound
//!   checks);
//! * across the contract's document types (`finish_contract_document_types_v1`), a `countOf` or
//!   `sumOf` and a referenced read find the other type's property in its definition
//!   (`ContractDefinitions`, `validate_property_constraint_aggregates`,
//!   `validate_property_constraint_referenced_reads`).
//!
//! The document type keeps the definition and no schema: the generation-4 parse of a
//! definition (`try_from_definition_through_generation_4`) puts the definition in the document
//! type once the parse is done, and the contract keeps its definitions (`DataContractV1` from
//! format version 3). A reader of the schema is given the one the definition writes back to,
//! written when first asked for (`HeldDefinition`); nothing a node runs on such a contract asks
//! for it. Here the definition and the contract's definitions are held to writing back, for
//! the refusal of a definition that does not, and no schema is written
//! (`DocumentTypeDefinition::ensure_writes_as_schema`,
//! `SchemaDefinitions::ensure_write_as_schema_defs`).
//!
//! The validator of documents is built from the definition: at registration
//! (`ValidationSchema::try_from_definition`), and, for a document type built without full
//! validation, when a document first needs it (`native_validator_of`).
//!
//! Registration checks a definition as a definition (`try_from_schema/typed_schema_check`),
//! with the rules the schema check makes of the schema it writes back to and an error of its
//! own, and bills the size of what it was given: the bytes the definition and the contract's
//! definitions encode to, where a schema is billed the values it holds.

use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
#[cfg(test)]
use crate::data_contract::document_type::class_methods::shared_validation::testing::{
    SIZES, WRITE_BACK,
};
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use crate::data_contract::document_type::{ContestedPatterns, DocumentType};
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
        contested_patterns: ContestedPatterns,
        validation_operations: &mut impl Extend<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let DocumentTypeDefinition::V0(definition_v0) = definition;
        let size = held_to_writing_back(
            definition,
            schema_definitions,
            &mut None,
            full_validation,
            validation_operations,
            platform_version,
        )?;
        // Generation 4 of the schema parser, which this generation builds through, reads no
        // `permissions`. Registration refuses a schema declaring them once its depth check has
        // recorded the size; without its rules the build would pass the keyword over and build a
        // type without the rules the definition holds, so they are refused on every read,
        // registration recording the size first
        if definition_v0.permissions.is_some() {
            if full_validation {
                validation_operations.extend(std::iter::once(
                    ProtocolValidationOperation::DocumentTypeSchemaValidationForSize(size),
                ));
            }
            return Err(consensus_or_protocol_data_contract_error(
                DataContractError::InvalidContractStructure(format!(
                    "document type \"{name}\" declares permissions, which protocol version {} \
                     does not read",
                    platform_version.protocol_version
                )),
            ));
        }
        DocumentType::try_from_definition_through_generation_4(
            data_contract_id,
            data_contract_system_version,
            contract_config_version,
            name,
            definition_v0,
            schema_definitions.map(|SchemaDefinitions::V0(definitions)| definitions),
            token_configurations,
            data_contact_config,
            full_validation,
            contested_patterns,
            &mut DefinitionSizeBilling::new(validation_operations, size),
            platform_version,
        )
    }
}

/// Holds `definition` and the contract's `schema_definitions` to writing back as a schema, the
/// way a build of a definition starts, and returns the size registration bills for them: the
/// bytes the two encode to under the rules of registration (`full_validation`), nothing
/// otherwise. `written_size` holds the encoded size of the shared definitions once they
/// have passed the write-back check. Each type is still billed for the full size.
/// A definition that does not write is a refusal of the contract, billed first under
/// the rules of registration, as the depth check of a schema bills the size it measured before
/// it refuses.
pub(super) fn held_to_writing_back(
    definition: &DocumentTypeDefinition,
    schema_definitions: Option<&SchemaDefinitions>,
    written_size: &mut Option<u64>,
    full_validation: bool,
    validation_operations: &mut impl Extend<ProtocolValidationOperation>,
    platform_version: &PlatformVersion,
) -> Result<u64, ProtocolError> {
    // A definition whose schema nests deeper than a schema registers does not write: a
    // refusal of the contract, as the depth check of the schema parse is. Registration
    // records the size of the definition it was given all the same, as that depth check
    // records the size it measured before it refuses
    //
    // The contract's definitions are held to writing back here under the rules of
    // registration only, where the order of its refusals is this one. A build without
    // them is run for every document type of a contract each time a node reads the
    // contract from its state, and going through every definition of the contract once
    // per document type would cost it the number of document types times the size of the
    // definitions: the build of the contract holds them to it once, after its document
    // types (`create_document_types_from_definitions`), and a caller building one
    // document type without those rules vouches for the definitions it passes
    //
    // Neither is written: nothing reads the schema a definition writes back to, so the
    // build asks only whether it would write (`ensure_writes_as_schema`)
    let writes = definition
        .ensure_writes_as_schema(platform_version)
        .and_then(|()| match schema_definitions {
            Some(definitions) if full_validation && written_size.is_none() => {
                #[cfg(test)]
                WRITE_BACK.set(WRITE_BACK.get() + 1);
                definitions.ensure_write_as_schema_defs(platform_version)
            }
            _ => Ok(()),
        });
    match writes {
        Ok(()) => {}
        Err(error) => {
            if full_validation {
                // A definition too deep to encode has no size to record
                let mut size_on_refusal = *written_size;
                if let Ok(size) =
                    registered_size(definition, schema_definitions, &mut size_on_refusal)
                {
                    validation_operations.extend(std::iter::once(
                        ProtocolValidationOperation::DocumentTypeSchemaValidationForSize(size),
                    ));
                }
            }
            return Err(refusal_of_the_contract(error));
        }
    }
    // Only registration records the size it read
    if full_validation {
        registered_size(definition, schema_definitions, written_size)
    } else {
        Ok(0)
    }
}

/// The size registration records for `definition` and the contract's `schema_definitions`:
/// the bytes the two encode to.
fn registered_size(
    definition: &DocumentTypeDefinition,
    schema_definitions: Option<&SchemaDefinitions>,
    written_size: &mut Option<u64>,
) -> Result<u64, ProtocolError> {
    let size = encoded_size(definition)?;
    let Some(definitions) = schema_definitions else {
        return Ok(size);
    };
    let shared = match *written_size {
        Some(bytes) => bytes,
        None => {
            #[cfg(test)]
            SIZES.set(SIZES.get() + 1);
            let bytes = encoded_size(definitions)?;
            *written_size = Some(bytes);
            bytes
        }
    };
    Ok(size.saturating_add(shared))
}

/// The bytes `value` encodes to, counted without writing them.
pub(in crate::data_contract::document_type::class_methods) fn encoded_size(
    value: &impl Encode,
) -> Result<u64, ProtocolError> {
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
pub(in crate::data_contract::document_type::class_methods) struct DefinitionSizeBilling<'a, E> {
    operations: &'a mut E,
    size: u64,
}

impl<'a, E> DefinitionSizeBilling<'a, E> {
    /// Forwards to `operations`, the size registration bills recorded as `size`.
    pub(in crate::data_contract::document_type::class_methods) fn new(
        operations: &'a mut E,
        size: u64,
    ) -> Self {
        Self { operations, size }
    }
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
pub(in crate::data_contract::document_type::class_methods) fn refusal_of_the_contract(
    error: ProtocolError,
) -> ProtocolError {
    match error {
        ProtocolError::DataContractError(error) => consensus_or_protocol_data_contract_error(error),
        error => error,
    }
}
