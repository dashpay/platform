use crate::identity::KeyType;
use crate::util::{ecdsa_p384, ml_dsa_44, ml_dsa_65, ml_dsa_65_ecdsa_p384, slh_dsa_sha2_128s};
use dashcore_crypto::bls::{BLS_PK_LEN, BLS_SIG_LEN};
use dashcore_crypto::ecdsa::{ECDSA_PK_LEN, ECDSA_REC_SIG_LEN};

/// Signature schemes used by witness entries. A stored key hash refers to the same scheme
/// as the corresponding full key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SignatureScheme {
    Secp256k1,
    Bls12381,
    EcdsaP384,
    MlDsa44,
    MlDsa65,
    SlhDsaSha2128s,
    MlDsa65EcdsaP384,
}

impl SignatureScheme {
    pub const fn for_key_type(key_type: KeyType) -> Option<Self> {
        Some(match key_type {
            KeyType::ECDSA_SECP256K1 | KeyType::ECDSA_HASH160 => Self::Secp256k1,
            KeyType::BLS12_381 => Self::Bls12381,
            KeyType::ECDSA_P384 => Self::EcdsaP384,
            KeyType::ML_DSA_44 => Self::MlDsa44,
            KeyType::ML_DSA_65 | KeyType::ML_DSA_65_HASH256 => Self::MlDsa65,
            KeyType::SLH_DSA_SHA2_128S => Self::SlhDsaSha2128s,
            KeyType::ML_DSA_65_ECDSA_P384 | KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
                Self::MlDsa65EcdsaP384
            }
            KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ML_KEM_768
            | KeyType::ML_KEM_1024
            | KeyType::ML_KEM_768_ECDH_P384 => return None,
        })
    }

    /// Length of a full public key, compressed for elliptic curves. The secp256k1 verifier
    /// also accepts a known key in the 65-byte uncompressed SEC1 encoding.
    pub const fn public_key_len(self) -> usize {
        match self {
            Self::Secp256k1 => ECDSA_PK_LEN,
            Self::Bls12381 => BLS_PK_LEN,
            Self::EcdsaP384 => ecdsa_p384::PUBLIC_KEY_SIZE,
            Self::MlDsa44 => ml_dsa_44::PUBLIC_KEY_SIZE,
            Self::MlDsa65 => ml_dsa_65::PUBLIC_KEY_SIZE,
            Self::SlhDsaSha2128s => slh_dsa_sha2_128s::PUBLIC_KEY_SIZE,
            Self::MlDsa65EcdsaP384 => ml_dsa_65_ecdsa_p384::PUBLIC_KEY_SIZE,
        }
    }

    /// Length of the signature alone, excluding any carried key and length prefix.
    pub const fn signature_len(self) -> usize {
        match self {
            Self::Secp256k1 => ECDSA_REC_SIG_LEN,
            Self::Bls12381 => BLS_SIG_LEN,
            Self::EcdsaP384 => ecdsa_p384::SIGNATURE_SIZE,
            Self::MlDsa44 => ml_dsa_44::SIGNATURE_SIZE,
            Self::MlDsa65 => ml_dsa_65::SIGNATURE_SIZE,
            Self::SlhDsaSha2128s => slh_dsa_sha2_128s::SIGNATURE_SIZE,
            Self::MlDsa65EcdsaP384 => ml_dsa_65_ecdsa_p384::SIGNATURE_SIZE,
        }
    }
}

/// Number of bytes inside the identity slot's length-prefixed byte string.
pub const fn identity_entry_len(key_type: KeyType) -> Option<usize> {
    match key_type {
        KeyType::ML_DSA_65_HASH256 => Some(ml_dsa_65::SIGNATURE_WITH_PUBLIC_KEY_SIZE),
        KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
            Some(ml_dsa_65_ecdsa_p384::SIGNATURE_WITH_PUBLIC_KEY_SIZE)
        }
        KeyType::ECDSA_SECP256K1
        | KeyType::ECDSA_HASH160
        | KeyType::BLS12_381
        | KeyType::ECDSA_P384
        | KeyType::ML_DSA_44
        | KeyType::ML_DSA_65
        | KeyType::SLH_DSA_SHA2_128S
        | KeyType::ML_DSA_65_ECDSA_P384 => match SignatureScheme::for_key_type(key_type) {
            Some(scheme) => Some(scheme.signature_len()),
            None => None,
        },
        KeyType::BIP13_SCRIPT_HASH
        | KeyType::EDDSA_25519_HASH160
        | KeyType::ML_KEM_768
        | KeyType::ML_KEM_1024
        | KeyType::ML_KEM_768_ECDH_P384 => None,
    }
}
