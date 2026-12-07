//! The public key of a `P2pqkh` platform address, and the signatures that spend from one.
//!
//! A `P2pqkh` address is the tagged hash, as BIP-340 defines one, of the number of a key type
//! and a public key of that type, under the tag `DASH_PLATFORM_P2PQKH`:
//! `SHA-256(SHA-256(tag) || SHA-256(tag) || key type || public key)`. The key type is inside
//! the hash, so one address type covers every signature scheme an address may use, and the 32
//! byte hash gives 128 bits against a quantum preimage search and against collisions.
//!
//! The tag keeps the hash apart from every other hash of the same key: the data of an
//! `ML_DSA_65_HASH256` identity key is the plain SHA-256 of an ML-DSA-65 public key, and an
//! address is never equal to one. The hash comes from `dashcore-crypto`
//! (`dashcore_crypto::platform_address::P2pqkhHash`), the crypto library Dash Core's Rust
//! crates share, so a wallet or a signer computes the address with the code a node checks it
//! with. Which address a key has decides consensus from protocol version 16, so the tests below
//! pin it at this level: a release of the library that hashed otherwise fails them.
//!
//! A witness signs the signable bytes of its transition as they are, with nothing hashed
//! beforehand, under a context string (FIPS 204 and FIPS 205, `ctx`) that names the form of the
//! witness ([`P2pqkhWitnessForm`]). An identity key of the same key pair signs under the empty
//! context string, or under the one of `ML_DSA_65_HASH256`, so a signature made for an identity
//! does not verify as a witness and a witness does not verify as one. The witnesses of a
//! transition are not part of its signable bytes, so the context string is also what binds the
//! form: a witness cannot be rewritten into another form, and the request to store the key
//! cannot be added to a witness or taken off it, by anyone but the holder of the private key.
//!
//! An address may also use an `ML_DSA_65_ECDSA_P384` key, the composite of an ML-DSA-65 key and
//! an ECDSA P-384 key ([`crate::util::ml_dsa_65_ecdsa_p384`]): one key of 2,001 bytes and one
//! signature of 3,405, which verifies only if both halves do. It is a key type like the others
//! here: it is hashed to its address, stored and left out of a witness the same way. Its
//! context string sits inside the message both halves sign, so it binds the ML-DSA-65 half and
//! the P-384 half alike. Its private key is 80 bytes, the ML-DSA-65 seed and then the P-384
//! scalar, where the other key types have 32.

use crate::address_funds::witness_verification_operations::sha256_blocks;
use crate::address_funds::PlatformAddress;
use crate::identity::KeyType;
use crate::util::{ml_dsa_65, ml_dsa_65_ecdsa_p384, slh_dsa_sha2_128s};
use crate::ProtocolError;
use dashcore_crypto::platform_address::{
    P2pqkhHash, PLATFORM_KEY_TYPE_ML_DSA_65, PLATFORM_KEY_TYPE_SLH_DSA_SHA2_128S,
};
use platform_value::BinaryData;

/// The size of the hash of a `P2pqkh` address.
pub const P2PQKH_HASH_SIZE: usize = 32;

// The library hashes a key type as its number. These are Platform's numbers, so a release of
// the library that numbered the types otherwise fails to build instead of changing addresses.
const _: () = assert!(KeyType::ML_DSA_65 as u8 == PLATFORM_KEY_TYPE_ML_DSA_65);
const _: () = assert!(KeyType::SLH_DSA_SHA2_128S as u8 == PLATFORM_KEY_TYPE_SLH_DSA_SHA2_128S);
// `ML_DSA_65_ECDSA_P384` has no number in the library at the revision Platform pins. Until it
// does, the address of such a key is held by the vector the tests below pin.

/// The form of a witness that spends from a `P2pqkh` address: how it hands in the public key.
/// Each form signs under a context string of its own, so a signature made for one form
/// verifies for no other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum P2pqkhWitnessForm {
    /// The witness carries the public key, and the key is not stored.
    CarriesPublicKey,
    /// The witness carries the public key and asks that it be stored for the address.
    CarriesPublicKeyToStore,
    /// The witness leaves the public key out: it is the one stored for the address.
    UsesStoredPublicKey,
}

impl P2pqkhWitnessForm {
    /// The context string a witness of this form is signed and verified under.
    pub const fn signing_context(&self) -> &'static [u8] {
        match self {
            P2pqkhWitnessForm::CarriesPublicKey => b"DASH_PLATFORM_ADDRESS",
            P2pqkhWitnessForm::CarriesPublicKeyToStore => b"DASH_PLATFORM_ADDRESS_STORE_KEY",
            P2pqkhWitnessForm::UsesStoredPublicKey => b"DASH_PLATFORM_ADDRESS_STORED_KEY",
        }
    }
}

/// The sizes of an encoded public key and of an encoded signature of `key_type`, when a
/// `P2pqkh` address may use the key type: the signature schemes that are post-quantum, and the
/// composite of one of them with ECDSA P-384, which holds while either half holds. `None` for
/// every other key type. A key encapsulation key signs nothing, a classical key by itself is
/// what the address type exists to replace, and a hash of a key is not a key.
///
/// The one place that says which key types an address may use. The match is exhaustive on
/// purpose: a key type added later does not compile until it says whether an address may use
/// it.
const fn scheme_sizes(key_type: KeyType) -> Option<(usize, usize)> {
    match key_type {
        KeyType::ML_DSA_65 => Some((ml_dsa_65::PUBLIC_KEY_SIZE, ml_dsa_65::SIGNATURE_SIZE)),
        KeyType::SLH_DSA_SHA2_128S => Some((
            slh_dsa_sha2_128s::PUBLIC_KEY_SIZE,
            slh_dsa_sha2_128s::SIGNATURE_SIZE,
        )),
        KeyType::ML_DSA_65_ECDSA_P384 => Some((
            ml_dsa_65_ecdsa_p384::PUBLIC_KEY_SIZE,
            ml_dsa_65_ecdsa_p384::SIGNATURE_SIZE,
        )),
        KeyType::ECDSA_SECP256K1
        | KeyType::BLS12_381
        | KeyType::ECDSA_HASH160
        | KeyType::BIP13_SCRIPT_HASH
        | KeyType::EDDSA_25519_HASH160
        | KeyType::ML_KEM_768
        | KeyType::ML_KEM_1024
        | KeyType::ML_DSA_65_HASH256
        | KeyType::ECDSA_P384 => None,
    }
}

fn key_type_not_allowed(key_type: KeyType) -> ProtocolError {
    ProtocolError::AddressWitnessError(format!(
        "a P2PQKH address does not take a key of type {key_type}: it takes an ML_DSA_65, an SLH_DSA_SHA2_128S or an ML_DSA_65_ECDSA_P384 key"
    ))
}

/// The key pair of the 80 byte `private_key` of an `ML_DSA_65_ECDSA_P384` key, for an address
/// and for a key of a set alike.
///
/// # Errors
/// `PrivateKeySizeError` when the private key is not 80 bytes, as a private key of the wrong
/// size is refused for the other key types, and `AddressWitnessError` when its last 48 bytes
/// are not a P-384 scalar.
pub(crate) fn ml_dsa_65_ecdsa_p384_key_pair(
    private_key: &[u8],
) -> Result<ml_dsa_65_ecdsa_p384::KeyPair, ProtocolError> {
    let private_key = ml_dsa_65_ecdsa_p384::private_key_from_slice(private_key).map_err(|_| {
        ProtocolError::PrivateKeySizeError {
            got: private_key.len() as u32,
        }
    })?;
    ml_dsa_65_ecdsa_p384::KeyPair::from_private_key(private_key)
        .map_err(|e| ProtocolError::AddressWitnessError(e.to_string()))
}

/// The public key of a `P2pqkh` platform address: the key type and the encoded public key the
/// address is the hash of. Holding one means the key type is one an address may use and the
/// key has the size of an encoded key of that type.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AddressPublicKey {
    key_type: KeyType,
    data: BinaryData,
}

impl AddressPublicKey {
    /// The size of the largest encoded public key an address may use: that of an
    /// `ML_DSA_65_ECDSA_P384` key, 2,001 bytes. What Drive estimates a stored key at before it
    /// knows which key is stored.
    pub const LARGEST_PUBLIC_KEY_SIZE: usize = ml_dsa_65_ecdsa_p384::PUBLIC_KEY_SIZE;

    /// Whether a `P2pqkh` address may use a key of `key_type`: `ML_DSA_65`,
    /// `SLH_DSA_SHA2_128S` and `ML_DSA_65_ECDSA_P384`.
    pub const fn is_allowed_key_type(key_type: KeyType) -> bool {
        scheme_sizes(key_type).is_some()
    }

    /// The size of a witness signature made with a key of `key_type`, when an address may use
    /// the key type.
    pub const fn signature_size(key_type: KeyType) -> Option<usize> {
        match scheme_sizes(key_type) {
            Some((_, signature_size)) => Some(signature_size),
            None => None,
        }
    }

    /// The public key `data` of `key_type`.
    ///
    /// # Errors
    /// `AddressWitnessError` when an address may not use the key type, or when `data` does not
    /// have the size of an encoded public key of the type.
    pub fn new(key_type: KeyType, data: impl Into<BinaryData>) -> Result<Self, ProtocolError> {
        let data = data.into();
        let (public_key_size, _) =
            scheme_sizes(key_type).ok_or_else(|| key_type_not_allowed(key_type))?;
        if data.len() != public_key_size {
            return Err(ProtocolError::AddressWitnessError(format!(
                "the public key is {} bytes, a {key_type} public key is {public_key_size} bytes",
                data.len()
            )));
        }
        Ok(Self { key_type, data })
    }

    /// The public key of the key pair `private_key` generates for `key_type`. The private key
    /// is 32 bytes, or for an `ML_DSA_65_ECDSA_P384` key 80: the ML-DSA-65 seed, then the P-384
    /// scalar.
    ///
    /// # Errors
    /// `AddressWitnessError` when an address may not use the key type or the P-384 scalar of an
    /// `ML_DSA_65_ECDSA_P384` private key is not one of the curve, and `PrivateKeySizeError`
    /// when the private key does not have the size of one of the key type.
    pub fn from_private_key(key_type: KeyType, private_key: &[u8]) -> Result<Self, ProtocolError> {
        let data = match key_type {
            KeyType::ML_DSA_65 => {
                ml_dsa_65::public_key_from_seed(ml_dsa_65::seed_from_private_key(private_key)?)
            }
            KeyType::SLH_DSA_SHA2_128S => slh_dsa_sha2_128s::public_key_from_seed(
                slh_dsa_sha2_128s::seed_from_private_key(private_key)?,
            ),
            KeyType::ML_DSA_65_ECDSA_P384 => {
                ml_dsa_65_ecdsa_p384_key_pair(private_key)?.public_key()
            }
            KeyType::ECDSA_SECP256K1
            | KeyType::BLS12_381
            | KeyType::ECDSA_HASH160
            | KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ML_KEM_768
            | KeyType::ML_KEM_1024
            | KeyType::ML_DSA_65_HASH256
            | KeyType::ECDSA_P384 => return Err(key_type_not_allowed(key_type)),
        };
        Ok(Self {
            key_type,
            data: data.into(),
        })
    }

    /// The key type.
    pub fn key_type(&self) -> KeyType {
        self.key_type
    }

    /// The encoded public key.
    pub fn data(&self) -> &BinaryData {
        &self.data
    }

    /// The key type and the encoded public key, taken out of the key without a copy.
    pub fn into_parts(self) -> (KeyType, BinaryData) {
        (self.key_type, self.data)
    }

    /// The number of bytes a node hashes to check this key against its address: the key type
    /// and the key. The block of the tag in front of them is a constant and is not hashed
    /// again.
    pub fn hashed_size(&self) -> usize {
        1 + self.data.len()
    }

    /// The number of SHA-256 blocks a node processes to hash this key to its address: the
    /// [`Self::hashed_size`] bytes, one byte of padding and the eight bytes of the length, in
    /// blocks of 64 bytes. The one count both the witness check and Drive's store charge by.
    pub fn hash_blocks(&self) -> u16 {
        sha256_blocks(self.hashed_size())
    }

    /// The hash of the address of this key: the tagged hash, under `DASH_PLATFORM_P2PQKH`, of
    /// the number of the key type as one byte followed by the encoded public key.
    pub fn hash(&self) -> [u8; P2PQKH_HASH_SIZE] {
        P2pqkhHash::from_public_key(self.key_type as u8, self.data.as_slice()).to_byte_array()
    }

    /// The `P2pqkh` address of this key.
    pub fn address(&self) -> PlatformAddress {
        PlatformAddress::P2pqkh(self.hash())
    }

    /// Verifies that `signature` is the signature of a witness of `form` over `data`, made by
    /// the owner of this key.
    ///
    /// # Errors
    /// `AddressWitnessError` when the signature does not have the size of one of the key type,
    /// is not well formed, or does not verify under the context string of `form`.
    pub fn verify_witness_signature(
        &self,
        form: P2pqkhWitnessForm,
        data: &[u8],
        signature: &[u8],
    ) -> Result<(), ProtocolError> {
        let context = form.signing_context();
        match self.key_type {
            KeyType::ML_DSA_65 => ml_dsa_65::verify_data_signature_with_context(
                data,
                signature,
                self.data.as_slice(),
                context,
            )
            .map_err(|e| ProtocolError::AddressWitnessError(e.to_string())),
            KeyType::SLH_DSA_SHA2_128S => slh_dsa_sha2_128s::verify_data_signature_with_context(
                data,
                signature,
                self.data.as_slice(),
                context,
            )
            .map_err(|e| ProtocolError::AddressWitnessError(e.to_string())),
            // The context string is inside the message both halves sign, so it binds both.
            KeyType::ML_DSA_65_ECDSA_P384 => {
                ml_dsa_65_ecdsa_p384::verify_data_signature_under_context(
                    data,
                    signature,
                    self.data.as_slice(),
                    context,
                )
                .map_err(|e| ProtocolError::AddressWitnessError(e.to_string()))
            }
            KeyType::ECDSA_SECP256K1
            | KeyType::BLS12_381
            | KeyType::ECDSA_HASH160
            | KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ML_KEM_768
            | KeyType::ML_KEM_1024
            | KeyType::ML_DSA_65_HASH256
            | KeyType::ECDSA_P384 => Err(key_type_not_allowed(self.key_type)),
        }
    }

    /// Signs `data` as a witness of `form`, with the key pair `private_key` generates for
    /// `key_type` ([`Self::from_private_key`] says what size it has). Signing is
    /// deterministic: the same key, form and data always give the same signature.
    ///
    /// # Errors
    /// `AddressWitnessError` when an address may not use the key type or signing fails, and
    /// `PrivateKeySizeError` when the private key does not have the size of one of the key
    /// type.
    pub fn sign_witness(
        key_type: KeyType,
        private_key: &[u8],
        form: P2pqkhWitnessForm,
        data: &[u8],
    ) -> Result<Vec<u8>, ProtocolError> {
        let context = form.signing_context();
        match key_type {
            KeyType::ML_DSA_65 => ml_dsa_65::sign_with_context(
                data,
                ml_dsa_65::seed_from_private_key(private_key)?,
                context,
            )
            .map_err(|e| ProtocolError::AddressWitnessError(e.to_string())),
            KeyType::SLH_DSA_SHA2_128S => slh_dsa_sha2_128s::sign_with_context(
                data,
                slh_dsa_sha2_128s::seed_from_private_key(private_key)?,
                context,
            )
            .map_err(|e| ProtocolError::AddressWitnessError(e.to_string())),
            KeyType::ML_DSA_65_ECDSA_P384 => ml_dsa_65_ecdsa_p384_key_pair(private_key)?
                .sign_under_context(data, context)
                .map_err(|e| ProtocolError::AddressWitnessError(e.to_string())),
            KeyType::ECDSA_SECP256K1
            | KeyType::BLS12_381
            | KeyType::ECDSA_HASH160
            | KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ML_KEM_768
            | KeyType::ML_KEM_1024
            | KeyType::ML_DSA_65_HASH256
            | KeyType::ECDSA_P384 => Err(key_type_not_allowed(key_type)),
        }
    }

    /// The bytes stored for the address: the number of the key type as one byte, followed by
    /// the encoded public key.
    pub fn to_storage_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(1 + self.data.len());
        bytes.push(self.key_type as u8);
        bytes.extend_from_slice(self.data.as_slice());
        bytes
    }

    /// Reads the bytes [`Self::to_storage_bytes`] gives.
    ///
    /// # Errors
    /// `DecodingError` when the bytes are empty or start with a number that is not a key type,
    /// and `AddressWitnessError` as [`Self::new`] gives it.
    pub fn from_storage_bytes(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let Some((key_type, data)) = bytes.split_first() else {
            return Err(ProtocolError::DecodingError(
                "a stored address public key is empty".to_string(),
            ));
        };
        let key_type = KeyType::try_from(*key_type).map_err(|_| {
            ProtocolError::DecodingError(format!(
                "a stored address public key starts with {key_type}, which is not a key type"
            ))
        })?;
        Self::new(key_type, data.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::ecdsa_p384;
    use crate::util::hash::hash_single;

    const SEED: [u8; 32] = [7; 32];
    const SLH_DSA_ADDRESS_HASH: &str =
        "9177e23c0f743bcd37c0890ff506d49e90387931801752ba4d694fdfcfa9c704";
    const ML_DSA_65_ADDRESS_HASH: &str =
        "242a6c460cd1e07c347582b1882defe9dbaed9ab0497e546dd9fd19799f16eb6";
    const ML_DSA_65_ECDSA_P384_ADDRESS_HASH: &str =
        "b7298b2f8aa2cbd5dfe9df2d2be4499cc6a1b319c9961b9060da714393744f7e";

    /// The private key of an ML_DSA_65_ECDSA_P384 key: the seed `07…07`, then the scalar
    /// `07…07`.
    const COMPOSITE_PRIVATE_KEY: [u8; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE] =
        [7; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE];

    fn composite_public_key() -> AddressPublicKey {
        AddressPublicKey::from_private_key(KeyType::ML_DSA_65_ECDSA_P384, &COMPOSITE_PRIVATE_KEY)
            .expect("expected a public key")
    }

    #[test]
    fn should_give_up_the_key_type_and_key_it_holds() {
        for key_type in [KeyType::ML_DSA_65, KeyType::SLH_DSA_SHA2_128S] {
            let public_key =
                AddressPublicKey::from_private_key(key_type, &SEED).expect("expected a public key");
            let data = public_key.data().clone();
            assert_eq!(public_key.into_parts(), (key_type, data), "{key_type}");
        }
    }

    const FORMS: [P2pqkhWitnessForm; 3] = [
        P2pqkhWitnessForm::CarriesPublicKey,
        P2pqkhWitnessForm::CarriesPublicKeyToStore,
        P2pqkhWitnessForm::UsesStoredPublicKey,
    ];

    #[test]
    fn should_allow_only_the_post_quantum_signature_schemes() {
        use strum::IntoEnumIterator;
        let allowed: Vec<KeyType> = KeyType::iter()
            .filter(|key_type| AddressPublicKey::is_allowed_key_type(*key_type))
            .collect();
        assert_eq!(
            allowed,
            [
                KeyType::ML_DSA_65,
                KeyType::SLH_DSA_SHA2_128S,
                KeyType::ML_DSA_65_ECDSA_P384
            ]
        );
        for key_type in KeyType::iter() {
            let from_private_key = AddressPublicKey::from_private_key(key_type, &SEED);
            let signed = AddressPublicKey::sign_witness(
                key_type,
                &SEED,
                P2pqkhWitnessForm::CarriesPublicKey,
                b"message",
            );
            if key_type == KeyType::ML_DSA_65 {
                assert!(from_private_key.is_ok());
                assert!(signed.is_ok());
            } else if key_type == KeyType::ML_DSA_65_ECDSA_P384 {
                // Allowed, with a private key of 80 bytes: one of 32 is of the wrong size.
                assert!(matches!(
                    from_private_key,
                    Err(ProtocolError::PrivateKeySizeError { got: 32 })
                ));
                assert!(matches!(
                    signed,
                    Err(ProtocolError::PrivateKeySizeError { got: 32 })
                ));
            } else if key_type != KeyType::SLH_DSA_SHA2_128S {
                // SLH-DSA key generation is slow; it is covered below.
                assert!(
                    matches!(from_private_key, Err(ProtocolError::AddressWitnessError(_))),
                    "{key_type}"
                );
                assert!(
                    matches!(signed, Err(ProtocolError::AddressWitnessError(_))),
                    "{key_type}"
                );
                assert!(AddressPublicKey::new(key_type, vec![0; 33]).is_err());
                assert_eq!(AddressPublicKey::signature_size(key_type), None);
            }
        }
        assert_eq!(
            AddressPublicKey::signature_size(KeyType::ML_DSA_65),
            Some(3309)
        );
        assert_eq!(
            AddressPublicKey::signature_size(KeyType::SLH_DSA_SHA2_128S),
            Some(7856)
        );
        assert_eq!(
            AddressPublicKey::signature_size(KeyType::ML_DSA_65_ECDSA_P384),
            Some(3405)
        );
    }

    /// A P-384 key by itself is a classical key: an address takes it only as the second half
    /// of the composite.
    #[test]
    fn should_not_take_an_ecdsa_p384_key_by_itself() {
        assert!(!AddressPublicKey::is_allowed_key_type(KeyType::ECDSA_P384));
        assert!(matches!(
            AddressPublicKey::new(KeyType::ECDSA_P384, vec![2; 49]),
            Err(ProtocolError::AddressWitnessError(_))
        ));
        assert!(matches!(
            AddressPublicKey::from_private_key(KeyType::ECDSA_P384, &[7; 48]),
            Err(ProtocolError::AddressWitnessError(_))
        ));
    }

    /// Drive estimates a stored key at the size of the largest key an address may use, so the
    /// constant it reads is the largest of the key types allowed.
    #[test]
    fn should_name_the_size_of_the_largest_public_key_an_address_may_use() {
        use strum::IntoEnumIterator;
        let largest = KeyType::iter()
            .filter_map(scheme_sizes)
            .map(|(public_key_size, _)| public_key_size)
            .max()
            .expect("expected an allowed key type");
        assert_eq!(AddressPublicKey::LARGEST_PUBLIC_KEY_SIZE, largest);
        assert_eq!(AddressPublicKey::LARGEST_PUBLIC_KEY_SIZE, 2001);
    }

    /// The bytes of a BIP-340 tagged hash of `message` under `tag`, written out:
    /// `SHA-256(SHA-256(tag) || SHA-256(tag) || message)`.
    fn tagged_hash(tag: &[u8], message: &[u8]) -> [u8; 32] {
        let tag_hash = hash_single(tag);
        let mut preimage = tag_hash.to_vec();
        preimage.extend_from_slice(&tag_hash);
        preimage.extend_from_slice(message);
        hash_single(&preimage)
    }

    #[test]
    fn should_hash_the_key_type_and_the_key_under_the_tag() {
        let public_key = AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &SEED)
            .expect("expected a public key");
        let mut message = vec![5];
        message.extend_from_slice(public_key.data().as_slice());
        assert_eq!(public_key.hashed_size(), message.len());
        assert_eq!(public_key.hashed_size(), 1 + 1952);
        assert_eq!(
            public_key.hash(),
            tagged_hash(b"DASH_PLATFORM_P2PQKH", &message)
        );
        let preimage = message;
        assert_eq!(
            public_key.address(),
            PlatformAddress::P2pqkh(tagged_hash(b"DASH_PLATFORM_P2PQKH", &preimage))
        );
        // Not the plain hash of the same bytes, with the tag in front of them or without.
        assert_ne!(public_key.hash(), hash_single(&preimage));
        let mut prefixed = b"DASH_PLATFORM_P2PQKH".to_vec();
        prefixed.extend_from_slice(&preimage);
        assert_ne!(public_key.hash(), hash_single(&prefixed));
        // Not the data of an ML_DSA_65_HASH256 identity key of the same key pair.
        assert_ne!(
            public_key.hash(),
            ml_dsa_65::public_key_hash_from_seed(&SEED)
        );
    }

    /// The key type is inside the hash: the same bytes as a key of another type are another
    /// address.
    #[test]
    fn should_give_the_same_key_bytes_another_address_under_another_key_type() {
        let slh_dsa = AddressPublicKey::new(KeyType::SLH_DSA_SHA2_128S, vec![9; 32])
            .expect("expected a public key");
        let mut message = vec![8];
        message.extend_from_slice(&[9; 32]);
        assert_eq!(
            slh_dsa.hash(),
            tagged_hash(b"DASH_PLATFORM_P2PQKH", &message)
        );
        message[0] = 5;
        assert_ne!(
            slh_dsa.hash(),
            tagged_hash(b"DASH_PLATFORM_P2PQKH", &message)
        );
    }

    /// The address of a composite key is the tagged hash of its key type, 11, and its 2,001
    /// bytes: the ML-DSA-65 key, then the compressed P-384 point. It is not the address of its
    /// ML-DSA-65 half alone.
    #[test]
    fn should_hash_a_composite_key_whole_under_its_own_key_type() {
        let public_key = composite_public_key();
        assert_eq!(public_key.key_type(), KeyType::ML_DSA_65_ECDSA_P384);
        assert_eq!(public_key.data().len(), 2001);
        assert_eq!(public_key.hashed_size(), 1 + 2001);
        // 2,002 bytes and 9 of padding: 32 blocks, one more than an ML-DSA-65 key.
        assert_eq!(public_key.hash_blocks(), 32);
        let mut message = vec![11];
        message.extend_from_slice(public_key.data().as_slice());
        assert_eq!(
            public_key.hash(),
            tagged_hash(b"DASH_PLATFORM_P2PQKH", &message)
        );
        assert_eq!(
            public_key.address(),
            PlatformAddress::P2pqkh(public_key.hash())
        );

        let ml_dsa_65_half = AddressPublicKey::new(
            KeyType::ML_DSA_65,
            public_key.data().as_slice()[..1952].to_vec(),
        )
        .expect("expected a public key");
        assert_eq!(
            ml_dsa_65_half,
            AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &SEED)
                .expect("expected a public key")
        );
        assert_ne!(public_key.hash(), ml_dsa_65_half.hash());
    }

    /// Pins the address of a key, so that the construction cannot change unnoticed and other
    /// implementations have a vector to match: the SLH-DSA-SHA2-128s key of 32 bytes `0x09`,
    /// the ML-DSA-65 key of the seed of 32 bytes `0x07`, and the ML-DSA-65 + ECDSA P-384 key of
    /// the private key of 80 bytes `0x07`.
    #[test]
    fn should_keep_the_address_of_a_key() {
        let slh_dsa = AddressPublicKey::new(KeyType::SLH_DSA_SHA2_128S, vec![9; 32])
            .expect("expected a public key");
        assert_eq!(hex::encode(slh_dsa.hash()), SLH_DSA_ADDRESS_HASH);
        let ml_dsa_65 = AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &SEED)
            .expect("expected a public key");
        assert_eq!(hex::encode(ml_dsa_65.hash()), ML_DSA_65_ADDRESS_HASH);
        assert_eq!(
            hex::encode(composite_public_key().hash()),
            ML_DSA_65_ECDSA_P384_ADDRESS_HASH
        );
    }

    #[test]
    fn should_refuse_a_public_key_of_the_wrong_size() {
        for (key_type, size) in [
            (KeyType::ML_DSA_65, 1952),
            (KeyType::SLH_DSA_SHA2_128S, 32),
            (KeyType::ML_DSA_65_ECDSA_P384, 2001),
        ] {
            assert!(AddressPublicKey::new(key_type, vec![1; size]).is_ok());
            for wrong in [0, size - 1, size + 1] {
                assert!(
                    matches!(
                        AddressPublicKey::new(key_type, vec![1; wrong]),
                        Err(ProtocolError::AddressWitnessError(_))
                    ),
                    "{key_type} {wrong}"
                );
            }
        }
    }

    #[test]
    fn should_verify_a_witness_signature_only_in_the_form_it_was_made_for() {
        let keys: [(KeyType, &[u8]); 2] = [
            (KeyType::ML_DSA_65, &SEED),
            (KeyType::ML_DSA_65_ECDSA_P384, &COMPOSITE_PRIVATE_KEY),
        ];
        for (key_type, private_key) in keys {
            let public_key = AddressPublicKey::from_private_key(key_type, private_key)
                .expect("expected a public key");
            for form in FORMS {
                let signature =
                    AddressPublicKey::sign_witness(key_type, private_key, form, b"message")
                        .expect("expected to sign");
                assert_eq!(
                    Some(signature.len()),
                    AddressPublicKey::signature_size(key_type)
                );
                for verified_as in FORMS {
                    let result =
                        public_key.verify_witness_signature(verified_as, b"message", &signature);
                    assert_eq!(
                        result.is_ok(),
                        form == verified_as,
                        "{key_type} {form:?} {verified_as:?}"
                    );
                }
                assert!(public_key
                    .verify_witness_signature(form, b"another message", &signature)
                    .is_err());
            }
        }
    }

    /// A composite witness verifies only if both halves do. The signature is the ML-DSA-65
    /// signature followed by the P-384 one, each over the same message, which holds the
    /// context string of the form: a witness with either half taken from a witness of another
    /// form, or altered, is refused, so neither half can be replayed across forms by itself.
    #[test]
    fn should_refuse_a_composite_witness_unless_both_halves_verify_in_its_form() {
        let public_key = composite_public_key();
        let sign = |form| {
            AddressPublicKey::sign_witness(
                KeyType::ML_DSA_65_ECDSA_P384,
                &COMPOSITE_PRIVATE_KEY,
                form,
                b"message",
            )
            .expect("expected to sign")
        };
        let form = P2pqkhWitnessForm::CarriesPublicKey;
        let other_form = P2pqkhWitnessForm::CarriesPublicKeyToStore;
        let signature = sign(form);
        let of_other_form = sign(other_form);
        assert!(public_key
            .verify_witness_signature(form, b"message", &signature)
            .is_ok());

        let ml_dsa_65_size = ml_dsa_65::SIGNATURE_SIZE;
        let mut with_other_ml_dsa_65_half = signature.clone();
        with_other_ml_dsa_65_half[..ml_dsa_65_size]
            .copy_from_slice(&of_other_form[..ml_dsa_65_size]);
        let mut with_other_p384_half = signature.clone();
        with_other_p384_half[ml_dsa_65_size..].copy_from_slice(&of_other_form[ml_dsa_65_size..]);
        let mut with_altered_ml_dsa_65_half = signature.clone();
        with_altered_ml_dsa_65_half[100] ^= 0x01;
        let mut with_altered_p384_half = signature.clone();
        with_altered_p384_half[ml_dsa_65_size + 10] ^= 0x01;
        for (refused, name) in [
            (
                &with_other_ml_dsa_65_half,
                "the ML-DSA-65 half of another form",
            ),
            (&with_other_p384_half, "the P-384 half of another form"),
            (&with_altered_ml_dsa_65_half, "an altered ML-DSA-65 half"),
            (&with_altered_p384_half, "an altered P-384 half"),
        ] {
            for verified_as in [form, other_form] {
                assert!(
                    matches!(
                        public_key.verify_witness_signature(verified_as, b"message", refused),
                        Err(ProtocolError::AddressWitnessError(_))
                    ),
                    "{name}, verified as {verified_as:?}"
                );
            }
        }

        // The ML-DSA-65 half is not a witness of the ML_DSA_65 address of the same seed, nor is
        // a witness of that address the ML-DSA-65 half of a composite one.
        let ml_dsa_65_key = AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &SEED)
            .expect("expected a public key");
        assert!(ml_dsa_65_key
            .verify_witness_signature(form, b"message", &signature[..ml_dsa_65_size])
            .is_err());
        let ml_dsa_65_witness =
            AddressPublicKey::sign_witness(KeyType::ML_DSA_65, &SEED, form, b"message")
                .expect("expected to sign");
        let mut with_an_ml_dsa_65_witness = signature.clone();
        with_an_ml_dsa_65_witness[..ml_dsa_65_size].copy_from_slice(&ml_dsa_65_witness);
        assert!(public_key
            .verify_witness_signature(form, b"message", &with_an_ml_dsa_65_witness)
            .is_err());
    }

    /// One composite key pair can be an identity key and the key of an address. An identity
    /// key signs under the empty context string, so its signature is not a witness, and a
    /// witness is not the signature of an identity key.
    #[test]
    fn should_not_verify_a_composite_identity_signature_as_a_witness_or_a_witness_as_one() {
        let public_key = composite_public_key();
        let identity_signature = ml_dsa_65_ecdsa_p384::sign(b"message", &COMPOSITE_PRIVATE_KEY)
            .expect("expected to sign");
        for form in FORMS {
            assert!(public_key
                .verify_witness_signature(form, b"message", &identity_signature)
                .is_err());
            let witness_signature = AddressPublicKey::sign_witness(
                KeyType::ML_DSA_65_ECDSA_P384,
                &COMPOSITE_PRIVATE_KEY,
                form,
                b"message",
            )
            .expect("expected to sign");
            assert!(ml_dsa_65_ecdsa_p384::verify_data_signature(
                b"message",
                &witness_signature,
                public_key.data().as_slice()
            )
            .is_err());
        }
    }

    /// The private key of a composite key is 80 bytes, the seed and then the scalar, and the
    /// scalar is one of the curve. Its key pair is the two key pairs of its halves.
    #[test]
    fn should_take_an_80_byte_private_key_for_a_composite_key() {
        let form = P2pqkhWitnessForm::CarriesPublicKey;
        for size in [0, 31, 32, 48, 79, 81] {
            let private_key = vec![7; size];
            let got = size as u32;
            assert!(
                matches!(
                    AddressPublicKey::from_private_key(KeyType::ML_DSA_65_ECDSA_P384, &private_key),
                    Err(ProtocolError::PrivateKeySizeError { got: refused }) if refused == got
                ),
                "{size} bytes"
            );
            assert!(
                matches!(
                    AddressPublicKey::sign_witness(
                        KeyType::ML_DSA_65_ECDSA_P384,
                        &private_key,
                        form,
                        b"message"
                    ),
                    Err(ProtocolError::PrivateKeySizeError { got: refused }) if refused == got
                ),
                "{size} bytes"
            );
        }
        // And the other key types do not take 80 bytes.
        assert!(matches!(
            AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &COMPOSITE_PRIVATE_KEY),
            Err(ProtocolError::PrivateKeySizeError { got: 80 })
        ));

        // A scalar of zero is no P-384 private key.
        let mut with_no_scalar = COMPOSITE_PRIVATE_KEY;
        with_no_scalar[32..].fill(0);
        assert!(matches!(
            AddressPublicKey::from_private_key(KeyType::ML_DSA_65_ECDSA_P384, &with_no_scalar),
            Err(ProtocolError::AddressWitnessError(_))
        ));
        assert!(matches!(
            AddressPublicKey::sign_witness(
                KeyType::ML_DSA_65_ECDSA_P384,
                &with_no_scalar,
                form,
                b"message"
            ),
            Err(ProtocolError::AddressWitnessError(_))
        ));

        let public_key = composite_public_key();
        assert_eq!(
            public_key.data().as_slice()[..1952],
            ml_dsa_65::public_key_from_seed(&SEED)[..]
        );
        assert_eq!(
            public_key.data().as_slice()[1952..],
            ecdsa_p384::public_key_from_private_key(&[7; 48]).expect("expected a P-384 key")[..]
        );
    }

    /// A composite key whose last 49 bytes are no compressed point of the curve has an address
    /// like any 2,001 bytes do, and no signature verifies with it.
    #[test]
    fn should_verify_nothing_with_a_composite_key_whose_p384_half_is_no_point() {
        let form = P2pqkhWitnessForm::CarriesPublicKey;
        let signature = AddressPublicKey::sign_witness(
            KeyType::ML_DSA_65_ECDSA_P384,
            &COMPOSITE_PRIVATE_KEY,
            form,
            b"message",
        )
        .expect("expected to sign");
        let mut data = composite_public_key().data().to_vec();
        // An uncompressed point is announced, in a key that holds a compressed one.
        data[1952] = 0x04;
        let public_key = AddressPublicKey::new(KeyType::ML_DSA_65_ECDSA_P384, data)
            .expect("expected 2,001 bytes to be taken");
        assert!(matches!(
            public_key.verify_witness_signature(form, b"message", &signature),
            Err(ProtocolError::AddressWitnessError(_))
        ));
    }

    /// One key pair can be an identity key and the key of an address. The signature an
    /// identity key makes, under the empty context string or under the one of the hashed key
    /// type, is not a witness, and a witness is not the signature of an identity key.
    #[test]
    fn should_not_verify_an_identity_signature_as_a_witness_or_a_witness_as_one() {
        let public_key = AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &SEED)
            .expect("expected a public key");
        let identity_signature = ml_dsa_65::sign(b"message", &SEED).expect("expected to sign");
        let hashed_key_signature =
            ml_dsa_65::sign_with_public_key(b"message", &SEED).expect("expected to sign");
        for form in FORMS {
            assert!(public_key
                .verify_witness_signature(form, b"message", &identity_signature)
                .is_err());
            assert!(public_key
                .verify_witness_signature(
                    form,
                    b"message",
                    &hashed_key_signature[ml_dsa_65::PUBLIC_KEY_SIZE..]
                )
                .is_err());
            let witness_signature =
                AddressPublicKey::sign_witness(KeyType::ML_DSA_65, &SEED, form, b"message")
                    .expect("expected to sign");
            assert!(ml_dsa_65::verify_data_signature(
                b"message",
                &witness_signature,
                public_key.data().as_slice()
            )
            .is_err());
            let mut with_public_key = public_key.data().to_vec();
            with_public_key.extend_from_slice(&witness_signature);
            assert!(ml_dsa_65::verify_data_signature_with_public_key(
                b"message",
                &with_public_key,
                &ml_dsa_65::public_key_hash_from_seed(&SEED)
            )
            .is_err());
        }
    }

    #[test]
    fn should_sign_and_verify_with_an_slh_dsa_key() {
        let public_key = AddressPublicKey::from_private_key(KeyType::SLH_DSA_SHA2_128S, &SEED)
            .expect("expected a public key");
        assert_eq!(public_key.data().len(), 32);
        let form = P2pqkhWitnessForm::CarriesPublicKey;
        let signature =
            AddressPublicKey::sign_witness(KeyType::SLH_DSA_SHA2_128S, &SEED, form, b"message")
                .expect("expected to sign");
        assert_eq!(signature.len(), 7856);
        assert!(public_key
            .verify_witness_signature(form, b"message", &signature)
            .is_ok());
        assert!(public_key
            .verify_witness_signature(
                P2pqkhWitnessForm::CarriesPublicKeyToStore,
                b"message",
                &signature
            )
            .is_err());
        let identity_signature =
            slh_dsa_sha2_128s::sign(b"message", &SEED).expect("expected to sign");
        assert!(public_key
            .verify_witness_signature(form, b"message", &identity_signature)
            .is_err());
    }

    #[test]
    fn should_refuse_a_signature_of_the_wrong_size_or_of_another_scheme() {
        let public_key = AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &SEED)
            .expect("expected a public key");
        let form = P2pqkhWitnessForm::CarriesPublicKey;
        for size in [0, 65, 3308, 3310, 3405, 7856] {
            assert!(
                matches!(
                    public_key.verify_witness_signature(form, b"message", &vec![1; size]),
                    Err(ProtocolError::AddressWitnessError(_))
                ),
                "{size}"
            );
        }
        // A composite key takes a signature of 3,405 bytes: not an ML-DSA-65 signature alone,
        // nor a P-384 one alone.
        let composite = composite_public_key();
        for size in [0, 96, 3309, 3404, 3406, 7856] {
            assert!(
                matches!(
                    composite.verify_witness_signature(form, b"message", &vec![1; size]),
                    Err(ProtocolError::AddressWitnessError(_))
                ),
                "{size}"
            );
        }
        assert!(matches!(
            AddressPublicKey::sign_witness(KeyType::ML_DSA_65, &[7; 31], form, b"message"),
            Err(ProtocolError::PrivateKeySizeError { got: 31 })
        ));
    }

    #[test]
    fn should_store_the_key_type_in_front_of_the_key_and_read_it_back() {
        let public_key = AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &SEED)
            .expect("expected a public key");
        let stored = public_key.to_storage_bytes();
        assert_eq!(stored.len(), 1953);
        assert_eq!(stored[0], 5);
        assert_eq!(&stored[1..], public_key.data().as_slice());
        assert_eq!(
            AddressPublicKey::from_storage_bytes(&stored).expect("expected to read the key"),
            public_key
        );
        assert!(matches!(
            AddressPublicKey::from_storage_bytes(&[]),
            Err(ProtocolError::DecodingError(_))
        ));
        assert!(matches!(
            AddressPublicKey::from_storage_bytes(&[200, 1, 2]),
            Err(ProtocolError::DecodingError(_))
        ));
        // A key type an address may not use, and a key of the wrong size.
        assert!(AddressPublicKey::from_storage_bytes(&[0; 34]).is_err());
        assert!(AddressPublicKey::from_storage_bytes(&stored[..1952]).is_err());

        // A composite key: its key type, 11, and its 2,001 bytes.
        let composite = composite_public_key();
        let stored = composite.to_storage_bytes();
        assert_eq!(stored.len(), 2002);
        assert_eq!(stored[0], 11);
        assert_eq!(
            AddressPublicKey::from_storage_bytes(&stored).expect("expected to read the key"),
            composite
        );
        // Not under the key type of its first half, nor the reverse.
        let mut as_ml_dsa_65 = stored.clone();
        as_ml_dsa_65[0] = 5;
        assert!(AddressPublicKey::from_storage_bytes(&as_ml_dsa_65).is_err());
    }
}
