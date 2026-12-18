//! ML-DSA-44 (FIPS 204), the signature scheme of ML_DSA_44 identity keys: the smaller
//! parameter set beside ML-DSA-65 ([`crate::util::ml_dsa_65`]), at security category 2 where
//! that one is at category 3, with a 1,312 byte public key and a 2,420 byte signature against
//! 1,952 and 3,309.
//!
//! A signature is over the message itself with the empty context string, as `ML-DSA.Sign` and
//! `ML-DSA.Verify` define it and as an ML_DSA_65 key signs: the scheme hashes the message
//! together with a hash of the public key, so nothing is hashed beforehand, and a signature by
//! a key of one parameter set is not one by a key of the other. Signing is the deterministic
//! variant, so a private key and a message always give the same signature and signing needs no
//! random source.
//!
//! The private key is the 32 byte seed that `ML-DSA.KeyGen_internal` expands into the key pair,
//! the form FIPS 204 recommends storing. It is the same size as the private key of an ML_DSA_65
//! key. One seed gives a key pair of each parameter set, and the two are unrelated keys.
//!
//! The scheme itself comes from `dashcore-crypto` (`dashcore_crypto::ml_dsa`), the crypto
//! library Dash Core's Rust crates share, so a wallet signs with the code a node verifies with.
//! What is Platform's stays here: the sizes key data must have, the context string an identity
//! key signs under, and the errors a consensus error is built from. Which signatures verify
//! decides consensus from protocol version 16, so the tests below pin keys, signatures and
//! refusals at this level: a release of the library that behaved otherwise fails them.

use crate::ProtocolError;
use dashcore_crypto::ml_dsa::{
    MlDsa44Error as LibraryError, MlDsa44PublicKey, MlDsa44SecretKey, ML_DSA_44_PK_LEN,
    ML_DSA_44_SEED_LEN, ML_DSA_44_SIG_LEN,
};
use thiserror::Error;

/// The size of an encoded ML-DSA-44 public key.
pub const PUBLIC_KEY_SIZE: usize = 1312;

/// The size of an encoded ML-DSA-44 signature.
pub const SIGNATURE_SIZE: usize = 2420;

/// The size of an ML-DSA-44 private key: the seed its key pair is expanded from.
pub const SEED_SIZE: usize = 32;

/// The context string (FIPS 204, `ctx`) an identity key signs and is verified under: the empty
/// one, as for an ML_DSA_65 key.
pub const IDENTITY_KEY_SIGNING_CONTEXT: &[u8] = &[];

// The sizes above are Platform's: key data of any other size is refused before a signature is
// read. They are written out here rather than taken from `dashcore-crypto`, so a release of it
// with other sizes fails to build instead of changing what Platform accepts.
const _: () = assert!(PUBLIC_KEY_SIZE == ML_DSA_44_PK_LEN);
const _: () = assert!(SIGNATURE_SIZE == ML_DSA_44_SIG_LEN);
const _: () = assert!(SEED_SIZE == ML_DSA_44_SEED_LEN);

/// Why an ML-DSA-44 signature was not made or did not verify.
#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum MlDsa44Error {
    /// The public key does not have the size of an encoded key.
    #[error("the public key is {0} bytes, an ML-DSA-44 public key is {PUBLIC_KEY_SIZE} bytes")]
    InvalidPublicKeySize(usize),
    /// The signature does not have the size of an encoded signature.
    #[error("the signature is {0} bytes, an ML-DSA-44 signature is {SIGNATURE_SIZE} bytes")]
    InvalidSignatureSize(usize),
    /// The signature has the right size and is not an encoding `sigDecode` accepts.
    #[error("the signature is not a well formed ML-DSA-44 signature")]
    MalformedSignature,
    /// The signature is well formed and is not one the key made over the message.
    #[error("the ML-DSA-44 signature does not verify")]
    VerifyFailed,
    /// Signing found no signature. The scheme retries until it finds one, so this is not
    /// expected for any message.
    #[error("ML-DSA-44 signing failed")]
    SigningFailed,
}

impl MlDsa44Error {
    /// The error dpp reports for an error of `dashcore-crypto`. Exhaustive, so an error the
    /// library adds does not build until it is mapped here.
    ///
    /// The library refuses a context string over 255 bytes as `InvalidContextLength`:
    /// `refused_context` is what that is reported as, a failure to sign or to verify. The one
    /// context string dpp signs or verifies under is the empty one, so no call reaches it.
    fn from_library(error: LibraryError, refused_context: MlDsa44Error) -> Self {
        match error {
            LibraryError::InvalidPublicKeyLength(size) => MlDsa44Error::InvalidPublicKeySize(size),
            LibraryError::InvalidSignatureLength(size) => MlDsa44Error::InvalidSignatureSize(size),
            LibraryError::InvalidContextLength(_) => refused_context,
            LibraryError::MalformedSignature => MlDsa44Error::MalformedSignature,
            LibraryError::VerificationFailed => MlDsa44Error::VerifyFailed,
            LibraryError::SigningFailed => MlDsa44Error::SigningFailed,
        }
    }
}

/// Reads `private_key` as the seed of an ML_DSA_44 key. The one place that decides what size
/// a private key of the type has, for every caller that is handed one as a slice.
pub fn seed_from_private_key(private_key: &[u8]) -> Result<&[u8; SEED_SIZE], ProtocolError> {
    private_key
        .try_into()
        .map_err(|_| ProtocolError::PrivateKeySizeError {
            got: private_key.len() as u32,
        })
}

/// The key pair a seed expands into.
///
/// Expanding the seed costs about what signing does, so a caller that needs both the public
/// key and a signature expands the pair once and asks it for both. Its private half is wiped
/// when the pair is dropped.
///
/// Stack use, as for the other signature schemes here ([`crate::util::ml_dsa_65`]). Expanding
/// a key and signing with it each take some 200 KiB of stack inside the scheme, and a wasm32
/// module has 1 MiB in all, so what this module adds is kept off the frames above them:
/// - the pair is held on the heap. It is some 40 KiB, and by value it sat in the frame of
///   every `match` over the key types with an arm that makes one, whichever arm ran: signing
///   with any other key type paid for it;
/// - a function that expands a key or runs the scheme is `#[inline(never)]`, so its frame is
///   its own and is given back when it returns.
pub struct KeyPair(Box<MlDsa44SecretKey>);

impl KeyPair {
    /// Expands `seed` into its key pair. Every seed gives one.
    #[inline(never)]
    pub fn from_seed(seed: &[u8; SEED_SIZE]) -> Self {
        KeyPair(Box::new(MlDsa44SecretKey::from_seed(seed)))
    }

    /// The encoded public key.
    #[inline(never)]
    pub fn public_key(&self) -> Vec<u8> {
        self.0.public_key().to_bytes().to_vec()
    }

    /// Signs `data` as an identity key signs: the deterministic variant, under
    /// [`IDENTITY_KEY_SIGNING_CONTEXT`].
    #[inline(never)]
    pub fn sign(&self, data: &[u8]) -> Result<Vec<u8>, MlDsa44Error> {
        self.0
            .sign(data, IDENTITY_KEY_SIGNING_CONTEXT)
            .map(|signature| signature.to_vec())
            .map_err(|error| MlDsa44Error::from_library(error, MlDsa44Error::SigningFailed))
    }
}

/// The encoded public key of the key pair `seed` expands into.
pub fn public_key_from_seed(seed: &[u8; SEED_SIZE]) -> Vec<u8> {
    KeyPair::from_seed(seed).public_key()
}

/// Signs `data` with the key pair `seed` expands into, as an identity key signs: the
/// deterministic variant, under [`IDENTITY_KEY_SIGNING_CONTEXT`]. A caller that also needs
/// the public key makes a [`KeyPair`] and asks it for both.
pub fn sign(data: &[u8], seed: &[u8; SEED_SIZE]) -> Result<Vec<u8>, MlDsa44Error> {
    KeyPair::from_seed(seed).sign(data)
}

/// Verifies that `signature` is a signature over `data` made by the owner of `public_key`, as
/// an identity key signs: under [`IDENTITY_KEY_SIGNING_CONTEXT`]. The sizes of the key and of
/// the signature are checked first, in that order, then that the signature is one `sigDecode`
/// accepts, then the signature itself.
#[inline(never)]
pub fn verify_data_signature(
    data: &[u8],
    signature: &[u8],
    public_key: &[u8],
) -> Result<(), MlDsa44Error> {
    // Both sizes are checked here, before the library reads the key: reading it expands the
    // key's matrix, which bytes of the wrong size must not cost. This is also the order an
    // ML_DSA_65 key reports in, where the library would check the context string before the
    // size of the signature.
    if public_key.len() != PUBLIC_KEY_SIZE {
        return Err(MlDsa44Error::InvalidPublicKeySize(public_key.len()));
    }
    if signature.len() != SIGNATURE_SIZE {
        return Err(MlDsa44Error::InvalidSignatureSize(signature.len()));
    }
    let public_key = MlDsa44PublicKey::from_bytes(public_key)
        .map_err(|error| MlDsa44Error::from_library(error, MlDsa44Error::VerifyFailed))?;
    public_key
        .verify(data, IDENTITY_KEY_SIGNING_CONTEXT, signature)
        .map_err(|error| MlDsa44Error::from_library(error, MlDsa44Error::VerifyFailed))
}

/// Verifies that `signature` is a signature over `data` made by the owner of `public_key`
/// under the context string `context` (FIPS 204, `ctx`). The checks run in the order
/// [`verify_data_signature`] runs them; a context string longer than 255 bytes is not one, and
/// verifying under it fails.
#[inline(never)]
pub fn verify_data_signature_with_context(
    data: &[u8],
    signature: &[u8],
    public_key: &[u8],
    context: &[u8],
) -> Result<(), MlDsa44Error> {
    // Both sizes are checked before the library reads the key, which expands its matrix.
    if public_key.len() != PUBLIC_KEY_SIZE {
        return Err(MlDsa44Error::InvalidPublicKeySize(public_key.len()));
    }
    if signature.len() != SIGNATURE_SIZE {
        return Err(MlDsa44Error::InvalidSignatureSize(signature.len()));
    }
    let public_key = MlDsa44PublicKey::from_bytes(public_key)
        .map_err(|error| MlDsa44Error::from_library(error, MlDsa44Error::VerifyFailed))?;
    public_key
        .verify(data, context, signature)
        .map_err(|error| MlDsa44Error::from_library(error, MlDsa44Error::VerifyFailed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::hash::hash_single;
    use crate::util::ml_dsa_65;

    const SEED: [u8; 32] = [7; 32];

    #[test]
    fn should_read_only_a_32_byte_private_key_as_a_seed() {
        assert_eq!(
            seed_from_private_key(&SEED).expect("expected a seed"),
            &SEED
        );
        for size in [0, 31, 33, 64] {
            assert!(
                matches!(
                    seed_from_private_key(&vec![7; size]),
                    Err(ProtocolError::PrivateKeySizeError { got }) if got as usize == size
                ),
                "{size} bytes"
            );
        }
    }

    #[test]
    fn should_derive_a_public_key_of_the_encoded_size() {
        assert_eq!(public_key_from_seed(&SEED).len(), PUBLIC_KEY_SIZE);
    }

    #[test]
    fn should_verify_a_signature_made_with_the_seed_of_the_key() {
        let public_key = public_key_from_seed(&SEED);
        let signature = sign(b"message", &SEED).expect("expected to sign");
        assert_eq!(signature.len(), SIGNATURE_SIZE);
        assert_eq!(
            verify_data_signature(b"message", &signature, &public_key),
            Ok(())
        );
    }

    #[test]
    fn should_sign_deterministically() {
        assert_eq!(sign(b"message", &SEED), sign(b"message", &SEED));
    }

    /// A key pair expanded once gives the public key and the signatures its seed gives.
    #[test]
    fn should_give_the_public_key_and_the_signature_of_the_seed_from_one_key_pair() {
        let key_pair = KeyPair::from_seed(&SEED);
        assert_eq!(key_pair.public_key(), public_key_from_seed(&SEED));
        let signature = key_pair.sign(b"message").expect("expected to sign");
        assert_eq!(Ok(signature.clone()), sign(b"message", &SEED));
        assert_eq!(
            verify_data_signature(b"message", &signature, &key_pair.public_key()),
            Ok(())
        );
        assert_eq!(
            key_pair.sign(b"another message"),
            sign(b"another message", &SEED)
        );
    }

    #[test]
    fn should_refuse_a_signature_over_another_message() {
        let public_key = public_key_from_seed(&SEED);
        let signature = sign(b"message", &SEED).expect("expected to sign");
        assert_eq!(
            verify_data_signature(b"another message", &signature, &public_key),
            Err(MlDsa44Error::VerifyFailed)
        );
    }

    #[test]
    fn should_refuse_a_signature_made_with_another_key() {
        let public_key = public_key_from_seed(&[8; 32]);
        let signature = sign(b"message", &SEED).expect("expected to sign");
        assert_eq!(
            verify_data_signature(b"message", &signature, &public_key),
            Err(MlDsa44Error::VerifyFailed)
        );
    }

    #[test]
    fn should_refuse_a_public_key_or_a_signature_of_the_wrong_size() {
        let public_key = public_key_from_seed(&SEED);
        let signature = sign(b"message", &SEED).expect("expected to sign");
        assert_eq!(
            verify_data_signature(b"message", &signature, &public_key[1..]),
            Err(MlDsa44Error::InvalidPublicKeySize(PUBLIC_KEY_SIZE - 1))
        );
        assert_eq!(
            verify_data_signature(b"message", &signature[1..], &public_key),
            Err(MlDsa44Error::InvalidSignatureSize(SIGNATURE_SIZE - 1))
        );
        assert_eq!(
            verify_data_signature(b"message", &[], &public_key),
            Err(MlDsa44Error::InvalidSignatureSize(0))
        );
    }

    /// The size of the key is checked before the size of the signature, and both before the
    /// signature is decoded, so a transition that is wrong in several ways is refused for the
    /// first of them.
    #[test]
    fn should_check_the_key_size_then_the_signature_size_then_the_encoding() {
        let public_key = public_key_from_seed(&SEED);
        assert_eq!(
            verify_data_signature(b"message", &[0xff; 10], &public_key[1..]),
            Err(MlDsa44Error::InvalidPublicKeySize(PUBLIC_KEY_SIZE - 1))
        );
        assert_eq!(
            verify_data_signature(b"message", &[0xff; 10], &public_key),
            Err(MlDsa44Error::InvalidSignatureSize(10))
        );
    }

    /// The last bytes of a signature encode which coefficients carry a hint, and only one
    /// encoding of each set of hints is accepted, so a signature cannot be rewritten into a
    /// second form that verifies.
    #[test]
    fn should_refuse_a_signature_whose_hint_is_not_canonically_encoded() {
        let public_key = public_key_from_seed(&SEED);
        let mut signature = sign(b"message", &SEED).expect("expected to sign");
        let last = signature.len() - 1;
        signature[last] = 0xff;
        assert_eq!(
            verify_data_signature(b"message", &signature, &public_key),
            Err(MlDsa44Error::MalformedSignature)
        );
    }

    /// Pins the public key and the signature of a seed to the values OpenSSL 4.1.0 gives for it
    /// (`openssl genpkey -algorithm ML-DSA-44 -pkeyopt hexseed:0707…07`, then
    /// `openssl pkeyutl -sign -rawin -pkeyopt deterministic:1` over `message`), each as its
    /// SHA-256: the vectors of `dashcore-crypto`. A release of it, or of the `ml-dsa` crate under
    /// it, that derived or signed differently would make wallets disagree with each other and
    /// with other implementations of FIPS 204, and one that verified differently would fork the
    /// chain.
    #[test]
    fn should_keep_the_public_key_and_the_signature_openssl_gives_for_a_seed() {
        let public_key = public_key_from_seed(&SEED);
        let signature = sign(b"message", &SEED).expect("expected to sign");
        assert_eq!(
            hex::encode(hash_single(&public_key)),
            "86c769d3b468de487eb9a09f242f7fa0b997a07ef4ded49627e7bf9539f28b62"
        );
        assert_eq!(
            hex::encode(hash_single(&signature)),
            "a2b4a95b05c95221e8981b66d801e65967bc991efeec06268a81e92d644bbd27"
        );
    }

    /// One seed gives an ML-DSA-44 key pair and an ML-DSA-65 key pair, and both key types sign
    /// under the empty context string. They are different keys of different sizes, and neither
    /// signature has the size the other parameter set reads, so a signature made for a key of
    /// one type is not one for a key of the other, whichever key it is handed in with.
    #[test]
    fn should_not_verify_a_signature_of_the_other_parameter_set() {
        let public_key = public_key_from_seed(&SEED);
        let signature = sign(b"message", &SEED).expect("expected to sign");
        let ml_dsa_65_public_key = ml_dsa_65::public_key_from_seed(&SEED);
        let ml_dsa_65_signature = ml_dsa_65::sign(b"message", &SEED).expect("expected to sign");
        assert_ne!(
            public_key[..],
            ml_dsa_65_public_key[..PUBLIC_KEY_SIZE],
            "the two key pairs of a seed share no key bytes"
        );

        assert_eq!(
            verify_data_signature(b"message", &ml_dsa_65_signature, &public_key),
            Err(MlDsa44Error::InvalidSignatureSize(
                ml_dsa_65::SIGNATURE_SIZE
            ))
        );
        assert_eq!(
            verify_data_signature(b"message", &signature, &ml_dsa_65_public_key),
            Err(MlDsa44Error::InvalidPublicKeySize(
                ml_dsa_65::PUBLIC_KEY_SIZE
            ))
        );
        assert_eq!(
            ml_dsa_65::verify_data_signature(b"message", &signature, &ml_dsa_65_public_key),
            Err(ml_dsa_65::MlDsa65Error::InvalidSignatureSize(
                SIGNATURE_SIZE
            ))
        );
        assert_eq!(
            ml_dsa_65::verify_data_signature(b"message", &ml_dsa_65_signature, &public_key),
            Err(ml_dsa_65::MlDsa65Error::InvalidPublicKeySize(
                PUBLIC_KEY_SIZE
            ))
        );
    }

    /// An identity key signs under the empty context string, so a signature made under any
    /// other one, as another use of the scheme would make it, is not an identity key's.
    #[test]
    fn should_not_verify_a_signature_made_under_another_context() {
        let public_key = public_key_from_seed(&SEED);
        let secret_key = MlDsa44SecretKey::from_seed(&SEED);
        for context in [&b"DASH_PLATFORM_ADDRESS"[..], b"ML_DSA_44"] {
            let signature = secret_key
                .sign(b"message", context)
                .expect("expected to sign");
            assert_eq!(
                verify_data_signature(b"message", &signature, &public_key),
                Err(MlDsa44Error::VerifyFailed)
            );
        }
        // The empty context string is the one `sign` signs under.
        assert_eq!(
            secret_key
                .sign(b"message", b"")
                .expect("expected to sign")
                .to_vec(),
            sign(b"message", &SEED).expect("expected to sign")
        );
    }

    /// The signature is `c~` (32 bytes), then `z` (2,304 bytes), then the hints (84 bytes). A
    /// bit changed in `c~` or in `z` leaves bytes that are refused: as a signature that does not
    /// verify, or, where the changed coefficient of `z` leaves its range, as one that is not
    /// well formed.
    #[test]
    fn should_refuse_a_signature_with_a_bit_changed_in_its_commitment_or_its_response() {
        let public_key = public_key_from_seed(&SEED);
        let signature = sign(b"message", &SEED).expect("expected to sign");
        for position in [0, 31, 32, 1_200, 2_335] {
            let mut altered = signature.clone();
            altered[position] ^= 0x01;
            assert!(
                matches!(
                    verify_data_signature(b"message", &altered, &public_key),
                    Err(MlDsa44Error::VerifyFailed | MlDsa44Error::MalformedSignature)
                ),
                "byte {position}"
            );
        }
    }

    /// Every string of 1,312 bytes decodes as a public key, so a key with a bit changed is a
    /// key, and the signature does not verify under it.
    #[test]
    fn should_refuse_a_signature_under_a_public_key_with_a_bit_changed() {
        let signature = sign(b"message", &SEED).expect("expected to sign");
        for position in [0, 31, 32, PUBLIC_KEY_SIZE - 1] {
            let mut altered = public_key_from_seed(&SEED);
            altered[position] ^= 0x01;
            assert_eq!(
                verify_data_signature(b"message", &signature, &altered),
                Err(MlDsa44Error::VerifyFailed),
                "byte {position}"
            );
        }
    }

    /// Verification meets arbitrary bytes from a state transition. Each is answered with an
    /// error and none panics.
    #[test]
    fn should_refuse_arbitrary_keys_and_signatures_without_panicking() {
        use rand::rngs::StdRng;
        use rand::{Rng, SeedableRng};

        let mut rng = StdRng::seed_from_u64(44);
        let public_key = public_key_from_seed(&SEED);
        let signature = sign(b"message", &SEED).expect("expected to sign");
        for _ in 0..16 {
            let mut arbitrary_key = vec![0u8; PUBLIC_KEY_SIZE];
            rng.fill(&mut arbitrary_key[..]);
            let mut arbitrary_signature = vec![0u8; SIGNATURE_SIZE];
            rng.fill(&mut arbitrary_signature[..]);
            assert_eq!(
                verify_data_signature(b"message", &signature, &arbitrary_key),
                Err(MlDsa44Error::VerifyFailed)
            );
            assert!(matches!(
                verify_data_signature(b"message", &arbitrary_signature, &public_key),
                Err(MlDsa44Error::MalformedSignature | MlDsa44Error::VerifyFailed)
            ));
        }
        for filled in [0x00, 0xff] {
            assert!(
                matches!(
                    verify_data_signature(b"message", &[filled; SIGNATURE_SIZE], &public_key),
                    Err(MlDsa44Error::MalformedSignature | MlDsa44Error::VerifyFailed)
                ),
                "a signature of {filled:#04x} bytes"
            );
        }
    }

    /// Each error of the library becomes the dpp error a consensus error is built from.
    #[test]
    fn should_read_each_library_error_as_the_error_dpp_reports() {
        for (error, expected) in [
            (
                LibraryError::InvalidPublicKeyLength(5),
                MlDsa44Error::InvalidPublicKeySize(5),
            ),
            (
                LibraryError::InvalidSignatureLength(6),
                MlDsa44Error::InvalidSignatureSize(6),
            ),
            (
                LibraryError::MalformedSignature,
                MlDsa44Error::MalformedSignature,
            ),
            (LibraryError::VerificationFailed, MlDsa44Error::VerifyFailed),
            (LibraryError::SigningFailed, MlDsa44Error::SigningFailed),
        ] {
            assert_eq!(
                MlDsa44Error::from_library(error, MlDsa44Error::VerifyFailed),
                expected
            );
        }
        for refused_context in [MlDsa44Error::SigningFailed, MlDsa44Error::VerifyFailed] {
            assert_eq!(
                MlDsa44Error::from_library(
                    LibraryError::InvalidContextLength(256),
                    refused_context
                ),
                refused_context
            );
        }
    }
}
