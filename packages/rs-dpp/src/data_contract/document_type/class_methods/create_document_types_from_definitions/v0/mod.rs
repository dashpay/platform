//! Generation 0, for protocol version 16: the steps of
//! `create_document_types_from_document_schemas_v1`, the generation protocol version 16 builds
//! schemas with, taken by definitions.

use crate::consensus::basic::data_contract::DocumentTypesAreMissingError;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
#[cfg(feature = "validation")]
use crate::data_contract::document_type::class_methods::try_from_schema::typed_schema_check::check_shared_definitions;
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use crate::data_contract::document_type::DocumentType;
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
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<String, DocumentType>, ProtocolError> {
        let mut contract_document_types: BTreeMap<String, DocumentType> = BTreeMap::new();

        if document_definitions.is_empty() && !has_tokens {
            return Err(consensus_or_protocol_data_contract_error(
                DocumentTypesAreMissingError::new(data_contract_id).into(),
            ));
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

        // A contract without document types holds its `$defs` to the rules a document type
        // would hold them to, so the update adding its first document type is never refused
        // over a definition registration admitted. Each document type below checks them
        // otherwise. This differs from a contract registered from schemas, whose `$defs` are
        // not checked where it has no document type. An empty `$defs` is left unchecked, as
        // schemas leave it: one is stored on mainnet in a contract of tokens alone, an update
        // cannot remove it, and refusing it would refuse every update of that contract
        #[cfg(feature = "validation")]
        if full_validation && document_definitions.is_empty() {
            match definitions {
                Some(SchemaDefinitions::V0(definitions)) if !definitions.is_empty() => {
                    check_shared_definitions(definitions, platform_version)?
                }
                _ => {}
            }
        }

        for (name, definition) in document_definitions {
            let document_type = match platform_version
                .dpp
                .contract_versions
                .document_type_versions
                .structure_version
            {
                0 => DocumentType::try_from_definition(
                    data_contract_id,
                    data_contract_system_version,
                    contract_config_version,
                    name,
                    definition,
                    definitions,
                    token_configurations,
                    data_contact_config,
                    full_validation,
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

            contract_document_types.insert(name.clone(), document_type);
        }

        // The checks across document types read the contract's `$defs` as schemas: those the
        // definitions write back to, which every document type above was built with. A
        // contract of tokens alone builds none, and its `$defs` are refused here when they do
        // not write, as a document type's are
        let schema_defs = definitions
            .map(|definitions| definitions.to_schema_defs(platform_version))
            .transpose()
            .map_err(refusal_of_the_contract)?;

        DocumentType::finish_contract_document_types_v1(
            contract_document_types,
            data_contract_id,
            data_contract_system_version,
            contract_config_version,
            schema_defs.as_ref(),
            full_validation,
            platform_version,
        )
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
