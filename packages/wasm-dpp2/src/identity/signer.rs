//! Identity signer for WASM bindings.
//!
//! This module provides a signer for identity-based state transitions that implements
//! `Signer<IdentityPublicKey>`.

use crate::core::private_key::PrivateKeyWasm;
use crate::error::{WasmDppError, WasmDppResult};
use crate::identity::public_key::IdentityPublicKeyWasm;
use crate::impl_try_from_js_value;
use crate::impl_try_from_options;
use crate::impl_wasm_type_info;
use dpp::ProtocolError;
use dpp::address_funds::{AddressWitness, PlatformAddress};
use dpp::dashcore::Network;
use dpp::dashcore::signer;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, KeyType};
use dpp::platform_value::BinaryData;
use std::collections::BTreeMap;
use std::fmt;
use wasm_bindgen::prelude::*;

/// A signer for identity-based state transitions.
///
/// Keys added with `addKey` are ECDSA private keys, stored by their public key hash (20
/// bytes): both ECDSA_HASH160 and ECDSA_SECP256K1 keys are looked up by hash160. Keys added
/// with `addIdentityKey` are stored with the identity key they belong to, so the signer signs
/// for that key in the scheme of its type, the post-quantum ones included.
#[wasm_bindgen(js_name = "IdentitySigner")]
#[derive(Clone, Default)]
pub struct IdentitySignerWasm {
    /// Maps public key hash (20 bytes) to private key bytes (32 bytes)
    private_keys: BTreeMap<[u8; 20], [u8; 32]>,
    /// Maps an identity key's type and data to its private key, checked against the key when
    /// it was added.
    identity_keys: BTreeMap<(KeyType, Vec<u8>), Vec<u8>>,
}

impl fmt::Debug for IdentitySignerWasm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdentitySigner")
            .field("key_count", &self.key_count())
            .finish()
    }
}

/// The network the private key check is given. A private key gives the same public key on
/// every network, so the check's answer does not depend on it.
const PRIVATE_KEY_CHECK_NETWORK: Network = Network::Mainnet;

/// Compute hash160 (RIPEMD160(SHA256(data))) of a compressed public key.
fn hash160(pubkey: &[u8]) -> [u8; 20] {
    dpp::dashcore::hashes::hash160::Hash::hash(pubkey).to_byte_array()
}

#[wasm_bindgen(js_class = IdentitySigner)]
impl IdentitySignerWasm {
    /// Creates a new empty IdentitySigner.
    #[wasm_bindgen(constructor)]
    pub fn constructor() -> IdentitySignerWasm {
        IdentitySignerWasm::default()
    }

    /// Adds a private key to the signer.
    ///
    /// The key is stored by public key hash (20 bytes): Hash160(compressed_public_key)
    ///
    /// @param privateKey - The PrivateKey object
    #[wasm_bindgen(js_name = "addKey")]
    pub fn add_key(
        &mut self,
        #[wasm_bindgen(js_name = "privateKey")] private_key: &PrivateKeyWasm,
    ) -> WasmDppResult<()> {
        let private_key_bytes: [u8; 32] = private_key
            .to_bytes()
            .try_into()
            .map_err(|_| WasmDppError::invalid_argument("Private key must be 32 bytes"))?;

        // Derive public key hash from private key
        let platform_address = PlatformAddress::from(private_key.inner());
        let public_key_hash = *platform_address.hash();

        self.private_keys.insert(public_key_hash, private_key_bytes);

        Ok(())
    }

    /// Adds a private key from WIF format.
    ///
    /// @param wif - The private key in WIF format
    #[wasm_bindgen(js_name = "addKeyFromWif")]
    pub fn add_key_from_wif(&mut self, wif: &str) -> WasmDppResult<()> {
        let private_key = PrivateKeyWasm::from_wif(wif)?;
        self.add_key(&private_key)
    }

    /// Adds the private key of an identity key, for any key type a private key signs for:
    /// the 32 byte seed of an ML_DSA_65, ML_DSA_65_HASH256 or SLH_DSA_SHA2_128S key (which need
    /// not be a valid ECDSA private key), or the 32 byte secp256k1 private key of an
    /// ECDSA_SECP256K1 or ECDSA_HASH160 key. The signer then signs for that key in the scheme
    /// of its type.
    ///
    /// A key type no private key signs for (BLS, EdDSA, script hash, ML-KEM) is refused, and
    /// so is a private key that is not the key's.
    ///
    /// @param publicKey - The identity key the private key belongs to
    /// @param privateKey - The private key's bytes
    #[wasm_bindgen(js_name = "addIdentityKey")]
    pub fn add_identity_key(
        &mut self,
        #[wasm_bindgen(js_name = "publicKey")] public_key: &IdentityPublicKeyWasm,
        #[wasm_bindgen(js_name = "privateKey")] private_key: &[u8],
    ) -> WasmDppResult<()> {
        let public_key: IdentityPublicKey = public_key.clone().into();
        let key_type = public_key.key_type();
        if !key_type.signs_with_private_key() {
            return Err(WasmDppError::invalid_argument(format!(
                "A {key_type} key is not signed with a private key"
            )));
        }
        if !public_key.validate_private_key_slice(private_key, PRIVATE_KEY_CHECK_NETWORK)? {
            return Err(WasmDppError::invalid_argument(format!(
                "The private key is not the private key of this {key_type} key"
            )));
        }
        self.identity_keys
            .insert((key_type, public_key.data().to_vec()), private_key.to_vec());
        Ok(())
    }

    /// Returns the number of keys in this signer.
    #[wasm_bindgen(getter = keyCount)]
    pub fn key_count(&self) -> usize {
        self.private_keys.len() + self.identity_keys.len()
    }
}

impl IdentitySignerWasm {
    /// The private key added with `addIdentityKey` for `identity_public_key`, if any.
    fn identity_key(&self, identity_public_key: &IdentityPublicKey) -> Option<&Vec<u8>> {
        self.identity_keys.get(&(
            identity_public_key.key_type(),
            identity_public_key.data().to_vec(),
        ))
    }

    /// Get the public key hash from an identity public key.
    /// For ECDSA_HASH160: the key data is already the hash.
    /// For ECDSA_SECP256K1: compute hash160 of the compressed public key.
    #[allow(clippy::result_large_err)]
    fn get_key_hash(identity_public_key: &IdentityPublicKey) -> Result<[u8; 20], ProtocolError> {
        let key_data = identity_public_key.data().as_slice();

        match identity_public_key.key_type() {
            KeyType::ECDSA_HASH160 => {
                if key_data.len() != 20 {
                    return Err(ProtocolError::Generic(format!(
                        "Expected 20-byte public key hash for ECDSA_HASH160, got {} bytes",
                        key_data.len()
                    )));
                }
                let mut key_hash = [0u8; 20];
                key_hash.copy_from_slice(key_data);
                Ok(key_hash)
            }
            KeyType::ECDSA_SECP256K1 => {
                if key_data.len() != 33 {
                    return Err(ProtocolError::Generic(format!(
                        "Expected 33-byte compressed public key for ECDSA_SECP256K1, got {} bytes",
                        key_data.len()
                    )));
                }
                Ok(hash160(key_data))
            }
            _ => Err(ProtocolError::Generic(format!(
                "IdentitySigner only supports ECDSA_HASH160 and ECDSA_SECP256K1 keys, got {:?}",
                identity_public_key.key_type()
            ))),
        }
    }
}

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for IdentitySignerWasm {
    async fn sign(
        &self,
        identity_public_key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        // Checked against this key when it was added, so it is signed with directly.
        if let Some(private_key) = self.identity_key(identity_public_key) {
            return identity_public_key
                .key_type()
                .sign_with_private_key(private_key, data)
                .map(BinaryData::new);
        }
        let key_hash = Self::get_key_hash(identity_public_key)?;

        let private_key = self.private_keys.get(&key_hash).ok_or_else(|| {
            ProtocolError::Generic(format!(
                "No private key found for public key hash {}",
                hex::encode(key_hash)
            ))
        })?;

        let signature = signer::sign(data, private_key)?;
        Ok(signature.to_vec().into())
    }

    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        let signature = self.sign(key, data).await?;

        match key.key_type() {
            KeyType::ECDSA_HASH160 | KeyType::ECDSA_SECP256K1 => {
                Ok(AddressWitness::P2pkh { signature })
            }
            _ => Err(ProtocolError::Generic(format!(
                "IdentitySigner only supports ECDSA_HASH160 and ECDSA_SECP256K1 keys, got {:?}",
                key.key_type()
            ))),
        }
    }

    fn can_sign_with(&self, identity_public_key: &IdentityPublicKey) -> bool {
        self.identity_key(identity_public_key).is_some()
            || Self::get_key_hash(identity_public_key)
                .map(|hash| self.private_keys.contains_key(&hash))
                .unwrap_or(false)
    }
}

impl IdentitySignerWasm {
    /// Returns a reference to the inner signer for use in Rust code.
    pub fn inner(&self) -> &Self {
        self
    }
}

impl_try_from_js_value!(IdentitySignerWasm, "IdentitySigner");
impl_try_from_options!(IdentitySignerWasm);
impl_wasm_type_info!(IdentitySignerWasm, IdentitySigner);

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{Purpose, SecurityLevel};
    use dpp::util::{ml_dsa_65, slh_dsa_sha2_128s};
    use std::future::Future;
    use std::task::{Context, Poll, Waker};

    /// Runs a signer future, which never waits.
    fn ready<T>(future: impl Future<Output = T>) -> T {
        let mut future = std::pin::pin!(future);
        match future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("the signer does not wait"),
        }
    }

    fn key_with_private_key(key_type: KeyType, private_key: &[u8; 32]) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id: 1,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: key_type
                .public_key_data_from_private_key_data(private_key, Network::Testnet)
                .expect("expected the key data of the private key")
                .into(),
            disabled_at: None,
        }
        .into()
    }

    /// A seed that is no valid secp256k1 private key (all ones is above the curve order) is
    /// added for a post-quantum key, and the signer signs for that key in its own scheme.
    #[test]
    fn should_sign_for_a_post_quantum_key_added_with_its_seed() {
        let seed = [0xFF; 32];
        let data = b"signable bytes";
        for (key_type, size) in [
            (KeyType::ML_DSA_65, ml_dsa_65::SIGNATURE_SIZE),
            (
                KeyType::ML_DSA_65_HASH256,
                ml_dsa_65::SIGNATURE_WITH_PUBLIC_KEY_SIZE,
            ),
            (
                KeyType::SLH_DSA_SHA2_128S,
                slh_dsa_sha2_128s::SIGNATURE_SIZE,
            ),
        ] {
            let key = key_with_private_key(key_type, &seed);
            let mut signer = IdentitySignerWasm::constructor();
            signer
                .add_identity_key(&key.clone().into(), &seed)
                .expect("expected the seed to be added");
            assert_eq!(signer.key_count(), 1, "{key_type}");
            assert!(signer.can_sign_with(&key), "{key_type}");
            let signature = ready(signer.sign(&key, data)).expect("expected a signature");
            assert_eq!(signature.len(), size, "{key_type}");
        }

        let key = key_with_private_key(KeyType::ML_DSA_65, &seed);
        let mut signer = IdentitySignerWasm::constructor();
        signer
            .add_identity_key(&key.clone().into(), &seed)
            .expect("expected the seed to be added");
        let signature = ready(signer.sign(&key, data)).expect("expected a signature");
        ml_dsa_65::verify_data_signature(data, signature.as_slice(), key.data().as_slice())
            .expect("expected the signature to verify");
    }

    /// A private key that is not the key's, and a key type no private key signs for, are
    /// refused when added, and the signer reports it cannot sign for them.
    #[test]
    fn should_refuse_a_private_key_that_is_not_the_keys_or_a_type_that_does_not_sign() {
        let key = key_with_private_key(KeyType::ML_DSA_65, &[7; 32]);
        let mut signer = IdentitySignerWasm::constructor();
        assert!(
            signer
                .add_identity_key(&key.clone().into(), &[8; 32])
                .is_err()
        );
        assert!(!signer.can_sign_with(&key));

        let bls_key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 2,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::BLS12_381,
            read_only: false,
            data: vec![1; 48].into(),
            disabled_at: None,
        }
        .into();
        assert!(signer.add_identity_key(&bls_key.into(), &[7; 32]).is_err());
        assert_eq!(signer.key_count(), 0);
    }

    /// An ECDSA key added with `addIdentityKey` signs as one added with `addKey` does.
    #[test]
    fn should_sign_an_ecdsa_key_added_as_an_identity_key_as_add_key_does() {
        let private_key = [3; 32];
        let key = key_with_private_key(KeyType::ECDSA_SECP256K1, &private_key);
        let mut signer = IdentitySignerWasm::constructor();
        signer
            .add_identity_key(&key.clone().into(), &private_key)
            .expect("expected the private key to be added");
        let signature = ready(signer.sign(&key, b"data")).expect("expected a signature");
        assert_eq!(
            signature.to_vec(),
            signer::sign(b"data", &private_key)
                .expect("expected an ECDSA signature")
                .to_vec()
        );
    }
}
