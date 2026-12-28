#[cfg(any(
    feature = "message-signature-verification",
    feature = "message-signing"
))]
use crate::identity::KeyType;

use serde::de::DeserializeOwned;
use serde::Serialize;
#[cfg(feature = "json-conversion")]
use serde_json::Value as JsonValue;

#[cfg(feature = "message-signature-verification")]
use crate::validation::SimpleConsensusValidationResult;
use crate::version::PlatformVersion;
#[cfg(feature = "message-signing")]
use crate::BlsModule;
use crate::ProtocolError;
use platform_value::Value;

pub trait Signable {
    fn signable_bytes(&self) -> Result<Vec<u8>, ProtocolError>;
}

pub trait PlatformSerializable {
    type Error;
    fn serialize_to_bytes(&self) -> Result<Vec<u8>, Self::Error>;

    /// If the trait is not used just do a simple serialize
    fn serialize_consume_to_bytes(self) -> Result<Vec<u8>, Self::Error>
    where
        Self: Sized,
    {
        self.serialize_to_bytes()
    }
}

pub trait PlatformSerializableWithPlatformVersion {
    type Error;
    /// Version based serialization is done based on the desired structure version.
    /// For example we have DataContractV0 and DataContractV1 for code based Contracts
    /// This means objects that will execute code
    /// And we would have DataContractSerializationFormatV0 and DataContractSerializationFormatV1
    /// which are the different ways to serialize the concept of a data contract.
    /// The data contract would call versioned_serialize. There should be a converted for each
    /// Data contract Version towards each DataContractSerializationFormat
    fn serialize_to_bytes_with_platform_version(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Self::Error>;

    /// If the trait is not used just do a simple serialize
    fn serialize_consume_to_bytes_with_platform_version(
        self,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Self::Error>
    where
        Self: Sized,
    {
        self.serialize_to_bytes_with_platform_version(platform_version)
    }
}

/// Deserialization of bytes this node wrote itself: Drive state read back
/// from GroveDB, wallet storage, locally generated fixtures.
///
/// Runs bincode's ordinary decoder, which reserves each collection from its
/// length prefix, so it must never see bytes that arrived from a peer, a
/// client, a proof or a host caller; those go through
/// [`PlatformDeserializableUntrusted`].
///
/// The derive implements the two `_with_bytes_len` methods, which report how
/// many bytes the value took; the other methods are defaults over them.
pub trait PlatformDeserializableTrusted {
    /// Decodes under the type's configured byte budget, returning the value
    /// and the number of bytes it took.
    fn deserialize_from_bytes_trusted_with_bytes_len(
        data: &[u8],
    ) -> Result<(Self, usize), ProtocolError>
    where
        Self: Sized;

    /// [`Self::deserialize_from_bytes_trusted_with_bytes_len`] without the
    /// byte budget.
    fn deserialize_from_bytes_trusted_no_limit_with_bytes_len(
        data: &[u8],
    ) -> Result<(Self, usize), ProtocolError>
    where
        Self: Sized;

    /// Decodes under the type's configured byte budget. Bytes left over after
    /// the value are ignored; [`Self::deserialize_from_bytes_trusted_exact`]
    /// refuses them.
    fn deserialize_from_bytes_trusted(data: &[u8]) -> Result<Self, ProtocolError>
    where
        Self: Sized,
    {
        Self::deserialize_from_bytes_trusted_with_bytes_len(data).map(|(value, _)| value)
    }

    fn deserialize_from_bytes_trusted_no_limit(data: &[u8]) -> Result<Self, ProtocolError>
    where
        Self: Sized,
    {
        Self::deserialize_from_bytes_trusted_no_limit_with_bytes_len(data).map(|(value, _)| value)
    }

    /// [`Self::deserialize_from_bytes_trusted`] that also refuses bytes left
    /// over after the value.
    fn deserialize_from_bytes_trusted_exact(data: &[u8]) -> Result<Self, ProtocolError>
    where
        Self: Sized,
    {
        let (value, consumed) = Self::deserialize_from_bytes_trusted_with_bytes_len(data)?;
        refuse_left_over_bytes::<Self>(data.len(), consumed)?;
        Ok(value)
    }
}

/// Deserialization of bytes from outside this node: state transitions, query
/// requests and cursors, proofs, SDK responses, host-supplied input.
///
/// Runs bincode's untrusted decoder, which reserves nothing from a length
/// prefix before the elements it announces have actually been read, so a
/// short input claiming a huge collection fails instead of allocating.
///
/// The derive implements the two `_with_bytes_len` methods, which report how
/// many bytes the value took; the other methods are defaults over them.
pub trait PlatformDeserializableUntrusted {
    /// Decodes under the type's configured byte budget, returning the value
    /// and the number of bytes it took.
    fn deserialize_from_bytes_untrusted_with_bytes_len(
        data: &[u8],
    ) -> Result<(Self, usize), ProtocolError>
    where
        Self: Sized;

    /// [`Self::deserialize_from_bytes_untrusted_with_bytes_len`] without the
    /// byte budget.
    fn deserialize_from_bytes_untrusted_no_limit_with_bytes_len(
        data: &[u8],
    ) -> Result<(Self, usize), ProtocolError>
    where
        Self: Sized;

    /// Decodes under the type's configured byte budget. Bytes left over after
    /// the value are ignored; [`Self::deserialize_from_bytes_untrusted_exact`]
    /// refuses them.
    fn deserialize_from_bytes_untrusted(data: &[u8]) -> Result<Self, ProtocolError>
    where
        Self: Sized,
    {
        Self::deserialize_from_bytes_untrusted_with_bytes_len(data).map(|(value, _)| value)
    }

    fn deserialize_from_bytes_untrusted_no_limit(data: &[u8]) -> Result<Self, ProtocolError>
    where
        Self: Sized,
    {
        Self::deserialize_from_bytes_untrusted_no_limit_with_bytes_len(data).map(|(value, _)| value)
    }

    /// [`Self::deserialize_from_bytes_untrusted`] that also refuses bytes left
    /// over after the value.
    ///
    /// A value followed by anything decodes loosely as the value alone, so a
    /// caller that shows a user what the bytes contain and then signs them
    /// must use this one to know the value is all there is.
    fn deserialize_from_bytes_untrusted_exact(data: &[u8]) -> Result<Self, ProtocolError>
    where
        Self: Sized,
    {
        let (value, consumed) = Self::deserialize_from_bytes_untrusted_with_bytes_len(data)?;
        refuse_left_over_bytes::<Self>(data.len(), consumed)?;
        Ok(value)
    }
}

/// The error for a decode of `T` that took `consumed` of `len` input bytes.
pub(crate) fn refuse_left_over_bytes<T>(len: usize, consumed: usize) -> Result<(), ProtocolError> {
    if consumed == len {
        return Ok(());
    }
    Err(ProtocolError::PlatformDeserializationError(format!(
        "unable to deserialize {}: {} bytes left over after the value",
        std::any::type_name::<T>(),
        len.saturating_sub(consumed)
    )))
}

/// We will deserialize a versioned structure into a code structure
/// For example we have DataContractV0 and DataContractV1
/// The system version will tell which version to deserialize into
/// This happens by first deserializing the data into a potentially versioned structure
/// For example we could have DataContractSerializationFormatV0 and DataContractSerializationFormatV1
/// Both of the structures will be valid in perpetuity as they are saved into the state.
/// So from the bytes we could get DataContractSerializationFormatV0.
/// Then the system_version given will tell to transform DataContractSerializationFormatV0 into
/// DataContractV1 (if system version is 1)
///
/// Trusted twin: bytes this node wrote itself, see [`PlatformDeserializableTrusted`].
pub trait PlatformDeserializableFromVersionedStructureTrusted {
    fn versioned_deserialize_trusted(
        data: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized;
}

/// Untrusted twin of [`PlatformDeserializableFromVersionedStructureTrusted`]:
/// bytes from outside this node, see [`PlatformDeserializableUntrusted`].
pub trait PlatformDeserializableFromVersionedStructureUntrusted {
    fn versioned_deserialize_untrusted(
        data: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized;
}

/// Versioned deserialization with optional full validation of the decoded
/// structure (see [`PlatformDeserializableFromVersionedStructureTrusted`] for
/// how versioned structures decode).
///
/// Trusted twin: bytes this node wrote itself, see [`PlatformDeserializableTrusted`].
pub trait PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted {
    fn versioned_deserialize_trusted(
        data: &[u8],
        full_validation: bool,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized;
}

/// Untrusted twin of
/// [`PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted`]:
/// bytes from outside this node, see [`PlatformDeserializableUntrusted`].
pub trait PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted {
    fn versioned_deserialize_untrusted(
        data: &[u8],
        full_validation: bool,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized;
}

/// Versioned deserialization that also reports how many bytes were consumed
/// (see [`PlatformDeserializableFromVersionedStructureTrusted`] for how
/// versioned structures decode).
///
/// Trusted twin: bytes this node wrote itself, see [`PlatformDeserializableTrusted`].
pub trait PlatformDeserializableWithBytesLenFromVersionedStructureTrusted {
    fn versioned_deserialize_with_bytes_len_trusted(
        data: &[u8],
        full_validation: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, usize), ProtocolError>
    where
        Self: Sized;
}

/// Untrusted twin of
/// [`PlatformDeserializableWithBytesLenFromVersionedStructureTrusted`]:
/// bytes from outside this node, see [`PlatformDeserializableUntrusted`].
pub trait PlatformDeserializableWithBytesLenFromVersionedStructureUntrusted {
    fn versioned_deserialize_with_bytes_len_untrusted(
        data: &[u8],
        full_validation: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, usize), ProtocolError>
    where
        Self: Sized;
}

/// Versioned deserialization under the type's configured byte limit.
///
/// Trusted twin: bytes this node wrote itself, see [`PlatformDeserializableTrusted`].
pub trait PlatformLimitDeserializableFromVersionedStructureTrusted {
    fn versioned_limit_deserialize_trusted(
        data: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized;
}

/// Untrusted twin of [`PlatformLimitDeserializableFromVersionedStructureTrusted`]:
/// bytes from outside this node, see [`PlatformDeserializableUntrusted`].
pub trait PlatformLimitDeserializableFromVersionedStructureUntrusted {
    fn versioned_limit_deserialize_untrusted(
        data: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized;
}

pub trait ValueConvertible: Serialize + DeserializeOwned {
    fn to_object(&self) -> Result<Value, ProtocolError>
    where
        Self: Sized,
    {
        platform_value::to_value(self).map_err(ProtocolError::ValueError)
    }

    fn into_object(self) -> Result<Value, ProtocolError>
    where
        Self: Sized,
    {
        platform_value::to_value(self).map_err(ProtocolError::ValueError)
    }

    fn from_object(value: Value) -> Result<Self, ProtocolError>
    where
        Self: Sized,
    {
        platform_value::from_value(value).map_err(ProtocolError::ValueError)
    }

    fn from_object_ref(value: &Value) -> Result<Self, ProtocolError>
    where
        Self: Sized,
    {
        platform_value::from_value(value.clone()).map_err(ProtocolError::ValueError)
    }
}

/// Convert to/from JSON using **human-readable** serde (`Identifier` = base58,
/// binary = base64).
///
/// This trait produces clean `serde_json::Value` with native number types.
/// Any JS-boundary concerns (large number stringification) are handled by the
/// WASM layer.
///
/// # ⚠️ HR / non-HR divergence (Critical-1)
///
/// `JsonConvertible` calls `serde_json::to_value`, which uses a serializer
/// that reports `is_human_readable() == true`. The mirror trait
/// [`ValueConvertible`] uses `platform_value::to_value`, which reports
/// `false`. Types whose `Serialize` impl branches on `is_human_readable()`
/// produce **structurally different output** between the two paths:
///
/// | Type | `to_json()` (HR) | `to_object()` (non-HR) |
/// |---|---|---|
/// | [`platform_value::Identifier`] | `"5bV6jUfh..."` (bs58 string) | `Value::Identifier([u8; 32])` |
/// | [`platform_value::BinaryData`] | `"sg=="` (base64 string) | `Value::Bytes(Vec<u8>)` |
/// | `Bytes20` / `Bytes32` / `Bytes36` | base64 string | `Value::Bytes32([u8; N])` etc. |
/// | `CoreScript` | `"dqkU..."` (base64 string) | `Value::Bytes(Vec<u8>)` |
///
/// **Do not assume** `self.to_object()?.try_into_json()` ≡ `self.to_json()`.
/// They render the same field as a string in one and a byte array in the
/// other. Round-trip tests should exercise each path independently.
///
/// # ⚠️ `ContentDeserializer` caveat
///
/// Manual `Deserialize` impls that branch on `deserializer.is_human_readable()`
/// must also handle `serde::__private::de::ContentDeserializer`, used
/// internally by `#[serde(tag = "...")]` enums. ContentDeserializer **always
/// reports `is_human_readable: true`** regardless of the original source — so
/// a non-HR `platform_value::Value` flowing into a tagged enum gets shape-
/// inferred as if it were HR. Recipe: write a dual-shape visitor accepting
/// both shapes in the HR branch via `deserialize_any`. See
/// [`platform_value::Bytes32::deserialize`] for the canonical example, and
/// `rs-dpp/src/serialization/serde_bytes.rs` for `[u8; N]` / `Vec<u8>`.
#[cfg(feature = "json-conversion")]
pub trait JsonConvertible: Serialize + DeserializeOwned {
    fn to_json(&self) -> Result<JsonValue, ProtocolError> {
        serde_json::to_value(self).map_err(|e| ProtocolError::EncodingError(e.to_string()))
    }

    fn from_json(json: JsonValue) -> Result<Self, ProtocolError> {
        serde_json::from_value(json).map_err(|e| ProtocolError::DecodingError(e.to_string()))
    }
}

pub trait PlatformMessageSignable {
    /// Checks the proof of possession a key of `public_key_type` gives over this message when
    /// it is registered: `signature` must be the key's signature over the message.
    ///
    /// A key type that proves no possession (`ECDSA_HASH160`, `BIP13_SCRIPT_HASH`,
    /// `EDDSA_25519_HASH160`, `ML_KEM_768`, `ML_KEM_1024`, `ML_DSA_65_HASH256`,
    /// `ML_KEM_768_ECDH_P384`, `ML_DSA_65_ECDSA_P384_HASH256`) carries no signature, and for
    /// those the result is valid if and only if `signature` is empty. That says no signature is
    /// present, not that anyone holding the key made the message: do not use this to
    /// authenticate a message under a key of those types.
    #[cfg(feature = "message-signature-verification")]
    fn verify_signature(
        &self,
        public_key_type: KeyType,
        public_key_data: &[u8],
        signature: &[u8],
    ) -> SimpleConsensusValidationResult;

    #[cfg(feature = "message-signing")]
    fn sign_by_private_key(
        &self,
        private_key: &[u8],
        key_type: KeyType,
        bls: &impl BlsModule,
    ) -> Result<Vec<u8>, ProtocolError>;
}
