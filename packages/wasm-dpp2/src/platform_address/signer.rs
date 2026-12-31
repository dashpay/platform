//! Platform address signer for WASM bindings.
//!
//! `PlatformAddressSigner` wraps the Rust signer `simple_signer::PlatformAddressKeySigner`,
//! which holds the private keys, picks the key and the witness for an address and signs; this
//! binding converts arguments and errors only.

use super::{PlatformAddressLikeJs, PlatformAddressWasm};
use crate::core::private_key::PrivateKeyWasm;
use crate::enums::keys::key_type::{KeyTypeLikeJs, KeyTypeWasm};
use crate::error::{WasmDppError, WasmDppResult};
use crate::impl_try_from_js_value;
use crate::impl_try_from_options;
use crate::impl_wasm_type_info;
use dpp::ProtocolError;
use dpp::address_funds::{AddressPublicKey, AddressWitness, PlatformAddress};
use dpp::identity::KeyType;
use dpp::identity::signer::Signer;
use dpp::platform_value::BinaryData;
use simple_signer::PlatformAddressKeySigner;
use std::fmt;
use wasm_bindgen::prelude::*;
use zeroize::Zeroizing;

/// A signer for Platform address-based state transitions.
///
/// It holds private keys for Platform addresses and signs the state transitions that spend
/// from them: secp256k1 keys of `P2PKH` addresses (`addKey`) and post-quantum keys of `P2PQKH`
/// addresses (`addP2pqkhKey`), so one signer spends from both kinds in one transition. The
/// signer is `simple_signer::PlatformAddressKeySigner`.
///
/// It cannot sign for a `P2PQSH` address (a key set with a threshold), and no other signer of
/// this SDK can. The SDK can send credits to one, and can broadcast a spend from one only when it
/// was signed elsewhere (`broadcastRawStateTransition`).
#[wasm_bindgen(js_name = "PlatformAddressSigner")]
#[derive(Clone, Default)]
pub struct PlatformAddressSignerWasm {
    signer: PlatformAddressKeySigner,
}

impl fmt::Debug for PlatformAddressSignerWasm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlatformAddressSigner")
            .field("key_count", &self.key_count())
            .finish()
    }
}

#[wasm_bindgen(js_class = PlatformAddressSigner)]
impl PlatformAddressSignerWasm {
    /// Creates a new empty PlatformAddressSigner.
    #[wasm_bindgen(constructor)]
    pub fn constructor() -> PlatformAddressSignerWasm {
        PlatformAddressSignerWasm::default()
    }

    /// Adds a private key and derives the Platform address from it.
    ///
    /// The address is derived as: P2PKH(Hash160(compressed_public_key)). A key from an
    /// uncompressed WIF is refused: Platform checks a P2PKH witness against the compressed
    /// public key, so the address of the uncompressed one cannot be spent from.
    ///
    /// @param privateKey - The PrivateKey object
    /// @returns The derived Platform address
    #[wasm_bindgen(js_name = "addKey")]
    pub fn add_key(
        &mut self,
        #[wasm_bindgen(js_name = "privateKey")] private_key: &PrivateKeyWasm,
    ) -> WasmDppResult<PlatformAddressWasm> {
        Ok(self.signer.add_p2pkh_key(private_key.inner())?.into())
    }

    /// Adds the private key of a post-quantum `P2PQKH` address of a key type and returns the
    /// address: the hash of the public key the private key generates. The signer spends from
    /// the address with a witness that carries the public key and does not ask to store it,
    /// which is valid whatever Platform holds for the address.
    ///
    /// A key type an address may not use, and a private key of another size than the key
    /// type's, are refused (dpp's `AddressPublicKey::from_private_key`). The signer wipes its
    /// copy of the private key when it drops it; the caller's array stays the caller's to
    /// clear.
    ///
    /// @param keyType - The address key's type, such as `ML_DSA_65`
    /// @param privateKey - The private key's bytes
    /// @returns The `P2PQKH` address
    #[wasm_bindgen(js_name = "addP2pqkhKey")]
    pub fn add_p2pqkh_key(
        &mut self,
        #[wasm_bindgen(js_name = "keyType")] key_type: KeyTypeLikeJs,
        #[wasm_bindgen(js_name = "privateKey")] private_key: Vec<u8>,
    ) -> WasmDppResult<PlatformAddressWasm> {
        // Owned, so the copy wasm-bindgen made of the caller's bytes is wiped whatever happens.
        let private_key = Zeroizing::new(private_key);
        let key_type: KeyType = KeyTypeWasm::try_from(key_type)?.into();
        Ok(self.signer.add_p2pqkh_key(key_type, private_key)?.into())
    }

    /// Returns the number of keys in this signer, of both kinds.
    #[wasm_bindgen(getter = keyCount)]
    pub fn key_count(&self) -> usize {
        self.signer.len()
    }

    /// Returns true if this signer has a key for the given address.
    #[wasm_bindgen(js_name = "hasKey")]
    pub fn has_key(&self, address: PlatformAddressLikeJs) -> WasmDppResult<bool> {
        let platform_address: PlatformAddressWasm = address.try_into()?;
        Ok(self.signer.can_sign_with(&platform_address.into()))
    }

    /// Returns the secp256k1 private keys of `P2PKH` addresses as an array of
    /// {addressHash: Uint8Array, privateKey: Uint8Array}; the keys of `P2PQKH` addresses are
    /// never handed out. This is used internally for cross-package access.
    #[wasm_bindgen(js_name = "getPrivateKeysBytes")]
    pub fn get_private_keys_bytes(&self) -> WasmDppResult<js_sys::Array> {
        let result = js_sys::Array::new();
        for (hash, private_key) in self.signer.p2pkh_private_keys() {
            let entry = js_sys::Object::new();
            let hash_array = js_sys::Uint8Array::from(&hash[..]);
            let key_array = js_sys::Uint8Array::from(&private_key[..]);
            js_sys::Reflect::set(&entry, &JsValue::from_str("addressHash"), &hash_array)
                .map_err(|_| WasmDppError::generic("Failed to set addressHash property"))?;
            js_sys::Reflect::set(&entry, &JsValue::from_str("privateKey"), &key_array)
                .map_err(|_| WasmDppError::generic("Failed to set privateKey property"))?;
            result.push(&entry);
        }
        Ok(result)
    }
}

#[async_trait::async_trait]
impl Signer<PlatformAddress> for PlatformAddressSignerWasm {
    async fn sign(
        &self,
        address: &PlatformAddress,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        self.signer.sign(address, data).await
    }

    async fn sign_create_witness(
        &self,
        address: &PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        self.signer.sign_create_witness(address, data).await
    }

    fn can_sign_with(&self, address: &PlatformAddress) -> bool {
        self.signer.can_sign_with(address)
    }
}

impl PlatformAddressSignerWasm {
    /// Returns a reference to the inner signer for use in Rust code.
    pub fn inner(&self) -> &Self {
        self
    }

    /// Adds a `P2PQKH` address key pair whose public key the caller generated with the private
    /// key (a key it just derived), so it is not generated again; see
    /// `PlatformAddressKeySigner::add_p2pqkh_key_pair`.
    pub fn add_p2pqkh_key_pair(
        &mut self,
        public_key: AddressPublicKey,
        private_key: Zeroizing<Vec<u8>>,
    ) -> PlatformAddressWasm {
        self.signer
            .add_p2pqkh_key_pair(public_key, private_key)
            .into()
    }
}

impl_try_from_js_value!(PlatformAddressSignerWasm, "PlatformAddressSigner");
impl_try_from_options!(PlatformAddressSignerWasm);
impl_wasm_type_info!(PlatformAddressSignerWasm, PlatformAddressSigner);
