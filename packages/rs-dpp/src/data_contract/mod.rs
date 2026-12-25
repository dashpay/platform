use crate::serialization::{
    PlatformDeserializableWithBytesLenFromVersionedStructureTrusted,
    PlatformDeserializableWithBytesLenFromVersionedStructureUntrusted,
    PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted,
    PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted,
    PlatformLimitDeserializableFromVersionedStructureTrusted,
    PlatformLimitDeserializableFromVersionedStructureUntrusted,
    PlatformSerializableWithPlatformVersion,
};
use std::collections::BTreeMap;

use derive_more::From;

use bincode::config::{BigEndian, Config, Configuration, Limit, NoLimit, Varint};
use bincode::enc::write::SizeWriter;
use bincode::error::DecodeError;
use bincode::Encode;
use once_cell::sync::Lazy;

pub mod errors;
pub mod extra;

mod generate_data_contract;

#[cfg(any(feature = "state-transitions", feature = "factories"))]
pub mod created_data_contract;
pub mod document_type;

pub mod v0;
pub mod v1;

#[cfg(feature = "factories")]
pub mod factory;
#[cfg(feature = "factories")]
pub use factory::*;
#[cfg(any(
    feature = "value-conversion",
    feature = "data-contract-cbor-conversion",
    feature = "json-conversion",
    feature = "serde-conversion"
))]
pub mod conversion;
#[cfg(feature = "client")]
mod data_contract_facade;
#[cfg(feature = "client")]
pub use data_contract_facade::DataContractFacade;
mod methods;
pub mod serialized_version;
pub use methods::*;
pub mod accessors;
pub mod associated_token;
pub mod change_control_rules;
pub mod config;
pub mod group;
pub mod storage_requirements;

use crate::data_contract::serialized_version::{
    DataContractInSerializationFormat, UnauthenticatedContractError, CONTRACT_DESERIALIZATION_LIMIT,
};
use crate::util::hash::hash_double_to_vec;

use crate::version::{FeatureVersion, PlatformVersion};
use crate::ProtocolError;
use crate::ProtocolError::{PlatformDeserializationError, PlatformSerializationError};

use crate::data_contract::accessors::v0::DataContractV0Getters;
pub use crate::data_contract::associated_token::token_configuration::TokenConfiguration;
use crate::data_contract::document_type::accessors::DocumentTypeV2Getters;
use crate::data_contract::document_type::class_methods::shared_validation::SharedValidation;
use crate::data_contract::document_type::ensure_private_document_stores_within_limit;
use crate::data_contract::document_type::serialized_version::DocumentTypeInSerializationFormat;
use crate::data_contract::group::Group;
use crate::data_contract::v0::DataContractV0;
use crate::data_contract::v1::DataContractV1;
use platform_serialization::PLATFORM_BINCODE_CONFIG;
use platform_versioning::PlatformVersioned;
pub use serde_json::Value as JsonValue;

type JsonSchema = JsonValue;
type DefinitionName = String;
pub type DocumentName = String;
pub type TokenName = String;
pub type GroupContractPosition = u16;
pub type TokenContractPosition = u16;
pub type DataContractWithSerialization = (DataContract, Vec<u8>);
type PropertyPath = String;

pub const INITIAL_DATA_CONTRACT_VERSION: u32 = 1;

/// Whether this build of dpp makes the full validation of a contract at `platform_version`,
/// the rules of registration, which `full_validation: true` asks of the constructors and
/// decoders of a [`DataContract`].
///
/// It makes none without the `validation` feature. With it, it makes none at protocol
/// versions 1 to 14 unless it also has `legacy-schema-validation`: full validation there
/// holds a document type's schema to JSON Schema, which only a node builds, and asking a
/// build without it returns `ProtocolError::NotSupported`
/// ([`leaves_out_the_schema_checks_of`]). An SDK is built that way.
///
/// A caller that publishes a contract asks for full validation and takes that error. A
/// caller that loads a contract it already trusts, one it stored itself, passes this as
/// `full_validation`: the contract is checked wherever this build checks one, and loaded as
/// it is where it does not.
pub fn full_validation_is_built_in(platform_version: &PlatformVersion) -> bool {
    cfg!(feature = "validation") && !leaves_out_the_schema_checks_of(platform_version)
}

/// Whether this build refuses the full validation of a document type's schema at
/// `platform_version` as not supported: a build with `validation` and without
/// `legacy-schema-validation`, at a protocol version whose full validation holds a schema to
/// JSON Schema (`check_document_type_schema` 0, protocol versions 1 to 14).
pub(crate) fn leaves_out_the_schema_checks_of(platform_version: &PlatformVersion) -> bool {
    let holds_schemas_to_json_schema = platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .check_document_type_schema
        == 0;
    cfg!(feature = "validation")
        && !cfg!(feature = "legacy-schema-validation")
        && holds_schemas_to_json_schema
}

// Define static empty BTreeMaps and Vecs
static EMPTY_GROUPS: Lazy<BTreeMap<GroupContractPosition, Group>> = Lazy::new(BTreeMap::new);
static EMPTY_TOKENS: Lazy<BTreeMap<TokenContractPosition, TokenConfiguration>> =
    Lazy::new(BTreeMap::new);
static EMPTY_KEYWORDS: Lazy<Vec<String>> = Lazy::new(Vec::new);

/// Understanding Data Contract versioning
/// Data contract versioning is both for the code structure and for serialization.
///
/// The code structure is what is used in code to verify documents and is used in memory
/// There is generally only one code structure running at any given time, except in the case we
/// are switching protocol versions.
///
/// There can be a lot of serialization versions that are active, and serialization versions
/// should generally always be supported. This is because when we store something as version 1.
/// 10 years down the line when we unserialize this contract it will still be in version 1.
/// Deserialization of a data contract serialized in that version should be translated to the
/// current code structure version.
///
/// There are some scenarios to consider,
///
/// One such scenario is that the serialization version does not contain enough information for the
/// current code structure version.
///
/// Depending on the situation one of the following occurs:
/// - the contract structure can imply missing parts based on default behavior
/// - the contract structure can disable certain features dependant on missing information
/// - the contract might be unusable until it is updated by the owner
#[derive(Debug, Clone, PartialEq, From, PlatformVersioned)]
pub enum DataContract {
    V0(DataContractV0),
    V1(DataContractV1),
}

// Note: DataContract intentionally does NOT implement JsonConvertible / ValueConvertible.
// Round-tripping goes through the manual `Serialize` / `Deserialize` impls in
// `data_contract/conversion/serde/mod.rs`, which thread `DataContractInSerializationFormat`
// at the *currently active* `PlatformVersion` (see Critical-4 doc there).
//
// The two version-aware conversion traits are:
//   * `DataContractJsonConversionMethodsV0::from_json(value, full_validation, pv)` —
//     deserialize from JSON, running full schema validation when `full_validation` is
//     `true` (use on trust boundaries). Pass `false` to reconstruct already-trusted data
//     (e.g. storage reads) without re-validating. The canonical
//     `serde_json::from_value::<DataContract>` path also validates (it routes through
//     this with `full_validation = true`) — see the Critical-4 doc.
//   * `DataContractValueConversionMethodsV0::from_value(value, full_validation, pv)` —
//     same shape for `platform_value::Value`.
//
// For non-validating *serialization* to `platform_value::Value`, prefer
// `DataContractValueConversionMethodsV0::to_value(&dc, pv)` whenever a `PlatformVersion` is
// in hand — it selects the serialization format from the passed version. The serde-based
// alternatives (`serde_json::to_value(&dc)?` / `platform_value::to_value(&dc)?`) select the
// format from the *process-global* current platform version, which other threads may mutate
// concurrently (e.g. parallel tests building platforms at older protocol versions) — only
// use them where no explicit version is available.
// `DataContractInSerializationFormat` (the underlying serialization shape) DOES implement the
// canonical traits — see `data_contract/serialized_version/mod.rs`.

impl PlatformSerializableWithPlatformVersion for DataContract {
    type Error = ProtocolError;

    /// The contract's bytes as a client is given them at `platform_version`
    /// ([`DataContractInSerializationFormat::try_from_data_contract_for_client`]): from
    /// protocol version 16 a contract held as typed definitions as them, and read back held
    /// as them.
    ///
    /// This is the write a node answers a query with, and it lowers a contract to what
    /// `platform_version` carries without an error. A client saving a contract it holds calls
    /// [`DataContract::serialize_whole_to_bytes`] instead, which gives these bytes or refuses
    /// where they would read back as another contract.
    fn serialize_to_bytes_with_platform_version(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, ProtocolError> {
        let serialization_format =
            DataContractInSerializationFormat::try_from_data_contract_for_client(
                self,
                platform_version,
            )?;
        let config = PLATFORM_BINCODE_CONFIG;
        bincode::encode_to_vec(serialization_format, config).map_err(|e| {
            PlatformSerializationError(format!("unable to serialize DataContract: {}", e))
        })
    }

    fn serialize_consume_to_bytes_with_platform_version(
        self,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, ProtocolError> {
        let serialization_format =
            DataContractInSerializationFormat::try_from_owned_data_contract_for_client(
                self,
                platform_version,
            )?;
        let config = PLATFORM_BINCODE_CONFIG;
        bincode::encode_to_vec(serialization_format, config).map_err(|e| {
            PlatformSerializationError(format!("unable to serialize consume DataContract: {}", e))
        })
    }
}

impl DataContract {
    /// The contract's bytes as a node stores them at `platform_version`
    /// (`contract_storage_serialization_version`): through protocol version 14 the bytes
    /// [`PlatformSerializableWithPlatformVersion::serialize_to_bytes_with_platform_version`]
    /// gives; at protocol version 15 format version 2, the schemas with the compiled document
    /// types, which only state holds; from protocol version 16 the format of the form the
    /// contract is held in, format version 3, the typed definitions alone, for a contract held
    /// as definitions, and format version 2 for one held as schemas
    /// ([`DataContractInSerializationFormat::try_from_data_contract_for_storage`]). Every
    /// other serialization, of a state transition, a query response or a client, keeps
    /// `contract_serialization_version` or `contract_transition_serialization_version`.
    pub fn serialize_to_storage_bytes(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, ProtocolError> {
        let serialization_format =
            DataContractInSerializationFormat::try_from_data_contract_for_storage(
                self,
                platform_version,
            )?;
        bincode::encode_to_vec(serialization_format, no_limit_config()).map_err(|e| {
            PlatformSerializationError(format!("unable to serialize DataContract: {}", e))
        })
    }

    /// Holds every private document type of the contract to the largest entry and the most
    /// buckets a private type may declare, and the private types together to the most stores a
    /// contract's private types may hold (`max_private_document_stores_per_contract`), refusing
    /// a contract over any of them with the error registration refuses it with. A parse with
    /// full validation, from schemas or from definitions, holds the types to all three as it
    /// builds them. A parse that does not
    /// validate, as check tx's, skips them, and a fee estimate would then price stores for
    /// entries GroveDB refuses, or a store for a bucket no store key names: an internal error
    /// where a block gives a consensus one. Nothing for a contract without a private type,
    /// which is every contract before protocol version 15, and no bucket refusal for a type of
    /// one bucket, which every private type is before protocol version 16.
    pub fn ensure_private_document_limits(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        self.document_types()
            .iter()
            .filter_map(|(name, document_type)| {
                document_type
                    .private_document()
                    .map(|private_document| (name, private_document))
            })
            .try_for_each(|(name, private_document)| {
                private_document.ensure_entry_size_within_limit(name, platform_version)?;
                private_document.ensure_buckets_within_limit(name, platform_version)
            })?;
        ensure_private_document_stores_within_limit(
            self.document_types().values(),
            platform_version,
        )
    }

    /// [`Self::serialize_to_storage_bytes`], with the two sizes the protocol holds a stored
    /// contract to, each measured once, here, for validation and for Drive
    /// ([`StoredContractBytes`]).
    ///
    /// The carried size, capped at `max_serialized_size`, is the length of the contract's
    /// bytes without compiled document types. Stored compiled (format version 2), a contract
    /// holds those bytes' fields as its base, format version 1, so they are measured rather
    /// than serialized again. Stored in any other format they are the stored bytes: those of
    /// the format `contract_serialization_version` selects through protocol version 14, and
    /// from protocol version 16 those of format version 3, the typed definitions a contract
    /// held as definitions is stored as.
    ///
    /// The compiled size, capped at `max_compiled_contract_size` where contracts are stored
    /// compiled, is the length of the contract with its compiled document types. Stored in
    /// format version 2 that is the stored bytes. Stored as its typed definitions alone
    /// (format version 3, a contract held as definitions from protocol version 16) it is the
    /// stored bytes plus the bytes its compiled document types encode to, as the map by name
    /// format version 2 holds beside its base: the types are compiled here to be measured and
    /// stored nowhere. A definition shared through `$defs` is stored once and built into every
    /// document type that refers to it, so the stored bytes alone do not bound what a contract
    /// builds to, and this size does. Compiling a document type needs the `validation`
    /// feature: without it a contract held as definitions that has a document type is
    /// refused here from protocol version 16, as storing a contract compiled is. One with no
    /// document type has none to compile, and is measured in every build.
    pub fn serialize_to_storage_bytes_with_capped_sizes(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<StoredContractBytes, ProtocolError> {
        let serialization_format =
            DataContractInSerializationFormat::try_from_data_contract_for_storage(
                self,
                platform_version,
            )?;
        let (carried_size, compiled_document_types_size) = match &serialization_format {
            // Format version 1 bytes are the format version, one byte, then the base's fields
            DataContractInSerializationFormat::V2(compiled) => {
                let mut size = SizeWriter::default();
                measure(&compiled.base, &mut size)?;
                (Some(1 + size.bytes_written), 0)
            }
            // Only `contract_storage_serialization_version` 3, protocol version 16, stores a
            // contract in this format, so no earlier version compiles anything here
            DataContractInSerializationFormat::V3(_) => {
                (None, self.compiled_document_types_size(platform_version)?)
            }
            DataContractInSerializationFormat::V0(_) | DataContractInSerializationFormat::V1(_) => {
                (None, 0)
            }
        };
        let bytes =
            bincode::encode_to_vec(serialization_format, no_limit_config()).map_err(|e| {
                PlatformSerializationError(format!("unable to serialize DataContract: {}", e))
            })?;
        Ok(StoredContractBytes {
            carried_size: carried_size.unwrap_or(bytes.len()),
            compiled_size: bytes.len() + compiled_document_types_size,
            bytes,
        })
    }

    /// The bytes the contract's document types encode to compiled, as the map by name a
    /// contract stored compiled holds beside its base: the count of the document types, then
    /// each name with its compiled type ([`DocumentTypeInSerializationFormat`]). Each type is
    /// compiled, measured and dropped, so the compiled types are never all held at once. A
    /// type held as a typed definition is compiled from it, and is not asked for the schema
    /// its definition writes back to.
    fn compiled_document_types_size(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<usize, ProtocolError> {
        let contract_definitions = self.contract_definitions();
        // A mempool parse defers building validators until this measurement.
        // Only a contract held as typed definitions has a shared map to check.
        let mut shared = self.definitions().map(SharedValidation::new);
        let document_types = self.document_types();
        let mut size = SizeWriter::default();
        measure(&(document_types.len() as u64), &mut size)?;
        for (name, document_type) in document_types {
            let compiled =
                DocumentTypeInSerializationFormat::try_from_document_type_with_shared_validation(
                    document_type.as_ref(),
                    contract_definitions,
                    shared.as_mut(),
                    platform_version,
                )?;
            measure(name, &mut size)?;
            measure(&compiled, &mut size)?;
        }
        Ok(size.bytes_written)
    }

    /// The bytes [`PlatformSerializableWithPlatformVersion::serialize_to_bytes_with_platform_version`]
    /// gives for the contract a node stored as `storage_bytes`, read as
    /// [`PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted::versioned_deserialize_trusted`]
    /// reads it without full validation, but without parsing the contract: a stored revision in
    /// schema form would build every document type, its patterns compiled, each time it is
    /// read. For a query that answers with stored contracts it does not otherwise use. From
    /// protocol version 16 a contract stored as definitions (format version 3) is given as it
    /// is stored ([`DataContractInSerializationFormat::try_into_client_format`]).
    pub fn carried_bytes_from_storage_bytes(
        storage_bytes: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, ProtocolError> {
        let (stored, _) =
            decode_serialization_format_trusted(storage_bytes, no_limit_config(), "DataContract")?;
        let carried = stored.try_into_client_format(platform_version)?;
        bincode::encode_to_vec(carried, PLATFORM_BINCODE_CONFIG).map_err(|e| {
            PlatformSerializationError(format!("unable to serialize DataContract: {}", e))
        })
    }
}

/// A contract serialized as a node stores it, with the two sizes the protocol holds a stored
/// contract to ([`DataContract::serialize_to_storage_bytes_with_capped_sizes`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredContractBytes {
    /// The bytes a node stores.
    pub bytes: Vec<u8>,
    /// The length of the contract's bytes without compiled document types, which
    /// `max_serialized_size` caps.
    pub carried_size: usize,
    /// The length of the contract with its compiled document types, which
    /// `max_compiled_contract_size` caps where contracts are stored compiled: the stored
    /// bytes, plus the bytes of the compiled document types where the contract is stored
    /// without them, as its typed definitions alone.
    pub compiled_size: usize,
}

/// Adds the bytes `value` encodes to as a node stores it to `size`, without writing them.
fn measure(value: &impl Encode, size: &mut SizeWriter) -> Result<(), ProtocolError> {
    bincode::encode_into_writer(value, size, no_limit_config())
        .map_err(|e| PlatformSerializationError(format!("unable to measure DataContract: {}", e)))
}

/// Decodes the stored serialization format with the ordinary decoder: bytes
/// this node wrote itself (Drive state, wallet storage). A contract in the stored
/// format is read back from its compiled document types.
fn decode_serialization_format_trusted<C: Config>(
    data: &[u8],
    config: C,
    what: &str,
) -> Result<(DataContractInSerializationFormat, usize), ProtocolError> {
    bincode::borrow_decode_from_slice(data, config)
        .map_err(|e| PlatformDeserializationError(format!("unable to deserialize {}: {}", what, e)))
}

/// Decodes the serialization format with the untrusted decoder: bytes from a
/// peer, a client, a proof or a host caller. The untrusted entry points never take a
/// contract in the stored format at its compiled types, which nothing vouches for
/// ([`build_untrusted`]). Proof verification reads a proof's item with the decoder of its
/// own, bounded in size and memory. A contract in format version 3 is
/// also held to the one form it encodes to
/// ([`DataContractInSerializationFormat::ensure_one_form`]).
///
/// A contract of typed definitions (format version 3) is decoded from at most
/// `max_serialized_size` bytes: a node stores one in no more, so a longer one is no node's. A
/// transition, which carries the whole contract, is decoded as a transition and not here:
/// from protocol version 16 it takes up to 112,000 bytes, and registration refuses the longer
/// contract one carries (`DataContractMaxSerializedSizeExceededError`). The bound is on
/// what the decoder is given, so a longer contract is refused before its definitions are
/// decoded or checked for their one form. Registration reads the shared definitions once
/// and checks each document type against them. Bytes that follow a contract within that
/// size are left to the caller.
fn decode_serialization_format_untrusted<C: Config>(
    data: &[u8],
    config: C,
    what: &str,
    platform_version: &PlatformVersion,
) -> Result<(DataContractInSerializationFormat, usize), ProtocolError> {
    let max_definitions_size = platform_version.dpp.contract_versions.max_serialized_size as usize;
    let names_definitions = matches!(
        bincode::decode_from_slice::<u32, _>(data, PLATFORM_BINCODE_CONFIG),
        Ok((DEFINITIONS_FORMAT_VERSION, _))
    );
    let window = match data.get(..max_definitions_size) {
        Some(window) if names_definitions => window,
        _ => data,
    };
    let (format, consumed): (DataContractInSerializationFormat, usize) =
        bincode::borrow_decode_from_slice_untrusted(window, config).map_err(|e| {
            // Only the decoder running out of a window shorter than the bytes says the
            // contract is longer than the window: any other error is the bytes' own
            let ran_out_of_the_window =
                window.len() < data.len() && matches!(e, DecodeError::UnexpectedEnd { .. });
            if ran_out_of_the_window {
                PlatformDeserializationError(format!(
                    "unable to deserialize {what}: its typed definitions do not end within \
                     the {max_definitions_size} bytes a node stores a contract in"
                ))
            } else {
                PlatformDeserializationError(format!("unable to deserialize {}: {}", what, e))
            }
        })?;
    format.ensure_one_form(window.get(..consumed).unwrap_or_default())?;
    Ok((format, consumed))
}

/// The format version of a contract of typed definitions, as its bytes start.
const DEFINITIONS_FORMAT_VERSION: u32 = 3;

/// The contract an untrusted entry point builds from `format`.
///
/// Asked for full validation, it is built under the rules of registration, a contract in the
/// stored format from its schemas with its compiled types checked against what they compile
/// to, and one of typed definitions stopped once its document types compile to more than a
/// node stores, which is no rule of registration but a check of its own after the build
/// ([`build_untrusted_under_registration_rules`]). The rules of registration are compiled
/// with the `validation` feature. A build without it reads a contract of schemas (format
/// versions 0 to 2) with the checks it has, fewer than the rules of registration, as it
/// always did. It has none for a contract of typed definitions (format version 3), which
/// it refuses as not supported: for that format full validation means the same in every
/// build, the contract is validated or it is not read.
///
/// Asked for none, nothing vouches for the bytes and no rule is applied, so the build is the
/// one for bytes nothing has authenticated
/// ([`DataContract::try_from_unauthenticated_stored_format`]): a contract in the stored
/// format is read from its schemas
/// ([`DataContractInSerializationFormat::into_schema_form`]), and one of typed definitions
/// (format version 3), which a query without a proof answers with from protocol version 16,
/// is held to what a node stores before and while its document types are built. A contract a
/// node stores builds to the contract a node reads.
///
/// A caller that holds a contract a node stored or answered with, and wants it read with
/// whatever checks its build has, reopens it ([`DataContract::reopen_untrusted`]).
fn build_untrusted(
    format: DataContractInSerializationFormat,
    full_validation: bool,
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    if full_validation {
        return build_untrusted_under_registration_rules(format, platform_version);
    }
    build_untrusted_without_validation(format, platform_version)
}

/// The contract an untrusted entry point builds from `format` under the rules of
/// registration, bounded as [`build_untrusted`] says, and with no other read to fall back
/// on: in a build without the `validation` feature a contract of typed definitions is
/// refused as not supported.
fn build_untrusted_under_registration_rules(
    format: DataContractInSerializationFormat,
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    DataContract::try_from_untrusted_format_under_registration_rules(format, platform_version)
        .map_err(untrusted_build_error)
}

/// The contract an untrusted entry point builds from `format` without validation: the build
/// for bytes nothing has authenticated, bounded as [`build_untrusted`] says.
fn build_untrusted_without_validation(
    format: DataContractInSerializationFormat,
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    DataContract::try_from_unauthenticated_stored_format(
        format.into_schema_form(),
        platform_version,
    )
    .map_err(untrusted_build_error)
}

/// The contract [`DataContract::reopen_untrusted`] builds from `format`: under the rules of
/// registration where this build has them for the format, and otherwise without validation,
/// bounded. The one format a build can lack them for is format version 3, without the
/// `validation` feature.
///
/// A contract of JSON schemas is always built under them. In a build with `validation` and
/// without `legacy-schema-validation`, at protocol versions 1 to 14, that build is refused as
/// not supported ([`leaves_out_the_schema_checks_of`]): a contract of schemas is not built
/// there without the rules of registration, which bound what it is built into.
fn reopen_untrusted_format(
    format: DataContractInSerializationFormat,
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    let has_the_rules_of_registration =
        cfg!(feature = "validation") || !matches!(format, DataContractInSerializationFormat::V3(_));
    if has_the_rules_of_registration {
        build_untrusted_under_registration_rules(format, platform_version)
    } else {
        build_untrusted_without_validation(format, platform_version)
    }
}

/// The error an untrusted entry point gives for a contract its bounded build refused.
fn untrusted_build_error(error: UnauthenticatedContractError) -> ProtocolError {
    match error {
        UnauthenticatedContractError::Build(error)
        | UnauthenticatedContractError::DefinitionsWalk(error) => error,
        error @ (UnauthenticatedContractError::IndexListsTooManyProperties { .. }
        | UnauthenticatedContractError::BuildsPastCompiledSizeCap { .. }) => {
            PlatformDeserializationError(format!("unable to deserialize DataContract: {error}"))
        }
    }
}

fn no_limit_config() -> Configuration<BigEndian, Varint, NoLimit> {
    PLATFORM_BINCODE_CONFIG
}

fn contract_limit_config() -> Configuration<BigEndian, Varint, Limit<CONTRACT_DESERIALIZATION_LIMIT>>
{
    PLATFORM_BINCODE_CONFIG.with_limit::<CONTRACT_DESERIALIZATION_LIMIT>()
}

impl PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted for DataContract {
    fn versioned_deserialize_trusted(
        data: &[u8],
        full_validation: bool,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized,
    {
        let (data_contract_in_serialization_format, _) =
            decode_serialization_format_trusted(data, no_limit_config(), "DataContract")?;
        DataContract::try_from_platform_versioned(
            data_contract_in_serialization_format,
            full_validation,
            &mut vec![],
            platform_version,
        )
    }
}

impl PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted for DataContract {
    fn versioned_deserialize_untrusted(
        data: &[u8],
        full_validation: bool,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized,
    {
        let (data_contract_in_serialization_format, _) = decode_serialization_format_untrusted(
            data,
            no_limit_config(),
            "DataContract",
            platform_version,
        )?;
        build_untrusted(
            data_contract_in_serialization_format,
            full_validation,
            platform_version,
        )
    }
}

impl PlatformDeserializableWithBytesLenFromVersionedStructureTrusted for DataContract {
    fn versioned_deserialize_with_bytes_len_trusted(
        data: &[u8],
        full_validation: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, usize), ProtocolError>
    where
        Self: Sized,
    {
        let (data_contract_in_serialization_format, len) =
            decode_serialization_format_trusted(data, no_limit_config(), "DataContract")?;
        Ok((
            DataContract::try_from_platform_versioned(
                data_contract_in_serialization_format,
                full_validation,
                &mut vec![],
                platform_version,
            )?,
            len,
        ))
    }
}

impl PlatformDeserializableWithBytesLenFromVersionedStructureUntrusted for DataContract {
    fn versioned_deserialize_with_bytes_len_untrusted(
        data: &[u8],
        full_validation: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, usize), ProtocolError>
    where
        Self: Sized,
    {
        let (data_contract_in_serialization_format, len) = decode_serialization_format_untrusted(
            data,
            no_limit_config(),
            "DataContract",
            platform_version,
        )?;
        Ok((
            build_untrusted(
                data_contract_in_serialization_format,
                full_validation,
                platform_version,
            )?,
            len,
        ))
    }
}

impl PlatformLimitDeserializableFromVersionedStructureTrusted for DataContract {
    fn versioned_limit_deserialize_trusted(
        data: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized,
    {
        let (data_contract_in_serialization_format, _) = decode_serialization_format_trusted(
            data,
            contract_limit_config(),
            "DataContract with limit",
        )?;
        // we always want to validate when we have a limit, because limit means the data isn't coming from Drive
        DataContract::try_from_platform_versioned(
            data_contract_in_serialization_format,
            true,
            &mut vec![],
            platform_version,
        )
    }
}

impl PlatformLimitDeserializableFromVersionedStructureUntrusted for DataContract {
    fn versioned_limit_deserialize_untrusted(
        data: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized,
    {
        let (data_contract_in_serialization_format, _) = decode_serialization_format_untrusted(
            data,
            contract_limit_config(),
            "DataContract with limit",
            platform_version,
        )?;
        // we always want to validate when we have a limit, because limit means the data isn't coming from Drive.
        // A build without the rules of registration refuses a contract of typed definitions
        // here, as every untrusted reader asked for full validation does
        build_untrusted_under_registration_rules(
            data_contract_in_serialization_format,
            platform_version,
        )
    }
}

impl DataContract {
    /// Reads a contract a node stored or answered with, from bytes nothing vouches for, with
    /// whatever checks this build has: reopens it.
    ///
    /// The bytes are those of a contract in state, as a client holds them: the answer of a
    /// query without a proof, the bytes a proof carried, the contract an extended document
    /// was written with. The contract was registered once, under the rules of its time. A
    /// reader that opens it again is not registering it, and wants a contract it can use,
    /// built within bounds:
    ///
    /// * in a build with the rules of registration (the `validation` feature), it is read
    ///   under them, as [`versioned_deserialize_untrusted`] asked for full validation reads
    ///   it;
    /// * in a build without them, a contract of JSON schemas (format versions 0 to 2) is read
    ///   with the checks such a build has, as that reader reads it too, and a contract of
    ///   typed definitions (format version 3), for which such a build has none, is read
    ///   without validation, held to what a node stores before and while its document types
    ///   are built, as that reader reads it when asked for no validation.
    ///
    /// So the two differ for one format in one build: a contract of typed definitions, in a
    /// build without the rules of registration. [`versioned_deserialize_untrusted`] asked
    /// for full validation refuses it there as not supported, and this reads it without
    /// validation. A contract of JSON schemas is read the same by both, in every build: in a
    /// build with `validation` and without `legacy-schema-validation`, as an SDK's is, both
    /// refuse one at protocol versions 1 to 14 as not supported. A caller that must have a
    /// contract of definitions validated asks that reader, and a caller that wants no
    /// validation of any format asks it for none.
    ///
    /// Building a contract of typed definitions takes the `json-conversion` feature: without
    /// it one that declares a document type or `$defs` is refused as not supported, here as
    /// by every reader.
    ///
    /// [`versioned_deserialize_untrusted`]: PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted::versioned_deserialize_untrusted
    pub fn reopen_untrusted(
        data: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        Self::reopen_with_bytes_len_untrusted(data, platform_version)
            .map(|(data_contract, _)| data_contract)
    }

    /// [`Self::reopen_untrusted`], for bytes that go on after the contract: the contract, and
    /// how many bytes it took.
    pub fn reopen_with_bytes_len_untrusted(
        data: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<(Self, usize), ProtocolError> {
        let (data_contract_in_serialization_format, len) = decode_serialization_format_untrusted(
            data,
            no_limit_config(),
            "DataContract",
            platform_version,
        )?;
        Ok((
            reopen_untrusted_format(data_contract_in_serialization_format, platform_version)?,
            len,
        ))
    }

    /// Whether the contract keeps the actions its seated moderation team votes on (protocol
    /// version 14): one of its document types lets the team delete its settled documents
    /// (`moderatorAbilities.deleteSettled`). Such a contract gets the team actions tree with its
    /// creation, and no update adds such a type, so this is also whether the tree exists.
    pub fn keeps_team_actions(&self) -> bool {
        self.document_types()
            .values()
            .any(|document_type| document_type.moderator_settled_deletion().is_some())
    }

    pub fn as_v0(&self) -> Option<&DataContractV0> {
        match self {
            DataContract::V0(v0) => Some(v0),
            _ => None,
        }
    }

    pub fn as_v0_mut(&mut self) -> Option<&mut DataContractV0> {
        match self {
            DataContract::V0(v0) => Some(v0),
            _ => None,
        }
    }

    pub fn into_v0(self) -> Option<DataContractV0> {
        match self {
            DataContract::V0(v0) => Some(v0),
            _ => None,
        }
    }

    pub fn as_v1(&self) -> Option<&DataContractV1> {
        match self {
            DataContract::V1(v1) => Some(v1),
            _ => None,
        }
    }

    pub fn as_v1_mut(&mut self) -> Option<&mut DataContractV1> {
        match self {
            DataContract::V1(v1) => Some(v1),
            _ => None,
        }
    }

    pub fn into_v1(self) -> Option<DataContractV1> {
        match self {
            DataContract::V1(v1) => Some(v1),
            _ => None,
        }
    }

    /// This should only ever be used in tests, as it will change
    #[cfg(test)]
    pub fn into_latest(self) -> Option<DataContractV1> {
        self.into_v1()
    }

    /// This should only ever be used in tests, as it will change
    #[cfg(test)]
    pub fn as_latest(&self) -> Option<&DataContractV1> {
        match self {
            DataContract::V1(v1) => Some(v1),
            _ => None,
        }
    }

    /// This should only ever be used in tests, as it will change
    #[cfg(test)]
    pub fn as_latest_mut(&mut self) -> Option<&mut DataContractV1> {
        match self {
            DataContract::V1(v1) => Some(v1),
            _ => None,
        }
    }

    pub fn check_version_is_active(
        protocol_version: u32,
        data_contract_system_version: FeatureVersion,
    ) -> Result<bool, ProtocolError> {
        let platform_version = PlatformVersion::get(protocol_version)?;
        Ok(platform_version
            .dpp
            .contract_versions
            .contract_structure_version
            == data_contract_system_version)
    }

    /// The double SHA-256 of the contract's bytes as a client is given them at
    /// `platform_version`
    /// ([`PlatformSerializableWithPlatformVersion::serialize_to_bytes_with_platform_version`]).
    ///
    /// It is a hash of those bytes, not an identifier of what the contract declares. From
    /// protocol version 16 the bytes are those of the form the contract is held in, so the
    /// same contract, at the same version, hashes otherwise held as typed definitions than
    /// held as JSON schemas, and a contract a node rewrote to its definitions at the
    /// activation of protocol version 16 hashes otherwise than it did before. To tell whether
    /// two contracts are the same, compare their ids and versions, or what they declare
    /// ([`Self::declares_the_same_as`]).
    ///
    /// The bytes hashed are the plain write's, lowered to what `platform_version` carries. A
    /// client hashing a contract it holds calls [`Self::hash_whole`].
    pub fn hash(&self, platform_version: &PlatformVersion) -> Result<Vec<u8>, ProtocolError> {
        Ok(hash_double_to_vec(
            self.serialize_to_bytes_with_platform_version(platform_version)?,
        ))
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "json-conversion")]
    use super::{DataContractInSerializationFormat, PLATFORM_BINCODE_CONFIG};
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::config::v0::DataContractConfigGettersV0;
    use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
    use crate::data_contract::schema::DataContractSchemaMethodsV0;
    use crate::data_contract::storage_requirements::keys_for_document_type::StorageKeyRequirements;
    use crate::data_contract::DataContract;
    use crate::serialization::{
        PlatformDeserializableWithBytesLenFromVersionedStructureTrusted,
        PlatformDeserializableWithBytesLenFromVersionedStructureUntrusted,
        PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted,
        PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted,
        PlatformLimitDeserializableFromVersionedStructureTrusted,
        PlatformLimitDeserializableFromVersionedStructureUntrusted,
        PlatformSerializableWithPlatformVersion,
    };
    use crate::system_data_contracts::load_system_data_contract;
    use crate::tests::fixtures::get_data_contract_fixture;
    use crate::tests::fixtures::{
        get_dashpay_contract_fixture, get_dashpay_contract_with_generalized_encryption_key_fixture,
    };
    use crate::version::PlatformVersion;
    use crate::ProtocolError;
    use data_contracts::SystemDataContract::Dashpay;
    use platform_value::platform_value;

    #[test]
    fn should_reopen_a_stored_index_with_a_repeated_property() {
        let version = PlatformVersion::latest();
        let mut contract =
            get_data_contract_fixture(None, 1, version.protocol_version).data_contract_owned();
        contract
            .set_document_schema(
                "item",
                platform_value!({
                    "type":"object",
                    "properties":{"a":{"type":"string","maxLength":20,"position":0}},
                    "indices":[{"name":"byA","properties":[{"a":"asc"},{"a":"asc"}],"unique":true}],
                    "additionalProperties":false
                }),
                false,
                &mut vec![],
                version,
            )
            .unwrap();
        let bytes = contract
            .serialize_to_bytes_with_platform_version(version)
            .unwrap();
        let check = |bytes: &[u8]| {
            let validated =
                DataContract::versioned_deserialize_untrusted(bytes, true, version).unwrap();
            let loaded =
                DataContract::versioned_deserialize_untrusted(bytes, false, version).unwrap();
            let (reopened, consumed) =
                DataContract::reopen_with_bytes_len_untrusted(bytes, version).unwrap();
            assert_eq!(consumed, bytes.len());
            assert_eq!(loaded, reopened);
            assert_eq!(validated, reopened);
            assert_eq!(
                reopened.document_type_for_name("item").unwrap().indexes()["byA"]
                    .repeated_property(),
                Some("a")
            );
        };
        check(&bytes);
        #[cfg(feature = "json-conversion")]
        {
            let typed = DataContractInSerializationFormat::try_from_data_contract_for_transition(
                &contract, version,
            )
            .unwrap();
            let bytes = bincode::encode_to_vec(typed, PLATFORM_BINCODE_CONFIG).unwrap();
            check(&bytes);
        }
    }

    #[test]
    fn test_contract_serialization() {
        let platform_version = PlatformVersion::latest();
        let data_contract = load_system_data_contract(Dashpay, platform_version)
            .expect("expected dashpay contract");
        let serialized = data_contract
            .serialize_to_bytes_with_platform_version(platform_version)
            .expect("expected to serialize data contract");
        // A system contract is held as its typed definitions from protocol version 16, and a
        // client is given a contract in the form it is held in: format version 3
        assert!(data_contract.is_held_as_definitions());
        assert_eq!(serialized[0], 3);
        // Giving the contract up gives the same bytes, in either form and at either side of
        // protocol version 16
        for protocol_version in [15, 16] {
            let version = PlatformVersion::get(protocol_version).expect("expected the version");
            for contract in [
                data_contract.clone(),
                data_contract.clone().into_schema_holding(),
            ] {
                assert_eq!(
                    contract
                        .clone()
                        .serialize_consume_to_bytes_with_platform_version(version)
                        .expect("expected to serialize the contract given up"),
                    contract
                        .serialize_to_bytes_with_platform_version(version)
                        .expect("expected to serialize data contract"),
                    "protocol version {protocol_version}"
                );
            }
        }

        let unserialized =
            DataContract::versioned_deserialize_untrusted(&serialized, true, platform_version)
                .expect("expected to deserialize data contract");

        assert_eq!(data_contract, unserialized);

        // Holding schemas it is given in the format that holds them, and reads back so
        let held_as_schemas = data_contract.into_schema_holding();
        let serialized = held_as_schemas
            .serialize_to_bytes_with_platform_version(platform_version)
            .expect("expected to serialize data contract");
        assert_eq!(
            serialized[0],
            platform_version
                .dpp
                .contract_versions
                .contract_serialization_version
                .default_current_version as u8
        );
        let unserialized =
            DataContract::versioned_deserialize_untrusted(&serialized, true, platform_version)
                .expect("expected to deserialize data contract");
        assert_eq!(held_as_schemas, unserialized);
    }

    /// The trusted twins run the ordinary decoder over the same serialization
    /// format, so on well-formed bytes they must agree with the untrusted
    /// entry points exactly, consumed length included.
    #[test]
    fn trusted_and_untrusted_versioned_deserialize_agree() {
        let platform_version = PlatformVersion::latest();
        let data_contract = load_system_data_contract(Dashpay, platform_version)
            .expect("expected dashpay contract");
        let serialized = data_contract
            .serialize_to_bytes_with_platform_version(platform_version)
            .expect("expected to serialize data contract");

        let trusted =
            DataContract::versioned_deserialize_trusted(&serialized, true, platform_version)
                .expect("trusted deserialize");
        let untrusted =
            DataContract::versioned_deserialize_untrusted(&serialized, true, platform_version)
                .expect("untrusted deserialize");
        assert_eq!(trusted, untrusted);
        assert_eq!(trusted, data_contract);

        let (trusted, trusted_len) = DataContract::versioned_deserialize_with_bytes_len_trusted(
            &serialized,
            true,
            platform_version,
        )
        .expect("trusted deserialize with bytes len");
        let (untrusted, untrusted_len) =
            DataContract::versioned_deserialize_with_bytes_len_untrusted(
                &serialized,
                true,
                platform_version,
            )
            .expect("untrusted deserialize with bytes len");
        assert_eq!(trusted, untrusted);
        assert_eq!(trusted_len, untrusted_len);
        assert_eq!(trusted_len, serialized.len());

        let trusted =
            DataContract::versioned_limit_deserialize_trusted(&serialized, platform_version)
                .expect("trusted limit deserialize");
        let untrusted =
            DataContract::versioned_limit_deserialize_untrusted(&serialized, platform_version)
                .expect("untrusted limit deserialize");
        assert_eq!(trusted, untrusted);
        assert_eq!(trusted, data_contract);
    }

    /// In a build with the rules of registration, reopening a contract a node answered with
    /// reads it under them, as the reader of untrusted bytes asked for full validation does:
    /// the same contract, held in the same form, and the same count of bytes where others
    /// follow. Both forms a node answers in are read.
    #[test]
    fn should_reopen_a_contract_as_the_validating_reader_reads_it() {
        let platform_version = PlatformVersion::latest();
        let held_as_definitions = load_system_data_contract(Dashpay, platform_version)
            .expect("expected dashpay contract");
        assert!(held_as_definitions.is_held_as_definitions());
        let held_as_schemas = held_as_definitions.clone().into_schema_holding();
        for (contract, format) in [(held_as_definitions, 3), (held_as_schemas, 1)] {
            let serialized = contract
                .serialize_to_bytes_with_platform_version(platform_version)
                .expect("expected to serialize data contract");
            assert_eq!(serialized[0], format);
            let validated =
                DataContract::versioned_deserialize_untrusted(&serialized, true, platform_version)
                    .expect("expected the validating reader to read the contract");
            assert_eq!(validated, contract);
            assert_eq!(
                DataContract::reopen_untrusted(&serialized, platform_version)
                    .expect("expected the contract to be reopened"),
                validated,
                "format version {format}"
            );

            let mut followed = serialized.clone();
            followed.extend_from_slice(b"what follows");
            let (reopened, consumed) =
                DataContract::reopen_with_bytes_len_untrusted(&followed, platform_version)
                    .expect("expected the contract to be reopened");
            assert_eq!(reopened, validated, "format version {format}");
            assert_eq!(consumed, serialized.len(), "format version {format}");
        }

        for input in [vec![0xFFu8; 16], vec![]] {
            assert!(matches!(
                DataContract::reopen_untrusted(&input, platform_version),
                Err(ProtocolError::PlatformDeserializationError(_))
            ));
        }
    }

    #[test]
    fn trusted_versioned_deserialize_rejects_malformed_input() {
        let platform_version = PlatformVersion::latest();
        for input in [vec![0xFFu8; 16], vec![]] {
            assert!(matches!(
                DataContract::versioned_deserialize_trusted(&input, true, platform_version),
                Err(ProtocolError::PlatformDeserializationError(_))
            ));
            assert!(matches!(
                DataContract::versioned_deserialize_with_bytes_len_trusted(
                    &input,
                    true,
                    platform_version
                ),
                Err(ProtocolError::PlatformDeserializationError(_))
            ));
            assert!(matches!(
                DataContract::versioned_limit_deserialize_trusted(&input, platform_version),
                Err(ProtocolError::PlatformDeserializationError(_))
            ));
        }
    }

    #[test]
    fn test_contract_can_have_specialized_contract_encryption_decryption_keys() {
        let data_contract =
            get_dashpay_contract_with_generalized_encryption_key_fixture(None, 0, 1)
                .data_contract_owned();
        assert_eq!(
            data_contract
                .config()
                .requires_identity_decryption_bounded_key(),
            Some(StorageKeyRequirements::Unique)
        );
        assert_eq!(
            data_contract
                .config()
                .requires_identity_encryption_bounded_key(),
            Some(StorageKeyRequirements::Unique)
        );
    }

    #[test]
    fn test_contract_document_type_can_have_specialized_contract_encryption_decryption_keys() {
        let data_contract = get_dashpay_contract_fixture(None, 0, 1).data_contract_owned();
        assert_eq!(
            data_contract
                .document_type_for_name("contactRequest")
                .expect("expected document type")
                .requires_identity_decryption_bounded_key(),
            Some(StorageKeyRequirements::MultipleReferenceToLatest)
        );
        assert_eq!(
            data_contract
                .document_type_for_name("contactRequest")
                .expect("expected document type")
                .requires_identity_encryption_bounded_key(),
            Some(StorageKeyRequirements::MultipleReferenceToLatest)
        );
    }
}

#[cfg(test)]
mod carried_bytes_tests {
    use super::*;
    use crate::data_contract::serialized_version::v0::DataContractInSerializationFormatV0;
    use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
    use crate::tests::fixtures::get_data_contract_fixture;
    use platform_value::Value;
    use platform_version::version::PLATFORM_VERSIONS;
    use std::collections::BTreeSet;

    fn fixture_contract() -> DataContract {
        get_data_contract_fixture(None, 0, PlatformVersion::latest().protocol_version)
            .data_contract_owned()
    }

    fn encode(format: DataContractInSerializationFormat) -> Vec<u8> {
        bincode::encode_to_vec(format, PLATFORM_BINCODE_CONFIG).expect("expected to encode")
    }

    /// The fixture contract in each format a node has stored a contract in: format versions 0
    /// and 1 in schema form, 1 with the fields only it holds and keywords to lowercase, 2, its
    /// schemas with the compiled document types, and 3, the typed definitions its schemas read
    /// as, alone, as the contract is stored when it is held as definitions.
    fn stored_forms() -> Vec<(&'static str, Vec<u8>)> {
        let contract = fixture_contract();
        let format_v1 = DataContractInSerializationFormatV1::from(contract.clone());
        let mut format_v1_with_its_fields = format_v1.clone();
        format_v1_with_its_fields.created_at = Some(1_700_000_000_000);
        format_v1_with_its_fields.created_at_block_height = Some(12);
        format_v1_with_its_fields.keywords = vec!["Social".to_string(), "PAY".to_string()];
        format_v1_with_its_fields.description = Some("A contract".to_string());
        let compiled = contract
            .serialize_to_storage_bytes(
                PlatformVersion::get(15).expect("expected protocol version 15"),
            )
            .expect("expected to store the contract");
        assert!(
            matches!(
                decode_serialization_format_trusted(&compiled, no_limit_config(), "DataContract")
                    .expect("expected to decode")
                    .0,
                DataContractInSerializationFormat::V2(_)
            ),
            "protocol version 15 stores contracts with their schemas, compiled"
        );
        // The fixture is built from schemas, and the latest version stores it as it is held:
        // with its schemas, in format version 2 as protocol version 15 does, its compiled
        // document types in form 1, which holds their permissions
        let compiled_in_form_1 = contract
            .serialize_to_storage_bytes(PlatformVersion::latest())
            .expect("expected to store the contract");
        assert!(
            matches!(
                decode_serialization_format_trusted(
                    &compiled_in_form_1,
                    no_limit_config(),
                    "DataContract"
                )
                .expect("expected to decode")
                .0,
                DataContractInSerializationFormat::V2(_)
            ),
            "the latest version stores a contract held as schemas with its schemas, compiled"
        );
        assert_ne!(
            compiled_in_form_1, compiled,
            "the compiled form of the latest version is not protocol version 15's"
        );
        let stored_definitions = contract
            .holding_definitions(PlatformVersion::latest())
            .expect("expected the fixture's schemas to read as definitions")
            .serialize_to_storage_bytes(PlatformVersion::latest())
            .expect("expected to store the contract");
        assert!(
            matches!(
                decode_serialization_format_trusted(
                    &stored_definitions,
                    no_limit_config(),
                    "DataContract"
                )
                .expect("expected to decode")
                .0,
                DataContractInSerializationFormat::V3(_)
            ),
            "the latest version stores a contract held as definitions as them alone"
        );
        vec![
            (
                "format version 0",
                encode(DataContractInSerializationFormatV0::from(contract).into()),
            ),
            ("format version 1", encode(format_v1.into())),
            (
                "format version 1 with its own fields",
                encode(format_v1_with_its_fields.into()),
            ),
            ("format version 2", compiled),
            ("format version 2 compiled in form 1", compiled_in_form_1),
            ("format version 3", stored_definitions),
        ]
    }

    #[test]
    fn should_carry_a_stored_contract_as_reading_and_serializing_it_does() {
        let mut compared = BTreeSet::new();
        for (form, stored) in stored_forms() {
            for platform_version in PLATFORM_VERSIONS {
                let version = platform_version.protocol_version;
                // A version that can not read the contract, or carry it, is not compared
                let Ok(contract) =
                    DataContract::versioned_deserialize_trusted(&stored, false, platform_version)
                else {
                    continue;
                };
                let Ok(expected) =
                    contract.serialize_to_bytes_with_platform_version(platform_version)
                else {
                    continue;
                };
                let carried =
                    DataContract::carried_bytes_from_storage_bytes(&stored, platform_version)
                        .unwrap_or_else(|e| panic!("{form} at protocol version {version}: {e}"));
                assert_eq!(carried, expected, "{form} at protocol version {version}");
                compared.insert((form, version));
            }
        }
        let latest = PlatformVersion::latest().protocol_version;
        let first = PlatformVersion::first().protocol_version;
        for (form, _) in stored_forms() {
            assert!(
                compared.contains(&(form, latest)),
                "{form} is compared at the latest version"
            );
            // The contract structure of protocol versions 1 to 8 holds document types built
            // from schemas, and reads no contract stored as definitions: no state of those
            // versions holds one
            if form == "format version 3" {
                assert!(
                    !compared.contains(&(form, first)),
                    "{form} is not read at the first version"
                );
                continue;
            }
            assert!(
                compared.contains(&(form, first)),
                "{form} is compared at the first version, which carries format version 0"
            );
        }
    }

    #[test]
    fn should_carry_a_stored_contract_without_parsing_its_schemas() {
        let latest = PlatformVersion::latest();
        let mut format_v1 = DataContractInSerializationFormatV1::from(fixture_contract());
        let broken = Value::Text("not a schema".to_string());
        format_v1
            .document_schemas
            .insert("broken".to_string(), broken.clone());
        let stored = encode(format_v1.into());
        assert!(
            DataContract::versioned_deserialize_trusted(&stored, false, latest).is_err(),
            "reading the contract parses its schemas"
        );

        let carried = DataContract::carried_bytes_from_storage_bytes(&stored, latest)
            .expect("expected to carry the contract without parsing it");

        let (carried, _) =
            decode_serialization_format_trusted(&carried, no_limit_config(), "DataContract")
                .expect("expected to decode");
        assert_eq!(carried.document_schemas().get("broken"), Some(&broken));
    }
}
