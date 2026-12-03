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
    DataContractInSerializationFormat, CONTRACT_DESERIALIZATION_LIMIT,
};
use crate::util::hash::hash_double_to_vec;

#[cfg(feature = "validation")]
use crate::consensus::basic::data_contract::{
    DataContractCompiledMaxSizeExceededError, DataContractMaxSerializedSizeExceededError,
};
#[cfg(feature = "validation")]
use crate::validation::operations::ProtocolValidationOperation;
#[cfg(feature = "validation")]
use crate::validation::SimpleConsensusValidationResult;
use crate::version::{FeatureVersion, PlatformVersion};
use crate::ProtocolError;
use crate::ProtocolError::{PlatformDeserializationError, PlatformSerializationError};

use crate::data_contract::accessors::v0::DataContractV0Getters;
pub use crate::data_contract::associated_token::token_configuration::TokenConfiguration;
use crate::data_contract::document_type::accessors::DocumentTypeV2Getters;
use crate::data_contract::group::Group;
use crate::data_contract::v0::DataContractV0;
use crate::data_contract::v1::DataContractV1;
use platform_serialization::PLATFORM_BINCODE_CONFIG;
use platform_version::TryIntoPlatformVersioned;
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

    fn serialize_to_bytes_with_platform_version(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, ProtocolError> {
        let serialization_format: DataContractInSerializationFormat =
            self.try_into_platform_versioned(platform_version)?;
        let config = PLATFORM_BINCODE_CONFIG;
        bincode::encode_to_vec(serialization_format, config).map_err(|e| {
            PlatformSerializationError(format!("unable to serialize DataContract: {}", e))
        })
    }

    fn serialize_consume_to_bytes_with_platform_version(
        self,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, ProtocolError> {
        let serialization_format: DataContractInSerializationFormat =
            self.try_into_platform_versioned(platform_version)?;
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
    /// gives, or format version 2, the compiled form, which only state holds. Every other
    /// serialization, of a state transition, a query response or a client, keeps
    /// `contract_serialization_version`.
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

    /// Holds the contract to the sizes a node stores a contract at, versioned on
    /// `validate_compiled_size`. Generation 0 refuses a contract a node would store compiled
    /// (`contract_storage_serialization_version` 2, from protocol version 15) whose compiled
    /// bytes are over `max_compiled_contract_size`, with a
    /// [`DataContractCompiledMaxSizeExceededError`]: compiling turns a contract into more bytes
    /// than its schemas take, and only the format transitions carry is capped by
    /// `max_serialized_size`. It refuses, compiles and records nothing where contracts are not
    /// stored compiled. Generation 1 (protocol version 16) also refuses a contract over the
    /// size Drive stores a contract at, as Drive measures it
    /// ([`Self::serialize_to_storage_bytes_with_carried_size`]), with a
    /// [`DataContractMaxSerializedSizeExceededError`]: Drive measures the contract in schema
    /// form, where a definition's keywords are bits of a mask on the wire and full strings in a
    /// schema, so a transition within its own size can carry a contract over that cap. Either
    /// records the compile and serialization it takes in `validation_operations`, charged per
    /// compiled byte.
    #[cfg(feature = "validation")]
    pub fn validate_compiled_size(
        &self,
        validation_operations: &mut impl Extend<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .methods
            .validate_compiled_size
        {
            0 => self.validate_compiled_size_v0(validation_operations, platform_version),
            1 => self.validate_stored_sizes(validation_operations, platform_version),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContract::validate_compiled_size".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    /// Generation 0 of [`Self::validate_compiled_size`], protocol versions 15 and before: the
    /// compiled size alone.
    #[cfg(feature = "validation")]
    fn validate_compiled_size_v0(
        &self,
        validation_operations: &mut impl Extend<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let stored_compiled = platform_version
            .dpp
            .contract_versions
            .contract_storage_serialization_version
            >= 2;
        let Some(max_compiled_size) = platform_version.system_limits.max_compiled_contract_size
        else {
            return Ok(SimpleConsensusValidationResult::new());
        };
        if !stored_compiled {
            return Ok(SimpleConsensusValidationResult::new());
        }
        let compiled_size = self.serialize_to_storage_bytes(platform_version)?.len() as u64;
        validation_operations.extend(std::iter::once(
            ProtocolValidationOperation::ContractCompiledSizeValidation(compiled_size),
        ));
        if compiled_size > u64::from(max_compiled_size) {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                DataContractCompiledMaxSizeExceededError::new(compiled_size, max_compiled_size)
                    .into(),
            ));
        }
        Ok(SimpleConsensusValidationResult::new())
    }

    /// Generation 1 of [`Self::validate_compiled_size`], protocol version 16: the two
    /// caps Drive holds a stored contract to, measured on the bytes Drive measures and in the
    /// order Drive checks them (`max_serialized_size` on the contract in schema form, then
    /// `max_compiled_contract_size` on the bytes stored), so validation and storage cannot
    /// disagree. One serialization serves both and is charged as the compile.
    #[cfg(feature = "validation")]
    fn validate_stored_sizes(
        &self,
        validation_operations: &mut impl Extend<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let (stored, carried_size) =
            self.serialize_to_storage_bytes_with_carried_size(platform_version)?;
        let compiled_size = stored.len() as u64;
        validation_operations.extend(std::iter::once(
            ProtocolValidationOperation::ContractCompiledSizeValidation(compiled_size),
        ));
        let max_serialized_size = platform_version.dpp.contract_versions.max_serialized_size;
        if carried_size as u64 > u64::from(max_serialized_size) {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                DataContractMaxSerializedSizeExceededError::new(
                    carried_size as u64,
                    max_serialized_size,
                )
                .into(),
            ));
        }
        let stored_compiled = platform_version
            .dpp
            .contract_versions
            .contract_storage_serialization_version
            >= 2;
        if let Some(max_compiled_size) = platform_version
            .system_limits
            .max_compiled_contract_size
            .filter(|max_compiled_size| {
                stored_compiled && compiled_size > u64::from(*max_compiled_size)
            })
        {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                DataContractCompiledMaxSizeExceededError::new(compiled_size, max_compiled_size)
                    .into(),
            ));
        }
        Ok(SimpleConsensusValidationResult::new())
    }

    /// [`Self::validate_compiled_size`] as an error: a contract over the cap refused with its
    /// [`DataContractCompiledMaxSizeExceededError`] as a `ProtocolError::ConsensusError`, as a
    /// contract parse refuses one, for the callers that turn parse errors into the
    /// transition's refusal.
    #[cfg(feature = "validation")]
    pub fn ensure_compiled_size(
        &self,
        validation_operations: &mut impl Extend<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        match self
            .validate_compiled_size(validation_operations, platform_version)?
            .errors
            .into_iter()
            .next()
        {
            Some(error) => Err(ProtocolError::ConsensusError(Box::new(error))),
            None => Ok(()),
        }
    }

    /// Holds every private document type of the contract to the largest entry a private type
    /// may declare, refusing a larger one with the error registration refuses it with.
    /// Registration parses with full validation, which holds the types to it there. A parse
    /// that does not validate, as check tx's, skips it, and a fee estimate would then price a
    /// store for entries GroveDB refuses. Nothing for a contract without a private type, which
    /// is every contract before protocol version 15.
    pub fn ensure_private_entry_sizes(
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
                private_document.ensure_entry_size_within_limit(name, platform_version)
            })
    }

    /// [`Self::serialize_to_storage_bytes`], with the length of the contract's bytes in the
    /// format state transitions carry (`contract_serialization_version`), the bytes the
    /// protocol caps. Stored compiled, a contract holds those bytes' fields as its base, so
    /// they are measured rather than serialized again; otherwise it is stored in that format.
    pub fn serialize_to_storage_bytes_with_carried_size(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<(Vec<u8>, usize), ProtocolError> {
        let serialization_format =
            DataContractInSerializationFormat::try_from_data_contract_for_storage(
                self,
                platform_version,
            )?;
        let carried_size = match &serialization_format {
            // Format version 1 bytes are the format version, one byte, then the base's fields
            DataContractInSerializationFormat::V2(compiled) => {
                let mut size = SizeWriter::default();
                bincode::encode_into_writer(&compiled.base, &mut size, no_limit_config()).map_err(
                    |e| {
                        PlatformSerializationError(format!("unable to measure DataContract: {}", e))
                    },
                )?;
                Some(1 + size.bytes_written)
            }
            _ => None,
        };
        let bytes =
            bincode::encode_to_vec(serialization_format, no_limit_config()).map_err(|e| {
                PlatformSerializationError(format!("unable to serialize DataContract: {}", e))
            })?;
        let carried_size = carried_size.unwrap_or(bytes.len());
        Ok((bytes, carried_size))
    }

    /// The bytes [`PlatformSerializableWithPlatformVersion::serialize_to_bytes_with_platform_version`]
    /// gives for the contract a node stored as `storage_bytes`, read as
    /// [`PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted::versioned_deserialize_trusted`]
    /// reads it without full validation, but without parsing the contract: a stored revision in
    /// schema form would build every document type, its patterns compiled, each time it is
    /// read. For a query that answers with stored contracts it does not otherwise use.
    pub fn carried_bytes_from_storage_bytes(
        storage_bytes: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, ProtocolError> {
        let (stored, _) =
            decode_serialization_format_trusted(storage_bytes, no_limit_config(), "DataContract")?;
        let carried = stored.try_into_carried_format(platform_version)?;
        bincode::encode_to_vec(carried, PLATFORM_BINCODE_CONFIG).map_err(|e| {
            PlatformSerializationError(format!("unable to serialize DataContract: {}", e))
        })
    }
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
/// ([`untrusted_form`]). Proof verification, whose bytes the proof authenticates, reads
/// them with `DataContract::try_from_platform_versioned`. A contract in format version 3 is
/// also held to the one form it encodes to
/// ([`DataContractInSerializationFormat::ensure_one_form`]).
fn decode_serialization_format_untrusted<C: Config>(
    data: &[u8],
    config: C,
    what: &str,
) -> Result<(DataContractInSerializationFormat, usize), ProtocolError> {
    let (format, consumed): (DataContractInSerializationFormat, usize) =
        bincode::borrow_decode_from_slice_untrusted(data, config).map_err(|e| {
            PlatformDeserializationError(format!("unable to deserialize {}: {}", what, e))
        })?;
    format.ensure_one_form(data.get(..consumed).unwrap_or_default())?;
    Ok((format, consumed))
}

/// The format an untrusted entry point reads `format` as: a contract in the stored format
/// from its schemas ([`DataContractInSerializationFormat::into_schema_form`]), or, fully
/// validated, from its schemas with its compiled types checked against what they compile to.
fn untrusted_form(
    format: DataContractInSerializationFormat,
    full_validation: bool,
) -> DataContractInSerializationFormat {
    if full_validation {
        format
    } else {
        format.into_schema_form()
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
        let (data_contract_in_serialization_format, _) =
            decode_serialization_format_untrusted(data, no_limit_config(), "DataContract")?;
        DataContract::try_from_platform_versioned(
            untrusted_form(data_contract_in_serialization_format, full_validation),
            full_validation,
            &mut vec![],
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
        let (data_contract_in_serialization_format, len) =
            decode_serialization_format_untrusted(data, no_limit_config(), "DataContract")?;
        Ok((
            DataContract::try_from_platform_versioned(
                untrusted_form(data_contract_in_serialization_format, full_validation),
                full_validation,
                &mut vec![],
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

impl DataContract {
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

    pub fn hash(&self, platform_version: &PlatformVersion) -> Result<Vec<u8>, ProtocolError> {
        Ok(hash_double_to_vec(
            self.serialize_to_bytes_with_platform_version(platform_version)?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::config::v0::DataContractConfigGettersV0;
    use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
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
    use crate::tests::fixtures::{
        get_dashpay_contract_fixture, get_dashpay_contract_with_generalized_encryption_key_fixture,
    };
    use crate::version::PlatformVersion;
    use crate::ProtocolError;
    use data_contracts::SystemDataContract::Dashpay;

    #[test]
    fn test_contract_serialization() {
        let platform_version = PlatformVersion::latest();
        let data_contract = load_system_data_contract(Dashpay, platform_version)
            .expect("expected dashpay contract");
        let serialized = data_contract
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

        assert_eq!(data_contract, unserialized);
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

#[cfg(all(test, feature = "validation"))]
mod compiled_size_tests {
    use super::*;
    use crate::consensus::basic::BasicError;
    use crate::consensus::ConsensusError;
    use crate::tests::fixtures::get_data_contract_fixture;

    fn fixture_contract() -> DataContract {
        get_data_contract_fixture(None, 0, PlatformVersion::latest().protocol_version)
            .data_contract_owned()
    }

    /// `platform_version` with a compiled size cap every contract is over.
    fn with_a_tiny_compiled_size_cap(platform_version: &PlatformVersion) -> PlatformVersion {
        let mut platform_version = platform_version.clone();
        platform_version.system_limits.max_compiled_contract_size = Some(100);
        platform_version
    }

    #[test]
    fn should_refuse_a_contract_compiled_over_the_cap_and_charge_for_compiling_it() {
        let platform_version = with_a_tiny_compiled_size_cap(PlatformVersion::latest());
        let contract = fixture_contract();
        let compiled_size = contract
            .serialize_to_storage_bytes(&platform_version)
            .expect("expected the contract to compile")
            .len() as u64;
        let mut operations = vec![];
        let refused = contract.ensure_compiled_size(&mut operations, &platform_version);
        assert!(
            matches!(
                &refused,
                Err(ProtocolError::ConsensusError(error)) if matches!(
                    error.as_ref(),
                    ConsensusError::BasicError(
                        BasicError::DataContractCompiledMaxSizeExceededError(error)
                    ) if error.max_compiled_size() == 100
                        && error.compiled_size() == compiled_size
                )
            ),
            "{refused:?}"
        );
        assert_eq!(
            operations,
            vec![ProtocolValidationOperation::ContractCompiledSizeValidation(
                compiled_size
            )]
        );

        // Under the cap of the latest version, admitted and charged alike
        let mut operations = vec![];
        contract
            .ensure_compiled_size(&mut operations, PlatformVersion::latest())
            .expect("expected the contract to fit the cap");
        assert_eq!(operations.len(), 1);
    }

    /// A contract of `types` document types carried as typed definitions at `platform_version`,
    /// each of 100 short strings with both lengths: keywords a definition holds as bits of a
    /// mask and a schema as strings, so its schema form takes about six times its wire bytes.
    /// With the wire bytes of the contract it is built from.
    #[cfg(feature = "json-conversion")]
    fn contract_from_dense_definitions(
        types: usize,
        platform_version: &PlatformVersion,
    ) -> (DataContract, usize) {
        use crate::data_contract::document_type::definition::DocumentTypeDefinition;
        use platform_value::{platform_value, Value};

        let properties: Vec<(Value, Value)> = (0..100u64)
            .map(|position| {
                (
                    Value::Text(format!("{position:x}")),
                    platform_value!({
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 1,
                        "position": position,
                    }),
                )
            })
            .collect();
        let definition = DocumentTypeDefinition::try_from_schema(
            &platform_value!({
                "type": "object",
                "properties": Value::Map(properties),
                "additionalProperties": false,
            }),
            platform_version,
        )
        .expect("expected the schema to read as a definition");
        let mut carried = DataContractInSerializationFormat::try_from_data_contract_for_transition(
            &fixture_contract(),
            platform_version,
        )
        .expect("expected the fixture to convert");
        let DataContractInSerializationFormat::V3(v3) = &mut carried else {
            panic!("expected the latest version to carry typed definitions");
        };
        v3.definitions = None;
        v3.document_definitions = (0..types)
            .map(|index| (format!("{index:x}"), definition.clone()))
            .collect();
        let wire_size = bincode::encode_to_vec(&carried, PLATFORM_BINCODE_CONFIG)
            .expect("expected to encode")
            .len();
        let contract =
            DataContract::try_from_platform_versioned(carried, true, &mut vec![], platform_version)
                .expect("expected the contract to register");
        (contract, wire_size)
    }

    /// From protocol version 16 a contract within the size of a transition can take more than
    /// `max_serialized_size` in the schema form Drive measures it in. Validation refuses it with
    /// the size Drive measures, so it never reaches Drive, and charges the one serialization.
    #[cfg(feature = "json-conversion")]
    #[test]
    fn should_refuse_a_contract_from_definitions_over_the_size_drive_stores_at() {
        let platform_version = PlatformVersion::latest();
        let max_serialized_size = platform_version.dpp.contract_versions.max_serialized_size;
        let (contract, wire_size) = contract_from_dense_definitions(12, platform_version);
        assert!(
            (wire_size as u64) < platform_version.system_limits.max_state_transition_size,
            "{wire_size} wire bytes"
        );
        let (stored, carried_size) = contract
            .serialize_to_storage_bytes_with_carried_size(platform_version)
            .expect("expected to measure the contract");
        assert!(
            carried_size > max_serialized_size as usize,
            "{carried_size}"
        );

        let mut operations = vec![];
        let result = contract
            .validate_compiled_size(&mut operations, platform_version)
            .expect("expected to validate");
        assert!(
            matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::DataContractMaxSerializedSizeExceededError(error)
                )] if error.serialized_size() == carried_size as u64
                    && error.max_serialized_size() == max_serialized_size
            ),
            "{result:?}"
        );
        assert_eq!(
            operations,
            vec![ProtocolValidationOperation::ContractCompiledSizeValidation(
                stored.len() as u64
            )]
        );

        // Under the cap, admitted
        let (contract, _) = contract_from_dense_definitions(10, platform_version);
        assert!(contract
            .validate_compiled_size(&mut vec![], platform_version)
            .expect("expected to validate")
            .is_valid());
    }

    /// Protocol version 15 carries schemas, so the size of a transition bounds the schema form
    /// and the check stays the compiled size alone: the same contract is admitted there.
    #[cfg(feature = "json-conversion")]
    #[test]
    fn should_not_check_the_schema_form_size_at_protocol_version_15() {
        let platform_version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        let (contract, _) = contract_from_dense_definitions(12, PlatformVersion::latest());
        let mut operations = vec![];
        assert!(contract
            .validate_compiled_size(&mut operations, platform_version_15)
            .expect("expected to validate")
            .is_valid());
        assert_eq!(
            operations,
            vec![ProtocolValidationOperation::ContractCompiledSizeValidation(
                contract
                    .serialize_to_storage_bytes(platform_version_15)
                    .expect("expected the contract to compile")
                    .len() as u64
            )]
        );
    }

    #[test]
    fn should_neither_refuse_nor_charge_where_contracts_are_not_stored_compiled() {
        let platform_version = with_a_tiny_compiled_size_cap(
            PlatformVersion::get(14).expect("expected protocol version 14"),
        );
        let mut operations = vec![];
        fixture_contract()
            .ensure_compiled_size(&mut operations, &platform_version)
            .expect("expected nothing refused at protocol version 14");
        assert!(operations.is_empty());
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
    /// and 1 in schema form, 1 with the fields only it holds and keywords to lowercase, and 2,
    /// compiled.
    fn stored_forms() -> Vec<(&'static str, Vec<u8>)> {
        let contract = fixture_contract();
        let format_v1 = DataContractInSerializationFormatV1::from(contract.clone());
        let mut format_v1_with_its_fields = format_v1.clone();
        format_v1_with_its_fields.created_at = Some(1_700_000_000_000);
        format_v1_with_its_fields.created_at_block_height = Some(12);
        format_v1_with_its_fields.keywords = vec!["Social".to_string(), "PAY".to_string()];
        format_v1_with_its_fields.description = Some("A contract".to_string());
        let compiled = contract
            .serialize_to_storage_bytes(PlatformVersion::latest())
            .expect("expected to store the contract");
        assert!(
            matches!(
                decode_serialization_format_trusted(&compiled, no_limit_config(), "DataContract")
                    .expect("expected to decode")
                    .0,
                DataContractInSerializationFormat::V2(_)
            ),
            "the latest version stores contracts compiled"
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
