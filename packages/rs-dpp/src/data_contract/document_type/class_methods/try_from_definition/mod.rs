//! Builds a document type from its typed definition.
//!
//! [`DocumentType::try_from_schema`] builds a document type from the JSON schema its author
//! wrote. [`DocumentType::try_from_definition`] builds the same document type from the typed
//! form of that schema, a [`DocumentTypeDefinition`]: for a schema registration admits, its
//! definition builds the document type the schema builds, and a definition is refused exactly
//! where its schema is.
//!
//! Nothing carries a definition yet. Contract create and update transitions carry schemas and
//! register through `try_from_schema`, so this entry point decides nothing in consensus until a
//! contract format carries definitions.

mod v0;

use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use crate::data_contract::document_type::DocumentType;
use crate::data_contract::{TokenConfiguration, TokenContractPosition};
use crate::validation::operations::ProtocolValidationOperation;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::Identifier;
use std::collections::BTreeMap;

impl DocumentType {
    /// Builds the document type `definition` declares, named `name`, in the contract
    /// `data_contract_id`. `schema_definitions` are the contract's `$defs`, which the
    /// definition's properties may refer to.
    ///
    /// `full_validation` applies the rules of registration, as it does in
    /// [`DocumentType::try_from_schema`]; without it the definition is one a contract already
    /// holds.
    ///
    /// Not present before protocol version 16.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_definition(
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
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .class_method_versions
            .try_from_definition
        {
            Some(0) => Self::try_from_definition_v0(
                data_contract_id,
                data_contract_system_version,
                contract_config_version,
                name,
                definition,
                schema_definitions,
                token_configurations,
                data_contact_config,
                full_validation,
                validation_operations,
                platform_version,
            ),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentType::try_from_definition".to_string(),
                known_versions: vec![0],
                received: version,
            }),
            None => Err(ProtocolError::NotSupported(format!(
                "a document type is not built from a typed definition at protocol version {}",
                platform_version.protocol_version
            ))),
        }
    }
}
