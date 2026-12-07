//! A signer for `P2pqkh` platform addresses whose private keys a caller hands over.

// The errors are dpp's `ProtocolError`, which every signer returns, as it is.
#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::fmt::{Debug, Formatter};

use async_trait::async_trait;
use dpp::address_funds::{
    AddressPublicKey, AddressWitness, P2pqkhWitnessForm, PlatformAddress, P2PQKH_HASH_SIZE,
};
use dpp::identity::signer::Signer;
use dpp::identity::KeyType;
use dpp::platform_value::BinaryData;
use dpp::ProtocolError;
use zeroize::Zeroizing;

/// A private key held for a `P2pqkh` address, with the public key the address is the hash of.
#[derive(Clone)]
struct HeldKey {
    /// Generated from the private key when it was added, so signing never generates it again.
    public_key: AddressPublicKey,
    /// Wiped on drop.
    private_key: Zeroizing<Vec<u8>>,
}

/// Signs for `P2pqkh` platform addresses with private keys a caller hands over
/// ([`Self::add_key`]), each held with the public key its address is the hash of.
///
/// It signs the witness that carries the public key and does not ask to have it stored
/// (`AddressWitness::P2pqkh` with `store_public_key` unset), which is valid whatever Platform
/// holds for the address. Other address types are not its own: it signs for none of them.
///
/// The private keys are wiped from memory when they are replaced or dropped, and are never
/// printed or handed out.
#[derive(Clone, Default)]
pub struct P2pqkhAddressKeySigner {
    /// By the hash of the address.
    keys: BTreeMap<[u8; P2PQKH_HASH_SIZE], HeldKey>,
}

impl Debug for P2pqkhAddressKeySigner {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("P2pqkhAddressKeySigner")
            .field("key_count", &self.len())
            .finish()
    }
}

impl P2pqkhAddressKeySigner {
    /// Adds the private key of a `P2pqkh` address of `key_type`, replacing one held for the
    /// same address, and returns the address. Its public key is generated here
    /// (`AddressPublicKey::from_private_key`), which refuses a key type an address may not use
    /// and a private key of another size than the key type's.
    pub fn add_key(
        &mut self,
        key_type: KeyType,
        private_key: Zeroizing<Vec<u8>>,
    ) -> Result<PlatformAddress, ProtocolError> {
        let public_key = AddressPublicKey::from_private_key(key_type, &private_key)?;
        let address = public_key.address();
        self.keys.insert(
            public_key.hash(),
            HeldKey {
                public_key,
                private_key,
            },
        );
        Ok(address)
    }

    /// How many private keys are held.
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Whether no private key is held.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    fn key_of(&self, address: &PlatformAddress) -> Result<&HeldKey, ProtocolError> {
        match address {
            PlatformAddress::P2pqkh(hash) => self.keys.get(hash),
            PlatformAddress::P2pkh(_) | PlatformAddress::P2sh(_) | PlatformAddress::P2pqsh(_) => {
                None
            }
        }
        .ok_or_else(|| {
            ProtocolError::AddressWitnessError(format!(
                "this signer holds no key for the address {address}"
            ))
        })
    }
}

#[async_trait]
impl Signer<PlatformAddress> for P2pqkhAddressKeySigner {
    /// The signature of the witness [`Self::sign_create_witness`] makes, by itself.
    async fn sign(
        &self,
        address: &PlatformAddress,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        let key = self.key_of(address)?;
        AddressPublicKey::sign_witness(
            key.public_key.key_type(),
            &key.private_key,
            P2pqkhWitnessForm::CarriesPublicKey,
            data,
        )
        .map(BinaryData::from)
    }

    /// The witness that carries the public key of `address` and does not ask to have it stored.
    async fn sign_create_witness(
        &self,
        address: &PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        let key = self.key_of(address)?;
        AddressWitness::p2pqkh_carrying_public_key(&key.public_key, &key.private_key, data, false)
    }

    fn can_sign_with(&self, address: &PlatformAddress) -> bool {
        self.key_of(address).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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

    /// The witness carries the address's public key, asks to store nothing, and its
    /// signature verifies under that key.
    #[test]
    fn should_sign_a_witness_that_carries_the_public_key() {
        for key_type in [KeyType::ML_DSA_65, KeyType::SLH_DSA_SHA2_128S] {
            let mut signer = P2pqkhAddressKeySigner::default();
            let address = signer
                .add_key(key_type, Zeroizing::new(vec![7; 32]))
                .expect("an address key");
            let public_key =
                AddressPublicKey::from_private_key(key_type, &[7; 32]).expect("a public key");
            assert_eq!(address, public_key.address());
            assert!(signer.can_sign_with(&address));
            assert_eq!(signer.len(), 1);

            let witness =
                ready(signer.sign_create_witness(&address, b"signable")).expect("a witness");
            let AddressWitness::P2pqkh {
                key_type: witness_key_type,
                public_key: carried,
                signature,
                store_public_key,
            } = witness
            else {
                panic!("expected a P2pqkh witness, got {witness:?}");
            };
            assert_eq!(witness_key_type, key_type);
            assert_eq!(&carried, public_key.data());
            assert!(!store_public_key);
            public_key
                .verify_witness_signature(
                    P2pqkhWitnessForm::CarriesPublicKey,
                    b"signable",
                    signature.as_slice(),
                )
                .expect("the signature verifies");

            let alone = ready(signer.sign(&address, b"signable")).expect("a signature");
            assert_eq!(alone, signature);
        }
    }

    /// A key type an address may not use is refused, and so is an address the signer holds
    /// no key for.
    #[test]
    fn should_refuse_a_key_type_an_address_may_not_use_and_an_address_it_holds_no_key_for() {
        let mut signer = P2pqkhAddressKeySigner::default();
        assert!(signer
            .add_key(KeyType::ECDSA_SECP256K1, Zeroizing::new(vec![7; 32]))
            .is_err());
        assert!(signer.is_empty());

        let other = PlatformAddress::P2pqkh([1; P2PQKH_HASH_SIZE]);
        assert!(!signer.can_sign_with(&other));
        assert!(ready(signer.sign_create_witness(&other, b"signable")).is_err());
        let p2pkh = PlatformAddress::P2pkh([1; 20]);
        assert!(!signer.can_sign_with(&p2pkh));
    }
}
