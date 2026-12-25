//! Identity signer for WASM bindings.
//!
//! `IdentitySigner` wraps the Rust signer `simple_signer::IdentityKeySigner`, which holds the
//! private keys, checks them and signs; this binding converts arguments and errors only.

use crate::core::private_key::PrivateKeyWasm;
use crate::error::WasmDppResult;
use crate::identity::public_key::IdentityPublicKeyWasm;
use crate::impl_try_from_js_value;
use crate::impl_try_from_options;
use crate::impl_wasm_type_info;
use dpp::ProtocolError;
use dpp::address_funds::AddressWitness;
use dpp::dashcore::Network;
use dpp::identity::IdentityPublicKey;
use dpp::identity::signer::Signer;
use dpp::platform_value::BinaryData;
use simple_signer::IdentityKeySigner;
use std::fmt;
use wasm_bindgen::prelude::*;
use zeroize::Zeroizing;

/// A signer for identity-based state transitions.
///
/// Keys added with `addKey` are secp256k1 private keys alone: they sign for an
/// ECDSA_SECP256K1 key with their public key (compressed or not) and an ECDSA_HASH160 key with
/// its hash160. Keys added with `addIdentityKey` are held with the identity key they belong
/// to, so the signer signs for that key in the scheme of its type, the post-quantum ones
/// included. The signer is `simple_signer::IdentityKeySigner`.
#[wasm_bindgen(js_name = "IdentitySigner")]
#[derive(Clone, Default)]
pub struct IdentitySignerWasm {
    signer: IdentityKeySigner,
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

#[wasm_bindgen(js_class = IdentitySigner)]
impl IdentitySignerWasm {
    /// Creates a new empty IdentitySigner.
    #[wasm_bindgen(constructor)]
    pub fn constructor() -> IdentitySignerWasm {
        IdentitySignerWasm::default()
    }

    /// Adds a secp256k1 private key to the signer. It signs for the ECDSA_SECP256K1 key with
    /// its public key and the ECDSA_HASH160 key with the hash160 of its compressed public key.
    ///
    /// @param privateKey - The PrivateKey object
    #[wasm_bindgen(js_name = "addKey")]
    pub fn add_key(
        &mut self,
        #[wasm_bindgen(js_name = "privateKey")] private_key: &PrivateKeyWasm,
    ) -> WasmDppResult<()> {
        // Core's export of the scalar is wiped when it is dropped; the signer keeps its own copy.
        self.signer
            .add_ecdsa_key(&private_key.inner().inner.to_bytes())?;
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
    /// the 32 byte seed of an ML_DSA_44, ML_DSA_65, ML_DSA_65_HASH256 or SLH_DSA_SHA2_128S key
    /// (which need not be a valid ECDSA private key), or the 32 byte secp256k1 private key of an
    /// ECDSA_SECP256K1 or ECDSA_HASH160 key. The signer then signs for that key in the scheme
    /// of its type.
    ///
    /// The private key is checked against the key by dpp (`IdentityPublicKey::check_private_key`):
    /// a key type no private key signs for (BLS, EdDSA, script hash, ML-KEM) is refused, and so
    /// is a private key that is not the key's. An ECDSA_SECP256K1 key held uncompressed (65
    /// bytes) is accepted as one held compressed. The signer wipes its copies of the private
    /// key when it drops them; the caller's array stays the caller's to clear.
    ///
    /// @param publicKey - The identity key the private key belongs to
    /// @param privateKey - The private key's bytes
    #[wasm_bindgen(js_name = "addIdentityKey")]
    pub fn add_identity_key(
        &mut self,
        #[wasm_bindgen(js_name = "publicKey")] public_key: &IdentityPublicKeyWasm,
        #[wasm_bindgen(js_name = "privateKey")] private_key: Vec<u8>,
    ) -> WasmDppResult<()> {
        // Owned, so the copy wasm-bindgen made of the caller's bytes is wiped whatever happens.
        let private_key = Zeroizing::new(private_key);
        self.signer.add_identity_key(
            &public_key.clone().into(),
            private_key,
            PRIVATE_KEY_CHECK_NETWORK,
        )?;
        Ok(())
    }

    /// Returns the number of keys in this signer.
    #[wasm_bindgen(getter = keyCount)]
    pub fn key_count(&self) -> usize {
        self.signer.len()
    }
}

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for IdentitySignerWasm {
    async fn sign(
        &self,
        identity_public_key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        self.signer.sign(identity_public_key, data).await
    }

    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        self.signer.sign_create_witness(key, data).await
    }

    fn can_sign_with(&self, identity_public_key: &IdentityPublicKey) -> bool {
        self.signer.can_sign_with(identity_public_key)
    }
}

impl IdentitySignerWasm {
    /// Returns a reference to the inner signer for use in Rust code.
    pub fn inner(&self) -> &Self {
        self
    }

    /// [`Self::add_identity_key`] for a caller in Rust that holds the private key already
    /// wiped on drop, so that no unwiped copy is made on the way in.
    pub fn add_identity_key_with_private_key(
        &mut self,
        public_key: &IdentityPublicKey,
        private_key: Zeroizing<Vec<u8>>,
    ) -> WasmDppResult<()> {
        self.signer
            .add_identity_key(public_key, private_key, PRIVATE_KEY_CHECK_NETWORK)?;
        Ok(())
    }
}

impl_try_from_js_value!(IdentitySignerWasm, "IdentitySigner");
impl_try_from_options!(IdentitySignerWasm);
impl_wasm_type_info!(IdentitySignerWasm, IdentitySigner);

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::dashcore::signer;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dpp::util::{ml_dsa_44, ml_dsa_65, slh_dsa_sha2_128s};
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
        ] {
            let key = key_with_private_key(key_type, &seed);
            let mut signer = IdentitySignerWasm::constructor();
            signer
                .add_identity_key(&key.clone().into(), seed.to_vec())
                .expect("expected the seed to be added");
            assert_eq!(signer.key_count(), 1, "{key_type}");
            assert!(signer.can_sign_with(&key), "{key_type}");
            let signature = ready(signer.sign(&key, data)).expect("expected a signature");
            assert_eq!(signature.len(), size, "{key_type}");
        }

        let key = key_with_private_key(KeyType::ML_DSA_65, &seed);
        let mut signer = IdentitySignerWasm::constructor();
        signer
            .add_identity_key(&key.clone().into(), seed.to_vec())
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
                .add_identity_key(&key.clone().into(), vec![8; 32])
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
        assert!(
            signer
                .add_identity_key(&bls_key.into(), vec![7; 32])
                .is_err()
        );
        assert_eq!(signer.key_count(), 0);
    }

    /// An ECDSA key added with `addIdentityKey` signs as one added with `addKey` does.
    #[test]
    fn should_sign_an_ecdsa_key_added_as_an_identity_key_as_add_key_does() {
        let private_key = [3; 32];
        let key = key_with_private_key(KeyType::ECDSA_SECP256K1, &private_key);
        let mut signer = IdentitySignerWasm::constructor();
        signer
            .add_identity_key(&key.clone().into(), private_key.to_vec())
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
