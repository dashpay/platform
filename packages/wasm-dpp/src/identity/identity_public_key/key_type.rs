use dpp::identity::KeyType;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(js_name=KeyType)]
#[allow(non_camel_case_types)]
pub enum KeyTypeWasm {
    ECDSA_SECP256K1 = 0,
    BLS12_381 = 1,
    ECDSA_HASH160 = 2,
    BIP13_SCRIPT_HASH = 3,
    EDDSA_25519_HASH160 = 4,
    ML_DSA_65 = 5,
    ML_KEM_768 = 6,
    ML_KEM_1024 = 7,
    SLH_DSA_SHA2_128S = 8,
    ML_DSA_65_HASH256 = 9,
    ECDSA_P384 = 10,
    ML_DSA_65_ECDSA_P384 = 11,
    ML_DSA_44 = 12,
    ML_KEM_768_ECDH_P384 = 13,
    ML_DSA_65_ECDSA_P384_HASH256 = 14,
}

impl From<KeyType> for KeyTypeWasm {
    fn from(key_type: KeyType) -> Self {
        match key_type {
            KeyType::ECDSA_SECP256K1 => Self::ECDSA_SECP256K1,
            KeyType::BLS12_381 => Self::BLS12_381,
            KeyType::ECDSA_HASH160 => Self::ECDSA_HASH160,
            KeyType::BIP13_SCRIPT_HASH => Self::BIP13_SCRIPT_HASH,
            KeyType::EDDSA_25519_HASH160 => Self::EDDSA_25519_HASH160,
            KeyType::ML_DSA_65 => Self::ML_DSA_65,
            KeyType::ML_KEM_768 => Self::ML_KEM_768,
            KeyType::ML_KEM_1024 => Self::ML_KEM_1024,
            KeyType::SLH_DSA_SHA2_128S => Self::SLH_DSA_SHA2_128S,
            KeyType::ML_DSA_65_HASH256 => Self::ML_DSA_65_HASH256,
            KeyType::ECDSA_P384 => Self::ECDSA_P384,
            KeyType::ML_DSA_65_ECDSA_P384 => Self::ML_DSA_65_ECDSA_P384,
            KeyType::ML_DSA_44 => Self::ML_DSA_44,
            KeyType::ML_KEM_768_ECDH_P384 => Self::ML_KEM_768_ECDH_P384,
            KeyType::ML_DSA_65_ECDSA_P384_HASH256 => Self::ML_DSA_65_ECDSA_P384_HASH256,
        }
    }
}
