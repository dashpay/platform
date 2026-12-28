//! A signer for identity keys whose private keys a caller hands over.

// The errors are dpp's `ProtocolError`, which every signer returns, as it is.
#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::fmt::{Debug, Formatter};

use async_trait::async_trait;
use dpp::address_funds::AddressWitness;
use dpp::dashcore::crypto::ecdsa::{EcdsaPublicKey, EcdsaSecretKey};
use dpp::dashcore::signer;
use dpp::dashcore::Network;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, KeyType};
use dpp::platform_value::BinaryData;
use dpp::util::hash::ripemd160_sha256;
use dpp::ProtocolError;
use zeroize::Zeroizing;

/// Signs for identity keys with private keys a caller hands over, in two ways:
///
/// - [`Self::add_ecdsa_key`] takes a secp256k1 private key alone. It signs for an
///   `ECDSA_SECP256K1` key whose public key is that private key's, compressed or not, and for
///   an `ECDSA_HASH160` key whose data is the hash160 of its compressed public key.
/// - [`Self::add_identity_key`] takes a private key with the identity key it belongs to, of
///   any type a private key signs for (`KeyType::signs_with_private_key`): the scalar of an
///   ECDSA key (32 bytes on secp256k1, 48 on P-384), the 32 byte seed of an `ML_DSA_44`,
///   `ML_DSA_65`, `ML_DSA_65_HASH256` or `SLH_DSA_SHA2_128S` key, or the 80 byte private key
///   of an `ML_DSA_65_ECDSA_P384` or `ML_DSA_65_ECDSA_P384_HASH256` key. It is checked against
///   the key when it is added (`IdentityPublicKey::check_private_key`) and signs for that key in
///   the scheme of its type.
///
/// A key added with its identity key is looked up first. The private keys are wiped from
/// memory when they are replaced or dropped, and are never printed or handed out.
#[derive(Clone, Default)]
pub struct IdentityKeySigner {
    /// ECDSA private keys added alone, by the hash160 of their compressed public key. Each is
    /// boxed, so the map moves a pointer when it rebalances and the scalar stays where it is
    /// wiped.
    ecdsa_keys: BTreeMap<[u8; 20], Box<Zeroizing<[u8; 32]>>>,
    /// Private keys added with their identity key, by key type and then by key data, so a
    /// lookup borrows the key's data instead of copying it.
    identity_keys: BTreeMap<KeyType, BTreeMap<Vec<u8>, Zeroizing<Vec<u8>>>>,
}

impl Debug for IdentityKeySigner {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IdentityKeySigner")
            .field("key_count", &self.len())
            .finish()
    }
}

impl IdentityKeySigner {
    /// Adds a secp256k1 private key alone, replacing one held for the same public key, and
    /// returns the hash160 of its compressed public key. A private key that is no secp256k1
    /// scalar is refused. The signer keeps its own copy and wipes it when it drops it;
    /// `private_key` stays the caller's to clear.
    pub fn add_ecdsa_key(&mut self, private_key: &[u8; 32]) -> Result<[u8; 20], ProtocolError> {
        let public_key = Zeroizing::new(
            EcdsaSecretKey::from_bytes(private_key)
                .map_err(|e| ProtocolError::Generic(format!("Invalid ECDSA private key: {e}")))?,
        )
        .public_key();
        let key_hash = ripemd160_sha256(&public_key.to_compressed());
        // Copied straight into the box, so no copy is left on the stack.
        let mut held = Box::new(Zeroizing::new([0; 32]));
        held.copy_from_slice(private_key);
        self.ecdsa_keys.insert(key_hash, held);
        Ok(key_hash)
    }

    /// Adds `private_key` for `identity_public_key`, replacing one held for the same key. A key
    /// type no private key signs for, and a private key that is not the key's, are refused with
    /// dpp's error. `network` is passed to the check and does not change its answer.
    pub fn add_identity_key(
        &mut self,
        identity_public_key: &IdentityPublicKey,
        private_key: Zeroizing<Vec<u8>>,
        network: Network,
    ) -> Result<(), ProtocolError> {
        identity_public_key.check_private_key(&private_key, network)?;
        self.identity_keys
            .entry(identity_public_key.key_type())
            .or_default()
            .insert(identity_public_key.data().to_vec(), private_key);
        Ok(())
    }

    /// How many private keys are held, added either way.
    pub fn len(&self) -> usize {
        self.ecdsa_keys.len()
            + self
                .identity_keys
                .values()
                .map(BTreeMap::len)
                .sum::<usize>()
    }

    /// Whether no private key is held.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The private key added with `identity_public_key`, if any.
    fn identity_key(&self, identity_public_key: &IdentityPublicKey) -> Option<&[u8]> {
        self.identity_keys
            .get(&identity_public_key.key_type())?
            .get(identity_public_key.data().as_slice())
            .map(|private_key| private_key.as_slice())
    }

    /// The ECDSA private key added alone that signs for `identity_public_key`, if any.
    fn ecdsa_key(&self, identity_public_key: &IdentityPublicKey) -> Option<&[u8; 32]> {
        let key_data = identity_public_key.data().as_slice();
        let key_hash: [u8; 20] = match identity_public_key.key_type() {
            KeyType::ECDSA_HASH160 => key_data.try_into().ok()?,
            KeyType::ECDSA_SECP256K1 => {
                let public_key = EcdsaPublicKey::from_bytes(key_data).ok()?;
                ripemd160_sha256(&public_key.to_compressed())
            }
            _ => return None,
        };
        self.ecdsa_keys
            .get(&key_hash)
            .map(|private_key| &***private_key)
    }
}

#[async_trait]
impl Signer<IdentityPublicKey> for IdentityKeySigner {
    async fn sign(
        &self,
        identity_public_key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        let key_type = identity_public_key.key_type();
        // Checked against this key when it was added, so it is signed with directly.
        if let Some(private_key) = self.identity_key(identity_public_key) {
            return key_type
                .sign_with_private_key(private_key, data)
                .map(BinaryData::new);
        }
        if let Some(private_key) = self.ecdsa_key(identity_public_key) {
            return Ok(signer::sign(data, private_key)?.to_vec().into());
        }
        Err(ProtocolError::Generic(format!(
            "No private key was added for this {key_type} key"
        )))
    }

    async fn sign_create_witness(
        &self,
        identity_public_key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        match identity_public_key.key_type() {
            KeyType::ECDSA_SECP256K1 | KeyType::ECDSA_HASH160 => Ok(AddressWitness::P2pkh {
                signature: self.sign(identity_public_key, data).await?,
            }),
            key_type => Err(ProtocolError::Generic(format!(
                "A {key_type} key gives no address witness"
            ))),
        }
    }

    fn can_sign_with(&self, identity_public_key: &IdentityPublicKey) -> bool {
        self.identity_key(identity_public_key).is_some()
            || self.ecdsa_key(identity_public_key).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{Purpose, SecurityLevel};
    use dpp::util::ml_dsa_65;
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

    fn key_of(key_type: KeyType, data: Vec<u8>) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id: 1,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: data.into(),
            disabled_at: None,
        }
        .into()
    }

    fn key_with_private_key(key_type: KeyType, private_key: &[u8; 32]) -> IdentityPublicKey {
        key_of(
            key_type,
            key_type
                .public_key_data_from_private_key_data(private_key, Network::Testnet)
                .expect("expected the key data of the private key"),
        )
    }

    /// A seed added with its key signs for that key in the key's scheme, and only for it.
    #[test]
    fn should_sign_for_the_identity_key_a_seed_was_added_with() {
        let seed = [0xFF; 32];
        let key = key_with_private_key(KeyType::ML_DSA_65, &seed);
        let other = key_with_private_key(KeyType::ML_DSA_65, &[1; 32]);
        let mut signer = IdentityKeySigner::default();
        signer
            .add_identity_key(&key, Zeroizing::new(seed.to_vec()), Network::Testnet)
            .expect("expected the seed to be added");
        assert_eq!(signer.len(), 1);
        assert!(signer.can_sign_with(&key));
        assert!(!signer.can_sign_with(&other));
        let signature = ready(signer.sign(&key, b"data")).expect("expected a signature");
        ml_dsa_65::verify_data_signature(b"data", signature.as_slice(), key.data().as_slice())
            .expect("expected the signature to verify");
        assert!(ready(signer.sign(&other, b"data")).is_err());
        assert!(ready(signer.sign_create_witness(&key, b"data")).is_err());
    }

    /// A private key that is not the key's, and a key type no private key signs for, are
    /// refused with dpp's errors and nothing is held.
    #[test]
    fn should_refuse_a_private_key_that_is_not_the_keys_or_a_type_that_does_not_sign() {
        let key = key_with_private_key(KeyType::SLH_DSA_SHA2_128S, &[7; 32]);
        let mut signer = IdentityKeySigner::default();
        assert!(matches!(
            signer.add_identity_key(&key, Zeroizing::new(vec![8; 32]), Network::Testnet),
            Err(ProtocolError::InvalidSignaturePublicKeyError(_))
        ));
        let bls_key = key_of(KeyType::BLS12_381, vec![1; 48]);
        assert!(matches!(
            signer.add_identity_key(&bls_key, Zeroizing::new(vec![7; 32]), Network::Testnet),
            Err(ProtocolError::InvalidIdentityPublicKeyTypeError(_))
        ));
        assert!(signer.is_empty());
    }

    /// An ECDSA private key added alone signs for its key held compressed, held uncompressed
    /// and as a hash160, gives a P2PKH witness, and refuses a scalar that is no key.
    #[test]
    fn should_sign_for_every_form_of_the_ecdsa_key_a_private_key_was_added_alone() {
        let private_key = [3; 32];
        let point = EcdsaSecretKey::from_bytes(&private_key)
            .expect("expected a valid scalar")
            .public_key();
        let mut signer = IdentityKeySigner::default();
        let key_hash = signer
            .add_ecdsa_key(&private_key)
            .expect("expected the key to be added");
        assert_eq!(key_hash, ripemd160_sha256(&point.to_compressed()));
        let expected = signer::sign(b"data", &private_key)
            .expect("expected an ECDSA signature")
            .to_vec();
        for key in [
            key_of(KeyType::ECDSA_SECP256K1, point.to_compressed().to_vec()),
            key_of(KeyType::ECDSA_SECP256K1, point.to_uncompressed().to_vec()),
            key_of(KeyType::ECDSA_HASH160, key_hash.to_vec()),
        ] {
            assert!(signer.can_sign_with(&key), "{key:?}");
            let signature = ready(signer.sign(&key, b"data")).expect("expected a signature");
            assert_eq!(signature.to_vec(), expected);
            assert!(matches!(
                ready(signer.sign_create_witness(&key, b"data")),
                Ok(AddressWitness::P2pkh { .. })
            ));
        }
        assert!(signer.add_ecdsa_key(&[0; 32]).is_err());
        assert_eq!(signer.len(), 1);
    }
}
