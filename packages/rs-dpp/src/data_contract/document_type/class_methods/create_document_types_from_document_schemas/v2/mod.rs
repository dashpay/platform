use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
use crate::data_contract::document_type::serialized_version::CompiledSizeFloorBudget;
use crate::data_contract::document_type::DocumentType;
use crate::data_contract::errors::DataContractError;
use crate::data_contract::{DocumentName, TokenConfiguration, TokenContractPosition};
use crate::validation::operations::ProtocolValidationOperation;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::{Identifier, Value};
use std::collections::BTreeMap;

impl DocumentType {
    /// Build the types and check their rules, then check every submitted index.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn create_document_types_from_document_schemas_v2(
        data_contract_id: Identifier,
        data_contract_system_version: u16,
        contract_config_version: u16,
        document_schemas: BTreeMap<DocumentName, Value>,
        schema_defs: Option<&BTreeMap<String, Value>>,
        token_configurations: &BTreeMap<TokenContractPosition, TokenConfiguration>,
        data_contact_config: &DataContractConfig,
        full_validation: bool,
        has_tokens: bool,
        compiled_size_budget: Option<&mut CompiledSizeFloorBudget>,
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<String, DocumentType>, ProtocolError> {
        let types = Self::create_document_types_from_document_schemas_v1(
            data_contract_id,
            data_contract_system_version,
            contract_config_version,
            document_schemas,
            schema_defs,
            token_configurations,
            data_contact_config,
            full_validation,
            has_tokens,
            compiled_size_budget,
            validation_operations,
            platform_version,
        )?;
        if full_validation {
            Self::validate_index_properties(&types)?;
        }
        Ok(types)
    }

    /// Both schemas and typed definitions reach this check after the rules
    /// that read an index, so a rule without a usable index reports its own error.
    pub(in crate::data_contract::document_type::class_methods) fn validate_index_properties(
        types: &BTreeMap<String, DocumentType>,
    ) -> Result<(), ProtocolError> {
        for (name, document_type) in types {
            for index in document_type.indexes().values() {
                if let Some(property) = index.repeated_property() {
                    return Err(consensus_or_protocol_data_contract_error(
                        DataContractError::InvalidContractStructure(format!(
                            "document type {name} index {} repeats property {property}",
                            index.name
                        )),
                    ));
                }
            }
        }
        Ok(())
    }
}
