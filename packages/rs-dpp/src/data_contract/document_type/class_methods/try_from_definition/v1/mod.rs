//! Generation 1 of building a document type from its definition: the build of generation 0
//! through generation 5 of the schema parser, which also reads `permissions`, the rules
//! granting a document type's actions, and so admits a definition declaring them. The tables
//! selecting it register schemas with generation 5 (a test over the tables pins the pairing):
//! protocol version 16.

#[cfg(test)]
use super::super::shared_validation::testing::UNCACHED;
use super::v0::{held_to_writing_back, DefinitionSizeBilling};
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::class_methods::compile_role::RoleCompilations;
use crate::data_contract::document_type::class_methods::shared_validation::{
    SharedValidation, TypedBuild,
};
use crate::data_contract::document_type::class_methods::try_from_schema::typed_properties::TypedSource;
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use crate::data_contract::document_type::{ContestedPatterns, DocumentType};
use crate::data_contract::{TokenConfiguration, TokenContractPosition};
use crate::validation::operations::ProtocolValidationOperation;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::Identifier;
use std::collections::BTreeMap;

impl DocumentType {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn try_from_definition_v1<'a>(
        data_contract_id: Identifier,
        data_contract_system_version: u16,
        contract_config_version: u16,
        name: &str,
        definition: &'a DocumentTypeDefinition,
        mut shared: Option<&mut SharedValidation<'a>>,
        token_configurations: &BTreeMap<TokenContractPosition, TokenConfiguration>,
        data_contact_config: &DataContractConfig,
        roles: &mut RoleCompilations,
        full_validation: bool,
        contested_patterns: ContestedPatterns,
        validation_operations: &mut impl Extend<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let DocumentTypeDefinition::V0(definition_v0) = definition;
        let schema_definitions = shared.as_ref().map(|shared| shared.definitions);
        #[cfg(test)]
        if UNCACHED.get() {
            shared = None;
        }
        let size = held_to_writing_back(
            definition,
            schema_definitions,
            shared
                .as_deref_mut()
                .map(|shared| &mut shared.written_size)
                .unwrap_or(&mut None),
            full_validation,
            validation_operations,
            platform_version,
        )?;
        DocumentType::try_from_definition_through_generation_5(
            data_contract_id,
            data_contract_system_version,
            contract_config_version,
            name,
            TypedBuild {
                source: TypedSource {
                    definition: definition_v0,
                    definitions: schema_definitions
                        .map(|SchemaDefinitions::V0(definitions)| definitions),
                    contested_patterns,
                },
                shared: shared.map(|shared| (shared, size)),
            },
            token_configurations,
            data_contact_config,
            roles,
            full_validation,
            &mut DefinitionSizeBilling::new(validation_operations, size),
            platform_version,
        )
    }
}
