use async_trait::async_trait;
use dpp::address_funds::{
    AddressPublicKey, AddressWitness, P2pqkhWitnessForm, PlatformAddress, P2PQKH_HASH_SIZE,
};
use dpp::bincode::{Decode, Encode};

use dpp::bls;
use dpp::dashcore::key::rand::SeedableRng;
use dpp::dashcore::signer;
use dpp::ed25519_dalek::Signer as BlsSigner;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::{
    ecdsa_p384_private_key, ml_dsa_65_ecdsa_p384_private_key,
};
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, KeyType};
use dpp::platform_value::BinaryData;
use dpp::state_transition::errors::InvalidIdentityPublicKeyTypeError;
use dpp::util::ecdsa::random_secret_key;
use dpp::util::ecdsa_p384;
use dpp::util::hash::ripemd160_sha256;
use dpp::util::ml_dsa_44;
use dpp::util::ml_dsa_65;
use dpp::util::ml_dsa_65_ecdsa_p384;
use dpp::util::slh_dsa_sha2_128s;
use dpp::{ed25519_dalek, ProtocolError};
use rand::RngCore;
use std::collections::BTreeMap;
use std::fmt::{Debug, Formatter};

/// This simple signer is only to be used in tests
///
/// It holds no key sets and refuses to sign for a `P2pqsh` address, as every shipped signer does:
/// the witness of one is made with dpp alone (`AddressWitness::p2pqsh_from_keys`).
///
/// Persisted strategies (`strategy-tests`) carry it in a format of their own that older
/// binaries read in full or refuse: a field added here needs a new version of that format.
#[derive(Default, Clone, PartialEq, Encode, Decode)]
pub struct SimpleSigner {
    /// Private keys is a map from the public key to the Private key bytes
    pub private_keys: BTreeMap<IdentityPublicKey, [u8; 32]>,
    /// Private keys to be added at the end of a block
    pub private_keys_in_creation: BTreeMap<IdentityPublicKey, [u8; 32]>,

    /// Maps address hash (20 bytes) to private key (32 bytes)
    pub address_private_keys: BTreeMap<[u8; 20], [u8; 32]>,
    /// Address private keys to be added at the end of a block
    pub address_private_keys_in_creation: BTreeMap<[u8; 20], [u8; 32]>,

    /// Maps the hash of a `P2pqkh` address (32 bytes) to the type and the private key
    /// (32 bytes) of the post-quantum key the address is the hash of
    pub p2pqkh_address_private_keys: BTreeMap<[u8; P2PQKH_HASH_SIZE], (KeyType, [u8; 32])>,
    /// `P2pqkh` address private keys to be added at the end of a block
    pub p2pqkh_address_private_keys_in_creation:
        BTreeMap<[u8; P2PQKH_HASH_SIZE], (KeyType, [u8; 32])>,

    /// Private keys that are not 32 bytes, by public key: the 48 byte scalar of an ECDSA_P384
    /// key, the 80 byte seed and scalar of an ML_DSA_65_ECDSA_P384 key.
    pub private_keys_of_other_sizes: BTreeMap<IdentityPublicKey, Vec<u8>>,

    /// Maps the hash of a `P2pqkh` address (32 bytes) to the type and the private key of the
    /// key the address is the hash of, for a private key that is not 32 bytes: the 80 byte
    /// seed and scalar of an ML_DSA_65_ECDSA_P384 key. Held from when it is added, as
    /// `private_keys_of_other_sizes` is.
    pub p2pqkh_address_private_keys_of_other_sizes:
        BTreeMap<[u8; P2PQKH_HASH_SIZE], (KeyType, Vec<u8>)>,
}

/// Prints the public keys the signer holds a private key for, never the private keys: a
/// signer logged or printed inside a strategy would otherwise hand them to whoever reads the
/// output.
impl Debug for SimpleSigner {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        fn redacted<'a, K: Ord + 'a, V>(
            keys: impl Iterator<Item = (&'a K, V)>,
        ) -> BTreeMap<&'a K, &'static str> {
            keys.map(|(key, _)| (key, "<private key>")).collect()
        }
        f.debug_struct("SimpleSigner")
            .field("private_keys", &redacted(self.private_keys.iter()))
            .field(
                "private_keys_in_creation",
                &redacted(self.private_keys_in_creation.iter()),
            )
            .field(
                "private_keys_of_other_sizes",
                &redacted(self.private_keys_of_other_sizes.iter()),
            )
            .finish()
    }
}

impl SimpleSigner {
    /// Add a key to the signer, with its private key of whatever size the key's type has. It
    /// replaces a private key of another size the signer held for the key.
    pub fn add_identity_public_key(
        &mut self,
        public_key: IdentityPublicKey,
        private_key: impl AsRef<[u8]>,
    ) {
        let private_key = private_key.as_ref();
        match private_key.try_into() {
            Ok(private_key) => {
                self.private_keys_of_other_sizes.remove(&public_key);
                self.private_keys.insert(public_key, private_key);
            }
            Err(_) => self
                .add_identity_public_key_with_private_key_bytes(public_key, private_key.to_vec()),
        }
    }

    /// Add a key a transition of this block creates, with its private key of whatever size the
    /// key's type has: one of 32 bytes is held apart until [`Self::commit_block_keys`], one of
    /// another size is held with the others from now on, as `private_keys_of_other_sizes` says.
    pub fn add_identity_public_key_in_creation(
        &mut self,
        public_key: IdentityPublicKey,
        private_key: impl AsRef<[u8]>,
    ) {
        let private_key = private_key.as_ref();
        match private_key.try_into() {
            Ok(private_key) => {
                self.private_keys_of_other_sizes.remove(&public_key);
                self.private_keys_in_creation
                    .insert(public_key, private_key);
            }
            Err(_) => self
                .add_identity_public_key_with_private_key_bytes(public_key, private_key.to_vec()),
        }
    }

    /// Add a key whose private key is not 32 bytes to the signer: an ECDSA_P384 key and its 48
    /// byte scalar, or an ML_DSA_65_ECDSA_P384 key and its 80 byte seed and scalar.
    pub fn add_identity_public_key_with_private_key_bytes(
        &mut self,
        public_key: IdentityPublicKey,
        private_key: Vec<u8>,
    ) {
        // `sign` looks among the 32 byte keys first.
        self.private_keys.remove(&public_key);
        self.private_keys_in_creation.remove(&public_key);
        self.private_keys_of_other_sizes
            .insert(public_key, private_key);
    }

    /// Add keys to the signer
    pub fn add_identity_public_keys<I: IntoIterator<Item = (IdentityPublicKey, [u8; 32])>>(
        &mut self,
        keys: I,
    ) {
        self.private_keys.extend(keys)
    }

    /// Add a key to the signer
    pub fn add_address_key(&mut self, address: [u8; 20], private_key: [u8; 32]) {
        self.address_private_keys.insert(address, private_key);
    }

    /// Add keys to the signer
    pub fn add_address_keys<I: IntoIterator<Item = ([u8; 20], [u8; 32])>>(&mut self, keys: I) {
        self.address_private_keys_in_creation.extend(keys)
    }

    /// Commit keys in creation
    pub fn commit_block_keys(&mut self) {
        self.private_keys.append(&mut self.private_keys_in_creation);
        self.address_private_keys
            .append(&mut self.address_private_keys_in_creation);
        self.p2pqkh_address_private_keys
            .append(&mut self.p2pqkh_address_private_keys_in_creation);
    }

    /// Generate a new random ECDSA keypair and corresponding P2PKH address hash,
    /// store the private key so this signer can use it, and return the PlatformAddress.
    ///
    /// This is only for tests.
    pub fn add_random_address_key<R: RngCore + ?Sized>(&mut self, rng: &mut R) -> PlatformAddress {
        // Generate a valid secp256k1 secret key from random bytes
        let mut seed = [0u8; 32];
        rng.fill_bytes(&mut seed);
        let mut ecdsa_rng = dpp::dashcore::key::rand::rngs::StdRng::from_seed(seed);
        let secret_key = random_secret_key(&mut ecdsa_rng);

        // Derive compressed public key
        let public_key = secret_key.public_key();
        let pubkey_ser = public_key.to_compressed(); // 33-byte compressed

        let address_hash = ripemd160_sha256(&pubkey_ser);

        // Store private key so this signer can later sign for this address
        // (use *_in_creation to mirror your identity key behavior)
        self.address_private_keys_in_creation
            .insert(address_hash, *secret_key.to_bytes());

        PlatformAddress::P2pkh(address_hash)
    }

    /// Generate a new random ML-DSA-65 key pair and the `P2pqkh` address of its public key,
    /// store the private key so this signer can spend from the address, and return the
    /// address. The key pair comes from 32 bytes of `rng`, as many as
    /// [`Self::add_random_address_key`] takes.
    ///
    /// The signer spends from the address with a witness that carries the public key and does
    /// not ask to store it (`AddressWitness::P2pqkh` with `store_public_key` unset).
    ///
    /// This is only for tests.
    ///
    /// # Errors
    /// As `AddressPublicKey::from_private_key`, which gives a key pair for any 32 byte seed.
    // The error is dpp's, as the signer's other methods return it.
    #[allow(clippy::result_large_err)]
    pub fn add_random_p2pqkh_address_key<R: RngCore + ?Sized>(
        &mut self,
        rng: &mut R,
    ) -> Result<PlatformAddress, ProtocolError> {
        let mut private_key = [0u8; 32];
        rng.fill_bytes(&mut private_key);
        let public_key = AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &private_key)?;
        let address_hash = public_key.hash();

        // Added at the end of the block, like the keys of the other address types.
        self.p2pqkh_address_private_keys_in_creation
            .insert(address_hash, (KeyType::ML_DSA_65, private_key));

        Ok(PlatformAddress::P2pqkh(address_hash))
    }

    /// Generate a new random ML_DSA_65_ECDSA_P384 key pair, the composite of an ML-DSA-65 key
    /// and an ECDSA P-384 key, and the `P2pqkh` address of its public key, store the private
    /// key so this signer can spend from the address, and return the address. The key pair
    /// comes from 80 bytes of `rng`: the ML-DSA-65 seed, then the P-384 scalar.
    ///
    /// The signer spends from the address as it does from one
    /// [`Self::add_random_p2pqkh_address_key`] makes, and holds the key from now on, not from
    /// the end of the block.
    ///
    /// This is only for tests.
    ///
    /// # Errors
    /// As `AddressPublicKey::from_private_key`: 48 bytes of `rng` that are no P-384 scalar,
    /// which is zero or not below the order of the curve, about one draw in 2^190.
    // The error is dpp's, as the signer's other methods return it.
    #[allow(clippy::result_large_err)]
    pub fn add_random_ml_dsa_65_ecdsa_p384_address_key<R: RngCore + ?Sized>(
        &mut self,
        rng: &mut R,
    ) -> Result<PlatformAddress, ProtocolError> {
        let mut private_key = vec![0u8; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE];
        rng.fill_bytes(&mut private_key);
        let public_key =
            AddressPublicKey::from_private_key(KeyType::ML_DSA_65_ECDSA_P384, &private_key)?;
        let address_hash = public_key.hash();

        self.p2pqkh_address_private_keys_of_other_sizes
            .insert(address_hash, (KeyType::ML_DSA_65_ECDSA_P384, private_key));

        Ok(PlatformAddress::P2pqkh(address_hash))
    }

    /// The type and the private key of the key the `P2pqkh` address of `hash` is the hash of,
    /// when this signer holds it: 32 bytes, or the 80 of an ML_DSA_65_ECDSA_P384 key.
    fn p2pqkh_address_private_key(
        &self,
        hash: &[u8; P2PQKH_HASH_SIZE],
    ) -> Option<(KeyType, &[u8])> {
        self.p2pqkh_address_private_keys
            .get(hash)
            .or_else(|| self.p2pqkh_address_private_keys_in_creation.get(hash))
            .map(|(key_type, private_key)| (*key_type, private_key.as_slice()))
            .or_else(|| {
                self.p2pqkh_address_private_keys_of_other_sizes
                    .get(hash)
                    .map(|(key_type, private_key)| (*key_type, private_key.as_slice()))
            })
    }
}

#[async_trait]
impl Signer<IdentityPublicKey> for SimpleSigner {
    async fn sign(
        &self,
        identity_public_key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        // An ML-KEM key encapsulates and cannot sign, by itself or in the composite with a P-384
        // key exchange: refused before any private key is looked up, as the signer holds none
        // for it.
        if matches!(
            identity_public_key.key_type(),
            KeyType::ML_KEM_768 | KeyType::ML_KEM_1024 | KeyType::ML_KEM_768_ECDH_P384
        ) {
            return Err(ProtocolError::InvalidIdentityPublicKeyTypeError(
                InvalidIdentityPublicKeyTypeError::new(identity_public_key.key_type()),
            ));
        }
        // The error names the key asked for and never the signer: its `Debug` prints the
        // private keys it holds.
        let private_key: &[u8] = self
            .private_keys
            .get(identity_public_key)
            .or_else(|| self.private_keys_in_creation.get(identity_public_key))
            .map(|private_key| private_key.as_slice())
            .or_else(|| {
                self.private_keys_of_other_sizes
                    .get(identity_public_key)
                    .map(Vec::as_slice)
            })
            .ok_or(ProtocolError::Generic(format!(
                "{:?} not found in the signer",
                identity_public_key
            )))?;
        // Every key type that signs but ECDSA_P384, ML_DSA_65_ECDSA_P384 and
        // ML_DSA_65_ECDSA_P384_HASH256 has a 32 byte private key.
        let private_key_of_32_bytes: Option<&[u8; 32]> = private_key.try_into().ok();
        let wrong_size = || ProtocolError::PrivateKeySizeError {
            got: private_key.len() as u32,
        };
        match identity_public_key.key_type() {
            KeyType::ECDSA_SECP256K1 | KeyType::ECDSA_HASH160 => {
                let signature =
                    signer::sign(data, private_key_of_32_bytes.ok_or_else(wrong_size)?)?;
                Ok(signature.to_vec().into())
            }
            KeyType::BLS12_381 => {
                let pk =
                    bls::SecretKey::from_be_bytes(private_key_of_32_bytes.ok_or_else(wrong_size)?)
                        .ok_or(ProtocolError::Generic(
                            "bls private key from bytes isn't correct".to_string(),
                        ))?;
                let signature = pk
                    .sign(data)
                    .map_err(|e| ProtocolError::Generic(format!("BLS signing failed {}", e)))?;
                Ok(signature.to_bytes().to_vec().into())
            }
            KeyType::EDDSA_25519_HASH160 => {
                #[allow(clippy::unnecessary_fallible_conversions)]
                let pk = ed25519_dalek::SigningKey::try_from(
                    private_key_of_32_bytes.ok_or_else(wrong_size)?,
                )
                .map_err(|_e| {
                    ProtocolError::Generic(
                        "eddsa 25519 private key from bytes isn't correct".to_string(),
                    )
                })?;
                Ok(pk.sign(data).to_vec().into())
            }
            KeyType::ML_DSA_65 => {
                ml_dsa_65::sign(data, private_key_of_32_bytes.ok_or_else(wrong_size)?)
                    .map(Into::into)
                    .map_err(|e| ProtocolError::Generic(e.to_string()))
            }
            KeyType::ML_DSA_44 => {
                ml_dsa_44::sign(data, private_key_of_32_bytes.ok_or_else(wrong_size)?)
                    .map(Into::into)
                    .map_err(|e| ProtocolError::Generic(e.to_string()))
            }
            KeyType::SLH_DSA_SHA2_128S => {
                slh_dsa_sha2_128s::sign(data, private_key_of_32_bytes.ok_or_else(wrong_size)?)
                    .map(Into::into)
                    .map_err(|e| ProtocolError::Generic(e.to_string()))
            }
            // The public key in front of the signature: the identity holds only its hash.
            KeyType::ML_DSA_65_HASH256 => ml_dsa_65::sign_with_public_key(
                data,
                private_key_of_32_bytes.ok_or_else(wrong_size)?,
            )
            .map(Into::into)
            .map_err(|e| ProtocolError::Generic(e.to_string())),
            // The 48 byte scalar.
            KeyType::ECDSA_P384 => {
                let private_key = ecdsa_p384_private_key(private_key)?;
                ecdsa_p384::sign(data, private_key)
                    .map(Into::into)
                    .map_err(|e| ProtocolError::Generic(e.to_string()))
            }
            // The 32 byte seed, then the 48 byte scalar.
            KeyType::ML_DSA_65_ECDSA_P384 => {
                let private_key = ml_dsa_65_ecdsa_p384_private_key(private_key)?;
                ml_dsa_65_ecdsa_p384::sign(data, private_key)
                    .map(Into::into)
                    .map_err(|e| ProtocolError::Generic(e.to_string()))
            }
            // The same private key, and the public key in front of the signature: the identity
            // holds only its hash.
            KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
                let private_key = ml_dsa_65_ecdsa_p384_private_key(private_key)?;
                ml_dsa_65_ecdsa_p384::sign_with_public_key(data, private_key)
                    .map(Into::into)
                    .map_err(|e| ProtocolError::Generic(e.to_string()))
            }
            // the default behavior from
            // https://github.com/dashevo/platform/blob/6b02b26e5cd3a7c877c5fdfe40c4a4385a8dda15/packages/js-dpp/lib/stateTransition/AbstractStateTransition.js#L187
            // is to return the error for the BIP13_SCRIPT_HASH
            KeyType::BIP13_SCRIPT_HASH => Err(ProtocolError::InvalidIdentityPublicKeyTypeError(
                InvalidIdentityPublicKeyTypeError::new(identity_public_key.key_type()),
            )),
            // An ML-KEM key encapsulates and cannot sign, by itself or in the composite with a
            // P-384 key exchange
            KeyType::ML_KEM_768 | KeyType::ML_KEM_1024 | KeyType::ML_KEM_768_ECDH_P384 => {
                Err(ProtocolError::InvalidIdentityPublicKeyTypeError(
                    InvalidIdentityPublicKeyTypeError::new(identity_public_key.key_type()),
                ))
            }
        }
    }

    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        // First, sign the data to get the signature
        let signature = self.sign(key, data).await?;

        // Create the appropriate AddressWitness based on the key type
        match key.key_type() {
            KeyType::ECDSA_SECP256K1 | KeyType::ECDSA_HASH160 => {
                // P2PKH witness only needs the signature - the public key is recovered
                // during verification, saving 33 bytes per witness
                Ok(AddressWitness::P2pkh { signature })
            }
            KeyType::EDDSA_25519_HASH160 => {
                // Ed25519 keys are not supported for address witnesses (P2PKH requires ECDSA)
                Err(ProtocolError::InvalidIdentityPublicKeyTypeError(
                    InvalidIdentityPublicKeyTypeError::new(key.key_type()),
                ))
            }
            KeyType::BIP13_SCRIPT_HASH => {
                // For script hash, we would need the redeem script which isn't available from just the key
                Err(ProtocolError::InvalidIdentityPublicKeyTypeError(
                    InvalidIdentityPublicKeyTypeError::new(key.key_type()),
                ))
            }
            KeyType::BLS12_381 => {
                // BLS keys are not supported for address witnesses
                Err(ProtocolError::InvalidIdentityPublicKeyTypeError(
                    InvalidIdentityPublicKeyTypeError::new(key.key_type()),
                ))
            }
            KeyType::ML_DSA_44 => {
                // An address takes no ML-DSA-44 key
                Err(ProtocolError::InvalidIdentityPublicKeyTypeError(
                    InvalidIdentityPublicKeyTypeError::new(key.key_type()),
                ))
            }
            KeyType::ML_DSA_65 | KeyType::ML_DSA_65_HASH256 => {
                // ML-DSA-65 keys are not supported for address witnesses
                Err(ProtocolError::InvalidIdentityPublicKeyTypeError(
                    InvalidIdentityPublicKeyTypeError::new(key.key_type()),
                ))
            }
            KeyType::ML_KEM_768 | KeyType::ML_KEM_1024 | KeyType::ML_KEM_768_ECDH_P384 => {
                // ML-KEM keys cannot sign, alone or in a composite, so they give no address
                // witness
                Err(ProtocolError::InvalidIdentityPublicKeyTypeError(
                    InvalidIdentityPublicKeyTypeError::new(key.key_type()),
                ))
            }
            KeyType::SLH_DSA_SHA2_128S => {
                // SLH-DSA-SHA2-128s keys are not supported for address witnesses
                Err(ProtocolError::InvalidIdentityPublicKeyTypeError(
                    InvalidIdentityPublicKeyTypeError::new(key.key_type()),
                ))
            }
            KeyType::ECDSA_P384 => {
                // A P-384 key alone gives no address witness
                Err(ProtocolError::InvalidIdentityPublicKeyTypeError(
                    InvalidIdentityPublicKeyTypeError::new(key.key_type()),
                ))
            }
            KeyType::ML_DSA_65_ECDSA_P384 | KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
                // An identity key signs under another context than a witness of a `P2pqkh`
                // address does, so an identity key gives no address witness
                Err(ProtocolError::InvalidIdentityPublicKeyTypeError(
                    InvalidIdentityPublicKeyTypeError::new(key.key_type()),
                ))
            }
        }
    }

    fn can_sign_with(&self, identity_public_key: &IdentityPublicKey) -> bool {
        self.private_keys.contains_key(identity_public_key)
            || self
                .private_keys_in_creation
                .contains_key(identity_public_key)
            || self
                .private_keys_of_other_sizes
                .contains_key(identity_public_key)
    }
}

#[async_trait]
impl Signer<PlatformAddress> for SimpleSigner {
    async fn sign(
        &self,
        address: &PlatformAddress,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        let hash = match address {
            PlatformAddress::P2pkh(hash) => hash,
            PlatformAddress::P2sh(_) => {
                return Err(ProtocolError::Generic(
                    "P2SH addresses not supported".to_string(),
                ));
            }
            // The signature of the witness `sign_create_witness` makes, which carries the
            // public key.
            PlatformAddress::P2pqkh(hash) => {
                let (key_type, private_key) = self
                    .p2pqkh_address_private_key(hash)
                    .ok_or_else(|| missing_address_key(address))?;
                return AddressPublicKey::sign_witness(
                    key_type,
                    private_key,
                    P2pqkhWitnessForm::CarriesPublicKey,
                    data,
                )
                .map(Into::into);
            }
            // This signer holds no key sets.
            PlatformAddress::P2pqsh(_) => {
                return Err(ProtocolError::Generic(
                    "P2PQSH addresses not supported".to_string(),
                ));
            }
        };
        let private_key = self
            .address_private_keys
            .get(hash)
            .or_else(|| self.address_private_keys_in_creation.get(hash))
            .ok_or_else(|| missing_address_key(address))?;

        let signature = signer::sign(data, private_key)?;
        Ok(signature.to_vec().into())
    }

    async fn sign_create_witness(
        &self,
        key: &PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        match key {
            PlatformAddress::P2pkh(_) => Ok(AddressWitness::P2pkh {
                signature: self.sign(key, data).await?,
            }),
            PlatformAddress::P2sh(_) => Err(ProtocolError::Generic(
                "P2SH addresses not supported".to_string(),
            )),
            // The witness carries the public key and does not ask to store it, so it is valid
            // whatever is stored for the address.
            PlatformAddress::P2pqkh(hash) => {
                let (key_type, private_key) = self
                    .p2pqkh_address_private_key(hash)
                    .ok_or_else(|| missing_address_key(key))?;
                AddressWitness::p2pqkh_from_private_key(key_type, private_key, data, false)
            }
            PlatformAddress::P2pqsh(_) => Err(ProtocolError::Generic(
                "P2PQSH addresses not supported".to_string(),
            )),
        }
    }

    fn can_sign_with(&self, key: &PlatformAddress) -> bool {
        match key {
            PlatformAddress::P2pkh(hash) => self
                .address_private_keys
                .get(hash)
                .or_else(|| self.address_private_keys_in_creation.get(hash))
                .is_some(),
            PlatformAddress::P2pqkh(hash) => self.p2pqkh_address_private_key(hash).is_some(),
            PlatformAddress::P2sh(_) | PlatformAddress::P2pqsh(_) => false,
        }
    }
}

/// The refusal for an address this signer holds no private key for.
fn missing_address_key(address: &PlatformAddress) -> ProtocolError {
    ProtocolError::Generic(format!("No private key found for address {:?}", address))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::prelude::BASE64_STANDARD;
    use base64::Engine;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use rand::{rngs::StdRng, SeedableRng};
    use secp256k1::rand::{rngs::StdRng as LegacyRng, SeedableRng as _};
    use std::future::Future;

    /// Runs a signing call to its end. `SimpleSigner` awaits nothing, so one poll finishes it.
    fn finish_now<T>(signing: impl Future<Output = T>) -> T {
        let mut signing = std::pin::pin!(signing);
        match signing
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
        {
            std::task::Poll::Ready(result) => result,
            std::task::Poll::Pending => panic!("expected signing to finish at once"),
        }
    }

    fn sign_now(
        signer: &SimpleSigner,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, Box<ProtocolError>> {
        finish_now(signer.sign(key, data)).map_err(Box::new)
    }

    fn key_of(key_type: KeyType, data: Vec<u8>) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id: 1,
            key_type,
            data: data.into(),
            ..Default::default()
        }
        .into()
    }

    /// The signer loaded with one ECDSA key whose private key is `[0x5e; 32]`.
    fn signer_holding_a_private_key() -> SimpleSigner {
        let mut signer = SimpleSigner::default();
        signer.add_identity_public_key(
            IdentityPublicKeyV0 {
                id: 0,
                key_type: KeyType::ECDSA_SECP256K1,
                data: vec![2; 33].into(),
                ..Default::default()
            }
            .into(),
            [0x5e; 32],
        );
        signer
    }

    /// An ML-KEM key cannot sign, by itself or in the composite with a P-384 key exchange, and
    /// the signer says so whether or not it was handed a private key under that key.
    #[test]
    fn should_refuse_to_sign_with_an_ml_kem_key() {
        for key_type in [
            KeyType::ML_KEM_768,
            KeyType::ML_KEM_1024,
            KeyType::ML_KEM_768_ECDH_P384,
        ] {
            let key = key_of(key_type, vec![7; key_type.default_size()]);
            let mut signer = signer_holding_a_private_key();
            for _ in 0..2 {
                let error = sign_now(&signer, &key, b"message").expect_err("expected a refusal");
                assert!(
                    matches!(*error, ProtocolError::InvalidIdentityPublicKeyTypeError(_)),
                    "{key_type}"
                );
                signer.add_identity_public_key(key.clone(), [0x11; 32]);
            }
        }
    }

    /// An ECDSA_P384 key signs with its 48 byte scalar, held apart from the 32 byte keys: the
    /// signature verifies with the key, and a 32 byte private key under the key is refused.
    #[test]
    fn should_sign_with_an_ecdsa_p384_key_and_its_48_byte_private_key() {
        let private_key = [0x21; ecdsa_p384::PRIVATE_KEY_SIZE];
        let key = key_of(
            KeyType::ECDSA_P384,
            ecdsa_p384::public_key_from_private_key(&private_key).expect("expected a public key"),
        );
        let mut signer = signer_holding_a_private_key();
        assert!(!signer.can_sign_with(&key));
        signer.add_identity_public_key_with_private_key_bytes(key.clone(), private_key.to_vec());
        assert!(signer.can_sign_with(&key));

        let signature = sign_now(&signer, &key, b"message").expect("expected to sign");
        assert_eq!(
            ecdsa_p384::verify_data_signature(
                b"message",
                signature.as_slice(),
                key.data().as_slice()
            ),
            Ok(())
        );

        let mut with_a_short_private_key = SimpleSigner::default();
        with_a_short_private_key.add_identity_public_key(key.clone(), [0x21; 32]);
        let refused =
            sign_now(&with_a_short_private_key, &key, b"message").expect_err("expected a refusal");
        assert!(
            matches!(
                *refused,
                ProtocolError::PrivateKeyWrongSizeError {
                    expected: 48,
                    got: 32
                }
            ),
            "{refused:?}"
        );
    }

    /// An ML_DSA_65_ECDSA_P384 key signs with its 80 byte seed and scalar, held apart from the
    /// 32 byte keys: the signature verifies with the key, and a private key of another size
    /// under the key is refused.
    #[test]
    fn should_sign_with_an_ml_dsa_65_ecdsa_p384_key_and_its_80_byte_private_key() {
        let private_key = [0x21; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE];
        let key = key_of(
            KeyType::ML_DSA_65_ECDSA_P384,
            ml_dsa_65_ecdsa_p384::public_key_from_private_key(&private_key)
                .expect("expected a public key"),
        );
        let mut signer = signer_holding_a_private_key();
        assert!(!signer.can_sign_with(&key));
        signer.add_identity_public_key_with_private_key_bytes(key.clone(), private_key.to_vec());
        assert!(signer.can_sign_with(&key));

        let signature = sign_now(&signer, &key, b"message").expect("expected to sign");
        assert_eq!(
            ml_dsa_65_ecdsa_p384::verify_data_signature(
                b"message",
                signature.as_slice(),
                key.data().as_slice()
            ),
            Ok(())
        );

        let mut with_a_short_private_key = SimpleSigner::default();
        with_a_short_private_key.add_identity_public_key(key.clone(), [0x21; 32]);
        let refused =
            sign_now(&with_a_short_private_key, &key, b"message").expect_err("expected a refusal");
        assert!(
            matches!(
                *refused,
                ProtocolError::PrivateKeyWrongSizeError {
                    expected: 80,
                    got: 32
                }
            ),
            "{refused:?}"
        );
    }

    /// An ML_DSA_65_ECDSA_P384_HASH256 key signs with the same 80 bytes as the key it is the
    /// hash of, and its signature carries that key: it verifies against the hash.
    #[test]
    fn should_sign_with_an_ml_dsa_65_ecdsa_p384_hash256_key_and_carry_the_public_key() {
        let private_key = [0x21; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE];
        let key = key_of(
            KeyType::ML_DSA_65_ECDSA_P384_HASH256,
            ml_dsa_65_ecdsa_p384::public_key_hash_from_private_key(&private_key)
                .expect("expected the hash of the public key")
                .to_vec(),
        );
        let mut signer = signer_holding_a_private_key();
        assert!(!signer.can_sign_with(&key));
        signer.add_identity_public_key_with_private_key_bytes(key.clone(), private_key.to_vec());
        assert!(signer.can_sign_with(&key));

        let signature = sign_now(&signer, &key, b"message").expect("expected to sign");
        assert_eq!(
            ml_dsa_65_ecdsa_p384::verify_data_signature_with_public_key(
                b"message",
                signature.as_slice(),
                key.data().as_slice()
            ),
            Ok(())
        );

        let mut with_a_short_private_key = SimpleSigner::default();
        with_a_short_private_key.add_identity_public_key(key.clone(), [0x21; 32]);
        let refused =
            sign_now(&with_a_short_private_key, &key, b"message").expect_err("expected a refusal");
        assert!(
            matches!(
                *refused,
                ProtocolError::PrivateKeyWrongSizeError {
                    expected: 80,
                    got: 32
                }
            ),
            "{refused:?}"
        );
    }

    /// Adding a key again replaces the private key held for it, whatever the size of either and
    /// whichever way it is added: `sign` never finds the one from before.
    #[test]
    fn should_replace_a_private_key_of_another_size_when_a_key_is_added_again() {
        let private_key = [0x21; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE];
        let key = key_of(
            KeyType::ML_DSA_65_ECDSA_P384,
            ml_dsa_65_ecdsa_p384::public_key_from_private_key(&private_key)
                .expect("expected a public key"),
        );
        let held = |signer: &SimpleSigner| {
            (
                signer.private_keys.contains_key(&key),
                signer.private_keys_in_creation.contains_key(&key),
                signer.private_keys_of_other_sizes.contains_key(&key),
            )
        };

        let mut signer = SimpleSigner::default();
        signer.add_identity_public_key(key.clone(), [0x21; 32]);
        signer.add_identity_public_key_in_creation(key.clone(), [0x21; 32]);
        assert_eq!(held(&signer), (true, true, false));
        assert!(sign_now(&signer, &key, b"message").is_err());

        signer.add_identity_public_key_in_creation(key.clone(), private_key);
        assert_eq!(held(&signer), (false, false, true));
        assert!(sign_now(&signer, &key, b"message").is_ok());

        signer.add_identity_public_key(key.clone(), [0x21; 32]);
        assert_eq!(held(&signer), (true, false, false));
    }

    /// Printing a signer shows which public keys it holds and none of their private keys, of
    /// any size.
    #[test]
    fn should_print_no_private_key_in_its_debug_output() {
        let mut signer = signer_holding_a_private_key();
        let p384_private_key = [0x21; ecdsa_p384::PRIVATE_KEY_SIZE];
        signer.add_identity_public_key_with_private_key_bytes(
            key_of(
                KeyType::ECDSA_P384,
                ecdsa_p384::public_key_from_private_key(&p384_private_key)
                    .expect("expected a public key"),
            ),
            p384_private_key.to_vec(),
        );
        let printed = format!("{signer:?}");
        assert!(printed.contains("<private key>"), "{printed}");
        assert!(
            !printed.contains(&BASE64_STANDARD.encode([0x5e; 32])),
            "{printed}"
        );
        assert!(
            !printed.contains(&BASE64_STANDARD.encode(p384_private_key)),
            "{printed}"
        );
        assert!(!printed.contains("sk:"), "{printed}");
    }

    /// The error for a key the signer does not hold names that key and prints none of the
    /// private keys the signer does hold.
    #[test]
    fn should_not_print_private_keys_when_a_key_is_missing() {
        let signer = signer_holding_a_private_key();
        let missing = key_of(KeyType::ECDSA_SECP256K1, vec![3; 33]);
        let error = sign_now(&signer, &missing, b"message").expect_err("expected no key");
        let message = error.to_string();
        assert!(message.contains("not found in the signer"), "{message}");
        assert!(
            !message.contains(&BASE64_STANDARD.encode([0x5e; 32])),
            "{message}"
        );
        assert!(!message.contains("sk:"), "{message}");
    }

    #[test]
    fn should_preserve_seeded_address_key_generation() {
        for seed in 0..64 {
            let mut rng = StdRng::seed_from_u64(seed);
            let mut expected_rng = rng.clone();
            let mut seed = [0; 32];
            expected_rng.fill_bytes(&mut seed);
            let expected_key = secp256k1::SecretKey::new(&mut LegacyRng::from_seed(seed));
            let expected_public = secp256k1::PublicKey::from_secret_key(&expected_key).serialize();
            let expected_hash = ripemd160_sha256(&expected_public);
            let mut signer = SimpleSigner::default();
            assert_eq!(
                signer.add_random_address_key(&mut rng),
                PlatformAddress::P2pkh(expected_hash)
            );
            assert_eq!(
                signer.address_private_keys_in_creation[&expected_hash],
                expected_key.to_secret_bytes()
            );
            assert_eq!(rng.next_u64(), expected_rng.next_u64());
        }
    }

    /// A `P2pqkh` address key is an ML-DSA-65 key pair from 32 bytes of the rng, as many as a
    /// `P2pkh` address key takes, so a seeded run draws the same values after either.
    #[test]
    fn should_derive_a_p2pqkh_address_key_from_32_bytes_of_the_rng() {
        for seed in 0..8 {
            let mut rng = StdRng::seed_from_u64(seed);
            let mut expected_rng = rng.clone();
            let mut private_key = [0; 32];
            expected_rng.fill_bytes(&mut private_key);
            let expected_address =
                AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &private_key)
                    .expect("expected a key pair")
                    .address();
            let mut signer = SimpleSigner::default();
            let address = signer
                .add_random_p2pqkh_address_key(&mut rng)
                .expect("expected an address");
            assert_eq!(address, expected_address);
            let PlatformAddress::P2pqkh(hash) = address else {
                panic!("expected a P2pqkh address, got {address}");
            };
            assert_eq!(
                signer.p2pqkh_address_private_keys_in_creation[&hash],
                (KeyType::ML_DSA_65, private_key)
            );
            assert_eq!(rng.next_u64(), expected_rng.next_u64());
        }
    }

    /// The signer spends from a `P2pqkh` address it made with a witness that carries the public
    /// key the address is the hash of, before and after the block's keys are committed.
    #[test]
    fn should_spend_from_a_p2pqkh_address_it_holds_the_key_of() {
        let mut signer = SimpleSigner::default();
        let address = signer
            .add_random_p2pqkh_address_key(&mut StdRng::seed_from_u64(7))
            .expect("expected an address");
        let data = b"signable bytes";
        for commit in [false, true] {
            if commit {
                signer.commit_block_keys();
                assert!(signer.p2pqkh_address_private_keys_in_creation.is_empty());
            }
            assert!(Signer::<PlatformAddress>::can_sign_with(&signer, &address));
            let witness =
                finish_now(signer.sign_create_witness(&address, data)).expect("expected a witness");
            let AddressWitness::P2pqkh {
                key_type,
                public_key,
                signature,
                store_public_key,
            } = witness
            else {
                panic!("expected a P2pqkh witness, got {witness:?}");
            };
            assert_eq!(key_type, KeyType::ML_DSA_65);
            assert!(!store_public_key);
            let public_key =
                AddressPublicKey::new(key_type, public_key).expect("expected a public key");
            assert_eq!(public_key.address(), address);
            public_key
                .verify_witness_signature(
                    P2pqkhWitnessForm::CarriesPublicKey,
                    data,
                    signature.as_slice(),
                )
                .expect("expected the witness to verify");
            // `sign` gives the signature the witness carries: signing is deterministic.
            assert_eq!(
                finish_now(Signer::<PlatformAddress>::sign(&signer, &address, data))
                    .expect("expected a signature"),
                signature
            );
        }
    }

    /// A `P2pqkh` address of an ML_DSA_65_ECDSA_P384 key comes from 80 bytes of the rng, the
    /// seed and then the scalar, and the signer spends from it with a witness that carries its
    /// 2,001 byte key and a signature both halves of which verify.
    #[test]
    fn should_spend_from_a_p2pqkh_address_of_an_ml_dsa_65_ecdsa_p384_key() {
        let mut rng = StdRng::seed_from_u64(7);
        let mut expected_rng = rng.clone();
        let mut private_key = [0; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE];
        expected_rng.fill_bytes(&mut private_key);
        let expected_public_key =
            AddressPublicKey::from_private_key(KeyType::ML_DSA_65_ECDSA_P384, &private_key)
                .expect("expected a key pair");

        let mut signer = SimpleSigner::default();
        let address = signer
            .add_random_ml_dsa_65_ecdsa_p384_address_key(&mut rng)
            .expect("expected an address");
        assert_eq!(address, expected_public_key.address());
        assert_eq!(rng.next_u64(), expected_rng.next_u64());
        let PlatformAddress::P2pqkh(hash) = address else {
            panic!("expected a P2pqkh address, got {address}");
        };
        assert_eq!(
            signer.p2pqkh_address_private_keys_of_other_sizes[&hash],
            (KeyType::ML_DSA_65_ECDSA_P384, private_key.to_vec())
        );

        let data = b"signable bytes";
        // Held from when it is added, and kept when the keys of a block are committed.
        for commit in [false, true] {
            if commit {
                signer.commit_block_keys();
            }
            assert!(Signer::<PlatformAddress>::can_sign_with(&signer, &address));
            let witness =
                finish_now(signer.sign_create_witness(&address, data)).expect("expected a witness");
            let AddressWitness::P2pqkh {
                key_type,
                public_key,
                signature,
                store_public_key,
            } = witness
            else {
                panic!("expected a P2pqkh witness, got {witness:?}");
            };
            assert_eq!(key_type, KeyType::ML_DSA_65_ECDSA_P384);
            assert!(!store_public_key);
            assert_eq!(public_key.len(), ml_dsa_65_ecdsa_p384::PUBLIC_KEY_SIZE);
            assert_eq!(signature.len(), ml_dsa_65_ecdsa_p384::SIGNATURE_SIZE);
            let public_key =
                AddressPublicKey::new(key_type, public_key).expect("expected a public key");
            assert_eq!(public_key, expected_public_key);
            public_key
                .verify_witness_signature(
                    P2pqkhWitnessForm::CarriesPublicKey,
                    data,
                    signature.as_slice(),
                )
                .expect("expected the witness to verify");
            assert_eq!(
                finish_now(Signer::<PlatformAddress>::sign(&signer, &address, data))
                    .expect("expected a signature"),
                signature
            );
        }
    }

    /// An address the signer holds no key for is refused as one whose key is missing, a
    /// `P2pqkh` address as a `P2pkh` one; key sets are not supported at all.
    #[test]
    fn should_refuse_an_address_it_holds_no_key_for() {
        let mut signer = SimpleSigner::default();
        signer
            .add_random_p2pqkh_address_key(&mut StdRng::seed_from_u64(7))
            .expect("expected an address");
        signer.add_random_address_key(&mut StdRng::seed_from_u64(7));
        let data = b"signable bytes";
        for address in [
            PlatformAddress::P2pkh([3; 20]),
            PlatformAddress::P2pqkh([3; 32]),
        ] {
            assert!(!Signer::<PlatformAddress>::can_sign_with(&signer, &address));
            let refusals = [
                finish_now(Signer::<PlatformAddress>::sign(&signer, &address, data))
                    .expect_err("expected no signature"),
                finish_now(signer.sign_create_witness(&address, data))
                    .expect_err("expected no witness"),
            ];
            let expected = format!("No private key found for address {:?}", address);
            for refusal in refusals {
                assert!(
                    matches!(&refusal, ProtocolError::Generic(message) if *message == expected),
                    "{refusal:?}"
                );
            }
        }
        let key_set = PlatformAddress::P2pqsh([3; 32]);
        assert!(!Signer::<PlatformAddress>::can_sign_with(&signer, &key_set));
        let refusal = finish_now(signer.sign_create_witness(&key_set, data))
            .expect_err("expected no witness");
        assert!(
            refusal
                .to_string()
                .contains("P2PQSH addresses not supported"),
            "{refusal}"
        );
    }
}
