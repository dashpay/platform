#![allow(clippy::from_over_into)]

use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
#[cfg(feature = "state-transition-signing")]
use crate::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
#[cfg(feature = "state-transition-signing")]
use crate::identity::identity_public_key::v0::methods::{
    ecdsa_hash160_key_matches, ecdsa_secp256k1_key_matches,
};
use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
use crate::identity::identity_public_key::v1::IdentityPublicKeyV1;
#[cfg(feature = "json-conversion")]
use crate::serialization::JsonConvertible;
#[cfg(feature = "value-conversion")]
use crate::serialization::ValueConvertible;
#[cfg(feature = "state-transition-signing")]
use crate::state_transition::errors::{
    InvalidIdentityPublicKeyTypeError, InvalidSignaturePublicKeyError,
};
#[cfg(feature = "state-transition-signing")]
use crate::util::slh_dsa_sha2_128s;
use bincode::{Decode, DecodeUntrusted, Encode};
use dashcore::crypto::ecdsa::EcdsaPublicKey;
use dashcore::Network;
use derive_more::From;
#[cfg(feature = "state-transition-signing")]
use platform_value::BinaryData;
use serde::{Deserialize, Serialize};

mod key_type;
mod purpose;
mod security_level;
pub use key_type::{
    ecdsa_p384_private_key, ml_dsa_65_ecdsa_p384_private_key, ml_kem_768_ecdh_p384_private_key,
    KeyType,
};
pub use purpose::Purpose;
pub use security_level::SecurityLevel;
pub mod accessors;
pub mod conversion;
pub mod fields;
pub mod v0;
pub mod v1;
use crate::fee::Credits;
use crate::version::PlatformVersion;
use crate::ProtocolError;
pub use fields::*;
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};

pub mod methods;
pub use methods::*;
pub mod contract_bounds;
#[cfg(feature = "core_key_wallet")]
pub mod dashpay_address_roots;
#[cfg(feature = "core_key_wallet")]
pub mod hardened_derivation;
#[cfg(feature = "random-public-keys")]
mod random;

pub type KeyID = u32;
pub type KeyCount = KeyID;
pub type TimestampMillis = u64;

#[derive(
    Debug,
    Clone,
    Eq,
    PartialEq,
    Serialize,
    Deserialize,
    Encode,
    Decode,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    PlatformSerialize,
    From,
    Hash,
    Ord,
    PartialOrd,
    DecodeUntrusted,
)]
// The limit is a decode budget: it bounds what decoding a stored key may allocate, and counts
// each varint field at its native width rather than its encoded length. Encoding is not
// limited. The largest key holds the largest key data, 1,952 bytes for an ML_DSA_65 key, and
// encodes to 2,094 bytes as a version 1 key with every limit set, bound to a document type of
// the longest name. 2,000 held every key type until ML_DSA_65 (protocol version 16): a
// contract-bound ML_DSA_65 key, 1,996 encoded bytes, was written and could not be read back.
// Before protocol version 16 the largest key data is 65 bytes (an uncompressed ECDSA_SECP256K1
// key), far inside the old budget, so raising it decodes every stored key as before. This is
// not platform versioned automatically.
#[platform_serialize(limit = 4096, unversioned)]
#[cfg_attr(feature = "value-conversion", derive(ValueConvertible))]
#[serde(tag = "$formatVersion")]
pub enum IdentityPublicKey {
    #[serde(rename = "0")]
    V0(IdentityPublicKeyV0),
    /// A key that may carry a budget and an expiry, from protocol version 14
    #[serde(rename = "1")]
    V1(IdentityPublicKeyV1),
}

#[cfg(feature = "json-conversion")]
impl JsonConvertible for IdentityPublicKey {}

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
mod json_convertible_tests {
    use super::*;
    use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use platform_value::{platform_value, BinaryData, Value};
    use serde_json::json;

    fn fixture() -> IdentityPublicKey {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 9,
            key_type: KeyType::ECDSA_HASH160,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            contract_bounds: None,
            read_only: true,
            data: BinaryData::new(vec![0x55; 20]),
            disabled_at: Some(1_700_000_000_000),
        })
    }

    #[test]
    fn json_round_trip_with_full_wire_shape() {
        use crate::serialization::JsonConvertible;
        let original = fixture();
        let json = original.to_json().expect("to_json");
        // Internally-tagged enum (`tag = "$formatVersion"`); inner V0 has
        // `rename_all = "camelCase"`, plus the explicit `serde(rename = "type")`
        // on `key_type`. Sized-int fields with JSON loss:
        // - `id`: KeyID = u32 (erased to JSON Number)
        // - `key_type`/`purpose`/`security_level`: `#[repr(u8)]` enums with
        //   `Serialize_repr` -> raw u8 discriminants
        // - `disabled_at`: Option<u64>
        // `BinaryData` is base64-encoded in JSON (HR).
        // KeyType::ECDSA_HASH160 = 2, Purpose::TRANSFER = 3,
        // SecurityLevel::CRITICAL = 1.
        assert_eq!(
            json,
            json!({
                "$formatVersion": "0",
                "id": 9,
                "purpose": 3,
                "securityLevel": 1,
                "contractBounds": serde_json::Value::Null,
                "type": 2,
                "readOnly": true,
                "data": "VVVVVVVVVVVVVVVVVVVVVVVVVVU=",
                "disabledAt": 1_700_000_000_000u64,
            })
        );
        let recovered = IdentityPublicKey::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    #[test]
    fn value_round_trip_with_full_wire_shape() {
        use crate::serialization::ValueConvertible;
        let original = fixture();
        let value = original.to_object().expect("to_object");
        // Explicit suffixes lock the typed-int variants:
        // - `9u32` -> `Value::U32` for the KeyID
        // - `4u8` / `1u8` -> `Value::U8` for the repr(u8) enums
        // - `1_700_000_000_000u64` -> `Value::U64` for the timestamp
        // `BinaryData` becomes a sized-bytes variant in non-HR — for a 20-byte
        // payload it is detected as `Value::Bytes20([u8; 20])`, not the generic
        // `Value::Bytes(Vec<u8>)`. (`platform_value` collapses fixed sizes
        // 20/32/36 to typed variants for round-trip stability.)
        assert_eq!(
            value,
            platform_value!({
                "$formatVersion": "0",
                "id": 9u32,
                "purpose": 3u8,
                "securityLevel": 1u8,
                "contractBounds": Value::Null,
                "type": 2u8,
                "readOnly": true,
                "data": Value::Bytes20([0x55; 20]),
                "disabledAt": 1_700_000_000_000u64,
            })
        );
        let recovered = IdentityPublicKey::from_object(value).expect("from_object");
        assert_eq!(original, recovered);
    }
}

/// `private_key` as the 32 bytes of a secp256k1 private key, or `PrivateKeySizeError`: the size
/// check [`ecdsa_secp256k1_private_key_matches`] and [`ecdsa_hash160_private_key_matches`]
/// share.
#[cfg(feature = "state-transition-signing")]
fn ecdsa_private_key_bytes(private_key: &[u8]) -> Result<&[u8; 32], ProtocolError> {
    private_key
        .try_into()
        .map_err(|_| ProtocolError::PrivateKeySizeError {
            got: private_key.len() as u32,
        })
}

/// Whether `private_key` is the private key of the `ECDSA_SECP256K1` key whose data is
/// `key_data`. A private key that is not 32 bytes is `PrivateKeySizeError`. The match itself,
/// by the key's point, is `v0::methods::ecdsa_secp256k1_key_matches`, the one the ownership
/// checks (`validate_private_key_bytes`, `validate_private_key_slice`) use too. The one check
/// [`IdentityPublicKey::check_private_key`] and `StateTransition::sign` make for such a key.
#[cfg(feature = "state-transition-signing")]
pub(crate) fn ecdsa_secp256k1_private_key_matches(
    key_data: &[u8],
    private_key: &[u8],
) -> Result<bool, ProtocolError> {
    Ok(ecdsa_secp256k1_key_matches(
        key_data,
        ecdsa_private_key_bytes(private_key)?,
    ))
}

/// Whether `private_key` is the private key of the `ECDSA_HASH160` key whose data is
/// `key_data`. A private key that is not 32 bytes is `PrivateKeySizeError`. The match itself is
/// `v0::methods::ecdsa_hash160_key_matches`, the one wallet discovery
/// (`validate_private_key_bytes`) uses too. The one check
/// [`IdentityPublicKey::check_private_key`] and `StateTransition::sign` make for such a key.
#[cfg(feature = "state-transition-signing")]
pub(crate) fn ecdsa_hash160_private_key_matches(
    key_data: &[u8],
    private_key: &[u8],
) -> Result<bool, ProtocolError> {
    Ok(ecdsa_hash160_key_matches(
        key_data,
        ecdsa_private_key_bytes(private_key)?,
    ))
}

/// Whether `key_data`, the data of an `ECDSA_SECP256K1` identity key, holds the secp256k1 point
/// whose compressed encoding is `compressed_point`: 33 bytes equal to it, or 65 bytes equal to
/// its uncompressed encoding. Key data of any other size, or a `compressed_point` that is no
/// point, matches nothing. The point match every ownership check of such a key makes
/// (`validate_private_key_bytes`, `check_private_key`, `StateTransition::sign`), for a caller
/// that holds the public point rather than its private key.
pub fn ecdsa_secp256k1_point_matches_key_data(
    compressed_point: &[u8; 33],
    key_data: &[u8],
) -> bool {
    match key_data.len() {
        33 => {
            compressed_point.as_slice() == key_data
                && EcdsaPublicKey::from_bytes(compressed_point).is_ok()
        }
        65 => EcdsaPublicKey::from_bytes(compressed_point)
            .is_ok_and(|point| point.to_uncompressed().as_slice() == key_data),
        _ => false,
    }
}

/// The key of `keys` whose private key is `private_key`, as dpp's ownership check decides
/// ([`KeyType::private_key_matches_public_key_data`]), for a caller that holds a private key and
/// an identity's keys and wants the key to link it to, such as an import of a private key.
///
/// More than one key can hold the same private key: an identity can hold one point twice, such
/// as an `ECDSA_SECP256K1` point stored uncompressed and since disabled beside its compressed,
/// enabled replacement. Then an enabled key comes first, and among those of the same state the
/// lowest key id, the order the SDK's encrypted-document sender lookup takes. A key whose type
/// takes no private key of this size, or none at all, matches nothing. `None` when no key of
/// `keys` holds `private_key`.
pub fn identity_public_key_for_private_key<'a, I>(
    keys: I,
    private_key: &[u8],
    network: Network,
) -> Option<&'a IdentityPublicKey>
where
    I: IntoIterator<Item = &'a IdentityPublicKey>,
{
    keys.into_iter()
        .filter(|key| {
            key.key_type()
                .private_key_matches_public_key_data(key.data().as_slice(), private_key, network)
                .unwrap_or(false)
        })
        .min_by_key(|key| (key.disabled_at().is_some(), key.id()))
}

impl IdentityPublicKey {
    /// Whether `platform_version` refuses a new key of a classical type, one a quantum computer
    /// breaks, outside the exceptions of key structure validation 2 (from protocol version 16).
    /// It says only that the rule exists at that version: whether one key may be added is
    /// `IdentityPublicKeyInCreation::key_type_may_be_added`. A wallet reads it to order the key
    /// types it offers, and the `random_addable_*` helpers to give a key the version lets a
    /// transition add. Compiled with every feature set, since a wallet builds without the
    /// random key helpers.
    pub fn new_classical_keys_are_refused(platform_version: &PlatformVersion) -> bool {
        platform_version
            .dpp
            .state_transition_method_versions
            .public_key_in_creation_methods
            .validate_identity_public_keys_structure
            >= 2
    }

    /// Checks if public key security level is MASTER
    pub fn is_master(&self) -> bool {
        self.security_level() == SecurityLevel::MASTER
    }

    /// Whether the key may sign a transition that is neither a batch nor the call of a contract.
    /// A contract-bound AUTHENTICATION key signs only those inside its bounds; consensus refuses
    /// it anywhere else.
    pub fn can_sign_non_batch(&self) -> bool {
        self.purpose() != Purpose::AUTHENTICATION || self.contract_bounds().is_none()
    }

    /// Generates an identity public key with the maximum possible size based on the platform version.
    ///
    /// This method constructs a key of the largest possible size for the given platform version.
    /// This can be useful for stress testing or benchmarking purposes.
    ///
    /// # Parameters
    ///
    /// * `id`: The `KeyID` for the generated key.
    /// * `platform_version`: The platform version which determines the structure of the identity key.
    ///
    /// # Returns
    ///
    /// * `Self`: An instance of the `IdentityPublicKey` struct.
    ///
    pub fn max_possible_size_key(
        id: KeyID,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        match platform_version
            .dpp
            .identity_versions
            .identity_key_structure_version
        {
            0 => Ok(IdentityPublicKeyV0::max_possible_size_key(id).into()),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "IdentityPublicKey::max_possible_size_key".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    pub fn default_versioned(platform_version: &PlatformVersion) -> Result<Self, ProtocolError> {
        match platform_version
            .dpp
            .identity_versions
            .identity_key_structure_version
        {
            0 => Ok(IdentityPublicKeyV0::default().into()),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "IdentityPublicKey::default_versioned".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Checks that `private_key` is the private key of this key, for a key type a private key
    /// signs for ([`KeyType::signs_with_private_key`]): the check a signer that stores private
    /// keys runs when it is given one, and [`Self::sign_with_private_key`] runs before signing.
    ///
    /// A key type no private key signs for is refused with `InvalidIdentityPublicKeyTypeError`
    /// before the private key is read; a private key that is not this key's with
    /// `InvalidSignaturePublicKeyError`. An `ECDSA_SECP256K1` key is matched by its point, so a
    /// key held uncompressed (65 bytes) matches as one held compressed (33 bytes), as
    /// `validate_private_key_bytes` and `validate_private_key_slice` match it. `network` is
    /// passed to the check of the other key types and does not change its answer.
    #[cfg(feature = "state-transition-signing")]
    pub fn check_private_key(
        &self,
        private_key: &[u8],
        network: Network,
    ) -> Result<(), ProtocolError> {
        let key_type = self.key_type();
        if !key_type.signs_with_private_key() {
            return Err(ProtocolError::InvalidIdentityPublicKeyTypeError(
                InvalidIdentityPublicKeyTypeError::new(key_type),
            ));
        }
        let matches = match key_type {
            KeyType::ECDSA_SECP256K1 => {
                ecdsa_secp256k1_private_key_matches(self.data().as_slice(), private_key)?
            }
            KeyType::ECDSA_HASH160 => {
                ecdsa_hash160_private_key_matches(self.data().as_slice(), private_key)?
            }
            _ => self.validate_private_key_slice(private_key, network)?,
        };
        if matches {
            Ok(())
        } else {
            Err(ProtocolError::InvalidSignaturePublicKeyError(
                InvalidSignaturePublicKeyError::new(self.data().to_vec()),
            ))
        }
    }

    /// Signs `data` for this key with `private_key`, the private key a caller holds for it, in
    /// the scheme of the key's type ([`KeyType::sign_with_private_key`]): ECDSA for a secp256k1
    /// key, ML-DSA-65 or SLH-DSA-SHA2-128s for a post-quantum key, whose private key is its 32
    /// byte seed. The private key is checked first ([`Self::check_private_key`]), so a private
    /// key stored under the wrong public key gives an error, not a signature Platform refuses.
    #[cfg(feature = "state-transition-signing")]
    pub fn sign_with_private_key(
        &self,
        private_key: &[u8],
        data: &[u8],
        network: Network,
    ) -> Result<BinaryData, ProtocolError> {
        let key_type = self.key_type();
        if key_type == KeyType::SLH_DSA_SHA2_128S {
            // The key pair is generated once, for the comparison and for the signature:
            // generating it costs about a tenth of signing.
            let key_pair = slh_dsa_sha2_128s::KeyPair::from_seed(
                slh_dsa_sha2_128s::seed_from_private_key(private_key)?,
            );
            if key_pair.public_key().as_slice() != self.data().as_slice() {
                return Err(ProtocolError::InvalidSignaturePublicKeyError(
                    InvalidSignaturePublicKeyError::new(self.data().to_vec()),
                ));
            }
            return key_pair
                .sign(data)
                .map(BinaryData::new)
                .map_err(|e| ProtocolError::Error(e.into()));
        }
        self.check_private_key(private_key, network)?;
        key_type
            .sign_with_private_key(private_key, data)
            .map(BinaryData::new)
    }

    /// Returns the key with the given usage limits. Limits only exist from the V1 key format,
    /// so a V0 key becomes a V1 key; every other field is kept.
    pub fn with_limits(
        self,
        total_budget: Option<Credits>,
        expires_at: Option<TimestampMillis>,
    ) -> Self {
        match self {
            IdentityPublicKey::V0(v0) => {
                IdentityPublicKeyV1::from_v0_with_limits(v0, total_budget, expires_at).into()
            }
            IdentityPublicKey::V1(mut v1) => {
                v1.total_budget = total_budget;
                v1.expires_at = expires_at;
                v1.into()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::identity::identity_public_key::accessors::v0::{
        IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
    };
    use crate::identity::identity_public_key::contract_bounds::ContractBounds;
    use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use crate::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
    use crate::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};
    use platform_value::{BinaryData, Identifier};
    use platform_version::version::LATEST_PLATFORM_VERSION;
    use rand::SeedableRng;

    /// Every key type's largest key decodes: a version 1 key with the most data the type takes
    /// (its default size, and 65 bytes for an uncompressed ECDSA_SECP256K1 key, which a proof
    /// of possession accepts too), with every limit set, bound to a document type whose name is
    /// the longest a contract allows. Under the old limit of 2,000 bytes an ML_DSA_65 key bound
    /// this way was encoded and then refused when read back.
    #[test]
    fn should_decode_the_largest_key_of_every_key_type() {
        use crate::identity::identity_public_key::v1::IdentityPublicKeyV1;
        // Drive reads a stored key with the trusted decoder; proofs and clients use the
        // untrusted one. Both hold to the limit.
        use crate::serialization::PlatformDeserializableTrusted;

        let largest_data_size = |key_type: KeyType| match key_type {
            KeyType::ECDSA_SECP256K1 => 65,
            _ => key_type.default_size(),
        };
        for key_type in KeyType::all_key_types() {
            let key: IdentityPublicKey = IdentityPublicKeyV1 {
                id: u32::MAX,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                contract_bounds: Some(ContractBounds::SingleContractDocumentType {
                    id: Identifier::from([0xff; 32]),
                    document_type_name: "n".repeat(64),
                }),
                key_type,
                read_only: true,
                data: BinaryData::new(vec![0xff; largest_data_size(key_type)]),
                disabled_at: Some(u64::MAX),
                total_budget: Some(u64::MAX),
                expires_at: Some(u64::MAX),
            }
            .into();
            let bytes = key.serialize_to_bytes().expect("expected to serialize");
            for decoded in [
                IdentityPublicKey::deserialize_from_bytes_trusted(&bytes),
                IdentityPublicKey::deserialize_from_bytes_untrusted(&bytes),
            ] {
                let decoded = decoded
                    .unwrap_or_else(|error| panic!("{key_type}, {} bytes: {error}", bytes.len()));
                assert_eq!(decoded, key, "{key_type}");
            }
        }
    }

    #[test]
    fn test_identity_key_serialization_deserialization() {
        let mut rng = rand::rngs::StdRng::from_entropy();
        let key: IdentityPublicKey =
            IdentityPublicKeyV0::random_ecdsa_master_authentication_key_with_rng(
                1,
                &mut rng,
                LATEST_PLATFORM_VERSION,
            )
            .expect("expected a random key")
            .0
            .into();
        let serialized = key.serialize_to_bytes().expect("expected to serialize key");
        let unserialized: IdentityPublicKey =
            PlatformDeserializableUntrusted::deserialize_from_bytes_untrusted(
                serialized.as_slice(),
            )
            .expect("expected to deserialize key");
        assert_eq!(key, unserialized)
    }

    // -- is_master --

    fn make_key_v0(security_level: SecurityLevel) -> IdentityPublicKey {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 42,
            purpose: Purpose::AUTHENTICATION,
            security_level,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            data: BinaryData::new(vec![0u8; 33]),
            read_only: false,
            disabled_at: None,
        })
    }

    #[test]
    fn test_is_master_true_when_security_level_master() {
        let key = make_key_v0(SecurityLevel::MASTER);
        assert!(key.is_master());
    }

    #[test]
    fn test_is_master_false_for_other_levels() {
        assert!(!make_key_v0(SecurityLevel::CRITICAL).is_master());
        assert!(!make_key_v0(SecurityLevel::HIGH).is_master());
        assert!(!make_key_v0(SecurityLevel::MEDIUM).is_master());
    }

    // -- max_possible_size_key --

    #[test]
    fn test_max_possible_size_key_v0_returns_bls_sized_data() {
        // BLS12_381 has the largest default size (48 bytes).
        let key = IdentityPublicKey::max_possible_size_key(123, LATEST_PLATFORM_VERSION)
            .expect("max_possible_size_key should work for v0");
        assert_eq!(key.id(), 123);
        assert_eq!(key.purpose(), Purpose::AUTHENTICATION);
        assert_eq!(key.security_level(), SecurityLevel::MASTER);
        assert!(!key.read_only());
        assert!(key.contract_bounds().is_none());
        assert!(key.disabled_at().is_none());
        // data should be default_size() bytes filled with 0xff.
        assert_eq!(key.data().len(), key.key_type().default_size());
        assert!(key.data().as_slice().iter().all(|b| *b == 0xff));
    }

    // -- default_versioned --

    #[test]
    fn test_default_versioned_returns_v0_default() {
        let key = IdentityPublicKey::default_versioned(LATEST_PLATFORM_VERSION)
            .expect("default_versioned should work for v0");
        // The V0 Default should have id=0 and default purpose/security_level/key_type.
        assert_eq!(key.id(), 0);
        assert_eq!(key.purpose(), Purpose::default());
        assert_eq!(key.security_level(), SecurityLevel::default());
        assert_eq!(key.key_type(), KeyType::default());
    }

    // -- accessors on the IdentityPublicKey enum wrapper --

    #[test]
    fn test_wrapper_getters_delegate_to_v0() {
        let inner = IdentityPublicKeyV0 {
            id: 7,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            contract_bounds: Some(ContractBounds::SingleContract {
                id: Identifier::from([0x01u8; 32]),
            }),
            key_type: KeyType::BLS12_381,
            data: BinaryData::new(vec![2u8; 48]),
            read_only: true,
            disabled_at: Some(1_700_000_000_000),
        };
        let key = IdentityPublicKey::V0(inner.clone());
        assert_eq!(key.id(), 7);
        assert_eq!(key.purpose(), Purpose::TRANSFER);
        assert_eq!(key.security_level(), SecurityLevel::CRITICAL);
        assert_eq!(key.key_type(), KeyType::BLS12_381);
        assert!(key.read_only());
        assert_eq!(key.data().as_slice(), &vec![2u8; 48][..]);
        assert_eq!(key.disabled_at(), Some(1_700_000_000_000));
        assert!(key.is_disabled());
        assert!(key.contract_bounds().is_some());

        // data_owned returns the underlying data.
        let cloned = key.clone();
        assert_eq!(cloned.data_owned().as_slice(), &vec![2u8; 48][..]);
    }

    #[test]
    fn test_wrapper_setters_delegate_to_v0() {
        let mut key = make_key_v0(SecurityLevel::HIGH);
        key.set_id(99);
        key.set_purpose(Purpose::ENCRYPTION);
        key.set_security_level(SecurityLevel::CRITICAL);
        key.set_key_type(KeyType::BLS12_381);
        key.set_read_only(true);
        key.set_data(BinaryData::new(vec![0xABu8; 48]));
        key.set_disabled_at(1234);

        assert_eq!(key.id(), 99);
        assert_eq!(key.purpose(), Purpose::ENCRYPTION);
        assert_eq!(key.security_level(), SecurityLevel::CRITICAL);
        assert_eq!(key.key_type(), KeyType::BLS12_381);
        assert!(key.read_only());
        assert_eq!(key.data().as_slice(), &vec![0xABu8; 48][..]);
        assert_eq!(key.disabled_at(), Some(1234));
        assert!(key.is_disabled());

        key.remove_disabled_at();
        assert_eq!(key.disabled_at(), None);
        assert!(!key.is_disabled());
    }

    // -- From<IdentityPublicKeyV0> for IdentityPublicKey --
    #[test]
    fn test_from_v0_into_wrapper() {
        let v0 = IdentityPublicKeyV0 {
            id: 5,
            purpose: Purpose::VOTING,
            security_level: SecurityLevel::MEDIUM,
            contract_bounds: None,
            key_type: KeyType::ECDSA_HASH160,
            data: BinaryData::new(vec![0u8; 20]),
            read_only: false,
            disabled_at: None,
        };
        let wrapped: IdentityPublicKey = v0.clone().into();
        assert_eq!(wrapped.id(), 5);
        assert_eq!(wrapped.purpose(), Purpose::VOTING);
        assert_eq!(wrapped.security_level(), SecurityLevel::MEDIUM);
        // Equality on the enum variant.
        assert_eq!(wrapped, IdentityPublicKey::V0(v0));
    }

    // -- IdentityPublicKeyV0::default basic invariants --
    #[test]
    fn test_v0_default_fields() {
        let v0 = IdentityPublicKeyV0::default();
        assert_eq!(v0.id, 0);
        assert_eq!(v0.purpose, Purpose::default());
        assert_eq!(v0.security_level, SecurityLevel::default());
        assert_eq!(v0.key_type, KeyType::default());
        assert!(!v0.read_only);
        assert_eq!(v0.data.as_slice().len(), 0);
        assert!(v0.disabled_at.is_none());
        assert!(v0.contract_bounds.is_none());
    }

    // -- Ordering is derived: Clone + Eq + PartialOrd --
    #[test]
    fn test_keys_are_orderable_and_cloneable() {
        let a = IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 1,
            ..Default::default()
        });
        let b = IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 2,
            ..Default::default()
        });
        assert!(a < b);
        let a_clone = a.clone();
        assert_eq!(a, a_clone);
    }
}

#[cfg(all(test, feature = "random-public-keys"))]
mod random_tests {
    use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use crate::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
    use platform_version::version::LATEST_PLATFORM_VERSION;

    // -- random_key and random_keys with a seed are deterministic. --

    #[test]
    fn test_random_key_with_seed_is_deterministic() {
        let k1 = IdentityPublicKey::random_key(1, Some(42), LATEST_PLATFORM_VERSION);
        let k2 = IdentityPublicKey::random_key(1, Some(42), LATEST_PLATFORM_VERSION);
        assert_eq!(k1, k2);
    }

    #[test]
    fn test_random_keys_returns_requested_count() {
        let keys = IdentityPublicKey::random_keys(0, 5, Some(7), LATEST_PLATFORM_VERSION);
        assert_eq!(keys.len(), 5);
        // Each should have a distinct id in [0, 5).
        let mut ids: Vec<_> = keys.iter().map(|k| k.id()).collect();
        ids.sort();
        assert_eq!(ids, vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn test_random_authentication_key_is_always_authentication_purpose() {
        for id in 0..5u32 {
            let k = IdentityPublicKey::random_authentication_key(
                id,
                Some(id as u64),
                LATEST_PLATFORM_VERSION,
            );
            assert_eq!(k.purpose(), Purpose::AUTHENTICATION);
        }
    }

    #[test]
    fn test_random_authentication_keys_returns_requested_count_and_all_auth() {
        let keys =
            IdentityPublicKey::random_authentication_keys(0, 3, Some(11), LATEST_PLATFORM_VERSION);
        assert_eq!(keys.len(), 3);
        for k in &keys {
            assert_eq!(k.purpose(), Purpose::AUTHENTICATION);
        }
    }

    #[test]
    fn test_random_ecdsa_master_authentication_key_has_expected_attributes() {
        let (key, _priv) = IdentityPublicKey::random_ecdsa_master_authentication_key(
            0,
            Some(1),
            LATEST_PLATFORM_VERSION,
        )
        .expect("expected master authentication key");
        assert_eq!(key.key_type(), KeyType::ECDSA_SECP256K1);
        assert_eq!(key.purpose(), Purpose::AUTHENTICATION);
        assert_eq!(key.security_level(), SecurityLevel::MASTER);
        assert!(!key.read_only());
        assert_eq!(key.data().len(), 33);
    }

    #[test]
    fn test_random_ecdsa_critical_level_authentication_key_attributes() {
        let (key, _priv) = IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
            1,
            Some(2),
            LATEST_PLATFORM_VERSION,
        )
        .expect("expected critical auth key");
        assert_eq!(key.key_type(), KeyType::ECDSA_SECP256K1);
        assert_eq!(key.purpose(), Purpose::AUTHENTICATION);
        assert_eq!(key.security_level(), SecurityLevel::CRITICAL);
    }

    #[test]
    fn test_random_ecdsa_high_level_authentication_key_attributes() {
        let (key, _priv) = IdentityPublicKey::random_ecdsa_high_level_authentication_key(
            2,
            Some(3),
            LATEST_PLATFORM_VERSION,
        )
        .expect("expected high-level auth key");
        assert_eq!(key.key_type(), KeyType::ECDSA_SECP256K1);
        assert_eq!(key.purpose(), Purpose::AUTHENTICATION);
        assert_eq!(key.security_level(), SecurityLevel::HIGH);
    }

    #[test]
    fn test_random_masternode_owner_key_has_owner_purpose_and_is_read_only() {
        let (key, _priv) =
            IdentityPublicKey::random_masternode_owner_key(3, Some(4), LATEST_PLATFORM_VERSION)
                .expect("expected masternode owner key");
        assert_eq!(key.key_type(), KeyType::ECDSA_HASH160);
        assert_eq!(key.purpose(), Purpose::OWNER);
        assert_eq!(key.security_level(), SecurityLevel::CRITICAL);
        assert!(key.read_only());
    }

    #[test]
    fn test_random_masternode_transfer_key_has_transfer_purpose_and_is_read_only() {
        let (key, _priv) =
            IdentityPublicKey::random_masternode_transfer_key(4, Some(5), LATEST_PLATFORM_VERSION)
                .expect("expected masternode transfer key");
        assert_eq!(key.key_type(), KeyType::ECDSA_HASH160);
        assert_eq!(key.purpose(), Purpose::TRANSFER);
        assert_eq!(key.security_level(), SecurityLevel::CRITICAL);
        assert!(key.read_only());
    }

    #[test]
    fn test_main_keys_with_random_authentication_keys_errors_when_count_below_two() {
        use rand::{rngs::StdRng, SeedableRng};
        let mut rng = StdRng::seed_from_u64(1);
        let err =
            IdentityPublicKey::main_keys_with_random_authentication_keys_with_private_keys_with_rng(
                1,
                &mut rng,
                LATEST_PLATFORM_VERSION,
            )
            .unwrap_err();
        match err {
            crate::ProtocolError::PublicKeyGenerationError(msg) => {
                assert!(msg.contains("at least 2"));
            }
            other => panic!("expected PublicKeyGenerationError, got {:?}", other),
        }
    }

    #[test]
    fn test_main_keys_with_random_authentication_keys_count_two() {
        use rand::{rngs::StdRng, SeedableRng};
        let mut rng = StdRng::seed_from_u64(2);
        let keys = IdentityPublicKey::main_keys_with_random_authentication_keys_with_private_keys_with_rng(
            2,
            &mut rng,
            LATEST_PLATFORM_VERSION,
        )
        .expect("expected keys");
        assert_eq!(keys.len(), 2);
        // Position 0 must be Master ECDSA, position 1 must be High ECDSA.
        assert_eq!(keys[0].0.security_level(), SecurityLevel::MASTER);
        assert_eq!(keys[0].0.key_type(), KeyType::ECDSA_SECP256K1);
        assert_eq!(keys[1].0.security_level(), SecurityLevel::HIGH);
        assert_eq!(keys[1].0.key_type(), KeyType::ECDSA_SECP256K1);
    }

    #[test]
    fn test_main_keys_with_random_authentication_keys_count_three() {
        use rand::{rngs::StdRng, SeedableRng};
        let mut rng = StdRng::seed_from_u64(3);
        let keys = IdentityPublicKey::main_keys_with_random_authentication_keys_with_private_keys_with_rng(
            3,
            &mut rng,
            LATEST_PLATFORM_VERSION,
        )
        .expect("expected keys");
        assert_eq!(keys.len(), 3);
        assert_eq!(keys[0].0.security_level(), SecurityLevel::MASTER);
        assert_eq!(keys[1].0.security_level(), SecurityLevel::CRITICAL);
        assert_eq!(keys[2].0.security_level(), SecurityLevel::HIGH);
    }

    #[test]
    fn test_random_unique_keys_with_rng_matches_count() {
        use rand::{rngs::StdRng, SeedableRng};
        let mut rng = StdRng::seed_from_u64(9);
        let keys =
            IdentityPublicKey::random_unique_keys_with_rng(4, &mut rng, LATEST_PLATFORM_VERSION)
                .expect("expected keys");
        assert_eq!(keys.len(), 4);
        // IDs should be 0..4.
        let ids: Vec<_> = keys.iter().map(|k| k.id()).collect();
        assert_eq!(ids, vec![0, 1, 2, 3]);
    }

    #[test]
    fn test_random_keys_with_rng_returns_requested_count() {
        use rand::{rngs::StdRng, SeedableRng};
        let mut rng = StdRng::seed_from_u64(10);
        let keys = IdentityPublicKey::random_keys_with_rng(3, &mut rng, LATEST_PLATFORM_VERSION);
        assert_eq!(keys.len(), 3);
    }

    #[test]
    fn test_random_authentication_keys_with_private_keys_with_rng_returns_pairs() {
        use rand::{rngs::StdRng, SeedableRng};
        let mut rng = StdRng::seed_from_u64(11);
        let pairs = IdentityPublicKey::random_authentication_keys_with_private_keys_with_rng(
            5,
            3,
            &mut rng,
            LATEST_PLATFORM_VERSION,
        )
        .expect("expected pairs");
        assert_eq!(pairs.len(), 3);
        let ids: Vec<_> = pairs.iter().map(|(k, _)| k.id()).collect();
        assert_eq!(ids, vec![5, 6, 7]);
        for (k, _) in &pairs {
            assert_eq!(k.purpose(), Purpose::AUTHENTICATION);
        }
    }

    #[test]
    fn test_random_voting_key_with_rng_attributes() {
        use rand::{rngs::StdRng, SeedableRng};
        let mut rng = StdRng::seed_from_u64(13);
        let (k, _priv) =
            IdentityPublicKey::random_voting_key_with_rng(0, &mut rng, LATEST_PLATFORM_VERSION)
                .expect("expected voting key");
        assert_eq!(k.purpose(), Purpose::VOTING);
        assert_eq!(k.key_type(), KeyType::ECDSA_HASH160);
        assert_eq!(k.security_level(), SecurityLevel::MEDIUM);
    }

    #[test]
    fn test_random_key_with_known_attributes_honors_inputs() {
        use crate::identity::contract_bounds::ContractBounds;
        use platform_value::Identifier;
        use rand::{rngs::StdRng, SeedableRng};
        let mut rng = StdRng::seed_from_u64(17);
        let bounds = ContractBounds::SingleContract {
            id: Identifier::from([0x77u8; 32]),
        };
        let (k, _priv) = IdentityPublicKey::random_key_with_known_attributes(
            42,
            &mut rng,
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
            Some(bounds.clone()),
            LATEST_PLATFORM_VERSION,
        )
        .expect("expected key");
        assert_eq!(k.id(), 42);
        assert_eq!(k.purpose(), Purpose::TRANSFER);
        assert_eq!(k.security_level(), SecurityLevel::CRITICAL);
        assert_eq!(k.key_type(), KeyType::ECDSA_SECP256K1);
        assert_eq!(k.contract_bounds(), Some(&bounds));
    }
}

#[cfg(all(test, feature = "state-transition-signing"))]
mod sign_with_private_key_tests {
    use crate::identity::identity_public_key::accessors::v0::{
        IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
    };
    use crate::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
    use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use crate::identity::identity_public_key::{
        ecdsa_secp256k1_point_matches_key_data, identity_public_key_for_private_key,
    };
    use crate::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
    use crate::util::hash::ripemd160_sha256;
    use crate::util::{ml_dsa_65, slh_dsa_sha2_128s};
    use crate::ProtocolError;
    use dashcore::Network;

    fn key_of(key_type: KeyType, data: Vec<u8>) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id: 1,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MASTER,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: data.into(),
            disabled_at: None,
        }
        .into()
    }

    fn key_with_private_key(key_type: KeyType, private_key: &[u8]) -> IdentityPublicKey {
        key_of(
            key_type,
            key_type
                .public_key_data_from_private_key_slice(private_key, Network::Testnet)
                .expect("expected the key data of the private key"),
        )
    }

    /// A private key of `key_type`'s size, every byte `byte`.
    fn private_key_of(key_type: KeyType, byte: u8) -> Vec<u8> {
        vec![byte; key_type.private_key_size()]
    }

    /// A key signs with its own private key in the scheme of its type, and the signature is
    /// the one `KeyType::sign_with_private_key` gives.
    #[test]
    fn should_sign_for_the_key_with_its_own_private_key() {
        let private_key = [9u8; 32];
        let data = b"signable bytes";
        for key_type in KeyType::all_key_types()
            .into_iter()
            .filter(KeyType::signs_with_private_key)
        {
            let private_key = private_key_of(key_type, 9);
            let key = key_with_private_key(key_type, &private_key);
            let signature = key
                .sign_with_private_key(&private_key, data, Network::Testnet)
                .expect("expected a signature");
            assert_eq!(
                signature.to_vec(),
                key_type
                    .sign_with_private_key(&private_key, data)
                    .expect("expected a signature"),
                "{key_type}"
            );
        }
        let ml_dsa_key = key_with_private_key(KeyType::ML_DSA_65, &private_key);
        let signature = ml_dsa_key
            .sign_with_private_key(&private_key, data, Network::Testnet)
            .expect("expected a signature");
        ml_dsa_65::verify_data_signature(data, signature.as_slice(), ml_dsa_key.data().as_slice())
            .expect("expected the signature to verify");
        let slh_dsa_key = key_with_private_key(KeyType::SLH_DSA_SHA2_128S, &private_key);
        let signature = slh_dsa_key
            .sign_with_private_key(&private_key, data, Network::Testnet)
            .expect("expected a signature");
        slh_dsa_sha2_128s::verify_data_signature(
            data,
            signature.as_slice(),
            slh_dsa_key.data().as_slice(),
        )
        .expect("expected the signature to verify");
    }

    /// A private key stored under another key's public key gives no signature, for every key
    /// type that signs: the seed of another key pair, or the secp256k1 scalar of another key.
    #[test]
    fn should_refuse_a_private_key_that_is_not_the_keys() {
        for key_type in KeyType::all_key_types()
            .into_iter()
            .filter(KeyType::signs_with_private_key)
        {
            let key = key_with_private_key(key_type, &private_key_of(key_type, 9));
            assert!(
                matches!(
                    key.sign_with_private_key(
                        &private_key_of(key_type, 10),
                        b"data",
                        Network::Testnet
                    ),
                    Err(ProtocolError::InvalidSignaturePublicKeyError(_))
                ),
                "{key_type}"
            );
        }
    }

    /// An ECDSA key Platform holds uncompressed (65 bytes) signs with its private key as the
    /// compressed form of the same point does, with the same signature, and the private key of
    /// another point is refused in either form.
    #[test]
    fn should_sign_for_an_ecdsa_key_held_compressed_or_uncompressed() {
        use dashcore::crypto::ecdsa::EcdsaSecretKey;

        let private_key = [9u8; 32];
        let point = EcdsaSecretKey::from_bytes(&private_key)
            .expect("expected a valid scalar")
            .public_key();
        let compressed = key_of(KeyType::ECDSA_SECP256K1, point.to_compressed().to_vec());
        let uncompressed = key_of(KeyType::ECDSA_SECP256K1, point.to_uncompressed().to_vec());
        let data = b"signable bytes";
        let from_compressed = compressed
            .sign_with_private_key(&private_key, data, Network::Testnet)
            .expect("expected a signature for the compressed key");
        let from_uncompressed = uncompressed
            .sign_with_private_key(&private_key, data, Network::Testnet)
            .expect("expected a signature for the uncompressed key");
        assert_eq!(from_compressed, from_uncompressed);
        dashcore::signer::verify_data_signature(
            data,
            from_uncompressed.as_slice(),
            uncompressed.data().as_slice(),
        )
        .expect("expected the signature to verify against the uncompressed key");
        for key in [&compressed, &uncompressed] {
            assert!(matches!(
                key.sign_with_private_key(&[10u8; 32], data, Network::Testnet),
                Err(ProtocolError::InvalidSignaturePublicKeyError(_))
            ));
        }
        // The ownership checks match the key by its point too, in either form, and refuse the
        // private key of another point.
        for key in [&compressed, &uncompressed] {
            assert!(matches!(
                key.validate_private_key_slice(&private_key, Network::Testnet),
                Ok(true)
            ));
            assert!(matches!(
                key.validate_private_key_bytes(&private_key, Network::Testnet),
                Ok(true)
            ));
            assert!(matches!(
                key.validate_private_key_bytes(&[10u8; 32], Network::Testnet),
                Ok(false)
            ));
        }
        // The same check from a key type and data alone, as callers without an identity key ask
        // it: typed, so the point is no ECDSA_HASH160 key's data.
        for data in [
            point.to_compressed().to_vec(),
            point.to_uncompressed().to_vec(),
        ] {
            assert!(matches!(
                KeyType::ECDSA_SECP256K1.private_key_matches_public_key_data(
                    &data,
                    &private_key,
                    Network::Testnet
                ),
                Ok(true)
            ));
            assert!(matches!(
                KeyType::ECDSA_HASH160.private_key_matches_public_key_data(
                    &data,
                    &private_key,
                    Network::Testnet
                ),
                Ok(false)
            ));
        }
        // Key data of any other size is no point's encoding, so no private key matches it.
        for data in [
            point.to_compressed()[1..].to_vec(),
            point.to_uncompressed()[..64].to_vec(),
        ] {
            assert!(matches!(
                key_of(KeyType::ECDSA_SECP256K1, data)
                    .validate_private_key_bytes(&private_key, Network::Testnet),
                Ok(false)
            ));
        }
    }

    /// The public point matcher matches a valid point in either encoding, and nothing for a
    /// `compressed_point` that is no point, even key data equal to it byte for byte.
    #[test]
    fn should_match_key_data_only_to_a_valid_point() {
        use dashcore::crypto::ecdsa::EcdsaSecretKey;

        let point = EcdsaSecretKey::from_bytes(&[9u8; 32])
            .expect("expected a valid scalar")
            .public_key();
        let compressed = point.to_compressed();
        assert!(ecdsa_secp256k1_point_matches_key_data(
            &compressed,
            &compressed
        ));
        assert!(ecdsa_secp256k1_point_matches_key_data(
            &compressed,
            &point.to_uncompressed()
        ));

        let no_point = [0u8; 33];
        assert!(!ecdsa_secp256k1_point_matches_key_data(
            &no_point, &no_point
        ));
        assert!(!ecdsa_secp256k1_point_matches_key_data(
            &no_point, &[0u8; 65]
        ));
    }

    /// The key a private key is linked to among an identity's keys: an enabled key before a
    /// disabled one of the same point, then the lowest key id; a disabled key only when no
    /// enabled key holds the private key; a key of another point or a type that takes no private
    /// key of this size, never.
    #[test]
    fn should_link_a_private_key_to_an_enabled_key_of_its_point_first() {
        use dashcore::crypto::ecdsa::EcdsaSecretKey;

        let private_key = [9u8; 32];
        let point = EcdsaSecretKey::from_bytes(&private_key)
            .expect("expected a valid scalar")
            .public_key();
        let other_point = EcdsaSecretKey::from_bytes(&[10u8; 32])
            .expect("expected a valid scalar")
            .public_key();
        let with_id = |id, key_type, data: Vec<u8>, disabled: bool| {
            let mut key = key_of(key_type, data);
            key.set_id(id);
            if disabled {
                key.set_disabled_at(1);
            }
            key
        };
        let ids = |keys: &[IdentityPublicKey]| {
            identity_public_key_for_private_key(keys, &private_key, Network::Testnet)
                .map(|key| key.id())
        };

        // The reviewed case: id 4, the point uncompressed and disabled; id 6, the point
        // compressed and enabled.
        let uncompressed_disabled = with_id(
            4,
            KeyType::ECDSA_SECP256K1,
            point.to_uncompressed().to_vec(),
            true,
        );
        let compressed_enabled = with_id(
            6,
            KeyType::ECDSA_SECP256K1,
            point.to_compressed().to_vec(),
            false,
        );
        assert_eq!(
            ids(&[uncompressed_disabled.clone(), compressed_enabled.clone()]),
            Some(6)
        );
        assert_eq!(
            ids(&[compressed_enabled.clone(), uncompressed_disabled.clone()]),
            Some(6)
        );

        // Both enabled: the lowest key id, whatever the order given.
        let uncompressed_enabled = with_id(
            4,
            KeyType::ECDSA_SECP256K1,
            point.to_uncompressed().to_vec(),
            false,
        );
        assert_eq!(
            ids(&[compressed_enabled.clone(), uncompressed_enabled.clone()]),
            Some(4)
        );

        // Only a disabled key holds it: that one. A key held only uncompressed is found too.
        assert_eq!(ids(std::slice::from_ref(&uncompressed_disabled)), Some(4));
        assert_eq!(ids(&[uncompressed_enabled]), Some(4));

        // A hash key of the point holds it as well.
        let hash = with_id(
            2,
            KeyType::ECDSA_HASH160,
            ripemd160_sha256(&point.to_compressed()).to_vec(),
            false,
        );
        assert_eq!(ids(&[compressed_enabled.clone(), hash]), Some(2));

        // Another point, and a type whose private key is not 32 bytes, match nothing.
        let other = with_id(
            1,
            KeyType::ECDSA_SECP256K1,
            other_point.to_compressed().to_vec(),
            false,
        );
        let ml_kem = with_id(
            3,
            KeyType::ML_KEM_768,
            vec![0u8; KeyType::ML_KEM_768.default_size()],
            false,
        );
        assert_eq!(ids(&[other.clone(), ml_kem.clone()]), None);
        assert_eq!(ids(&[other, ml_kem, compressed_enabled]), Some(6));
        assert_eq!(ids(&[]), None);
    }

    /// A key type that does not sign with a private key is refused before the private key is
    /// looked at: a private key of any size gives the key type error.
    #[test]
    fn should_refuse_a_key_type_that_does_not_sign_before_reading_the_private_key() {
        for key_type in KeyType::all_key_types()
            .into_iter()
            .filter(|key_type| !key_type.signs_with_private_key())
        {
            let key = key_of(key_type, vec![1; key_type.default_size()]);
            assert!(
                matches!(
                    key.sign_with_private_key(&[1u8; 3], b"data", Network::Testnet),
                    Err(ProtocolError::InvalidIdentityPublicKeyTypeError(_))
                ),
                "{key_type}"
            );
        }
    }
}
