use super::EMPTY_KEYWORDS;
#[cfg(any(feature = "validation", feature = "json-conversion"))]
use crate::consensus::ConsensusError;
use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::accessors::v1::DataContractV1Getters;
use crate::data_contract::associated_token::token_configuration::TokenConfiguration;
use crate::data_contract::config::moderation::{
    document_schema_grants_moderator_abilities, DocumentTypeModeratorAbilities,
};
use crate::data_contract::config::v2::DataContractConfigGettersV2;
use crate::data_contract::config::v3::DataContractConfigGettersV3;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::action_fees::DocumentActionFees;
#[cfg(feature = "json-conversion")]
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
#[cfg(feature = "validation")]
use crate::data_contract::document_type::class_methods::first_index_listing_too_many_properties;
#[cfg(feature = "validation")]
use crate::data_contract::document_type::class_methods::validate_declared_roles;
#[cfg(feature = "validation")]
use crate::data_contract::document_type::definition::first_expanded_definitions_size_error;
use crate::data_contract::document_type::definition::{
    ensure_read_from_its_own_bytes, DocumentTypeDefinition, SchemaDefinitions,
};
#[cfg(feature = "validation")]
use crate::data_contract::document_type::schema::validate_max_depth;
#[cfg(feature = "json-conversion")]
use crate::data_contract::document_type::schema::{
    first_definition_max_depth_error, validate_definition_max_depth,
};
use crate::data_contract::document_type::schema::{
    DefinitionMemberPositionOrder, MemberPositionOrder, MemberPositionOrderError,
};
use crate::data_contract::document_type::{DocumentType, HeldSchemaDefs};
use crate::data_contract::errors::{DataContractNotWholeError, DataContractPartNotWhole};
use crate::data_contract::group::Group;
use crate::data_contract::serialized_version::v0::DataContractInSerializationFormatV0;
use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
use crate::data_contract::serialized_version::v2::DataContractInSerializationFormatV2;
use crate::data_contract::serialized_version::v3::DataContractInSerializationFormatV3;
use crate::data_contract::v0::DataContractV0;
use crate::data_contract::v1::DataContractV1;
use crate::data_contract::{
    DataContract, DefinitionName, DocumentName, GroupContractPosition, TokenContractPosition,
    EMPTY_GROUPS, EMPTY_TOKENS,
};
#[cfg(feature = "json-conversion")]
use crate::serialization::JsonConvertible;
#[cfg(feature = "value-conversion")]
use crate::serialization::ValueConvertible;
use crate::validation::operations::ProtocolValidationOperation;
use crate::validation::SimpleConsensusValidationResult;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use bincode::error::{AllowedEnumVariants, DecodeError};
use bincode::{Decode, DecodeUntrusted, Encode};
use dashcore::Network;
use derive_more::From;
use platform_value::{Identifier, Value};
use platform_version::{IntoPlatformVersioned, TryFromPlatformVersioned};
use platform_versioning::PlatformVersioned;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};
#[cfg(feature = "json-conversion")]
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

pub(in crate::data_contract) mod v0;
pub(in crate::data_contract) mod v1;
pub(in crate::data_contract) mod v2;
pub(in crate::data_contract) mod v3;

#[cfg(all(test, feature = "validation"))]
pub(crate) mod reader_parity;

#[cfg(test)]
pub(crate) mod test_storage;

#[cfg(all(feature = "validation", feature = "json-conversion"))]
mod stored_as_definitions;
mod unauthenticated;
#[cfg(all(feature = "validation", feature = "json-conversion"))]
pub use stored_as_definitions::{ContractKeptAsStored, StoredContractAsDefinitions};
pub use unauthenticated::UnauthenticatedContractError;

pub mod property_names {
    pub const ID: &str = "id";
    pub const OWNER_ID: &str = "ownerId";
    pub const VERSION: &str = "version";
    pub const DEFINITIONS: &str = "$defs";
    pub const CONFIG: &str = "config";
}

pub const CONTRACT_DESERIALIZATION_LIMIT: usize = 15000;

/// The document schemas of a format that holds none.
static EMPTY_DOCUMENT_SCHEMAS: BTreeMap<DocumentName, Value> = BTreeMap::new();

/// A property of a contract being created whose `requiredSince` names a contract version other
/// than 1 ([`DataContractInSerializationFormat::first_property_required_since_after_creation`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequiredSinceAtCreation<'a> {
    /// The document type the property belongs to.
    pub document_type_name: &'a DocumentName,
    /// The property, empty where a schema names it with a key that is no text.
    pub property_name: &'a str,
    /// The contract version its `requiredSince` names.
    pub required_since: u32,
}

/// The document schemas and `$defs` the schema depth check reads
/// ([`DataContractInSerializationFormat::schemas_for_depth_check`]).
#[cfg(feature = "json-conversion")]
#[derive(Debug, Clone, PartialEq)]
pub struct SchemasForDepthCheck<'a> {
    /// The document schemas, by document type name.
    pub document_schemas: Cow<'a, BTreeMap<DocumentName, Value>>,
    /// The `$defs`, where the contract declares any.
    pub schema_defs: Option<Cow<'a, BTreeMap<DefinitionName, Value>>>,
}

/// Represents a field mismatch between two `DataContractInSerializationFormat::V1`
/// variants, or indicates a format version mismatch.
///
/// Used to diagnose why two data contracts are not considered equal
/// when ignoring auto-generated fields.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum DataContractMismatch {
    /// The `id` fields are not equal.
    Id,
    /// The `config` fields are not equal.
    Config,
    /// The `version` fields are not equal.
    Version,
    /// The `owner_id` fields are not equal.
    OwnerId,
    /// The `schema_defs` fields are not equal.
    SchemaDefs,
    /// The `document_schemas` fields are not equal.
    DocumentSchemas,
    /// The `groups` fields are not equal.
    Groups,
    /// The `tokens` fields are not equal.
    Tokens,
    /// The `keywords` fields are not equal.
    Keywords,
    /// The `description` fields are not equal.
    Description,
    /// The two variants are of different serialization formats (e.g., V0 vs V1).
    FormatVersionMismatch,
    /// The two variants are different in V0.
    V0Mismatch,
    /// The `definitions` fields of two format version 3 contracts are not equal.
    Definitions,
    /// The `document_definitions` fields of two format version 3 contracts are not equal.
    DocumentDefinitions,
}

impl fmt::Display for DataContractMismatch {
    /// Formats the enum into a human-readable string describing the mismatch.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let description = match self {
            DataContractMismatch::Id => "ID fields differ",
            DataContractMismatch::Config => "Config fields differ",
            DataContractMismatch::Version => "Version fields differ",
            DataContractMismatch::OwnerId => "Owner ID fields differ",
            DataContractMismatch::SchemaDefs => "Schema definitions differ",
            DataContractMismatch::DocumentSchemas => "Document schemas differ",
            DataContractMismatch::Groups => "Groups differ",
            DataContractMismatch::Tokens => "Tokens differ",
            DataContractMismatch::Keywords => "Keywords differ",
            DataContractMismatch::Description => "Description fields differ",
            DataContractMismatch::FormatVersionMismatch => {
                "Serialization format versions differ (e.g., V0 vs V1)"
            }
            DataContractMismatch::V0Mismatch => "V0 versions differ",
            DataContractMismatch::Definitions => "Definitions differ",
            DataContractMismatch::DocumentDefinitions => "Document type definitions differ",
        };
        write!(f, "{}", description)
    }
}

#[cfg_attr(
    all(feature = "json-conversion", feature = "serde-conversion"),
    derive(JsonConvertible)
)]
#[cfg_attr(
    all(feature = "value-conversion", feature = "serde-conversion"),
    derive(ValueConvertible)
)]
#[derive(Debug, Clone, Encode, Decode, PartialEq, PlatformVersioned, From, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$formatVersion")
)]
pub enum DataContractInSerializationFormat {
    #[cfg_attr(feature = "serde-conversion", serde(rename = "0"))]
    V0(DataContractInSerializationFormatV0),
    #[cfg_attr(feature = "serde-conversion", serde(rename = "1"))]
    V1(DataContractInSerializationFormatV1),
    /// The stored format, which only state holds: never carried by a state transition.
    #[cfg_attr(feature = "serde-conversion", serde(rename = "2"))]
    V2(DataContractInSerializationFormatV2),
    /// The document types and `$defs` as typed definitions, where format version 1 holds JSON
    /// schemas. Contract create and update transitions carry it from protocol version 16
    /// (`contract_transition_serialization_version`), and from that version a contract held
    /// as typed definitions is stored in it (`contract_storage_serialization_version` 3): the
    /// definitions alone, from which the document types are built when the contract is read.
    /// Query responses follow the form the contract is held in, from the same protocol version
    /// (`contract_client_serialization_version` 1): this format for a contract held as typed
    /// definitions, format version 1 for one still held with its schemas. Before it they give
    /// format version 1.
    #[cfg_attr(feature = "serde-conversion", serde(rename = "3"))]
    V3(DataContractInSerializationFormatV3),
}

/// The contract of a contract state transition as decoding reads it: the variants of
/// [`DataContractInSerializationFormat`] a transition may carry, at the same tags (bincode) and
/// `$formatVersion`s (serde), so the same input reads as the same contract, and none for format
/// version 2, the stored format, which only state holds. Both refuse that format at its tag, as
/// software without the format refuses it, so none of its compiled types is built: bincode before
/// reading any of the contract, the tag coming first; serde on reaching `$formatVersion`, having
/// kept as generic values only the entries the input puts before it, as for formats 0, 1 and 3.
/// What this crate serializes puts the tag first.
///
/// Which of the formats a transition may carry at a protocol version is not decided here: every
/// one decodes at every version, and the transition's active version range refuses the others
/// (format version 3 from protocol version 16, formats 0 and 1 before it).
///
/// Its bincode decoders are written out ([`transition_contract_format_decoder`]), so that
/// format version 3 is read at tag 3 with nothing at tag 2: a derived decoder numbers the
/// variants in order.
#[cfg_attr(
    feature = "serde-conversion",
    derive(Deserialize),
    serde(tag = "$formatVersion")
)]
pub(crate) enum TransitionContractFormat {
    #[cfg_attr(feature = "serde-conversion", serde(rename = "0"))]
    V0(DataContractInSerializationFormatV0),
    #[cfg_attr(feature = "serde-conversion", serde(rename = "1"))]
    V1(DataContractInSerializationFormatV1),
    #[cfg_attr(feature = "serde-conversion", serde(rename = "3"))]
    V3(DataContractInSerializationFormatV3),
}

/// The tags [`TransitionContractFormat`] reads: those of the formats a transition may carry.
const TRANSITION_CONTRACT_FORMAT_TAGS: AllowedEnumVariants =
    AllowedEnumVariants::Allowed(&[0, 1, 3]);

/// Implements a bincode decoder of [`TransitionContractFormat`]: the tag, then the format it
/// names, each read with the decoder's own method. A tag of no format a transition carries,
/// format version 2's among them, is refused before any of the contract is read.
macro_rules! transition_contract_format_decoder {
    ([$($generics:tt)*], $trait:path, $decoder:path, $method:ident) => {
        impl<$($generics)*> $trait for TransitionContractFormat {
            fn $method<D: $decoder>(decoder: &mut D) -> Result<Self, DecodeError> {
                match <u32 as $trait>::$method(decoder)? {
                    0 => <DataContractInSerializationFormatV0 as $trait>::$method(decoder)
                        .map(Self::V0),
                    1 => <DataContractInSerializationFormatV1 as $trait>::$method(decoder)
                        .map(Self::V1),
                    3 => <DataContractInSerializationFormatV3 as $trait>::$method(decoder)
                        .map(Self::V3),
                    found => Err(DecodeError::UnexpectedVariant {
                        type_name: "TransitionContractFormat",
                        allowed: &TRANSITION_CONTRACT_FORMAT_TAGS,
                        found,
                    }),
                }
            }
        }
    };
}

transition_contract_format_decoder!(
    [Context],
    bincode::Decode<Context>,
    bincode::de::Decoder<Context = Context>,
    decode
);
transition_contract_format_decoder!(
    ['de, Context],
    bincode::BorrowDecode<'de, Context>,
    bincode::de::BorrowDecoder<'de, Context = Context>,
    borrow_decode
);
transition_contract_format_decoder!(
    [Context],
    bincode::DecodeUntrusted<Context>,
    bincode::de::UntrustedDecoder<Context = Context>,
    decode_untrusted
);
transition_contract_format_decoder!(
    ['de, Context],
    bincode::BorrowDecodeUntrusted<'de, Context>,
    bincode::de::BorrowUntrustedDecoder<'de, Context = Context>,
    borrow_decode_untrusted
);

impl From<TransitionContractFormat> for DataContractInSerializationFormat {
    fn from(format: TransitionContractFormat) -> Self {
        match format {
            TransitionContractFormat::V0(v0) => DataContractInSerializationFormat::V0(v0),
            TransitionContractFormat::V1(v1) => DataContractInSerializationFormat::V1(v1),
            TransitionContractFormat::V3(v3) => DataContractInSerializationFormat::V3(v3),
        }
    }
}

/// The error a block gives a definition that does not write back
/// (`DocumentType::try_from_definition`): a consensus error where the rules of registration are
/// compiled.
#[cfg(feature = "json-conversion")]
fn refusal_of_a_definition_that_does_not_write(error: ProtocolError) -> ProtocolError {
    match error {
        ProtocolError::DataContractError(error) => consensus_or_protocol_data_contract_error(error),
        error => error,
    }
}

/// Hands the definitions of a contract to `document_type` and `shared` in the order a block
/// writes them back, which is the order it refuses one that does not write: each document type
/// by name, and the contract's definitions right after the first of them. A contract without
/// document types hands nothing. The first error either gives ends it, as the error a block
/// gives.
///
/// Whoever writes the schemas and whoever only asks whether they would write go through this,
/// so the two refuse the same definition first.
#[cfg(feature = "json-conversion")]
fn in_the_order_a_block_writes_back<'a>(
    document_definitions: &'a BTreeMap<DocumentName, DocumentTypeDefinition>,
    definitions: Option<&'a SchemaDefinitions>,
    mut document_type: impl FnMut(
        &'a DocumentName,
        &'a DocumentTypeDefinition,
    ) -> Result<(), ProtocolError>,
    mut shared: impl FnMut(&'a SchemaDefinitions) -> Result<(), ProtocolError>,
) -> Result<(), ProtocolError> {
    for (position, (name, definition)) in document_definitions.iter().enumerate() {
        document_type(name, definition).map_err(refusal_of_a_definition_that_does_not_write)?;
        if position == 0 {
            if let Some(definitions) = definitions {
                shared(definitions).map_err(refusal_of_a_definition_that_does_not_write)?;
            }
        }
    }
    Ok(())
}

impl DataContractInSerializationFormat {
    /// The contract as its document schemas define it: format version 2 becomes its format
    /// version 1, without the compiled document types, so reading it parses the schemas. Bytes
    /// that neither this node's state nor a verified proof vouches for are read this way: only
    /// those hold compiled types that are what their schemas compile to.
    pub fn into_schema_form(self) -> Self {
        match self {
            DataContractInSerializationFormat::V2(stored) => {
                DataContractInSerializationFormat::V1(stored.into())
            }
            format => format,
        }
    }

    /// Returns the unique identifier for the data contract.
    pub fn id(&self) -> Identifier {
        match self {
            DataContractInSerializationFormat::V0(v0) => v0.id,
            DataContractInSerializationFormat::V1(v1) => v1.id,
            DataContractInSerializationFormat::V2(v2) => v2.base.id,
            DataContractInSerializationFormat::V3(v3) => v3.id,
        }
    }

    /// Returns the owner identifier for the data contract.
    pub fn owner_id(&self) -> Identifier {
        match self {
            DataContractInSerializationFormat::V0(v0) => v0.owner_id,
            DataContractInSerializationFormat::V1(v1) => v1.owner_id,
            DataContractInSerializationFormat::V2(v2) => v2.base.owner_id,
            DataContractInSerializationFormat::V3(v3) => v3.owner_id,
        }
    }

    /// The raw document schemas, by document type name. Empty for format version 3, which
    /// holds no schemas but the typed definitions of its document types: a caller that may be
    /// handed one reads them with [`Self::document_definitions`], or names the document types
    /// with [`Self::document_type_names`].
    pub fn document_schemas(&self) -> &BTreeMap<DocumentName, Value> {
        match self {
            DataContractInSerializationFormat::V0(v0) => &v0.document_schemas,
            DataContractInSerializationFormat::V1(v1) => &v1.document_schemas,
            DataContractInSerializationFormat::V2(v2) => &v2.base.document_schemas,
            DataContractInSerializationFormat::V3(_) => &EMPTY_DOCUMENT_SCHEMAS,
        }
    }

    /// The typed definitions of the document types, by name: `None` for every format but
    /// version 3, which holds them in place of schemas.
    pub fn document_definitions(&self) -> Option<&BTreeMap<DocumentName, DocumentTypeDefinition>> {
        match self {
            DataContractInSerializationFormat::V0(_)
            | DataContractInSerializationFormat::V1(_)
            | DataContractInSerializationFormat::V2(_) => None,
            DataContractInSerializationFormat::V3(v3) => Some(&v3.document_definitions),
        }
    }

    /// The typed `$defs` of a format version 3 contract that declares any. `None` for every
    /// other format, and for a format version 3 contract without `$defs`: tell the two apart
    /// with [`Self::document_definitions`].
    pub fn definitions(&self) -> Option<&SchemaDefinitions> {
        match self {
            DataContractInSerializationFormat::V0(_)
            | DataContractInSerializationFormat::V1(_)
            | DataContractInSerializationFormat::V2(_) => None,
            DataContractInSerializationFormat::V3(v3) => v3.definitions.as_ref(),
        }
    }

    /// The names of the contract's document types, in order, whichever form the format holds
    /// them in.
    pub fn document_type_names(&self) -> Vec<&DocumentName> {
        match self {
            DataContractInSerializationFormat::V0(v0) => v0.document_schemas.keys().collect(),
            DataContractInSerializationFormat::V1(v1) => v1.document_schemas.keys().collect(),
            DataContractInSerializationFormat::V2(v2) => v2.base.document_schemas.keys().collect(),
            DataContractInSerializationFormat::V3(v3) => v3.document_definitions.keys().collect(),
        }
    }

    /// Whether any document type gives the contract's moderators an ability
    /// (`moderatorAbilities` deleting documents or changing their fields), read from the raw
    /// schemas, or from the typed definitions of format version 3: a contract in this format has
    /// no parsed document types. Used where a moderation declaration is validated before the
    /// contract is parsed, since a declaration that keeps no list is only valid with such a
    /// document type.
    pub fn has_document_type_with_moderator_abilities(&self) -> bool {
        match self.document_definitions() {
            Some(definitions) => definitions
                .values()
                .any(DocumentTypeModeratorAbilities::grants_moderator_abilities),
            None => self
                .document_schemas()
                .values()
                .any(document_schema_grants_moderator_abilities),
        }
    }

    /// Whether the contract has a document type named `name`, whichever form it holds its
    /// document types in.
    pub fn has_document_type(&self, name: &str) -> bool {
        match self.document_definitions() {
            Some(definitions) => definitions.contains_key(name),
            None => self.document_schemas().contains_key(name),
        }
    }

    /// The first property of a contract being created whose `requiredSince` names a contract
    /// version other than 1, the version a created contract has: of the document types in name
    /// order, each one's own properties in the order it lists them (the members of an object,
    /// and a definition a `$ref` reaches, are not read). A `requiredSince` that is no integer
    /// within `u32` is passed over, as the parse refuses it. Read from the raw schemas, or from
    /// the typed definitions of format version 3, with the same answer for a definition and the
    /// schema it writes back to.
    pub fn first_property_required_since_after_creation(
        &self,
    ) -> Option<RequiredSinceAtCreation<'_>> {
        const PROPERTIES: &str = "properties";
        const REQUIRED_SINCE: &str = "requiredSince";
        let required_since_of = |document_type_name, property_name, required_since| {
            (required_since != 1).then_some(RequiredSinceAtCreation {
                document_type_name,
                property_name,
                required_since,
            })
        };
        if let Some(definitions) = self.document_definitions() {
            return definitions
                .iter()
                .find_map(|(document_type_name, definition)| {
                    let DocumentTypeDefinition::V0(definition) = definition;
                    definition
                        .properties
                        .iter()
                        .find_map(|(property_name, property)| {
                            required_since_of(
                                document_type_name,
                                property_name,
                                property.required_since?,
                            )
                        })
                });
        }
        self.document_schemas()
            .iter()
            .find_map(|(document_type_name, schema)| {
                let properties = schema
                    .get_optional_value(PROPERTIES)
                    .ok()
                    .flatten()
                    .and_then(|properties| properties.as_map())?;
                properties
                    .iter()
                    .find_map(|(property_name, property_schema)| {
                        let required_since = property_schema
                            .as_map()
                            .and_then(|map| {
                                map.iter()
                                    .find(|(key, _)| key.as_text() == Some(REQUIRED_SINCE))
                            })
                            .and_then(|(_, value)| value.as_integer::<u32>())?;
                        required_since_of(
                            document_type_name,
                            property_name.as_text().unwrap_or_default(),
                            required_since,
                        )
                    })
            })
    }

    /// The name of the first document type, in name order, whose `actionFees` charge a
    /// moderators part
    /// ([`DocumentActionFees::first_document_type_charging_moderators`]), read from the raw
    /// schemas or from the typed definitions of format version 3.
    pub fn first_document_type_charging_moderators(&self) -> Option<&DocumentName> {
        match self.document_definitions() {
            Some(definitions) => {
                DocumentActionFees::first_document_type_defined_charging_moderators(definitions)
            }
            None => {
                DocumentActionFees::first_document_type_charging_moderators(self.document_schemas())
            }
        }
    }

    /// The first object of the contract, being registered, whose members are not listed at
    /// consecutive positions, or whose `$ref` is refused
    /// ([`MemberPositionOrder::first_error_of_registration`]): read from the raw schemas and
    /// `$defs`, or from the typed definitions of format version 3
    /// ([`DefinitionMemberPositionOrder`]).
    pub fn first_member_position_order_error_of_registration(
        &self,
        platform_version: &PlatformVersion,
    ) -> Option<MemberPositionOrderError> {
        match self.document_definitions() {
            Some(document_definitions) => {
                DefinitionMemberPositionOrder::new(self.definitions(), platform_version)
                    .first_error_of_registration(document_definitions.values())
            }
            None => MemberPositionOrder::new(None, self.schema_defs(), platform_version)
                .first_error_of_registration(self.document_schemas().values()),
        }
    }

    /// The pattern bound a mempool holds the contract to
    /// ([`DataContract::validate_schema_patterns_for_mempool`]), read from the raw schemas and
    /// `$defs`, or from the typed definitions of format version 3
    /// ([`DataContract::validate_definition_patterns_for_mempool`]).
    #[cfg(feature = "validation")]
    pub fn validate_schema_patterns_for_mempool(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match self.document_definitions() {
            Some(document_definitions) => DataContract::validate_definition_patterns_for_mempool(
                document_definitions,
                self.definitions(),
                platform_version,
            ),
            None => DataContract::validate_schema_patterns_for_mempool(
                self.document_schemas(),
                self.schema_defs(),
                platform_version,
            ),
        }
    }

    /// The checks of the contract's moderation declaration that need no state
    /// ([`ContractModerationConfig::validate`]), its document types read from the raw schemas
    /// or from the typed definitions of format version 3. Valid for a contract declaring no
    /// moderation.
    pub fn validate_moderation_declaration(
        &self,
        network: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let Some(moderation) = self.config().moderation() else {
            return Ok(SimpleConsensusValidationResult::new());
        };
        match self.document_definitions() {
            Some(definitions) => {
                moderation.validate_document_types(definitions, network, platform_version)
            }
            None => moderation.validate(self.document_schemas(), network, platform_version),
        }
    }

    /// The pure-data rules of the contract's fee shares declaration
    /// (`ContractFeeShares::validate`): its total, its allocations and their release rules.
    /// Valid for a contract declaring no fee shares, whatever the platform version. Where the
    /// platform version does not select fee shares, a declaration is refused as not active.
    /// That the identities it names exist is checked against the state.
    pub fn validate_fee_shares_declaration(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match self.config().fee_shares() {
            Some(fee_shares) => fee_shares.validate(platform_version),
            None => Ok(SimpleConsensusValidationResult::new()),
        }
    }

    /// The document schemas and `$defs` the schema depth and `$ref` cycle check reads. For
    /// format versions 0 to 2 these are the raw schemas and `$defs` the format holds. For format
    /// version 3 they are the schemas and `$defs` its definitions write back to
    /// ([`DocumentTypeDefinition::to_schema`], [`SchemaDefinitions::to_schema_defs`]).
    ///
    /// The check itself is [`Self::first_schema_depth_error_for_mempool`], which reads a
    /// contract of schemas directly and walks a contract in format version 3 from its
    /// definitions ([`Self::first_definition_depth_error`]), as a block walks it, and writes
    /// no schema. This is for a caller that wants the schemas themselves.
    ///
    /// A definition that does not write back, because its schema would nest deeper than a
    /// schema registers, is refused with the error a block refuses it with: a consensus error
    /// where the rules of registration are compiled. The document types are written in name
    /// order, and the `$defs` right after the first of them, as a block writes them. A contract
    /// without document types has no schema for the check to read, so its `$defs` are not
    /// written here either: the parse that follows writes them as a block does.
    #[cfg(feature = "json-conversion")]
    pub fn schemas_for_depth_check(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SchemasForDepthCheck<'_>, ProtocolError> {
        let Some(document_definitions) = self.document_definitions() else {
            return Ok(SchemasForDepthCheck {
                document_schemas: Cow::Borrowed(self.document_schemas()),
                schema_defs: self.schema_defs().map(Cow::Borrowed),
            });
        };
        let mut document_schemas = BTreeMap::new();
        let mut schema_defs = None;
        in_the_order_a_block_writes_back(
            document_definitions,
            self.definitions(),
            |name, definition| {
                document_schemas.insert(name.clone(), definition.to_schema(platform_version)?);
                Ok(())
            },
            |definitions| {
                schema_defs = Some(definitions.to_schema_defs(platform_version)?);
                Ok(())
            },
        )?;
        Ok(SchemasForDepthCheck {
            document_schemas: Cow::Owned(document_schemas),
            schema_defs: schema_defs.map(Cow::Owned),
        })
    }

    /// The schema the depth, `$ref` cycle and reference walk reads for a contract in format
    /// version 3 that has definitions and no document type
    /// ([`SchemaDefinitions::schema_for_depth_check_without_document_types`]), which
    /// [`Self::schemas_for_depth_check`] gives no schema for. `None` for every other contract:
    /// one in format version 0, 1 or 2, one with a document type, whose own schema carries the
    /// `$defs`, one with an empty `$defs`, which registration leaves unchecked, and one with
    /// neither a document type nor a token, which registration refuses as missing document types
    /// before it reaches the `$defs`.
    #[cfg(feature = "json-conversion")]
    pub fn definitions_schema_for_depth_check(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Value>, ProtocolError> {
        match self {
            DataContractInSerializationFormat::V3(v3)
                if v3.document_definitions.is_empty() && !v3.tokens.is_empty() =>
            {
                match &v3.definitions {
                    Some(definitions @ SchemaDefinitions::V0(entries)) if !entries.is_empty() => {
                        definitions
                            .schema_for_depth_check_without_document_types(platform_version)
                            .map(Some)
                    }
                    _ => Ok(None),
                }
            }
            _ => Ok(None),
        }
    }

    /// The first error of the depth, `$ref` cycle and reference walk registration runs on a
    /// contract in format version 3, walked from its definitions
    /// (`validate_definition_max_depth`): the walk of the schema each document type's definition
    /// writes back to, in name order, with the `$defs` the contract's definitions write back to,
    /// and for a contract of tokens alone with non-empty `$defs` the walk of the schema a first
    /// document type would be checked with. `None` where the walk accepts the contract, and for a
    /// contract in another format, whose schemas are walked as they are
    /// ([`Self::schemas_for_depth_check`]).
    ///
    /// The walk of one document type enters the contract's definitions whole. Here they are read
    /// once for all the document types, and a document type they show the walk accepts is not
    /// walked (`first_definition_max_depth_error`), so a contract does not cost the number of
    /// its document types times the size of its definitions. Following a `$ref` still costs
    /// what the maps on its way are wide. The walk still gives every refusal.
    ///
    /// A definition that does not write back is refused first, with the error a block refuses it
    /// with, in the order [`Self::schemas_for_depth_check`] and
    /// [`Self::definitions_schema_for_depth_check`] refuse it. No schema is written for that:
    /// each definition is asked whether it would write
    /// ([`DocumentTypeDefinition::ensure_writes_as_schema`],
    /// [`SchemaDefinitions::ensure_write_as_schema_defs`]).
    ///
    /// Compiled with the `json-conversion` feature, which is also what builds a contract from
    /// typed definitions, so that every build that can build one can walk it first.
    #[cfg(feature = "json-conversion")]
    pub fn first_definition_depth_error(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ConsensusError>, ProtocolError> {
        let DataContractInSerializationFormat::V3(v3) = self else {
            return Ok(None);
        };
        // The refusal of a definition that does not write back, in the order a block refuses
        // one, which is the order `schemas_for_depth_check` writes them in. Nothing is written
        in_the_order_a_block_writes_back(
            &v3.document_definitions,
            v3.definitions.as_ref(),
            |_, definition| definition.ensure_writes_as_schema(platform_version),
            |definitions| definitions.ensure_write_as_schema_defs(platform_version),
        )?;
        let definitions = v3
            .definitions
            .as_ref()
            .map(|SchemaDefinitions::V0(definitions)| definitions);
        // Each document type in turn, with the contract's definitions read once for them all
        let refusal = first_definition_max_depth_error(
            v3.document_definitions
                .values()
                .map(|DocumentTypeDefinition::V0(definition)| definition),
            definitions,
            platform_version,
        )?;
        if refusal.is_some() {
            return Ok(refusal);
        }
        // A contract with neither a document type nor a token is left to registration, which
        // refuses it as missing document types before it walks any definition
        if v3.document_definitions.is_empty()
            && !v3.tokens.is_empty()
            && definitions.is_some_and(|entries| !entries.is_empty())
        {
            // The refusal of definitions that do not write back. Nothing is written
            if let Some(definitions) = &v3.definitions {
                definitions
                    .ensure_write_as_schema_defs(platform_version)
                    .map_err(refusal_of_a_definition_that_does_not_write)?;
            }
            let result = validate_definition_max_depth(None, definitions, platform_version)?;
            return Ok(result.errors.into_iter().next());
        }
        Ok(None)
    }

    /// Refuses a contract in format version 3 whose typed definitions fail the depth, `$ref`
    /// cycle and reference walk of registration ([`Self::first_definition_depth_error`]), with
    /// the walk's error as a `ProtocolError::ConsensusError`. Any other format passes unread.
    ///
    /// For a reader about to build the contract without validation from bytes nothing
    /// vouches for yet, as proof verification does before the proof is checked against a
    /// signed root. The build without validation skips the walk, and a `$defs` graph reaching
    /// one definition along many paths expands exponentially there: the walk is what bounds
    /// it, as it does for a mempool ([`Self::first_schema_depth_error_for_mempool`]). A
    /// contract in state passed the walk when it was registered, under full validation, so
    /// this refuses nothing a node stored.
    ///
    /// The walk is compiled with the `json-conversion` feature, which is also what builds a
    /// document type from a typed definition. Without it a contract in format version 3 that
    /// declares a document type or `$defs` is refused here, as its build would refuse it. One
    /// that declares neither has nothing to walk, and passes in every build, as its build
    /// builds it in every build.
    pub fn ensure_definitions_walk_before_unvalidated_build(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        #[cfg(feature = "json-conversion")]
        {
            match self.first_definition_depth_error(platform_version)? {
                Some(error) => Err(ProtocolError::ConsensusError(Box::new(error))),
                None => Ok(()),
            }
        }
        #[cfg(not(feature = "json-conversion"))]
        {
            let _ = platform_version;
            match self {
                DataContractInSerializationFormat::V3(v3)
                    if !v3.document_definitions.is_empty() || v3.definitions.is_some() =>
                {
                    Err(ProtocolError::NotSupported(
                        "a contract in format version 3 that declares a document type or \
                         `$defs` is walked and built from its typed definitions only with the \
                         `json-conversion` feature"
                            .to_string(),
                    ))
                }
                DataContractInSerializationFormat::V0(_)
                | DataContractInSerializationFormat::V1(_)
                | DataContractInSerializationFormat::V2(_)
                | DataContractInSerializationFormat::V3(_) => Ok(()),
            }
        }
    }

    /// The first error of the schema depth, `$ref` cycle and reference check a mempool runs on
    /// the contract before it parses it, `None` where the check accepts it: whatever format the
    /// contract is in, the check a block runs on it under the rules of registration, so this
    /// refuses nothing a block accepts.
    ///
    /// A contract of schemas (format versions 0 to 2) is checked as a block checks it: each
    /// document schema, in name order, with its property type shorthands written in the long
    /// form they stand for (`DocumentType::expand_property_type_shorthands`, protocol version
    /// 14) and the base schema and the contract's `$defs` added. The check resolves every
    /// `$ref`, so a reference to a keyword only the long form writes resolves here as there.
    /// Without the rules of registration the rewrite refuses nothing: a shorthand a block
    /// refuses is left as sent. A contract of typed definitions (format version 3) is walked
    /// from them ([`Self::first_definition_depth_error`]).
    ///
    /// A contract of typed definitions is first held to the size its document types expand
    /// to, every reference to a definition written out (`max_expanded_definitions_size`,
    /// `first_expanded_definitions_size_error`), as a block holds it before anything else of
    /// the definitions. One the walk accepts is then held to the number of properties an
    /// index may list, with the refusal a block gives that index
    /// (`first_index_listing_too_many_properties`), in the order of the document types' names:
    /// the index structure of a document type is as deep as its longest index, and the parse
    /// that follows in a mempool builds it without that rule. A block may refuse such a
    /// contract for another rule first, so this is a refusal a block gives the contract, not
    /// always its first.
    ///
    /// The shared roles a config declares are first held to the limits a block judges before it
    /// compiles one (`validate_declared_roles`), whatever the format, so a mempool compiles no
    /// role a block refuses before compiling it; that check refuses nothing where no parser reads
    /// permissions.
    ///
    /// The check runs from its generation 1 only, and accepts every contract at a platform
    /// version selecting generation 0: that generation takes time exponential in a `$defs`
    /// graph reaching one definition along many paths, which is what the check is there to
    /// keep out of a mempool.
    #[cfg(feature = "validation")]
    pub fn first_schema_depth_error_for_mempool(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ConsensusError>, ProtocolError> {
        // The roles the config declares, held to the limits a block judges before it compiles
        // one: their number, names, and the depth and operand count of each expression. The
        // check is versioned on `validate_permissions`, which refuses nothing at a version whose
        // parser reads no permissions
        match validate_declared_roles(self.config(), platform_version) {
            Ok(()) => {}
            Err(ProtocolError::ConsensusError(error)) => return Ok(Some(*error)),
            Err(error) => return Err(error),
        }
        if platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .schema
            .validate_max_depth
            < 1
        {
            return Ok(None);
        }
        if let Some(document_definitions) = self.document_definitions() {
            // What the document types are built from, every reference to a definition written
            // out, before the walk, as a block holds it before it builds anything
            if let Some(error) = first_expanded_definitions_size_error(
                document_definitions,
                self.definitions(),
                self.config().roles(),
                platform_version,
            )? {
                return Ok(Some(error));
            }
            if let Some(error) = self.first_definition_depth_error(platform_version)? {
                return Ok(Some(error));
            }
            for (name, DocumentTypeDefinition::V0(definition)) in document_definitions {
                let refusal =
                    first_index_listing_too_many_properties(name, definition, platform_version)?;
                if refusal.is_some() {
                    return Ok(refusal);
                }
            }
            return Ok(None);
        }
        let carried_schema_defs = self.schema_defs();
        let expanded_schema_defs = carried_schema_defs
            .map(|defs| {
                DocumentType::expand_schema_defs_property_type_shorthands(
                    defs,
                    false,
                    platform_version,
                )
            })
            .transpose()?
            .flatten();
        let schema_defs = match expanded_schema_defs {
            Some(defs) => Some(Value::from(defs)),
            None => carried_schema_defs.map(|defs| Value::from(defs.clone())),
        };
        for schema in self.document_schemas().values() {
            let schema =
                DocumentType::expand_property_type_shorthands(schema, false, platform_version)?
                    .unwrap_or_else(|| schema.clone());
            let root_schema = DocumentType::enrich_with_base_schema(
                schema,
                schema_defs.clone(),
                platform_version,
            )?;
            let result = validate_max_depth(&root_schema, platform_version)?;
            if let Some(error) = result.errors.into_iter().next() {
                return Ok(Some(error));
            }
        }
        Ok(None)
    }

    /// The raw document schemas, to change. Refuses a contract in format version 2, the stored
    /// format: its compiled document types would no longer be those of the schemas changed, and
    /// dropping them all would read every type, the unchanged ones included, by whatever parser
    /// a later version brings. Change its format version 1
    /// ([`Self::into_schema_form`]) and store the contract again, which compiles every type at
    /// the storing version, or compile the types changed one by one. Refuses format version 3,
    /// which holds the typed definitions of its document types and no schemas: a caller that
    /// may be handed one changes [`Self::document_definitions`] instead.
    pub fn document_schemas_mut(
        &mut self,
    ) -> Result<&mut BTreeMap<DocumentName, Value>, ProtocolError> {
        match self {
            DataContractInSerializationFormat::V0(v0) => Ok(&mut v0.document_schemas),
            DataContractInSerializationFormat::V1(v1) => Ok(&mut v1.document_schemas),
            DataContractInSerializationFormat::V2(_) => Err(ProtocolError::NotSupported(
                "the schemas of a contract in the stored format are not changed in place: its \
                 compiled document types would no longer be theirs"
                    .to_string(),
            )),
            DataContractInSerializationFormat::V3(_) => Err(ProtocolError::NotSupported(
                "a contract in format version 3 holds the typed definitions of its document \
                 types, not their schemas: change its document definitions"
                    .to_string(),
            )),
        }
    }

    /// The raw `$defs`. `None` for format version 3, which holds its `$defs` as typed
    /// definitions: a caller that may be handed one reads them with [`Self::definitions`].
    pub fn schema_defs(&self) -> Option<&BTreeMap<DefinitionName, Value>> {
        match self {
            DataContractInSerializationFormat::V0(v0) => v0.schema_defs.as_ref(),
            DataContractInSerializationFormat::V1(v1) => v1.schema_defs.as_ref(),
            DataContractInSerializationFormat::V2(v2) => v2.base.schema_defs.as_ref(),
            DataContractInSerializationFormat::V3(_) => None,
        }
    }

    pub fn version(&self) -> u32 {
        match self {
            DataContractInSerializationFormat::V0(v0) => v0.version,
            DataContractInSerializationFormat::V1(v1) => v1.version,
            DataContractInSerializationFormat::V2(v2) => v2.base.version,
            DataContractInSerializationFormat::V3(v3) => v3.version,
        }
    }

    /// Returns the config for the data contract.
    pub fn config(&self) -> &DataContractConfig {
        match self {
            DataContractInSerializationFormat::V0(v0) => &v0.config,
            DataContractInSerializationFormat::V1(v1) => &v1.config,
            DataContractInSerializationFormat::V2(v2) => &v2.base.config,
            DataContractInSerializationFormat::V3(v3) => &v3.config,
        }
    }

    pub fn groups(&self) -> &BTreeMap<GroupContractPosition, Group> {
        match self {
            DataContractInSerializationFormat::V0(_) => &EMPTY_GROUPS,
            DataContractInSerializationFormat::V1(v1) => &v1.groups,
            DataContractInSerializationFormat::V2(v2) => &v2.base.groups,
            DataContractInSerializationFormat::V3(v3) => &v3.groups,
        }
    }
    pub fn tokens(&self) -> &BTreeMap<TokenContractPosition, TokenConfiguration> {
        match self {
            DataContractInSerializationFormat::V0(_) => &EMPTY_TOKENS,
            DataContractInSerializationFormat::V1(v1) => &v1.tokens,
            DataContractInSerializationFormat::V2(v2) => &v2.base.tokens,
            DataContractInSerializationFormat::V3(v3) => &v3.tokens,
        }
    }

    pub fn keywords(&self) -> &Vec<String> {
        match self {
            DataContractInSerializationFormat::V0(_) => &EMPTY_KEYWORDS,
            DataContractInSerializationFormat::V1(v1) => &v1.keywords,
            DataContractInSerializationFormat::V2(v2) => &v2.base.keywords,
            DataContractInSerializationFormat::V3(v3) => &v3.keywords,
        }
    }

    pub fn description(&self) -> &Option<String> {
        match self {
            DataContractInSerializationFormat::V0(_) => &None,
            DataContractInSerializationFormat::V1(v1) => &v1.description,
            DataContractInSerializationFormat::V2(v2) => &v2.base.description,
            DataContractInSerializationFormat::V3(v3) => &v3.description,
        }
    }

    /// Compares `self` to another `DataContractInSerializationFormat` instance
    /// and returns the first mismatching field, if any.
    ///
    /// This comparison ignores auto-generated fields and is only sensitive to
    /// significant differences in contract content. For V0 formats, any difference
    /// results in a generic mismatch. For differing format versions (V0 vs V1),
    /// a `FormatVersionMismatch` is returned.
    ///
    /// # Returns
    ///
    /// - `None` if the contracts are equal according to the relevant fields.
    /// - `Some(DataContractMismatch)` indicating the first field where they differ.
    pub fn first_mismatch(&self, other: &Self) -> Option<DataContractMismatch> {
        match (self, other) {
            (
                DataContractInSerializationFormat::V0(v0_self),
                DataContractInSerializationFormat::V0(v0_other),
            ) => {
                if v0_self != v0_other {
                    Some(DataContractMismatch::V0Mismatch)
                } else {
                    None
                }
            }
            (
                DataContractInSerializationFormat::V1(v1_self),
                DataContractInSerializationFormat::V1(v1_other),
            ) => {
                if v1_self.id != v1_other.id {
                    Some(DataContractMismatch::Id)
                } else if v1_self.config != v1_other.config {
                    Some(DataContractMismatch::Config)
                } else if v1_self.version != v1_other.version {
                    Some(DataContractMismatch::Version)
                } else if v1_self.owner_id != v1_other.owner_id {
                    Some(DataContractMismatch::OwnerId)
                } else if v1_self.schema_defs != v1_other.schema_defs {
                    Some(DataContractMismatch::SchemaDefs)
                } else if v1_self.document_schemas != v1_other.document_schemas {
                    Some(DataContractMismatch::DocumentSchemas)
                } else if v1_self.groups != v1_other.groups {
                    Some(DataContractMismatch::Groups)
                } else if v1_self.tokens != v1_other.tokens {
                    Some(DataContractMismatch::Tokens)
                } else if v1_self.keywords.len() != v1_other.keywords.len()
                    || v1_self
                        .keywords
                        .iter()
                        .zip(v1_other.keywords.iter())
                        .any(|(a, b)| a.to_lowercase() != b.to_lowercase())
                {
                    Some(DataContractMismatch::Keywords)
                } else if v1_self.description != v1_other.description {
                    Some(DataContractMismatch::Description)
                } else {
                    None
                }
            }
            (
                DataContractInSerializationFormat::V3(v3_self),
                DataContractInSerializationFormat::V3(v3_other),
            ) => {
                if v3_self.id != v3_other.id {
                    Some(DataContractMismatch::Id)
                } else if v3_self.config != v3_other.config {
                    Some(DataContractMismatch::Config)
                } else if v3_self.version != v3_other.version {
                    Some(DataContractMismatch::Version)
                } else if v3_self.owner_id != v3_other.owner_id {
                    Some(DataContractMismatch::OwnerId)
                } else if v3_self.definitions != v3_other.definitions {
                    Some(DataContractMismatch::Definitions)
                } else if v3_self.document_definitions != v3_other.document_definitions {
                    Some(DataContractMismatch::DocumentDefinitions)
                } else if v3_self.groups != v3_other.groups {
                    Some(DataContractMismatch::Groups)
                } else if v3_self.tokens != v3_other.tokens {
                    Some(DataContractMismatch::Tokens)
                } else if v3_self.keywords.len() != v3_other.keywords.len()
                    || v3_self
                        .keywords
                        .iter()
                        .zip(v3_other.keywords.iter())
                        .any(|(a, b)| a.to_lowercase() != b.to_lowercase())
                {
                    Some(DataContractMismatch::Keywords)
                } else if v3_self.description != v3_other.description {
                    Some(DataContractMismatch::Description)
                } else {
                    None
                }
            }
            _ => Some(DataContractMismatch::FormatVersionMismatch),
        }
    }

    /// `contract` in format version 3: its document types and `$defs` read from their schemas
    /// as typed definitions ([`DocumentTypeDefinition::try_from_schema`],
    /// [`SchemaDefinitions::try_from_schema_defs`]), and its other fields as format version 1
    /// takes them at `platform_version`, the config lowered to what `platform_version` admits.
    ///
    /// Refuses a config `platform_version` does not admit, and a schema that does not read as a
    /// definition with the [`ProtocolError`] of its reading
    /// (`DataContractError::InvalidContractStructure`), the document type, or `$defs`, named.
    /// That is no consensus error: this runs in clients and proof verification, never while a
    /// block executes. A transition built at a protocol version whose
    /// `contract_transition_serialization_version` is 3 carries what this writes
    /// ([`Self::try_from_data_contract_for_transition`]);
    /// `contract_serialization_version` and `contract_storage_serialization_version` never
    /// name it.
    #[cfg(feature = "json-conversion")]
    pub fn try_from_data_contract_with_definitions(
        contract: &DataContract,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        DataContractInSerializationFormatV3::try_from_data_contract(contract, platform_version)
            .map(Self::V3)
    }

    /// The contract in format version 3, its document types and `$defs` as typed definitions:
    /// the ones a contract in format version 3 holds, as they are, and for a contract of
    /// JSON schemas (format versions 0 to 2) each schema read as the definition it declares
    /// ([`DocumentTypeDefinition::try_from_schema`],
    /// [`SchemaDefinitions::try_from_schema_defs`]), with the error of the reading for a schema
    /// that does not read. No document type is built. Every other field is kept as given, with
    /// the defaults of the fields format version 0 does not hold.
    ///
    /// For a reader comparing a contract of schemas with one held as definitions, as a client
    /// verifying a proof does.
    #[cfg(feature = "json-conversion")]
    pub fn try_as_definitions(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<DataContractInSerializationFormatV3, ProtocolError> {
        if let DataContractInSerializationFormat::V3(v3) = self {
            return Ok(v3.clone());
        }
        let document_definitions = self
            .document_schemas()
            .iter()
            .map(|(name, schema)| {
                DocumentTypeDefinition::try_from_schema(schema, platform_version)
                    .map(|definition| (name.clone(), definition))
            })
            .collect::<Result<BTreeMap<_, _>, ProtocolError>>()?;
        let definitions = self
            .schema_defs()
            .map(|schema_defs| {
                SchemaDefinitions::try_from_schema_defs(schema_defs, platform_version)
            })
            .transpose()?;
        let (created_at, updated_at, created_at_block_height, updated_at_block_height) = match self
        {
            DataContractInSerializationFormat::V1(v1) => (
                v1.created_at,
                v1.updated_at,
                v1.created_at_block_height,
                v1.updated_at_block_height,
            ),
            DataContractInSerializationFormat::V2(v2) => (
                v2.base.created_at,
                v2.base.updated_at,
                v2.base.created_at_block_height,
                v2.base.updated_at_block_height,
            ),
            _ => (None, None, None, None),
        };
        let (created_at_epoch, updated_at_epoch) = match self {
            DataContractInSerializationFormat::V1(v1) => (v1.created_at_epoch, v1.updated_at_epoch),
            DataContractInSerializationFormat::V2(v2) => {
                (v2.base.created_at_epoch, v2.base.updated_at_epoch)
            }
            _ => (None, None),
        };
        Ok(DataContractInSerializationFormatV3 {
            id: self.id(),
            config: self.config().clone(),
            version: self.version(),
            owner_id: self.owner_id(),
            definitions,
            document_definitions,
            created_at,
            updated_at,
            created_at_block_height,
            updated_at_block_height,
            created_at_epoch,
            updated_at_epoch,
            groups: self.groups().clone(),
            tokens: self.tokens().clone(),
            keywords: self.keywords().clone(),
            description: self.description().clone(),
        })
    }

    /// `contract` in the format a contract create or update transition built at
    /// `platform_version` carries (`contract_transition_serialization_version`): where that is 0
    /// or 1, exactly what [`Self::try_from_platform_versioned`] gives, the format
    /// `contract_serialization_version` selects; where it is 3, format version 3
    /// ([`Self::try_from_data_contract_with_definitions`]), refusing a contract whose schemas do
    /// not read as definitions with the error of that reading.
    ///
    /// Format version 3 is written from the schemas with the `json-conversion` feature only:
    /// without it a version that selects format version 3 refuses every contract.
    ///
    /// A transition is signed, so the contract it carries must be the one given. Where the
    /// format or the config `platform_version` selects cannot hold something `contract`
    /// declares, the conversion would drop it and the owner would sign another contract: such
    /// a contract is refused, naming what would be lost ([`Self::ensure_carried_whole`]), as a
    /// moderated config is where the version cannot carry it. A contract that loses nothing
    /// converts exactly as before.
    ///
    /// A contract whose config is of a generation a network at `platform_version` does not
    /// register is refused too ([`Self::ensure_config_generation_registered`]): a node would
    /// refuse the transition once signed and sent. The config is not raised here. Its
    /// generation is a compile input, so raising it on the way out would leave the client
    /// holding another contract than the one registered: the client rebuilds the contract at
    /// `platform_version` ([`DataContract::rebuild_at`]) and builds the transition from that.
    pub fn try_from_data_contract_for_transition(
        contract: &DataContract,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        Self::ensure_config_generation_registered(contract, platform_version)?;
        match platform_version
            .dpp
            .contract_versions
            .contract_transition_serialization_version
        {
            0 | 1 => {
                Self::ensure_carried_whole(contract, platform_version)?;
                Self::try_from_platform_versioned(contract, platform_version)
            }
            #[cfg(feature = "json-conversion")]
            3 => Self::try_from_data_contract_with_definitions(contract, platform_version),
            #[cfg(not(feature = "json-conversion"))]
            3 => Err(ProtocolError::NotSupported(
                "a contract is written as typed definitions with the json-conversion feature \
                 only"
                    .to_string(),
            )),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContractInSerializationFormat::try_from_data_contract_for_transition"
                    .to_string(),
                known_versions: vec![0, 1, 3],
                received: version,
            }),
        }
    }

    /// Refuses `contract` where a network at `platform_version` registers no config of the
    /// generation its config is in (`config.min_version`), with a
    /// [`DataContractNotWholeError`] for registration naming the two generations. A contract
    /// built at protocol version 1 to 8 holds a generation 0 config, and the minimum is 1
    /// from protocol version 10; nodes refuse a create or update below it from protocol
    /// version 12 (`data_contract_create` and `data_contract_update` basic structure 1).
    ///
    /// A client's refusal of a transition a node refuses: nothing a node accepts changes.
    fn ensure_config_generation_registered(
        contract: &DataContract,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        let held = contract.config().version();
        let minimum = platform_version.dpp.contract_versions.config.min_version;
        if held < minimum {
            return Err(DataContractNotWholeError::for_registration(
                platform_version.protocol_version,
                DataContractPartNotWhole::ConfigGeneration { held, minimum },
            )
            .into());
        }
        Ok(())
    }

    /// Refuses `contract` where the format and the config a transition built at
    /// `platform_version` carries cannot hold everything it declares, with a
    /// `ProtocolError::NotSupported` naming what would be lost:
    ///
    /// * format version 0 (`contract_serialization_version` 0, protocol versions 1 to 8) has no
    ///   tokens, groups, keywords or description;
    /// * config version 0 (`config.max_version` 0, the same versions) has no
    ///   `sizedIntegerTypes`, and lowering a config to it reads every integer property as a
    ///   64-bit integer, so a contract whose config says otherwise would be another contract
    ///   ([`DataContractConfig::loses_sized_integer_types_at`], which a client's config edit
    ///   refuses too). Lowering a version 2 config to version 1 drops only the moderation
    ///   declaration, which [`DataContractConfig::ensure_admitted_by_platform_version`]
    ///   refuses already.
    ///
    /// The time fields format version 0 does not hold are not refused: a node sets them itself.
    fn ensure_carried_whole(
        contract: &DataContract,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        let contract_versions = &platform_version.dpp.contract_versions;
        let lost = |what: &str, holder: &str| {
            Err(ProtocolError::NotSupported(format!(
                "a contract transition built at protocol version {} carries {holder}, which has \
                 no {what}: the contract signed would lose its {what}",
                platform_version.protocol_version
            )))
        };
        if contract_versions
            .contract_serialization_version
            .default_current_version
            == 0
        {
            let format = "contract format version 0";
            if !contract.tokens().is_empty() {
                return lost("tokens", format);
            }
            if !contract.groups().is_empty() {
                return lost("groups", format);
            }
            if !contract.keywords().is_empty() {
                return lost("keywords", format);
            }
            if contract.description().is_some() {
                return lost("description", format);
            }
        }
        if contract
            .config()
            .loses_sized_integer_types_at(platform_version)
        {
            return Err(ProtocolError::NotSupported(format!(
                "a contract transition built at protocol version {} carries contract config \
                 version 0, which has no `sizedIntegerTypes`: the contract signed would read \
                 every integer property as a 64-bit integer",
                platform_version.protocol_version
            )));
        }
        Ok(())
    }

    /// Refuses a contract in format version 3 that `bytes`, the bytes it was decoded from, are
    /// not the bytes of: the platform bincode configuration reads an integer from a longer form
    /// than the one it writes, and a map of names from entries out of order or named twice,
    /// which the definitions a format version 3 contract holds are never read from. Every other
    /// format is passed as decoded, as it always was.
    pub(in crate::data_contract) fn ensure_one_form(
        &self,
        bytes: &[u8],
    ) -> Result<(), ProtocolError> {
        match self {
            DataContractInSerializationFormat::V3(_) => ensure_read_from_its_own_bytes(self, bytes),
            DataContractInSerializationFormat::V0(_)
            | DataContractInSerializationFormat::V1(_)
            | DataContractInSerializationFormat::V2(_) => Ok(()),
        }
    }

    /// `contract` in the format a node stores it in at `platform_version`
    /// (`contract_storage_serialization_version`): format version 0 or 1 as
    /// [`Self::try_from_platform_versioned`] gives it through protocol version 14, format
    /// version 2, the schemas with the compiled document types, at protocol version 15, and
    /// from protocol version 16 the format of the form the contract is held in.
    ///
    /// From protocol version 16 a contract held as typed definitions, one registered or updated
    /// from that version, is stored as them alone: format version 3, with no schema and no
    /// compiled document type, its config as the contract holds it. State then holds what was
    /// declared and nothing derived from it: the document types are built from the definitions
    /// when the contract is read. A contract held as JSON schemas, one read back
    /// from a contract stored before protocol version 16 or a system contract built from its
    /// JSON, is stored in format version 2 as protocol version 15 stores it, its document types
    /// compiled in the form the version selects (form 1 from 16). A contract with no
    /// document type and no `$defs` holds no schema, so it is held as definitions, none, and
    /// stored in format version 3 wherever it was read from. Nothing here reads a schema as a
    /// definition. A schema registered under earlier rules may read as
    /// none, or as a definition the typed readers do not read as the schema readers read the
    /// schema (a `$ref` to a place inside a definition), so turning the contracts stored
    /// before protocol version 16 into definitions belongs to the migration that rewrites
    /// them, held to the rules it sets, and not to whatever stores one of them again.
    pub fn try_from_data_contract_for_storage(
        contract: &DataContract,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        contract
            .config()
            .ensure_admitted_by_platform_version(platform_version)?;
        match platform_version
            .dpp
            .contract_versions
            .contract_storage_serialization_version
        {
            0 => {
                let v0_format: DataContractInSerializationFormatV0 =
                    contract.clone().into_platform_versioned(platform_version);
                Ok(v0_format.into())
            }
            1 => {
                let v1_format: DataContractInSerializationFormatV1 =
                    contract.clone().into_platform_versioned(platform_version);
                Ok(v1_format.into())
            }
            2 => Ok(DataContractInSerializationFormatV2::try_from_data_contract(
                contract,
                platform_version,
            )?
            .into()),
            3 if contract.is_held_as_definitions() => Ok(
                DataContractInSerializationFormatV3::try_from_data_contract_for_storage(
                    contract,
                    platform_version,
                )?
                .into(),
            ),
            3 => Ok(DataContractInSerializationFormatV2::try_from_data_contract(
                contract,
                platform_version,
            )?
            .into()),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContractInSerializationFormat::try_from_data_contract_for_storage"
                    .to_string(),
                known_versions: vec![0, 1, 2, 3],
                received: version,
            }),
        }
    }

    /// `contract` in the format its bytes are given to a client in at `platform_version`
    /// (`contract_client_serialization_version`): a query answered without a proof, and the
    /// bytes an SDK or a wallet keeps a contract in.
    ///
    /// Through protocol version 15 that is the format `contract_serialization_version`
    /// selects, which holds JSON schemas, for every contract
    /// ([`Self::try_from_platform_versioned`]). From protocol version 16 it is the format of
    /// the form the contract is held in: one held as typed definitions is given as them
    /// alone, format version 3, exactly as a node stores it
    /// ([`Self::try_from_data_contract_for_storage`]), so a query without a proof answers
    /// with the bytes a proof carries and no schema is written back; one held as JSON
    /// schemas is given as before. Read back, the contract is held as it was.
    pub fn try_from_data_contract_for_client(
        contract: &DataContract,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .contract_client_serialization_version
        {
            0 => Self::try_from_platform_versioned(contract, platform_version),
            1 if contract.is_held_as_definitions() => {
                contract
                    .config()
                    .ensure_admitted_by_platform_version(platform_version)?;
                Ok(
                    DataContractInSerializationFormatV3::try_from_data_contract_for_storage(
                        contract,
                        platform_version,
                    )?
                    .into(),
                )
            }
            1 => Self::try_from_platform_versioned(contract, platform_version),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContractInSerializationFormat::try_from_data_contract_for_client"
                    .to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    /// [`Self::try_from_data_contract_for_client`] of a contract the caller gives up: a
    /// contract held as JSON schemas gives them to the format, where the borrowing conversion
    /// copies the contract to take them.
    pub fn try_from_owned_data_contract_for_client(
        contract: DataContract,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .contract_client_serialization_version
        {
            1 if contract.is_held_as_definitions() => {
                Self::try_from_data_contract_for_client(&contract, platform_version)
            }
            0 | 1 => Self::try_from_platform_versioned(contract, platform_version),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method:
                    "DataContractInSerializationFormat::try_from_owned_data_contract_for_client"
                        .to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    /// The contract a node stores as this format, in the format a query without a proof
    /// answers with at `platform_version`, without parsing it
    /// (`contract_client_serialization_version`): a contract stored as typed definitions
    /// (format version 3) as it is stored, from protocol version 16, and any other, and every
    /// contract before that version, in the format that holds schemas
    /// ([`Self::try_into_carried_format`]).
    pub(in crate::data_contract) fn try_into_client_format(
        self,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        match (
            self,
            platform_version
                .dpp
                .contract_versions
                .contract_client_serialization_version,
        ) {
            (format, 0) => format.try_into_carried_format(platform_version),
            (format @ DataContractInSerializationFormat::V3(_), 1) => Ok(format),
            (format, 1) => format.try_into_carried_format(platform_version),
            (_, version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContractInSerializationFormat::try_into_client_format".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    /// The contract in the format state transitions and clients carried through protocol
    /// version 15 at `platform_version` (`contract_serialization_version`), as reading it into a
    /// [`DataContract`] without full validation and converting that contract back gives it,
    /// without parsing its document schemas: reading them builds every document type, its
    /// patterns compiled. The fields the contract structure of `platform_version` holds are
    /// kept (format version 2 its format version 1, keywords lowercased), the config lowered
    /// to what `platform_version` admits, and the document schemas and `$defs` kept as given,
    /// as a document type keeps its schema. Unlike reading it, this refuses no schema that does
    /// not parse at `platform_version`.
    ///
    /// A contract stored as definitions (format version 3) has its schemas and `$defs` written
    /// back from them ([`DataContractInSerializationFormatV3::into_schema_form`]): this format
    /// holds schemas. A query without a proof answers with it only where clients are given
    /// schemas ([`Self::try_into_client_format`]).
    pub(in crate::data_contract) fn try_into_carried_format(
        self,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let mut format_v1 = match self {
            DataContractInSerializationFormat::V0(v0) => DataContractInSerializationFormatV1 {
                id: v0.id,
                config: v0.config,
                version: v0.version,
                owner_id: v0.owner_id,
                schema_defs: v0.schema_defs,
                document_schemas: v0.document_schemas,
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
            DataContractInSerializationFormat::V1(v1) => v1,
            DataContractInSerializationFormat::V2(v2) => v2.into(),
            DataContractInSerializationFormat::V3(v3) => v3.into_schema_form(),
        };
        match platform_version
            .dpp
            .contract_versions
            .contract_structure_version
        {
            // DataContractV0 holds none of format version 1's own fields
            0 => {
                format_v1.created_at = None;
                format_v1.updated_at = None;
                format_v1.created_at_block_height = None;
                format_v1.updated_at_block_height = None;
                format_v1.created_at_epoch = None;
                format_v1.updated_at_epoch = None;
                format_v1.groups = Default::default();
                format_v1.tokens = Default::default();
                format_v1.keywords = Default::default();
                format_v1.description = None;
            }
            1 => {
                format_v1.keywords = std::mem::take(&mut format_v1.keywords)
                    .into_iter()
                    .map(|keyword| keyword.to_lowercase())
                    .collect();
            }
            version => {
                return Err(ProtocolError::UnknownVersionMismatch {
                    method: "DataContractInSerializationFormat::try_into_carried_format"
                        .to_string(),
                    known_versions: vec![0, 1],
                    received: version,
                })
            }
        }
        format_v1
            .config
            .ensure_admitted_by_platform_version(platform_version)?;
        format_v1.config = format_v1
            .config
            .config_valid_for_platform_version(platform_version);
        match platform_version
            .dpp
            .contract_versions
            .contract_serialization_version
            .default_current_version
        {
            0 => Ok(DataContractInSerializationFormatV0 {
                id: format_v1.id,
                config: format_v1.config,
                version: format_v1.version,
                owner_id: format_v1.owner_id,
                schema_defs: format_v1.schema_defs,
                document_schemas: format_v1.document_schemas,
            }
            .into()),
            1 => Ok(format_v1.into()),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContractInSerializationFormat::try_into_carried_format".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }
}

/// Writes back, once, the schema of each of `document_types` that holds a typed definition and
/// the `$defs` of `schema_defs` held as definitions, on the contract that holds them, which
/// keeps them. A contract held as definitions is given in the formats that hold schemas
/// (format versions 0 and 1) only to a client, and by a node only in answer to a query without
/// proof, which still answers in the format clients are sent: the contract a node keeps for
/// its readers then writes its schemas back for the first such query alone.
fn keep_schemas_written_back(
    document_types: &BTreeMap<DocumentName, DocumentType>,
    schema_defs: Option<&HeldSchemaDefs>,
) {
    for document_type in document_types.values() {
        if let Some(held) = document_type.as_ref().held_definition() {
            held.schema();
        }
    }
    if let Some(HeldSchemaDefs::Definitions(held)) = schema_defs {
        held.schema_defs();
    }
}

impl TryFromPlatformVersioned<DataContractV0> for DataContractInSerializationFormat {
    type Error = ProtocolError;

    fn try_from_platform_versioned(
        value: DataContractV0,
        platform_version: &PlatformVersion,
    ) -> Result<Self, Self::Error> {
        value
            .config
            .ensure_admitted_by_platform_version(platform_version)?;
        match platform_version
            .dpp
            .contract_versions
            .contract_serialization_version
            .default_current_version
        {
            0 => {
                let v0_format: DataContractInSerializationFormatV0 =
                    DataContract::V0(value).into_platform_versioned(platform_version);
                Ok(v0_format.into())
            }
            1 => {
                let v1_format: DataContractInSerializationFormatV1 =
                    DataContract::V0(value).into_platform_versioned(platform_version);
                Ok(v1_format.into())
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContract::serialize_to_default_current_version".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }
}

impl TryFromPlatformVersioned<&DataContractV0> for DataContractInSerializationFormat {
    type Error = ProtocolError;

    fn try_from_platform_versioned(
        value: &DataContractV0,
        platform_version: &PlatformVersion,
    ) -> Result<Self, Self::Error> {
        value
            .config
            .ensure_admitted_by_platform_version(platform_version)?;
        match platform_version
            .dpp
            .contract_versions
            .contract_serialization_version
            .default_current_version
        {
            0 => {
                let v0_format: DataContractInSerializationFormatV0 =
                    DataContract::V0(value.to_owned()).into_platform_versioned(platform_version);
                Ok(v0_format.into())
            }
            1 => {
                let v1_format: DataContractInSerializationFormatV1 =
                    DataContract::V0(value.to_owned()).into_platform_versioned(platform_version);
                Ok(v1_format.into())
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContract::serialize_to_default_current_version".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }
}

impl TryFromPlatformVersioned<DataContractV1> for DataContractInSerializationFormat {
    type Error = ProtocolError;

    fn try_from_platform_versioned(
        value: DataContractV1,
        platform_version: &PlatformVersion,
    ) -> Result<Self, Self::Error> {
        value
            .config
            .ensure_admitted_by_platform_version(platform_version)?;
        match platform_version
            .dpp
            .contract_versions
            .contract_serialization_version
            .default_current_version
        {
            0 => {
                let v0_format: DataContractInSerializationFormatV0 =
                    DataContract::V1(value).into_platform_versioned(platform_version);
                Ok(v0_format.into())
            }
            1 => {
                let v1_format: DataContractInSerializationFormatV1 =
                    DataContract::V1(value).into_platform_versioned(platform_version);
                Ok(v1_format.into())
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContract::serialize_to_default_current_version".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }
}

impl TryFromPlatformVersioned<&DataContractV1> for DataContractInSerializationFormat {
    type Error = ProtocolError;

    fn try_from_platform_versioned(
        value: &DataContractV1,
        platform_version: &PlatformVersion,
    ) -> Result<Self, Self::Error> {
        value
            .config
            .ensure_admitted_by_platform_version(platform_version)?;
        // A contract held as definitions is written in a format that holds schemas: they are
        // written back on the contract given, which keeps them, so that the copy converted
        // below, and every later one, takes them as they are
        keep_schemas_written_back(&value.document_types, value.schema_defs.as_ref());
        match platform_version
            .dpp
            .contract_versions
            .contract_serialization_version
            .default_current_version
        {
            0 => {
                let v0_format: DataContractInSerializationFormatV0 =
                    DataContract::V1(value.to_owned()).into_platform_versioned(platform_version);
                Ok(v0_format.into())
            }
            1 => {
                let v1_format: DataContractInSerializationFormatV1 =
                    DataContract::V1(value.to_owned()).into_platform_versioned(platform_version);
                Ok(v1_format.into())
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContract::serialize_to_default_current_version".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }
}

impl TryFromPlatformVersioned<&DataContract> for DataContractInSerializationFormat {
    type Error = ProtocolError;

    fn try_from_platform_versioned(
        value: &DataContract,
        platform_version: &PlatformVersion,
    ) -> Result<Self, Self::Error> {
        value
            .config()
            .ensure_admitted_by_platform_version(platform_version)?;
        // As for a `DataContractV1` given by reference above
        if let DataContract::V1(v1) = value {
            keep_schemas_written_back(&v1.document_types, v1.schema_defs.as_ref());
        }
        match platform_version
            .dpp
            .contract_versions
            .contract_serialization_version
            .default_current_version
        {
            0 => {
                let v0_format: DataContractInSerializationFormatV0 =
                    value.clone().into_platform_versioned(platform_version);
                Ok(v0_format.into())
            }
            1 => {
                let v1_format: DataContractInSerializationFormatV1 =
                    value.clone().into_platform_versioned(platform_version);
                Ok(v1_format.into())
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContract::serialize_to_default_current_version".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }
}

impl TryFromPlatformVersioned<DataContract> for DataContractInSerializationFormat {
    type Error = ProtocolError;

    fn try_from_platform_versioned(
        value: DataContract,
        platform_version: &PlatformVersion,
    ) -> Result<Self, Self::Error> {
        value
            .config()
            .ensure_admitted_by_platform_version(platform_version)?;
        match platform_version
            .dpp
            .contract_versions
            .contract_serialization_version
            .default_current_version
        {
            0 => {
                let v0_format: DataContractInSerializationFormatV0 =
                    value.into_platform_versioned(platform_version);
                Ok(v0_format.into())
            }
            1 => {
                let v1_format: DataContractInSerializationFormatV1 =
                    value.into_platform_versioned(platform_version);
                Ok(v1_format.into())
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContract::serialize_consume_to_default_current_version".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }
}

impl DataContract {
    pub fn try_from_platform_versioned(
        value: DataContractInSerializationFormat,
        full_validation: bool,
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .contract_structure_version
        {
            0 => DataContractV0::try_from_platform_versioned(
                value,
                full_validation,
                validation_operations,
                platform_version,
            )
            .map(|contract| contract.into()),
            1 => DataContractV1::try_from_platform_versioned(
                value,
                full_validation,
                validation_operations,
                platform_version,
            )
            .map(|contract| contract.into()),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContract::try_from_platform_versioned".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consensus::basic::BasicError;
    use crate::data_contract::accessors::v0::DataContractV0Setters;
    use crate::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
    use crate::data_contract::config::fee_shares::{ContractFeeShareAllocation, ContractFeeShares};
    use crate::data_contract::config::moderation::ContractModerationConfig;
    use crate::data_contract::config::v0::DataContractConfigV0;
    use crate::data_contract::config::v1::DataContractConfigV1;
    use crate::data_contract::group::v0::GroupV0;
    use crate::data_contract::serialized_version::v0::DataContractInSerializationFormatV0;
    use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
    use crate::serialization::PlatformSerializableWithPlatformVersion;
    use crate::state_transition::data_contract_create_transition::DataContractCreateTransition;
    use crate::tests::fixtures::get_data_contract_fixture;
    use platform_value::Identifier;
    use std::collections::BTreeMap;

    /// The transition form of the fixture contract declaring `fee_shares`, as `platform_version`
    /// writes it.
    fn carrying_fee_shares(
        fee_shares: Option<ContractFeeShares>,
        platform_version: &PlatformVersion,
    ) -> DataContractInSerializationFormat {
        let mut contract = get_data_contract_fixture(None, 0, platform_version.protocol_version)
            .data_contract_owned();
        contract.set_config(contract.config().clone().with_fee_shares(fee_shares));
        DataContractInSerializationFormat::try_from_data_contract_for_transition(
            &contract,
            platform_version,
        )
        .expect("expected the transition form")
    }

    fn fee_shares_of(shares: &[u32], total: u32) -> ContractFeeShares {
        ContractFeeShares::V0(ContractFeeSharesV0 {
            total,
            locked_until: None,
            allocations: shares
                .iter()
                .enumerate()
                .map(|(index, shares)| ContractFeeShareAllocation {
                    identity: Identifier::new([index as u8 + 1; 32]),
                    shares: *shares,
                    release: None,
                })
                .collect(),
        })
    }

    /// A contract declaring no fee shares passes the check at every protocol version, the
    /// ones that do not select fee shares included: only a declaration is judged.
    #[test]
    fn should_pass_the_fee_shares_check_for_a_contract_declaring_none() {
        for protocol_version in 9..=PlatformVersion::latest().protocol_version {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("a known protocol version");
            let result = carrying_fee_shares(None, platform_version)
                .validate_fee_shares_declaration(platform_version)
                .expect("the check has an answer");
            assert!(
                result.is_valid(),
                "protocol version {protocol_version}: {:?}",
                result.errors
            );
        }
    }

    /// A contract declaring fee shares is stored at protocol version 16 with its version 3
    /// config, the declaration written as the config writes it, and reads back from those
    /// bytes, as Drive reads its own state, with the declaration it was stored with. Protocol
    /// version 15, which holds no version 3 config, stores no such contract.
    #[test]
    fn should_store_a_contract_declaring_fee_shares_and_read_it_back() {
        use crate::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted;
        use platform_serialization::PLATFORM_BINCODE_CONFIG;

        let latest = PlatformVersion::latest();
        let fee_shares = fee_shares_of(&[600_000, 400_000], 1_000_000);
        let mut contract =
            get_data_contract_fixture(None, 0, latest.protocol_version).data_contract_owned();
        let without = contract
            .serialize_to_storage_bytes(latest)
            .expect("expected to store the contract without fee shares");
        contract.set_config(
            contract
                .config()
                .clone()
                .with_fee_shares(Some(fee_shares.clone())),
        );
        assert!(matches!(contract.config(), DataContractConfig::V3(_)));

        let stored = contract
            .serialize_to_storage_bytes(latest)
            .expect("expected to store the contract");
        let declaration =
            bincode::encode_to_vec(&fee_shares, PLATFORM_BINCODE_CONFIG).expect("encodes");
        let holds = |bytes: &[u8]| {
            bytes
                .windows(declaration.len())
                .any(|window| window == declaration.as_slice())
        };
        assert!(holds(&stored));
        assert!(!holds(&without));

        let read_back = DataContract::versioned_deserialize_trusted(&stored, false, latest)
            .expect("expected to read the stored contract");
        assert!(matches!(read_back.config(), DataContractConfig::V3(_)));
        assert_eq!(read_back.config().fee_shares(), Some(&fee_shares));
        assert_eq!(read_back.config(), contract.config());
        assert_eq!(
            read_back
                .serialize_to_storage_bytes(latest)
                .expect("expected to store the contract again"),
            stored
        );

        let version_15 = PlatformVersion::get(15).expect("a known protocol version");
        assert!(contract.serialize_to_storage_bytes(version_15).is_err());
    }

    /// A declaration is held to its rules from protocol version 16, which selects fee shares,
    /// and refused as not active by protocol version 15, which does not.
    #[test]
    fn should_hold_a_fee_shares_declaration_to_its_rules_where_fee_shares_are_selected() {
        let selected = PlatformVersion::latest();
        let valid = carrying_fee_shares(Some(fee_shares_of(&[60, 40], 100)), selected);
        let result = valid
            .validate_fee_shares_declaration(selected)
            .expect("the check has an answer");
        assert!(result.is_valid(), "{:?}", result.errors);

        let not_adding_up = carrying_fee_shares(Some(fee_shares_of(&[60, 39], 100)), selected);
        let result = not_adding_up
            .validate_fee_shares_declaration(selected)
            .expect("the check has an answer");
        assert!(
            matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::InvalidContractFeeSharesError(_)
                )]
            ),
            "{:?}",
            result.errors
        );

        let not_selecting = PlatformVersion::get(15).expect("a known protocol version");
        let result = valid
            .validate_fee_shares_declaration(not_selecting)
            .expect("the check has an answer");
        assert!(
            matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::StateTransitionNotActiveError(_)
                )]
            ),
            "{:?}",
            result.errors
        );
    }

    /// A contract of the generation `protocol_version` builds, declaring moderation.
    fn moderated_contract(protocol_version: u32) -> DataContract {
        let mut contract =
            get_data_contract_fixture(None, 0, protocol_version).data_contract_owned();
        let config = contract
            .config()
            .clone()
            .with_moderation(Some(ContractModerationConfig {
                banlist: true,
                suspensions: false,
                moderators: Default::default(),
                warnings: false,
            }));
        contract.set_config(config);
        contract
    }

    /// Every way into the serialization format for `contract`.
    fn every_conversion(
        contract: &DataContract,
        platform_version: &PlatformVersion,
    ) -> Vec<Result<DataContractInSerializationFormat, ProtocolError>> {
        let mut conversions = vec![
            DataContractInSerializationFormat::try_from_platform_versioned(
                contract.clone(),
                platform_version,
            ),
            DataContractInSerializationFormat::try_from_platform_versioned(
                contract,
                platform_version,
            ),
        ];
        match contract {
            DataContract::V0(v0) => {
                conversions.push(
                    DataContractInSerializationFormat::try_from_platform_versioned(
                        v0.clone(),
                        platform_version,
                    ),
                );
                conversions.push(
                    DataContractInSerializationFormat::try_from_platform_versioned(
                        v0,
                        platform_version,
                    ),
                );
            }
            DataContract::V1(v1) => {
                conversions.push(
                    DataContractInSerializationFormat::try_from_platform_versioned(
                        v1.clone(),
                        platform_version,
                    ),
                );
                conversions.push(
                    DataContractInSerializationFormat::try_from_platform_versioned(
                        v1,
                        platform_version,
                    ),
                );
            }
        }
        conversions
    }

    #[test]
    fn should_refuse_to_serialize_a_moderated_contract_below_protocol_version_14() {
        let latest = PlatformVersion::latest();
        let v13 = PlatformVersion::get(13).expect("protocol version 13");

        // Both contract generations, so that all six conversions are reached.
        assert!(matches!(moderated_contract(1), DataContract::V0(_)));
        assert!(matches!(moderated_contract(14), DataContract::V1(_)));
        for contract in [moderated_contract(1), moderated_contract(14)] {
            // Lowering the config would drop the declaration for good, so nothing serializes
            // the contract where the platform version cannot carry it.
            for conversion in every_conversion(&contract, v13) {
                assert!(matches!(conversion, Err(ProtocolError::NotSupported(_))));
            }
            assert!(matches!(
                contract.serialize_to_bytes_with_platform_version(v13),
                Err(ProtocolError::NotSupported(_))
            ));
            assert!(matches!(
                DataContractCreateTransition::try_from_platform_versioned(contract.clone(), v13),
                Err(ProtocolError::NotSupported(_))
            ));

            for conversion in every_conversion(&contract, latest) {
                assert!(conversion.is_ok());
            }
            assert!(contract
                .serialize_to_bytes_with_platform_version(latest)
                .is_ok());
        }
    }

    /// Helper to create a default V0 serialization format.
    fn make_v0() -> DataContractInSerializationFormatV0 {
        DataContractInSerializationFormatV0 {
            id: Identifier::default(),
            config: DataContractConfig::V0(DataContractConfigV0::default()),
            version: 1,
            owner_id: Identifier::default(),
            schema_defs: None,
            document_schemas: BTreeMap::new(),
        }
    }

    /// Helper to create a default V1 serialization format.
    fn make_v1() -> DataContractInSerializationFormatV1 {
        DataContractInSerializationFormatV1 {
            id: Identifier::default(),
            config: DataContractConfig::V1(DataContractConfigV1::default()),
            version: 1,
            owner_id: Identifier::default(),
            schema_defs: None,
            document_schemas: BTreeMap::new(),
            created_at: None,
            updated_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            created_at_epoch: None,
            updated_at_epoch: None,
            groups: BTreeMap::new(),
            tokens: BTreeMap::new(),
            keywords: vec![],
            description: None,
        }
    }

    // -----------------------------------------------------------------------
    // first_mismatch: V0-V0
    // -----------------------------------------------------------------------

    #[test]
    fn first_mismatch_v0_v0_identical_returns_none() {
        let a = DataContractInSerializationFormat::V0(make_v0());
        let b = DataContractInSerializationFormat::V0(make_v0());
        assert_eq!(a.first_mismatch(&b), None);
    }

    #[test]
    fn first_mismatch_v0_v0_different_id() {
        let mut v0_b = make_v0();
        v0_b.id = Identifier::from([1u8; 32]);
        let a = DataContractInSerializationFormat::V0(make_v0());
        let b = DataContractInSerializationFormat::V0(v0_b);
        assert_eq!(a.first_mismatch(&b), Some(DataContractMismatch::V0Mismatch));
    }

    #[test]
    fn first_mismatch_v0_v0_different_config() {
        let mut v0_b = make_v0();
        let mut cfg = DataContractConfigV0::default();
        cfg.readonly = !cfg.readonly;
        v0_b.config = DataContractConfig::V0(cfg);
        let a = DataContractInSerializationFormat::V0(make_v0());
        let b = DataContractInSerializationFormat::V0(v0_b);
        assert_eq!(a.first_mismatch(&b), Some(DataContractMismatch::V0Mismatch));
    }

    #[test]
    fn first_mismatch_v0_v0_different_version() {
        let mut v0_b = make_v0();
        v0_b.version = 99;
        let a = DataContractInSerializationFormat::V0(make_v0());
        let b = DataContractInSerializationFormat::V0(v0_b);
        assert_eq!(a.first_mismatch(&b), Some(DataContractMismatch::V0Mismatch));
    }

    #[test]
    fn first_mismatch_v0_v0_different_owner_id() {
        let mut v0_b = make_v0();
        v0_b.owner_id = Identifier::from([2u8; 32]);
        let a = DataContractInSerializationFormat::V0(make_v0());
        let b = DataContractInSerializationFormat::V0(v0_b);
        assert_eq!(a.first_mismatch(&b), Some(DataContractMismatch::V0Mismatch));
    }

    #[test]
    fn first_mismatch_v0_v0_different_document_schemas() {
        let mut v0_b = make_v0();
        v0_b.document_schemas
            .insert("doc".to_string(), Value::Bool(true));
        let a = DataContractInSerializationFormat::V0(make_v0());
        let b = DataContractInSerializationFormat::V0(v0_b);
        assert_eq!(a.first_mismatch(&b), Some(DataContractMismatch::V0Mismatch));
    }

    // -----------------------------------------------------------------------
    // first_mismatch: format mismatch (V0 vs V1)
    // -----------------------------------------------------------------------

    #[test]
    fn first_mismatch_v0_v1_returns_format_version_mismatch() {
        let a = DataContractInSerializationFormat::V0(make_v0());
        let b = DataContractInSerializationFormat::V1(make_v1());
        assert_eq!(
            a.first_mismatch(&b),
            Some(DataContractMismatch::FormatVersionMismatch)
        );
    }

    #[test]
    fn first_mismatch_v1_v0_returns_format_version_mismatch() {
        let a = DataContractInSerializationFormat::V1(make_v1());
        let b = DataContractInSerializationFormat::V0(make_v0());
        assert_eq!(
            a.first_mismatch(&b),
            Some(DataContractMismatch::FormatVersionMismatch)
        );
    }

    // -----------------------------------------------------------------------
    // first_mismatch: V1-V1 identical
    // -----------------------------------------------------------------------

    #[test]
    fn first_mismatch_v1_v1_identical_returns_none() {
        let a = DataContractInSerializationFormat::V1(make_v1());
        let b = DataContractInSerializationFormat::V1(make_v1());
        assert_eq!(a.first_mismatch(&b), None);
    }

    // -----------------------------------------------------------------------
    // first_mismatch: V1-V1 field-by-field mismatches
    // -----------------------------------------------------------------------

    #[test]
    fn first_mismatch_v1_v1_different_id() {
        let mut v1_b = make_v1();
        v1_b.id = Identifier::from([1u8; 32]);
        let a = DataContractInSerializationFormat::V1(make_v1());
        let b = DataContractInSerializationFormat::V1(v1_b);
        assert_eq!(a.first_mismatch(&b), Some(DataContractMismatch::Id));
    }

    #[test]
    fn first_mismatch_v1_v1_different_config() {
        let mut v1_b = make_v1();
        let mut cfg = DataContractConfigV1::default();
        cfg.readonly = !cfg.readonly;
        v1_b.config = DataContractConfig::V1(cfg);
        let a = DataContractInSerializationFormat::V1(make_v1());
        let b = DataContractInSerializationFormat::V1(v1_b);
        assert_eq!(a.first_mismatch(&b), Some(DataContractMismatch::Config));
    }

    #[test]
    fn first_mismatch_v1_v1_different_version() {
        let mut v1_b = make_v1();
        v1_b.version = 42;
        let a = DataContractInSerializationFormat::V1(make_v1());
        let b = DataContractInSerializationFormat::V1(v1_b);
        assert_eq!(a.first_mismatch(&b), Some(DataContractMismatch::Version));
    }

    #[test]
    fn first_mismatch_v1_v1_different_owner_id() {
        let mut v1_b = make_v1();
        v1_b.owner_id = Identifier::from([3u8; 32]);
        let a = DataContractInSerializationFormat::V1(make_v1());
        let b = DataContractInSerializationFormat::V1(v1_b);
        assert_eq!(a.first_mismatch(&b), Some(DataContractMismatch::OwnerId));
    }

    #[test]
    fn first_mismatch_v1_v1_different_schema_defs() {
        let mut v1_b = make_v1();
        let mut defs = BTreeMap::new();
        defs.insert("someDef".to_string(), Value::Bool(true));
        v1_b.schema_defs = Some(defs);
        let a = DataContractInSerializationFormat::V1(make_v1());
        let b = DataContractInSerializationFormat::V1(v1_b);
        assert_eq!(a.first_mismatch(&b), Some(DataContractMismatch::SchemaDefs));
    }

    #[test]
    fn first_mismatch_v1_v1_different_document_schemas() {
        let mut v1_b = make_v1();
        v1_b.document_schemas
            .insert("doc".to_string(), Value::U64(1));
        let a = DataContractInSerializationFormat::V1(make_v1());
        let b = DataContractInSerializationFormat::V1(v1_b);
        assert_eq!(
            a.first_mismatch(&b),
            Some(DataContractMismatch::DocumentSchemas)
        );
    }

    #[test]
    fn first_mismatch_v1_v1_different_groups() {
        let mut v1_b = make_v1();
        v1_b.groups.insert(
            0,
            Group::V0(GroupV0 {
                members: Default::default(),
                required_power: 1,
            }),
        );
        let a = DataContractInSerializationFormat::V1(make_v1());
        let b = DataContractInSerializationFormat::V1(v1_b);
        assert_eq!(a.first_mismatch(&b), Some(DataContractMismatch::Groups));
    }

    #[test]
    fn first_mismatch_v1_v1_different_tokens() {
        let mut v1_b = make_v1();
        v1_b.tokens.insert(
            0,
            TokenConfiguration::V0(
                crate::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0::default_most_restrictive(),
            ),
        );
        let a = DataContractInSerializationFormat::V1(make_v1());
        let b = DataContractInSerializationFormat::V1(v1_b);
        assert_eq!(a.first_mismatch(&b), Some(DataContractMismatch::Tokens));
    }

    #[test]
    fn first_mismatch_v1_v1_different_keywords() {
        let mut v1_b = make_v1();
        v1_b.keywords = vec!["test".to_string()];
        let a = DataContractInSerializationFormat::V1(make_v1());
        let b = DataContractInSerializationFormat::V1(v1_b);
        assert_eq!(a.first_mismatch(&b), Some(DataContractMismatch::Keywords));
    }

    #[test]
    fn first_mismatch_v1_v1_keywords_case_insensitive_match() {
        let mut v1_a = make_v1();
        v1_a.keywords = vec!["Test".to_string()];
        let mut v1_b = make_v1();
        v1_b.keywords = vec!["test".to_string()];
        let a = DataContractInSerializationFormat::V1(v1_a);
        let b = DataContractInSerializationFormat::V1(v1_b);
        // The comparison uses to_lowercase, so "Test" and "test" should match
        assert_eq!(a.first_mismatch(&b), None);
    }

    #[test]
    fn first_mismatch_v1_v1_keywords_different_length() {
        let mut v1_a = make_v1();
        v1_a.keywords = vec!["a".to_string()];
        let mut v1_b = make_v1();
        v1_b.keywords = vec!["a".to_string(), "b".to_string()];
        let a = DataContractInSerializationFormat::V1(v1_a);
        let b = DataContractInSerializationFormat::V1(v1_b);
        assert_eq!(a.first_mismatch(&b), Some(DataContractMismatch::Keywords));
    }

    #[test]
    fn first_mismatch_v1_v1_different_description() {
        let mut v1_b = make_v1();
        v1_b.description = Some("a description".to_string());
        let a = DataContractInSerializationFormat::V1(make_v1());
        let b = DataContractInSerializationFormat::V1(v1_b);
        assert_eq!(
            a.first_mismatch(&b),
            Some(DataContractMismatch::Description)
        );
    }

    // -----------------------------------------------------------------------
    // first_mismatch: priority ordering in V1 (id detected before config, etc.)
    // -----------------------------------------------------------------------

    #[test]
    fn first_mismatch_v1_v1_id_takes_priority_over_config() {
        let mut v1_b = make_v1();
        v1_b.id = Identifier::from([5u8; 32]);
        let mut cfg = DataContractConfigV1::default();
        cfg.readonly = !cfg.readonly;
        v1_b.config = DataContractConfig::V1(cfg);
        let a = DataContractInSerializationFormat::V1(make_v1());
        let b = DataContractInSerializationFormat::V1(v1_b);
        // Id is checked before config
        assert_eq!(a.first_mismatch(&b), Some(DataContractMismatch::Id));
    }

    // -----------------------------------------------------------------------
    // DataContractMismatch Display
    // -----------------------------------------------------------------------

    #[test]
    fn data_contract_mismatch_display() {
        assert_eq!(format!("{}", DataContractMismatch::Id), "ID fields differ");
        assert_eq!(
            format!("{}", DataContractMismatch::FormatVersionMismatch),
            "Serialization format versions differ (e.g., V0 vs V1)"
        );
        assert_eq!(
            format!("{}", DataContractMismatch::V0Mismatch),
            "V0 versions differ"
        );
        assert_eq!(format!("{}", DataContractMismatch::Tokens), "Tokens differ");
        assert_eq!(
            format!("{}", DataContractMismatch::Keywords),
            "Keywords differ"
        );
        assert_eq!(
            format!("{}", DataContractMismatch::Description),
            "Description fields differ"
        );
    }

    // -----------------------------------------------------------------------
    // Accessor methods
    // -----------------------------------------------------------------------

    #[test]
    fn accessor_id_v0() {
        let v0 = make_v0();
        let expected_id = v0.id;
        let format = DataContractInSerializationFormat::V0(v0);
        assert_eq!(format.id(), expected_id);
    }

    #[test]
    fn accessor_id_v1() {
        let v1 = make_v1();
        let expected_id = v1.id;
        let format = DataContractInSerializationFormat::V1(v1);
        assert_eq!(format.id(), expected_id);
    }

    #[test]
    fn accessor_owner_id_v0() {
        let mut v0 = make_v0();
        v0.owner_id = Identifier::from([7u8; 32]);
        let expected = v0.owner_id;
        let format = DataContractInSerializationFormat::V0(v0);
        assert_eq!(format.owner_id(), expected);
    }

    #[test]
    fn accessor_version_v0() {
        let mut v0 = make_v0();
        v0.version = 10;
        let format = DataContractInSerializationFormat::V0(v0);
        assert_eq!(format.version(), 10);
    }

    #[test]
    fn accessor_version_v1() {
        let mut v1 = make_v1();
        v1.version = 20;
        let format = DataContractInSerializationFormat::V1(v1);
        assert_eq!(format.version(), 20);
    }

    #[test]
    fn accessor_groups_v0_returns_empty() {
        let format = DataContractInSerializationFormat::V0(make_v0());
        assert!(format.groups().is_empty());
    }

    #[test]
    fn accessor_tokens_v0_returns_empty() {
        let format = DataContractInSerializationFormat::V0(make_v0());
        assert!(format.tokens().is_empty());
    }

    #[test]
    fn accessor_keywords_v0_returns_empty() {
        let format = DataContractInSerializationFormat::V0(make_v0());
        assert!(format.keywords().is_empty());
    }

    #[test]
    fn accessor_description_v0_returns_none() {
        let format = DataContractInSerializationFormat::V0(make_v0());
        assert_eq!(format.description(), &None);
    }

    #[test]
    fn accessor_keywords_v1() {
        let mut v1 = make_v1();
        v1.keywords = vec!["hello".to_string()];
        let format = DataContractInSerializationFormat::V1(v1);
        assert_eq!(format.keywords(), &vec!["hello".to_string()]);
    }

    #[test]
    fn accessor_description_v1_some() {
        let mut v1 = make_v1();
        v1.description = Some("desc".to_string());
        let format = DataContractInSerializationFormat::V1(v1);
        assert_eq!(format.description(), &Some("desc".to_string()));
    }

    #[test]
    fn accessor_document_schemas_v0() {
        let mut v0 = make_v0();
        v0.document_schemas
            .insert("note".to_string(), Value::Bool(true));
        let format = DataContractInSerializationFormat::V0(v0);
        assert_eq!(format.document_schemas().len(), 1);
        assert!(format.document_schemas().contains_key("note"));
    }

    #[test]
    fn accessor_schema_defs_v0_none() {
        let format = DataContractInSerializationFormat::V0(make_v0());
        assert!(format.schema_defs().is_none());
    }

    #[test]
    fn accessor_schema_defs_v1_some() {
        let mut v1 = make_v1();
        let mut defs = BTreeMap::new();
        defs.insert("def1".to_string(), Value::Null);
        v1.schema_defs = Some(defs);
        let format = DataContractInSerializationFormat::V1(v1);
        assert!(format.schema_defs().is_some());
        assert!(format.schema_defs().unwrap().contains_key("def1"));
    }

    // -----------------------------------------------------------------------
    // TryFromPlatformVersioned: DataContractV0 -> DataContractInSerializationFormat
    // -----------------------------------------------------------------------

    #[test]
    fn try_from_platform_versioned_data_contract_v0_version_0() {
        let platform_version = PlatformVersion::first();
        // V1 contract versions use default_current_version: 0
        let v0 = DataContractV0 {
            id: Identifier::from([10u8; 32]),
            config: DataContractConfig::V0(DataContractConfigV0::default()),
            version: 1,
            owner_id: Identifier::from([20u8; 32]),
            schema_defs: None,
            document_types: BTreeMap::new(),
            metadata: None,
        };
        let result = DataContractInSerializationFormat::try_from_platform_versioned(
            v0.clone(),
            platform_version,
        );
        assert!(result.is_ok());
        let format = result.unwrap();
        assert!(matches!(format, DataContractInSerializationFormat::V0(_)));
        assert_eq!(format.id(), Identifier::from([10u8; 32]));
        assert_eq!(format.owner_id(), Identifier::from([20u8; 32]));
    }

    #[test]
    fn try_from_platform_versioned_data_contract_v0_ref_version_0() {
        let platform_version = PlatformVersion::first();
        let v0 = DataContractV0 {
            id: Identifier::from([11u8; 32]),
            config: DataContractConfig::V0(DataContractConfigV0::default()),
            version: 2,
            owner_id: Identifier::from([22u8; 32]),
            schema_defs: None,
            document_types: BTreeMap::new(),
            metadata: None,
        };
        let result =
            DataContractInSerializationFormat::try_from_platform_versioned(&v0, platform_version);
        assert!(result.is_ok());
        let format = result.unwrap();
        assert!(matches!(format, DataContractInSerializationFormat::V0(_)));
        assert_eq!(format.version(), 2);
    }

    #[test]
    fn try_from_platform_versioned_data_contract_v0_version_1() {
        let platform_version = PlatformVersion::latest();
        // Latest uses default_current_version: 1
        let v0 = DataContractV0 {
            id: Identifier::from([10u8; 32]),
            config: DataContractConfig::V0(DataContractConfigV0::default()),
            version: 1,
            owner_id: Identifier::from([20u8; 32]),
            schema_defs: None,
            document_types: BTreeMap::new(),
            metadata: None,
        };
        let result = DataContractInSerializationFormat::try_from_platform_versioned(
            v0.clone(),
            platform_version,
        );
        assert!(result.is_ok());
        let format = result.unwrap();
        assert!(matches!(format, DataContractInSerializationFormat::V1(_)));
    }

    // -----------------------------------------------------------------------
    // TryFromPlatformVersioned: DataContractV1 -> DataContractInSerializationFormat
    // -----------------------------------------------------------------------

    #[test]
    fn try_from_platform_versioned_data_contract_v1_version_0() {
        let platform_version = PlatformVersion::first();
        let v1 = DataContractV1 {
            id: Identifier::from([10u8; 32]),
            config: DataContractConfig::V0(DataContractConfigV0::default()),
            version: 1,
            owner_id: Identifier::from([20u8; 32]),
            schema_defs: None,
            document_types: BTreeMap::new(),
            created_at: None,
            updated_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            created_at_epoch: None,
            updated_at_epoch: None,
            groups: BTreeMap::new(),
            tokens: BTreeMap::new(),
            keywords: vec![],
            description: None,
        };
        let result = DataContractInSerializationFormat::try_from_platform_versioned(
            v1.clone(),
            platform_version,
        );
        assert!(result.is_ok());
        let format = result.unwrap();
        assert!(matches!(format, DataContractInSerializationFormat::V0(_)));
    }

    #[test]
    fn try_from_platform_versioned_data_contract_v1_version_1() {
        let platform_version = PlatformVersion::latest();
        let v1 = DataContractV1 {
            id: Identifier::from([10u8; 32]),
            config: DataContractConfig::V1(DataContractConfigV1::default()),
            version: 1,
            owner_id: Identifier::from([20u8; 32]),
            schema_defs: None,
            document_types: BTreeMap::new(),
            created_at: None,
            updated_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            created_at_epoch: None,
            updated_at_epoch: None,
            groups: BTreeMap::new(),
            tokens: BTreeMap::new(),
            keywords: vec![],
            description: None,
        };
        let result = DataContractInSerializationFormat::try_from_platform_versioned(
            v1.clone(),
            platform_version,
        );
        assert!(result.is_ok());
        let format = result.unwrap();
        assert!(matches!(format, DataContractInSerializationFormat::V1(_)));
    }

    #[test]
    fn try_from_platform_versioned_data_contract_v1_ref_version_1() {
        let platform_version = PlatformVersion::latest();
        let v1 = DataContractV1 {
            id: Identifier::from([10u8; 32]),
            config: DataContractConfig::V1(DataContractConfigV1::default()),
            version: 3,
            owner_id: Identifier::from([20u8; 32]),
            schema_defs: None,
            document_types: BTreeMap::new(),
            created_at: None,
            updated_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            created_at_epoch: None,
            updated_at_epoch: None,
            groups: BTreeMap::new(),
            tokens: BTreeMap::new(),
            keywords: vec![],
            description: None,
        };
        let result =
            DataContractInSerializationFormat::try_from_platform_versioned(&v1, platform_version);
        assert!(result.is_ok());
        let format = result.unwrap();
        assert!(matches!(format, DataContractInSerializationFormat::V1(_)));
        assert_eq!(format.version(), 3);
    }

    // -----------------------------------------------------------------------
    // TryFromPlatformVersioned: DataContract -> DataContractInSerializationFormat
    // -----------------------------------------------------------------------

    #[test]
    fn try_from_platform_versioned_data_contract_ref_version_0() {
        let platform_version = PlatformVersion::first();
        let contract = DataContract::V0(DataContractV0 {
            id: Identifier::from([10u8; 32]),
            config: DataContractConfig::V0(DataContractConfigV0::default()),
            version: 1,
            owner_id: Identifier::from([20u8; 32]),
            schema_defs: None,
            document_types: BTreeMap::new(),
            metadata: None,
        });
        let result = DataContractInSerializationFormat::try_from_platform_versioned(
            &contract,
            platform_version,
        );
        assert!(result.is_ok());
        assert!(matches!(
            result.unwrap(),
            DataContractInSerializationFormat::V0(_)
        ));
    }

    #[test]
    fn try_from_platform_versioned_data_contract_owned_version_1() {
        let platform_version = PlatformVersion::latest();
        let contract = DataContract::V0(DataContractV0 {
            id: Identifier::from([10u8; 32]),
            config: DataContractConfig::V0(DataContractConfigV0::default()),
            version: 1,
            owner_id: Identifier::from([20u8; 32]),
            schema_defs: None,
            document_types: BTreeMap::new(),
            metadata: None,
        });
        let result = DataContractInSerializationFormat::try_from_platform_versioned(
            contract,
            platform_version,
        );
        assert!(result.is_ok());
        assert!(matches!(
            result.unwrap(),
            DataContractInSerializationFormat::V1(_)
        ));
    }

    // -----------------------------------------------------------------------
    // Verify serialization version routing
    // -----------------------------------------------------------------------

    #[test]
    fn first_platform_version_uses_serialization_version_0() {
        let pv = PlatformVersion::first();
        assert_eq!(
            pv.dpp
                .contract_versions
                .contract_serialization_version
                .default_current_version,
            0
        );
    }

    #[test]
    fn latest_platform_version_uses_serialization_version_1() {
        let pv = PlatformVersion::latest();
        assert_eq!(
            pv.dpp
                .contract_versions
                .contract_serialization_version
                .default_current_version,
            1
        );
    }

    #[test]
    fn first_platform_version_uses_contract_structure_0() {
        let pv = PlatformVersion::first();
        assert_eq!(pv.dpp.contract_versions.contract_structure_version, 0);
    }

    #[test]
    fn latest_platform_version_uses_contract_structure_1() {
        let pv = PlatformVersion::latest();
        assert_eq!(pv.dpp.contract_versions.contract_structure_version, 1);
    }
}

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
mod json_convertible_tests {
    use super::*;
    use crate::data_contract::config::v0::DataContractConfigV0;
    use crate::data_contract::config::DataContractConfig;
    use crate::data_contract::serialized_version::v0::DataContractInSerializationFormatV0;
    use platform_value::Identifier;
    use std::collections::BTreeMap;

    fn fixture() -> DataContractInSerializationFormat {
        DataContractInSerializationFormat::V0(DataContractInSerializationFormatV0 {
            id: Identifier::new([0xa1; 32]),
            config: DataContractConfig::V0(DataContractConfigV0::default()),
            version: 1,
            owner_id: Identifier::new([0xb2; 32]),
            schema_defs: None,
            document_schemas: BTreeMap::new(),
        })
    }

    #[test]
    fn json_round_trip_with_full_wire_shape() {
        use crate::serialization::JsonConvertible;
        use serde_json::json;
        let original = fixture();
        let json = original.to_json().expect("to_json");
        // Tier 3 envelope-only: `DataContractInSerializationFormat` embeds a
        // versioned `DataContractConfig` and arbitrary `document_schemas` /
        // `schema_defs` Values. The full inline expansion is verified for the
        // `DataContractConfig` in its own module. We still pin the top-level
        // envelope keys + their types here so that any silent drop / rename /
        // re-keying at this layer would fail the test.
        assert_eq!(json["$formatVersion"], "0");
        assert_eq!(
            json["id"],
            json!("Bswb3UyeD1pUTaGiE6WvqwFpJZsQSEY1xhJePCDTHdvp")
        );
        assert_eq!(
            json["ownerId"],
            json!("D2ZcUbtpG5sKq7XLeB4YnpNnTGSptKCxTddoNeydzJQq")
        );
        assert_eq!(json["version"], json!(1));
        assert_eq!(json["schemaDefs"], json!(null));
        assert_eq!(json["documentSchemas"], json!({}));
        assert!(json.get("config").is_some(), "config envelope present");
        assert_eq!(json["config"]["$formatVersion"], "0");
        let recovered = DataContractInSerializationFormat::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    #[test]
    fn value_round_trip_with_full_wire_shape() {
        use crate::serialization::ValueConvertible;
        use platform_value::Value;
        let original = fixture();
        let value = original.to_object().expect("to_object");
        // Tier 3 envelope-only: see JSON test above. Keys remain `Identifier` /
        // `Map` / typed integers in non-HR mode (no base58 stringification).
        let map = match &value {
            Value::Map(m) => m,
            other => panic!("expected Value::Map, got {:?}", other),
        };
        let get = |k: &str| -> &Value {
            map.iter()
                .find(|(key, _)| matches!(key, Value::Text(t) if t == k))
                .map(|(_, v)| v)
                .unwrap_or_else(|| panic!("missing key {k}"))
        };
        assert_eq!(get("$formatVersion"), &Value::Text("0".to_string()));
        assert_eq!(get("id"), &Value::Identifier([0xa1; 32]));
        assert_eq!(get("ownerId"), &Value::Identifier([0xb2; 32]));
        assert_eq!(get("version"), &Value::U32(1));
        assert_eq!(get("schemaDefs"), &Value::Null);
        // documentSchemas: empty Map
        assert!(matches!(get("documentSchemas"), Value::Map(m) if m.is_empty()));
        // config: nested Map with its own $formatVersion="0"
        assert!(matches!(get("config"), Value::Map(_)));
        let recovered = DataContractInSerializationFormat::from_object(value).expect("from_object");
        assert_eq!(original, recovered);
    }

    #[test]
    fn json_preserves_format_version_tag() {
        use crate::serialization::JsonConvertible;
        let json = fixture().to_json().expect("to_json");
        assert_eq!(json["$formatVersion"], "0");
    }
}
