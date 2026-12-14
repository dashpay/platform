//! The stored form of a document type: what parsing its schema decided, so that a contract
//! stored in format version 2 is read back without parsing its schemas again, and keeps the
//! meaning it was registered with whatever parser a later protocol version brings.
//!
//! The form carries its own version tag: the variant decides how it is read back, whatever
//! version reads it. Which generation is written is the protocol version's choice
//! (`contract_storage_document_type_version`). Generation 0 is in `v0`; generation 1, in `v1`,
//! adds the type's permissions.

pub mod v0;
pub mod v1;

use crate::data_contract::document_type::class_methods::shared_validation::SharedValidation;
use crate::data_contract::document_type::permissions::DocumentTypePermissionsGetters;
use crate::data_contract::document_type::{
    ContractSchemaDefinitions, DocumentType, DocumentTypeRef,
};
#[cfg(feature = "json-conversion")]
use crate::serialization::JsonSafeFields;
use crate::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::From;
use platform_serialization_derive::{PlatformDeserializeUntrusted, PlatformSerialize};
use platform_value::string_encoding::{decode, encode, Encoding};
use platform_value::{Identifier, Value};
use platform_version::version::PlatformVersion;
use serde::de::{Error as _, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
pub use v0::DocumentTypeInSerializationFormatV0;
pub use v1::DocumentTypeInSerializationFormatV1;

/// A document type, compiled. Serde reads and writes it as its bincode bytes (base64 in a
/// human-readable format): it is a stored form, which only consensus writes, not a shape
/// clients edit. Its bytes are those of the platform bincode configuration, decoded with the
/// untrusted decoder, nothing left over ([`PlatformSerializable`],
/// [`PlatformDeserializableUntrusted`]).
#[derive(
    Debug,
    Clone,
    PartialEq,
    Encode,
    Decode,
    DecodeUntrusted,
    From,
    PlatformSerialize,
    PlatformDeserializeUntrusted,
)]
#[platform_serialize(unversioned)]
pub enum DocumentTypeInSerializationFormat {
    V0(DocumentTypeInSerializationFormatV0),
    /// Generation 0 and the type's permissions.
    V1(DocumentTypeInSerializationFormatV1),
}

impl DocumentTypeInSerializationFormat {
    /// `document_type`, of a contract whose `$defs` are `contract_definitions`, compiled in
    /// the generation of the stored form `platform_version` selects
    /// (`contract_storage_document_type_version`), with what its documents are checked against:
    /// the typed validation schema it was read back with, or the one the builder
    /// `platform_version` selects builds, from the type's definition where it holds one, as
    /// its documents are checked. No contract is stored with a type compiled from a
    /// definition: a contract held as definitions is stored as them alone.
    pub fn try_from_document_type(
        document_type: DocumentTypeRef,
        contract_definitions: ContractSchemaDefinitions,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        Self::try_from_document_type_with_shared_validation(
            document_type,
            contract_definitions,
            None,
            platform_version,
        )
    }

    /// Compile a type as part of one contract-wide size measurement.
    pub(in crate::data_contract) fn try_from_document_type_with_shared_validation(
        document_type: DocumentTypeRef,
        contract_definitions: ContractSchemaDefinitions,
        shared: Option<&mut SharedValidation<'_>>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .contract_storage_document_type_version
        {
            0 => {
                // Generation 0 has no place for permissions, so a type holding them is never
                // stored in it: only parser generation 5 sets them, and a version selecting it
                // stores generation 1
                if document_type.permissions().is_some() {
                    return Err(ProtocolError::NotSupported(
                        "a document type with permissions is not stored in generation 0 of the \
                         compiled document type, which has no place for them"
                            .to_string(),
                    ));
                }
                Ok(DocumentTypeInSerializationFormatV0::try_from_document_type(
                    document_type,
                    contract_definitions,
                    None,
                    platform_version,
                )?
                .into())
            }
            1 => Ok(DocumentTypeInSerializationFormatV1::try_from_document_type(
                document_type,
                contract_definitions,
                shared,
                platform_version,
            )?
            .into()),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentTypeInSerializationFormat::try_from_document_type".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    /// This compiled type with each name of an integer type (`u8` to `i64`) in what its
    /// documents are checked against read as `integer`: what a document type whose properties
    /// name their integer types compiles to, in the form the same type compiles to from a
    /// schema of protocol version 15 and below, which wrote `integer` and left the type to its
    /// bounds. The two are then equal where the properties are stored as the same types. A
    /// form to compare, not one to store.
    #[cfg(feature = "validation")]
    pub(crate) fn with_integer_type_names_as_integer(self) -> Result<Self, ProtocolError> {
        Ok(match self {
            DocumentTypeInSerializationFormat::V0(v0) => {
                v0.with_integer_type_names_as_integer()?.into()
            }
            DocumentTypeInSerializationFormat::V1(v1) => {
                v1.with_integer_type_names_as_integer()?.into()
            }
        })
    }

    /// A lower bound of the bytes `document_type` compiles to in the generation of the stored
    /// form `platform_version` selects (`contract_storage_document_type_version`), computed
    /// from the type as built, without compiling it: compiling needs the `validation`
    /// feature, and this is for a reader that has none of it. It never exceeds the bytes
    /// [`Self::try_from_document_type`] encodes to for the same type, which the generation
    /// says why (`DocumentTypeInSerializationFormatV0::compiled_size_floor`).
    pub fn compiled_size_floor(
        document_type: DocumentTypeRef,
        platform_version: &PlatformVersion,
    ) -> Result<u64, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .contract_storage_document_type_version
        {
            0 => DocumentTypeInSerializationFormatV0::compiled_size_floor(document_type),
            1 => DocumentTypeInSerializationFormatV1::compiled_size_floor(document_type),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentTypeInSerializationFormat::compiled_size_floor".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    /// Whether this stored form is what `document_type`, of a contract whose `$defs` are
    /// `contract_definitions`, compiles to at `platform_version` in this form's own generation,
    /// what its documents are checked against included.
    pub(crate) fn is_compiled_from(
        &self,
        document_type: DocumentTypeRef,
        contract_definitions: ContractSchemaDefinitions,
        platform_version: &PlatformVersion,
    ) -> Result<bool, ProtocolError> {
        match self {
            DocumentTypeInSerializationFormat::V0(v0) => {
                v0.is_compiled_from(document_type, contract_definitions, platform_version)
            }
            DocumentTypeInSerializationFormat::V1(v1) => {
                v1.is_compiled_from(document_type, contract_definitions, platform_version)
            }
        }
    }

    /// The document type `name` of the contract `data_contract_id`, read back from this stored
    /// form, with `schema`, the schema it was compiled from.
    pub fn into_document_type(
        self,
        name: &str,
        data_contract_id: Identifier,
        schema: Value,
    ) -> Result<DocumentType, ProtocolError> {
        match self {
            DocumentTypeInSerializationFormat::V0(v0) => {
                v0.into_document_type(name, data_contract_id, schema)
            }
            DocumentTypeInSerializationFormat::V1(v1) => {
                v1.into_document_type(name, data_contract_id, schema)
            }
        }
    }
}

/// What a build of document types from bytes nothing has validated yet is held to: the
/// document types built so far may not compile to more than a registered contract does. A
/// proof reader builds a contract of typed definitions under it before the proof is checked
/// against a signed root, and a mempool builds a transition's contract under it before a block
/// validates it (`DataContract::try_from_carried_format_for_mempool`), from typed definitions
/// and from JSON schemas alike.
///
/// A definition shared through `$defs` is stored once and built into every document type
/// that refers to it, so stored bytes within `max_serialized_size` can build to far more than
/// they hold. Registration and Drive refuse a contract whose stored bytes plus compiled
/// document types are over `max_compiled_contract_size`, so no contract in state builds past
/// it. A reader of bytes nobody has authenticated yet, a proof's item before the proof is
/// checked against a signed root, has no such assurance, and cannot compile the types to
/// measure them: compiling needs the `validation` feature. It adds a lower bound of each
/// type's compiled bytes ([`DocumentTypeInSerializationFormat::compiled_size_floor`]) as the
/// type is built, and stops the build once the sum is over the cap. The sum never exceeds
/// the compiled size of the types it covers, which is itself part of what the cap holds, so
/// the bytes of a contract a node stored are never refused.
///
/// The floor is of the form the reading protocol version compiles and the cap is the reading
/// version's: a protocol version that changes how a definition is built, how a type is
/// compiled or the cap must keep every contract stored before it under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledSizeFloorBudget {
    max_compiled_size: Option<u32>,
    compiled_size_floor: u64,
    document_types_built: usize,
}

impl CompiledSizeFloorBudget {
    /// The budget of a build at `platform_version`, with nothing built: its cap is
    /// `max_compiled_contract_size`, and a version without one bounds nothing.
    pub fn new(platform_version: &PlatformVersion) -> Self {
        Self::with_cap(platform_version.system_limits.max_compiled_contract_size)
    }

    /// The budget of a build held to `max_compiled_size`, with nothing built: `None` bounds
    /// nothing.
    pub fn with_cap(max_compiled_size: Option<u32>) -> Self {
        Self {
            max_compiled_size,
            compiled_size_floor: 0,
            document_types_built: 0,
        }
    }

    /// Counts `document_type`, just built, and refuses the build once the document types
    /// counted compile to more than the cap: the bytes are no contract a node stored.
    pub fn charge(
        &mut self,
        document_type: DocumentTypeRef,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        self.compiled_size_floor = self.compiled_size_floor.saturating_add(
            DocumentTypeInSerializationFormat::compiled_size_floor(
                document_type,
                platform_version,
            )?,
        );
        self.document_types_built += 1;
        match self.exceeded_cap() {
            Some(max_compiled_size) => Err(ProtocolError::CorruptedSerialization(format!(
                "the first {} document types of a stored contract compile to at least {}                  bytes, over the {max_compiled_size} bytes a registered contract compiles to",
                self.document_types_built, self.compiled_size_floor
            ))),
            None => Ok(()),
        }
    }

    /// The cap the document types counted are over, `None` while they are within it.
    pub fn exceeded_cap(&self) -> Option<u32> {
        self.max_compiled_size
            .filter(|max_compiled_size| self.compiled_size_floor > u64::from(*max_compiled_size))
    }

    /// The lower bound of the bytes the document types counted compile to.
    pub fn compiled_size_floor(&self) -> u64 {
        self.compiled_size_floor
    }

    /// How many document types were counted.
    pub fn document_types_built(&self) -> usize {
        self.document_types_built
    }
}

impl Serialize for DocumentTypeInSerializationFormat {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let bytes = self
            .serialize_to_bytes()
            .map_err(serde::ser::Error::custom)?;
        if serializer.is_human_readable() {
            serializer.serialize_str(&encode(&bytes, Encoding::Base64))
        } else {
            serializer.serialize_bytes(&bytes)
        }
    }
}

impl<'de> Deserialize<'de> for DocumentTypeInSerializationFormat {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BytesVisitor;

        impl<'de> Visitor<'de> for BytesVisitor {
            type Value = Vec<u8>;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("the bytes of a stored document type")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                decode(value, Encoding::Base64).map_err(E::custom)
            }

            fn visit_bytes<E: serde::de::Error>(self, value: &[u8]) -> Result<Self::Value, E> {
                Ok(value.to_vec())
            }

            fn visit_byte_buf<E: serde::de::Error>(self, value: Vec<u8>) -> Result<Self::Value, E> {
                Ok(value)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut bytes = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(4096));
                while let Some(byte) = seq.next_element::<u8>()? {
                    bytes.push(byte);
                }
                Ok(bytes)
            }
        }

        // Every format reaching here describes itself (JSON, platform values, CBOR, JavaScript
        // objects), and a converted value may hold the bytes in any shape: base64 text, as JSON
        // carries them, bytes, or a list of them
        let bytes = deserializer.deserialize_any(BytesVisitor)?;
        Self::deserialize_from_bytes_untrusted_exact(&bytes).map_err(D::Error::custom)
    }
}

/// Serialized as a byte string, so no integer of it reaches JSON as a number.
#[cfg(feature = "json-conversion")]
impl JsonSafeFields for DocumentTypeInSerializationFormat {}
