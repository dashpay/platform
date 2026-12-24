mod v0;
mod v1;
mod v2;

use crate::data_contract::config::DataContractConfig;
#[cfg(all(feature = "validation", not(feature = "legacy-schema-validation")))]
use crate::data_contract::document_type::schema::legacy_schema_check_not_built;
use crate::data_contract::document_type::serialized_version::CompiledSizeFloorBudget;
use crate::data_contract::document_type::DocumentType;
#[cfg(all(feature = "validation", not(feature = "legacy-schema-validation")))]
use crate::data_contract::leaves_out_the_schema_checks_of;
use crate::data_contract::{DocumentName, TokenConfiguration, TokenContractPosition};
use crate::validation::operations::ProtocolValidationOperation;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::{Identifier, Value};
use std::collections::BTreeMap;

impl DocumentType {
    /// Retrieve document types from a value array.
    ///
    /// This method takes a data contract ID, an array of contract document types, definition references,
    /// documents keep history contract default, documents mutable contract default,
    /// and a platform version as input parameters and returns a map of document types
    /// extracted from the provided value array.
    ///
    /// The process of retrieving document types is versioned, and the version is determined
    /// by the platform version parameter. If the version is not supported, an error is returned.
    ///
    /// # Parameters
    ///
    /// * `data_contract_id`: Identifier for the data contract.
    /// * `data_contract_system_version`: The version of the data contract
    /// * `contract_document_types_raw`: Vector representing the raw contract document types.
    /// * `definition_references`: BTreeMap representing the definition references.
    /// * `documents_keep_history_contract_default`: A boolean flag that specifies the document's keep history contract default.
    /// * `documents_mutable_contract_default`: A boolean flag that specifies the document's mutable contract default.
    /// * `platform_version`: The platform version being used.
    ///
    /// # Returns
    ///
    /// * `Result<BTreeMap<String, DocumentType>, ProtocolError>`: On success, a map of document types.
    ///   On failure, a ProtocolError.
    #[allow(clippy::too_many_arguments)]
    pub fn create_document_types_from_document_schemas(
        data_contract_id: Identifier,
        data_contract_system_version: u16,
        contract_config_version: u16,
        document_schemas: BTreeMap<DocumentName, Value>,
        schema_defs: Option<&BTreeMap<String, Value>>,
        token_configurations: &BTreeMap<TokenContractPosition, TokenConfiguration>,
        data_contact_config: &DataContractConfig,
        full_validation: bool,
        has_tokens: bool,
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<String, DocumentType>, ProtocolError> {
        DocumentType::create_document_types_from_document_schemas_within(
            data_contract_id,
            data_contract_system_version,
            contract_config_version,
            document_schemas,
            schema_defs,
            token_configurations,
            data_contact_config,
            full_validation,
            has_tokens,
            None,
            validation_operations,
            platform_version,
        )
    }

    /// [`Self::create_document_types_from_document_schemas`], each document type counted
    /// against `compiled_size_budget` as it is built where one is given: a build from bytes
    /// nothing has validated yet, which stops once the document types built compile to more
    /// than the budget's cap ([`CompiledSizeFloorBudget`]). `None` for every build a block
    /// runs, which is the build above.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::data_contract) fn create_document_types_from_document_schemas_within(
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
        // A build without the schema checks of protocol versions 1 to 14, as a client's is,
        // refuses the full validation of a document type there, and refuses it before any
        // check of the document types runs: a check of those versions that ran first would
        // refuse a draft the network, at a later version, admits, and the caller could not
        // tell that refusal from the network's. A contract with no document type is checked
        // as before. A node's build has the checks and refuses nothing here.
        #[cfg(all(feature = "validation", not(feature = "legacy-schema-validation")))]
        if full_validation
            && !document_schemas.is_empty()
            && leaves_out_the_schema_checks_of(platform_version)
        {
            return Err(legacy_schema_check_not_built(
                "the full validation of a contract's document types",
            ));
        }
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .class_method_versions
            .create_document_types_from_document_schemas
        {
            // No protocol version selecting generation 0 holds a contract to a compiled size
            // (`DataContract::compiled_size_cap` is `None` at each, which a test holds), so
            // there is nothing to count
            0 => DocumentType::create_document_types_from_document_schemas_v0(
                data_contract_id,
                data_contract_system_version,
                contract_config_version,
                document_schemas,
                schema_defs,
                token_configurations,
                data_contact_config,
                full_validation,
                validation_operations,
                platform_version,
            ),
            // in v1 we add the ability to have contracts without documents and just tokens;
            // from protocol version 14 it also checks an identity key reference's
            // keyRequirements.boundTo, inert before (see v1)
            1 => DocumentType::create_document_types_from_document_schemas_v1(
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
            ),
            2 => DocumentType::create_document_types_from_document_schemas_v2(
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
            ),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "create_document_types_from_document_schemas".to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            }),
        }
    }
}
