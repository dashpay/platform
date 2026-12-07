use crate::address_funds::witness_verification_operations::sha256_blocks;
use crate::address_funds::AddressKeySet;
use crate::address_funds::AddressKeySetKey;
use crate::address_funds::AddressPublicKey;
use crate::address_funds::AddressWitness;
use crate::address_funds::AddressWitnessVerificationOperations;
use crate::address_funds::P2pqkhWitnessForm;
use crate::address_funds::P2pqshKeyWitness;
use crate::address_funds::P2PQKH_HASH_SIZE;
use crate::prelude::AddressNonce;
#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
use crate::serialization::JsonConvertible;
#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
use crate::serialization::ValueConvertible;
use crate::util::ecdsa;
use crate::ProtocolError;
use bech32::primitives::decode::UncheckedHrpstring;
use bech32::{Bech32m, Hrp};
use bincode::{Decode, DecodeUntrusted, Encode};
use dashcore::address::Payload;
use dashcore::blockdata::script::ScriptBuf;
use dashcore::hashes::sha256d;
use dashcore::{sign_message, Address, Network, PrivateKey, PubkeyHash, PublicKey, ScriptHash};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_version::version::feature_initial_protocol_versions::{
    ADDRESS_FUNDS_INITIAL_PROTOCOL_VERSION,
    POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION,
};
use platform_version::version::{PlatformVersion, ProtocolVersion};
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};
use std::convert::TryFrom;
use std::str::FromStr;

/// The size of the address hash of the two earlier address types (20 bytes for both P2PKH
/// and P2SH). The hash of a P2PQKH address is `P2PQKH_HASH_SIZE` bytes.
pub const ADDRESS_HASH_SIZE: usize = 20;

#[derive(
    Debug,
    PartialEq,
    Eq,
    Clone,
    Copy,
    Hash,
    Ord,
    PartialOrd,
    Encode,
    Decode,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    DecodeUntrusted,
)]
#[platform_serialize(unversioned)]
pub enum PlatformAddress {
    /// Pay to pubkey hash
    /// - bech32m encoding type byte: 0xb0
    /// - storage key type byte: 0x00
    P2pkh([u8; 20]),
    /// Pay to script hash
    /// - bech32m encoding type byte: 0x80
    /// - storage key type byte: 0x01
    P2sh([u8; 20]),
    /// Pay to post-quantum key hash (protocol version 16): the tagged hash (BIP-340) of a key
    /// type and a public key of that type (`AddressPublicKey::hash`). The key type is inside
    /// the hash, so the one address type covers every signature scheme an address may use.
    /// - bech32m encoding type byte: 0x00
    /// - storage key type byte: 0x02
    P2pqkh([u8; 32]),
    /// Pay to post-quantum script hash (protocol version 16): the tagged hash (BIP-340) of a
    /// threshold and a set of keys, each as its key type and the hash of its public key
    /// (`AddressKeySet::hash`). It is spent with the signatures of `threshold` of the keys,
    /// and replaces P2SH, which on Platform only ever means a multisig.
    /// - bech32m encoding type byte: 0xd8
    /// - storage key type byte: 0x03
    P2pqsh([u8; 32]),
}

#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
impl JsonConvertible for PlatformAddress {}

#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
impl ValueConvertible for PlatformAddress {}

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
mod json_convertible_tests {
    use super::*;
    use platform_value::Value;
    use serde_json::json;

    // `PlatformAddress` has a manual `Serialize`/`Deserialize`: it serializes
    // as its storage bytes (1 type byte + the hash: 21 bytes for P2PKH and
    // P2SH, 33 for P2PQKH), shown as a hex string in HR formats and raw bytes
    // in non-HR.

    #[test]
    fn json_round_trip_p2pkh() {
        use crate::serialization::JsonConvertible;
        let original = PlatformAddress::P2pkh([0xab; 20]);
        let json = original.to_json().expect("to_json");
        // Type byte 0x00 (storage variant index for P2pkh) || 20 × 0xab
        assert_eq!(json, json!("00abababababababababababababababababababab"));
        let recovered = PlatformAddress::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    #[test]
    fn json_round_trip_p2sh() {
        use crate::serialization::JsonConvertible;
        let original = PlatformAddress::P2sh([0xcd; 20]);
        let json = original.to_json().expect("to_json");
        // Type byte 0x01 (storage variant index for P2sh) || 20 × 0xcd
        assert_eq!(json, json!("01cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd"));
        let recovered = PlatformAddress::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    #[test]
    fn value_round_trip_p2pkh() {
        use crate::serialization::ValueConvertible;
        let original = PlatformAddress::P2pkh([0xab; 20]);
        let value = original.to_object().expect("to_object");
        // `platform_value` is treated as non-HR by `is_human_readable()`, so
        // the address serializes as raw bytes here.
        let mut expected = vec![0x00];
        expected.extend_from_slice(&[0xab; 20]);
        assert_eq!(value, Value::Bytes(expected));
        let recovered = PlatformAddress::from_object(value).expect("from_object");
        assert_eq!(original, recovered);
    }

    #[test]
    fn value_round_trip_p2sh() {
        use crate::serialization::ValueConvertible;
        let original = PlatformAddress::P2sh([0xcd; 20]);
        let value = original.to_object().expect("to_object");
        let mut expected = vec![0x01];
        expected.extend_from_slice(&[0xcd; 20]);
        assert_eq!(value, Value::Bytes(expected));
        let recovered = PlatformAddress::from_object(value).expect("from_object");
        assert_eq!(original, recovered);
    }

    #[test]
    fn json_round_trip_p2pqkh() {
        use crate::serialization::JsonConvertible;
        let original = PlatformAddress::P2pqkh([0xef; 32]);
        let json = original.to_json().expect("to_json");
        // Type byte 0x02 (storage variant index for P2pqkh) || 32 × 0xef
        assert_eq!(json, json!(format!("02{}", "ef".repeat(32))));
        let recovered = PlatformAddress::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    #[test]
    fn value_round_trip_p2pqkh() {
        use crate::serialization::ValueConvertible;
        let original = PlatformAddress::P2pqkh([0xef; 32]);
        let value = original.to_object().expect("to_object");
        let mut expected = vec![0x02];
        expected.extend_from_slice(&[0xef; 32]);
        assert_eq!(value, Value::Bytes(expected));
        let recovered = PlatformAddress::from_object(value).expect("from_object");
        assert_eq!(original, recovered);
    }

    /// The JSON and value forms are the storage bytes of one address and nothing more: a
    /// type byte with a hash of another type's size is refused, whichever way it is wrong.
    #[test]
    fn should_refuse_a_type_byte_with_a_hash_of_another_size() {
        use crate::serialization::JsonConvertible;
        for (type_byte, hash_size) in [(0x00, 32), (0x01, 32), (0x02, 20), (0x02, 31), (0x02, 33)] {
            let json = json!(format!("{type_byte:02x}{}", "ab".repeat(hash_size)));
            assert!(
                PlatformAddress::from_json(json).is_err(),
                "type byte {type_byte} with a {hash_size} byte hash"
            );
        }
    }
}

// Custom serde impls so JSON / `platform_value` output is the canonical 21-byte
// address representation (hex string in human-readable formats, raw bytes in
// binary formats) — matching the wasm wrapper's serde and what consumers expect.
// The `Encode` / `Decode` derives above are the consensus binary format and are
// untouched.
#[cfg(feature = "serde-conversion")]
impl Serialize for PlatformAddress {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let bytes = self.to_bytes();
        if serializer.is_human_readable() {
            serializer.serialize_str(&hex::encode(&bytes))
        } else {
            serializer.serialize_bytes(&bytes)
        }
    }
}

#[cfg(feature = "serde-conversion")]
impl<'de> Deserialize<'de> for PlatformAddress {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use serde::de::{self, Visitor};
        use std::fmt;

        /// Maximum on-the-wire byte length for a `PlatformAddress`: 1 type byte + the 32 hash
        /// bytes of a P2PQKH address.
        const MAX_PLATFORM_ADDRESS_BYTE_LEN: usize = 1 + P2PQKH_HASH_SIZE;

        struct PlatformAddressVisitor;

        impl<'de> Visitor<'de> for PlatformAddressVisitor {
            type Value = PlatformAddress;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("PlatformAddress as 21 or 33 bytes or hex string")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                let bytes =
                    hex::decode(value).map_err(|err| E::custom(format!("invalid hex: {}", err)))?;
                self.visit_bytes(&bytes)
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                self.visit_str(&value)
            }

            fn visit_bytes<E: de::Error>(self, value: &[u8]) -> Result<Self::Value, E> {
                if value.len() > MAX_PLATFORM_ADDRESS_BYTE_LEN {
                    return Err(E::invalid_length(value.len(), &self));
                }
                PlatformAddress::from_bytes_exact(value).map_err(|err| E::custom(err.to_string()))
            }

            fn visit_byte_buf<E: de::Error>(self, value: Vec<u8>) -> Result<Self::Value, E> {
                self.visit_bytes(&value)
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: de::SeqAccess<'de>,
            {
                // Cap at MAX_PLATFORM_ADDRESS_BYTE_LEN + 1 so we can detect over-long input
                // without allocating arbitrary memory from a malicious peer.
                let mut bytes = Vec::with_capacity(MAX_PLATFORM_ADDRESS_BYTE_LEN);
                while let Some(byte) = seq.next_element::<u8>()? {
                    if bytes.len() >= MAX_PLATFORM_ADDRESS_BYTE_LEN {
                        return Err(de::Error::invalid_length(
                            bytes.len() + 1,
                            &"at most 33 bytes",
                        ));
                    }
                    bytes.push(byte);
                }
                self.visit_bytes(&bytes)
            }
        }

        // Dispatch on the format's self-description: human-readable formats (JSON, TOML)
        // get the hex-string path; binary formats get raw bytes. This avoids the
        // `deserialize_any` pitfall on non-self-describing transports.
        if deserializer.is_human_readable() {
            deserializer.deserialize_str(PlatformAddressVisitor)
        } else {
            deserializer.deserialize_bytes(PlatformAddressVisitor)
        }
    }
}

impl TryFrom<Address> for PlatformAddress {
    type Error = ProtocolError;

    fn try_from(address: Address) -> Result<Self, Self::Error> {
        match address.payload() {
            Payload::PubkeyHash(hash) => Ok(PlatformAddress::P2pkh(*hash.as_ref())),
            Payload::ScriptHash(hash) => Ok(PlatformAddress::P2sh(*hash.as_ref())),
            _ => Err(ProtocolError::DecodingError(
                "unsupported address type for PlatformAddress: only P2PKH and P2SH are supported"
                    .to_string(),
            )),
        }
    }
}

impl From<&PrivateKey> for PlatformAddress {
    /// Derives a P2PKH Platform address from a private key.
    ///
    /// The address is derived as: P2PKH(Hash160(compressed_public_key))
    /// where Hash160 = RIPEMD160(SHA256(x)), which is the standard Bitcoin P2PKH derivation.
    fn from(private_key: &PrivateKey) -> Self {
        let pubkey_hash = private_key.public_key().pubkey_hash();
        PlatformAddress::P2pkh(*pubkey_hash.as_byte_array())
    }
}

impl From<&AddressPublicKey> for PlatformAddress {
    /// The P2PQKH Platform address of a post-quantum public key: the hash of a domain tag,
    /// the key type and the key (`AddressPublicKey::hash`).
    fn from(public_key: &AddressPublicKey) -> Self {
        public_key.address()
    }
}

impl Default for PlatformAddress {
    fn default() -> Self {
        PlatformAddress::P2pkh([0u8; 20])
    }
}

/// Human-readable part for Platform addresses on mainnet (DIP-0018)
pub const PLATFORM_HRP_MAINNET: &str = "dash";
/// Human-readable part for Platform addresses on testnet/devnet/regtest (DIP-0018)
pub const PLATFORM_HRP_TESTNET: &str = "tdash";

/// Validates an already-lowercased HRP and returns whether it is mainnet.
///
/// `true` = mainnet (`dash`), `false` = non-mainnet (`tdash`).
/// Returns an error for any other value.
pub(crate) fn classify_platform_hrp(hrp: &str) -> Result<bool, ProtocolError> {
    match hrp {
        PLATFORM_HRP_MAINNET => Ok(true),
        PLATFORM_HRP_TESTNET => Ok(false),
        other => Err(ProtocolError::DecodingError(format!(
            "not a platform address: HRP '{other}' is neither \
             '{PLATFORM_HRP_MAINNET}' nor '{PLATFORM_HRP_TESTNET}'"
        ))),
    }
}

/// Decodes a platform bech32m string into whether its HRP is the mainnet
/// one and its payload bytes.
///
/// The HRP is classified before the checksum is checked, so a string of
/// another chain is reported as not a platform address. Only the Bech32m
/// checksum is accepted, and the padding bits after the last byte must be
/// zero. `bech32::decode` also accepts a string carrying the legacy Bech32
/// checksum, and ignores the padding bits; DIP-0018 allows neither. Such a
/// string would decode to the same bytes as the canonical one, so one
/// address would have several spellings.
pub(crate) fn decode_platform_bech32m(s: &str) -> Result<(bool, Vec<u8>), ProtocolError> {
    let unchecked = UncheckedHrpstring::new(s)
        .map_err(|e| ProtocolError::DecodingError(format!("parsing failed: {e}")))?;
    let is_mainnet = classify_platform_hrp(&unchecked.hrp().to_lowercase())?;
    let checked = unchecked
        .validate_and_remove_checksum::<Bech32m>()
        .map_err(|e| ProtocolError::DecodingError(format!("invalid Bech32m checksum: {e}")))?;
    // The data part is whole 5-bit groups, so its last group can carry bits
    // past the last byte. They are dropped when the bytes are collected, so
    // unless they are required to be zero, strings that differ only there
    // decode to one address.
    checked
        .validate_segwit_padding()
        .map_err(|e| ProtocolError::DecodingError(format!("invalid Bech32m padding: {e}")))?;
    Ok((is_mainnet, checked.byte_iter().collect()))
}

impl PlatformAddress {
    /// Type byte for P2PKH addresses in bech32m encoding (user-facing)
    pub const P2PKH_TYPE: u8 = 0xb0;
    /// Type byte for P2SH addresses in bech32m encoding (user-facing)
    pub const P2SH_TYPE: u8 = 0x80;
    /// Type byte for P2PQKH addresses in bech32m encoding (user-facing). Its five high bits
    /// are the first character of the data part, so such an address reads `dash1q…`.
    pub const P2PQKH_TYPE: u8 = 0x00;
    /// Type byte for P2PQSH addresses in bech32m encoding (user-facing). Such an address
    /// reads `dash1m…`.
    pub const P2PQSH_TYPE: u8 = 0xd8;

    /// Returns the appropriate HRP (Human-Readable Part) for the given network.
    ///
    /// Per DIP-0018:
    /// - Mainnet: "dash"
    /// - Testnet/Devnet/Regtest: "tdash"
    pub fn hrp_for_network(network: Network) -> &'static str {
        match network {
            Network::Mainnet => PLATFORM_HRP_MAINNET,
            Network::Testnet | Network::Devnet | Network::Regtest => PLATFORM_HRP_TESTNET,
        }
    }

    /// Encodes the PlatformAddress as a bech32m string for the specified network.
    ///
    /// The encoding follows DIP-0018:
    /// - Format: `<HRP>1<data-part>`
    /// - Data: type_byte (0xb0 for P2PKH, 0x80 for P2SH) || 20-byte hash, or
    ///   type_byte (0x00 for P2PQKH, 0xd8 for P2PQSH) || 32-byte hash
    /// - Checksum: bech32m (BIP-350)
    ///
    /// NOTE: This uses bech32m type bytes (0xb0/0x80/0x00/0xd8) for user-facing addresses,
    /// NOT the storage type bytes (0x00/0x01/0x02/0x03) used in GroveDB keys.
    ///
    /// # Example
    /// ```ignore
    /// let address = PlatformAddress::P2pkh([0xf7, 0xda, ...]);
    /// let encoded = address.to_bech32m_string(Network::Mainnet);
    /// // Returns something like "dash1k..."
    /// ```
    pub fn to_bech32m_string(&self, network: Network) -> String {
        let hrp_str = Self::hrp_for_network(network);
        let hrp = Hrp::parse(hrp_str).expect("HRP is valid");

        // Build the payload: type_byte || hash
        // Using bech32m type bytes (0xb0/0x80/0x00/0xd8), NOT storage type bytes
        // (0x00/0x01/0x02/0x03)
        let mut payload = Vec::with_capacity(1 + P2PQKH_HASH_SIZE);
        match self {
            PlatformAddress::P2pkh(hash) => {
                payload.push(Self::P2PKH_TYPE);
                payload.extend_from_slice(hash);
            }
            PlatformAddress::P2sh(hash) => {
                payload.push(Self::P2SH_TYPE);
                payload.extend_from_slice(hash);
            }
            PlatformAddress::P2pqkh(hash) => {
                payload.push(Self::P2PQKH_TYPE);
                payload.extend_from_slice(hash);
            }
            PlatformAddress::P2pqsh(hash) => {
                payload.push(Self::P2PQSH_TYPE);
                payload.extend_from_slice(hash);
            }
        }

        // Verified that this can not error
        bech32::encode::<Bech32m>(hrp, &payload).expect("encoding should succeed")
    }

    /// Decodes a bech32m-encoded Platform address string per DIP-0018.
    ///
    /// Accepts both `dash` (mainnet) and `tdash` (non-mainnet) HRPs.
    /// The address is network-agnostic; callers that need a network guard should
    /// use [`is_mainnet_bech32m`](Self::is_mainnet_bech32m) before decoding.
    ///
    /// # Returns
    /// - `Ok(PlatformAddress)` - The decoded address
    /// - `Err(ProtocolError)` - If the string is malformed or its HRP is not a
    ///   recognized platform HRP
    pub fn from_bech32m_string(s: &str) -> Result<Self, ProtocolError> {
        let (_, data) = decode_platform_bech32m(s)?;

        // Parse using bech32m type bytes (0xb0/0x80/0x00/0xd8), NOT storage type bytes. The
        // type byte says how long the hash is: 20 bytes for P2PKH and P2SH, 32 for P2PQKH and
        // P2PQSH.
        let Some((address_type, hash)) = data.split_first() else {
            return Err(ProtocolError::DecodingError(format!(
                "invalid Platform address length: expected {} or {} bytes, got 0",
                1 + ADDRESS_HASH_SIZE,
                1 + P2PQKH_HASH_SIZE
            )));
        };
        let expected_hash_size = match *address_type {
            Self::P2PKH_TYPE | Self::P2SH_TYPE => ADDRESS_HASH_SIZE,
            Self::P2PQKH_TYPE | Self::P2PQSH_TYPE => P2PQKH_HASH_SIZE,
            _ => {
                return Err(ProtocolError::DecodingError(format!(
                    "invalid address type: 0x{:02x}",
                    address_type
                )))
            }
        };
        if hash.len() != expected_hash_size {
            return Err(ProtocolError::DecodingError(format!(
                "invalid Platform address length: expected {} bytes, got {}",
                1 + expected_hash_size,
                data.len()
            )));
        }
        let invalid_hash_length =
            |_| ProtocolError::DecodingError("invalid hash length".to_string());

        match *address_type {
            Self::P2PKH_TYPE => Ok(PlatformAddress::P2pkh(
                hash.try_into().map_err(invalid_hash_length)?,
            )),
            Self::P2SH_TYPE => Ok(PlatformAddress::P2sh(
                hash.try_into().map_err(invalid_hash_length)?,
            )),
            Self::P2PQKH_TYPE => Ok(PlatformAddress::P2pqkh(
                hash.try_into().map_err(invalid_hash_length)?,
            )),
            Self::P2PQSH_TYPE => Ok(PlatformAddress::P2pqsh(
                hash.try_into().map_err(invalid_hash_length)?,
            )),
            _ => Err(ProtocolError::DecodingError(format!(
                "invalid address type: 0x{:02x}",
                address_type
            ))),
        }
    }

    /// Classifies a bech32m platform-address string as mainnet or non-mainnet.
    ///
    /// Fully decodes `s` (validating its Bech32m checksum and data part) and
    /// classifies the HRP: `dash` means mainnet, `tdash` means non-mainnet (Testnet /
    /// Devnet / Regtest — these are indistinguishable by HRP alone per DIP-0018).
    ///
    /// # Returns
    /// - `Ok(true)` - mainnet (`dash` HRP)
    /// - `Ok(false)` - non-mainnet (`tdash` HRP: Testnet/Devnet/Regtest)
    /// - `Err(ProtocolError)` - malformed address or non-platform HRP
    pub fn is_mainnet_bech32m(s: &str) -> Result<bool, ProtocolError> {
        decode_platform_bech32m(s).map(|(is_mainnet, _)| is_mainnet)
    }

    /// Converts the PlatformAddress to a dashcore Address with the specified network. `None`
    /// for a P2PQKH or a P2PQSH address: Dash Core has no address of a post-quantum key.
    pub fn to_address_with_network(&self, network: Network) -> Option<Address> {
        match self {
            PlatformAddress::P2pkh(hash) => Some(Address::new(
                network,
                Payload::PubkeyHash(PubkeyHash::from_byte_array(*hash)),
            )),
            PlatformAddress::P2sh(hash) => Some(Address::new(
                network,
                Payload::ScriptHash(ScriptHash::from_byte_array(*hash)),
            )),
            PlatformAddress::P2pqkh(_) | PlatformAddress::P2pqsh(_) => None,
        }
    }

    /// Converts the PlatformAddress to bytes for storage keys.
    /// Format: [variant_index (1 byte)] + [hash (20 bytes, or 32 for P2pqkh and P2pqsh)]
    ///
    /// Uses bincode serialization which produces: 0x00 for P2pkh, 0x01 for P2sh, 0x02 for
    /// P2pqkh, 0x03 for P2pqsh. These bytes are used as keys in GroveDB.
    pub fn to_bytes(&self) -> Vec<u8> {
        bincode::encode_to_vec(self, bincode::config::standard())
            .expect("PlatformAddress serialization cannot fail")
    }

    /// Gets a base64 string of the PlatformAddress concatenated with the nonce.
    /// This creates a unique identifier for address-based state transition inputs.
    pub fn base64_string_with_nonce(&self, nonce: AddressNonce) -> String {
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine;

        let mut bytes = self.to_bytes();
        bytes.extend_from_slice(&nonce.to_be_bytes());

        STANDARD.encode(bytes)
    }

    /// Creates a PlatformAddress from storage bytes.
    /// Format: [variant_index (1 byte)] + [hash (20 bytes, or 32 for P2pqkh and P2pqsh)]
    ///
    /// Uses bincode deserialization which expects: 0x00 for P2pkh, 0x01 for P2sh, 0x02 for
    /// P2pqkh, 0x03 for P2pqsh. Bytes after the address are ignored.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let (address, _): (Self, usize) =
            bincode::decode_from_slice_untrusted(bytes, bincode::config::standard()).map_err(
                |e| ProtocolError::DecodingError(format!("cannot decode PlatformAddress: {}", e)),
            )?;
        Ok(address)
    }

    /// Creates a PlatformAddress from bytes that are its storage bytes and nothing more: the
    /// type byte and a hash of the size of that type, 21 bytes for P2PKH and P2SH and 33 for
    /// P2PQKH and P2PQSH.
    ///
    /// [`Self::from_bytes`] reads the address the type byte names and ignores what follows,
    /// so bytes a caller means as one address can be longer than the address they decode to.
    /// Where the bytes come from outside (a client handing in an address to pay, a JSON or
    /// value form), that would pay another address than the one written, so those callers
    /// read with this.
    pub fn from_bytes_exact(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let address = Self::from_bytes(bytes)?;
        if bytes.len() != address.byte_len() {
            return Err(ProtocolError::DecodingError(format!(
                "invalid Platform address length: a {} address is {} bytes, got {}",
                address.type_name(),
                address.byte_len(),
                bytes.len()
            )));
        }
        Ok(address)
    }

    /// The size of the storage bytes of the address ([`Self::to_bytes`]): the type byte and
    /// the hash, 21 bytes for P2PKH and P2SH and 33 for P2PQKH and P2PQSH.
    pub fn byte_len(&self) -> usize {
        1 + self.hash().len()
    }

    /// An address of each type this software knows, each with an all-zero hash, in the order of
    /// their storage type bytes ([`Self::to_bytes`]): for asking a question of every type, such
    /// as when it starts ([`Self::initial_protocol_version`]) or whether a rule refuses to credit
    /// it.
    pub fn one_of_each_type() -> Vec<Self> {
        let each = vec![
            PlatformAddress::P2pkh([0; 20]),
            PlatformAddress::P2sh([0; 20]),
            PlatformAddress::P2pqkh([0; 32]),
            PlatformAddress::P2pqsh([0; 32]),
        ];
        // Names every variant, so a type added later does not compile until it is listed above.
        for address in &each {
            match address {
                PlatformAddress::P2pkh(_)
                | PlatformAddress::P2sh(_)
                | PlatformAddress::P2pqkh(_)
                | PlatformAddress::P2pqsh(_) => {}
            }
        }
        each
    }

    /// The name of the address type: "P2PKH", "P2SH", "P2PQKH" or "P2PQSH".
    pub fn type_name(&self) -> &'static str {
        match self {
            PlatformAddress::P2pkh(_) => "P2PKH",
            PlatformAddress::P2sh(_) => "P2SH",
            PlatformAddress::P2pqkh(_) => "P2PQKH",
            PlatformAddress::P2pqsh(_) => "P2PQSH",
        }
    }

    /// Returns the hash portion of the address: 20 bytes for P2PKH and P2SH, 32 for P2PQKH
    /// and P2PQSH
    pub fn hash(&self) -> &[u8] {
        match self {
            PlatformAddress::P2pkh(hash) => hash,
            PlatformAddress::P2sh(hash) => hash,
            PlatformAddress::P2pqkh(hash) => hash,
            PlatformAddress::P2pqsh(hash) => hash,
        }
    }

    /// The protocol version the address type exists from: 11, with platform addresses, for
    /// the two types they started with, and 16 for P2PQKH and P2PQSH. A transition that names an address
    /// of the type is not active before it, so no such address holds credits earlier. The
    /// match is exhaustive on purpose: an address type added later does not compile until it
    /// says when it starts.
    pub fn initial_protocol_version(&self) -> ProtocolVersion {
        match self {
            PlatformAddress::P2pkh(_) | PlatformAddress::P2sh(_) => {
                ADDRESS_FUNDS_INITIAL_PROTOCOL_VERSION
            }
            PlatformAddress::P2pqkh(_) | PlatformAddress::P2pqsh(_) => {
                POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION
            }
        }
    }

    /// Returns true if this is a P2PKH address
    pub fn is_p2pkh(&self) -> bool {
        matches!(self, PlatformAddress::P2pkh(_))
    }

    /// Returns true if this is a P2SH address
    pub fn is_p2sh(&self) -> bool {
        matches!(self, PlatformAddress::P2sh(_))
    }

    /// Returns true if this is a P2PQKH address
    pub fn is_p2pqkh(&self) -> bool {
        matches!(self, PlatformAddress::P2pqkh(_))
    }

    /// Returns true if this is a P2PQSH address
    pub fn is_p2pqsh(&self) -> bool {
        matches!(self, PlatformAddress::P2pqsh(_))
    }

    /// Verifies that the provided witness matches this address and that signatures are valid.
    ///
    /// For P2PKH addresses:
    /// - The witness must be `AddressWitness::P2pkh`
    /// - The public key must hash to this address
    /// - The signature must be valid for the signable bytes
    ///
    /// For P2SH addresses:
    /// - The witness must be `AddressWitness::P2sh`
    /// - The redeem script must hash to this address
    /// - For multisig scripts: M valid signatures must be provided for the signable bytes
    ///
    /// For P2PQKH addresses:
    /// - The witness must be `AddressWitness::P2pqkh`, which carries the public key: the key
    ///   type and the key must hash to this address, and the signature must be valid for the
    ///   signable bytes under the context string of the witness's form. The key type is
    ///   `ML_DSA_65`, `SLH_DSA_SHA2_128S` or `ML_DSA_65_ECDSA_P384`; with the last, both halves
    ///   of the signature must be valid
    /// - Or the witness is `AddressWitness::P2pqkhStoredKey`, which leaves the public key
    ///   out: a public key must be stored for the address (`stored_public_key`), the key type
    ///   the witness names must be the stored key's, and the signature must be valid for the
    ///   signable bytes with the stored key. The stored key is NOT hashed to the address
    ///   here: see `stored_public_key` below
    ///
    /// For P2PQSH addresses:
    /// - The witness must be `AddressWitness::P2pqsh`, which lists every key of the set
    /// - The set must be one an address can be spent from (`AddressKeySet::new`): its size,
    ///   its threshold, its key types (`ML_DSA_65`, `SLH_DSA_SHA2_128S` and
    ///   `ML_DSA_65_ECDSA_P384`), no key twice, and a largest witness that fits in a state
    ///   transition
    /// - The threshold and the keys must hash to this address
    /// - Exactly `threshold` of the keys must sign, each with a signature valid for the
    ///   signable bytes under the context string that names this set
    ///   (`P2PQSH_SIGNING_CONTEXT` followed by the hash of this address)
    ///
    /// # Arguments
    /// * `witness` - The witness containing signature(s) and either a public key (P2PKH) or redeem script (P2SH)
    /// * `stored_public_key` - The public key state holds for this address, when the caller
    ///   has read one. Only an `AddressWitness::P2pqkhStoredKey` witness reads it, and it does
    ///   not verify without it; a caller with no state at hand passes `None`. The caller
    ///   vouches that this is the key stored under this address: Drive stores a key only
    ///   under the address it hashes to, so it is trusted as an identity's key read from
    ///   state is, and a key of any other origin must not be passed
    /// * `signable_bytes` - The data that was signed (will be double-SHA256 hashed internally)
    /// * `platform_version` - Selects `verify_hash_signature` for a P2PKH witness: from protocol
    ///   version 15 a high-S signature and a header naming an uncompressed key are refused.
    ///
    /// # Returns
    /// * `Ok(AddressWitnessVerificationOperations)` - Operations performed if verification succeeds
    /// * `Err(ProtocolError::UnknownVersionMismatch)` if this build does not know the selected
    ///   `verify_hash_signature` version
    /// * `Err(ProtocolError)` of another kind if verification fails
    pub fn verify_bytes_against_witness(
        &self,
        witness: &AddressWitness,
        stored_public_key: Option<&AddressPublicKey>,
        signable_bytes: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<AddressWitnessVerificationOperations, ProtocolError> {
        match (self, witness) {
            (PlatformAddress::P2pkh(pubkey_hash), AddressWitness::P2pkh { signature }) => {
                // Use verify_hash_signature which:
                // 1. Computes double_sha256(signable_bytes)
                // 2. Recovers the public key from the signature
                // 3. Verifies Hash160(recovered_pubkey) matches pubkey_hash
                //
                // This saves 33 bytes per witness (no need to include pubkey)
                // at a ~4% CPU cost increase (recovery vs verify).
                let data_hash = dashcore::signer::double_sha(signable_bytes);
                ecdsa::verify_hash_signature(
                    &data_hash,
                    signature.as_slice(),
                    pubkey_hash,
                    platform_version,
                )?
                .map_err(|e| {
                    ProtocolError::AddressWitnessError(format!(
                        "P2PKH signature verification failed: {}",
                        e
                    ))
                })?;

                Ok(AddressWitnessVerificationOperations::for_p2pkh(
                    signable_bytes.len(),
                ))
            }
            (
                PlatformAddress::P2sh(script_hash),
                AddressWitness::P2sh {
                    signatures,
                    redeem_script,
                },
            ) => {
                // First verify the redeem script hashes to the address
                let script = ScriptBuf::from_bytes(redeem_script.to_vec());
                let computed_hash = script.script_hash();
                if computed_hash.as_byte_array() != script_hash {
                    return Err(ProtocolError::AddressWitnessError(format!(
                        "Script hash {} does not match address hash {}",
                        hex::encode(computed_hash.as_byte_array()),
                        hex::encode(script_hash)
                    )));
                }

                // Parse the redeem script to extract public keys and threshold
                // Expected format for multisig: OP_M <pubkey1> <pubkey2> ... <pubkeyN> OP_N OP_CHECKMULTISIG
                let (threshold, pubkeys) = Self::parse_multisig_script(&script)?;

                // Filter out empty signatures (OP_0 placeholders for CHECKMULTISIG bug)
                let valid_signatures: Vec<_> = signatures
                    .iter()
                    .filter(|sig| !sig.is_empty() && sig.as_slice() != [0x00])
                    .collect();

                if valid_signatures.len() < threshold {
                    return Err(ProtocolError::AddressWitnessError(format!(
                        "Not enough signatures: got {}, need {}",
                        valid_signatures.len(),
                        threshold
                    )));
                }

                // Verify signatures against public keys
                // In standard multisig, signatures must match public keys in order
                let mut sig_idx = 0;
                let mut pubkey_idx = 0;
                let mut matched = 0;
                let mut signature_verifications: u16 = 0;

                let signable_bytes_hash = sha256d::Hash::hash(signable_bytes).to_byte_array();

                while sig_idx < valid_signatures.len() && pubkey_idx < pubkeys.len() {
                    signature_verifications += 1;

                    let sig = sign_message::from_slice(valid_signatures[sig_idx].as_slice())
                        .and_then(|signature| signature.signature().map_err(Into::into))
                        .map_err(|e| {
                            ProtocolError::AddressWitnessError(format!(
                                "Invalid signature format: {}",
                                e
                            ))
                        })?;

                    let pub_key = PublicKey::from_slice(&pubkeys[pubkey_idx]).map_err(|e| {
                        ProtocolError::AddressWitnessError(format!("Invalid public key: {}", e))
                    })?;

                    if ecdsa::verify_digest(&pub_key.inner, &signable_bytes_hash, sig).is_ok() {
                        matched += 1;
                        sig_idx += 1;
                    }
                    pubkey_idx += 1;
                }

                if matched >= threshold {
                    Ok(AddressWitnessVerificationOperations::for_p2sh_multisig(
                        signature_verifications,
                        signable_bytes.len(),
                    ))
                } else {
                    Err(ProtocolError::AddressWitnessError(format!(
                        "Not enough valid signatures: verified {}, need {}",
                        matched, threshold
                    )))
                }
            }
            (
                PlatformAddress::P2pqkh(address_hash),
                AddressWitness::P2pqkh {
                    key_type,
                    public_key,
                    signature,
                    store_public_key,
                },
            ) => {
                // The key type is one an address may use and the key has its size, or there
                // is nothing to hash.
                let public_key = AddressPublicKey::of_size(*key_type, public_key.clone())?;
                // The hash before the signature: a key that is not this address's costs one
                // SHA-256 and no signature verification.
                if &public_key.hash() != address_hash {
                    return Err(ProtocolError::AddressWitnessError(format!(
                        "the public key of the witness does not hash to the address {}",
                        hex::encode(address_hash)
                    )));
                }
                let form = if *store_public_key {
                    P2pqkhWitnessForm::CarriesPublicKeyToStore
                } else {
                    P2pqkhWitnessForm::CarriesPublicKey
                };
                public_key
                    .verify_witness_signature(form, signable_bytes, signature.as_slice())
                    .map_err(|e| {
                        ProtocolError::AddressWitnessError(format!(
                            "P2PQKH signature verification failed: {}",
                            e
                        ))
                    })?;

                Ok(AddressWitnessVerificationOperations::for_p2pqkh(
                    &public_key,
                ))
            }
            (
                PlatformAddress::P2pqkh(address_hash),
                AddressWitness::P2pqkhStoredKey {
                    key_type,
                    signature,
                },
            ) => {
                let Some(stored_public_key) = stored_public_key else {
                    return Err(ProtocolError::AddressWitnessError(format!(
                        "the witness leaves the public key out and none is stored for the address {}",
                        hex::encode(address_hash)
                    )));
                };
                if stored_public_key.key_type() != *key_type {
                    return Err(ProtocolError::AddressWitnessError(format!(
                        "the witness names a {} key and the key stored for the address is a {} key",
                        key_type,
                        stored_public_key.key_type()
                    )));
                }
                // The stored key is not hashed to the address again: it is the key state
                // holds for this address, and Drive stores a key only under the address it
                // hashes to (`store_address_public_key_operations`). A spend with the stored
                // key hashes nothing, and is charged for no hash.
                stored_public_key
                    .verify_witness_signature(
                        P2pqkhWitnessForm::UsesStoredPublicKey,
                        signable_bytes,
                        signature.as_slice(),
                    )
                    .map_err(|e| {
                        ProtocolError::AddressWitnessError(format!(
                            "P2PQKH signature verification failed: {}",
                            e
                        ))
                    })?;

                Ok(AddressWitnessVerificationOperations::for_p2pqkh_stored_key(
                    stored_public_key,
                ))
            }
            (PlatformAddress::P2pqsh(address_hash), AddressWitness::P2pqsh { threshold, keys }) => {
                // The size of the set before anything is hashed, so that a witness listing
                // more keys than a set may hold costs nothing.
                AddressKeySet::check_key_count(keys.len(), platform_version)?;
                // The hash each key of the set is committed to by: given for a key that does
                // not sign, and taken of the public key of one that does.
                let mut public_key_hash_blocks = 0u16;
                let mut set_keys = Vec::with_capacity(keys.len());
                for key in keys {
                    let key_hash = match key {
                        P2pqshKeyWitness::Hash { key_hash, .. } => key_hash.to_buffer(),
                        P2pqshKeyWitness::Signature {
                            key_type,
                            public_key,
                            ..
                        } => {
                            public_key_hash_blocks = public_key_hash_blocks.saturating_add(
                                sha256_blocks(AddressKeySet::key_hashed_size(public_key.len())),
                            );
                            AddressKeySet::key_hash_of_size(*key_type, public_key.as_slice())?
                        }
                    };
                    set_keys.push(AddressKeySetKey {
                        key_type: key.key_type(),
                        key_hash,
                    });
                }
                // The rules of a set: its threshold, its key types, no key twice, and a
                // largest witness that fits in a state transition.
                let key_set = AddressKeySet::new(*threshold, set_keys, platform_version)?;
                // The hash before any signature: a set that is not this address's costs its
                // hashing and no signature verification.
                if &key_set.hash() != address_hash {
                    return Err(ProtocolError::AddressWitnessError(format!(
                        "the key set of the witness does not hash to the address {}",
                        hex::encode(address_hash)
                    )));
                }
                let signing_keys = keys.iter().filter(|key| key.signs()).count();
                if signing_keys != usize::from(*threshold) {
                    return Err(ProtocolError::AddressWitnessError(format!(
                        "{signing_keys} keys of the set sign, its threshold is {threshold}: exactly that many sign"
                    )));
                }

                let mut operations = AddressWitnessVerificationOperations {
                    public_key_hash_blocks: public_key_hash_blocks
                        .saturating_add(sha256_blocks(key_set.hashed_size())),
                    ..Default::default()
                };
                for key in keys {
                    let P2pqshKeyWitness::Signature {
                        key_type,
                        public_key,
                        signature,
                    } = key
                    else {
                        continue;
                    };
                    // Under the context string that names this set: its address hash, which
                    // the set was just shown to hash to.
                    AddressKeySet::verify_signature(
                        *key_type,
                        public_key.as_slice(),
                        address_hash,
                        signable_bytes,
                        signature.as_slice(),
                    )
                    .map_err(|e| {
                        ProtocolError::AddressWitnessError(format!(
                            "P2PQSH signature verification failed: {}",
                            e
                        ))
                    })?;
                    operations.count_key_set_signature(*key_type);
                }

                Ok(operations)
            }
            // A witness of another address type than the address is.
            (
                PlatformAddress::P2pkh(_),
                AddressWitness::P2sh { .. }
                | AddressWitness::P2pqkh { .. }
                | AddressWitness::P2pqkhStoredKey { .. }
                | AddressWitness::P2pqsh { .. },
            ) => Err(Self::witness_of_another_address_type(
                "P2PKH", "P2pkh", witness,
            )),
            (
                PlatformAddress::P2sh(_),
                AddressWitness::P2pkh { .. }
                | AddressWitness::P2pqkh { .. }
                | AddressWitness::P2pqkhStoredKey { .. }
                | AddressWitness::P2pqsh { .. },
            ) => Err(Self::witness_of_another_address_type(
                "P2SH", "P2sh", witness,
            )),
            (
                PlatformAddress::P2pqkh(_),
                AddressWitness::P2pkh { .. }
                | AddressWitness::P2sh { .. }
                | AddressWitness::P2pqsh { .. },
            ) => Err(Self::witness_of_another_address_type(
                "P2PQKH", "P2pqkh", witness,
            )),
            (
                PlatformAddress::P2pqsh(_),
                AddressWitness::P2pkh { .. }
                | AddressWitness::P2sh { .. }
                | AddressWitness::P2pqkh { .. }
                | AddressWitness::P2pqkhStoredKey { .. },
            ) => Err(Self::witness_of_another_address_type(
                "P2PQSH", "P2pqsh", witness,
            )),
        }
    }

    /// The error of a witness that is of another address type than the address it is for.
    fn witness_of_another_address_type(
        address_type: &str,
        required: &str,
        witness: &AddressWitness,
    ) -> ProtocolError {
        ProtocolError::AddressWitnessError(format!(
            "{address_type} address requires {required} witness, got {}",
            witness.kind_name()
        ))
    }

    /// Parses a multisig redeem script and extracts the threshold (M) and public keys.
    ///
    /// Expected format: OP_M <pubkey1> <pubkey2> ... <pubkeyN> OP_N OP_CHECKMULTISIG
    ///
    /// # Supported Scripts
    ///
    /// Currently only standard bare multisig scripts are supported. Other P2SH script types
    /// (timelocks, hash puzzles, custom scripts) are not supported and will return an error.
    ///
    /// Full script execution would require either:
    /// - Using the `bitcoinconsensus` library with a synthetic spending transaction
    /// - Implementing a complete script interpreter
    ///
    /// For Platform's authorization use cases, multisig is the primary expected P2SH pattern.
    fn parse_multisig_script(script: &ScriptBuf) -> Result<(usize, Vec<Vec<u8>>), ProtocolError> {
        use dashcore::blockdata::opcodes::all::*;

        let mut instructions = script.instructions();
        let mut pubkeys = Vec::new();

        // First instruction should be OP_M (threshold)
        let threshold = match instructions.next() {
            Some(Ok(dashcore::blockdata::script::Instruction::Op(op))) => {
                let byte = op.to_u8();
                if byte >= OP_PUSHNUM_1.to_u8() && byte <= OP_PUSHNUM_16.to_u8() {
                    (byte - OP_PUSHNUM_1.to_u8() + 1) as usize
                } else {
                    return Err(ProtocolError::AddressWitnessError(format!(
                        "Unsupported P2SH script type: only standard multisig (OP_M ... OP_N OP_CHECKMULTISIG) is supported. \
                         First opcode was 0x{:02x}, expected OP_1 through OP_16",
                        byte
                    )));
                }
            }
            Some(Ok(dashcore::blockdata::script::Instruction::PushBytes(_))) => {
                return Err(ProtocolError::AddressWitnessError(
                    "Unsupported P2SH script type: only standard multisig is supported. \
                     Script starts with a data push instead of OP_M threshold."
                        .to_string(),
                ))
            }
            Some(Err(e)) => {
                return Err(ProtocolError::AddressWitnessError(format!(
                    "Error parsing P2SH script: {:?}",
                    e
                )))
            }
            None => {
                return Err(ProtocolError::AddressWitnessError(
                    "Empty P2SH redeem script".to_string(),
                ))
            }
        };

        // Read public keys until we hit OP_N
        loop {
            match instructions.next() {
                Some(Ok(dashcore::blockdata::script::Instruction::PushBytes(bytes))) => {
                    // Only compressed public keys (33 bytes) are allowed
                    let len = bytes.len();
                    if len != 33 {
                        return Err(ProtocolError::UncompressedPublicKeyNotAllowedError(
                            crate::consensus::signature::UncompressedPublicKeyNotAllowedError::new(
                                len,
                            ),
                        ));
                    }
                    pubkeys.push(bytes.as_bytes().to_vec());
                }
                Some(Ok(dashcore::blockdata::script::Instruction::Op(op))) => {
                    let byte = op.to_u8();
                    if byte >= OP_PUSHNUM_1.to_u8() && byte <= OP_PUSHNUM_16.to_u8() {
                        // This is OP_N, the total number of keys
                        let n = (byte - OP_PUSHNUM_1.to_u8() + 1) as usize;
                        if pubkeys.len() != n {
                            return Err(ProtocolError::AddressWitnessError(format!(
                                "Multisig script declares {} keys but contains {}",
                                n,
                                pubkeys.len()
                            )));
                        }
                        break;
                    } else if op == OP_CHECKMULTISIG || op == OP_CHECKMULTISIGVERIFY {
                        // Hit CHECKMULTISIG without seeing OP_N - malformed
                        return Err(ProtocolError::AddressWitnessError(
                            "Malformed multisig script: OP_CHECKMULTISIG before OP_N".to_string(),
                        ));
                    } else {
                        return Err(ProtocolError::AddressWitnessError(format!(
                            "Unsupported opcode 0x{:02x} in P2SH script. Only standard multisig is supported.",
                            byte
                        )));
                    }
                }
                Some(Err(e)) => {
                    return Err(ProtocolError::AddressWitnessError(format!(
                        "Error parsing multisig script: {:?}",
                        e
                    )))
                }
                None => {
                    return Err(ProtocolError::AddressWitnessError(
                        "Incomplete multisig script: unexpected end before OP_N".to_string(),
                    ))
                }
            }
        }

        // Validate threshold
        if threshold > pubkeys.len() {
            return Err(ProtocolError::AddressWitnessError(format!(
                "Invalid multisig: threshold {} exceeds number of keys {}",
                threshold,
                pubkeys.len()
            )));
        }

        // Next should be OP_CHECKMULTISIG
        match instructions.next() {
            Some(Ok(dashcore::blockdata::script::Instruction::Op(op))) => {
                if op == OP_CHECKMULTISIG {
                    // Standard multisig - verify script is complete
                    if instructions.next().is_some() {
                        return Err(ProtocolError::AddressWitnessError(
                            "Multisig script has extra data after OP_CHECKMULTISIG".to_string(),
                        ));
                    }
                    Ok((threshold, pubkeys))
                } else if op == OP_CHECKMULTISIGVERIFY {
                    Err(ProtocolError::AddressWitnessError(
                        "OP_CHECKMULTISIGVERIFY is not supported, only OP_CHECKMULTISIG"
                            .to_string(),
                    ))
                } else {
                    Err(ProtocolError::AddressWitnessError(format!(
                        "Expected OP_CHECKMULTISIG, got opcode 0x{:02x}",
                        op.to_u8()
                    )))
                }
            }
            _ => Err(ProtocolError::AddressWitnessError(
                "Invalid multisig script: expected OP_CHECKMULTISIG after OP_N".to_string(),
            )),
        }
    }
}

impl std::fmt::Display for PlatformAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}({})", self.type_name(), hex::encode(self.hash()))
    }
}

/// Error type for parsing a bech32m-encoded Platform address
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformAddressParseError(pub String);

impl std::fmt::Display for PlatformAddressParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for PlatformAddressParseError {}

impl FromStr for PlatformAddress {
    type Err = PlatformAddressParseError;

    /// Parses a bech32m-encoded Platform address string.
    ///
    /// This accepts addresses with either mainnet ("dash") or testnet ("tdash") HRP.
    ///
    /// # Example
    /// ```ignore
    /// let address: PlatformAddress = "dash1k...".parse()?;
    /// ```
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_bech32m_string(s).map_err(|e| PlatformAddressParseError(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dashcore::blockdata::opcodes::all::*;
    use dashcore::PublicKey;
    use platform_value::BinaryData;
    use secp256k1::{PublicKey as RawPublicKey, SecretKey as RawSecretKey};

    /// All non-mainnet networks share the `tdash` HRP (DIP-0018), so an address parsed from a
    /// bech32m string can only ever report Mainnet or Testnet — never Devnet/Regtest. Network
    /// checks against a parsed address MUST therefore compare HRPs, not raw `Network` values
    /// (`PlatformWallet::shielded_unshield_to` relies on this; comparing raw networks made every
    /// unshield fail on devnet wallets).
    #[test]
    fn hrp_is_shared_across_all_non_mainnet_networks() {
        let testnet = PlatformAddress::hrp_for_network(Network::Testnet);
        assert_eq!(testnet, PLATFORM_HRP_TESTNET);
        assert_eq!(PlatformAddress::hrp_for_network(Network::Devnet), testnet);
        assert_eq!(PlatformAddress::hrp_for_network(Network::Regtest), testnet);
        assert_ne!(
            PlatformAddress::hrp_for_network(Network::Mainnet),
            testnet,
            "mainnet must use a distinct HRP"
        );
    }

    /// Helper to create a keypair from a 32-byte seed
    fn create_keypair(seed: [u8; 32]) -> (RawSecretKey, PublicKey) {
        let secret_key = RawSecretKey::from_secret_bytes(seed).expect("valid secret key");
        let raw_public_key = RawPublicKey::from_secret_key(&secret_key);
        let public_key = PublicKey::new(raw_public_key);
        (secret_key, public_key)
    }

    /// Helper to sign data with a secret key
    fn sign_data(data: &[u8], secret_key: &RawSecretKey) -> Vec<u8> {
        dashcore::signer::sign(data, secret_key.as_secret_bytes())
            .expect("signing should succeed")
            .to_vec()
    }

    /// Creates a standard multisig redeem script: OP_M <pubkey1> ... <pubkeyN> OP_N OP_CHECKMULTISIG
    fn create_multisig_script(threshold: u8, pubkeys: &[PublicKey]) -> Vec<u8> {
        let mut script = Vec::new();

        // OP_M (threshold)
        script.push(OP_PUSHNUM_1.to_u8() + threshold - 1);

        // Push each public key (33 bytes each for compressed)
        for pubkey in pubkeys {
            let bytes = pubkey.to_bytes();
            script.push(bytes.len() as u8); // push length
            script.extend_from_slice(&bytes);
        }

        // OP_N (total keys)
        script.push(OP_PUSHNUM_1.to_u8() + pubkeys.len() as u8 - 1);

        // OP_CHECKMULTISIG
        script.push(OP_CHECKMULTISIG.to_u8());

        script
    }

    #[test]
    fn test_platform_address_from_private_key() {
        // Create a keypair
        let seed = [1u8; 32];
        let (secret_key, public_key) = create_keypair(seed);

        // Create PrivateKey from the secret key
        let private_key =
            PrivateKey::from_byte_array(secret_key.as_secret_bytes(), Network::Testnet)
                .expect("valid test secret key");

        // Derive address using From<&PrivateKey>
        let address_from_private = PlatformAddress::from(&private_key);

        // Derive address manually using pubkey_hash() which computes Hash160(pubkey)
        // Hash160 = RIPEMD160(SHA256(x)), the standard Bitcoin P2PKH derivation
        let pubkey_hash = public_key.pubkey_hash();
        let address_from_pubkey = PlatformAddress::P2pkh(*pubkey_hash.as_byte_array());

        // Both addresses should be identical
        assert_eq!(
            address_from_private, address_from_pubkey,
            "Address derived from private key should match Hash160(compressed_pubkey)"
        );

        // Verify it's a P2PKH address
        assert!(address_from_private.is_p2pkh());
    }

    #[test]
    fn test_p2pkh_verify_signature_success() {
        // Create a keypair
        let seed = [1u8; 32];
        let (secret_key, public_key) = create_keypair(seed);

        // Create P2PKH address from public key hash
        let pubkey_hash = public_key.pubkey_hash();
        let address = PlatformAddress::P2pkh(*pubkey_hash.as_byte_array());

        // Data to sign
        let signable_bytes = b"test message for P2PKH verification";

        // Sign the data
        let signature = sign_data(signable_bytes, &secret_key);

        // Create witness (only signature needed - public key is recovered)
        let witness = AddressWitness::P2pkh {
            signature: BinaryData::new(signature),
        };

        // Verify should succeed
        let result = address.verify_bytes_against_witness(
            &witness,
            None,
            signable_bytes,
            PlatformVersion::latest(),
        );
        assert!(
            result.is_ok(),
            "P2PKH verification should succeed: {:?}",
            result
        );
    }

    #[test]
    fn test_p2pkh_verify_wrong_signature_fails() {
        // Create a keypair
        let seed = [1u8; 32];
        let (secret_key, public_key) = create_keypair(seed);

        // Create P2PKH address from public key hash
        let pubkey_hash = public_key.pubkey_hash();
        let address = PlatformAddress::P2pkh(*pubkey_hash.as_byte_array());

        // Sign different data than what we verify
        let sign_bytes = b"original message";
        let verify_bytes = b"different message";
        let signature = sign_data(sign_bytes, &secret_key);

        // Create witness with signature for different data
        let witness = AddressWitness::P2pkh {
            signature: BinaryData::new(signature),
        };

        // Verify should fail (recovered pubkey won't match because message differs)
        let result = address.verify_bytes_against_witness(
            &witness,
            None,
            verify_bytes,
            PlatformVersion::latest(),
        );
        assert!(
            result.is_err(),
            "P2PKH verification should fail with wrong data"
        );
    }

    #[test]
    fn test_p2pkh_verify_wrong_key_fails() {
        // Create two keypairs
        let seed1 = [1u8; 32];
        let seed2 = [2u8; 32];
        let (_secret_key1, public_key1) = create_keypair(seed1);
        let (secret_key2, _public_key2) = create_keypair(seed2);

        // Create P2PKH address from public key 1's hash
        let pubkey_hash = public_key1.pubkey_hash();
        let address = PlatformAddress::P2pkh(*pubkey_hash.as_byte_array());

        // Sign with key 2 (wrong key)
        let signable_bytes = b"test message";
        let signature = sign_data(signable_bytes, &secret_key2);

        // Create witness (signature is from key 2, but address is for key 1)
        let witness = AddressWitness::P2pkh {
            signature: BinaryData::new(signature),
        };

        // Verify should fail (recovered pubkey hash won't match address)
        let result = address.verify_bytes_against_witness(
            &witness,
            None,
            signable_bytes,
            PlatformVersion::latest(),
        );
        assert!(
            result.is_err(),
            "P2PKH verification should fail when signed with wrong key"
        );
    }

    // NOTE: test_uncompressed_public_key_rejected was removed because P2PKH witnesses
    // no longer include the public key - it's recovered from the signature during verification.
    // ECDSA recovery always produces a compressed public key (33 bytes).

    #[test]
    fn test_p2sh_2_of_3_multisig_verify_success() {
        // Create 3 keypairs for 2-of-3 multisig
        let seeds: [[u8; 32]; 3] = [[1u8; 32], [2u8; 32], [3u8; 32]];
        let keypairs: Vec<_> = seeds.iter().map(|s| create_keypair(*s)).collect();
        let pubkeys: Vec<_> = keypairs.iter().map(|(_, pk)| *pk).collect();

        // Create 2-of-3 multisig redeem script
        let redeem_script = create_multisig_script(2, &pubkeys);

        // Create P2SH address from script hash
        let script_buf = ScriptBuf::from_bytes(redeem_script.clone());
        let script_hash = script_buf.script_hash();
        let address = PlatformAddress::P2sh(*script_hash.as_byte_array());

        // Data to sign
        let signable_bytes = b"test message for P2SH 2-of-3 multisig";

        // Sign with first two keys (keys 0 and 1)
        let sig0 = sign_data(signable_bytes, &keypairs[0].0);
        let sig1 = sign_data(signable_bytes, &keypairs[1].0);

        // Create witness with signatures in order
        // Note: CHECKMULTISIG requires signatures in the same order as pubkeys
        let witness = AddressWitness::P2sh {
            signatures: vec![BinaryData::new(sig0), BinaryData::new(sig1)],
            redeem_script: BinaryData::new(redeem_script),
        };

        // Verify should succeed
        let result = address.verify_bytes_against_witness(
            &witness,
            None,
            signable_bytes,
            PlatformVersion::latest(),
        );
        assert!(
            result.is_ok(),
            "P2SH 2-of-3 multisig verification should succeed: {:?}",
            result
        );
    }

    #[test]
    fn test_p2sh_2_of_3_multisig_with_keys_1_and_2_success() {
        // Create 3 keypairs for 2-of-3 multisig
        let seeds: [[u8; 32]; 3] = [[1u8; 32], [2u8; 32], [3u8; 32]];
        let keypairs: Vec<_> = seeds.iter().map(|s| create_keypair(*s)).collect();
        let pubkeys: Vec<_> = keypairs.iter().map(|(_, pk)| *pk).collect();

        // Create 2-of-3 multisig redeem script
        let redeem_script = create_multisig_script(2, &pubkeys);

        // Create P2SH address from script hash
        let script_buf = ScriptBuf::from_bytes(redeem_script.clone());
        let script_hash = script_buf.script_hash();
        let address = PlatformAddress::P2sh(*script_hash.as_byte_array());

        // Data to sign
        let signable_bytes = b"test message for P2SH 2-of-3 multisig";

        // Sign with keys 1 and 2 (different combination)
        let sig1 = sign_data(signable_bytes, &keypairs[1].0);
        let sig2 = sign_data(signable_bytes, &keypairs[2].0);

        // Create witness with signatures in order
        let witness = AddressWitness::P2sh {
            signatures: vec![BinaryData::new(sig1), BinaryData::new(sig2)],
            redeem_script: BinaryData::new(redeem_script),
        };

        // Verify should succeed
        let result = address.verify_bytes_against_witness(
            &witness,
            None,
            signable_bytes,
            PlatformVersion::latest(),
        );
        assert!(
            result.is_ok(),
            "P2SH 2-of-3 multisig with keys 1 and 2 should succeed: {:?}",
            result
        );
    }

    #[test]
    fn test_p2sh_not_enough_signatures_fails() {
        // Create 3 keypairs for 2-of-3 multisig
        let seeds: [[u8; 32]; 3] = [[1u8; 32], [2u8; 32], [3u8; 32]];
        let keypairs: Vec<_> = seeds.iter().map(|s| create_keypair(*s)).collect();
        let pubkeys: Vec<_> = keypairs.iter().map(|(_, pk)| *pk).collect();

        // Create 2-of-3 multisig redeem script
        let redeem_script = create_multisig_script(2, &pubkeys);

        // Create P2SH address from script hash
        let script_buf = ScriptBuf::from_bytes(redeem_script.clone());
        let script_hash = script_buf.script_hash();
        let address = PlatformAddress::P2sh(*script_hash.as_byte_array());

        // Data to sign
        let signable_bytes = b"test message";

        // Only sign with one key (need 2)
        let sig0 = sign_data(signable_bytes, &keypairs[0].0);

        // Create witness with only one signature
        let witness = AddressWitness::P2sh {
            signatures: vec![BinaryData::new(sig0)],
            redeem_script: BinaryData::new(redeem_script),
        };

        // Verify should fail
        let result = address.verify_bytes_against_witness(
            &witness,
            None,
            signable_bytes,
            PlatformVersion::latest(),
        );
        assert!(
            result.is_err(),
            "P2SH should fail with only 1 signature when 2 required"
        );
        assert!(
            result.unwrap_err().to_string().contains("Not enough"),
            "Error should mention not enough signatures"
        );
    }

    #[test]
    fn test_p2sh_wrong_script_hash_fails() {
        // Create 3 keypairs
        let seeds: [[u8; 32]; 3] = [[1u8; 32], [2u8; 32], [3u8; 32]];
        let keypairs: Vec<_> = seeds.iter().map(|s| create_keypair(*s)).collect();
        let pubkeys: Vec<_> = keypairs.iter().map(|(_, pk)| *pk).collect();

        // Create a redeem script
        let redeem_script = create_multisig_script(2, &pubkeys);

        // Create P2SH address with DIFFERENT hash (wrong address)
        let wrong_hash = [0xABu8; 20];
        let address = PlatformAddress::P2sh(wrong_hash);

        // Data to sign
        let signable_bytes = b"test message";

        // Sign correctly
        let sig0 = sign_data(signable_bytes, &keypairs[0].0);
        let sig1 = sign_data(signable_bytes, &keypairs[1].0);

        // Create witness
        let witness = AddressWitness::P2sh {
            signatures: vec![BinaryData::new(sig0), BinaryData::new(sig1)],
            redeem_script: BinaryData::new(redeem_script),
        };

        // Verify should fail (script doesn't hash to address)
        let result = address.verify_bytes_against_witness(
            &witness,
            None,
            signable_bytes,
            PlatformVersion::latest(),
        );
        assert!(
            result.is_err(),
            "P2SH should fail when script hash doesn't match address"
        );
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("does not match address hash"),
            "Error should mention hash mismatch"
        );
    }

    #[test]
    fn test_p2pkh_and_p2sh_together() {
        // This test simulates having both a P2PKH and P2SH output and redeeming both

        // === P2PKH Output ===
        let p2pkh_seed = [10u8; 32];
        let (p2pkh_secret, p2pkh_pubkey) = create_keypair(p2pkh_seed);
        let p2pkh_hash = p2pkh_pubkey.pubkey_hash();
        let p2pkh_address = PlatformAddress::P2pkh(*p2pkh_hash.as_byte_array());

        // === P2SH Output (2-of-3 multisig) ===
        let p2sh_seeds: [[u8; 32]; 3] = [[20u8; 32], [21u8; 32], [22u8; 32]];
        let p2sh_keypairs: Vec<_> = p2sh_seeds.iter().map(|s| create_keypair(*s)).collect();
        let p2sh_pubkeys: Vec<_> = p2sh_keypairs.iter().map(|(_, pk)| *pk).collect();
        let redeem_script = create_multisig_script(2, &p2sh_pubkeys);
        let script_buf = ScriptBuf::from_bytes(redeem_script.clone());
        let script_hash = script_buf.script_hash();
        let p2sh_address = PlatformAddress::P2sh(*script_hash.as_byte_array());

        // === Signable bytes (same for both in this test) ===
        let signable_bytes = b"combined transaction data to redeem both outputs";

        // === Redeem P2PKH ===
        let p2pkh_sig = sign_data(signable_bytes, &p2pkh_secret);
        let p2pkh_witness = AddressWitness::P2pkh {
            signature: BinaryData::new(p2pkh_sig),
        };
        let p2pkh_result = p2pkh_address.verify_bytes_against_witness(
            &p2pkh_witness,
            None,
            signable_bytes,
            PlatformVersion::latest(),
        );
        assert!(
            p2pkh_result.is_ok(),
            "P2PKH redemption should succeed: {:?}",
            p2pkh_result
        );

        // === Redeem P2SH (using keys 0 and 2) ===
        let p2sh_sig0 = sign_data(signable_bytes, &p2sh_keypairs[0].0);
        let p2sh_sig2 = sign_data(signable_bytes, &p2sh_keypairs[2].0);
        let p2sh_witness = AddressWitness::P2sh {
            signatures: vec![BinaryData::new(p2sh_sig0), BinaryData::new(p2sh_sig2)],
            redeem_script: BinaryData::new(redeem_script),
        };
        let p2sh_result = p2sh_address.verify_bytes_against_witness(
            &p2sh_witness,
            None,
            signable_bytes,
            PlatformVersion::latest(),
        );
        assert!(
            p2sh_result.is_ok(),
            "P2SH redemption should succeed: {:?}",
            p2sh_result
        );

        // Both outputs successfully redeemed!
    }

    #[test]
    fn test_witness_type_mismatch() {
        // Create P2PKH address
        let seed = [1u8; 32];
        let (_, public_key) = create_keypair(seed);
        let pubkey_hash = public_key.pubkey_hash();
        let p2pkh_address = PlatformAddress::P2pkh(*pubkey_hash.as_byte_array());

        // Create P2SH address
        let p2sh_hash = [0xABu8; 20];
        let p2sh_address = PlatformAddress::P2sh(p2sh_hash);

        let signable_bytes = b"test data";

        // Try P2SH witness on P2PKH address
        let p2sh_witness = AddressWitness::P2sh {
            signatures: vec![BinaryData::new(vec![0x30, 0x44])],
            redeem_script: BinaryData::new(vec![0x52]),
        };
        let result = p2pkh_address.verify_bytes_against_witness(
            &p2sh_witness,
            None,
            signable_bytes,
            PlatformVersion::latest(),
        );
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("P2PKH address requires P2pkh witness"));

        // Try P2PKH witness on P2SH address
        let p2pkh_witness = AddressWitness::P2pkh {
            signature: BinaryData::new(vec![0x30, 0x44]),
        };
        let result = p2sh_address.verify_bytes_against_witness(
            &p2pkh_witness,
            None,
            signable_bytes,
            PlatformVersion::latest(),
        );
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("P2SH address requires P2sh witness"));
    }

    // ========================
    // Bech32m encoding tests (DIP-0018)
    // ========================

    #[test]
    fn test_bech32m_p2pkh_mainnet_roundtrip() {
        // Test P2PKH address roundtrip on mainnet
        let hash: [u8; 20] = [
            0xf7, 0xda, 0x0a, 0x2b, 0x5c, 0xbd, 0x4f, 0xf6, 0xbb, 0x2c, 0x4d, 0x89, 0xb6, 0x7d,
            0x2f, 0x3f, 0xfe, 0xec, 0x05, 0x25,
        ];
        let address = PlatformAddress::P2pkh(hash);

        // Encode to bech32m
        let encoded = address.to_bech32m_string(Network::Mainnet);

        // Verify exact encoding
        assert_eq!(
            encoded, "dash1krma5z3ttj75la4m93xcndna9ullamq9y5e9n5rs",
            "P2PKH mainnet encoding mismatch"
        );

        // Decode and verify roundtrip
        let decoded =
            PlatformAddress::from_bech32m_string(&encoded).expect("decoding should succeed");
        assert_eq!(decoded, address);
    }

    #[test]
    fn test_bech32m_p2pkh_testnet_roundtrip() {
        // Test P2PKH address roundtrip on testnet
        let hash: [u8; 20] = [
            0xf7, 0xda, 0x0a, 0x2b, 0x5c, 0xbd, 0x4f, 0xf6, 0xbb, 0x2c, 0x4d, 0x89, 0xb6, 0x7d,
            0x2f, 0x3f, 0xfe, 0xec, 0x05, 0x25,
        ];
        let address = PlatformAddress::P2pkh(hash);

        // Encode to bech32m
        let encoded = address.to_bech32m_string(Network::Testnet);

        // Verify exact encoding
        assert_eq!(
            encoded, "tdash1krma5z3ttj75la4m93xcndna9ullamq9y5fzq2j7",
            "P2PKH testnet encoding mismatch"
        );

        // Decode and verify roundtrip
        let decoded =
            PlatformAddress::from_bech32m_string(&encoded).expect("decoding should succeed");
        assert_eq!(decoded, address);
    }

    #[test]
    fn test_bech32m_p2sh_mainnet_roundtrip() {
        // Test P2SH address roundtrip on mainnet
        let hash: [u8; 20] = [
            0x43, 0xfa, 0x18, 0x3c, 0xf3, 0xfb, 0x6e, 0x9e, 0x7d, 0xc6, 0x2b, 0x69, 0x2a, 0xeb,
            0x4f, 0xc8, 0xd8, 0x04, 0x56, 0x36,
        ];
        let address = PlatformAddress::P2sh(hash);

        // Encode to bech32m
        let encoded = address.to_bech32m_string(Network::Mainnet);

        // Verify exact encoding
        assert_eq!(
            encoded, "dash1sppl5xpu70aka8nacc4kj2htflydspzkxch4cad6",
            "P2SH mainnet encoding mismatch"
        );

        // Decode and verify roundtrip
        let decoded =
            PlatformAddress::from_bech32m_string(&encoded).expect("decoding should succeed");
        assert_eq!(decoded, address);
    }

    #[test]
    fn test_bech32m_p2sh_testnet_roundtrip() {
        // Test P2SH address roundtrip on testnet
        let hash: [u8; 20] = [
            0x43, 0xfa, 0x18, 0x3c, 0xf3, 0xfb, 0x6e, 0x9e, 0x7d, 0xc6, 0x2b, 0x69, 0x2a, 0xeb,
            0x4f, 0xc8, 0xd8, 0x04, 0x56, 0x36,
        ];
        let address = PlatformAddress::P2sh(hash);

        // Encode to bech32m
        let encoded = address.to_bech32m_string(Network::Testnet);

        // Verify exact encoding
        assert_eq!(
            encoded, "tdash1sppl5xpu70aka8nacc4kj2htflydspzkxc8jtru5",
            "P2SH testnet encoding mismatch"
        );

        // Decode and verify roundtrip
        let decoded =
            PlatformAddress::from_bech32m_string(&encoded).expect("decoding should succeed");
        assert_eq!(decoded, address);
    }

    #[test]
    fn test_bech32m_devnet_uses_testnet_hrp() {
        let hash: [u8; 20] = [0xAB; 20];
        let address = PlatformAddress::P2pkh(hash);

        // Devnet should use testnet HRP
        let encoded = address.to_bech32m_string(Network::Devnet);
        assert!(
            encoded.starts_with("tdash1"),
            "Devnet address should start with 'tdash1', got: {}",
            encoded
        );
    }

    #[test]
    fn test_bech32m_regtest_uses_testnet_hrp() {
        let hash: [u8; 20] = [0xAB; 20];
        let address = PlatformAddress::P2pkh(hash);

        // Regtest should use testnet HRP
        let encoded = address.to_bech32m_string(Network::Regtest);
        assert!(
            encoded.starts_with("tdash1"),
            "Regtest address should start with 'tdash1', got: {}",
            encoded
        );
    }

    #[test]
    fn test_bech32m_invalid_hrp_fails() {
        let wrong_hrp = Hrp::parse("bitcoin").unwrap();
        let payload: [u8; 21] = [0x00; 21];
        let wrong_hrp_address = bech32::encode::<Bech32m>(wrong_hrp, &payload).unwrap();

        let result = PlatformAddress::from_bech32m_string(&wrong_hrp_address);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains("not a platform address"),
            "Error should mention non-platform HRP: {}",
            err
        );
    }

    #[test]
    fn test_bech32m_invalid_checksum_fails() {
        // Create a valid address, then corrupt the checksum
        let hash: [u8; 20] = [0xAB; 20];
        let address = PlatformAddress::P2pkh(hash);
        let mut encoded = address.to_bech32m_string(Network::Mainnet);

        // Corrupt the last character (part of checksum)
        let last_char = encoded.pop().unwrap();
        let corrupted_char = if last_char == 'q' { 'p' } else { 'q' };
        encoded.push(corrupted_char);

        let result = PlatformAddress::from_bech32m_string(&encoded);
        assert!(result.is_err(), "Should fail with corrupted checksum");
    }

    #[test]
    fn should_reject_a_legacy_bech32_checksum_and_accept_bech32m() {
        // The same HRP and payload under each checksum: only Bech32m is an
        // address (DIP-0018), so one address has one spelling.
        let hrp = Hrp::parse(PLATFORM_HRP_TESTNET).unwrap();
        let mut payload = vec![PlatformAddress::P2PKH_TYPE];
        payload.extend_from_slice(&[0x11; 20]);
        let legacy = bech32::encode::<bech32::Bech32>(hrp, &payload).unwrap();
        let current = bech32::encode::<Bech32m>(hrp, &payload).unwrap();

        assert!(PlatformAddress::from_bech32m_string(&legacy).is_err());
        assert!(PlatformAddress::is_mainnet_bech32m(&legacy).is_err());
        assert_eq!(
            PlatformAddress::from_bech32m_string(&current).unwrap(),
            PlatformAddress::P2pkh([0x11; 20])
        );
        assert!(!PlatformAddress::is_mainnet_bech32m(&current).unwrap());
    }

    #[test]
    fn should_reject_non_zero_padding_bits_under_a_valid_bech32m_checksum() {
        use bech32::primitives::iter::{ByteIterExt, Fe32IterExt};
        use bech32::Fe32;

        // 21 bytes are 168 bits in 34 five-bit groups, so the last group
        // carries two padding bits. Set one and checksum the result.
        let hrp = Hrp::parse(PLATFORM_HRP_TESTNET).unwrap();
        let mut payload = vec![PlatformAddress::P2PKH_TYPE];
        payload.extend_from_slice(&[0x11; 20]);
        let mut groups: Vec<Fe32> = payload.iter().copied().bytes_to_fes().collect();
        let last = groups.pop().unwrap();
        assert_eq!(last.to_u8() & 0b11, 0, "canonical padding is zero");
        groups.push(Fe32::try_from(last.to_u8() | 0b01).unwrap());
        let padded: String = groups
            .into_iter()
            .with_checksum::<Bech32m>(&hrp)
            .chars()
            .collect();

        let err = PlatformAddress::from_bech32m_string(&padded).unwrap_err();
        assert!(err.to_string().contains("padding"), "{err}");
        assert!(PlatformAddress::is_mainnet_bech32m(&padded).is_err());

        let canonical = bech32::encode::<Bech32m>(hrp, &payload).unwrap();
        assert_eq!(
            PlatformAddress::from_bech32m_string(&canonical).unwrap(),
            PlatformAddress::P2pkh([0x11; 20])
        );
    }

    #[test]
    fn test_bech32m_invalid_type_byte_fails() {
        // Manually construct an address with invalid type byte (0x02)
        // We need to use the bech32 crate directly for this
        let hrp = Hrp::parse("dash").unwrap();
        let invalid_payload: [u8; 21] = [0x02; 21]; // type byte 0x02 is invalid
        let encoded = bech32::encode::<Bech32m>(hrp, &invalid_payload).unwrap();

        let result = PlatformAddress::from_bech32m_string(&encoded);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains("invalid address type"),
            "Error should mention invalid type: {}",
            err
        );
    }

    #[test]
    fn test_bech32m_too_short_fails() {
        // Construct an address with too few bytes
        let hrp = Hrp::parse("dash").unwrap();
        let short_payload: [u8; 10] = [0xb0; 10]; // Only 10 bytes instead of 21
        let encoded = bech32::encode::<Bech32m>(hrp, &short_payload).unwrap();

        let result = PlatformAddress::from_bech32m_string(&encoded);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains("invalid Platform address length"),
            "Error should mention invalid length: {}",
            err
        );
    }

    #[test]
    fn test_bech32m_from_str_trait() {
        // Test the FromStr trait implementation
        let hash: [u8; 20] = [
            0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66,
            0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc,
        ];
        let original = PlatformAddress::P2pkh(hash);

        // Encode and then parse via FromStr
        let encoded = original.to_bech32m_string(Network::Testnet);
        let parsed: PlatformAddress = encoded.parse().expect("parsing should succeed");

        assert_eq!(parsed, original);
    }

    #[test]
    fn test_bech32m_case_insensitive() {
        // Per DIP-0018, addresses must be lowercase or uppercase (not mixed)
        // The bech32 crate should handle this
        let hash: [u8; 20] = [0xAB; 20];
        let address = PlatformAddress::P2pkh(hash);

        let lowercase = address.to_bech32m_string(Network::Mainnet);
        let uppercase = lowercase.to_uppercase();

        // Both should decode to the same address
        let decoded_lower = PlatformAddress::from_bech32m_string(&lowercase).unwrap();
        let decoded_upper = PlatformAddress::from_bech32m_string(&uppercase).unwrap();

        assert_eq!(decoded_lower, decoded_upper);
        assert_eq!(decoded_lower, address);
    }

    #[test]
    fn test_bech32m_all_zeros_p2pkh() {
        // Edge case: all-zero hash
        let address = PlatformAddress::P2pkh([0u8; 20]);
        let encoded = address.to_bech32m_string(Network::Mainnet);
        let decoded = PlatformAddress::from_bech32m_string(&encoded).unwrap();
        assert_eq!(decoded, address);
    }

    #[test]
    fn test_bech32m_all_ones_p2sh() {
        // Edge case: all-ones hash
        let address = PlatformAddress::P2sh([0xFF; 20]);
        let encoded = address.to_bech32m_string(Network::Mainnet);
        let decoded = PlatformAddress::from_bech32m_string(&encoded).unwrap();
        assert_eq!(decoded, address);
    }

    #[test]
    fn test_hrp_for_network() {
        assert_eq!(PlatformAddress::hrp_for_network(Network::Mainnet), "dash");
        assert_eq!(PlatformAddress::hrp_for_network(Network::Testnet), "tdash");
        assert_eq!(PlatformAddress::hrp_for_network(Network::Devnet), "tdash");
        assert_eq!(PlatformAddress::hrp_for_network(Network::Regtest), "tdash");
    }

    #[test]
    fn test_storage_bytes_format() {
        // Verify that to_bytes() (using bincode) produces expected format:
        // [variant_index (1 byte)] + [hash (20 bytes)]
        // P2pkh = variant 0, P2sh = variant 1
        let p2pkh = PlatformAddress::P2pkh([0xAB; 20]);
        let p2sh = PlatformAddress::P2sh([0xCD; 20]);

        let p2pkh_bytes = p2pkh.to_bytes();
        let p2sh_bytes = p2sh.to_bytes();

        // Verify format: 21 bytes total, first byte is variant index
        assert_eq!(p2pkh_bytes.len(), 21);
        assert_eq!(p2sh_bytes.len(), 21);
        assert_eq!(p2pkh_bytes[0], 0x00, "P2pkh variant index must be 0x00");
        assert_eq!(p2sh_bytes[0], 0x01, "P2sh variant index must be 0x01");

        // Verify roundtrip through from_bytes
        let p2pkh_decoded = PlatformAddress::from_bytes(&p2pkh_bytes).unwrap();
        let p2sh_decoded = PlatformAddress::from_bytes(&p2sh_bytes).unwrap();
        assert_eq!(p2pkh_decoded, p2pkh);
        assert_eq!(p2sh_decoded, p2sh);
    }

    #[test]
    fn test_bech32m_uses_different_type_bytes_than_storage() {
        // Verify that bech32m encoding uses type bytes (0xb0/0x80)
        // while storage (bincode) uses variant indices (0x00/0x01)
        let p2pkh = PlatformAddress::P2pkh([0xAB; 20]);
        let p2sh = PlatformAddress::P2sh([0xCD; 20]);

        // Storage bytes (bincode) use variant indices 0x00/0x01
        assert_eq!(p2pkh.to_bytes()[0], 0x00);
        assert_eq!(p2sh.to_bytes()[0], 0x01);

        // Bech32m encoding uses 0xb0/0xb8 (verified by successful roundtrip)
        let p2pkh_encoded = p2pkh.to_bech32m_string(Network::Mainnet);
        let p2sh_encoded = p2sh.to_bech32m_string(Network::Mainnet);

        let p2pkh_decoded = PlatformAddress::from_bech32m_string(&p2pkh_encoded).unwrap();
        let p2sh_decoded = PlatformAddress::from_bech32m_string(&p2sh_encoded).unwrap();

        assert_eq!(p2pkh_decoded, p2pkh);
        assert_eq!(p2sh_decoded, p2sh);
    }

    #[test]
    fn test_is_mainnet_bech32m_mainnet_is_true() {
        let encoded = PlatformAddress::P2pkh([0x11; 20]).to_bech32m_string(Network::Mainnet);
        assert!(encoded.starts_with("dash1"));
        assert!(PlatformAddress::is_mainnet_bech32m(&encoded).unwrap());
    }

    #[test]
    fn test_is_mainnet_bech32m_all_non_mainnet_networks_are_false() {
        // Testnet, Devnet, and Regtest all share the `tdash` HRP, so all three
        // classify as non-mainnet (false) — the only truthful answer DIP-0018
        // allows from the address string alone.
        for network in [Network::Testnet, Network::Devnet, Network::Regtest] {
            let encoded = PlatformAddress::P2pkh([0x22; 20]).to_bech32m_string(network);
            assert!(encoded.starts_with("tdash1"), "network {network:?}");
            assert!(
                !PlatformAddress::is_mainnet_bech32m(&encoded).unwrap(),
                "network {network:?} must classify as non-mainnet"
            );
        }
    }

    #[test]
    fn test_is_mainnet_bech32m_is_case_insensitive() {
        let mainnet = PlatformAddress::P2pkh([0x33; 20])
            .to_bech32m_string(Network::Mainnet)
            .to_uppercase();
        assert!(mainnet.starts_with("DASH1"));
        assert!(PlatformAddress::is_mainnet_bech32m(&mainnet).unwrap());

        let testnet = PlatformAddress::P2pkh([0x44; 20])
            .to_bech32m_string(Network::Testnet)
            .to_uppercase();
        assert!(testnet.starts_with("TDASH1"));
        assert!(!PlatformAddress::is_mainnet_bech32m(&testnet).unwrap());
    }

    #[test]
    fn test_is_mainnet_bech32m_non_platform_hrp_errors() {
        // Valid Bitcoin bech32 address: decode succeeds, HRP "bc" triggers error.
        let err = PlatformAddress::is_mainnet_bech32m("bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4")
            .unwrap_err();
        assert!(
            err.to_string().contains("not a platform address"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_is_mainnet_bech32m_malformed_data_part_errors() {
        // `dash1!` has a valid HRP but `!` is not a bech32 character.
        // Previously this returned Ok(true) (the HRP-only check); now it must
        // return an error because bech32::decode validates the full string.
        assert!(
            PlatformAddress::is_mainnet_bech32m("dash1!").is_err(),
            "dash1! must error, not return Ok(true)"
        );
    }

    #[test]
    fn test_is_mainnet_bech32m_missing_separator_errors() {
        let err = PlatformAddress::is_mainnet_bech32m("nodelimiterhere").unwrap_err();
        // bech32::decode returns "parsing failed" for strings without separator
        assert!(
            err.to_string().contains("parsing failed") || err.to_string().contains("separator"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_is_mainnet_bech32m_empty_errors() {
        let err = PlatformAddress::is_mainnet_bech32m("").unwrap_err();
        assert!(
            err.to_string().contains("parsing failed") || err.to_string().contains("separator"),
            "unexpected error: {err}"
        );
    }

    // ========================
    // P2PQKH addresses
    // ========================

    #[test]
    fn should_store_a_p2pqkh_address_under_type_byte_2_and_its_32_byte_hash() {
        let address = PlatformAddress::P2pqkh([0xEF; 32]);
        let bytes = address.to_bytes();
        let mut expected = vec![0x02];
        expected.extend_from_slice(&[0xEF; 32]);
        assert_eq!(bytes, expected);
        assert_eq!(address.byte_len(), 33);
        assert_eq!(PlatformAddress::P2pkh([1; 20]).byte_len(), 21);
        assert_eq!(PlatformAddress::P2sh([1; 20]).byte_len(), 21);
        assert_eq!(PlatformAddress::from_bytes(&bytes).unwrap(), address);
        assert_eq!(PlatformAddress::from_bytes_exact(&bytes).unwrap(), address);
        assert_eq!(address.hash(), &[0xEF; 32]);
        assert!(address.is_p2pqkh());
        assert!(!address.is_p2pkh());
        assert!(!address.is_p2sh());
        assert_eq!(address.type_name(), "P2PQKH");
        assert_eq!(address.to_string(), format!("P2PQKH({})", "ef".repeat(32)));
        assert_eq!(address.initial_protocol_version(), 16);
        assert_eq!(
            PlatformAddress::P2pkh([1; 20]).initial_protocol_version(),
            11
        );
        assert_eq!(
            PlatformAddress::P2sh([1; 20]).initial_protocol_version(),
            11
        );
        // Dash Core has no address of a post-quantum key.
        assert_eq!(address.to_address_with_network(Network::Mainnet), None);
        assert!(PlatformAddress::P2pkh([1; 20])
            .to_address_with_network(Network::Mainnet)
            .is_some());
    }

    /// `from_bytes` reads the address its type byte names and ignores the rest, so 33 bytes
    /// under type byte 0 are a P2PKH address of the first 21. `from_bytes_exact` refuses them:
    /// a client handing in an address to pay must not have another one paid.
    #[test]
    fn should_refuse_bytes_longer_or_shorter_than_their_address_when_read_exactly() {
        let mut p2pkh_with_tail = vec![0x00];
        p2pkh_with_tail.extend_from_slice(&[0xAB; 32]);
        assert_eq!(
            PlatformAddress::from_bytes(&p2pkh_with_tail).unwrap(),
            PlatformAddress::P2pkh([0xAB; 20])
        );
        assert!(PlatformAddress::from_bytes_exact(&p2pkh_with_tail).is_err());

        let mut p2pqkh_with_tail = vec![0x02];
        p2pqkh_with_tail.extend_from_slice(&[0xAB; 33]);
        assert!(PlatformAddress::from_bytes_exact(&p2pqkh_with_tail).is_err());

        let mut short_p2pqkh = vec![0x02];
        short_p2pqkh.extend_from_slice(&[0xAB; 20]);
        assert!(PlatformAddress::from_bytes(&short_p2pqkh).is_err());
        assert!(PlatformAddress::from_bytes_exact(&short_p2pqkh).is_err());

        assert!(PlatformAddress::from_bytes_exact(&[0x04; 33]).is_err());
        assert!(PlatformAddress::from_bytes_exact(&[]).is_err());
    }

    #[test]
    fn should_encode_a_p2pqkh_address_as_bech32m_under_type_byte_0() {
        let address = PlatformAddress::P2pqkh([0x5A; 32]);
        for (network, prefix) in [
            (Network::Mainnet, "dash1q"),
            (Network::Testnet, "tdash1q"),
            (Network::Devnet, "tdash1q"),
            (Network::Regtest, "tdash1q"),
        ] {
            let encoded = address.to_bech32m_string(network);
            assert!(encoded.starts_with(prefix), "{encoded}");
            // The HRP, the separator, 53 characters of data and 6 of checksum.
            assert_eq!(encoded.len(), prefix.len() - 1 + 53 + 6);
            assert_eq!(
                PlatformAddress::from_bech32m_string(&encoded).unwrap(),
                address
            );
            assert_eq!(encoded.parse::<PlatformAddress>().unwrap(), address);
            assert_eq!(
                PlatformAddress::from_bech32m_string(&encoded.to_uppercase()).unwrap(),
                address
            );
        }
        // The payload is the type byte 0x00 and the hash.
        let hrp = Hrp::parse(PLATFORM_HRP_MAINNET).unwrap();
        let mut payload = vec![PlatformAddress::P2PQKH_TYPE];
        payload.extend_from_slice(&[0x5A; 32]);
        assert_eq!(
            bech32::encode::<Bech32m>(hrp, &payload).unwrap(),
            address.to_bech32m_string(Network::Mainnet)
        );
    }

    /// The type byte of a bech32m address says how long its hash is, and a hash of another
    /// size is refused: a 32 byte hash under a type of the earlier addresses, and a 20 byte
    /// hash under the P2PQKH type.
    #[test]
    fn should_refuse_a_bech32m_address_whose_hash_is_not_the_size_of_its_type() {
        let hrp = Hrp::parse(PLATFORM_HRP_MAINNET).unwrap();
        for (type_byte, hash_size) in [
            (PlatformAddress::P2PKH_TYPE, 32),
            (PlatformAddress::P2SH_TYPE, 32),
            (PlatformAddress::P2PQKH_TYPE, 20),
            (PlatformAddress::P2PQKH_TYPE, 31),
            (PlatformAddress::P2PQKH_TYPE, 33),
            (PlatformAddress::P2PQKH_TYPE, 0),
        ] {
            let mut payload = vec![type_byte];
            payload.extend_from_slice(&vec![0x11; hash_size]);
            let encoded = bech32::encode::<Bech32m>(hrp, &payload).unwrap();
            let error = PlatformAddress::from_bech32m_string(&encoded).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("invalid Platform address length"),
                "type byte {type_byte:#04x} with a {hash_size} byte hash: {error}"
            );
        }
        // No payload at all.
        let empty = bech32::encode::<Bech32m>(hrp, &[]).unwrap();
        assert!(PlatformAddress::from_bech32m_string(&empty).is_err());
    }

    #[test]
    fn should_derive_a_p2pqkh_address_from_its_public_key() {
        use crate::identity::KeyType;
        let public_key = AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &[7; 32])
            .expect("expected a public key");
        let address = PlatformAddress::from(&public_key);
        assert_eq!(address, PlatformAddress::P2pqkh(public_key.hash()));
        assert!(address.is_p2pqkh());
    }

    /// A P2PQKH address sorts after the two earlier types, as its variant comes after
    /// theirs. Maps of addresses, the inputs and outputs of a transition among them, are
    /// encoded in that order.
    #[test]
    fn should_order_a_p2pqkh_address_after_the_earlier_address_types() {
        let mut addresses = vec![
            PlatformAddress::P2pqkh([0x00; 32]),
            PlatformAddress::P2sh([0xFF; 20]),
            PlatformAddress::P2pkh([0xFF; 20]),
        ];
        addresses.sort();
        assert_eq!(
            addresses,
            [
                PlatformAddress::P2pkh([0xFF; 20]),
                PlatformAddress::P2sh([0xFF; 20]),
                PlatformAddress::P2pqkh([0x00; 32]),
            ]
        );
    }

    /// One address of each type, in type-byte order, each with an all-zero hash: every type
    /// this software has, and nothing else.
    #[test]
    fn should_give_one_address_of_each_type_in_type_byte_order() {
        let each = PlatformAddress::one_of_each_type();

        assert_eq!(
            each,
            [
                PlatformAddress::P2pkh([0; 20]),
                PlatformAddress::P2sh([0; 20]),
                PlatformAddress::P2pqkh([0; 32]),
                PlatformAddress::P2pqsh([0; 32]),
            ]
        );
        for (type_byte, address) in each.iter().enumerate() {
            assert_eq!(address.to_bytes()[0] as usize, type_byte, "{address}");
        }
    }

    // ========================
    // P2PQSH addresses
    // ========================

    #[test]
    fn should_store_a_p2pqsh_address_under_type_byte_3_and_write_it_with_an_m() {
        let address = PlatformAddress::P2pqsh([0xC3; 32]);
        let bytes = address.to_bytes();
        let mut expected = vec![0x03];
        expected.extend_from_slice(&[0xC3; 32]);
        assert_eq!(bytes, expected);
        assert_eq!(address.byte_len(), 33);
        assert_eq!(PlatformAddress::from_bytes_exact(&bytes).unwrap(), address);
        assert!(PlatformAddress::from_bytes_exact(&bytes[..21]).is_err());
        assert_eq!(address.hash(), &[0xC3; 32]);
        assert!(address.is_p2pqsh());
        assert!(!address.is_p2pqkh());
        assert_eq!(address.type_name(), "P2PQSH");
        assert_eq!(address.to_string(), format!("P2PQSH({})", "c3".repeat(32)));
        assert_eq!(address.initial_protocol_version(), 16);
        assert_eq!(address.to_address_with_network(Network::Mainnet), None);

        for (network, prefix) in [(Network::Mainnet, "dash1m"), (Network::Testnet, "tdash1m")] {
            let encoded = address.to_bech32m_string(network);
            assert!(encoded.starts_with(prefix), "{encoded}");
            assert_eq!(
                PlatformAddress::from_bech32m_string(&encoded).unwrap(),
                address
            );
        }
        // The same hash under the P2PQKH type is another address, in both forms.
        let p2pqkh = PlatformAddress::P2pqkh([0xC3; 32]);
        assert_ne!(p2pqkh, address);
        assert_ne!(p2pqkh.to_bytes(), bytes);
        assert_ne!(
            p2pqkh.to_bech32m_string(Network::Mainnet),
            address.to_bech32m_string(Network::Mainnet)
        );
        // A 20 byte hash under the P2PQSH type is refused.
        let hrp = Hrp::parse(PLATFORM_HRP_MAINNET).unwrap();
        let mut payload = vec![PlatformAddress::P2PQSH_TYPE];
        payload.extend_from_slice(&[0x11; 20]);
        let short = bech32::encode::<Bech32m>(hrp, &payload).unwrap();
        assert!(PlatformAddress::from_bech32m_string(&short).is_err());
        // And it sorts last, as its variant comes last.
        assert!(p2pqkh < address);
    }

    #[test]
    fn should_round_trip_a_p2pqsh_address_through_json_and_value() {
        use crate::serialization::{JsonConvertible, ValueConvertible};
        let original = PlatformAddress::P2pqsh([0xC3; 32]);
        let json = original.to_json().expect("to_json");
        assert_eq!(json, serde_json::json!(format!("03{}", "c3".repeat(32))));
        assert_eq!(
            PlatformAddress::from_json(json).expect("from_json"),
            original
        );
        let value = original.to_object().expect("to_object");
        assert_eq!(
            PlatformAddress::from_object(value).expect("from_object"),
            original
        );
    }
}
