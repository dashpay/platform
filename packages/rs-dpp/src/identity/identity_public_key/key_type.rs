use crate::identity::identity_public_key::v0::methods::validate_private_key_slice_for_key_data;
#[cfg(feature = "random-public-keys")]
use crate::util::ecdsa::random_secret_key;
use crate::util::ecdsa_p384;
use crate::util::hash::ripemd160_sha256;
use crate::util::ml_dsa_44;
use crate::util::ml_dsa_65;
use crate::util::ml_dsa_65_ecdsa_p384;
use crate::util::ml_kem::{self, MlKemParameterSet};
use crate::util::ml_kem_768_ecdh_p384;
use crate::util::slh_dsa_sha2_128s;
use anyhow::bail;
use bincode::{Decode, DecodeUntrusted, Encode};
#[cfg(feature = "cbor")]
use ciborium::value::Value as CborValue;
use dashcore::crypto::ecdsa::EcdsaSecretKey;
#[cfg(feature = "random-public-keys")]
use dashcore::key::rand::rngs::StdRng as EcdsaRng;
#[cfg(feature = "random-public-keys")]
use dashcore::key::rand::SeedableRng;
use dashcore::Network;
use itertools::Itertools;
use lazy_static::lazy_static;

#[cfg(feature = "bls-signatures")]
use crate::bls::{self, BlsError};
use crate::fee::Credits;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_version::version::feature_initial_protocol_versions::{
    ECDSA_P384_KEY_INITIAL_PROTOCOL_VERSION, ML_DSA_44_KEY_INITIAL_PROTOCOL_VERSION,
    ML_DSA_65_ECDSA_P384_HASH256_KEY_INITIAL_PROTOCOL_VERSION,
    ML_DSA_65_ECDSA_P384_KEY_INITIAL_PROTOCOL_VERSION,
    ML_DSA_65_HASH256_KEY_INITIAL_PROTOCOL_VERSION, ML_DSA_65_KEY_INITIAL_PROTOCOL_VERSION,
    ML_KEM_768_ECDH_P384_KEY_INITIAL_PROTOCOL_VERSION, ML_KEM_KEY_INITIAL_PROTOCOL_VERSION,
    SLH_DSA_SHA2_128S_KEY_INITIAL_PROTOCOL_VERSION,
};
use platform_version::version::{ProtocolVersion, INITIAL_PROTOCOL_VERSION};
#[cfg(feature = "random-public-keys")]
use rand::rngs::StdRng;
#[cfg(feature = "random-public-keys")]
use rand::Rng;
use serde_repr::{Deserialize_repr, Serialize_repr};
use std::collections::HashMap;
use std::convert::TryFrom;

#[allow(non_camel_case_types)]
#[repr(u8)]
#[derive(
    Debug,
    PartialEq,
    Eq,
    Clone,
    Copy,
    Serialize_repr,
    Deserialize_repr,
    Hash,
    Ord,
    PartialOrd,
    Encode,
    Decode,
    Default,
    strum::EnumIter,
    DecodeUntrusted,
)]
pub enum KeyType {
    #[default]
    ECDSA_SECP256K1 = 0,
    BLS12_381 = 1,
    ECDSA_HASH160 = 2,
    BIP13_SCRIPT_HASH = 3,
    EDDSA_25519_HASH160 = 4,
    /// An ML-DSA-65 public key (FIPS 204), a signature scheme that stays secure against a
    /// quantum computer. Exists from protocol version 16
    /// (`ML_DSA_65_KEY_INITIAL_PROTOCOL_VERSION`).
    ML_DSA_65 = 5,
    /// An ML-KEM-768 encapsulation key (FIPS 203): a key to encrypt to, which stays secure
    /// against a quantum computer. It signs nothing, so it is registered for ENCRYPTION or
    /// DECRYPTION only and carries no proof of possession. Exists from protocol version 16
    /// (`ML_KEM_KEY_INITIAL_PROTOCOL_VERSION`).
    ML_KEM_768 = 6,
    /// An ML-KEM-1024 encapsulation key (FIPS 203), the larger parameter set of
    /// [`KeyType::ML_KEM_768`], under the same rules. Exists from protocol version 16
    /// (`ML_KEM_KEY_INITIAL_PROTOCOL_VERSION`).
    ML_KEM_1024 = 7,
    /// An SLH-DSA-SHA2-128s public key (FIPS 205), a signature scheme that rests on its hash
    /// function alone, so it stays secure against a quantum computer and does not depend on
    /// the lattice problems ML_DSA_65 does. Its signature is 7,856 bytes and slow to make, so
    /// it suits a master key and other keys that sign seldom. Exists from protocol version 16
    /// (`SLH_DSA_SHA2_128S_KEY_INITIAL_PROTOCOL_VERSION`).
    SLH_DSA_SHA2_128S = 8,
    /// The SHA-256 of an ML-DSA-65 public key: 32 bytes on the identity in place of the 1,952
    /// of the key, which a transition signed with the key carries in front of its signature.
    /// Exists from protocol version 16 (`ML_DSA_65_HASH256_KEY_INITIAL_PROTOCOL_VERSION`).
    ML_DSA_65_HASH256 = 9,
    /// An ECDSA public key on the NIST P-384 curve (secp384r1), signing with SHA-384 (FIPS
    /// 186-5): a 49 byte compressed point and a 96 byte signature. It is a classical key, which
    /// a quantum computer breaks, on a larger curve than ECDSA_SECP256K1. By itself it is
    /// registered for AUTHENTICATION only, at the MEDIUM security level or as a key with an
    /// expiry. Exists from protocol version 16 (`ECDSA_P384_KEY_INITIAL_PROTOCOL_VERSION`).
    ECDSA_P384 = 10,
    /// An ML-DSA-65 key and an ECDSA P-384 key used together, the composite
    /// `id-MLDSA65-ECDSA-P384-SHA512` of RFC 10073: a signature verifies only if both halves
    /// do, so the key holds while either scheme holds. The public key is 2,001 bytes (the
    /// ML-DSA-65 key, then the compressed point) and the signature 3,405. It is a post-quantum
    /// key and is registered wherever an ML_DSA_65 key is, and at MASTER. Exists from protocol
    /// version 16
    /// (`ML_DSA_65_ECDSA_P384_KEY_INITIAL_PROTOCOL_VERSION`).
    ML_DSA_65_ECDSA_P384 = 11,
    /// An ML-DSA-44 public key (FIPS 204), the smaller parameter set beside ML_DSA_65: security
    /// category 2 where ML-DSA-65 is at category 3, with a 1,312 byte key and a 2,420 byte
    /// signature against 1,952 and 3,309. It is a post-quantum key and is registered wherever
    /// an ML_DSA_65 key is. Exists from protocol version 16
    /// (`ML_DSA_44_KEY_INITIAL_PROTOCOL_VERSION`).
    ML_DSA_44 = 12,
    /// An ML-KEM-768 key and a P-384 key used together to encrypt to, the composite key
    /// encapsulation mechanism `id-MLKEM768-ECDH-P384-SHA3-256` of the IETF Composite ML-KEM
    /// specification (draft-ietf-lamps-pq-composite-kem): the secret it shares stays hidden
    /// while either scheme holds. The key is 1,233 bytes (the ML-KEM-768 encapsulation key,
    /// then the compressed point). Like an ML_KEM_768 key it signs nothing, so it is registered
    /// for ENCRYPTION or DECRYPTION only and carries no proof of possession. It is a
    /// post-quantum key. Exists from protocol version 16
    /// (`ML_KEM_768_ECDH_P384_KEY_INITIAL_PROTOCOL_VERSION`).
    ML_KEM_768_ECDH_P384 = 13,
    /// The SHA-256 of an ML_DSA_65_ECDSA_P384 public key: 32 bytes on the identity in place of
    /// the 2,001 of the key, which a transition signed with the key carries in front of its
    /// signature, 5,406 bytes in all. It is to [`KeyType::ML_DSA_65_ECDSA_P384`] what
    /// [`KeyType::ML_DSA_65_HASH256`] is to [`KeyType::ML_DSA_65`]. Exists from protocol version
    /// 16 (`ML_DSA_65_ECDSA_P384_HASH256_KEY_INITIAL_PROTOCOL_VERSION`).
    ML_DSA_65_ECDSA_P384_HASH256 = 14,
}

lazy_static! {
    static ref KEY_TYPE_SIZES: HashMap<KeyType, usize> = [
        (KeyType::ECDSA_SECP256K1, 33),
        (KeyType::BLS12_381, 48),
        (KeyType::ECDSA_HASH160, 20),
        (KeyType::BIP13_SCRIPT_HASH, 20),
        (KeyType::EDDSA_25519_HASH160, 20),
        (KeyType::ML_DSA_65, ml_dsa_65::PUBLIC_KEY_SIZE),
        (
            KeyType::ML_KEM_768,
            ml_kem::ML_KEM_768_ENCAPSULATION_KEY_SIZE
        ),
        (
            KeyType::ML_KEM_1024,
            ml_kem::ML_KEM_1024_ENCAPSULATION_KEY_SIZE
        ),
        (
            KeyType::SLH_DSA_SHA2_128S,
            slh_dsa_sha2_128s::PUBLIC_KEY_SIZE
        ),
        (KeyType::ML_DSA_65_HASH256, ml_dsa_65::PUBLIC_KEY_HASH_SIZE),
        (KeyType::ECDSA_P384, ecdsa_p384::PUBLIC_KEY_SIZE),
        (
            KeyType::ML_DSA_65_ECDSA_P384,
            ml_dsa_65_ecdsa_p384::PUBLIC_KEY_SIZE
        ),
        (KeyType::ML_DSA_44, ml_dsa_44::PUBLIC_KEY_SIZE),
        (
            KeyType::ML_KEM_768_ECDH_P384,
            ml_kem_768_ecdh_p384::ENCAPSULATION_KEY_SIZE
        ),
        (
            KeyType::ML_DSA_65_ECDSA_P384_HASH256,
            ml_dsa_65_ecdsa_p384::PUBLIC_KEY_HASH_SIZE
        )
    ]
    .iter()
    .copied()
    .collect();
    pub static ref KEY_TYPE_MAX_SIZE_TYPE: KeyType = KEY_TYPE_SIZES
        .iter()
        .sorted_by(|a, b| Ord::cmp(&b.1, &a.1))
        .last()
        .map(|(key_type, _)| *key_type)
        .unwrap();
}

impl KeyType {
    /// Gets the default size of the public key
    pub fn default_size(&self) -> usize {
        KEY_TYPE_SIZES[self]
    }

    /// All key types
    pub fn all_key_types() -> [KeyType; 15] {
        [
            Self::ECDSA_SECP256K1,
            Self::BLS12_381,
            Self::ECDSA_HASH160,
            Self::BIP13_SCRIPT_HASH,
            Self::EDDSA_25519_HASH160,
            Self::ML_DSA_65,
            Self::ML_KEM_768,
            Self::ML_KEM_1024,
            Self::SLH_DSA_SHA2_128S,
            Self::ML_DSA_65_HASH256,
            Self::ECDSA_P384,
            Self::ML_DSA_65_ECDSA_P384,
            Self::ML_DSA_44,
            Self::ML_KEM_768_ECDH_P384,
            Self::ML_DSA_65_ECDSA_P384_HASH256,
        ]
    }

    /// The ML-KEM parameter set of the key type, when it is an ML-KEM key type. An
    /// ML_KEM_768_ECDH_P384 key is not one: its data is not an ML-KEM encapsulation key, and its
    /// ML-KEM-768 half is not used by itself.
    pub fn ml_kem_parameter_set(&self) -> Option<MlKemParameterSet> {
        match self {
            KeyType::ML_KEM_768 => Some(MlKemParameterSet::MlKem768),
            KeyType::ML_KEM_1024 => Some(MlKemParameterSet::MlKem1024),
            KeyType::ECDSA_SECP256K1
            | KeyType::BLS12_381
            | KeyType::ECDSA_HASH160
            | KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ML_DSA_65
            | KeyType::SLH_DSA_SHA2_128S
            | KeyType::ML_DSA_65_HASH256
            | KeyType::ECDSA_P384
            | KeyType::ML_DSA_65_ECDSA_P384
            | KeyType::ML_DSA_44
            | KeyType::ML_KEM_768_ECDH_P384
            | KeyType::ML_DSA_65_ECDSA_P384_HASH256 => None,
        }
    }

    /// The protocol version the key type exists from: the first for the key types Platform
    /// started with, and for a later one the version that introduced it. A transition that
    /// registers a key of the type is not active before it, so no identity holds one earlier.
    /// The one definition of when a key type is active, for everything that asks. The match
    /// is exhaustive on purpose: a key type added later does not compile until it says when it
    /// starts.
    pub fn initial_protocol_version(&self) -> ProtocolVersion {
        match self {
            KeyType::ECDSA_SECP256K1
            | KeyType::BLS12_381
            | KeyType::ECDSA_HASH160
            | KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160 => INITIAL_PROTOCOL_VERSION,
            KeyType::ML_DSA_65 => ML_DSA_65_KEY_INITIAL_PROTOCOL_VERSION,
            KeyType::ML_KEM_768 | KeyType::ML_KEM_1024 => ML_KEM_KEY_INITIAL_PROTOCOL_VERSION,
            KeyType::SLH_DSA_SHA2_128S => SLH_DSA_SHA2_128S_KEY_INITIAL_PROTOCOL_VERSION,
            KeyType::ML_DSA_65_HASH256 => ML_DSA_65_HASH256_KEY_INITIAL_PROTOCOL_VERSION,
            KeyType::ECDSA_P384 => ECDSA_P384_KEY_INITIAL_PROTOCOL_VERSION,
            KeyType::ML_DSA_65_ECDSA_P384 => ML_DSA_65_ECDSA_P384_KEY_INITIAL_PROTOCOL_VERSION,
            KeyType::ML_DSA_44 => ML_DSA_44_KEY_INITIAL_PROTOCOL_VERSION,
            KeyType::ML_KEM_768_ECDH_P384 => ML_KEM_768_ECDH_P384_KEY_INITIAL_PROTOCOL_VERSION,
            KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
                ML_DSA_65_ECDSA_P384_HASH256_KEY_INITIAL_PROTOCOL_VERSION
            }
        }
    }

    /// Whether a key of the type holds against a quantum computer: every type that exists from
    /// protocol version 16 but ECDSA_P384. A composite type does while its post-quantum half
    /// holds, whatever becomes of its ECDSA P-384 half. The types Platform started with
    /// (ECDSA_SECP256K1, BLS12_381 and the three hash types) and ECDSA_P384 do not.
    ///
    /// A fact about the type, for a wallet that orders or labels key types. Which keys may be
    /// added to an identity is the structure check's decision
    /// (`IdentityPublicKeyInCreation::key_type_may_be_added`), not this one. The match is
    /// exhaustive on purpose: a key type added later does not compile until it says which it is.
    pub fn is_post_quantum(&self) -> bool {
        match self {
            KeyType::ML_DSA_65
            | KeyType::ML_KEM_768
            | KeyType::ML_KEM_1024
            | KeyType::SLH_DSA_SHA2_128S
            | KeyType::ML_DSA_65_HASH256
            | KeyType::ML_DSA_65_ECDSA_P384
            | KeyType::ML_DSA_44
            | KeyType::ML_KEM_768_ECDH_P384
            | KeyType::ML_DSA_65_ECDSA_P384_HASH256 => true,
            KeyType::ECDSA_SECP256K1
            | KeyType::BLS12_381
            | KeyType::ECDSA_HASH160
            | KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ECDSA_P384 => false,
        }
    }

    /// Are keys of this type unique?
    pub fn is_unique_key_type(&self) -> bool {
        match self {
            KeyType::ECDSA_SECP256K1 => true,
            KeyType::BLS12_381 => true,
            KeyType::ECDSA_HASH160 => false,
            KeyType::BIP13_SCRIPT_HASH => false,
            KeyType::EDDSA_25519_HASH160 => false,
            KeyType::ML_DSA_65 => true,
            // An ML-KEM key signs nothing, so the identity adding one cannot prove that it
            // holds the private key. Were the key unique, anyone could register somebody
            // else's public key first and keep its owner from ever registering it.
            KeyType::ML_KEM_768 => false,
            KeyType::ML_KEM_1024 => false,
            // An SLH_DSA_SHA2_128S key signs, so the identity adding one proves that it holds
            // the private key, and the key belongs to that identity alone.
            KeyType::SLH_DSA_SHA2_128S => true,
            // A hash key belongs to no single identity: it carries no proof of possession, so
            // anyone can register the hash of a key they have seen.
            KeyType::ML_DSA_65_HASH256 => false,
            // An ECDSA_P384 key signs, so the identity adding one proves that it holds the
            // private key, and the key belongs to that identity alone.
            KeyType::ECDSA_P384 => true,
            // An ML_DSA_65_ECDSA_P384 key signs with both halves, so the identity adding one
            // proves that it holds the private key, and the key belongs to that identity alone.
            KeyType::ML_DSA_65_ECDSA_P384 => true,
            // An ML_DSA_44 key signs, so the identity adding one proves that it holds the
            // private key, and the key belongs to that identity alone, as an ML_DSA_65 key does.
            KeyType::ML_DSA_44 => true,
            // An ML_KEM_768_ECDH_P384 key signs nothing, as an ML-KEM key does not, so it is
            // not unique for the same reason: anyone could register somebody else's public key
            // first.
            KeyType::ML_KEM_768_ECDH_P384 => false,
            // A hash key belongs to no single identity, for the reason an ML_DSA_65_HASH256 key
            // does not.
            KeyType::ML_DSA_65_ECDSA_P384_HASH256 => false,
        }
    }

    /// Is the hash a key of this type is found by computed from the key's data? It is for every
    /// key type but the three whose data is that 20 byte hash already, which `public_key_hash`
    /// returns as it is. Where it is computed it is `RIPEMD160(SHA256(data))` of the whole
    /// data, which is what Drive charges for: a key type found by another hash, or by a hash
    /// of part of its data, needs more than a `true` here.
    pub const fn public_key_hash_is_computed(&self) -> bool {
        match self {
            KeyType::ECDSA_HASH160 | KeyType::BIP13_SCRIPT_HASH | KeyType::EDDSA_25519_HASH160 => {
                false
            }
            KeyType::ECDSA_SECP256K1
            | KeyType::BLS12_381
            | KeyType::ML_DSA_65
            | KeyType::ML_KEM_768
            | KeyType::ML_KEM_1024
            | KeyType::SLH_DSA_SHA2_128S
            // A 32 byte hash is hashed once more to the 20 bytes a key is found by.
            | KeyType::ML_DSA_65_HASH256
            | KeyType::ML_DSA_65_ECDSA_P384_HASH256
            | KeyType::ECDSA_P384
            | KeyType::ML_DSA_65_ECDSA_P384
            | KeyType::ML_DSA_44
            | KeyType::ML_KEM_768_ECDH_P384 => true,
        }
    }

    /// Can this key type be understood as an address on the Core chain?
    pub fn is_core_address_key_type(&self) -> bool {
        match self {
            KeyType::ECDSA_SECP256K1 => false,
            KeyType::BLS12_381 => false,
            KeyType::ECDSA_HASH160 => true,
            KeyType::BIP13_SCRIPT_HASH => true,
            KeyType::EDDSA_25519_HASH160 => false,
            KeyType::ML_DSA_65 => false,
            KeyType::ML_KEM_768 => false,
            KeyType::ML_KEM_1024 => false,
            KeyType::SLH_DSA_SHA2_128S => false,
            KeyType::ML_DSA_65_HASH256 => false,
            KeyType::ECDSA_P384 => false,
            KeyType::ML_DSA_65_ECDSA_P384 => false,
            KeyType::ML_DSA_44 => false,
            KeyType::ML_KEM_768_ECDH_P384 => false,
            KeyType::ML_DSA_65_ECDSA_P384_HASH256 => false,
        }
    }

    pub fn signature_verify_cost(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        match platform_version.dpp.costs.signature_verify {
            0 => Ok(match self {
                KeyType::ECDSA_SECP256K1 => {
                    platform_version
                        .fee_version
                        .signature
                        .verify_signature_ecdsa_secp256k1
                }
                KeyType::BLS12_381 => {
                    platform_version
                        .fee_version
                        .signature
                        .verify_signature_bls12_381
                }
                KeyType::ECDSA_HASH160 => {
                    platform_version
                        .fee_version
                        .signature
                        .verify_signature_ecdsa_hash160
                }
                KeyType::BIP13_SCRIPT_HASH => {
                    platform_version
                        .fee_version
                        .signature
                        .verify_signature_bip13_script_hash
                }
                KeyType::EDDSA_25519_HASH160 => {
                    platform_version
                        .fee_version
                        .signature
                        .verify_signature_eddsa25519_hash160
                }
                // No key of this type exists before protocol version 16, so the versions
                // before it never reach this arm.
                KeyType::ML_DSA_65 => {
                    platform_version
                        .fee_version
                        .signature
                        .verify_signature_ml_dsa_65
                }
                // An ML-KEM key makes no signature, and neither does the composite of one with
                // a P-384 key exchange, so there is none to verify and nothing to charge: where
                // a key is added, this is the cost of finding that it carries no signature. No
                // key of these types exists before protocol version 16, so the versions before
                // it never reach this arm.
                KeyType::ML_KEM_768 | KeyType::ML_KEM_1024 | KeyType::ML_KEM_768_ECDH_P384 => 0,
                // No key of this type exists before protocol version 16, so the versions
                // before it never reach this arm.
                KeyType::SLH_DSA_SHA2_128S => {
                    platform_version
                        .fee_version
                        .signature
                        .verify_signature_slh_dsa_sha2_128s
                }
                // No key of this type exists before protocol version 16, so the versions
                // before it never reach this arm.
                KeyType::ML_DSA_65_HASH256 => {
                    platform_version
                        .fee_version
                        .signature
                        .verify_signature_ml_dsa_65_hash256
                }
                // No key of this type exists before protocol version 16, so the versions
                // before it never reach this arm.
                KeyType::ECDSA_P384 => {
                    platform_version
                        .fee_version
                        .signature
                        .verify_signature_ecdsa_p384
                }
                // No key of this type exists before protocol version 16, so the versions
                // before it never reach this arm.
                KeyType::ML_DSA_65_ECDSA_P384 => {
                    platform_version
                        .fee_version
                        .signature
                        .verify_signature_ml_dsa_65_ecdsa_p384
                }
                // No key of this type exists before protocol version 16, so the versions
                // before it never reach this arm.
                KeyType::ML_DSA_44 => {
                    platform_version
                        .fee_version
                        .signature
                        .verify_signature_ml_dsa_44
                }
                // No key of this type exists before protocol version 16, so the versions
                // before it never reach this arm.
                KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
                    platform_version
                        .fee_version
                        .signature
                        .verify_signature_ml_dsa_65_ecdsa_p384_hash256
                }
            }),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "KeyType::signature_verify_cost".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// The cost of checking what a key of this type carries as its proof of possession when it
    /// is added to an identity. For every key type but two this is the cost of checking a
    /// signature by the key, as it was before the two costs were told apart. An
    /// ML_DSA_65_HASH256 or ML_DSA_65_ECDSA_P384_HASH256 key is added without a signature, so
    /// there is nothing to hash and nothing to verify: charging it the entry of a signature
    /// check, the price of a SHA-256 over the whole public key and a verification with it, would
    /// bill work that is never done. No key of those types exists before protocol version 16,
    /// so the versions before it never reach that arm.
    ///
    /// The rule is a generation of its own (`dpp.costs.proof_of_possession_verify`), so a
    /// later protocol version changes what a proof of possession costs through its tables.
    pub fn proof_of_possession_verify_cost(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        match platform_version.dpp.costs.proof_of_possession_verify {
            0 => match self {
                KeyType::ML_DSA_65_HASH256 | KeyType::ML_DSA_65_ECDSA_P384_HASH256 => Ok(0),
                KeyType::ECDSA_SECP256K1
                | KeyType::BLS12_381
                | KeyType::ECDSA_HASH160
                | KeyType::BIP13_SCRIPT_HASH
                | KeyType::EDDSA_25519_HASH160
                | KeyType::ML_DSA_65
                | KeyType::ML_KEM_768
                | KeyType::ML_KEM_1024
                | KeyType::SLH_DSA_SHA2_128S
                | KeyType::ECDSA_P384
                | KeyType::ML_DSA_65_ECDSA_P384
                | KeyType::ML_DSA_44
                | KeyType::ML_KEM_768_ECDH_P384 => self.signature_verify_cost(platform_version),
            },
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "KeyType::proof_of_possession_verify_cost".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    #[cfg(feature = "random-public-keys")]
    /// Gets the default size of the public key
    fn random_public_key_data_v0(&self, rng: &mut StdRng) -> Vec<u8> {
        match self {
            KeyType::ECDSA_SECP256K1 => {
                let mut seed = [0u8; 32];
                rng.fill(&mut seed);
                let mut rng = EcdsaRng::from_seed(seed);
                let secret_key = random_secret_key(&mut rng);
                let public_key = secret_key.public_key();
                public_key.to_compressed().to_vec()
            }
            KeyType::BLS12_381 => {
                let private_key = bls::SecretKey::random(rng);
                private_key.public_key().to_bytes().to_vec()
            }
            KeyType::ECDSA_HASH160
            | KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ML_DSA_65_HASH256
            | KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
                (0..self.default_size()).map(|_| rng.gen::<u8>()).collect()
            }
            KeyType::ML_DSA_65 => {
                let mut seed = [0u8; 32];
                rng.fill(&mut seed);
                ml_dsa_65::public_key_from_seed(&seed)
            }
            KeyType::ML_KEM_768 => {
                let mut seed = [0u8; ml_kem::SEED_SIZE];
                rng.fill(&mut seed);
                ml_kem::encapsulation_key_from_seed(MlKemParameterSet::MlKem768, &seed)
            }
            KeyType::ML_KEM_1024 => {
                let mut seed = [0u8; ml_kem::SEED_SIZE];
                rng.fill(&mut seed);
                ml_kem::encapsulation_key_from_seed(MlKemParameterSet::MlKem1024, &seed)
            }
            KeyType::SLH_DSA_SHA2_128S => {
                let mut seed = [0u8; 32];
                rng.fill(&mut seed);
                slh_dsa_sha2_128s::public_key_from_seed(&seed)
            }
            KeyType::ECDSA_P384 => loop {
                // Nearly every string of 48 bytes is a private key: the loop runs once.
                let mut private_key = [0u8; ecdsa_p384::PRIVATE_KEY_SIZE];
                rng.fill(&mut private_key[..]);
                if let Ok(public_key) = ecdsa_p384::public_key_from_private_key(&private_key) {
                    break public_key;
                }
            },
            KeyType::ML_DSA_65_ECDSA_P384 => loop {
                // Every seed is an ML-DSA-65 key and nearly every 48 bytes a P-384 scalar: the
                // loop runs once.
                let mut private_key = [0u8; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE];
                rng.fill(&mut private_key[..]);
                if let Ok(public_key) =
                    ml_dsa_65_ecdsa_p384::public_key_from_private_key(&private_key)
                {
                    break public_key;
                }
            },
            KeyType::ML_DSA_44 => {
                let mut seed = [0u8; 32];
                rng.fill(&mut seed);
                ml_dsa_44::public_key_from_seed(&seed)
            }
            KeyType::ML_KEM_768_ECDH_P384 => loop {
                // Every seed is an ML-KEM-768 key and nearly every 48 bytes a P-384 scalar: the
                // loop runs once.
                let mut private_key = [0u8; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE];
                rng.fill(&mut private_key[..]);
                if let Ok(encapsulation_key) =
                    ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(&private_key)
                {
                    break encapsulation_key;
                }
            },
        }
    }

    #[cfg(feature = "random-public-keys")]
    /// Gets the default size of the public key
    pub fn random_public_key_data(
        &self,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, ProtocolError> {
        match platform_version
            .dpp
            .identity_versions
            .identity_key_type_method_versions
            .random_public_key_data
        {
            0 => Ok(self.random_public_key_data_v0(rng)),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "KeyType::random_public_key_data".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Whether Platform verifies the signature of an identity-signed state transition by a key
    /// of this type; a transition whose signing key is of any other type is refused with
    /// `InvalidIdentityPublicKeyTypeError`. Consensus reads it (Drive's
    /// `validate_state_transition_identity_signed`): changing an answer changes consensus. It
    /// takes no protocol version, as no identity holds a key of a type before the type exists;
    /// check [`KeyType::initial_protocol_version`] for availability at a given protocol version.
    /// This includes types such as BLS and P-384 that an external signer can use independently
    /// of [`KeyType::signs_with_private_key`]. An ML-KEM key, by itself or in the composite with
    /// a P-384 key exchange, signs nothing; Platform checks no signature by an EdDSA or a script
    /// hash key.
    /// The match is exhaustive on purpose: a key type added later does not compile until it is
    /// placed.
    pub const fn signs_state_transitions(&self) -> bool {
        match self {
            KeyType::ECDSA_SECP256K1
            | KeyType::BLS12_381
            | KeyType::ECDSA_HASH160
            | KeyType::ML_DSA_65
            | KeyType::SLH_DSA_SHA2_128S
            | KeyType::ML_DSA_65_HASH256
            | KeyType::ECDSA_P384
            | KeyType::ML_DSA_65_ECDSA_P384
            | KeyType::ML_DSA_65_ECDSA_P384_HASH256
            | KeyType::ML_DSA_44 => true,
            KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ML_KEM_768
            | KeyType::ML_KEM_1024
            | KeyType::ML_KEM_768_ECDH_P384 => false,
        }
    }

    /// The key types [`KeyType::signs_with_private_key`] accepts, in the order a client that
    /// picks a key itself takes them: smallest signature first, so an identity that holds an
    /// eligible ECDSA key keeps signing with it. `ECDSA_SECP256K1` and `ECDSA_HASH160` (65
    /// bytes), `ECDSA_P384` (96), `ML_DSA_44` (2,420), `ML_DSA_65` (3,309),
    /// `ML_DSA_65_ECDSA_P384` (3,405, both halves), `ML_DSA_65_HASH256` (5,261, the public key
    /// with it), `ML_DSA_65_ECDSA_P384_HASH256` (5,406, the public key with it),
    /// `SLH_DSA_SHA2_128S` (7,856, and slow to make). So an identity that holds an eligible
    /// `ML_DSA_44` key and an eligible `ML_DSA_65` key signs with the first. This is not the
    /// order of the fee for checking the signature, which is higher for `ML_DSA_65` than for
    /// `SLH_DSA_SHA2_128S`.
    pub const PRIVATE_KEY_SIGNING_TYPES: [KeyType; 9] = [
        KeyType::ECDSA_SECP256K1,
        KeyType::ECDSA_HASH160,
        KeyType::ECDSA_P384,
        KeyType::ML_DSA_44,
        KeyType::ML_DSA_65,
        KeyType::ML_DSA_65_ECDSA_P384,
        KeyType::ML_DSA_65_HASH256,
        KeyType::ML_DSA_65_ECDSA_P384_HASH256,
        KeyType::SLH_DSA_SHA2_128S,
    ];

    /// Whether [`KeyType::sign_with_private_key`] signs for a key of this type: the two secp256k1
    /// ECDSA forms, `ECDSA_P384` and the post-quantum signature types, each signed from its
    /// private key alone ([`KeyType::private_key_size`]: 32 bytes, the 48 byte scalar of an
    /// `ECDSA_P384` key, or the 80 byte seed and scalar of an `ML_DSA_65_ECDSA_P384` or
    /// `ML_DSA_65_ECDSA_P384_HASH256` key). A BLS key is signed through a `BlsModule`, which that
    /// function does not take; Platform checks no signature by an EdDSA or a script hash key, and
    /// an ML-KEM key signs nothing, by itself or in the composite with a P-384 key exchange. A
    /// signer that holds the private key of a key answers whether it can sign for the key's type
    /// here, before it reads any secret. The match is exhaustive on purpose: a key type added
    /// later does not compile until it is placed.
    pub const fn signs_with_private_key(&self) -> bool {
        match self {
            KeyType::ECDSA_SECP256K1
            | KeyType::ECDSA_HASH160
            | KeyType::ML_DSA_65
            | KeyType::SLH_DSA_SHA2_128S
            | KeyType::ML_DSA_65_HASH256
            | KeyType::ML_DSA_44
            | KeyType::ECDSA_P384
            | KeyType::ML_DSA_65_ECDSA_P384
            | KeyType::ML_DSA_65_ECDSA_P384_HASH256 => true,
            KeyType::BLS12_381
            | KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ML_KEM_768
            | KeyType::ML_KEM_1024
            | KeyType::ML_KEM_768_ECDH_P384 => false,
        }
    }

    /// Signs `data` with `private_key`, the private key of a key of this type, in the form
    /// Platform checks a signature by such a key:
    ///
    /// - `ECDSA_SECP256K1` and `ECDSA_HASH160`: the 65 byte recoverable ECDSA signature of the
    ///   double SHA-256 of `data`, by the 32 byte secp256k1 scalar.
    /// - `ML_DSA_65`: the 3,309 byte ML-DSA-65 signature by the key pair of the 32 byte seed.
    /// - `ML_DSA_44`: the 2,420 byte ML-DSA-44 signature by the key pair of the 32 byte seed.
    /// - `ML_DSA_65_HASH256`: the 1,952 byte public key and then the ML-DSA-65 signature under
    ///   the context [`ml_dsa_65::PUBLIC_KEY_HASH_SIGNING_CONTEXT`], 5,261 bytes, as the identity
    ///   holds only the hash of the public key.
    /// - `SLH_DSA_SHA2_128S`: the 7,856 byte SLH-DSA-SHA2-128s signature by the key pair of the
    ///   32 byte seed.
    /// - `ML_DSA_65_ECDSA_P384`: the 3,405 byte composite signature, both halves, by the 80 byte
    ///   private key: the ML-DSA-65 seed, then the P-384 scalar.
    /// - `ML_DSA_65_ECDSA_P384_HASH256`: the 2,001 byte public key and then the composite
    ///   signature under the context [`ml_dsa_65_ecdsa_p384::PUBLIC_KEY_HASH_SIGNING_CONTEXT`],
    ///   5,406 bytes, by the same 80 byte private key.
    /// - `ECDSA_P384`: the 96 byte ECDSA signature (`r || s`, lower `s`) of the SHA-384 of
    ///   `data`, by the 48 byte P-384 scalar.
    ///
    /// Every key type [`KeyType::signs_with_private_key`] refuses is refused here with
    /// `InvalidSigningKeyTypeError`. A failed post-quantum signature keeps its scheme's error
    /// (`ProtocolError::Error`). This does not check that `private_key` belongs to any public
    /// key: `IdentityPublicKey::sign_with_private_key` does. Signing a message by private key
    /// (`PlatformMessageSignable::sign_by_private_key`) signs every type but BLS through here.
    #[cfg(feature = "message-signing")]
    pub fn sign_with_private_key(
        &self,
        private_key: &[u8],
        data: &[u8],
    ) -> Result<Vec<u8>, ProtocolError> {
        match self {
            KeyType::ECDSA_SECP256K1 | KeyType::ECDSA_HASH160 => {
                Ok(dashcore::signer::sign(data, private_key)?.to_vec())
            }
            KeyType::ML_DSA_65 => {
                ml_dsa_65::sign(data, ml_dsa_65::seed_from_private_key(private_key)?)
                    .map_err(|e| ProtocolError::Error(e.into()))
            }
            KeyType::ML_DSA_44 => {
                ml_dsa_44::sign(data, ml_dsa_44::seed_from_private_key(private_key)?)
                    .map_err(|e| ProtocolError::Error(e.into()))
            }
            // The public key in front of the signature: the identity holds only its hash.
            KeyType::ML_DSA_65_HASH256 => ml_dsa_65::sign_with_public_key(
                data,
                ml_dsa_65::seed_from_private_key(private_key)?,
            )
            .map_err(|e| ProtocolError::Error(e.into())),
            KeyType::SLH_DSA_SHA2_128S => slh_dsa_sha2_128s::sign(
                data,
                slh_dsa_sha2_128s::seed_from_private_key(private_key)?,
            )
            .map_err(|e| ProtocolError::Error(e.into())),
            KeyType::ML_DSA_65_ECDSA_P384 => {
                ml_dsa_65_ecdsa_p384::sign(data, ml_dsa_65_ecdsa_p384_private_key(private_key)?)
                    .map_err(|e| ProtocolError::Error(e.into()))
            }
            // The public key in front of the signature: the identity holds only its hash.
            KeyType::ML_DSA_65_ECDSA_P384_HASH256 => ml_dsa_65_ecdsa_p384::sign_with_public_key(
                data,
                ml_dsa_65_ecdsa_p384_private_key(private_key)?,
            )
            .map_err(|e| ProtocolError::Error(e.into())),
            KeyType::ECDSA_P384 => ecdsa_p384::sign(data, ecdsa_p384_private_key(private_key)?)
                .map_err(|e| ProtocolError::Error(e.into())),
            KeyType::BLS12_381
            | KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ML_KEM_768
            | KeyType::ML_KEM_1024
            | KeyType::ML_KEM_768_ECDH_P384 => Err(ProtocolError::InvalidSigningKeyTypeError(
                format!("key type {self} can not sign with a private key alone"),
            )),
        }
    }

    /// The size of a private key of the key type: the 64 byte seed for an ML-KEM key type, the 48
    /// byte scalar for ECDSA_P384, the 32 byte seed and the 48 byte scalar, 80 bytes, for
    /// ML_DSA_65_ECDSA_P384 and ML_DSA_65_ECDSA_P384_HASH256, the 64 byte seed and the 48 byte
    /// scalar, 112 bytes, for ML_KEM_768_ECDH_P384, 32 bytes for every other.
    pub const fn private_key_size(&self) -> usize {
        match self {
            KeyType::ML_KEM_768 | KeyType::ML_KEM_1024 => ml_kem::SEED_SIZE,
            KeyType::ECDSA_P384 => ecdsa_p384::PRIVATE_KEY_SIZE,
            KeyType::ML_DSA_65_ECDSA_P384 | KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
                ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE
            }
            KeyType::ML_KEM_768_ECDH_P384 => ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE,
            KeyType::SLH_DSA_SHA2_128S => slh_dsa_sha2_128s::SEED_SIZE,
            KeyType::ECDSA_SECP256K1
            | KeyType::BLS12_381
            | KeyType::ECDSA_HASH160
            | KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ML_DSA_65
            | KeyType::ML_DSA_65_HASH256
            | KeyType::ML_DSA_44 => 32,
        }
    }

    /// Gets the public key data for a private key of any key type, given as bytes of whatever
    /// length the caller holds. This is the one place that decides which size a key type's
    /// private key has, so that a binding handed bytes need not: an ML-KEM key type takes its
    /// 64 byte seed and gives the encapsulation key, ECDSA_P384 takes its 48 byte scalar and
    /// gives the compressed point, ML_DSA_65_ECDSA_P384 takes its 80 byte seed and scalar and
    /// gives the composite key, ML_DSA_65_ECDSA_P384_HASH256 takes the same 80 bytes and gives
    /// the hash of that key, ML_KEM_768_ECDH_P384 takes its 112 byte seed and scalar and
    /// gives the composite encapsulation key, every other type takes 32 bytes and goes through
    /// [`KeyType::public_key_data_from_private_key_data`].
    pub fn public_key_data_from_private_key_slice(
        &self,
        private_key: &[u8],
        network: Network,
    ) -> Result<Vec<u8>, ProtocolError> {
        if let KeyType::ECDSA_P384 = self {
            return ecdsa_p384::public_key_from_private_key(ecdsa_p384_private_key(private_key)?)
                .map_err(|e| ProtocolError::Generic(e.to_string()));
        }
        if let KeyType::ML_DSA_65_ECDSA_P384 = self {
            return ml_dsa_65_ecdsa_p384::public_key_from_private_key(
                ml_dsa_65_ecdsa_p384_private_key(private_key)?,
            )
            .map_err(|e| ProtocolError::Generic(e.to_string()));
        }
        if let KeyType::ML_DSA_65_ECDSA_P384_HASH256 = self {
            return ml_dsa_65_ecdsa_p384::public_key_hash_from_private_key(
                ml_dsa_65_ecdsa_p384_private_key(private_key)?,
            )
            .map(|hash| hash.to_vec())
            .map_err(|e| ProtocolError::Generic(e.to_string()));
        }
        if let KeyType::ML_KEM_768_ECDH_P384 = self {
            return ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(
                ml_kem_768_ecdh_p384_private_key(private_key)?,
            )
            .map_err(|e| ProtocolError::Generic(e.to_string()));
        }
        match self.ml_kem_parameter_set() {
            Some(parameter_set) => Ok(ml_kem::encapsulation_key_from_seed(
                parameter_set,
                ml_kem::seed_from_private_key(private_key)?,
            )),
            None => {
                let private_key: &[u8; 32] =
                    private_key
                        .try_into()
                        .map_err(|_| ProtocolError::PrivateKeySizeError {
                            got: private_key.len() as u32,
                        })?;
                self.public_key_data_from_private_key_data(private_key, network)
            }
        }
    }

    /// Whether `private_key` is the private key of a key of this type whose data is
    /// `public_key_data`: the ownership check `IdentityPublicKey::validate_private_key_slice`
    /// makes, for a caller that holds a key's type and data but no identity key. An
    /// `ECDSA_SECP256K1` key is matched by its point, held compressed (33 bytes) or uncompressed
    /// (65 bytes), an `ECDSA_HASH160` key by the hash of the compressed point, and every other
    /// type as `validate_private_key_slice` describes. A private key of another size than the
    /// type takes is `PrivateKeySizeError` or `PrivateKeyWrongSizeError`; a type no private key
    /// gives (a script hash) is `NotSupported`.
    pub fn private_key_matches_public_key_data(
        &self,
        public_key_data: &[u8],
        private_key: &[u8],
        network: Network,
    ) -> Result<bool, ProtocolError> {
        validate_private_key_slice_for_key_data(*self, public_key_data, private_key, network)
    }

    /// Gets the public key data for a private key depending on the key type
    pub fn public_key_data_from_private_key_data(
        &self,
        private_key_bytes: &[u8; 32],
        _network: Network,
    ) -> Result<Vec<u8>, ProtocolError> {
        match self {
            KeyType::ECDSA_SECP256K1 => {
                let secret_key = EcdsaSecretKey::from_bytes(private_key_bytes)
                    .map_err(|e| ProtocolError::Generic(e.to_string()))?;
                let public_key = secret_key.public_key();

                Ok(public_key.to_compressed().to_vec())
            }
            KeyType::BLS12_381 => {
                #[cfg(feature = "bls-signatures")]
                {
                    let private_key: Option<bls::SecretKey> =
                        bls::SecretKey::from_be_bytes(private_key_bytes);
                    if private_key.is_none() {
                        return Err(ProtocolError::BlsError(BlsError::DeserializationError(
                            "private key bytes not a valid secret key".to_string(),
                        )));
                    }
                    let private_key = private_key.expect("expected private key");
                    let public_key_bytes = private_key.public_key().to_bytes().to_vec();
                    Ok(public_key_bytes)
                }
                #[cfg(not(feature = "bls-signatures"))]
                return Err(ProtocolError::NotSupported(
                    "Converting a private key to a bls public key is not supported without the bls-signatures feature".to_string(),
                ));
            }
            KeyType::ECDSA_HASH160 => {
                let secret_key = EcdsaSecretKey::from_bytes(private_key_bytes)
                    .map_err(|e| ProtocolError::Generic(e.to_string()))?;
                let public_key = secret_key.public_key();

                Ok(ripemd160_sha256(public_key.to_compressed().as_slice()).to_vec())
            }
            KeyType::EDDSA_25519_HASH160 => {
                #[cfg(feature = "ed25519-dalek")]
                {
                    let key_pair = crate::ed25519_dalek::SigningKey::from_bytes(private_key_bytes);
                    Ok(ripemd160_sha256(key_pair.verifying_key().to_bytes().as_slice()).to_vec())
                }
                #[cfg(not(feature = "ed25519-dalek"))]
                return Err(ProtocolError::NotSupported(
                    "Converting a private key to a eddsa hash 160 is not supported without the ed25519-dalek feature".to_string(),
                ));
            }
            KeyType::BIP13_SCRIPT_HASH => Err(ProtocolError::NotSupported(
                "Converting a private key to a script hash is not supported".to_string(),
            )),
            // The private key is the seed the key pair is expanded from.
            KeyType::ML_DSA_65 => Ok(ml_dsa_65::public_key_from_seed(private_key_bytes)),
            KeyType::ML_KEM_768 | KeyType::ML_KEM_1024 => {
                Err(ProtocolError::NotSupported(format!(
                    "the private key of an {self} key is a {} byte seed, not 32 bytes: use public_key_data_from_private_key_slice",
                    ml_kem::SEED_SIZE
                )))
            }
            // The private key is the seed the key pair is generated from.
            KeyType::SLH_DSA_SHA2_128S => Ok(slh_dsa_sha2_128s::public_key_from_seed(
                private_key_bytes,
            )),
            // The seed of an ML_DSA_65 key, and the hash of the public key it expands into.
            KeyType::ML_DSA_65_HASH256 => {
                Ok(ml_dsa_65::public_key_hash_from_seed(private_key_bytes).to_vec())
            }
            KeyType::ECDSA_P384 => Err(ProtocolError::NotSupported(format!(
                "the private key of an {self} key is a {} byte scalar, not 32 bytes: use public_key_data_from_private_key_slice",
                ecdsa_p384::PRIVATE_KEY_SIZE
            ))),
            KeyType::ML_DSA_65_ECDSA_P384 | KeyType::ML_DSA_65_ECDSA_P384_HASH256 => Err(ProtocolError::NotSupported(format!(
                "the private key of an {self} key is a {} byte seed and scalar, not 32 bytes: use public_key_data_from_private_key_slice",
                ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE
            ))),
            // The private key is the seed the key pair is expanded from.
            KeyType::ML_DSA_44 => Ok(ml_dsa_44::public_key_from_seed(private_key_bytes)),
            KeyType::ML_KEM_768_ECDH_P384 => Err(ProtocolError::NotSupported(format!(
                "the private key of an {self} key is a {} byte seed and scalar, not 32 bytes: use public_key_data_from_private_key_slice",
                ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE
            ))),
        }
    }

    #[cfg(feature = "random-public-keys")]
    /// Gets the default size of the public key
    ///
    /// An ML-KEM key type is refused: its private key is a 64 byte seed, which the 32 byte
    /// private key this returns cannot hold. So are ECDSA_P384, whose private key is 48 bytes,
    /// ML_DSA_65_ECDSA_P384 and ML_DSA_65_ECDSA_P384_HASH256, whose private key is 80, and
    /// ML_KEM_768_ECDH_P384, whose private key is 112.
    pub fn random_public_and_private_key_data_v0(
        &self,
        rng: &mut StdRng,
    ) -> Result<(Vec<u8>, [u8; 32]), ProtocolError> {
        Ok(match self {
            KeyType::ECDSA_SECP256K1 => {
                let mut seed = [0u8; 32];
                rng.fill(&mut seed);
                let mut rng = EcdsaRng::from_seed(seed);
                let secret_key = random_secret_key(&mut rng);
                let public_key = secret_key.public_key();
                (public_key.to_compressed().to_vec(), *secret_key.to_bytes())
            }
            KeyType::BLS12_381 => {
                let private_key = crate::bls::SecretKey::random(rng);
                let public_key_bytes = private_key.public_key().to_bytes().to_vec();
                (public_key_bytes, private_key.to_be_bytes())
            }
            KeyType::ECDSA_HASH160 => {
                let mut seed = [0u8; 32];
                rng.fill(&mut seed);
                let mut rng = EcdsaRng::from_seed(seed);
                let secret_key = random_secret_key(&mut rng);
                let public_key = secret_key.public_key();
                (
                    ripemd160_sha256(public_key.to_compressed().as_slice()).to_vec(),
                    *secret_key.to_bytes(),
                )
            }
            KeyType::EDDSA_25519_HASH160 => {
                let key_pair = crate::ed25519_dalek::SigningKey::generate(rng);
                (
                    ripemd160_sha256(key_pair.verifying_key().to_bytes().as_slice()).to_vec(),
                    key_pair.to_bytes(),
                )
            }
            KeyType::BIP13_SCRIPT_HASH => {
                //todo (using ECDSA_HASH160 for now)
                let mut seed = [0u8; 32];
                rng.fill(&mut seed);
                let mut rng = EcdsaRng::from_seed(seed);
                let secret_key = random_secret_key(&mut rng);
                let public_key = secret_key.public_key();
                (
                    ripemd160_sha256(public_key.to_compressed().as_slice()).to_vec(),
                    *secret_key.to_bytes(),
                )
            }
            KeyType::ML_DSA_65 => {
                let mut seed = [0u8; 32];
                rng.fill(&mut seed);
                (ml_dsa_65::public_key_from_seed(&seed), seed)
            }
            KeyType::ML_KEM_768 | KeyType::ML_KEM_1024 => {
                return Err(ProtocolError::NotSupported(format!(
                    "the private key of an {self} key is a {} byte seed, not 32 bytes: use random_public_key_data, or ml_kem::encapsulation_key_from_seed with a seed of your own",
                    ml_kem::SEED_SIZE
                )))
            }
            KeyType::SLH_DSA_SHA2_128S => {
                let mut seed = [0u8; 32];
                rng.fill(&mut seed);
                (slh_dsa_sha2_128s::public_key_from_seed(&seed), seed)
            }
            KeyType::ML_DSA_65_HASH256 => {
                let mut seed = [0u8; 32];
                rng.fill(&mut seed);
                (ml_dsa_65::public_key_hash_from_seed(&seed).to_vec(), seed)
            }
            KeyType::ECDSA_P384 => {
                return Err(ProtocolError::NotSupported(format!(
                    "the private key of an {self} key is a {} byte scalar, not 32 bytes: use random_public_key_data, or ecdsa_p384::public_key_from_private_key with a private key of your own",
                    ecdsa_p384::PRIVATE_KEY_SIZE
                )))
            }
            KeyType::ML_DSA_65_ECDSA_P384 => {
                return Err(ProtocolError::NotSupported(format!(
                    "the private key of an {self} key is a {} byte seed and scalar, not 32 bytes: use random_public_key_data, or ml_dsa_65_ecdsa_p384::public_key_from_private_key with a private key of your own",
                    ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE
                )))
            }
            KeyType::ML_DSA_44 => {
                let mut seed = [0u8; 32];
                rng.fill(&mut seed);
                (ml_dsa_44::public_key_from_seed(&seed), seed)
            }
            KeyType::ML_KEM_768_ECDH_P384 => {
                return Err(ProtocolError::NotSupported(format!(
                    "the private key of an {self} key is a {} byte seed and scalar, not 32 bytes: use random_public_key_data, or ml_kem_768_ecdh_p384::encapsulation_key_from_private_key with a private key of your own",
                    ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE
                )))
            }
            KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
                return Err(ProtocolError::NotSupported(format!(
                    "the private key of an {self} key is a {} byte seed and scalar, not 32 bytes: use random_public_key_data, or ml_dsa_65_ecdsa_p384::public_key_hash_from_private_key with a private key of your own",
                    ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE
                )))
            }
        })
    }

    #[cfg(feature = "random-public-keys")]
    /// Gets the default size of the public key
    pub fn random_public_and_private_key_data(
        &self,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Result<(Vec<u8>, [u8; 32]), ProtocolError> {
        match platform_version
            .dpp
            .identity_versions
            .identity_key_type_method_versions
            .random_public_and_private_key_data
        {
            0 => self.random_public_and_private_key_data_v0(rng),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "KeyType::random_public_and_private_key_data".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }
}

/// Reads `private_key` as the 48 byte scalar of an ECDSA_P384 key, refusing any other size with
/// the error every key type gives for a private key of the wrong size.
pub fn ecdsa_p384_private_key(
    private_key: &[u8],
) -> Result<&[u8; ecdsa_p384::PRIVATE_KEY_SIZE], ProtocolError> {
    ecdsa_p384::private_key_from_slice(private_key).map_err(|_| {
        ProtocolError::PrivateKeyWrongSizeError {
            expected: ecdsa_p384::PRIVATE_KEY_SIZE as u32,
            got: private_key.len() as u32,
        }
    })
}

/// Reads `private_key` as the 80 byte private key of an ML_DSA_65_ECDSA_P384 or an
/// ML_DSA_65_ECDSA_P384_HASH256 key (the ML-DSA-65 seed, then the P-384 scalar), refusing any
/// other size with the error every key type gives for a private key of the wrong size.
pub fn ml_dsa_65_ecdsa_p384_private_key(
    private_key: &[u8],
) -> Result<&[u8; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE], ProtocolError> {
    ml_dsa_65_ecdsa_p384::private_key_from_slice(private_key).map_err(|_| {
        ProtocolError::PrivateKeyWrongSizeError {
            expected: ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE as u32,
            got: private_key.len() as u32,
        }
    })
}

/// Reads `private_key` as the 112 byte private key of an ML_KEM_768_ECDH_P384 key (the ML-KEM
/// seed, then the P-384 scalar), refusing any other size with the error every key type gives
/// for a private key of the wrong size.
pub fn ml_kem_768_ecdh_p384_private_key(
    private_key: &[u8],
) -> Result<&[u8; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE], ProtocolError> {
    ml_kem_768_ecdh_p384::private_key_from_slice(private_key).map_err(|_| {
        ProtocolError::PrivateKeyWrongSizeError {
            expected: ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE as u32,
            got: private_key.len() as u32,
        }
    })
}

impl std::fmt::Display for KeyType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl TryFrom<u8> for KeyType {
    type Error = anyhow::Error;
    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::ECDSA_SECP256K1),
            1 => Ok(Self::BLS12_381),
            2 => Ok(Self::ECDSA_HASH160),
            3 => Ok(Self::BIP13_SCRIPT_HASH),
            4 => Ok(Self::EDDSA_25519_HASH160),
            5 => Ok(Self::ML_DSA_65),
            6 => Ok(Self::ML_KEM_768),
            7 => Ok(Self::ML_KEM_1024),
            8 => Ok(Self::SLH_DSA_SHA2_128S),
            9 => Ok(Self::ML_DSA_65_HASH256),
            10 => Ok(Self::ECDSA_P384),
            11 => Ok(Self::ML_DSA_65_ECDSA_P384),
            12 => Ok(Self::ML_DSA_44),
            13 => Ok(Self::ML_KEM_768_ECDH_P384),
            14 => Ok(Self::ML_DSA_65_ECDSA_P384_HASH256),
            value => bail!("unrecognized key type: {}", value),
        }
    }
}

#[cfg(feature = "cbor")]
impl Into<CborValue> for KeyType {
    fn into(self) -> CborValue {
        CborValue::from(self as u128)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every key type that starts at protocol version 16 is post-quantum but ECDSA_P384, and
    /// none that Platform started with is.
    #[test]
    fn should_say_which_key_types_are_post_quantum() {
        for key_type in KeyType::all_key_types() {
            let expected =
                key_type.initial_protocol_version() >= 16 && key_type != KeyType::ECDSA_P384;
            assert_eq!(key_type.is_post_quantum(), expected, "{key_type}");
        }
        assert!(!KeyType::ECDSA_SECP256K1.is_post_quantum());
        assert!(KeyType::ML_DSA_65_ECDSA_P384.is_post_quantum());
    }

    #[test]
    fn should_say_which_key_types_sign_state_transitions() {
        let cases = [
            (KeyType::ECDSA_SECP256K1, true),
            (KeyType::BLS12_381, true),
            (KeyType::ECDSA_HASH160, true),
            (KeyType::BIP13_SCRIPT_HASH, false),
            (KeyType::EDDSA_25519_HASH160, false),
            (KeyType::ML_DSA_65, true),
            (KeyType::ML_KEM_768, false),
            (KeyType::ML_KEM_1024, false),
            (KeyType::SLH_DSA_SHA2_128S, true),
            (KeyType::ML_DSA_65_HASH256, true),
            (KeyType::ECDSA_P384, true),
            (KeyType::ML_DSA_65_ECDSA_P384, true),
            (KeyType::ML_DSA_44, true),
            (KeyType::ML_KEM_768_ECDH_P384, false),
            (KeyType::ML_DSA_65_ECDSA_P384_HASH256, true),
        ];
        assert_eq!(
            cases.map(|(key_type, _)| key_type),
            KeyType::all_key_types()
        );
        for (key_type, expected) in cases {
            assert_eq!(key_type.signs_state_transitions(), expected, "{key_type:?}");
        }
        assert!(KeyType::PRIVATE_KEY_SIGNING_TYPES
            .iter()
            .all(KeyType::signs_state_transitions));
    }

    // -- default_size() --

    #[test]
    fn test_default_size_ecdsa_secp256k1() {
        assert_eq!(KeyType::ECDSA_SECP256K1.default_size(), 33);
    }

    #[test]
    fn test_default_size_bls12_381() {
        assert_eq!(KeyType::BLS12_381.default_size(), 48);
    }

    #[test]
    fn test_default_size_ecdsa_hash160() {
        assert_eq!(KeyType::ECDSA_HASH160.default_size(), 20);
    }

    #[test]
    fn test_default_size_bip13_script_hash() {
        assert_eq!(KeyType::BIP13_SCRIPT_HASH.default_size(), 20);
    }

    #[test]
    fn test_default_size_eddsa_25519_hash160() {
        assert_eq!(KeyType::EDDSA_25519_HASH160.default_size(), 20);
    }

    #[test]
    fn test_default_size_ml_dsa_65() {
        assert_eq!(KeyType::ML_DSA_65.default_size(), 1952);
    }

    #[test]
    fn test_default_size_ml_kem_768() {
        assert_eq!(KeyType::ML_KEM_768.default_size(), 1184);
    }

    #[test]
    fn test_default_size_ml_kem_1024() {
        assert_eq!(KeyType::ML_KEM_1024.default_size(), 1568);
    }

    #[test]
    fn test_default_size_slh_dsa_sha2_128s() {
        assert_eq!(KeyType::SLH_DSA_SHA2_128S.default_size(), 32);
    }

    #[test]
    fn test_default_size_ml_dsa_65_hash256() {
        assert_eq!(KeyType::ML_DSA_65_HASH256.default_size(), 32);
    }

    // -- all_key_types() --

    #[test]
    fn test_all_key_types_has_fifteen_elements() {
        let types = KeyType::all_key_types();
        assert_eq!(types.len(), 15);
    }

    #[test]
    fn test_all_key_types_contains_all_variants() {
        let types = KeyType::all_key_types();
        assert_eq!(
            types,
            [
                KeyType::ECDSA_SECP256K1,
                KeyType::BLS12_381,
                KeyType::ECDSA_HASH160,
                KeyType::BIP13_SCRIPT_HASH,
                KeyType::EDDSA_25519_HASH160,
                KeyType::ML_DSA_65,
                KeyType::ML_KEM_768,
                KeyType::ML_KEM_1024,
                KeyType::SLH_DSA_SHA2_128S,
                KeyType::ML_DSA_65_HASH256,
                KeyType::ECDSA_P384,
                KeyType::ML_DSA_65_ECDSA_P384,
                KeyType::ML_DSA_44,
                KeyType::ML_KEM_768_ECDH_P384,
                KeyType::ML_DSA_65_ECDSA_P384_HASH256,
            ]
        );
    }

    // -- is_unique_key_type() --

    #[test]
    fn test_ecdsa_secp256k1_is_unique() {
        assert!(KeyType::ECDSA_SECP256K1.is_unique_key_type());
    }

    #[test]
    fn test_bls12_381_is_unique() {
        assert!(KeyType::BLS12_381.is_unique_key_type());
    }

    #[test]
    fn test_ecdsa_hash160_is_not_unique() {
        assert!(!KeyType::ECDSA_HASH160.is_unique_key_type());
    }

    #[test]
    fn test_bip13_script_hash_is_not_unique() {
        assert!(!KeyType::BIP13_SCRIPT_HASH.is_unique_key_type());
    }

    #[test]
    fn test_eddsa_25519_hash160_is_not_unique() {
        assert!(!KeyType::EDDSA_25519_HASH160.is_unique_key_type());
    }

    #[test]
    fn test_ml_dsa_65_is_unique() {
        assert!(KeyType::ML_DSA_65.is_unique_key_type());
    }

    /// An ML-KEM key carries no proof of possession, so it must not be unique: a unique key
    /// could be registered first by somebody who does not hold it.
    #[test]
    fn should_not_hold_an_ml_kem_key_to_one_identity() {
        assert!(!KeyType::ML_KEM_768.is_unique_key_type());
        assert!(!KeyType::ML_KEM_1024.is_unique_key_type());
    }

    #[test]
    fn test_slh_dsa_sha2_128s_is_unique() {
        assert!(KeyType::SLH_DSA_SHA2_128S.is_unique_key_type());
    }

    #[test]
    fn test_ml_dsa_65_hash256_not_unique() {
        assert!(!KeyType::ML_DSA_65_HASH256.is_unique_key_type());
    }

    // -- public_key_hash_is_computed() --

    /// The hash a key is found by is its data for the three hash key types and
    /// `RIPEMD160(SHA256(data))` of its whole data for every other: `public_key_hash` is where
    /// that is decided, and `public_key_hash_is_computed` has to say the same for every key
    /// type. Drive charges a computed hash as that hash over that many bytes, so a key type
    /// found by another hash fails here.
    #[cfg(feature = "random-public-keys")]
    #[test]
    fn should_say_the_key_hash_is_computed_for_every_key_type_whose_hash_is_not_its_data() {
        use crate::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
        use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use crate::identity::{Purpose, SecurityLevel};
        use rand::SeedableRng;

        let platform_version = PlatformVersion::latest();
        let mut rng = StdRng::seed_from_u64(6511);
        for key_type in KeyType::all_key_types() {
            let data = key_type
                .random_public_key_data(&mut rng, platform_version)
                .expect("expected key data");
            let key = IdentityPublicKeyV0 {
                id: 0,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                contract_bounds: None,
                key_type,
                read_only: false,
                data: data.clone().into(),
                disabled_at: None,
            };
            let key_hash = key.public_key_hash().expect("expected the key's hash");
            if key_type.public_key_hash_is_computed() {
                assert_eq!(key_hash, ripemd160_sha256(&data), "{key_type}");
            } else {
                assert_eq!(key_hash.as_slice(), data.as_slice(), "{key_type}");
            }
        }
        assert_eq!(
            KeyType::all_key_types()
                .into_iter()
                .filter(|key_type| !key_type.public_key_hash_is_computed())
                .collect::<Vec<_>>(),
            [
                KeyType::ECDSA_HASH160,
                KeyType::BIP13_SCRIPT_HASH,
                KeyType::EDDSA_25519_HASH160
            ]
        );
    }

    // -- is_core_address_key_type() --

    #[test]
    fn test_ecdsa_secp256k1_not_core_address() {
        assert!(!KeyType::ECDSA_SECP256K1.is_core_address_key_type());
    }

    #[test]
    fn test_bls12_381_not_core_address() {
        assert!(!KeyType::BLS12_381.is_core_address_key_type());
    }

    #[test]
    fn test_ecdsa_hash160_is_core_address() {
        assert!(KeyType::ECDSA_HASH160.is_core_address_key_type());
    }

    #[test]
    fn test_bip13_script_hash_is_core_address() {
        assert!(KeyType::BIP13_SCRIPT_HASH.is_core_address_key_type());
    }

    #[test]
    fn test_eddsa_25519_hash160_not_core_address() {
        assert!(!KeyType::EDDSA_25519_HASH160.is_core_address_key_type());
    }

    #[test]
    fn test_ml_dsa_65_not_core_address() {
        assert!(!KeyType::ML_DSA_65.is_core_address_key_type());
    }

    #[test]
    fn test_ml_kem_not_core_address() {
        assert!(!KeyType::ML_KEM_768.is_core_address_key_type());
        assert!(!KeyType::ML_KEM_1024.is_core_address_key_type());
    }

    #[test]
    fn test_slh_dsa_sha2_128s_not_core_address() {
        assert!(!KeyType::SLH_DSA_SHA2_128S.is_core_address_key_type());
    }

    #[test]
    fn test_ml_dsa_65_hash256_not_core_address() {
        assert!(!KeyType::ML_DSA_65_HASH256.is_core_address_key_type());
    }

    // -- TryFrom<u8> valid --

    #[test]
    fn test_try_from_u8_ecdsa_secp256k1() {
        assert_eq!(KeyType::try_from(0u8).unwrap(), KeyType::ECDSA_SECP256K1);
    }

    #[test]
    fn test_try_from_u8_bls12_381() {
        assert_eq!(KeyType::try_from(1u8).unwrap(), KeyType::BLS12_381);
    }

    #[test]
    fn test_try_from_u8_ecdsa_hash160() {
        assert_eq!(KeyType::try_from(2u8).unwrap(), KeyType::ECDSA_HASH160);
    }

    #[test]
    fn test_try_from_u8_bip13_script_hash() {
        assert_eq!(KeyType::try_from(3u8).unwrap(), KeyType::BIP13_SCRIPT_HASH);
    }

    #[test]
    fn test_try_from_u8_eddsa_25519_hash160() {
        assert_eq!(
            KeyType::try_from(4u8).unwrap(),
            KeyType::EDDSA_25519_HASH160
        );
    }

    #[test]
    fn test_try_from_u8_ml_dsa_65() {
        assert_eq!(KeyType::try_from(5u8).unwrap(), KeyType::ML_DSA_65);
    }

    #[test]
    fn test_try_from_u8_ml_kem_768() {
        assert_eq!(KeyType::try_from(6u8).unwrap(), KeyType::ML_KEM_768);
    }

    #[test]
    fn test_try_from_u8_ml_kem_1024() {
        assert_eq!(KeyType::try_from(7u8).unwrap(), KeyType::ML_KEM_1024);
    }

    #[test]
    fn test_try_from_u8_slh_dsa_sha2_128s() {
        assert_eq!(KeyType::try_from(8u8).unwrap(), KeyType::SLH_DSA_SHA2_128S);
    }

    #[test]
    fn test_try_from_u8_ml_dsa_65_hash256() {
        assert_eq!(KeyType::try_from(9u8).unwrap(), KeyType::ML_DSA_65_HASH256);
    }

    // -- TryFrom<u8> invalid --

    #[test]
    fn test_try_from_u8_invalid_15() {
        assert!(KeyType::try_from(15u8).is_err());
    }

    #[test]
    fn test_try_from_u8_invalid_255() {
        assert!(KeyType::try_from(255u8).is_err());
    }

    // -- Display --

    #[test]
    fn test_display_ecdsa_secp256k1() {
        assert_eq!(format!("{}", KeyType::ECDSA_SECP256K1), "ECDSA_SECP256K1");
    }

    #[test]
    fn test_display_bls12_381() {
        assert_eq!(format!("{}", KeyType::BLS12_381), "BLS12_381");
    }

    #[test]
    fn test_display_ecdsa_hash160() {
        assert_eq!(format!("{}", KeyType::ECDSA_HASH160), "ECDSA_HASH160");
    }

    #[test]
    fn test_display_bip13_script_hash() {
        assert_eq!(
            format!("{}", KeyType::BIP13_SCRIPT_HASH),
            "BIP13_SCRIPT_HASH"
        );
    }

    #[test]
    fn test_display_eddsa_25519_hash160() {
        assert_eq!(
            format!("{}", KeyType::EDDSA_25519_HASH160),
            "EDDSA_25519_HASH160"
        );
    }

    #[test]
    fn test_display_ml_dsa_65() {
        assert_eq!(format!("{}", KeyType::ML_DSA_65), "ML_DSA_65");
    }

    #[test]
    fn test_display_ml_kem() {
        assert_eq!(format!("{}", KeyType::ML_KEM_768), "ML_KEM_768");
        assert_eq!(format!("{}", KeyType::ML_KEM_1024), "ML_KEM_1024");
    }

    #[test]
    fn test_display_slh_dsa_sha2_128s() {
        assert_eq!(
            format!("{}", KeyType::SLH_DSA_SHA2_128S),
            "SLH_DSA_SHA2_128S"
        );
    }

    #[test]
    fn test_display_ml_dsa_65_hash256() {
        assert_eq!(
            format!("{}", KeyType::ML_DSA_65_HASH256),
            "ML_DSA_65_HASH256"
        );
    }

    // -- Default --

    #[test]
    fn test_default_is_ecdsa_secp256k1() {
        assert_eq!(KeyType::default(), KeyType::ECDSA_SECP256K1);
    }

    // -- round-trip: u8 -> KeyType -> u8 --

    /// Every key type converts to its number and back, and the numbers are 0 to the count of
    /// key types less one, with no gap.
    #[test]
    fn test_round_trip_all_valid() {
        let all_key_types = KeyType::all_key_types();
        for (position, key_type) in all_key_types.into_iter().enumerate() {
            let val = key_type as u8;
            assert_eq!(val as usize, position, "{key_type}");
            assert_eq!(KeyType::try_from(val).unwrap(), key_type);
        }
        assert!(KeyType::try_from(all_key_types.len() as u8).is_err());
    }

    // -- unique vs core address are complementary for full-size key types --

    #[test]
    fn test_unique_and_core_address_are_mutually_exclusive() {
        for kt in KeyType::all_key_types() {
            // A key type should not be both unique and a core address key type
            assert!(!(kt.is_unique_key_type() && kt.is_core_address_key_type()));
        }
    }

    // -- signature_verify_cost() --

    #[test]
    fn should_charge_an_ml_dsa_65_signature_check_the_fee_of_its_own_table_entry() {
        let platform_version = PlatformVersion::latest();
        let cost = KeyType::ML_DSA_65
            .signature_verify_cost(platform_version)
            .expect("expected a cost");
        assert_eq!(
            cost,
            platform_version
                .fee_version
                .signature
                .verify_signature_ml_dsa_65
        );
        assert!(
            cost > KeyType::ECDSA_SECP256K1
                .signature_verify_cost(platform_version)
                .expect("expected a cost")
        );
    }

    /// An ML-KEM key makes no signature, so checking that it carries none is not charged.
    #[test]
    fn should_charge_nothing_to_verify_the_signature_an_ml_kem_key_cannot_make() {
        let platform_version = PlatformVersion::latest();
        for key_type in [KeyType::ML_KEM_768, KeyType::ML_KEM_1024] {
            assert_eq!(
                key_type
                    .signature_verify_cost(platform_version)
                    .expect("expected a cost"),
                0,
                "{key_type}"
            );
        }
    }

    #[test]
    fn should_charge_an_slh_dsa_sha2_128s_signature_check_the_fee_of_its_own_table_entry() {
        let platform_version = PlatformVersion::latest();
        let cost = KeyType::SLH_DSA_SHA2_128S
            .signature_verify_cost(platform_version)
            .expect("expected a cost");
        assert_eq!(
            cost,
            platform_version
                .fee_version
                .signature
                .verify_signature_slh_dsa_sha2_128s
        );
        assert!(
            cost > KeyType::ECDSA_SECP256K1
                .signature_verify_cost(platform_version)
                .expect("expected a cost")
        );
    }

    // -- ML-KEM keys --

    #[test]
    fn should_name_the_parameter_set_of_an_ml_kem_key_type_and_of_no_other() {
        for key_type in KeyType::all_key_types() {
            let expected = match key_type {
                KeyType::ML_KEM_768 => Some(MlKemParameterSet::MlKem768),
                KeyType::ML_KEM_1024 => Some(MlKemParameterSet::MlKem1024),
                _ => None,
            };
            assert_eq!(key_type.ml_kem_parameter_set(), expected, "{key_type}");
            if let Some(parameter_set) = expected {
                assert_eq!(
                    key_type.default_size(),
                    parameter_set.encapsulation_key_size()
                );
            }
        }
    }

    /// A key type is written as its number wherever it is stored or sent, so the numbers of
    /// the ML-KEM key types are pinned in every encoding: bincode (stored identity keys and
    /// state transitions), JSON and the conversion from a byte.
    #[test]
    fn should_encode_the_ml_kem_key_types_as_6_and_7() {
        let config = bincode::config::standard();
        for (key_type, number) in [(KeyType::ML_KEM_768, 6u8), (KeyType::ML_KEM_1024, 7u8)] {
            assert_eq!(key_type as u8, number);
            assert_eq!(
                bincode::encode_to_vec(key_type, config).expect("expected to encode"),
                vec![number],
                "{key_type}"
            );
            let (decoded, read): (KeyType, usize) = bincode::decode_from_slice(&[number], config)
                .expect("expected to decode the number");
            assert_eq!((decoded, read), (key_type, 1));
            assert_eq!(
                serde_json::to_string(&key_type).expect("expected to serialize"),
                number.to_string()
            );
            assert_eq!(
                serde_json::from_str::<KeyType>(&number.to_string())
                    .expect("expected to deserialize"),
                key_type
            );
        }
    }

    /// The private key of an ML-KEM key is a 64 byte seed, so the methods that take or return
    /// a 32 byte private key refuse the key types instead of deriving a key nobody asked for.
    #[test]
    fn should_refuse_to_derive_an_ml_kem_key_from_a_32_byte_private_key() {
        for key_type in [KeyType::ML_KEM_768, KeyType::ML_KEM_1024] {
            assert!(
                matches!(
                    key_type.public_key_data_from_private_key_data(&[3u8; 32], Network::Testnet),
                    Err(ProtocolError::NotSupported(_))
                ),
                "{key_type}"
            );
        }
    }

    #[cfg(feature = "random-public-keys")]
    #[test]
    fn should_make_a_random_ml_kem_key_that_is_an_encapsulation_key() {
        use rand::SeedableRng;

        let platform_version = PlatformVersion::latest();
        for key_type in [KeyType::ML_KEM_768, KeyType::ML_KEM_1024] {
            let mut rng = StdRng::seed_from_u64(203);
            let data = key_type
                .random_public_key_data(&mut rng, platform_version)
                .expect("expected key data");
            let parameter_set = key_type
                .ml_kem_parameter_set()
                .expect("expected an ML-KEM key type");
            assert_eq!(
                ml_kem::validate_encapsulation_key(parameter_set, &data),
                Ok(()),
                "{key_type}"
            );
            assert!(
                matches!(
                    key_type.random_public_and_private_key_data(&mut rng, platform_version),
                    Err(ProtocolError::NotSupported(_))
                ),
                "{key_type}"
            );
        }
    }

    /// A private key handed over as bytes of any length is read by its key type: the 64 byte
    /// seed of an ML-KEM key, 32 bytes for every other. A binding need not know which.
    #[test]
    fn should_derive_the_public_key_of_a_private_key_given_as_a_slice() {
        for key_type in KeyType::all_key_types() {
            let expected_size = if key_type.ml_kem_parameter_set().is_some() {
                64
            } else if key_type == KeyType::ECDSA_P384 {
                48
            } else if matches!(
                key_type,
                KeyType::ML_DSA_65_ECDSA_P384 | KeyType::ML_DSA_65_ECDSA_P384_HASH256
            ) {
                80
            } else if key_type == KeyType::ML_KEM_768_ECDH_P384 {
                112
            } else {
                32
            };
            assert_eq!(key_type.private_key_size(), expected_size, "{key_type}");
        }

        for (key_type, parameter_set) in [
            (KeyType::ML_KEM_768, MlKemParameterSet::MlKem768),
            (KeyType::ML_KEM_1024, MlKemParameterSet::MlKem1024),
        ] {
            let seed = [5u8; ml_kem::SEED_SIZE];
            assert_eq!(
                key_type
                    .public_key_data_from_private_key_slice(&seed, Network::Testnet)
                    .expect("expected the encapsulation key"),
                ml_kem::encapsulation_key_from_seed(parameter_set, &seed),
                "{key_type}"
            );
            for size in [0, 32, 63, 65] {
                assert!(
                    matches!(
                        key_type.public_key_data_from_private_key_slice(
                            &vec![5u8; size],
                            Network::Testnet
                        ),
                        Err(ProtocolError::PrivateKeyWrongSizeError { expected: 64, got })
                            if got as usize == size
                    ),
                    "{key_type}: {size} bytes"
                );
            }
        }

        // Every other key type takes 32 bytes, and gives what the fixed-size method gives.
        let private_key = [3u8; 32];
        for key_type in [KeyType::ECDSA_SECP256K1, KeyType::ML_DSA_65] {
            assert_eq!(
                key_type
                    .public_key_data_from_private_key_slice(&private_key, Network::Testnet)
                    .expect("expected a public key"),
                key_type
                    .public_key_data_from_private_key_data(&private_key, Network::Testnet)
                    .expect("expected a public key"),
                "{key_type}"
            );
            assert!(
                matches!(
                    key_type.public_key_data_from_private_key_slice(&[3u8; 64], Network::Testnet),
                    Err(ProtocolError::PrivateKeySizeError { got: 64 })
                ),
                "{key_type}"
            );
        }
    }

    // -- ML_DSA_65 key pairs --

    #[test]
    fn should_derive_the_ml_dsa_65_public_key_from_the_seed_that_is_its_private_key() {
        let private_key = [3u8; 32];
        let public_key = KeyType::ML_DSA_65
            .public_key_data_from_private_key_data(&private_key, Network::Testnet)
            .expect("expected to derive the public key");
        assert_eq!(public_key.len(), KeyType::ML_DSA_65.default_size());
        assert_eq!(public_key, ml_dsa_65::public_key_from_seed(&private_key));
    }

    // -- initial_protocol_version() --

    #[test]
    fn should_start_the_post_quantum_key_types_at_protocol_version_16_and_the_others_at_1() {
        for key_type in KeyType::all_key_types() {
            let expected = match key_type {
                KeyType::ML_DSA_65
                | KeyType::ML_KEM_768
                | KeyType::ML_KEM_1024
                | KeyType::SLH_DSA_SHA2_128S
                | KeyType::ML_DSA_65_HASH256
                | KeyType::ECDSA_P384
                | KeyType::ML_DSA_65_ECDSA_P384
                | KeyType::ML_DSA_44
                | KeyType::ML_KEM_768_ECDH_P384
                | KeyType::ML_DSA_65_ECDSA_P384_HASH256 => 16,
                _ => 1,
            };
            assert_eq!(key_type.initial_protocol_version(), expected, "{key_type}");
        }
    }

    // -- SLH_DSA_SHA2_128S keys --

    #[test]
    fn should_derive_the_slh_dsa_sha2_128s_public_key_from_the_seed_that_is_its_private_key() {
        let private_key = [3u8; 32];
        let public_key = KeyType::SLH_DSA_SHA2_128S
            .public_key_data_from_private_key_data(&private_key, Network::Testnet)
            .expect("expected to derive the public key");
        assert_eq!(public_key.len(), KeyType::SLH_DSA_SHA2_128S.default_size());
        assert_eq!(
            public_key,
            slh_dsa_sha2_128s::public_key_from_seed(&private_key)
        );
    }

    /// A key type is written as its number wherever it is stored or sent, so the number of
    /// SLH_DSA_SHA2_128S is pinned in every encoding: bincode with both of its decoders (stored
    /// identity keys and state transitions), JSON and the conversion from a byte. The derived
    /// bincode encoding writes a variant's position in the enum, not the number beside it, so
    /// this also holds the variant to the ninth place.
    #[test]
    fn should_encode_the_slh_dsa_sha2_128s_key_type_as_8() {
        let key_type = KeyType::SLH_DSA_SHA2_128S;
        assert_eq!(key_type as u8, 8);
        assert_eq!(KeyType::try_from(8u8).unwrap(), key_type);

        // The standard configuration, and the one platform serialization uses.
        let standard = bincode::config::standard();
        let platform = bincode::config::standard()
            .with_big_endian()
            .with_no_limit();
        assert_eq!(
            bincode::encode_to_vec(key_type, standard).expect("expected to encode"),
            vec![8]
        );
        assert_eq!(
            bincode::encode_to_vec(key_type, platform).expect("expected to encode"),
            vec![8]
        );
        assert_eq!(
            bincode::decode_from_slice::<KeyType, _>(&[8], standard).expect("expected to decode"),
            (key_type, 1)
        );
        assert_eq!(
            bincode::decode_from_slice::<KeyType, _>(&[8], platform).expect("expected to decode"),
            (key_type, 1)
        );
        assert_eq!(
            bincode::decode_from_slice_untrusted::<KeyType, _>(&[8], standard)
                .expect("expected to decode"),
            (key_type, 1)
        );
        assert_eq!(
            bincode::decode_from_slice_untrusted::<KeyType, _>(&[8], platform)
                .expect("expected to decode"),
            (key_type, 1)
        );

        assert_eq!(
            serde_json::to_string(&key_type).expect("expected to serialize"),
            "8"
        );
        assert_eq!(
            serde_json::from_str::<KeyType>("8").expect("expected to deserialize"),
            key_type
        );
    }

    // -- ML_DSA_65_HASH256 keys --

    /// A key type is written as its number wherever it is stored or sent, so the number of
    /// ML_DSA_65_HASH256 is pinned in every encoding: bincode with both of its decoders (stored
    /// identity keys and state transitions), JSON and the conversion from a byte. The derived
    /// bincode encoding writes a variant's position in the enum, not the number beside it, so
    /// this also holds the variant to the tenth place.
    #[test]
    fn should_encode_the_ml_dsa_65_hash256_key_type_as_9() {
        let key_type = KeyType::ML_DSA_65_HASH256;
        assert_eq!(key_type as u8, 9);
        assert_eq!(KeyType::try_from(9u8).unwrap(), key_type);

        // The standard configuration, and the one platform serialization uses.
        fn assert_encoded_as_9(config: impl bincode::config::Config) {
            let key_type = KeyType::ML_DSA_65_HASH256;
            assert_eq!(
                bincode::encode_to_vec(key_type, config).expect("expected to encode"),
                vec![9]
            );
            assert_eq!(
                bincode::decode_from_slice::<KeyType, _>(&[9], config).expect("expected to decode"),
                (key_type, 1)
            );
            assert_eq!(
                bincode::decode_from_slice_untrusted::<KeyType, _>(&[9], config)
                    .expect("expected to decode"),
                (key_type, 1)
            );
        }
        let platform = bincode::config::standard()
            .with_big_endian()
            .with_no_limit();
        assert_encoded_as_9(bincode::config::standard());
        assert_encoded_as_9(platform);

        assert_eq!(
            serde_json::to_string(&key_type).expect("expected to serialize"),
            "9"
        );
        assert_eq!(
            serde_json::from_str::<KeyType>("9").expect("expected to deserialize"),
            key_type
        );
    }

    /// Checking a hash key's signature hashes the 1,952 byte key the signature carries and then
    /// does what checking an ML_DSA_65 signature does, so it is charged its own table entry and
    /// not less than that check.
    #[test]
    fn should_charge_an_ml_dsa_65_hash256_signature_check_the_fee_of_its_own_table_entry() {
        let platform_version = PlatformVersion::latest();
        let cost = KeyType::ML_DSA_65_HASH256
            .signature_verify_cost(platform_version)
            .expect("expected a cost");
        assert_eq!(
            cost,
            platform_version
                .fee_version
                .signature
                .verify_signature_ml_dsa_65_hash256
        );
        assert!(
            cost >= KeyType::ML_DSA_65
                .signature_verify_cost(platform_version)
                .expect("expected a cost")
        );
    }

    /// Adding an ML_DSA_65_HASH256 key checks no signature, so its proof of possession costs
    /// nothing, while a signature made with the key costs its table entry. Every other key
    /// type but the other hash of a signing key, ML_DSA_65_ECDSA_P384_HASH256, is charged for
    /// its proof of possession what it was charged before: the cost of one of its signature
    /// checks.
    #[test]
    fn should_charge_nothing_for_the_proof_of_possession_an_ml_dsa_65_hash256_key_does_not_carry() {
        let platform_version = PlatformVersion::latest();
        assert_eq!(
            KeyType::ML_DSA_65_HASH256
                .proof_of_possession_verify_cost(platform_version)
                .expect("expected a cost"),
            0
        );
        assert_eq!(
            KeyType::ML_DSA_65_HASH256
                .signature_verify_cost(platform_version)
                .expect("expected a cost"),
            105_000
        );
        // The same holds at protocol version 15, the last one released, which selects the same
        // generation: every key type that can exist there is charged what it was.
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        for platform_version in [platform_version, version_15] {
            for key_type in KeyType::all_key_types() {
                if matches!(
                    key_type,
                    KeyType::ML_DSA_65_HASH256 | KeyType::ML_DSA_65_ECDSA_P384_HASH256
                ) {
                    continue;
                }
                assert_eq!(
                    key_type
                        .proof_of_possession_verify_cost(platform_version)
                        .expect("expected a cost"),
                    key_type
                        .signature_verify_cost(platform_version)
                        .expect("expected a cost"),
                    "{key_type} at protocol version {}",
                    platform_version.protocol_version
                );
            }
        }
    }

    /// What a proof of possession costs is chosen by the version tables, for every key type:
    /// a generation this build does not know is an error, not a charge of nothing, for the
    /// ML_DSA_65_HASH256 key type as for the others.
    #[test]
    fn should_refuse_to_price_a_proof_of_possession_under_an_unknown_cost_generation() {
        let mut platform_version = PlatformVersion::latest().clone();
        platform_version.dpp.costs.proof_of_possession_verify = 1;
        for key_type in KeyType::all_key_types() {
            assert!(
                matches!(
                    key_type.proof_of_possession_verify_cost(&platform_version),
                    Err(ProtocolError::UnknownVersionMismatch { received: 1, .. })
                ),
                "{key_type}"
            );
        }
    }

    /// The private key of an ML_DSA_65_HASH256 key is the seed of an ML_DSA_65 key, and its
    /// data is the SHA-256 of the public key that seed expands into.
    #[test]
    fn should_derive_the_ml_dsa_65_hash256_key_data_from_the_seed_that_is_its_private_key() {
        let private_key = [3u8; 32];
        let key_data = KeyType::ML_DSA_65_HASH256
            .public_key_data_from_private_key_data(&private_key, Network::Testnet)
            .expect("expected to derive the key data");
        assert_eq!(key_data.len(), KeyType::ML_DSA_65_HASH256.default_size());
        assert_eq!(
            key_data,
            ml_dsa_65::public_key_hash(&ml_dsa_65::public_key_from_seed(&private_key))
                .expect("expected the hash of a 1,952 byte key")
        );
    }

    // -- ECDSA_P384 keys --

    #[test]
    fn test_default_size_ecdsa_p384() {
        assert_eq!(KeyType::ECDSA_P384.default_size(), 49);
    }

    #[test]
    fn test_ecdsa_p384_is_unique() {
        assert!(KeyType::ECDSA_P384.is_unique_key_type());
    }

    #[test]
    fn test_ecdsa_p384_not_core_address() {
        assert!(!KeyType::ECDSA_P384.is_core_address_key_type());
    }

    #[test]
    fn test_display_ecdsa_p384() {
        assert_eq!(format!("{}", KeyType::ECDSA_P384), "ECDSA_P384");
    }

    /// A key type is written as its number wherever it is stored or sent, so the number of
    /// ECDSA_P384 is pinned in every encoding: bincode with both of its decoders (stored
    /// identity keys and state transitions), JSON and the conversion from a byte. The derived
    /// bincode encoding writes a variant's position in the enum, not the number beside it, so
    /// this also holds the variant to the eleventh place.
    #[test]
    fn should_encode_the_ecdsa_p384_key_type_as_10() {
        let key_type = KeyType::ECDSA_P384;
        assert_eq!(key_type as u8, 10);
        assert_eq!(KeyType::try_from(10u8).unwrap(), key_type);

        // The standard configuration, and the one platform serialization uses.
        fn assert_encoded_as_10(config: impl bincode::config::Config) {
            let key_type = KeyType::ECDSA_P384;
            assert_eq!(
                bincode::encode_to_vec(key_type, config).expect("expected to encode"),
                vec![10]
            );
            assert_eq!(
                bincode::decode_from_slice::<KeyType, _>(&[10], config)
                    .expect("expected to decode"),
                (key_type, 1)
            );
            assert_eq!(
                bincode::decode_from_slice_untrusted::<KeyType, _>(&[10], config)
                    .expect("expected to decode"),
                (key_type, 1)
            );
        }
        let platform = bincode::config::standard()
            .with_big_endian()
            .with_no_limit();
        assert_encoded_as_10(bincode::config::standard());
        assert_encoded_as_10(platform);

        assert_eq!(
            serde_json::to_string(&key_type).expect("expected to serialize"),
            "10"
        );
        assert_eq!(
            serde_json::from_str::<KeyType>("10").expect("expected to deserialize"),
            key_type
        );
    }

    /// One check takes some 25 times the processor time of an ECDSA_SECP256K1 check and four
    /// times that of an ML_DSA_65 check, so it is charged its own table entry, above both.
    #[test]
    fn should_charge_an_ecdsa_p384_signature_check_the_fee_of_its_own_table_entry() {
        let platform_version = PlatformVersion::latest();
        let cost = KeyType::ECDSA_P384
            .signature_verify_cost(platform_version)
            .expect("expected a cost");
        assert_eq!(
            cost,
            platform_version
                .fee_version
                .signature
                .verify_signature_ecdsa_p384
        );
        for cheaper in [KeyType::ECDSA_SECP256K1, KeyType::ML_DSA_65] {
            assert!(
                cost > cheaper
                    .signature_verify_cost(platform_version)
                    .expect("expected a cost"),
                "{cheaper}"
            );
        }
        // Its proof of possession is one such check.
        assert_eq!(
            KeyType::ECDSA_P384
                .proof_of_possession_verify_cost(platform_version)
                .expect("expected a cost"),
            cost
        );
    }

    /// The private key of an ECDSA_P384 key is its 48 byte scalar, and its data is the
    /// compressed point. The methods that take or return a 32 byte private key refuse the key
    /// type instead of deriving a key nobody asked for.
    #[test]
    fn should_derive_the_ecdsa_p384_public_key_from_the_48_byte_scalar_that_is_its_private_key() {
        let private_key = [3u8; 48];
        let public_key = KeyType::ECDSA_P384
            .public_key_data_from_private_key_slice(&private_key, Network::Testnet)
            .expect("expected to derive the public key");
        assert_eq!(public_key.len(), KeyType::ECDSA_P384.default_size());
        assert_eq!(
            public_key,
            ecdsa_p384::public_key_from_private_key(&private_key).expect("expected a public key")
        );

        for size in [0, 32, 47, 49, 64] {
            assert!(
                matches!(
                    KeyType::ECDSA_P384
                        .public_key_data_from_private_key_slice(&vec![3u8; size], Network::Testnet),
                    Err(ProtocolError::PrivateKeyWrongSizeError { expected: 48, got })
                        if got as usize == size
                ),
                "{size} bytes"
            );
        }
        // Zero is not a scalar a key pair has.
        assert!(matches!(
            KeyType::ECDSA_P384
                .public_key_data_from_private_key_slice(&[0u8; 48], Network::Testnet),
            Err(ProtocolError::Generic(_))
        ));
        assert!(matches!(
            KeyType::ECDSA_P384.public_key_data_from_private_key_data(&[3u8; 32], Network::Testnet),
            Err(ProtocolError::NotSupported(_))
        ));
    }

    #[cfg(feature = "random-public-keys")]
    #[test]
    fn should_make_a_random_ecdsa_p384_key_that_is_a_point_of_the_curve() {
        use rand::SeedableRng;

        let platform_version = PlatformVersion::latest();
        let mut rng = StdRng::seed_from_u64(384);
        let data = KeyType::ECDSA_P384
            .random_public_key_data(&mut rng, platform_version)
            .expect("expected key data");
        assert_eq!(ecdsa_p384::validate_public_key(&data), Ok(()));
        assert!(matches!(
            KeyType::ECDSA_P384.random_public_and_private_key_data(&mut rng, platform_version),
            Err(ProtocolError::NotSupported(_))
        ));
    }

    // -- ML_DSA_65_ECDSA_P384 keys --

    #[test]
    fn test_default_size_ml_dsa_65_ecdsa_p384() {
        assert_eq!(KeyType::ML_DSA_65_ECDSA_P384.default_size(), 2001);
    }

    #[test]
    fn test_ml_dsa_65_ecdsa_p384_is_unique() {
        assert!(KeyType::ML_DSA_65_ECDSA_P384.is_unique_key_type());
    }

    #[test]
    fn test_ml_dsa_65_ecdsa_p384_not_core_address() {
        assert!(!KeyType::ML_DSA_65_ECDSA_P384.is_core_address_key_type());
    }

    #[test]
    fn test_display_ml_dsa_65_ecdsa_p384() {
        assert_eq!(
            format!("{}", KeyType::ML_DSA_65_ECDSA_P384),
            "ML_DSA_65_ECDSA_P384"
        );
    }

    /// The number of ML_DSA_65_ECDSA_P384 is pinned in every encoding: bincode with both of its
    /// decoders, JSON and the conversion from a byte. The derived bincode encoding writes a
    /// variant's position in the enum, so this also holds the variant to the twelfth place.
    #[test]
    fn should_encode_the_ml_dsa_65_ecdsa_p384_key_type_as_11() {
        let key_type = KeyType::ML_DSA_65_ECDSA_P384;
        assert_eq!(key_type as u8, 11);
        assert_eq!(KeyType::try_from(11u8).unwrap(), key_type);

        // The standard configuration, and the one platform serialization uses.
        fn assert_encoded_as_11(config: impl bincode::config::Config) {
            let key_type = KeyType::ML_DSA_65_ECDSA_P384;
            assert_eq!(
                bincode::encode_to_vec(key_type, config).expect("expected to encode"),
                vec![11]
            );
            assert_eq!(
                bincode::decode_from_slice::<KeyType, _>(&[11], config)
                    .expect("expected to decode"),
                (key_type, 1)
            );
            assert_eq!(
                bincode::decode_from_slice_untrusted::<KeyType, _>(&[11], config)
                    .expect("expected to decode"),
                (key_type, 1)
            );
        }
        let platform = bincode::config::standard()
            .with_big_endian()
            .with_no_limit();
        assert_encoded_as_11(bincode::config::standard());
        assert_encoded_as_11(platform);

        assert_eq!(
            serde_json::to_string(&key_type).expect("expected to serialize"),
            "11"
        );
        assert_eq!(
            serde_json::from_str::<KeyType>("11").expect("expected to deserialize"),
            key_type
        );
    }

    /// One check verifies both halves, an ML_DSA_65 check and an ECDSA_P384 check, so it is
    /// charged its own table entry, above either alone.
    #[test]
    fn should_charge_an_ml_dsa_65_ecdsa_p384_signature_check_the_fee_of_its_own_table_entry() {
        let platform_version = PlatformVersion::latest();
        let cost = KeyType::ML_DSA_65_ECDSA_P384
            .signature_verify_cost(platform_version)
            .expect("expected a cost");
        assert_eq!(
            cost,
            platform_version
                .fee_version
                .signature
                .verify_signature_ml_dsa_65_ecdsa_p384
        );
        for half in [KeyType::ML_DSA_65, KeyType::ECDSA_P384] {
            assert!(
                cost > half
                    .signature_verify_cost(platform_version)
                    .expect("expected a cost"),
                "{half}"
            );
        }
        // Its proof of possession is one such check.
        assert_eq!(
            KeyType::ML_DSA_65_ECDSA_P384
                .proof_of_possession_verify_cost(platform_version)
                .expect("expected a cost"),
            cost
        );
    }

    /// The private key of an ML_DSA_65_ECDSA_P384 key is the 32 byte ML-DSA-65 seed followed
    /// by the 48 byte P-384 scalar, and its data is the key of each half in the same order. The
    /// methods that take or return a 32 byte private key refuse the key type.
    #[test]
    fn should_derive_the_ml_dsa_65_ecdsa_p384_public_key_from_its_80_byte_private_key() {
        let private_key = [3u8; 80];
        let public_key = KeyType::ML_DSA_65_ECDSA_P384
            .public_key_data_from_private_key_slice(&private_key, Network::Testnet)
            .expect("expected to derive the public key");
        assert_eq!(
            public_key.len(),
            KeyType::ML_DSA_65_ECDSA_P384.default_size()
        );
        assert_eq!(
            public_key,
            [
                ml_dsa_65::public_key_from_seed(&[3u8; 32]),
                ecdsa_p384::public_key_from_private_key(&[3u8; 48]).expect("expected a P-384 key"),
            ]
            .concat()
        );

        for size in [0, 32, 48, 79, 81] {
            assert!(
                matches!(
                    KeyType::ML_DSA_65_ECDSA_P384
                        .public_key_data_from_private_key_slice(&vec![3u8; size], Network::Testnet),
                    Err(ProtocolError::PrivateKeyWrongSizeError { expected: 80, got })
                        if got as usize == size
                ),
                "{size} bytes"
            );
        }
        // A zero scalar is no P-384 key's.
        let mut zero_scalar = [3u8; 80];
        zero_scalar[32..].fill(0);
        assert!(matches!(
            KeyType::ML_DSA_65_ECDSA_P384
                .public_key_data_from_private_key_slice(&zero_scalar, Network::Testnet),
            Err(ProtocolError::Generic(_))
        ));
        assert!(matches!(
            KeyType::ML_DSA_65_ECDSA_P384
                .public_key_data_from_private_key_data(&[3u8; 32], Network::Testnet),
            Err(ProtocolError::NotSupported(_))
        ));
    }

    #[cfg(feature = "random-public-keys")]
    #[test]
    fn should_make_a_random_ml_dsa_65_ecdsa_p384_key_whose_p384_half_is_a_point_of_the_curve() {
        use rand::SeedableRng;

        let platform_version = PlatformVersion::latest();
        let mut rng = StdRng::seed_from_u64(11);
        let data = KeyType::ML_DSA_65_ECDSA_P384
            .random_public_key_data(&mut rng, platform_version)
            .expect("expected key data");
        assert_eq!(data.len(), ml_dsa_65_ecdsa_p384::PUBLIC_KEY_SIZE);
        assert_eq!(ml_dsa_65_ecdsa_p384::validate_public_key(&data), Ok(()));
        assert!(matches!(
            KeyType::ML_DSA_65_ECDSA_P384
                .random_public_and_private_key_data(&mut rng, platform_version),
            Err(ProtocolError::NotSupported(_))
        ));
    }

    // -- ML_DSA_65_ECDSA_P384_HASH256 keys --

    /// The hash of a composite key is 32 bytes, belongs to no single identity and is no address
    /// of the Core chain.
    #[test]
    fn should_describe_the_ml_dsa_65_ecdsa_p384_hash256_key_type_as_a_32_byte_key_that_is_not_unique(
    ) {
        let key_type = KeyType::ML_DSA_65_ECDSA_P384_HASH256;
        assert_eq!(key_type.default_size(), 32);
        assert!(!key_type.is_unique_key_type());
        assert!(!key_type.is_core_address_key_type());
        assert_eq!(key_type.to_string(), "ML_DSA_65_ECDSA_P384_HASH256");
    }

    /// The number of ML_DSA_65_ECDSA_P384_HASH256 is pinned in every encoding: bincode with both
    /// of its decoders, JSON and the conversion from a byte. The derived bincode encoding writes
    /// a variant's position in the enum, so this also holds the variant to the fifteenth place.
    #[test]
    fn should_encode_the_ml_dsa_65_ecdsa_p384_hash256_key_type_as_14() {
        let key_type = KeyType::ML_DSA_65_ECDSA_P384_HASH256;
        assert_eq!(key_type as u8, 14);
        assert_eq!(KeyType::try_from(14u8).unwrap(), key_type);

        // The standard configuration, and the one platform serialization uses.
        fn assert_encoded_as_14(config: impl bincode::config::Config) {
            let key_type = KeyType::ML_DSA_65_ECDSA_P384_HASH256;
            assert_eq!(
                bincode::encode_to_vec(key_type, config).expect("expected to encode"),
                vec![14]
            );
            assert_eq!(
                bincode::decode_from_slice::<KeyType, _>(&[14], config)
                    .expect("expected to decode"),
                (key_type, 1)
            );
            assert_eq!(
                bincode::decode_from_slice_untrusted::<KeyType, _>(&[14], config)
                    .expect("expected to decode"),
                (key_type, 1)
            );
        }
        let platform = bincode::config::standard()
            .with_big_endian()
            .with_no_limit();
        assert_encoded_as_14(bincode::config::standard());
        assert_encoded_as_14(platform);

        // The next number names no key type, to either decoder.
        assert!(bincode::decode_from_slice::<KeyType, _>(&[15], platform).is_err());
        assert!(bincode::decode_from_slice_untrusted::<KeyType, _>(&[15], platform).is_err());
        assert!(KeyType::try_from(15u8).is_err());

        assert_eq!(
            serde_json::to_string(&key_type).expect("expected to serialize"),
            "14"
        );
        assert_eq!(
            serde_json::from_str::<KeyType>("14").expect("expected to deserialize"),
            key_type
        );
        assert!(serde_json::from_str::<KeyType>("15").is_err());
    }

    /// Checking a signature hashes the 2,001 byte key it carries and then does what checking an
    /// ML_DSA_65_ECDSA_P384 signature does, so it is charged its own table entry, above that
    /// check. Adding the key checks no signature and is charged nothing.
    #[test]
    fn should_charge_an_ml_dsa_65_ecdsa_p384_hash256_signature_check_and_no_proof_of_possession() {
        let platform_version = PlatformVersion::latest();
        let key_type = KeyType::ML_DSA_65_ECDSA_P384_HASH256;
        let cost = key_type
            .signature_verify_cost(platform_version)
            .expect("expected a cost");
        assert_eq!(cost, 505_000);
        assert!(
            cost > KeyType::ML_DSA_65_ECDSA_P384
                .signature_verify_cost(platform_version)
                .expect("expected a cost")
        );
        assert_eq!(
            key_type
                .proof_of_possession_verify_cost(platform_version)
                .expect("expected a cost"),
            0
        );
    }

    /// The private key is the one of an ML_DSA_65_ECDSA_P384 key, the 32 byte ML-DSA-65 seed
    /// then the 48 byte P-384 scalar, and the data is the SHA-256 of that key's public key. The
    /// methods that take or return a 32 byte private key refuse the key type.
    #[test]
    fn should_derive_the_ml_dsa_65_ecdsa_p384_hash256_key_data_from_its_80_byte_private_key() {
        use crate::util::hash::hash_single;

        let key_type = KeyType::ML_DSA_65_ECDSA_P384_HASH256;
        let private_key = [3u8; 80];
        let key_data = key_type
            .public_key_data_from_private_key_slice(&private_key, Network::Testnet)
            .expect("expected to derive the key data");
        let public_key = KeyType::ML_DSA_65_ECDSA_P384
            .public_key_data_from_private_key_slice(&private_key, Network::Testnet)
            .expect("expected to derive the public key");
        assert_eq!(key_data, hash_single(&public_key).to_vec());

        for size in [0, 32, 48, 79, 81] {
            assert!(
                matches!(
                    key_type
                        .public_key_data_from_private_key_slice(&vec![3u8; size], Network::Testnet),
                    Err(ProtocolError::PrivateKeyWrongSizeError { expected: 80, got })
                        if got as usize == size
                ),
                "{size} bytes"
            );
        }
        assert!(matches!(
            key_type.public_key_data_from_private_key_data(&[3u8; 32], Network::Testnet),
            Err(ProtocolError::NotSupported(_))
        ));
        assert!(key_type
            .private_key_matches_public_key_data(&key_data, &private_key, Network::Testnet)
            .expect("expected the private key to be checked"));
        assert!(!key_type
            .private_key_matches_public_key_data(&key_data, &[4u8; 80], Network::Testnet)
            .expect("expected the private key to be checked"));
    }

    // -- ML_KEM_768_ECDH_P384 keys --

    #[test]
    fn test_default_size_ml_kem_768_ecdh_p384() {
        assert_eq!(KeyType::ML_KEM_768_ECDH_P384.default_size(), 1233);
    }

    /// An ML_KEM_768_ECDH_P384 key carries no proof of possession, so it must not be unique: a
    /// unique key could be registered first by somebody who does not hold it.
    #[test]
    fn should_not_hold_an_ml_kem_768_ecdh_p384_key_to_one_identity() {
        assert!(!KeyType::ML_KEM_768_ECDH_P384.is_unique_key_type());
    }

    #[test]
    fn test_ml_kem_768_ecdh_p384_not_core_address() {
        assert!(!KeyType::ML_KEM_768_ECDH_P384.is_core_address_key_type());
    }

    #[test]
    fn test_display_ml_kem_768_ecdh_p384() {
        assert_eq!(
            format!("{}", KeyType::ML_KEM_768_ECDH_P384),
            "ML_KEM_768_ECDH_P384"
        );
    }

    /// The number of ML_KEM_768_ECDH_P384 is pinned in every encoding: bincode with both of its
    /// decoders, JSON and the conversion from a byte. The derived bincode encoding writes a
    /// variant's position in the enum, so this also holds the variant to the fourteenth place.
    #[test]
    fn should_encode_the_ml_kem_768_ecdh_p384_key_type_as_13() {
        let key_type = KeyType::ML_KEM_768_ECDH_P384;
        assert_eq!(key_type as u8, 13);
        assert_eq!(KeyType::try_from(13u8).unwrap(), key_type);

        // The standard configuration, and the one platform serialization uses.
        fn assert_encoded_as_13(config: impl bincode::config::Config) {
            let key_type = KeyType::ML_KEM_768_ECDH_P384;
            assert_eq!(
                bincode::encode_to_vec(key_type, config).expect("expected to encode"),
                vec![13]
            );
            assert_eq!(
                bincode::decode_from_slice::<KeyType, _>(&[13], config)
                    .expect("expected to decode"),
                (key_type, 1)
            );
            assert_eq!(
                bincode::decode_from_slice_untrusted::<KeyType, _>(&[13], config)
                    .expect("expected to decode"),
                (key_type, 1)
            );
        }
        let platform = bincode::config::standard()
            .with_big_endian()
            .with_no_limit();
        assert_encoded_as_13(bincode::config::standard());
        assert_encoded_as_13(platform);

        assert_eq!(
            serde_json::to_string(&key_type).expect("expected to serialize"),
            "13"
        );
        assert_eq!(
            serde_json::from_str::<KeyType>("13").expect("expected to deserialize"),
            key_type
        );
    }

    /// The key makes no signature, so there is none to verify when one is added and nothing to
    /// charge for one, as for an ML-KEM key.
    #[test]
    fn should_charge_nothing_to_verify_the_signature_an_ml_kem_768_ecdh_p384_key_cannot_make() {
        let platform_version = PlatformVersion::latest();
        assert_eq!(
            KeyType::ML_KEM_768_ECDH_P384
                .signature_verify_cost(platform_version)
                .expect("expected a cost"),
            0
        );
        assert_eq!(
            KeyType::ML_KEM_768_ECDH_P384
                .proof_of_possession_verify_cost(platform_version)
                .expect("expected a cost"),
            0
        );
    }

    /// The private key of an ML_KEM_768_ECDH_P384 key is the 64 byte ML-KEM seed followed by
    /// the 48 byte P-384 scalar, and its data is the key of each half in the same order. The
    /// methods that take or return a 32 byte private key refuse the key type.
    #[test]
    fn should_derive_the_ml_kem_768_ecdh_p384_key_data_from_its_112_byte_private_key() {
        let private_key = [3u8; 112];
        let key_data = KeyType::ML_KEM_768_ECDH_P384
            .public_key_data_from_private_key_slice(&private_key, Network::Testnet)
            .expect("expected to derive the key data");
        assert_eq!(key_data.len(), KeyType::ML_KEM_768_ECDH_P384.default_size());
        assert_eq!(
            key_data,
            [
                ml_kem::encapsulation_key_from_seed(MlKemParameterSet::MlKem768, &[3u8; 64]),
                ecdsa_p384::public_key_from_private_key(&[3u8; 48]).expect("expected a P-384 key"),
            ]
            .concat()
        );

        for size in [0, 32, 48, 64, 80, 111, 113] {
            assert!(
                matches!(
                    KeyType::ML_KEM_768_ECDH_P384
                        .public_key_data_from_private_key_slice(&vec![3u8; size], Network::Testnet),
                    Err(ProtocolError::PrivateKeyWrongSizeError { expected: 112, got })
                        if got as usize == size
                ),
                "{size} bytes"
            );
        }
        // A zero scalar is no P-384 key's.
        let mut zero_scalar = [3u8; 112];
        zero_scalar[64..].fill(0);
        assert!(matches!(
            KeyType::ML_KEM_768_ECDH_P384
                .public_key_data_from_private_key_slice(&zero_scalar, Network::Testnet),
            Err(ProtocolError::Generic(_))
        ));
        assert!(matches!(
            KeyType::ML_KEM_768_ECDH_P384
                .public_key_data_from_private_key_data(&[3u8; 32], Network::Testnet),
            Err(ProtocolError::NotSupported(_))
        ));
    }

    #[cfg(feature = "random-public-keys")]
    #[test]
    fn should_make_a_random_ml_kem_768_ecdh_p384_key_that_is_an_encapsulation_key() {
        use rand::SeedableRng;

        let platform_version = PlatformVersion::latest();
        let mut rng = StdRng::seed_from_u64(13);
        let data = KeyType::ML_KEM_768_ECDH_P384
            .random_public_key_data(&mut rng, platform_version)
            .expect("expected key data");
        assert_eq!(data.len(), ml_kem_768_ecdh_p384::ENCAPSULATION_KEY_SIZE);
        assert_eq!(
            ml_kem_768_ecdh_p384::validate_encapsulation_key(&data),
            Ok(())
        );
        assert!(matches!(
            KeyType::ML_KEM_768_ECDH_P384
                .random_public_and_private_key_data(&mut rng, platform_version),
            Err(ProtocolError::NotSupported(_))
        ));
    }

    // -- ML_DSA_44 keys --

    #[test]
    fn test_default_size_ml_dsa_44() {
        assert_eq!(KeyType::ML_DSA_44.default_size(), 1312);
    }

    #[test]
    fn test_ml_dsa_44_is_unique() {
        assert!(KeyType::ML_DSA_44.is_unique_key_type());
    }

    #[test]
    fn test_ml_dsa_44_not_core_address() {
        assert!(!KeyType::ML_DSA_44.is_core_address_key_type());
    }

    #[test]
    fn test_display_ml_dsa_44() {
        assert_eq!(format!("{}", KeyType::ML_DSA_44), "ML_DSA_44");
    }

    /// The number of ML_DSA_44 is pinned in every encoding: bincode with both of its decoders,
    /// JSON and the conversion from a byte. The derived bincode encoding writes a variant's
    /// position in the enum, so this also holds the variant to the thirteenth place. The number
    /// is also the branch of the hardened tree a wallet derives the key under
    /// (`KeyType::hardened_tree_key_type`), so changing it would change every derived key.
    #[test]
    fn should_encode_the_ml_dsa_44_key_type_as_12() {
        let key_type = KeyType::ML_DSA_44;
        assert_eq!(key_type as u8, 12);
        assert_eq!(KeyType::try_from(12u8).unwrap(), key_type);

        // The standard configuration, and the one platform serialization uses.
        fn assert_encoded_as_12(config: impl bincode::config::Config) {
            let key_type = KeyType::ML_DSA_44;
            assert_eq!(
                bincode::encode_to_vec(key_type, config).expect("expected to encode"),
                vec![12]
            );
            assert_eq!(
                bincode::decode_from_slice::<KeyType, _>(&[12], config)
                    .expect("expected to decode"),
                (key_type, 1)
            );
            assert_eq!(
                bincode::decode_from_slice_untrusted::<KeyType, _>(&[12], config)
                    .expect("expected to decode"),
                (key_type, 1)
            );
        }
        let platform = bincode::config::standard()
            .with_big_endian()
            .with_no_limit();
        assert_encoded_as_12(bincode::config::standard());
        assert_encoded_as_12(platform);

        assert_eq!(
            serde_json::to_string(&key_type).expect("expected to serialize"),
            "12"
        );
        assert_eq!(
            serde_json::from_str::<KeyType>("12").expect("expected to deserialize"),
            key_type
        );
    }

    /// One check takes about 0.58 times the processor time of an ML_DSA_65 check, so it is
    /// charged its own table entry: below that one, above an ECDSA_SECP256K1 check.
    #[test]
    fn should_charge_an_ml_dsa_44_signature_check_the_fee_of_its_own_table_entry() {
        let platform_version = PlatformVersion::latest();
        let cost = KeyType::ML_DSA_44
            .signature_verify_cost(platform_version)
            .expect("expected a cost");
        assert_eq!(
            cost,
            platform_version
                .fee_version
                .signature
                .verify_signature_ml_dsa_44
        );
        assert_eq!(cost, 60_000);
        assert!(
            cost < KeyType::ML_DSA_65
                .signature_verify_cost(platform_version)
                .expect("expected a cost")
        );
        assert!(
            cost > KeyType::ECDSA_SECP256K1
                .signature_verify_cost(platform_version)
                .expect("expected a cost")
        );
        // Its proof of possession is one such check.
        assert_eq!(
            KeyType::ML_DSA_44
                .proof_of_possession_verify_cost(platform_version)
                .expect("expected a cost"),
            cost
        );
    }

    /// The private key of an ML_DSA_44 key is the seed its key pair is expanded from, as for an
    /// ML_DSA_65 key, and the same seed gives another key under each of the two types.
    #[test]
    fn should_derive_the_ml_dsa_44_public_key_from_the_seed_that_is_its_private_key() {
        let private_key = [3u8; 32];
        let public_key = KeyType::ML_DSA_44
            .public_key_data_from_private_key_data(&private_key, Network::Testnet)
            .expect("expected to derive the public key");
        assert_eq!(public_key.len(), KeyType::ML_DSA_44.default_size());
        assert_eq!(public_key, ml_dsa_44::public_key_from_seed(&private_key));
        assert_eq!(
            KeyType::ML_DSA_44
                .public_key_data_from_private_key_slice(&private_key, Network::Testnet)
                .expect("expected to derive the public key"),
            public_key
        );
        assert!(matches!(
            KeyType::ML_DSA_44.public_key_data_from_private_key_slice(&[3u8; 64], Network::Testnet),
            Err(ProtocolError::PrivateKeySizeError { got: 64 })
        ));
        assert_ne!(
            public_key[..],
            KeyType::ML_DSA_65
                .public_key_data_from_private_key_data(&private_key, Network::Testnet)
                .expect("expected to derive the public key")[..public_key.len()]
        );
    }

    #[cfg(feature = "random-public-keys")]
    #[test]
    fn should_make_a_random_ml_dsa_44_key_with_the_seed_that_is_its_private_key() {
        use rand::SeedableRng;

        let platform_version = PlatformVersion::latest();
        let mut rng = StdRng::seed_from_u64(44);
        let data = KeyType::ML_DSA_44
            .random_public_key_data(&mut rng, platform_version)
            .expect("expected key data");
        assert_eq!(data.len(), ml_dsa_44::PUBLIC_KEY_SIZE);
        let (public_key, private_key) = KeyType::ML_DSA_44
            .random_public_and_private_key_data(&mut rng, platform_version)
            .expect("expected a key pair");
        assert_eq!(public_key, ml_dsa_44::public_key_from_seed(&private_key));
    }

    /// The list is in the order a client that picks a key itself takes them: the signature of
    /// each type is no larger than that of the next, so an ML_DSA_44 key is taken before an
    /// ML_DSA_65 key.
    #[cfg(feature = "message-signing")]
    #[test]
    fn should_list_the_key_types_a_private_key_signs_for_by_signature_size() {
        let sizes: Vec<usize> = KeyType::PRIVATE_KEY_SIGNING_TYPES
            .iter()
            .map(|key_type| {
                key_type
                    .sign_with_private_key(&vec![5u8; key_type.private_key_size()], b"data")
                    .expect("expected a signature")
                    .len()
            })
            .collect();
        assert!(sizes.is_sorted(), "{sizes:?}");
        let position = |key_type| {
            KeyType::PRIVATE_KEY_SIGNING_TYPES
                .iter()
                .position(|listed| *listed == key_type)
                .expect("expected the key type in the list")
        };
        assert!(position(KeyType::ML_DSA_44) < position(KeyType::ML_DSA_65));
        assert!(position(KeyType::ECDSA_HASH160) < position(KeyType::ML_DSA_44));
        assert!(position(KeyType::ML_DSA_65) < position(KeyType::ML_DSA_65_ECDSA_P384));
        assert!(
            position(KeyType::ML_DSA_65_ECDSA_P384)
                < position(KeyType::ML_DSA_65_ECDSA_P384_HASH256)
        );
    }

    /// The ordered list holds exactly the key types a private key signs for.
    #[test]
    fn should_list_exactly_the_key_types_a_private_key_signs_for() {
        for key_type in KeyType::all_key_types() {
            assert_eq!(
                KeyType::PRIVATE_KEY_SIGNING_TYPES.contains(&key_type),
                key_type.signs_with_private_key(),
                "{key_type}"
            );
        }
    }

    #[cfg(feature = "message-signing")]
    mod sign_with_private_key {
        use super::*;

        /// Checks `signature` over `data` the way Platform checks a signature by a key of
        /// `key_type` whose data is `key_data`.
        fn verify_as_platform_does(
            key_type: KeyType,
            key_data: &[u8],
            data: &[u8],
            signature: &[u8],
        ) {
            let verified = match key_type {
                KeyType::ECDSA_SECP256K1 => {
                    dashcore::signer::verify_data_signature(data, signature, key_data)
                        .map_err(|e| e.to_string())
                }
                KeyType::ECDSA_HASH160 => dashcore::signer::verify_hash_signature(
                    &dashcore::signer::double_sha(data),
                    signature,
                    key_data,
                )
                .map_err(|e| e.to_string()),
                KeyType::ML_DSA_65 => ml_dsa_65::verify_data_signature(data, signature, key_data)
                    .map_err(|e| e.to_string()),
                KeyType::ML_DSA_44 => ml_dsa_44::verify_data_signature(data, signature, key_data)
                    .map_err(|e| e.to_string()),
                KeyType::ML_DSA_65_HASH256 => {
                    ml_dsa_65::verify_data_signature_with_public_key(data, signature, key_data)
                        .map_err(|e| e.to_string())
                }
                KeyType::SLH_DSA_SHA2_128S => {
                    slh_dsa_sha2_128s::verify_data_signature(data, signature, key_data)
                        .map_err(|e| e.to_string())
                }
                KeyType::ML_DSA_65_ECDSA_P384 => {
                    ml_dsa_65_ecdsa_p384::verify_data_signature(data, signature, key_data)
                        .map_err(|e| e.to_string())
                }
                KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
                    ml_dsa_65_ecdsa_p384::verify_data_signature_with_public_key(
                        data, signature, key_data,
                    )
                    .map_err(|e| e.to_string())
                }
                other => panic!("{other} signs nothing with a private key"),
            };
            assert_eq!(verified, Ok(()), "{key_type}");
        }

        /// Every key type that signs with its private key gives a signature of its own scheme and
        /// size, which verifies against the key data that private key gives.
        #[test]
        fn should_sign_with_the_private_key_in_the_form_platform_checks() {
            let data = b"signable bytes of a state transition";
            let expected_sizes = [
                (KeyType::ECDSA_SECP256K1, 65),
                (KeyType::ECDSA_HASH160, 65),
                (KeyType::ML_DSA_44, ml_dsa_44::SIGNATURE_SIZE),
                (KeyType::ML_DSA_65, ml_dsa_65::SIGNATURE_SIZE),
                (
                    KeyType::ML_DSA_65_HASH256,
                    ml_dsa_65::SIGNATURE_WITH_PUBLIC_KEY_SIZE,
                ),
                (
                    KeyType::SLH_DSA_SHA2_128S,
                    slh_dsa_sha2_128s::SIGNATURE_SIZE,
                ),
                (
                    KeyType::ML_DSA_65_ECDSA_P384,
                    ml_dsa_65_ecdsa_p384::SIGNATURE_SIZE,
                ),
                (
                    KeyType::ML_DSA_65_ECDSA_P384_HASH256,
                    ml_dsa_65_ecdsa_p384::SIGNATURE_WITH_PUBLIC_KEY_SIZE,
                ),
            ];
            for (key_type, expected_size) in expected_sizes {
                assert!(key_type.signs_with_private_key(), "{key_type}");
                let private_key = vec![5u8; key_type.private_key_size()];
                let key_data = key_type
                    .public_key_data_from_private_key_slice(&private_key, Network::Testnet)
                    .expect("expected the key data of the private key");
                let signature = key_type
                    .sign_with_private_key(&private_key, data)
                    .expect("expected a signature");
                assert_eq!(signature.len(), expected_size, "{key_type}");
                verify_as_platform_does(key_type, &key_data, data, &signature);
            }
        }

        /// The key types `signs_with_private_key` refuses are the ones `sign_with_private_key`
        /// refuses, so a signer that asks the first before it reads a secret never reaches a
        /// refusal of the second.
        #[test]
        fn should_refuse_to_sign_exactly_for_the_key_types_that_do_not_sign_with_a_private_key() {
            for key_type in KeyType::all_key_types() {
                let private_key = vec![5u8; key_type.private_key_size()];
                let signed = key_type.sign_with_private_key(&private_key, b"data");
                assert_eq!(
                    signed.is_ok(),
                    key_type.signs_with_private_key(),
                    "{key_type}: {signed:?}"
                );
                if !key_type.signs_with_private_key() {
                    assert!(
                        matches!(signed, Err(ProtocolError::InvalidSigningKeyTypeError(_))),
                        "{key_type}"
                    );
                }
            }
        }

        /// A post-quantum seed of the wrong size is refused rather than cut or padded, and so is
        /// a private key of either composite key type that is not its 80 byte seed and scalar.
        #[test]
        fn should_refuse_a_post_quantum_seed_that_is_not_32_bytes() {
            for composite in [
                KeyType::ML_DSA_65_ECDSA_P384,
                KeyType::ML_DSA_65_ECDSA_P384_HASH256,
            ] {
                for size in [32, 79, 81] {
                    assert!(
                        matches!(
                            composite.sign_with_private_key(&vec![5u8; size], b"data"),
                            Err(ProtocolError::PrivateKeyWrongSizeError { expected: 80, .. })
                        ),
                        "{composite}: {size}"
                    );
                }
            }
            for key_type in [
                KeyType::ML_DSA_44,
                KeyType::ML_DSA_65,
                KeyType::ML_DSA_65_HASH256,
                KeyType::SLH_DSA_SHA2_128S,
            ] {
                assert!(
                    key_type.sign_with_private_key(&[5u8; 31], b"data").is_err(),
                    "{key_type}"
                );
                assert!(
                    key_type.sign_with_private_key(&[5u8; 33], b"data").is_err(),
                    "{key_type}"
                );
            }
        }
    }
}
