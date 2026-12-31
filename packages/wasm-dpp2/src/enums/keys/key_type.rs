use crate::error::WasmDppError;
use dpp::identity::KeyType;
use wasm_bindgen::JsValue;
use wasm_bindgen::prelude::wasm_bindgen;

#[wasm_bindgen(typescript_custom_section)]
const TS_TYPES: &str = r#"
/**
 * Flexible input type for KeyType - accepts the enum, string name, or numeric value.
 */
export type KeyTypeLike = KeyType | "ecdsa_secp256k1" | "bls12_381" | "ecdsa_hash160" | "bip13_script_hash" | "eddsa_25519_hash160" | "ml_dsa_65" | "ml_kem_768" | "ml_kem_1024" | "slh_dsa_sha2_128s" | "ml_dsa_65_hash256" | "ecdsa_p384" | "ml_dsa_65_ecdsa_p384" | "ml_dsa_44" | "ml_kem_768_ecdh_p384" | "ml_dsa_65_ecdsa_p384_hash256" | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 | 12 | 13 | 14;
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "KeyTypeLike")]
    pub type KeyTypeLikeJs;
}

impl TryFrom<KeyTypeLikeJs> for KeyTypeWasm {
    type Error = WasmDppError;

    fn try_from(value: KeyTypeLikeJs) -> Result<Self, Self::Error> {
        let js_value: JsValue = value.into();
        KeyTypeWasm::try_from(js_value)
    }
}

impl TryFrom<KeyTypeLikeJs> for KeyType {
    type Error = WasmDppError;

    fn try_from(value: KeyTypeLikeJs) -> Result<Self, Self::Error> {
        let wasm: KeyTypeWasm = value.try_into()?;
        Ok(KeyType::from(wasm))
    }
}

#[allow(non_camel_case_types)]
#[wasm_bindgen(js_name = "KeyType")]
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

impl TryFrom<&JsValue> for KeyTypeWasm {
    type Error = WasmDppError;

    fn try_from(value: &JsValue) -> Result<Self, Self::Error> {
        if value.is_string() {
            match value.as_string() {
                None => Err(WasmDppError::invalid_argument(
                    "cannot read value from enum",
                )),
                Some(enum_val) => match enum_val.to_lowercase().as_str() {
                    "ecdsa_secp256k1" => Ok(KeyTypeWasm::ECDSA_SECP256K1),
                    "bls12_381" => Ok(KeyTypeWasm::BLS12_381),
                    "ecdsa_hash160" => Ok(KeyTypeWasm::ECDSA_HASH160),
                    "bip13_script_hash" => Ok(KeyTypeWasm::BIP13_SCRIPT_HASH),
                    "eddsa_25519_hash160" => Ok(KeyTypeWasm::EDDSA_25519_HASH160),
                    "ml_dsa_65" => Ok(KeyTypeWasm::ML_DSA_65),
                    "ml_kem_768" => Ok(KeyTypeWasm::ML_KEM_768),
                    "ml_kem_1024" => Ok(KeyTypeWasm::ML_KEM_1024),
                    "slh_dsa_sha2_128s" => Ok(KeyTypeWasm::SLH_DSA_SHA2_128S),
                    "ml_dsa_65_hash256" => Ok(KeyTypeWasm::ML_DSA_65_HASH256),
                    "ecdsa_p384" => Ok(KeyTypeWasm::ECDSA_P384),
                    "ml_dsa_65_ecdsa_p384" => Ok(KeyTypeWasm::ML_DSA_65_ECDSA_P384),
                    "ml_dsa_44" => Ok(KeyTypeWasm::ML_DSA_44),
                    "ml_kem_768_ecdh_p384" => Ok(KeyTypeWasm::ML_KEM_768_ECDH_P384),
                    "ml_dsa_65_ecdsa_p384_hash256" => Ok(KeyTypeWasm::ML_DSA_65_ECDSA_P384_HASH256),
                    _ => Err(WasmDppError::invalid_argument(format!(
                        "unsupported key type {}",
                        enum_val
                    ))),
                },
            }
        } else {
            match value.as_f64() {
                None => Err(WasmDppError::invalid_argument(
                    "cannot read value from enum",
                )),
                // Only a whole number that fits a byte is cast: the cast alone would read 5.5
                // as 5, and -1 and NaN as 0. Which bytes are key types is dpp's to say.
                Some(enum_val) => {
                    let key_type = (enum_val.fract() == 0.0
                        && (0.0..=f64::from(u8::MAX)).contains(&enum_val))
                    .then(|| KeyType::try_from(enum_val as u8).ok())
                    .flatten();
                    match key_type {
                        Some(key_type) => Ok(key_type.into()),
                        None => Err(WasmDppError::invalid_argument(format!(
                            "unsupported key type ({})",
                            enum_val
                        ))),
                    }
                }
            }
        }
    }
}

impl TryFrom<JsValue> for KeyTypeWasm {
    type Error = WasmDppError;

    fn try_from(value: JsValue) -> Result<Self, Self::Error> {
        Self::try_from(&value)
    }
}

impl From<KeyTypeWasm> for String {
    fn from(value: KeyTypeWasm) -> Self {
        match value {
            KeyTypeWasm::ECDSA_SECP256K1 => String::from("ECDSA_SECP256K1"),
            KeyTypeWasm::BLS12_381 => String::from("BLS12_381"),
            KeyTypeWasm::ECDSA_HASH160 => String::from("ECDSA_HASH160"),
            KeyTypeWasm::BIP13_SCRIPT_HASH => String::from("BIP13_SCRIPT_HASH"),
            KeyTypeWasm::EDDSA_25519_HASH160 => String::from("EDDSA_25519_HASH160"),
            KeyTypeWasm::ML_DSA_65 => String::from("ML_DSA_65"),
            KeyTypeWasm::ML_KEM_768 => String::from("ML_KEM_768"),
            KeyTypeWasm::ML_KEM_1024 => String::from("ML_KEM_1024"),
            KeyTypeWasm::SLH_DSA_SHA2_128S => String::from("SLH_DSA_SHA2_128S"),
            KeyTypeWasm::ML_DSA_65_HASH256 => String::from("ML_DSA_65_HASH256"),
            KeyTypeWasm::ECDSA_P384 => String::from("ECDSA_P384"),
            KeyTypeWasm::ML_DSA_65_ECDSA_P384 => String::from("ML_DSA_65_ECDSA_P384"),
            KeyTypeWasm::ML_DSA_44 => String::from("ML_DSA_44"),
            KeyTypeWasm::ML_KEM_768_ECDH_P384 => String::from("ML_KEM_768_ECDH_P384"),
            KeyTypeWasm::ML_DSA_65_ECDSA_P384_HASH256 => {
                String::from("ML_DSA_65_ECDSA_P384_HASH256")
            }
        }
    }
}

impl From<KeyTypeWasm> for KeyType {
    fn from(key_type: KeyTypeWasm) -> Self {
        match key_type {
            KeyTypeWasm::ECDSA_SECP256K1 => KeyType::ECDSA_SECP256K1,
            KeyTypeWasm::BLS12_381 => KeyType::BLS12_381,
            KeyTypeWasm::ECDSA_HASH160 => KeyType::ECDSA_HASH160,
            KeyTypeWasm::BIP13_SCRIPT_HASH => KeyType::BIP13_SCRIPT_HASH,
            KeyTypeWasm::EDDSA_25519_HASH160 => KeyType::EDDSA_25519_HASH160,
            KeyTypeWasm::ML_DSA_65 => KeyType::ML_DSA_65,
            KeyTypeWasm::ML_KEM_768 => KeyType::ML_KEM_768,
            KeyTypeWasm::ML_KEM_1024 => KeyType::ML_KEM_1024,
            KeyTypeWasm::SLH_DSA_SHA2_128S => KeyType::SLH_DSA_SHA2_128S,
            KeyTypeWasm::ML_DSA_65_HASH256 => KeyType::ML_DSA_65_HASH256,
            KeyTypeWasm::ECDSA_P384 => KeyType::ECDSA_P384,
            KeyTypeWasm::ML_DSA_65_ECDSA_P384 => KeyType::ML_DSA_65_ECDSA_P384,
            KeyTypeWasm::ML_DSA_44 => KeyType::ML_DSA_44,
            KeyTypeWasm::ML_KEM_768_ECDH_P384 => KeyType::ML_KEM_768_ECDH_P384,
            KeyTypeWasm::ML_DSA_65_ECDSA_P384_HASH256 => KeyType::ML_DSA_65_ECDSA_P384_HASH256,
        }
    }
}

impl From<KeyType> for KeyTypeWasm {
    fn from(key_type: KeyType) -> Self {
        match key_type {
            KeyType::ECDSA_SECP256K1 => KeyTypeWasm::ECDSA_SECP256K1,
            KeyType::BLS12_381 => KeyTypeWasm::BLS12_381,
            KeyType::ECDSA_HASH160 => KeyTypeWasm::ECDSA_HASH160,
            KeyType::BIP13_SCRIPT_HASH => KeyTypeWasm::BIP13_SCRIPT_HASH,
            KeyType::EDDSA_25519_HASH160 => KeyTypeWasm::EDDSA_25519_HASH160,
            KeyType::ML_DSA_65 => KeyTypeWasm::ML_DSA_65,
            KeyType::ML_KEM_768 => KeyTypeWasm::ML_KEM_768,
            KeyType::ML_KEM_1024 => KeyTypeWasm::ML_KEM_1024,
            KeyType::SLH_DSA_SHA2_128S => KeyTypeWasm::SLH_DSA_SHA2_128S,
            KeyType::ML_DSA_65_HASH256 => KeyTypeWasm::ML_DSA_65_HASH256,
            KeyType::ECDSA_P384 => KeyTypeWasm::ECDSA_P384,
            KeyType::ML_DSA_65_ECDSA_P384 => KeyTypeWasm::ML_DSA_65_ECDSA_P384,
            KeyType::ML_DSA_44 => KeyTypeWasm::ML_DSA_44,
            KeyType::ML_KEM_768_ECDH_P384 => KeyTypeWasm::ML_KEM_768_ECDH_P384,
            KeyType::ML_DSA_65_ECDSA_P384_HASH256 => KeyTypeWasm::ML_DSA_65_ECDSA_P384_HASH256,
        }
    }
}

impl From<KeyTypeWasm> for u8 {
    fn from(key_type: KeyTypeWasm) -> Self {
        match key_type {
            KeyTypeWasm::ECDSA_SECP256K1 => 0,
            KeyTypeWasm::BLS12_381 => 1,
            KeyTypeWasm::ECDSA_HASH160 => 2,
            KeyTypeWasm::BIP13_SCRIPT_HASH => 3,
            KeyTypeWasm::EDDSA_25519_HASH160 => 4,
            KeyTypeWasm::ML_DSA_65 => 5,
            KeyTypeWasm::ML_KEM_768 => 6,
            KeyTypeWasm::ML_KEM_1024 => 7,
            KeyTypeWasm::SLH_DSA_SHA2_128S => 8,
            KeyTypeWasm::ML_DSA_65_HASH256 => 9,
            KeyTypeWasm::ECDSA_P384 => 10,
            KeyTypeWasm::ML_DSA_65_ECDSA_P384 => 11,
            KeyTypeWasm::ML_DSA_44 => 12,
            KeyTypeWasm::ML_KEM_768_ECDH_P384 => 13,
            KeyTypeWasm::ML_DSA_65_ECDSA_P384_HASH256 => 14,
        }
    }
}
