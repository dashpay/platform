//! Generation 0, for protocol version 16: the steps of
//! `create_document_types_from_document_schemas_v1`, the generation protocol version 16 builds
//! schemas with, taken by definitions.

use crate::consensus::basic::data_contract::DocumentTypesAreMissingError;
#[cfg(feature = "validation")]
use crate::data_contract::config::v3::DataContractConfigGettersV3;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::class_methods::compile_role::RoleCompilations;
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
use crate::data_contract::document_type::class_methods::shared_validation::SharedValidation;
use crate::data_contract::document_type::class_methods::try_from_definition::refusal_of_the_contract;
#[cfg(feature = "validation")]
use crate::data_contract::document_type::class_methods::try_from_definition::{
    encoded_size, DefinitionSizeBilling,
};
#[cfg(feature = "validation")]
use crate::data_contract::document_type::class_methods::try_from_schema::typed_schema_check::check_shared_definitions;
#[cfg(feature = "validation")]
use crate::data_contract::document_type::class_methods::try_from_schema::validate_definition_depth_and_account_for_size;
use crate::data_contract::document_type::class_methods::try_from_schema::{
    schema_not_read, ContractDefinitions,
};
use crate::data_contract::document_type::class_methods::validate_permissions::validate_declared_roles;
#[cfg(feature = "validation")]
use crate::data_contract::document_type::definition::first_expanded_definitions_size_error;
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use crate::data_contract::document_type::serialized_version::CompiledSizeFloorBudget;
use crate::data_contract::document_type::{ContestedPatterns, DocumentType};
use crate::data_contract::{DocumentName, TokenConfiguration, TokenContractPosition};
#[cfg(feature = "validation")]
use crate::prelude::DataContract;
use crate::validation::operations::ProtocolValidationOperation;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::Identifier;
use std::collections::BTreeMap;

impl DocumentType {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn create_document_types_from_definitions_v0(
        data_contract_id: Identifier,
        data_contract_system_version: u16,
        contract_config_version: u16,
        document_definitions: &BTreeMap<DocumentName, DocumentTypeDefinition>,
        definitions: Option<&SchemaDefinitions>,
        token_configurations: &BTreeMap<TokenContractPosition, TokenConfiguration>,
        data_contact_config: &DataContractConfig,
        full_validation: bool,
        has_tokens: bool,
        mut unauthenticated: Option<&mut CompiledSizeFloorBudget>,
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<String, DocumentType>, ProtocolError> {
        let mut contract_document_types: BTreeMap<String, DocumentType> = BTreeMap::new();
        // Registration compiles each pattern of a contested index. Reading the contract back
        // leaves them to their first match: a contract can be read far more often than that
        let contested_patterns = if full_validation {
            ContestedPatterns::CompiledOnBuild
        } else {
            ContestedPatterns::CompiledOnFirstMatch
        };

        if document_definitions.is_empty() && !has_tokens {
            return Err(consensus_or_protocol_data_contract_error(
                DocumentTypesAreMissingError::new(data_contract_id).into(),
            ));
        }

        // Before anything of the definitions is built: what the document types are built from,
        // every reference to a definition and every role a type names written out, is held to
        // its cap
        #[cfg(feature = "validation")]
        if full_validation {
            if let Some(error) = first_expanded_definitions_size_error(
                document_definitions,
                definitions,
                data_contact_config.roles(),
                platform_version,
            )? {
                return Err(ProtocolError::ConsensusError(Box::new(error)));
            }
        }

        // A build without the rules of registration applies none of them: it refuses to
        // register a contract, as `try_from_definition` refuses each of its document types,
        // so that a contract of tokens alone, which builds none, is refused too
        #[cfg(not(feature = "validation"))]
        if full_validation {
            return Err(ProtocolError::NotSupported(
                "a contract is built from typed definitions under the rules of registration \
                 only with the `validation` feature"
                    .to_string(),
            ));
        }

        // Before any definition is built, so that nothing compiles a pattern this refuses
        #[cfg(feature = "validation")]
        if full_validation {
            let result = DataContract::validate_definition_patterns(
                document_definitions,
                definitions,
                platform_version,
            )?;
            if let Some(error) = result.errors.into_iter().next() {
                return Err(ProtocolError::ConsensusError(Box::new(error)));
            }
        }

        // A contract without document types holds its `$defs` to what a document type would
        // hold them to, so the update adding its first document type is never refused over a
        // definition registration admitted. Otherwise the first type checks them and
        // later types reuse only the successful checks independent of their own schemas.
        // This differs from a contract registered from schemas, whose `$defs` are not checked
        // where it has no document type. An empty `$defs` is left unchecked, as schemas leave
        // it: one is stored on mainnet in a contract of tokens alone, an update cannot remove
        // it, and refusing it would refuse every update of that contract
        #[cfg(feature = "validation")]
        if full_validation && document_definitions.is_empty() {
            match definitions {
                Some(shared @ SchemaDefinitions::V0(entries)) if !entries.is_empty() => {
                    check_definitions_without_document_types(
                        shared,
                        validation_operations,
                        platform_version,
                    )?
                }
                _ => {}
            }
        }

        // The contract's shared roles: their number and the shape of each expression judged
        // before any is compiled, then each compiled once for the build, by the first document
        // type naming it
        if full_validation {
            validate_declared_roles(data_contact_config, platform_version)?;
        }
        let mut roles = RoleCompilations::default();

        // Only typed builds (from protocol version 16) enter this loop. No check
        // runs until the first type reaches it in its own parse.
        let mut shared = definitions.map(SharedValidation::new);
        for (name, definition) in document_definitions {
            let document_type = match platform_version
                .dpp
                .contract_versions
                .document_type_versions
                .structure_version
            {
                0 => DocumentType::try_from_definition_in_contract(
                    data_contract_id,
                    data_contract_system_version,
                    contract_config_version,
                    name,
                    definition,
                    shared.as_mut(),
                    token_configurations,
                    data_contact_config,
                    &mut roles,
                    full_validation,
                    contested_patterns,
                    validation_operations,
                    platform_version,
                )?,
                version => {
                    return Err(ProtocolError::UnknownVersionMismatch {
                        method: "create_document_types_from_definitions_v0 inner document type"
                            .to_string(),
                        known_versions: vec![0],
                        received: version,
                    })
                }
            };

            // Built from bytes nothing has authenticated, the document types may not compile
            // to more than a registered contract does: counted as each is built, so the
            // build stops at most one document type past the cap
            if let Some(budget) = unauthenticated.as_deref_mut() {
                budget.charge(document_type.as_ref(), platform_version)?;
            }

            contract_document_types.insert(name.clone(), document_type);
        }

        // Definitions that do not write back are refused, as a document type's are. Under the
        // rules of registration each document type built above refused them at its start, and
        // a contract of tokens alone had them refused before the loop. A build without those
        // rules refuses them here, once for the contract and not once per document type, which
        // would cost the number of document types times the size of the definitions each time
        // a node reads the contract from its state. Nothing reads what they would write, and
        // nothing is written
        if !full_validation {
            if let Some(definitions) = definitions {
                definitions
                    .ensure_write_as_schema_defs(platform_version)
                    .map_err(refusal_of_the_contract)?;
            }
        }

        // The checks across document types read each type's definition and the contract's
        // definitions, and are handed no `$defs`
        let (_, not_read_defs) = schema_not_read();
        DocumentType::finish_contract_document_types_v1(
            contract_document_types,
            data_contract_id,
            data_contract_system_version,
            contract_config_version,
            data_contact_config,
            roles,
            not_read_defs.as_ref(),
            Some(ContractDefinitions {
                document_definitions,
                definitions: definitions.map(|SchemaDefinitions::V0(definitions)| definitions),
            }),
            full_validation,
            platform_version,
        )
    }
}

/// Holds the `definitions` of a contract without document types to what the first document
/// type an update adds would hold them to, in its order: the depth, `$ref` cycle and reference
/// walk of the schema that type is checked with (its base schema, the contract's `$defs` in
/// it), walked from the definitions, then the check of the definitions as definitions. Each
/// refusal is the one a contract with a document type gets for the same definitions.
///
/// Registration bills it as it bills a document type: one `DocumentTypeSchemaValidationForSize`
/// holding the bytes the definitions encode to, recorded on a refusal as on an acceptance. The
/// walk records the size it measures in values; that one operation is recorded with the encoded
/// bytes instead ([`DefinitionSizeBilling`]), and definitions too deep to write back record it
/// before they are refused.
#[cfg(feature = "validation")]
fn check_definitions_without_document_types(
    definitions: &SchemaDefinitions,
    validation_operations: &mut Vec<ProtocolValidationOperation>,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    let SchemaDefinitions::V0(entries) = definitions;
    let size = encoded_size(definitions)?;
    // Definitions that do not write back are refused as a document type's are; nothing is
    // written
    if let Err(error) = definitions.ensure_write_as_schema_defs(platform_version) {
        validation_operations
            .push(ProtocolValidationOperation::DocumentTypeSchemaValidationForSize(size));
        return Err(refusal_of_the_contract(error));
    }
    // The walk `check_tx` runs too, before its parse
    validate_definition_depth_and_account_for_size(
        None,
        Some(entries),
        &mut DefinitionSizeBilling::new(validation_operations, size),
        platform_version,
    )?;
    check_shared_definitions(entries, platform_version)
}
