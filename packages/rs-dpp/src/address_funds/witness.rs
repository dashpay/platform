use crate::address_funds::{
    AddressKeySet, AddressKeySetKey, AddressPublicKey, P2pqkhWitnessForm, PlatformAddress,
};
use crate::identity::KeyType;
#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
use crate::serialization::JsonConvertible;
#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
use crate::serialization::ValueConvertible;
use crate::ProtocolError;
use bincode::de::BorrowDecoder;
use bincode::enc::Encoder;
use bincode::error::{DecodeError, EncodeError};
use bincode::{Decode, DecodeUntrusted, Encode};
use core::fmt;
use platform_value::{BinaryData, Bytes32};
use platform_version::version::feature_initial_protocol_versions::{
    ADDRESS_FUNDS_INITIAL_PROTOCOL_VERSION,
    POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION,
};
use platform_version::version::ProtocolVersion;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// Maximum number of entries in a P2SH signatures vector.
/// This is 16 (max keys from OP_PUSHNUM_16) + 1 (CHECKMULTISIG dummy byte).
pub const MAX_P2SH_SIGNATURES: usize = 17;

/// One key of the set a `P2pqsh` witness spends from, as the witness hands it in.
///
/// A witness lists every key of the set, in the order the address commits to them. A key that
/// signs gives its public key and its signature; a key that does not gives the hash of its
/// public key, so its key is not revealed.
///
/// Wire shape (internally tagged on `$type`, camelCase fields):
///   `{ "$type": "hash", "keyType": <number>, "keyHash": <Bytes32> }`
///   `{ "$type": "signature", "keyType": <number>, "publicKey": <BinaryData>, "signature": <BinaryData> }`
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Ord, PartialOrd, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$type")
)]
pub enum P2pqshKeyWitness {
    /// A key of the set that does not sign this spend
    #[cfg_attr(feature = "serde-conversion", serde(rename = "hash"))]
    Hash {
        /// The type of the key
        #[cfg_attr(feature = "serde-conversion", serde(rename = "keyType"))]
        key_type: KeyType,
        /// The hash of its public key (`AddressKeySet::key_hash`)
        #[cfg_attr(feature = "serde-conversion", serde(rename = "keyHash"))]
        key_hash: Bytes32,
    },
    /// A key of the set that signs this spend
    #[cfg_attr(feature = "serde-conversion", serde(rename = "signature"))]
    Signature {
        /// The type of the key
        #[cfg_attr(feature = "serde-conversion", serde(rename = "keyType"))]
        key_type: KeyType,
        /// The encoded public key
        #[cfg_attr(feature = "serde-conversion", serde(rename = "publicKey"))]
        public_key: BinaryData,
        /// The signature over the signable bytes, under the context string that names the
        /// set: `P2PQSH_SIGNING_CONTEXT` followed by the hash of its address
        /// (`AddressKeySet::sign`)
        signature: BinaryData,
    },
}

impl P2pqshKeyWitness {
    /// The type of the key.
    pub fn key_type(&self) -> KeyType {
        match self {
            P2pqshKeyWitness::Hash { key_type, .. }
            | P2pqshKeyWitness::Signature { key_type, .. } => *key_type,
        }
    }

    /// Whether the key signs the spend.
    pub fn signs(&self) -> bool {
        matches!(self, P2pqshKeyWitness::Signature { .. })
    }
}

/// The input witness data required to spend from a PlatformAddress.
///
/// This enum captures the different spending patterns for P2PKH, P2SH and P2PQKH addresses.
///
/// Wire shape (internally tagged on `type`, camelCase variants/fields):
///   `{ "$type": "p2pkh", "signature": <BinaryData> }`
///   `{ "$type": "p2sh", "signatures": [<BinaryData>, ...], "redeemScript": <BinaryData> }`
///   `{ "$type": "p2pqkh", "keyType": <number>, "publicKey": <BinaryData>, "signature": <BinaryData>, "storePublicKey": <bool> }`
///   `{ "$type": "p2pqkhStoredKey", "keyType": <number>, "signature": <BinaryData> }`
///   `{ "$type": "p2pqsh", "threshold": <number>, "keys": [<P2pqshKeyWitness>, ...] }`
///
/// Note: `MAX_P2SH_SIGNATURES` is enforced by the bincode `Decode` path (the
/// load-bearing wire format). The serde JSON/Value deserialize path does not
/// enforce it; downstream consumers must validate signature counts before
/// re-serializing for storage.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Ord, PartialOrd, Eq)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$type")
)]
pub enum AddressWitness {
    /// P2PKH witness: recoverable signature only
    ///
    /// Used for spending from a Pay-to-Public-Key-Hash address.
    /// The public key is recovered from the signature during verification,
    /// saving 33 bytes per witness compared to including the public key.
    #[cfg_attr(feature = "serde-conversion", serde(rename = "p2pkh"))]
    P2pkh {
        /// The recoverable ECDSA signature (65 bytes with recovery byte prefix)
        signature: BinaryData, //todo change to [u8;65]
    },
    /// P2SH witness: signatures + redeem script
    ///
    /// Used for spending from a Pay-to-Script-Hash address (e.g., multisig).
    /// For a 2-of-3 multisig signed by the first and third keys, signatures would be
    /// `[sig1, sig3]` and redeem_script would be
    /// `OP_2 <pub1> <pub2> <pub3> OP_3 OP_CHECKMULTISIG`.
    #[cfg_attr(feature = "serde-conversion", serde(rename = "p2sh"))]
    P2sh {
        /// The 65-byte compact signatures, in the order of their keys in the script. From
        /// protocol version 16 exactly the script's threshold of them and nothing else; earlier
        /// versions skip empty and `[0x00]` placeholder entries and ignore entries past the
        /// signatures they need
        signatures: Vec<BinaryData>,
        /// The redeem script that hashes to the address
        #[cfg_attr(feature = "serde-conversion", serde(rename = "redeemScript"))]
        redeem_script: BinaryData,
    },
    /// P2PQKH witness that carries the public key (protocol version 16)
    ///
    /// Used for spending from a pay-to-post-quantum-key-hash address. A signature of these
    /// schemes does not give the public key back, so the witness carries it: the key type and
    /// the key hash to the address, and the signature verifies with the key. Always valid for
    /// the address, whatever is stored for it.
    #[cfg_attr(feature = "serde-conversion", serde(rename = "p2pqkh"))]
    P2pqkh {
        /// The type of the public key: a signature scheme an address may use
        /// (`AddressPublicKey::is_allowed_key_type`)
        #[cfg_attr(feature = "serde-conversion", serde(rename = "keyType"))]
        key_type: KeyType,
        /// The encoded public key
        #[cfg_attr(feature = "serde-conversion", serde(rename = "publicKey"))]
        public_key: BinaryData,
        /// The signature over the signable bytes, under the context string of the form
        /// (`P2pqkhWitnessForm`), which also binds `store_public_key`
        signature: BinaryData,
        /// Asks that the public key be stored for the address, so that later witnesses can
        /// leave it out (`P2pqkhStoredKey`). The storage of the key is paid once, as part
        /// of the fee of the transition, which is taken as its fee strategy says: when the
        /// address already has a stored key nothing is written and no storage is
        /// charged. A transition is admitted on an estimate that reads no state, so one that
        /// sets this must be able to cover the storage of the key even then: a wallet that
        /// knows the key is stored leaves this unset, or sends the short witness.
        #[cfg_attr(feature = "serde-conversion", serde(rename = "storePublicKey"))]
        store_public_key: bool,
    },
    /// P2PQKH witness that leaves the public key out (protocol version 16)
    ///
    /// Valid only when the public key of the address is stored: an earlier witness asked for
    /// that with `store_public_key`. The signature verifies with the stored key.
    #[cfg_attr(feature = "serde-conversion", serde(rename = "p2pqkhStoredKey"))]
    P2pqkhStoredKey {
        /// The type of the stored public key. It is named here so the size of the signature,
        /// the verification fee and the emergency switch of the scheme are known before the
        /// stored key is read; a witness naming another type than the stored key's is refused.
        #[cfg_attr(feature = "serde-conversion", serde(rename = "keyType"))]
        key_type: KeyType,
        /// The signature over the signable bytes, under the context string of the form
        signature: BinaryData,
    },
    /// P2PQSH witness: the key set and the signatures of `threshold` of its keys (protocol
    /// version 16)
    ///
    /// Used for spending from a pay-to-post-quantum-script-hash address, the hash of a
    /// threshold and a set of keys. The witness lists every key of the set in the order the
    /// address commits to them: the threshold and the keys hash to the address, and exactly
    /// `threshold` of the keys sign.
    #[cfg_attr(feature = "serde-conversion", serde(rename = "p2pqsh"))]
    P2pqsh {
        /// The number of keys that sign
        threshold: u8,
        /// Every key of the set, each with its signature or with the hash of its public key
        keys: Vec<P2pqshKeyWitness>,
    },
}

impl Encode for AddressWitness {
    fn encode<E: Encoder>(&self, encoder: &mut E) -> Result<(), EncodeError> {
        match self {
            AddressWitness::P2pkh { signature } => {
                0u8.encode(encoder)?;
                signature.encode(encoder)?;
            }
            AddressWitness::P2sh {
                signatures,
                redeem_script,
            } => {
                1u8.encode(encoder)?;
                signatures.encode(encoder)?;
                redeem_script.encode(encoder)?;
            }
            AddressWitness::P2pqkh {
                key_type,
                public_key,
                signature,
                store_public_key,
            } => {
                2u8.encode(encoder)?;
                key_type.encode(encoder)?;
                public_key.encode(encoder)?;
                signature.encode(encoder)?;
                store_public_key.encode(encoder)?;
            }
            AddressWitness::P2pqkhStoredKey {
                key_type,
                signature,
            } => {
                3u8.encode(encoder)?;
                key_type.encode(encoder)?;
                signature.encode(encoder)?;
            }
            AddressWitness::P2pqsh { threshold, keys } => {
                4u8.encode(encoder)?;
                threshold.encode(encoder)?;
                keys.encode(encoder)?;
            }
        }
        Ok(())
    }
}

// Share the wire schema and domain checks across both decoding APIs.
macro_rules! impl_address_witness_decode {
    ($decode:ident, $decoder:ident, $method:ident, $untrusted:expr) => {
        impl<C> bincode::$decode<C> for AddressWitness {
            fn $method<D: bincode::de::$decoder<Context = C>>(
                decoder: &mut D,
            ) -> Result<Self, DecodeError> {
                let discriminant = u8::$method(decoder)?;
                match discriminant {
                    0 => {
                        let signature = BinaryData::$method(decoder)?;
                        Ok(AddressWitness::P2pkh { signature })
                    }
                    1 => {
                        let signatures = Vec::<BinaryData>::$method(decoder)?;
                        if signatures.len() > MAX_P2SH_SIGNATURES {
                            return Err(DecodeError::OtherString(format!(
                                "P2SH signatures count {} exceeds maximum {}",
                                signatures.len(),
                                MAX_P2SH_SIGNATURES,
                            )));
                        }
                        let redeem_script = BinaryData::$method(decoder)?;
                        Ok(AddressWitness::P2sh {
                            signatures,
                            redeem_script,
                        })
                    }
                    2 => {
                        let key_type = KeyType::$method(decoder)?;
                        let public_key = BinaryData::$method(decoder)?;
                        let signature = BinaryData::$method(decoder)?;
                        let store_public_key = bool::$method(decoder)?;
                        Ok(AddressWitness::P2pqkh {
                            key_type,
                            public_key,
                            signature,
                            store_public_key,
                        })
                    }
                    3 => {
                        let key_type = KeyType::$method(decoder)?;
                        let signature = BinaryData::$method(decoder)?;
                        Ok(AddressWitness::P2pqkhStoredKey {
                            key_type,
                            signature,
                        })
                    }
                    4 => {
                        let threshold = u8::$method(decoder)?;
                        let keys = Vec::<P2pqshKeyWitness>::$method(decoder)?;
                        Ok(AddressWitness::P2pqsh { threshold, keys })
                    }
                    _ => Err(DecodeError::OtherString(format!(
                        "Invalid AddressWitness discriminant: {}",
                        discriminant
                    ))),
                }
            }
        }
    };
}
impl_address_witness_decode!(Decode, Decoder, decode, false);
impl_address_witness_decode!(DecodeUntrusted, UntrustedDecoder, decode_untrusted, true);
bincode::impl_borrow_decode_untrusted!(AddressWitness);

impl<'de, C> bincode::BorrowDecode<'de, C> for AddressWitness {
    fn borrow_decode<D: BorrowDecoder<'de, Context = C>>(
        decoder: &mut D,
    ) -> Result<Self, DecodeError> {
        let discriminant = u8::borrow_decode(decoder)?;
        match discriminant {
            0 => {
                let signature = BinaryData::borrow_decode(decoder)?;
                Ok(AddressWitness::P2pkh { signature })
            }
            1 => {
                let signatures = Vec::<BinaryData>::borrow_decode(decoder)?;
                if signatures.len() > MAX_P2SH_SIGNATURES {
                    return Err(DecodeError::OtherString(format!(
                        "P2SH signatures count {} exceeds maximum {}",
                        signatures.len(),
                        MAX_P2SH_SIGNATURES,
                    )));
                }
                let redeem_script = BinaryData::borrow_decode(decoder)?;
                Ok(AddressWitness::P2sh {
                    signatures,
                    redeem_script,
                })
            }
            2 => {
                let key_type = KeyType::borrow_decode(decoder)?;
                let public_key = BinaryData::borrow_decode(decoder)?;
                let signature = BinaryData::borrow_decode(decoder)?;
                let store_public_key = bool::borrow_decode(decoder)?;
                Ok(AddressWitness::P2pqkh {
                    key_type,
                    public_key,
                    signature,
                    store_public_key,
                })
            }
            3 => {
                let key_type = KeyType::borrow_decode(decoder)?;
                let signature = BinaryData::borrow_decode(decoder)?;
                Ok(AddressWitness::P2pqkhStoredKey {
                    key_type,
                    signature,
                })
            }
            4 => {
                let threshold = u8::borrow_decode(decoder)?;
                let keys = Vec::<P2pqshKeyWitness>::borrow_decode(decoder)?;
                Ok(AddressWitness::P2pqsh { threshold, keys })
            }
            _ => Err(DecodeError::OtherString(format!(
                "Invalid AddressWitness discriminant: {}",
                discriminant
            ))),
        }
    }
}

/// What the builder of a `P2pqsh` witness holds of one key of the set
/// ([`AddressWitness::p2pqsh_from_keys`]).
///
/// Its `Debug` form does not print a private key: `PrivateKey(<redacted>)`.
#[derive(Clone, Copy)]
pub enum P2pqshSigningKey<'a> {
    /// The private key of a key that signs: 32 bytes, or the 80 of an `ML_DSA_65_ECDSA_P384`
    /// key
    PrivateKey(&'a [u8]),
    /// The encoded public key of a key that does not sign
    PublicKey(&'a [u8]),
}

impl fmt::Debug for P2pqshSigningKey<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            P2pqshSigningKey::PrivateKey(_) => f
                .debug_tuple("PrivateKey")
                .field(&format_args!("<redacted>"))
                .finish(),
            P2pqshSigningKey::PublicKey(public_key) => {
                f.debug_tuple("PublicKey").field(public_key).finish()
            }
        }
    }
}

impl AddressWitness {
    /// Generates a unique identifier for this witness based on its contents.
    ///
    /// This is used for deduplication purposes in unique_identifiers() implementations.
    pub fn unique_id(&self) -> String {
        use base64::prelude::BASE64_STANDARD;
        use base64::Engine;

        let mut data = Vec::new();

        match self {
            AddressWitness::P2pkh { signature } => {
                data.push(0u8);
                data.extend_from_slice(signature.as_slice());
            }
            AddressWitness::P2sh {
                signatures,
                redeem_script,
            } => {
                data.push(1u8);
                data.extend_from_slice(redeem_script.as_slice());
                for sig in signatures {
                    data.extend_from_slice(sig.as_slice());
                }
            }
            AddressWitness::P2pqkh {
                key_type,
                public_key,
                signature,
                store_public_key,
            } => {
                data.push(2u8);
                data.push(*key_type as u8);
                data.push(u8::from(*store_public_key));
                data.extend_from_slice(public_key.as_slice());
                data.extend_from_slice(signature.as_slice());
            }
            AddressWitness::P2pqkhStoredKey {
                key_type,
                signature,
            } => {
                data.push(3u8);
                data.push(*key_type as u8);
                data.extend_from_slice(signature.as_slice());
            }
            AddressWitness::P2pqsh { threshold, keys } => {
                data.push(4u8);
                data.push(*threshold);
                for key in keys {
                    match key {
                        P2pqshKeyWitness::Hash { key_type, key_hash } => {
                            data.push(0u8);
                            data.push(*key_type as u8);
                            data.extend_from_slice(key_hash.as_slice());
                        }
                        P2pqshKeyWitness::Signature {
                            key_type,
                            public_key,
                            signature,
                        } => {
                            data.push(1u8);
                            data.push(*key_type as u8);
                            data.extend_from_slice(public_key.as_slice());
                            data.extend_from_slice(signature.as_slice());
                        }
                    }
                }
            }
        }

        BASE64_STANDARD.encode(&data)
    }

    /// Returns the redeem script if this is a P2SH witness
    pub fn redeem_script(&self) -> Option<&BinaryData> {
        match self {
            AddressWitness::P2pkh { .. }
            | AddressWitness::P2pqkh { .. }
            | AddressWitness::P2pqkhStoredKey { .. }
            | AddressWitness::P2pqsh { .. } => None,
            AddressWitness::P2sh { redeem_script, .. } => Some(redeem_script),
        }
    }

    /// The protocol version the kind of witness exists from: 11, with platform addresses, for
    /// the two kinds they started with, and 16 for those that spend from a `P2pqkh` or a
    /// `P2pqsh` address.
    /// A transition that carries one is not active before it. The match is exhaustive on
    /// purpose: a kind added later does not compile until it says when it starts.
    pub fn initial_protocol_version(&self) -> ProtocolVersion {
        match self {
            AddressWitness::P2pkh { .. } | AddressWitness::P2sh { .. } => {
                ADDRESS_FUNDS_INITIAL_PROTOCOL_VERSION
            }
            AddressWitness::P2pqkh { .. }
            | AddressWitness::P2pqkhStoredKey { .. }
            | AddressWitness::P2pqsh { .. } => {
                POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION
            }
        }
    }

    /// The name of the kind of witness, by the address type it spends from: "P2pkh", "P2sh",
    /// "P2pqkh" (for both forms) or "P2pqsh".
    pub fn kind_name(&self) -> &'static str {
        match self {
            AddressWitness::P2pkh { .. } => "P2pkh",
            AddressWitness::P2sh { .. } => "P2sh",
            AddressWitness::P2pqkh { .. } | AddressWitness::P2pqkhStoredKey { .. } => "P2pqkh",
            AddressWitness::P2pqsh { .. } => "P2pqsh",
        }
    }

    /// The post-quantum key types that sign this witness: the key type a `P2pqkh` witness
    /// names, in either form, and the type of each key of a `P2pqsh` witness that signs.
    /// Empty for a witness of the earlier address types, which are signed with ECDSA keys
    /// alone. The emergency switch of each of these key types gates the spend.
    ///
    /// A key of a `P2pqsh` witness of a type a set may not hold is not listed: the witness
    /// does not verify.
    pub fn post_quantum_signing_key_types(&self) -> Vec<KeyType> {
        match self {
            AddressWitness::P2pkh { .. } | AddressWitness::P2sh { .. } => Vec::new(),
            AddressWitness::P2pqkh { key_type, .. }
            | AddressWitness::P2pqkhStoredKey { key_type, .. } => vec![*key_type],
            AddressWitness::P2pqsh { keys, .. } => keys
                .iter()
                .filter(|key| key.signs() && AddressKeySet::is_allowed_key_type(key.key_type()))
                .map(P2pqshKeyWitness::key_type)
                .collect(),
        }
    }

    /// The key type a witness of a `P2pqkh` address names, in either form. `None` for a
    /// witness of the earlier address types, which are signed with ECDSA keys.
    pub fn p2pqkh_key_type(&self) -> Option<KeyType> {
        match self {
            AddressWitness::P2pkh { .. }
            | AddressWitness::P2sh { .. }
            | AddressWitness::P2pqsh { .. } => None,
            AddressWitness::P2pqkh { key_type, .. }
            | AddressWitness::P2pqkhStoredKey { key_type, .. } => Some(*key_type),
        }
    }

    /// The form of a witness of a `P2pqkh` address, which names the context string its
    /// signature is made under. `None` for a witness of the earlier address types.
    pub fn p2pqkh_form(&self) -> Option<P2pqkhWitnessForm> {
        match self {
            AddressWitness::P2pkh { .. }
            | AddressWitness::P2sh { .. }
            | AddressWitness::P2pqsh { .. } => None,
            AddressWitness::P2pqkh {
                store_public_key: false,
                ..
            } => Some(P2pqkhWitnessForm::CarriesPublicKey),
            AddressWitness::P2pqkh {
                store_public_key: true,
                ..
            } => Some(P2pqkhWitnessForm::CarriesPublicKeyToStore),
            AddressWitness::P2pqkhStoredKey { .. } => Some(P2pqkhWitnessForm::UsesStoredPublicKey),
        }
    }

    /// Whether the witness leaves the public key out, so that verifying it needs the public
    /// key stored for its address.
    pub fn uses_stored_public_key(&self) -> bool {
        matches!(self, AddressWitness::P2pqkhStoredKey { .. })
    }

    /// The public key the witness asks to have stored for its address: the key a `P2pqkh`
    /// witness carries with `store_public_key` set. `None` for every other witness.
    ///
    /// Also `None` for such a witness whose key type is not one an address may use, or whose
    /// key does not have the size of one: that witness does not verify, so the transition
    /// carrying it is never applied and has nothing stored. A key of the right size that is
    /// malformed is given, and is not stored either: its witness does not verify.
    pub fn public_key_to_store(&self) -> Option<AddressPublicKey> {
        match self {
            AddressWitness::P2pqkh {
                key_type,
                public_key,
                store_public_key: true,
                ..
            } => AddressPublicKey::of_size(*key_type, public_key.clone()).ok(),
            AddressWitness::P2pqkh {
                store_public_key: false,
                ..
            }
            | AddressWitness::P2pkh { .. }
            | AddressWitness::P2sh { .. }
            | AddressWitness::P2pqkhStoredKey { .. }
            | AddressWitness::P2pqsh { .. } => None,
        }
    }

    /// The size of the recoverable ECDSA signature of a `P2pkh` witness.
    pub const P2PKH_SIGNATURE_SIZE: usize = 65;

    /// A witness of the size the witness that spends from `address` has, with nothing signed:
    /// for working out how large a transition will be before its inputs are signed. It does
    /// not verify.
    ///
    /// For a `P2pkh` address, the size of its one witness form. For a `P2pqkh` address, the
    /// size of the witness that carries a public key of `p2pqkh_key_type`, the largest of its
    /// forms. `None` for a `P2pqkh` address without a key type an address may use, and for a
    /// `P2sh` or a `P2pqsh` address, whose witness depends on a script or a key set the
    /// address does not show.
    pub fn unsigned_placeholder(
        address: &PlatformAddress,
        p2pqkh_key_type: Option<KeyType>,
    ) -> Option<Self> {
        match address {
            PlatformAddress::P2pkh(_) => Some(AddressWitness::P2pkh {
                signature: vec![0; Self::P2PKH_SIGNATURE_SIZE].into(),
            }),
            PlatformAddress::P2pqkh(_) => {
                let key_type = p2pqkh_key_type?;
                Some(AddressWitness::P2pqkh {
                    key_type,
                    public_key: vec![0; AddressPublicKey::public_key_size(key_type)?].into(),
                    signature: vec![0; AddressPublicKey::signature_size(key_type)?].into(),
                    store_public_key: false,
                })
            }
            PlatformAddress::P2sh(_) | PlatformAddress::P2pqsh(_) => None,
        }
    }

    /// A `P2pqkh` witness that carries the public key of the `private_key` of `key_type`,
    /// signed over `signable_bytes`. The private key is 32 bytes, or for an
    /// `ML_DSA_65_ECDSA_P384` key 80.
    ///
    /// # Errors
    /// As `AddressPublicKey::from_private_key` and `AddressPublicKey::sign_witness`.
    pub fn p2pqkh_from_private_key(
        key_type: KeyType,
        private_key: &[u8],
        signable_bytes: &[u8],
        store_public_key: bool,
    ) -> Result<Self, ProtocolError> {
        let public_key = AddressPublicKey::from_private_key(key_type, private_key)?;
        Self::p2pqkh_carrying_public_key(&public_key, private_key, signable_bytes, store_public_key)
    }

    /// A `P2pqkh` witness that carries `public_key`, signed over `signable_bytes` with
    /// `private_key`, for a caller that already holds the public key of its private key and
    /// need not have it generated again ([`Self::p2pqkh_from_private_key`] generates it).
    ///
    /// The caller vouches that `public_key` is the public key of `private_key`. A witness
    /// made with another key's public key does not verify: the signature is not that key's.
    ///
    /// # Errors
    /// As `AddressPublicKey::sign_witness`.
    pub fn p2pqkh_carrying_public_key(
        public_key: &AddressPublicKey,
        private_key: &[u8],
        signable_bytes: &[u8],
        store_public_key: bool,
    ) -> Result<Self, ProtocolError> {
        let key_type = public_key.key_type();
        let form = if store_public_key {
            P2pqkhWitnessForm::CarriesPublicKeyToStore
        } else {
            P2pqkhWitnessForm::CarriesPublicKey
        };
        let signature =
            AddressPublicKey::sign_witness(key_type, private_key, form, signable_bytes)?;
        Ok(AddressWitness::P2pqkh {
            key_type,
            public_key: public_key.data().clone(),
            signature: signature.into(),
            store_public_key,
        })
    }

    /// A `P2pqkh` witness that leaves the public key out, signed over `signable_bytes` with
    /// the `private_key` of `key_type`, of the size [`Self::p2pqkh_from_private_key`] takes. It
    /// verifies only once the public key is stored for the address.
    ///
    /// # Errors
    /// As `AddressPublicKey::sign_witness`.
    pub fn p2pqkh_stored_key_from_private_key(
        key_type: KeyType,
        private_key: &[u8],
        signable_bytes: &[u8],
    ) -> Result<Self, ProtocolError> {
        let signature = AddressPublicKey::sign_witness(
            key_type,
            private_key,
            P2pqkhWitnessForm::UsesStoredPublicKey,
            signable_bytes,
        )?;
        Ok(AddressWitness::P2pqkhStoredKey {
            key_type,
            signature: signature.into(),
        })
    }

    /// Returns true if this is a P2PKH witness
    pub fn is_p2pkh(&self) -> bool {
        matches!(self, AddressWitness::P2pkh { .. })
    }

    /// Returns true if this is a P2SH witness
    pub fn is_p2sh(&self) -> bool {
        matches!(self, AddressWitness::P2sh { .. })
    }

    /// Returns true if this is a witness of a P2PQKH address, in either form
    pub fn is_p2pqkh(&self) -> bool {
        matches!(
            self,
            AddressWitness::P2pqkh { .. } | AddressWitness::P2pqkhStoredKey { .. }
        )
    }

    /// Returns true if this is a witness of a P2PQSH address
    pub fn is_p2pqsh(&self) -> bool {
        matches!(self, AddressWitness::P2pqsh { .. })
    }

    /// A `P2pqsh` witness for the set of `threshold` and `keys`, signed over `signable_bytes`
    /// by the keys given with a private key, which must number `threshold`. Each key is its
    /// key type with either its private key, when it signs (32 bytes, or the 80 of an
    /// `ML_DSA_65_ECDSA_P384` key), or its encoded public key, when it does not. Each
    /// signature names the set: it is made under the context
    /// string built from the hash of the set's address (`AddressKeySet::sign`), which is
    /// computed here from `threshold` and the keys.
    ///
    /// # Errors
    /// As `AddressKeySet::public_key_from_private_key`, `AddressKeySet::key_hash` and
    /// `AddressKeySet::sign`, and `AddressWitnessError` for more than 255 keys, which have no
    /// address. The set is not held to its rules here: a witness of a set that breaks them
    /// does not verify.
    pub fn p2pqsh_from_keys(
        threshold: u8,
        keys: &[(KeyType, P2pqshSigningKey<'_>)],
        signable_bytes: &[u8],
    ) -> Result<Self, ProtocolError> {
        // The public key of each key, and the hash the set commits to it by. The public key of
        // a key that signs is derived from its private key and goes into the witness; the one
        // given for a key that does not sign is only hashed, so it is borrowed, not copied.
        let public_keys = keys
            .iter()
            .map(|(key_type, key)| match key {
                P2pqshSigningKey::PrivateKey(private_key) => {
                    AddressKeySet::public_key_from_private_key(*key_type, private_key)
                        .map(Cow::Owned)
                }
                P2pqshSigningKey::PublicKey(public_key) => Ok(Cow::Borrowed(*public_key)),
            })
            .collect::<Result<Vec<Cow<'_, [u8]>>, ProtocolError>>()?;
        let set_keys = keys
            .iter()
            .zip(&public_keys)
            .map(|((key_type, _), public_key)| {
                Ok(AddressKeySetKey {
                    key_type: *key_type,
                    key_hash: AddressKeySet::key_hash(*key_type, public_key)?,
                })
            })
            .collect::<Result<Vec<_>, ProtocolError>>()?;
        let address_hash = AddressKeySet::hash_of_keys(threshold, &set_keys)?;
        let keys = keys
            .iter()
            .zip(public_keys)
            .zip(&set_keys)
            .map(|(((key_type, key), public_key), set_key)| match key {
                // The public key was derived, so it is owned and moves into the witness.
                P2pqshSigningKey::PrivateKey(private_key) => Ok(P2pqshKeyWitness::Signature {
                    key_type: *key_type,
                    public_key: public_key.into_owned().into(),
                    signature: AddressKeySet::sign(
                        *key_type,
                        private_key,
                        &address_hash,
                        signable_bytes,
                    )?
                    .into(),
                }),
                P2pqshSigningKey::PublicKey(_) => Ok(P2pqshKeyWitness::Hash {
                    key_type: *key_type,
                    key_hash: Bytes32::new(set_key.key_hash),
                }),
            })
            .collect::<Result<Vec<_>, ProtocolError>>()?;
        Ok(AddressWitness::P2pqsh { threshold, keys })
    }
}

#[cfg(test)]
#[allow(clippy::needless_borrows_for_generic_args)]
mod tests {
    use super::*;
    use bincode::config;

    #[test]
    fn test_p2pkh_witness_encode_decode() {
        let witness = AddressWitness::P2pkh {
            signature: BinaryData::new(vec![0x30, 0x44, 0x02, 0x20]),
        };

        let encoded = bincode::encode_to_vec(&witness, config::standard()).unwrap();
        let decoded: AddressWitness = bincode::decode_from_slice(&encoded, config::standard())
            .unwrap()
            .0;

        assert_eq!(witness, decoded);
        assert!(decoded.is_p2pkh());
        assert!(!decoded.is_p2sh());
    }

    #[test]
    fn test_p2sh_witness_encode_decode() {
        let witness = AddressWitness::P2sh {
            signatures: vec![
                BinaryData::new(vec![0x00]),                   // OP_0 placeholder
                BinaryData::new(vec![0x30, 0x44, 0x02, 0x20]), // sig1
                BinaryData::new(vec![0x30, 0x45, 0x02, 0x21]), // sig2
            ],
            redeem_script: BinaryData::new(vec![
                0x52, // OP_2
                0x21, // push 33 bytes (pubkey1)
                0x02, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12,
                0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12,
                0x12, 0x12, 0x12, 0x12, 0x12, 0x53, // OP_3
                0xae, // OP_CHECKMULTISIG
            ]),
        };

        let encoded = bincode::encode_to_vec(&witness, config::standard()).unwrap();
        let decoded: AddressWitness = bincode::decode_from_slice(&encoded, config::standard())
            .unwrap()
            .0;

        assert_eq!(witness, decoded);
        assert!(!decoded.is_p2pkh());
        assert!(decoded.is_p2sh());
    }

    #[test]
    fn test_unique_id_p2pkh() {
        let witness = AddressWitness::P2pkh {
            signature: BinaryData::new(vec![0x30, 0x44]),
        };

        let id = witness.unique_id();
        assert!(!id.is_empty());

        // Different signature should produce different ID
        let witness2 = AddressWitness::P2pkh {
            signature: BinaryData::new(vec![0x30, 0x45]),
        };
        assert_ne!(id, witness2.unique_id());
    }

    #[test]
    fn test_unique_id_p2sh() {
        let witness = AddressWitness::P2sh {
            signatures: vec![
                BinaryData::new(vec![0x00]),
                BinaryData::new(vec![0x30, 0x44]),
            ],
            redeem_script: BinaryData::new(vec![0x52, 0xae]),
        };

        let id = witness.unique_id();
        assert!(!id.is_empty());

        // Different redeem script should produce different ID
        let witness2 = AddressWitness::P2sh {
            signatures: vec![
                BinaryData::new(vec![0x00]),
                BinaryData::new(vec![0x30, 0x44]),
            ],
            redeem_script: BinaryData::new(vec![0x53, 0xae]),
        };
        assert_ne!(id, witness2.unique_id());
    }

    #[cfg(feature = "serde-conversion")]
    #[test]
    fn test_p2pkh_serde() {
        let witness = AddressWitness::P2pkh {
            signature: BinaryData::new(vec![0x30, 0x44, 0x02, 0x20]),
        };

        let json = serde_json::to_string(&witness).unwrap();
        let deserialized: AddressWitness = serde_json::from_str(&json).unwrap();

        assert_eq!(witness, deserialized);
    }

    #[cfg(feature = "serde-conversion")]
    #[test]
    fn test_p2sh_serde() {
        let witness = AddressWitness::P2sh {
            signatures: vec![
                BinaryData::new(vec![0x00]),
                BinaryData::new(vec![0x30, 0x44]),
            ],
            redeem_script: BinaryData::new(vec![0x52, 0xae]),
        };

        let json = serde_json::to_string(&witness).unwrap();
        let deserialized: AddressWitness = serde_json::from_str(&json).unwrap();

        assert_eq!(witness, deserialized);
    }

    /// AUDIT L1: Unbounded P2SH witness size during deserialization.
    ///
    /// The `Decode` impl for `AddressWitness::P2sh` now enforces
    /// `MAX_P2SH_SIGNATURES` during deserialization. A payload with more
    /// signatures than the limit is rejected with a decode error.
    ///
    /// Location: rs-dpp/src/address_funds/witness.rs
    #[test]
    fn test_p2sh_witness_rejects_excessive_signatures() {
        // Create a P2SH witness with 1000 signatures — far above MAX_P2SH_SIGNATURES
        let num_signatures = 1000;
        let signatures: Vec<BinaryData> = (0..num_signatures)
            .map(|i| BinaryData::new(vec![0x30, 0x44, i as u8]))
            .collect();

        let witness = AddressWitness::P2sh {
            signatures,
            redeem_script: BinaryData::new(vec![0x52, 0xae]),
        };

        // Encode succeeds (encoding has no limit), but decode must reject
        let encoded = bincode::encode_to_vec(&witness, config::standard()).unwrap();
        let result: Result<(AddressWitness, usize), _> =
            bincode::decode_from_slice(&encoded, config::standard());

        assert!(
            result.is_err(),
            "AUDIT L1: P2SH witness with {} signatures should be rejected during \
            deserialization. MAX_P2SH_SIGNATURES = {}.",
            num_signatures,
            MAX_P2SH_SIGNATURES,
        );
    }

    /// AUDIT L3: No maximum length check on P2SH signatures vector.
    ///
    /// The deserialization now enforces `MAX_P2SH_SIGNATURES` (17). Signature
    /// counts above this limit are rejected during decode. The boundary value
    /// (17) is accepted, and 18+ is rejected.
    ///
    /// Location: rs-dpp/src/address_funds/witness.rs
    #[test]
    fn test_p2sh_witness_max_signatures_boundary() {
        // Counts above MAX_P2SH_SIGNATURES should be rejected during decode
        for count in [50, 100, 500] {
            let signatures: Vec<BinaryData> = (0..count)
                .map(|_| BinaryData::new(vec![0x30, 0x44, 0x02, 0x20]))
                .collect();

            let witness = AddressWitness::P2sh {
                signatures,
                redeem_script: BinaryData::new(vec![0x52, 0xae]),
            };

            let encoded = bincode::encode_to_vec(&witness, config::standard()).unwrap();
            let result: Result<(AddressWitness, usize), _> =
                bincode::decode_from_slice(&encoded, config::standard());

            assert!(
                result.is_err(),
                "AUDIT L3: P2SH witness with {} signatures should be rejected during \
                deserialization. MAX_P2SH_SIGNATURES = {}.",
                count,
                MAX_P2SH_SIGNATURES,
            );
        }

        // MAX_P2SH_SIGNATURES (17) should be accepted
        let signatures: Vec<BinaryData> = (0..MAX_P2SH_SIGNATURES)
            .map(|_| BinaryData::new(vec![0x30, 0x44, 0x02, 0x20]))
            .collect();

        let witness = AddressWitness::P2sh {
            signatures,
            redeem_script: BinaryData::new(vec![0x52, 0xae]),
        };

        let encoded = bincode::encode_to_vec(&witness, config::standard()).unwrap();
        let decoded: AddressWitness = bincode::decode_from_slice(&encoded, config::standard())
            .unwrap()
            .0;

        assert_eq!(witness, decoded);

        // MAX_P2SH_SIGNATURES + 1 should be rejected
        let signatures: Vec<BinaryData> = (0..MAX_P2SH_SIGNATURES + 1)
            .map(|_| BinaryData::new(vec![0x30, 0x44, 0x02, 0x20]))
            .collect();

        let witness = AddressWitness::P2sh {
            signatures,
            redeem_script: BinaryData::new(vec![0x52, 0xae]),
        };

        let encoded = bincode::encode_to_vec(&witness, config::standard()).unwrap();
        let result: Result<(AddressWitness, usize), _> =
            bincode::decode_from_slice(&encoded, config::standard());

        assert!(
            result.is_err(),
            "P2SH witness with {} signatures (MAX + 1) should be rejected",
            MAX_P2SH_SIGNATURES + 1,
        );
    }

    // --- Additional encode/decode round-trip tests ---

    #[test]
    fn test_p2pkh_empty_signature_round_trip() {
        let witness = AddressWitness::P2pkh {
            signature: BinaryData::new(vec![]),
        };

        let encoded = bincode::encode_to_vec(&witness, config::standard()).unwrap();
        let decoded: AddressWitness = bincode::decode_from_slice(&encoded, config::standard())
            .unwrap()
            .0;

        assert_eq!(witness, decoded);
        assert!(decoded.is_p2pkh());
    }

    #[test]
    fn test_p2pkh_65_byte_signature_round_trip() {
        // Typical recoverable ECDSA signature is 65 bytes
        let signature_data: Vec<u8> = (0..65).collect();
        let witness = AddressWitness::P2pkh {
            signature: BinaryData::new(signature_data),
        };

        let encoded = bincode::encode_to_vec(&witness, config::standard()).unwrap();
        let decoded: AddressWitness = bincode::decode_from_slice(&encoded, config::standard())
            .unwrap()
            .0;

        assert_eq!(witness, decoded);
    }

    #[test]
    fn test_p2sh_single_signature_round_trip() {
        let witness = AddressWitness::P2sh {
            signatures: vec![BinaryData::new(vec![0x30, 0x44, 0x02, 0x20])],
            redeem_script: BinaryData::new(vec![0x51, 0xae]),
        };

        let encoded = bincode::encode_to_vec(&witness, config::standard()).unwrap();
        let decoded: AddressWitness = bincode::decode_from_slice(&encoded, config::standard())
            .unwrap()
            .0;

        assert_eq!(witness, decoded);
        assert!(decoded.is_p2sh());
        assert_eq!(
            decoded.redeem_script(),
            Some(&BinaryData::new(vec![0x51, 0xae]))
        );
    }

    #[test]
    fn test_p2sh_empty_signatures_vec_round_trip() {
        let witness = AddressWitness::P2sh {
            signatures: vec![],
            redeem_script: BinaryData::new(vec![0x52, 0xae]),
        };

        let encoded = bincode::encode_to_vec(&witness, config::standard()).unwrap();
        let decoded: AddressWitness = bincode::decode_from_slice(&encoded, config::standard())
            .unwrap()
            .0;

        assert_eq!(witness, decoded);
    }

    #[test]
    fn test_p2sh_empty_redeem_script_round_trip() {
        let witness = AddressWitness::P2sh {
            signatures: vec![BinaryData::new(vec![0x00])],
            redeem_script: BinaryData::new(vec![]),
        };

        let encoded = bincode::encode_to_vec(&witness, config::standard()).unwrap();
        let decoded: AddressWitness = bincode::decode_from_slice(&encoded, config::standard())
            .unwrap()
            .0;

        assert_eq!(witness, decoded);
    }

    // --- Error path tests ---

    #[test]
    fn test_invalid_discriminant_decode_fails() {
        // Manually craft a payload with discriminant 200 (invalid)
        let mut data = vec![];
        bincode::encode_into_std_write(&200u8, &mut data, config::standard()).unwrap();
        // Add some dummy data
        data.extend_from_slice(&[0x00, 0x00, 0x00]);

        let result: Result<(AddressWitness, usize), _> =
            bincode::decode_from_slice(&data, config::standard());
        assert!(result.is_err());
        let err_msg = format!("{}", result.unwrap_err());
        assert!(err_msg.contains("Invalid AddressWitness discriminant"));
    }

    #[test]
    fn test_invalid_discriminant_255_decode_fails() {
        let mut data = vec![];
        bincode::encode_into_std_write(&255u8, &mut data, config::standard()).unwrap();

        let result: Result<(AddressWitness, usize), _> =
            bincode::decode_from_slice(&data, config::standard());
        assert!(result.is_err());
    }

    #[test]
    fn test_truncated_p2pkh_payload_fails() {
        // Encode only the discriminant, no signature data
        let data = vec![0u8]; // discriminant for P2pkh
        let result: Result<(AddressWitness, usize), _> =
            bincode::decode_from_slice(&data, config::standard());
        assert!(result.is_err());
    }

    #[test]
    fn test_truncated_p2sh_payload_fails() {
        // Encode discriminant for P2sh but no signatures/redeem_script
        let data = vec![1u8]; // discriminant for P2sh
        let result: Result<(AddressWitness, usize), _> =
            bincode::decode_from_slice(&data, config::standard());
        assert!(result.is_err());
    }

    #[test]
    fn test_empty_payload_fails() {
        let data: Vec<u8> = vec![];
        let result: Result<(AddressWitness, usize), _> =
            bincode::decode_from_slice(&data, config::standard());
        assert!(result.is_err());
    }

    // --- Accessor tests ---

    #[test]
    fn test_redeem_script_returns_none_for_p2pkh() {
        let witness = AddressWitness::P2pkh {
            signature: BinaryData::new(vec![0x30]),
        };
        assert!(witness.redeem_script().is_none());
    }

    #[test]
    fn test_redeem_script_returns_some_for_p2sh() {
        let script = BinaryData::new(vec![0x52, 0xae]);
        let witness = AddressWitness::P2sh {
            signatures: vec![],
            redeem_script: script.clone(),
        };
        assert_eq!(witness.redeem_script(), Some(&script));
    }

    // --- BorrowDecode path tests ---

    #[test]
    fn test_borrow_decode_p2pkh_round_trip() {
        let witness = AddressWitness::P2pkh {
            signature: BinaryData::new(vec![0xAB, 0xCD, 0xEF]),
        };

        let encoded = bincode::encode_to_vec(&witness, config::standard()).unwrap();
        // borrow_decode is exercised through decode_from_slice
        let decoded: AddressWitness = bincode::decode_from_slice(&encoded, config::standard())
            .unwrap()
            .0;
        assert_eq!(witness, decoded);
    }

    #[test]
    fn test_borrow_decode_p2sh_round_trip() {
        let witness = AddressWitness::P2sh {
            signatures: vec![
                BinaryData::new(vec![0x00]),
                BinaryData::new(vec![0x30, 0x44]),
                BinaryData::new(vec![0x30, 0x45]),
            ],
            redeem_script: BinaryData::new(vec![0x52, 0x53, 0xae]),
        };

        let encoded = bincode::encode_to_vec(&witness, config::standard()).unwrap();
        let decoded: AddressWitness = bincode::decode_from_slice(&encoded, config::standard())
            .unwrap()
            .0;
        assert_eq!(witness, decoded);
    }

    #[test]
    fn test_borrow_decode_rejects_excessive_signatures() {
        // Ensure BorrowDecode also rejects > MAX_P2SH_SIGNATURES
        let signatures: Vec<BinaryData> = (0..MAX_P2SH_SIGNATURES + 1)
            .map(|_| BinaryData::new(vec![0x30]))
            .collect();

        let witness = AddressWitness::P2sh {
            signatures,
            redeem_script: BinaryData::new(vec![0xae]),
        };

        let encoded = bincode::encode_to_vec(&witness, config::standard()).unwrap();
        let result: Result<(AddressWitness, usize), _> =
            bincode::decode_from_slice(&encoded, config::standard());
        assert!(result.is_err());
    }

    #[test]
    fn test_borrow_decode_invalid_discriminant_fails() {
        let mut data = vec![];
        bincode::encode_into_std_write(&200u8, &mut data, config::standard()).unwrap();
        data.extend_from_slice(&[0x00; 10]);

        let result: Result<(AddressWitness, usize), _> =
            bincode::decode_from_slice(&data, config::standard());
        assert!(result.is_err());
    }

    // --- P2PQKH witnesses ---

    fn p2pqkh_witness(store_public_key: bool) -> AddressWitness {
        AddressWitness::P2pqkh {
            key_type: KeyType::ML_DSA_65,
            public_key: BinaryData::new(vec![0xAA; 1952]),
            signature: BinaryData::new(vec![0xBB; 3309]),
            store_public_key,
        }
    }

    fn p2pqkh_stored_key_witness() -> AddressWitness {
        AddressWitness::P2pqkhStoredKey {
            key_type: KeyType::SLH_DSA_SHA2_128S,
            signature: BinaryData::new(vec![0xCC; 7856]),
        }
    }

    /// The bytes of the two P2PQKH witness kinds on the wire: discriminant 2 for the one that
    /// carries its public key and 3 for the one that leaves it out, then the key type as its
    /// number, the key and the signature each behind their length, and the flag.
    #[test]
    fn should_encode_the_p2pqkh_witnesses_as_discriminants_2_and_3() {
        for store_public_key in [false, true] {
            let witness = p2pqkh_witness(store_public_key);
            let encoded = bincode::encode_to_vec(&witness, config::standard()).unwrap();
            // 1,952 and 3,309 are past 250, so each length is the marker 251 and two bytes.
            let mut expected = vec![2u8, 5, 251, 0xA0, 0x07];
            expected.extend_from_slice(&[0xAA; 1952]);
            expected.extend_from_slice(&[251, 0xED, 0x0C]);
            expected.extend_from_slice(&[0xBB; 3309]);
            expected.push(u8::from(store_public_key));
            assert_eq!(encoded, expected);
            let (decoded, read): (AddressWitness, usize) =
                bincode::decode_from_slice(&encoded, config::standard()).unwrap();
            assert_eq!(read, encoded.len());
            assert_eq!(decoded, witness);
        }

        let witness = p2pqkh_stored_key_witness();
        let encoded = bincode::encode_to_vec(&witness, config::standard()).unwrap();
        let mut expected = vec![3u8, 8, 251, 0xB0, 0x1E];
        expected.extend_from_slice(&[0xCC; 7856]);
        assert_eq!(encoded, expected);
        let (decoded, read): (AddressWitness, usize) =
            bincode::decode_from_slice(&encoded, config::standard()).unwrap();
        assert_eq!(read, encoded.len());
        assert_eq!(decoded, witness);
    }

    /// The witnesses of an ML_DSA_65_ECDSA_P384 key on the wire: key type 11, a key of 2,001
    /// bytes and a signature of 3,405, each behind a three byte length. 5,415 bytes with the
    /// key and 3,410 without.
    #[test]
    fn should_encode_the_p2pqkh_witnesses_of_a_composite_key() {
        let carrying = AddressWitness::P2pqkh {
            key_type: KeyType::ML_DSA_65_ECDSA_P384,
            public_key: BinaryData::new(vec![0xAA; 2001]),
            signature: BinaryData::new(vec![0xBB; 3405]),
            store_public_key: true,
        };
        let encoded = bincode::encode_to_vec(&carrying, config::standard()).unwrap();
        let mut expected = vec![2u8, 11, 251, 0xD1, 0x07];
        expected.extend_from_slice(&[0xAA; 2001]);
        expected.extend_from_slice(&[251, 0x4D, 0x0D]);
        expected.extend_from_slice(&[0xBB; 3405]);
        expected.push(1);
        assert_eq!(encoded, expected);
        assert_eq!(encoded.len(), 5415);

        let stored = AddressWitness::P2pqkhStoredKey {
            key_type: KeyType::ML_DSA_65_ECDSA_P384,
            signature: BinaryData::new(vec![0xBB; 3405]),
        };
        let encoded_stored = bincode::encode_to_vec(&stored, config::standard()).unwrap();
        let mut expected = vec![3u8, 11, 251, 0x4D, 0x0D];
        expected.extend_from_slice(&[0xBB; 3405]);
        assert_eq!(encoded_stored, expected);
        assert_eq!(encoded_stored.len(), 3410);

        for (witness, encoded) in [(carrying, encoded), (stored, encoded_stored)] {
            let (decoded, read): (AddressWitness, usize) =
                bincode::decode_from_slice_untrusted(&encoded, config::standard()).unwrap();
            assert_eq!(read, encoded.len());
            assert_eq!(decoded, witness);
            assert_eq!(
                witness.post_quantum_signing_key_types(),
                [KeyType::ML_DSA_65_ECDSA_P384]
            );
            assert_eq!(
                witness.p2pqkh_key_type(),
                Some(KeyType::ML_DSA_65_ECDSA_P384)
            );
        }
    }

    /// The builders of a witness take the 80 byte private key of a composite key, and make the
    /// witnesses its address verifies in each form.
    #[test]
    fn should_build_the_p2pqkh_witnesses_of_a_composite_key_from_its_80_byte_private_key() {
        let private_key = [7u8; 80];
        let key_type = KeyType::ML_DSA_65_ECDSA_P384;
        let public_key = AddressPublicKey::from_private_key(key_type, &private_key)
            .expect("expected a public key");
        for store_public_key in [false, true] {
            let witness = AddressWitness::p2pqkh_from_private_key(
                key_type,
                &private_key,
                b"signable",
                store_public_key,
            )
            .expect("expected a witness");
            let AddressWitness::P2pqkh {
                key_type: named,
                public_key: carried,
                signature,
                store_public_key: asks,
            } = &witness
            else {
                panic!("expected a witness that carries the public key");
            };
            assert_eq!(*named, key_type);
            assert_eq!(carried, public_key.data());
            assert_eq!(*asks, store_public_key);
            public_key
                .verify_witness_signature(
                    witness.p2pqkh_form().expect("expected a form"),
                    b"signable",
                    signature.as_slice(),
                )
                .expect("expected the witness to verify");
            assert_eq!(
                witness.public_key_to_store(),
                store_public_key.then(|| public_key.clone())
            );
        }
        let witness =
            AddressWitness::p2pqkh_stored_key_from_private_key(key_type, &private_key, b"signable")
                .expect("expected a witness");
        let AddressWitness::P2pqkhStoredKey { signature, .. } = &witness else {
            panic!("expected a witness that leaves the public key out");
        };
        public_key
            .verify_witness_signature(
                P2pqkhWitnessForm::UsesStoredPublicKey,
                b"signable",
                signature.as_slice(),
            )
            .expect("expected the witness to verify");

        // A private key of the size of the other key types is refused.
        assert!(matches!(
            AddressWitness::p2pqkh_from_private_key(key_type, &[7; 32], b"signable", false),
            Err(ProtocolError::PrivateKeyWrongSizeError {
                expected: 80,
                got: 32
            })
        ));
    }

    #[test]
    fn should_decode_the_p2pqkh_witnesses_from_untrusted_bytes() {
        for witness in [
            p2pqkh_witness(false),
            p2pqkh_witness(true),
            p2pqkh_stored_key_witness(),
        ] {
            let encoded = bincode::encode_to_vec(&witness, config::standard()).unwrap();
            let (decoded, read): (AddressWitness, usize) =
                bincode::decode_from_slice_untrusted(&encoded, config::standard()).unwrap();
            assert_eq!(read, encoded.len());
            assert_eq!(decoded, witness);
        }
        // A number that is not a key type does not decode.
        let mut encoded =
            bincode::encode_to_vec(p2pqkh_stored_key_witness(), config::standard()).unwrap();
        encoded[1] = 200;
        assert!(
            bincode::decode_from_slice::<AddressWitness, _>(&encoded, config::standard()).is_err()
        );
        assert!(bincode::decode_from_slice_untrusted::<AddressWitness, _>(
            &encoded,
            config::standard()
        )
        .is_err());
    }

    // --- P2PQSH witnesses ---

    fn p2pqsh_witness() -> AddressWitness {
        AddressWitness::P2pqsh {
            threshold: 1,
            keys: vec![
                P2pqshKeyWitness::Hash {
                    key_type: KeyType::ML_DSA_65,
                    key_hash: Bytes32::new([0xDD; 32]),
                },
                P2pqshKeyWitness::Signature {
                    key_type: KeyType::SLH_DSA_SHA2_128S,
                    public_key: BinaryData::new(vec![0xEE; 32]),
                    signature: BinaryData::new(vec![0xFF; 7856]),
                },
            ],
        }
    }

    /// The bytes of a P2PQSH witness on the wire: discriminant 4, the threshold, the number
    /// of keys, and each key as 0 with its key type and hash, or 1 with its key type, its
    /// public key and its signature, each behind their length.
    #[test]
    fn should_encode_the_p2pqsh_witness_as_discriminant_4() {
        let witness = p2pqsh_witness();
        let encoded = bincode::encode_to_vec(&witness, config::standard()).unwrap();
        let mut expected = vec![4u8, 1, 2];
        expected.extend_from_slice(&[0, 5]);
        expected.extend_from_slice(&[0xDD; 32]);
        expected.extend_from_slice(&[1, 8, 32]);
        expected.extend_from_slice(&[0xEE; 32]);
        expected.extend_from_slice(&[251, 0xB0, 0x1E]);
        expected.extend_from_slice(&[0xFF; 7856]);
        assert_eq!(encoded, expected);
        let (decoded, read): (AddressWitness, usize) =
            bincode::decode_from_slice(&encoded, config::standard()).unwrap();
        assert_eq!(read, encoded.len());
        assert_eq!(decoded, witness);
        let (decoded, read): (AddressWitness, usize) =
            bincode::decode_from_slice_untrusted(&encoded, config::standard()).unwrap();
        assert_eq!(read, encoded.len());
        assert_eq!(decoded, witness);
    }

    #[test]
    fn should_tell_a_p2pqsh_witness_from_the_others() {
        let witness = p2pqsh_witness();
        assert!(witness.is_p2pqsh());
        assert!(!witness.is_p2pqkh());
        assert!(!witness.is_p2pkh());
        assert!(!witness.is_p2sh());
        assert_eq!(witness.kind_name(), "P2pqsh");
        assert_eq!(witness.initial_protocol_version(), 16);
        assert_eq!(witness.redeem_script(), None);
        assert_eq!(witness.p2pqkh_key_type(), None);
        assert_eq!(witness.p2pqkh_form(), None);
        assert!(!witness.uses_stored_public_key());
        assert_eq!(witness.public_key_to_store(), None);
        // Only the key that signs names a key type that gates the spend.
        assert_eq!(
            witness.post_quantum_signing_key_types(),
            [KeyType::SLH_DSA_SHA2_128S]
        );
        assert_ne!(witness.unique_id(), p2pqkh_stored_key_witness().unique_id());

        assert_eq!(p2pqkh_witness(false).kind_name(), "P2pqkh");
        assert_eq!(p2pqkh_stored_key_witness().kind_name(), "P2pqkh");
        assert_eq!(
            p2pqkh_witness(true).post_quantum_signing_key_types(),
            [KeyType::ML_DSA_65]
        );
        let p2pkh = AddressWitness::P2pkh {
            signature: BinaryData::new(vec![0x30; 65]),
        };
        assert_eq!(p2pkh.kind_name(), "P2pkh");
        assert!(p2pkh.post_quantum_signing_key_types().is_empty());
    }

    /// A private key handed to the builder of a witness is not printed by `Debug`, in any of
    /// its forms; a public key is.
    #[test]
    fn should_not_print_a_private_key_in_debug() {
        let private_key: [u8; 32] = core::array::from_fn(|index| 200 + index as u8);
        let signing_key = P2pqshSigningKey::PrivateKey(&private_key);
        assert_eq!(format!("{signing_key:?}"), "PrivateKey(<redacted>)");
        assert_eq!(format!("{signing_key:x?}"), "PrivateKey(<redacted>)");
        let pretty = format!("{signing_key:#?}");
        assert!(pretty.starts_with("PrivateKey("), "{pretty}");
        assert!(pretty.contains("<redacted>"), "{pretty}");
        // `Debug` writes a byte as a number, and the pretty form has none.
        assert!(!pretty.chars().any(|c| c.is_ascii_digit()), "{pretty}");
        assert_eq!(
            format!("{:?}", P2pqshSigningKey::PublicKey(&[1, 2, 3])),
            "PublicKey([1, 2, 3])"
        );
    }

    #[test]
    fn should_tell_the_p2pqkh_witness_forms_apart() {
        let carrying = p2pqkh_witness(false);
        let storing = p2pqkh_witness(true);
        let stored = p2pqkh_stored_key_witness();
        let p2pkh = AddressWitness::P2pkh {
            signature: BinaryData::new(vec![0x30; 65]),
        };

        assert_eq!(
            carrying.p2pqkh_form(),
            Some(P2pqkhWitnessForm::CarriesPublicKey)
        );
        assert_eq!(
            storing.p2pqkh_form(),
            Some(P2pqkhWitnessForm::CarriesPublicKeyToStore)
        );
        assert_eq!(
            stored.p2pqkh_form(),
            Some(P2pqkhWitnessForm::UsesStoredPublicKey)
        );
        assert_eq!(p2pkh.p2pqkh_form(), None);

        assert_eq!(carrying.p2pqkh_key_type(), Some(KeyType::ML_DSA_65));
        assert_eq!(stored.p2pqkh_key_type(), Some(KeyType::SLH_DSA_SHA2_128S));
        assert_eq!(p2pkh.p2pqkh_key_type(), None);

        assert!(stored.uses_stored_public_key());
        assert!(!carrying.uses_stored_public_key());
        assert!(!storing.uses_stored_public_key());

        // Only the witness that asks has a key to store.
        assert_eq!(
            storing.public_key_to_store(),
            Some(AddressPublicKey::new(KeyType::ML_DSA_65, vec![0xAA; 1952]).unwrap())
        );
        assert_eq!(carrying.public_key_to_store(), None);
        assert_eq!(stored.public_key_to_store(), None);
        assert_eq!(p2pkh.public_key_to_store(), None);
        // One that asks with a key of a type an address may not use has none either.
        let not_allowed = AddressWitness::P2pqkh {
            key_type: KeyType::ECDSA_SECP256K1,
            public_key: BinaryData::new(vec![0x02; 33]),
            signature: BinaryData::new(vec![]),
            store_public_key: true,
        };
        assert_eq!(not_allowed.public_key_to_store(), None);

        for witness in [&carrying, &storing, &stored] {
            assert!(witness.is_p2pqkh());
            assert!(!witness.is_p2pkh());
            assert!(!witness.is_p2sh());
            assert_eq!(witness.redeem_script(), None);
            assert_eq!(witness.initial_protocol_version(), 16);
        }
        assert_eq!(p2pkh.initial_protocol_version(), 11);

        // The three forms, and the same form of another key type, have ids of their own.
        let ids: std::collections::BTreeSet<String> = [&carrying, &storing, &stored, &p2pkh]
            .into_iter()
            .map(AddressWitness::unique_id)
            .collect();
        assert_eq!(ids.len(), 4);
    }
}

#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
impl JsonConvertible for AddressWitness {}

#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
impl ValueConvertible for AddressWitness {}

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
mod json_convertible_tests {
    use super::*;
    use platform_value::{platform_value, BinaryData};
    use serde_json::json;

    // `AddressWitness` has a manual Serialize/Deserialize that emits a
    // `{ "$type": "p2pkh"|"p2sh", ... }` discriminator shape. `BinaryData` is
    // base64-encoded in JSON (HR), and stored as `Value::Bytes` in non-HR.

    #[test]
    fn json_round_trip_p2pkh_with_full_wire_shape() {
        use crate::serialization::JsonConvertible;
        let original = AddressWitness::P2pkh {
            signature: BinaryData::new(vec![0xa1; 65]),
        };
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json,
            json!({
                "$type": "p2pkh",
                "signature": "oaGhoaGhoaGhoaGhoaGhoaGhoaGhoaGhoaGhoaGhoaGhoaGhoaGhoaGhoaGhoaGhoaGhoaGhoaGhoaGhoaGhoaE=",
            })
        );
        let recovered = AddressWitness::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    #[test]
    fn json_round_trip_p2sh_with_full_wire_shape() {
        use crate::serialization::JsonConvertible;
        let original = AddressWitness::P2sh {
            redeem_script: BinaryData::new(vec![0xb2; 30]),
            signatures: vec![BinaryData::new(vec![0xc3; 65])],
        };
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json,
            json!({
                "$type": "p2sh",
                "signatures": [
                    "w8PDw8PDw8PDw8PDw8PDw8PDw8PDw8PDw8PDw8PDw8PDw8PDw8PDw8PDw8PDw8PDw8PDw8PDw8PDw8PDw8PDw8M=",
                ],
                "redeemScript": "srKysrKysrKysrKysrKysrKysrKysrKysrKysrKy",
            })
        );
        let recovered = AddressWitness::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    #[test]
    fn json_round_trip_p2pqkh_with_full_wire_shape() {
        use crate::identity::KeyType;
        use crate::serialization::JsonConvertible;
        let original = AddressWitness::P2pqkh {
            key_type: KeyType::ML_DSA_65,
            public_key: BinaryData::new(vec![0xd4; 3]),
            signature: BinaryData::new(vec![0xe5; 3]),
            store_public_key: true,
        };
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json,
            json!({
                "$type": "p2pqkh",
                "keyType": 5,
                "publicKey": "1NTU",
                "signature": "5eXl",
                "storePublicKey": true,
            })
        );
        let recovered = AddressWitness::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    #[test]
    fn json_round_trip_p2pqkh_stored_key_with_full_wire_shape() {
        use crate::identity::KeyType;
        use crate::serialization::JsonConvertible;
        let original = AddressWitness::P2pqkhStoredKey {
            key_type: KeyType::SLH_DSA_SHA2_128S,
            signature: BinaryData::new(vec![0xe5; 3]),
        };
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json,
            json!({
                "$type": "p2pqkhStoredKey",
                "keyType": 8,
                "signature": "5eXl",
            })
        );
        let recovered = AddressWitness::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    #[test]
    fn json_round_trip_p2pqsh_with_full_wire_shape() {
        use crate::address_funds::P2pqshKeyWitness;
        use crate::identity::KeyType;
        use crate::serialization::JsonConvertible;
        use platform_value::Bytes32;
        let original = AddressWitness::P2pqsh {
            threshold: 1,
            keys: vec![
                P2pqshKeyWitness::Hash {
                    key_type: KeyType::ML_DSA_65,
                    key_hash: Bytes32::new([0xf6; 32]),
                },
                P2pqshKeyWitness::Signature {
                    key_type: KeyType::SLH_DSA_SHA2_128S,
                    public_key: BinaryData::new(vec![0xd4; 3]),
                    signature: BinaryData::new(vec![0xe5; 3]),
                },
            ],
        };
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json,
            json!({
                "$type": "p2pqsh",
                "threshold": 1,
                "keys": [
                    {
                        "$type": "hash",
                        "keyType": 5,
                        "keyHash": "9vb29vb29vb29vb29vb29vb29vb29vb29vb29vb29vY=",
                    },
                    {
                        "$type": "signature",
                        "keyType": 8,
                        "publicKey": "1NTU",
                        "signature": "5eXl",
                    },
                ],
            })
        );
        let recovered = AddressWitness::from_json(json).expect("from_json");
        assert_eq!(original, recovered);

        use crate::serialization::ValueConvertible;
        let value = original.to_object().expect("to_object");
        let recovered = AddressWitness::from_object(value).expect("from_object");
        assert_eq!(original, recovered);
    }

    #[test]
    fn value_round_trip_p2pqkh_with_full_wire_shape() {
        use crate::identity::KeyType;
        use crate::serialization::ValueConvertible;
        use platform_value::Value;
        let original = AddressWitness::P2pqkh {
            key_type: KeyType::ML_DSA_65,
            public_key: BinaryData::new(vec![0xd4; 3]),
            signature: BinaryData::new(vec![0xe5; 3]),
            store_public_key: false,
        };
        let value = original.to_object().expect("to_object");
        assert_eq!(
            value,
            platform_value!({
                "$type": "p2pqkh",
                "keyType": 5u8,
                "publicKey": Value::Bytes(vec![0xd4; 3]),
                "signature": Value::Bytes(vec![0xe5; 3]),
                "storePublicKey": false,
            })
        );
        let recovered = AddressWitness::from_object(value).expect("from_object");
        assert_eq!(original, recovered);
    }

    #[test]
    fn value_round_trip_p2pkh_with_full_wire_shape() {
        use crate::serialization::ValueConvertible;
        use platform_value::Value;
        let original = AddressWitness::P2pkh {
            signature: BinaryData::new(vec![0xa1; 65]),
        };
        let value = original.to_object().expect("to_object");
        // `BinaryData` serializes as `Value::Bytes(Vec<u8>)` in non-HR mode.
        assert_eq!(
            value,
            platform_value!({
                "$type": "p2pkh",
                "signature": Value::Bytes(vec![0xa1; 65]),
            })
        );
        let recovered = AddressWitness::from_object(value).expect("from_object");
        assert_eq!(original, recovered);
    }

    #[test]
    fn value_round_trip_p2sh_with_full_wire_shape() {
        use crate::serialization::ValueConvertible;
        use platform_value::Value;
        let original = AddressWitness::P2sh {
            redeem_script: BinaryData::new(vec![0xb2; 30]),
            signatures: vec![BinaryData::new(vec![0xc3; 65])],
        };
        let value = original.to_object().expect("to_object");
        assert_eq!(
            value,
            platform_value!({
                "$type": "p2sh",
                "signatures": [Value::Bytes(vec![0xc3; 65])],
                "redeemScript": Value::Bytes(vec![0xb2; 30]),
            })
        );
        let recovered = AddressWitness::from_object(value).expect("from_object");
        assert_eq!(original, recovered);
    }
}
