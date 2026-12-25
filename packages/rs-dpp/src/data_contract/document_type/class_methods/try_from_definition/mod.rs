//! Builds a document type from its typed definition.
//!
//! [`DocumentType::try_from_schema`] builds a document type from the JSON schema its author
//! wrote. [`DocumentType::try_from_definition`] builds a document type from the typed form of
//! a schema, a [`DocumentTypeDefinition`]: the document type the schema the definition writes
//! back builds, and refused exactly where that schema is.
//!
//! The schema a definition writes back is not always the one it was read from. A property type
//! shorthand (`"type": "identifier"`, `"type": "bytes"` with a `size`) is read into a
//! definition as the byte array it stands for, and written back as that byte array. The rules
//! registration applies to a shorthand as such (a `size` within the most bytes a field may
//! hold, no keyword beside it that the long form sets) are rules on reading a shorthand, and a
//! definition holds none: it is held to what registration holds the long form to. A byte array
//! longer than a field may hold registers written out in a schema, and so it does from a
//! definition; no document can fill it, since every write is held to the size of a field.
//!
//! From protocol version 16 contract create and update transitions carry definitions (contract
//! format version 3), and register through this entry point. Before it they carry schemas and
//! register through `try_from_schema`.

#[cfg(all(test, feature = "validation"))]
mod tests;
mod v0;
mod v1;

pub(in crate::data_contract::document_type::class_methods) use v0::refusal_of_the_contract;
#[cfg(feature = "validation")]
pub(in crate::data_contract::document_type::class_methods) use v0::{
    encoded_size, DefinitionSizeBilling,
};

use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::class_methods::compile_role::RoleCompilations;
use crate::data_contract::document_type::class_methods::shared_validation::SharedValidation;
use crate::data_contract::document_type::class_methods::validate_permissions::validate_declared_roles;
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use crate::data_contract::document_type::{ContestedPatterns, DocumentType};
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
    /// holds. The rules of registration are compiled with the `validation` feature: asked for
    /// full validation without it, this refuses, where it would otherwise answer for rules it
    /// did not apply.
    ///
    /// `contested_patterns` says whether the patterns of the type's contested indexes are
    /// compiled, and one that does not compile refused, as the indexes are read
    /// ([`ContestedPatterns`]): every caller names [`ContestedPatterns::CompiledOnBuild`] but
    /// the build of a contract from stored bytes nothing has authenticated, which compiles
    /// none.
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
        contested_patterns: ContestedPatterns,
        validation_operations: &mut impl Extend<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        // A type built on its own holds the roles its contract declares to the limits judged
        // before any role is compiled, as the build of a contract does once for all its types.
        // Versioned on `validate_permissions`, `None` wherever no parser reads permissions
        if full_validation {
            validate_declared_roles(data_contact_config, platform_version)?;
        }
        Self::try_from_definition_in_contract(
            data_contract_id,
            data_contract_system_version,
            contract_config_version,
            name,
            definition,
            schema_definitions.map(SharedValidation::new).as_mut(),
            token_configurations,
            data_contact_config,
            &mut RoleCompilations::default(),
            full_validation,
            contested_patterns,
            validation_operations,
            platform_version,
        )
    }

    /// [`Self::try_from_definition`] for a document type built with the others of its
    /// contract. `shared` keeps successful checks of the contract's definitions and `roles`
    /// holds the roles compiled on first use by generation 1. Generation 0 reads no role.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::data_contract::document_type::class_methods) fn try_from_definition_in_contract<
        'a,
    >(
        data_contract_id: Identifier,
        data_contract_system_version: u16,
        contract_config_version: u16,
        name: &str,
        definition: &'a DocumentTypeDefinition,
        shared: Option<&mut SharedValidation<'a>>,
        token_configurations: &BTreeMap<TokenContractPosition, TokenConfiguration>,
        data_contact_config: &DataContractConfig,
        roles: &mut RoleCompilations,
        full_validation: bool,
        contested_patterns: ContestedPatterns,
        validation_operations: &mut impl Extend<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        #[cfg(not(feature = "validation"))]
        if full_validation {
            return Err(ProtocolError::NotSupported(
                "a document type is built from a typed definition under the rules of \
                 registration only with the `validation` feature"
                    .to_string(),
            ));
        }
        // The rules of registration hold a pattern to compiling: a caller that asks for them
        // gets them whole, whatever it asks of the patterns
        let contested_patterns = if full_validation {
            ContestedPatterns::CompiledOnBuild
        } else {
            contested_patterns
        };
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
                shared.map(|shared| shared.definitions),
                token_configurations,
                data_contact_config,
                full_validation,
                contested_patterns,
                validation_operations,
                platform_version,
            ),
            Some(1) => Self::try_from_definition_v1(
                data_contract_id,
                data_contract_system_version,
                contract_config_version,
                name,
                definition,
                shared,
                token_configurations,
                data_contact_config,
                roles,
                full_validation,
                contested_patterns,
                validation_operations,
                platform_version,
            ),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentType::try_from_definition".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
            None => Err(ProtocolError::NotSupported(format!(
                "a document type is not built from a typed definition at protocol version {}",
                platform_version.protocol_version
            ))),
        }
    }
}
