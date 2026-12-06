//! Serialization format version 3: a contract whose document types are carried as their typed
//! definitions ([`DocumentTypeDefinition`]) and whose `$defs` as [`SchemaDefinitions`], where
//! format version 1 carries both as JSON schemas. Every other field is format version 1's.
//!
//! Contract create and update transitions carry this format from protocol version 16, and
//! only it from then: a transition built there converts its contract with
//! [`DataContractInSerializationFormat::try_from_data_contract_for_transition`], which writes
//! it through [`DataContractInSerializationFormat::try_from_data_contract_with_definitions`],
//! and one carrying it is not active before 16. `contract_serialization_version`, which query
//! responses follow, never names it.
//!
//! [`DataContractInSerializationFormat::try_from_data_contract_for_transition`]: super::DataContractInSerializationFormat::try_from_data_contract_for_transition
//!
//! From protocol version 16 it is also the format a contract held as typed definitions, one
//! registered or updated from that version, is stored in
//! (`contract_storage_serialization_version` 3,
//! [`DataContractInSerializationFormat::try_from_data_contract_for_storage`]). State holds the
//! definitions alone: no JSON schema and no compiled document type. The document types are
//! built from the definitions when the contract is read, by a node from its state and by a
//! client from a proof, and what is built is at most a cache of the reader, never part of
//! state. A contract held as JSON schemas keeps format version 2.
//!
//! A document type is built from a definition with the `json-conversion` feature only. A
//! contract with no document type and no `$defs`, one of tokens alone, holds no schema, so it
//! is stored in this format by every build of this crate, and every build reads it back: it
//! has nothing to build from a definition. A build without the feature refuses a contract in
//! this format that declares a document type or `$defs`.
//!
//! [`DataContractInSerializationFormat::try_from_data_contract_for_storage`]: super::DataContractInSerializationFormat::try_from_data_contract_for_storage
//!
//! # The build a stored contract is read with
//!
//! A contract stored as definitions has its document types built from them by the build the
//! READING protocol version selects (the `create_document_types_from_definitions` and
//! `try_from_definition` generations of its version tables), not by the one that registered
//! it. A change to how a definition is built is therefore a new generation of those methods,
//! and a protocol version that selects it reads every contract stored before it with the new
//! build: every document type in state changes meaning at once, on the block that activates
//! the version. Such a change needs the care a migration needs: it must build every stored
//! definition, and build it to a document type that reads the documents and indexes already
//! stored under the old one.
//!
//! Its bytes hold each definition to what a definition's own bytes are held to: decoding counts
//! every level of nesting against
//! [`MAX_DEFINITION_DEPTH`](crate::data_contract::document_type::definition::v0::nested::MAX_DEFINITION_DEPTH),
//! and refuses a map of names that names one twice or, where it is sorted, out of order. The
//! untrusted decoders of a contract also hold the whole of a format version 3 contract to the
//! one form it encodes to ([`DataContractInSerializationFormat::ensure_one_form`]).
//!
//! [`DataContractInSerializationFormat::try_from_data_contract_with_definitions`]: super::DataContractInSerializationFormat::try_from_data_contract_with_definitions
//! [`DataContractInSerializationFormat::ensure_one_form`]: super::DataContractInSerializationFormat::ensure_one_form

#[cfg(all(test, feature = "validation", feature = "system_contracts"))]
mod tests;

#[cfg(all(test, feature = "validation", feature = "system_contracts"))]
mod reader_tests;

#[cfg(all(
    test,
    feature = "validation",
    feature = "system_contracts",
    feature = "random-documents"
))]
mod stored_tests;

use super::v1::{
    deserialize_u16_group_map, deserialize_u16_token_configuration_map,
    DataContractInSerializationFormatV1,
};
use crate::block::epoch::EpochIndex;
use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::associated_token::token_configuration::TokenConfiguration;
use crate::data_contract::config::v1::DataContractConfigV1;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use crate::data_contract::document_type::{
    ContractSchemaDefinitions, DocumentTypeRef, HeldDefinition, HeldSchemaDefinitions,
};
use crate::data_contract::errors::DataContractError;
use crate::data_contract::group::Group;
use crate::data_contract::v0::DataContractV0;
use crate::data_contract::v1::DataContractV1;
use crate::data_contract::DataContract;
use crate::data_contract::{
    DefinitionName, DocumentName, GroupContractPosition, TokenContractPosition,
};
use crate::identity::TimestampMillis;
use crate::prelude::BlockHeight;
#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_value::{Identifier, Value};
use platform_version::version::feature_initial_protocol_versions::CONTRACT_DEFINITIONS_INITIAL_PROTOCOL_VERSION;
use platform_version::version::ProtocolVersion;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A contract with its document types and `$defs` as typed definitions. See the module
/// documentation.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(rename_all = "camelCase")]
pub struct DataContractInSerializationFormatV3 {
    /// A unique identifier for the data contract.
    pub id: Identifier,

    /// Internal configuration for the contract.
    #[serde(default = "DataContractConfigV1::default_with_version")]
    pub config: DataContractConfig,

    /// The version of this data contract.
    pub version: u32,

    /// The identifier of the contract owner.
    pub owner_id: Identifier,

    /// The definitions the document types refer to (`$defs`), typed.
    pub definitions: Option<SchemaDefinitions>,

    /// The definition of each document type, by name.
    pub document_definitions: BTreeMap<DocumentName, DocumentTypeDefinition>,

    /// The time in milliseconds that the contract was created.
    pub created_at: Option<TimestampMillis>,
    /// The time in milliseconds that the contract was last updated.
    pub updated_at: Option<TimestampMillis>,
    /// The block that the document was created.
    pub created_at_block_height: Option<BlockHeight>,
    /// The block that the contract was last updated
    pub updated_at_block_height: Option<BlockHeight>,
    /// The epoch at which the contract was created.
    pub created_at_epoch: Option<EpochIndex>,
    /// The epoch at which the contract was last updated.
    pub updated_at_epoch: Option<EpochIndex>,

    /// Groups that allow for specific multiparty actions on the contract
    #[serde(default, deserialize_with = "deserialize_u16_group_map")]
    pub groups: BTreeMap<GroupContractPosition, Group>,

    /// The tokens on the contract.
    #[serde(default, deserialize_with = "deserialize_u16_token_configuration_map")]
    pub tokens: BTreeMap<TokenContractPosition, TokenConfiguration>,

    /// The contract's keywords for searching
    #[serde(default)]
    pub keywords: Vec<String>,

    /// The contract's description
    #[serde(default)]
    pub description: Option<String>,
}

impl DataContractInSerializationFormatV3 {
    /// The first protocol version every keyword and name its typed definitions declare, those
    /// of its `$defs` included, is available from (see
    /// [`DocumentTypeDefinition::initial_protocol_version`]): a transition carrying the
    /// contract is not active before it.
    pub fn initial_protocol_version(&self) -> ProtocolVersion {
        self.document_definitions
            .values()
            .map(DocumentTypeDefinition::initial_protocol_version)
            .chain(
                self.definitions
                    .iter()
                    .map(SchemaDefinitions::initial_protocol_version),
            )
            .fold(
                CONTRACT_DEFINITIONS_INITIAL_PROTOCOL_VERSION,
                ProtocolVersion::max,
            )
    }

    /// `contract` in format version 3: the fields format version 1 takes from it, its config
    /// lowered to what `platform_version` admits, and its document types and `$defs` as typed
    /// definitions: the ones a contract built from definitions holds, as they are, with no
    /// schema written; otherwise each document type's schema and the contract's `$defs` read
    /// as definitions ([`DocumentTypeDefinition::try_from_schema`],
    /// [`SchemaDefinitions::try_from_schema_defs`]). Refuses a config `platform_version` does
    /// not admit, and a schema that does not read as a definition, with the error of the
    /// reading, the document type named. A schema is read with the `json-conversion` feature
    /// only: without it a contract held as schemas is refused.
    pub(in crate::data_contract) fn try_from_data_contract(
        contract: &DataContract,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        contract
            .config()
            .ensure_admitted_by_platform_version(platform_version)?;
        let document_definitions = contract
            .document_types()
            .iter()
            .map(|(name, document_type)| {
                definition_of(document_type.as_ref(), platform_version)
                    .map(|definition| (name.clone(), definition))
                    .map_err(|error| named(&format!("document type {name}"), error))
            })
            .collect::<Result<BTreeMap<_, _>, ProtocolError>>()?;
        let definitions = match contract.contract_definitions() {
            ContractSchemaDefinitions::None => None,
            ContractSchemaDefinitions::Definitions(held) => Some(held.definitions().clone()),
            ContractSchemaDefinitions::Schemas(schema_defs) => Some(
                definitions_read_from(schema_defs, platform_version)
                    .map_err(|error| named("`$defs`", error))?,
            ),
        };
        let config = contract
            .config()
            .clone()
            .config_valid_for_platform_version(platform_version);
        Ok(match contract {
            DataContract::V0(DataContractV0 {
                id,
                version,
                owner_id,
                ..
            }) => DataContractInSerializationFormatV3 {
                id: *id,
                config,
                version: *version,
                owner_id: *owner_id,
                definitions,
                document_definitions,
                created_at: None,
                updated_at: None,
                created_at_block_height: None,
                updated_at_block_height: None,
                created_at_epoch: None,
                updated_at_epoch: None,
                groups: Default::default(),
                tokens: Default::default(),
                keywords: Default::default(),
                description: None,
            },
            DataContract::V1(DataContractV1 {
                id,
                version,
                owner_id,
                created_at,
                updated_at,
                created_at_block_height,
                updated_at_block_height,
                created_at_epoch,
                updated_at_epoch,
                groups,
                tokens,
                keywords,
                description,
                ..
            }) => DataContractInSerializationFormatV3 {
                id: *id,
                config,
                version: *version,
                owner_id: *owner_id,
                definitions,
                document_definitions,
                created_at: *created_at,
                updated_at: *updated_at,
                created_at_block_height: *created_at_block_height,
                updated_at_block_height: *updated_at_block_height,
                created_at_epoch: *created_at_epoch,
                updated_at_epoch: *updated_at_epoch,
                groups: groups.clone(),
                tokens: tokens.clone(),
                keywords: keywords.clone(),
                description: description.clone(),
            },
        })
    }

    /// `contract`, held as typed definitions, as a node stores it from protocol version 16:
    /// [`Self::try_from_data_contract`], with its config as the contract holds it, as format
    /// version 2 stores it, and not lowered to what `platform_version` admits. The caller has
    /// refused a config `platform_version` does not admit.
    pub(in crate::data_contract) fn try_from_data_contract_for_storage(
        contract: &DataContract,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let mut format = Self::try_from_data_contract(contract, platform_version)?;
        format.config = contract.config().clone();
        Ok(format)
    }

    /// The contract in format version 1: each document type's schema and the `$defs` written
    /// back from the definitions the contract is stored as. A query without proof answers
    /// with a contract in this format, so this is the one place a node writes the schemas of
    /// a stored contract it has not built; a later change of what queries return takes it
    /// away.
    pub(in crate::data_contract) fn into_schema_form(self) -> DataContractInSerializationFormatV1 {
        let DataContractInSerializationFormatV3 {
            id,
            config,
            version,
            owner_id,
            definitions,
            document_definitions,
            created_at,
            updated_at,
            created_at_block_height,
            updated_at_block_height,
            created_at_epoch,
            updated_at_epoch,
            groups,
            tokens,
            keywords,
            description,
        } = self;
        DataContractInSerializationFormatV1 {
            id,
            config,
            version,
            owner_id,
            schema_defs: definitions
                .map(|definitions| HeldSchemaDefinitions::new(definitions).into_schema_defs()),
            document_schemas: document_definitions
                .into_iter()
                .map(|(name, definition)| (name, HeldDefinition::new(definition).into_schema()))
                .collect(),
            created_at,
            updated_at,
            created_at_block_height,
            updated_at_block_height,
            created_at_epoch,
            updated_at_epoch,
            groups,
            tokens,
            keywords,
            description,
        }
    }
}

/// The definition of `document_type`: the one it holds, or the one its schema reads as.
fn definition_of(
    document_type: DocumentTypeRef,
    platform_version: &PlatformVersion,
) -> Result<DocumentTypeDefinition, ProtocolError> {
    match document_type.definition() {
        Some(definition) => Ok(definition.clone()),
        None => definition_read_from(document_type.schema_lent(), platform_version),
    }
}

/// `schema`, a document type's, read as a definition.
#[cfg(feature = "json-conversion")]
fn definition_read_from(
    schema: &Value,
    platform_version: &PlatformVersion,
) -> Result<DocumentTypeDefinition, ProtocolError> {
    DocumentTypeDefinition::try_from_schema(schema, platform_version)
}

/// A schema is read as a definition with the `json-conversion` feature only.
#[cfg(not(feature = "json-conversion"))]
fn definition_read_from(
    _schema: &Value,
    _platform_version: &PlatformVersion,
) -> Result<DocumentTypeDefinition, ProtocolError> {
    Err(read_without_json_conversion())
}

/// `schema_defs`, a contract's `$defs`, read as definitions.
#[cfg(feature = "json-conversion")]
fn definitions_read_from(
    schema_defs: &BTreeMap<DefinitionName, Value>,
    platform_version: &PlatformVersion,
) -> Result<SchemaDefinitions, ProtocolError> {
    SchemaDefinitions::try_from_schema_defs(schema_defs, platform_version)
}

/// `$defs` are read as definitions with the `json-conversion` feature only.
#[cfg(not(feature = "json-conversion"))]
fn definitions_read_from(
    _schema_defs: &BTreeMap<DefinitionName, Value>,
    _platform_version: &PlatformVersion,
) -> Result<SchemaDefinitions, ProtocolError> {
    Err(read_without_json_conversion())
}

/// The refusal of a schema this build cannot read as a definition.
#[cfg(not(feature = "json-conversion"))]
fn read_without_json_conversion() -> ProtocolError {
    ProtocolError::NotSupported(
        "a JSON schema is read as a typed definition with the json-conversion feature only"
            .to_string(),
    )
}

/// `error`, of reading the schema of `what`, saying which schema it was.
fn named(what: &str, error: ProtocolError) -> ProtocolError {
    match error {
        ProtocolError::DataContractError(DataContractError::InvalidContractStructure(message)) => {
            ProtocolError::DataContractError(DataContractError::InvalidContractStructure(format!(
                "{what}: {message}"
            )))
        }
        error => error,
    }
}
