//! A signer for platform addresses whose private keys a caller hands over.

// The errors are dpp's `ProtocolError`, which every signer returns, as it is.
#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::fmt::{Debug, Formatter};

use async_trait::async_trait;
use dpp::address_funds::{
    AddressPublicKey, AddressWitness, P2pqkhWitnessForm, PlatformAddress, P2PQKH_HASH_SIZE,
};
use dpp::dashcore::signer;
use dpp::dashcore::PrivateKey;
use dpp::identity::signer::Signer;
use dpp::identity::KeyType;
use dpp::platform_value::BinaryData;
use dpp::ProtocolError;
use zeroize::Zeroizing;

/// A private key held for a `P2pqkh` address, with the public key the address is the hash of.
#[derive(Clone)]
struct HeldP2pqkhKey {
    /// Generated from the private key, or handed over with it, so signing never generates it.
    public_key: AddressPublicKey,
    /// Wiped on drop.
    private_key: Zeroizing<Vec<u8>>,
}

/// Signs for platform addresses with private keys a caller hands over:
///
/// - [`Self::add_p2pkh_key`] takes a secp256k1 private key and signs for the `P2pkh` address
///   that is the hash160 of its compressed public key, with an ECDSA signature.
/// - [`Self::add_p2pqkh_key`] takes the private key of a post-quantum key type an address may
///   use and signs for its `P2pqkh` address with the witness that carries the public key and
///   does not ask to have it stored (`AddressWitness::P2pqkh` with `store_public_key` unset),
///   which is valid whatever Platform holds for the address. [`Self::add_p2pqkh_key_pair`]
///   does the same for a caller that generated the public key already.
///
/// So one signer spends from addresses of both kinds in one transition. It signs for no
/// `P2sh` or `P2pqsh` address. A spend from a `P2pqsh` key set is a co-signing flow between the
/// holders of its keys, which no shipped signer has: its witness is made with dpp alone
/// (`AddressWitness::p2pqsh_from_keys`).
///
/// The private keys are wiped from memory when they are replaced or dropped, and are never
/// printed; only the secp256k1 ones are handed out ([`Self::p2pkh_private_keys`]), as the
/// JavaScript signer always did.
#[derive(Clone, Default)]
pub struct PlatformAddressKeySigner {
    /// secp256k1 private keys, by the hash of their `P2pkh` address. Each is boxed, so the map
    /// moves a pointer when it rebalances and the scalar stays where it is wiped.
    p2pkh_keys: BTreeMap<[u8; 20], Box<Zeroizing<[u8; 32]>>>,
    /// Post-quantum private keys, by the hash of their `P2pqkh` address.
    p2pqkh_keys: BTreeMap<[u8; P2PQKH_HASH_SIZE], HeldP2pqkhKey>,
}

impl Debug for PlatformAddressKeySigner {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlatformAddressKeySigner")
            .field("key_count", &self.len())
            .finish()
    }
}

impl PlatformAddressKeySigner {
    /// Adds a secp256k1 private key, replacing one held for the same address, and returns its
    /// `P2pkh` address, dpp's for the key (`PlatformAddress::from(&PrivateKey)`: the hash160 of
    /// its compressed public key). A key marked uncompressed (an uncompressed WIF) is refused:
    /// Platform checks a `P2pkh` witness against the hash of the compressed public key, so the
    /// address of the uncompressed one could never be spent from, and taking the compressed one
    /// instead would silently name another address. The signer keeps its own copy of the scalar
    /// and wipes it when it drops it.
    pub fn add_p2pkh_key(
        &mut self,
        private_key: &PrivateKey,
    ) -> Result<PlatformAddress, ProtocolError> {
        if !private_key.compressed {
            return Err(ProtocolError::Generic(
                "an uncompressed private key cannot sign for a platform address, whose witness \
                 Platform checks against the compressed public key; import its compressed form"
                    .to_string(),
            ));
        }
        let address = PlatformAddress::from(private_key);
        let PlatformAddress::P2pkh(hash) = address else {
            return Err(ProtocolError::Generic(
                "a secp256k1 key gives a P2pkh address".to_string(),
            ));
        };
        // Core's export of the scalar is wiped when it is dropped; copied straight into the box,
        // so no copy is left on the stack.
        let mut held = Box::new(Zeroizing::new([0; 32]));
        held.copy_from_slice(&*private_key.inner.to_bytes());
        self.p2pkh_keys.insert(hash, held);
        Ok(address)
    }

    /// Adds the private key of a `P2pqkh` address of `key_type`, replacing one held for the
    /// same address, and returns the address. Its public key is generated here
    /// (`AddressPublicKey::from_private_key`), which refuses a key type an address may not use
    /// and a private key of another size than the key type's.
    pub fn add_p2pqkh_key(
        &mut self,
        key_type: KeyType,
        private_key: Zeroizing<Vec<u8>>,
    ) -> Result<PlatformAddress, ProtocolError> {
        let public_key = AddressPublicKey::from_private_key(key_type, &private_key)?;
        Ok(self.add_p2pqkh_key_pair(public_key, private_key))
    }

    /// [`Self::add_p2pqkh_key`] for a caller that holds the public key of `private_key`
    /// already (a key just derived with it), so it is not generated again. The caller vouches
    /// that `public_key` is the public key of `private_key`: a witness made with another key's
    /// public key does not verify, as for dpp's `AddressWitness::p2pqkh_carrying_public_key`.
    pub fn add_p2pqkh_key_pair(
        &mut self,
        public_key: AddressPublicKey,
        private_key: Zeroizing<Vec<u8>>,
    ) -> PlatformAddress {
        let address = public_key.address();
        self.p2pqkh_keys.insert(
            public_key.hash(),
            HeldP2pqkhKey {
                public_key,
                private_key,
            },
        );
        address
    }

    /// The secp256k1 private keys held, each with the hash of its `P2pkh` address.
    pub fn p2pkh_private_keys(&self) -> impl Iterator<Item = (&[u8; 20], &[u8; 32])> {
        self.p2pkh_keys
            .iter()
            .map(|(hash, private_key)| (hash, &***private_key))
    }

    /// How many private keys are held, of both kinds.
    pub fn len(&self) -> usize {
        self.p2pkh_keys.len() + self.p2pqkh_keys.len()
    }

    /// Whether no private key is held.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn missing_key(address: &PlatformAddress) -> ProtocolError {
        ProtocolError::Generic(format!(
            "No private key found for address hash {}",
            hex::encode(address.hash())
        ))
    }

    fn unsupported(address: &PlatformAddress) -> ProtocolError {
        let kind = match address {
            PlatformAddress::P2sh(_) => "P2SH",
            PlatformAddress::P2pqsh(_) => "P2PQSH",
            PlatformAddress::P2pkh(_) | PlatformAddress::P2pqkh(_) => "this kind of",
        };
        ProtocolError::Generic(format!("{kind} addresses not supported for signing"))
    }
}

#[async_trait]
impl Signer<PlatformAddress> for PlatformAddressKeySigner {
    /// An ECDSA signature for a `P2pkh` address; the signature of the witness
    /// [`Self::sign_create_witness`] makes, by itself, for a `P2pqkh` address.
    async fn sign(
        &self,
        address: &PlatformAddress,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        match address {
            PlatformAddress::P2pkh(hash) => {
                let private_key = self
                    .p2pkh_keys
                    .get(hash)
                    .ok_or_else(|| Self::missing_key(address))?;
                Ok(signer::sign(data, private_key.as_slice())?.to_vec().into())
            }
            PlatformAddress::P2pqkh(hash) => {
                let key = self
                    .p2pqkh_keys
                    .get(hash)
                    .ok_or_else(|| Self::missing_key(address))?;
                AddressPublicKey::sign_witness(
                    key.public_key.key_type(),
                    &key.private_key,
                    P2pqkhWitnessForm::CarriesPublicKey,
                    data,
                )
                .map(BinaryData::from)
            }
            PlatformAddress::P2sh(_) | PlatformAddress::P2pqsh(_) => {
                Err(Self::unsupported(address))
            }
        }
    }

    /// `AddressWitness::P2pkh` for a `P2pkh` address; for a `P2pqkh` address the witness that
    /// carries the public key and does not ask to have it stored.
    async fn sign_create_witness(
        &self,
        address: &PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        match address {
            PlatformAddress::P2pkh(_) => Ok(AddressWitness::P2pkh {
                signature: self.sign(address, data).await?,
            }),
            PlatformAddress::P2pqkh(hash) => {
                let key = self
                    .p2pqkh_keys
                    .get(hash)
                    .ok_or_else(|| Self::missing_key(address))?;
                AddressWitness::p2pqkh_carrying_public_key(
                    &key.public_key,
                    &key.private_key,
                    data,
                    false,
                )
            }
            PlatformAddress::P2sh(_) | PlatformAddress::P2pqsh(_) => {
                Err(Self::unsupported(address))
            }
        }
    }

    fn can_sign_with(&self, address: &PlatformAddress) -> bool {
        match address {
            PlatformAddress::P2pkh(hash) => self.p2pkh_keys.contains_key(hash),
            PlatformAddress::P2pqkh(hash) => self.p2pqkh_keys.contains_key(hash),
            PlatformAddress::P2sh(_) | PlatformAddress::P2pqsh(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::dashcore::Network;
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
    fn should_sign_a_p2pqkh_witness_that_carries_the_public_key() {
        for key_type in [KeyType::ML_DSA_65, KeyType::SLH_DSA_SHA2_128S] {
            let mut signer = PlatformAddressKeySigner::default();
            let address = signer
                .add_p2pqkh_key(key_type, Zeroizing::new(vec![7; 32]))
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

    /// A key pair handed over whole signs as one whose public key the signer generated.
    #[test]
    fn should_sign_with_a_key_pair_as_with_its_private_key() {
        let public_key =
            AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &[9; 32]).expect("a key");
        let mut by_pair = PlatformAddressKeySigner::default();
        let address = by_pair.add_p2pqkh_key_pair(public_key, Zeroizing::new(vec![9; 32]));
        let mut by_private_key = PlatformAddressKeySigner::default();
        by_private_key
            .add_p2pqkh_key(KeyType::ML_DSA_65, Zeroizing::new(vec![9; 32]))
            .expect("an address key");
        assert_eq!(
            ready(by_pair.sign_create_witness(&address, b"data")).expect("a witness"),
            ready(by_private_key.sign_create_witness(&address, b"data")).expect("a witness")
        );
    }

    /// A secp256k1 key signs for the `P2pkh` address dpp derives from it, with the ECDSA
    /// signature of its witness, next to a post-quantum key in the same signer.
    #[test]
    fn should_sign_p2pkh_and_p2pqkh_addresses_from_one_signer() {
        let scalar = [3; 32];
        let mut signer = PlatformAddressKeySigner::default();
        let core_key = PrivateKey::from_byte_array(&scalar, Network::Testnet).expect("a key");
        let p2pkh = signer.add_p2pkh_key(&core_key).expect("a secp256k1 key");
        assert_eq!(p2pkh, PlatformAddress::from(&core_key));
        let p2pqkh = signer
            .add_p2pqkh_key(KeyType::ML_DSA_65, Zeroizing::new(vec![7; 32]))
            .expect("an address key");
        assert_eq!(signer.len(), 2);
        assert!(signer.can_sign_with(&p2pkh) && signer.can_sign_with(&p2pqkh));

        let AddressWitness::P2pkh { signature } =
            ready(signer.sign_create_witness(&p2pkh, b"data")).expect("a witness")
        else {
            panic!("expected a P2pkh witness");
        };
        assert_eq!(
            signature.to_vec(),
            signer::sign(b"data", &scalar)
                .expect("a signature")
                .to_vec()
        );
        let PlatformAddress::P2pkh(hash) = p2pkh else {
            panic!("expected a P2pkh address");
        };
        let held: Vec<_> = signer.p2pkh_private_keys().collect();
        assert_eq!(held, vec![(&hash, &scalar)]);
    }

    /// A key from an uncompressed WIF is refused rather than given the compressed key's
    /// address; the same key from a compressed WIF is taken.
    #[test]
    fn should_refuse_an_uncompressed_key_and_take_its_compressed_form() {
        let compressed = PrivateKey::from_byte_array(&[5; 32], Network::Testnet).expect("a key");
        let uncompressed = PrivateKey::from_wif(
            &PrivateKey {
                compressed: false,
                ..compressed.clone()
            }
            .to_wif(),
        )
        .expect("an uncompressed WIF");
        assert!(!uncompressed.compressed);
        let mut signer = PlatformAddressKeySigner::default();
        assert!(signer.add_p2pkh_key(&uncompressed).is_err());
        assert!(signer.is_empty());
        let address = signer.add_p2pkh_key(&compressed).expect("a compressed key");
        assert_eq!(address, PlatformAddress::from(&compressed));
    }

    /// A key type an address may not use is refused, and so are an address the signer holds
    /// no key for and the address kinds it does not sign for.
    #[test]
    fn should_refuse_what_it_cannot_sign() {
        let mut signer = PlatformAddressKeySigner::default();
        assert!(signer
            .add_p2pqkh_key(KeyType::ECDSA_SECP256K1, Zeroizing::new(vec![7; 32]))
            .is_err());
        assert!(signer.is_empty());

        for address in [
            PlatformAddress::P2pqkh([1; P2PQKH_HASH_SIZE]),
            PlatformAddress::P2pkh([1; 20]),
            PlatformAddress::P2sh([1; 20]),
        ] {
            assert!(!signer.can_sign_with(&address));
            assert!(ready(signer.sign_create_witness(&address, b"data")).is_err());
        }
    }
}
