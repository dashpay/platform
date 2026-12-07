//! The wallet secret the key derivation bindings take: a BIP39 seed, or the mnemonic it is made
//! from, read from an options object, with every copy wiped on drop. Shared by the bindings that
//! derive keys from a wallet's seed; the derivations themselves are the SDK's.

use crate::error::WasmSdkError;
use dash_sdk::dpp::dashcore::Network;
use dash_sdk::dpp::key_wallet::Mnemonic;
use js_sys::{JsString, Object, Reflect};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_dpp2::utils::{
    try_from_options_optional_with, try_from_options_with, try_to_bytes, try_to_u32,
};
use wasm_dpp2::NetworkWasm;
use zeroize::Zeroizing;

#[wasm_bindgen(typescript_custom_section)]
const WALLET_SEED_SOURCE_TS: &'static str = r#"
/**
 * The secret a wallet's keys are derived from: its 64 byte BIP39 seed, or the mnemonic (with
 * its passphrase, if any) the seed is made from. Give one of the two.
 *
 * The SDK wipes its own copies of either once it has used them. It cannot wipe a JavaScript
 * string, so a mnemonic stays in the JavaScript heap until the engine collects it; an app that
 * holds the seed should pass the seed, and clear its own `Uint8Array` when done
 * (`seed.fill(0)`).
 */
export type WalletSeedSource =
  | { seed: Uint8Array; mnemonic?: undefined; passphrase?: undefined }
  | { mnemonic: string; passphrase?: string; seed?: undefined };
"#;

/// The 64 byte BIP39 seed of the options' `seed`, or of their `mnemonic` and `passphrase`.
/// Exactly one of `seed` and `mnemonic` must be given. Every copy made here is wiped on drop.
pub(crate) fn seed_from_options(options: &JsValue) -> Result<Zeroizing<[u8; 64]>, WasmSdkError> {
    let seed = try_from_options_optional_with(options, "seed", |value| {
        try_to_bytes(value, "seed").map(Zeroizing::new)
    })?;
    let mnemonic = secret_string_option(options, "mnemonic")?;
    let passphrase = secret_string_option(options, "passphrase")?;
    match (seed, mnemonic) {
        (Some(seed), None) => {
            if passphrase.is_some() {
                return Err(WasmSdkError::invalid_argument(
                    "a passphrase goes with a mnemonic; a seed already includes it",
                ));
            }
            let mut fixed = Zeroizing::new([0u8; 64]);
            if seed.len() != fixed.len() {
                return Err(WasmSdkError::invalid_argument(format!(
                    "a BIP39 seed has 64 bytes, this one has {}",
                    seed.len()
                )));
            }
            fixed.copy_from_slice(&seed);
            Ok(fixed)
        }
        (None, Some(mnemonic)) => seed_of_mnemonic(
            &mnemonic,
            passphrase.as_deref().map(String::as_str).unwrap_or(""),
        ),
        (Some(_), Some(_)) => Err(WasmSdkError::invalid_argument(
            "give either a seed or a mnemonic, not both",
        )),
        (None, None) => Err(WasmSdkError::invalid_argument(
            "a seed or a mnemonic is required",
        )),
    }
}

/// A secret JavaScript string (a mnemonic, a passphrase) as UTF-8 in a buffer wiped on drop.
///
/// A string wasm-bindgen marshals is copied into the module's memory and freed there without
/// being wiped. This reads the string through its handle instead: its UTF-16 code units are
/// decoded straight into a buffer allocated once at the largest size they can need (three
/// UTF-8 bytes per code unit), so it never reallocates and leaves no partial copy behind. A
/// lone surrogate becomes U+FFFD, as wasm-bindgen's conversion (`TextEncoder`) made it, so a
/// passphrase holding one derives the seed it always did.
pub(crate) fn secret_string(
    value: &JsValue,
    name: &str,
) -> Result<Zeroizing<String>, WasmSdkError> {
    let string: &JsString = value
        .dyn_ref()
        .ok_or_else(|| WasmSdkError::invalid_argument(format!("'{name}' must be a string")))?;
    let mut decoded = Zeroizing::new(String::with_capacity(string.length() as usize * 3));
    for character in char::decode_utf16(string.iter()) {
        decoded.push(character.unwrap_or(char::REPLACEMENT_CHARACTER));
    }
    Ok(decoded)
}

/// The options' secret string property `name` ([`secret_string`]), if given.
pub(crate) fn secret_string_option(
    options: &JsValue,
    name: &str,
) -> Result<Option<Zeroizing<String>>, WasmSdkError> {
    let value = Reflect::get(options, &JsValue::from_str(name))
        .map_err(|_| WasmSdkError::invalid_argument(format!("could not read '{name}'")))?;
    if value.is_undefined() || value.is_null() {
        return Ok(None);
    }
    secret_string(&value, name).map(Some)
}

/// The required `mnemonic` and optional `passphrase` of an options object, each in a wiped
/// buffer ([`secret_string`]), and a copy of the options without them, so the other fields can
/// be read with serde, which would copy the secrets into buffers it does not wipe.
///
/// The copy is made first, each value read with `Reflect::get`, which turns a throwing getter
/// into an error, and the secrets are read once, last, the same way: a throw can no longer
/// leave the module with a secret decoded and not wiped.
pub(crate) fn take_mnemonic_from_options(
    options: &JsValue,
) -> Result<(Zeroizing<String>, Zeroizing<String>, JsValue), WasmSdkError> {
    if options.is_undefined() || options.is_null() || !options.is_object() {
        return Err(WasmSdkError::invalid_argument("Options object is required"));
    }
    let rest = Object::new();
    for key in Object::keys(options.unchecked_ref()).iter() {
        if key
            .as_string()
            .is_some_and(|key| key == "mnemonic" || key == "passphrase")
        {
            continue;
        }
        let value = Reflect::get(options, &key).map_err(|_| {
            WasmSdkError::invalid_argument(format!(
                "could not read '{}'",
                key.as_string().unwrap_or_default()
            ))
        })?;
        Reflect::set(&rest, &key, &value)
            .map_err(|_| WasmSdkError::generic("could not copy the options"))?;
    }
    let mnemonic = secret_string_option(options, "mnemonic")?
        .ok_or_else(|| WasmSdkError::invalid_argument("'mnemonic' is required"))?;
    let passphrase = secret_string_option(options, "passphrase")?.unwrap_or_default();
    Ok((mnemonic, passphrase, rest.into()))
}

/// The 64 byte BIP39 seed of `phrase` and `passphrase`, as key-wallet makes it for every Dash
/// wallet (`Mnemonic::from_phrase`): the phrase is normalized into a buffer that is wiped, and
/// its wordlist is the first one whose words and checksum it matches, so a phrase another
/// client accepts (a composed French phrase, words two Chinese wordlists share) gives the same
/// seed here. The seed is wiped on drop.
pub(crate) fn seed_of_mnemonic(
    phrase: &str,
    passphrase: &str,
) -> Result<Zeroizing<[u8; 64]>, WasmSdkError> {
    let mnemonic = Mnemonic::from_phrase(phrase)
        .map_err(|e| WasmSdkError::invalid_argument(format!("Invalid mnemonic phrase: {e}")))?;
    Ok(mnemonic.to_seed(passphrase))
}

/// The options' `network`.
pub(crate) fn network_from_options(options: &JsValue) -> Result<Network, WasmSdkError> {
    Ok(try_from_options_with(options, "network", |value| NetworkWasm::try_from(value))?.into())
}

/// The options' integer property `name`.
pub(crate) fn u32_from_options(options: &JsValue, name: &str) -> Result<u32, WasmSdkError> {
    Ok(try_from_options_with(options, name, |value| {
        try_to_u32(value, name)
    })?)
}

#[cfg(all(test, target_arch = "wasm32"))]
mod binding_tests {
    use super::*;
    use wasm_bindgen_test::wasm_bindgen_test;

    /// Characters of every UTF-8 length, one outside the Basic Multilingual Plane (two UTF-16
    /// code units, four UTF-8 bytes) included, read back exactly.
    #[wasm_bindgen_test]
    fn should_read_a_secret_string_of_every_character_width() {
        let text = "a é 中 𝄞 phrase";
        let read = secret_string(&JsValue::from_str(text), "mnemonic").expect("a string");
        assert_eq!(read.as_str(), text);
        assert!(read.capacity() >= read.len());
    }

    /// A lone surrogate reads as U+FFFD, as wasm-bindgen's conversion made it, so a passphrase
    /// holding one derives the seed it derived before; a value that is no string is refused.
    #[wasm_bindgen_test]
    fn should_replace_a_lone_surrogate_and_refuse_a_value_that_is_no_string() {
        let lone = JsString::from_char_code(&[0x61, 0xD800]);
        assert_eq!(
            secret_string(&lone, "passphrase")
                .expect("a string")
                .as_str(),
            "a\u{FFFD}"
        );
        let phrase = "abandon abandon abandon abandon abandon abandon abandon abandon abandon \
                      abandon abandon about";
        assert_eq!(
            seed_of_mnemonic(
                phrase,
                &secret_string(&lone, "passphrase").expect("a string")
            )
            .expect("a seed"),
            seed_of_mnemonic(phrase, "a\u{FFFD}").expect("a seed")
        );
        assert!(secret_string(&JsValue::from_f64(1.0), "mnemonic").is_err());
    }

    /// A getter that throws is an error, not an exception leaving the module.
    #[wasm_bindgen_test]
    fn should_refuse_options_whose_getter_throws() {
        for key in ["network", "passphrase"] {
            let options = Object::new();
            Reflect::set(
                &options,
                &JsValue::from_str("mnemonic"),
                &JsValue::from_str("abandon about"),
            )
            .expect("fixture property");
            let descriptor = Object::new();
            Reflect::set(
                &descriptor,
                &JsValue::from_str("get"),
                &js_sys::Function::new_no_args("throw new Error('getter')"),
            )
            .expect("fixture property");
            Reflect::set(
                &descriptor,
                &JsValue::from_str("enumerable"),
                &JsValue::TRUE,
            )
            .expect("fixture property");
            Object::define_property(&options, &JsValue::from_str(key), &descriptor);
            assert!(
                take_mnemonic_from_options(&options.into()).is_err(),
                "{key}"
            );
        }
    }

    /// The secrets come out in wiped buffers and the rest of the options without them.
    #[wasm_bindgen_test]
    fn should_leave_the_secrets_out_of_the_rest_of_the_options() {
        let options = Object::new();
        for (key, value) in [
            ("mnemonic", "abandon about"),
            ("passphrase", "TREZOR"),
            ("network", "testnet"),
        ] {
            Reflect::set(&options, &JsValue::from_str(key), &JsValue::from_str(value))
                .expect("fixture property");
        }
        let (mnemonic, passphrase, rest) =
            take_mnemonic_from_options(&options.into()).expect("the options");
        assert_eq!(mnemonic.as_str(), "abandon about");
        assert_eq!(passphrase.as_str(), "TREZOR");
        for key in ["mnemonic", "passphrase"] {
            assert!(Reflect::get(&rest, &JsValue::from_str(key))
                .expect("a property")
                .is_undefined());
        }
        assert_eq!(
            Reflect::get(&rest, &JsValue::from_str("network"))
                .expect("a property")
                .as_string()
                .as_deref(),
            Some("testnet")
        );
    }
}
