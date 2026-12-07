use super::{PlatformAddressLikeJs, PlatformAddressWasm};
use crate::core::private_key::PrivateKeyWasm;
use crate::enums::keys::key_type::{KeyTypeLikeJs, KeyTypeWasm};
use crate::error::{WasmDppError, WasmDppResult};
use crate::impl_try_from_js_value;
use crate::impl_try_from_options;
use crate::impl_wasm_type_info;
use dpp::ProtocolError;
use dpp::address_funds::{AddressWitness, PlatformAddress};
use dpp::dashcore::signer;
use dpp::identity::KeyType;
use dpp::identity::signer::Signer;
use dpp::platform_value::BinaryData;
use simple_signer::P2pqkhAddressKeySigner;
use std::collections::BTreeMap;
use std::fmt;
use wasm_bindgen::prelude::*;
use zeroize::Zeroizing;

/// A signer for Platform address-based state transitions.
///
/// This signer holds private keys for Platform addresses and can sign
/// state transitions that spend from those addresses: secp256k1 keys of `P2PKH` addresses
/// (`addKey`), and post-quantum keys of `P2PQKH` addresses (`addP2pqkhKey`), which
/// `simple_signer::P2pqkhAddressKeySigner` holds and signs with.
#[wasm_bindgen(js_name = "PlatformAddressSigner")]
#[derive(Clone, Default)]
pub struct PlatformAddressSignerWasm {
    /// Maps platform address to private key
    private_keys: BTreeMap<PlatformAddressWasm, PrivateKeyWasm>,
    /// The private keys of `P2pqkh` addresses.
    p2pqkh_keys: P2pqkhAddressKeySigner,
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
    /// The address is derived as: P2PKH(Hash160(compressed_public_key))
    ///
    /// @param privateKey - The PrivateKey object
    /// @returns The derived Platform address
    #[wasm_bindgen(js_name = "addKey")]
    pub fn add_key(
        &mut self,
        #[wasm_bindgen(js_name = "privateKey")] private_key: &PrivateKeyWasm,
    ) -> WasmDppResult<PlatformAddressWasm> {
        let platform_address =
            PlatformAddressWasm::from(PlatformAddress::from(private_key.inner()));
        self.private_keys
            .insert(platform_address, private_key.clone());
        Ok(platform_address)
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
        self.add_p2pqkh_key_with_private_key(key_type, private_key)
    }

    /// Returns the number of keys in this signer.
    #[wasm_bindgen(getter = keyCount)]
    pub fn key_count(&self) -> usize {
        self.private_keys.len() + self.p2pqkh_keys.len()
    }

    /// Returns true if this signer has a key for the given address.
    #[wasm_bindgen(js_name = "hasKey")]
    pub fn has_key(&self, address: PlatformAddressLikeJs) -> WasmDppResult<bool> {
        let platform_address: PlatformAddressWasm = address.try_into()?;
        Ok(self.can_sign_with(&platform_address.into()))
    }

    /// Returns the secp256k1 private keys of `P2PKH` addresses as an array of
    /// {addressHash: Uint8Array, privateKey: Uint8Array}; the keys of `P2PQKH` addresses are
    /// never handed out. This is used internally for cross-package access.
    #[wasm_bindgen(js_name = "getPrivateKeysBytes")]
    pub fn get_private_keys_bytes(&self) -> WasmDppResult<js_sys::Array> {
        let result = js_sys::Array::new();
        for (addr, key) in &self.private_keys {
            let entry = js_sys::Object::new();
            let addr_inner: PlatformAddress = (*addr).into();
            let hash_array = js_sys::Uint8Array::from(addr_inner.hash());
            let key_bytes = key.to_bytes();
            let key_array = js_sys::Uint8Array::from(key_bytes.as_slice());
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
        if let PlatformAddress::P2pqkh(_) = address {
            return self.p2pqkh_keys.sign(address, data).await;
        }
        let wasm_address = PlatformAddressWasm::from(*address);

        let private_key = self.private_keys.get(&wasm_address).ok_or_else(|| {
            ProtocolError::Generic(format!(
                "No private key found for address hash {}",
                hex::encode(address.hash())
            ))
        })?;

        let key_bytes = private_key.to_bytes();
        let signature = signer::sign(data, &key_bytes)?;
        Ok(signature.to_vec().into())
    }

    async fn sign_create_witness(
        &self,
        address: &PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        match address {
            PlatformAddress::P2pkh(_) => Ok(AddressWitness::P2pkh {
                signature: self.sign(address, data).await?,
            }),
            PlatformAddress::P2pqkh(_) => self.p2pqkh_keys.sign_create_witness(address, data).await,
            PlatformAddress::P2sh(_) => Err(ProtocolError::Generic(
                "P2SH addresses not supported for signing".to_string(),
            )),
            // This signer holds no key sets.
            PlatformAddress::P2pqsh(_) => Err(ProtocolError::Generic(
                "P2PQSH addresses not supported for signing".to_string(),
            )),
        }
    }

    fn can_sign_with(&self, address: &PlatformAddress) -> bool {
        match address {
            PlatformAddress::P2pqkh(_) => self.p2pqkh_keys.can_sign_with(address),
            _ => self
                .private_keys
                .contains_key(&PlatformAddressWasm::from(*address)),
        }
    }
}

impl PlatformAddressSignerWasm {
    /// Returns a reference to the inner signer for use in Rust code.
    pub fn inner(&self) -> &Self {
        self
    }

    /// Returns a reference to the private keys map of the `P2PKH` addresses.
    pub fn private_keys(&self) -> &BTreeMap<PlatformAddressWasm, PrivateKeyWasm> {
        &self.private_keys
    }

    /// [`Self::add_p2pqkh_key`] for a caller in Rust that holds the private key already wiped
    /// on drop, so that no unwiped copy is made on the way in.
    pub fn add_p2pqkh_key_with_private_key(
        &mut self,
        key_type: KeyType,
        private_key: Zeroizing<Vec<u8>>,
    ) -> WasmDppResult<PlatformAddressWasm> {
        Ok(self.p2pqkh_keys.add_key(key_type, private_key)?.into())
    }
}

impl_try_from_js_value!(PlatformAddressSignerWasm, "PlatformAddressSigner");
impl_try_from_options!(PlatformAddressSignerWasm);
impl_wasm_type_info!(PlatformAddressSignerWasm, PlatformAddressSigner);
