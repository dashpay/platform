//! ML-DSA-65 (FIPS 204), the signature scheme of ML_DSA_65 identity keys.
//!
//! A signature is over the message itself with the empty context string, as `ML-DSA.Sign` and
//! `ML-DSA.Verify` define it: the scheme hashes the message together with a hash of the public
//! key, so nothing is hashed beforehand. Signing is the deterministic variant, so a private key
//! and a message always give the same signature and signing needs no random source.
//!
//! The private key is the 32 byte seed that `ML-DSA.KeyGen_internal` expands into the key pair,
//! the form FIPS 204 recommends storing. It is the same size as the private key of every other
//! key type.
//!
//! An ML_DSA_65_HASH256 identity key stores the SHA-256 of the public key in place of the key.
//! A signature cannot give the public key back, as an ECDSA signature does, so a signature by
//! such a key carries it: the encoded public key followed by the signature. Verifying one hashes
//! the key it carries, compares the hash with the stored one, and then verifies the signature
//! with the same scheme an ML_DSA_65 key uses.
//!
//! That signature is made under a context string of its own, [`PUBLIC_KEY_HASH_SIGNING_CONTEXT`],
//! where an ML_DSA_65 key signs under the empty one. One identity may hold a key pair in both
//! forms, and a transition does not sign the id of the key that signed it, so without the
//! context a signature made for one form could be handed in under the other, with that key's
//! purpose, security level, budget and expiry. With it, a signature verifies for the form it
//! was made for and for no other.
//!
//! The scheme itself comes from `dashcore-crypto` (`dashcore_crypto::ml_dsa`), the crypto
//! library Dash Core's Rust crates share, so a wallet signs with the code a node verifies with.
//! What is Platform's stays here: the sizes key data must have, the hashed key form and its
//! context string, and the errors a consensus error is built from. Which signatures verify
//! decides consensus from protocol version 16, so the tests below pin keys, signatures and
//! refusals at this level: a release of the library that behaved otherwise fails them.

use crate::util::hash::hash_single;
use crate::ProtocolError;
use dashcore_crypto::ml_dsa::{
    MlDsa65Error as LibraryError, MlDsa65PublicKey, MlDsa65SecretKey, ML_DSA_65_PK_LEN,
    ML_DSA_65_SEED_LEN, ML_DSA_65_SIG_LEN,
};
use thiserror::Error;

/// The size of an encoded ML-DSA-65 public key.
pub const PUBLIC_KEY_SIZE: usize = 1952;

/// The size of an encoded ML-DSA-65 signature.
pub const SIGNATURE_SIZE: usize = 3309;

/// The size of the hash of a public key: the data of an ML_DSA_65_HASH256 identity key.
pub const PUBLIC_KEY_HASH_SIZE: usize = 32;

/// The size of a signature that carries its public key, the form an ML_DSA_65_HASH256 identity
/// key signs in: the encoded public key followed by the encoded signature.
pub const SIGNATURE_WITH_PUBLIC_KEY_SIZE: usize = PUBLIC_KEY_SIZE + SIGNATURE_SIZE;

/// The context string (FIPS 204, `ctx`) a signature by an ML_DSA_65_HASH256 key is made and
/// verified under: the name of the key type. A signature by an ML_DSA_65 key is made under the
/// empty context string, so neither verifies as the other.
pub const PUBLIC_KEY_HASH_SIGNING_CONTEXT: &[u8] = b"ML_DSA_65_HASH256";

/// The size of an ML-DSA-65 private key: the seed its key pair is expanded from.
pub const SEED_SIZE: usize = 32;

// The sizes above are Platform's: key data of any other size is refused before a signature is
// read. They are written out here rather than taken from `dashcore-crypto`, so a release of it
// with other sizes fails to build instead of changing what Platform accepts.
const _: () = assert!(PUBLIC_KEY_SIZE == ML_DSA_65_PK_LEN);
const _: () = assert!(SIGNATURE_SIZE == ML_DSA_65_SIG_LEN);
const _: () = assert!(SEED_SIZE == ML_DSA_65_SEED_LEN);

/// Why an ML-DSA-65 signature was not made or did not verify.
#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum MlDsa65Error {
    /// The public key does not have the size of an encoded key.
    #[error("the public key is {0} bytes, an ML-DSA-65 public key is {PUBLIC_KEY_SIZE} bytes")]
    InvalidPublicKeySize(usize),
    /// The signature does not have the size of an encoded signature.
    #[error("the signature is {0} bytes, an ML-DSA-65 signature is {SIGNATURE_SIZE} bytes")]
    InvalidSignatureSize(usize),
    /// The signature has the right size and is not an encoding `sigDecode` accepts.
    #[error("the signature is not a well formed ML-DSA-65 signature")]
    MalformedSignature,
    /// The signature is well formed and is not one the key made over the message.
    #[error("the ML-DSA-65 signature does not verify")]
    VerifyFailed,
    /// Signing found no signature. The scheme retries until it finds one, so this is not
    /// expected for any message.
    #[error("ML-DSA-65 signing failed")]
    SigningFailed,
    /// The hash a signature is checked against does not have the size of a public key hash.
    #[error(
        "the public key hash is {0} bytes, the hash of an ML-DSA-65 public key is {PUBLIC_KEY_HASH_SIZE} bytes"
    )]
    InvalidPublicKeyHashSize(usize),
    /// The signature does not have the size of an encoded public key followed by an encoded
    /// signature.
    #[error(
        "the signature is {0} bytes, an ML-DSA-65 public key followed by its signature is {SIGNATURE_WITH_PUBLIC_KEY_SIZE} bytes"
    )]
    InvalidSignatureWithPublicKeySize(usize),
    /// The public key the signature carries is not the one the hash was taken of.
    #[error("the public key the signature carries does not have the hash of the key")]
    PublicKeyHashMismatch,
}

impl MlDsa65Error {
    /// The error dpp reports for an error of `dashcore-crypto`, so a consensus error built from
    /// one has the text it had before the scheme moved there.
    ///
    /// The library refuses a context string over 255 bytes as `InvalidContextLength`, where
    /// the scheme dpp called before reported it as a failure to sign or to verify:
    /// `refused_context` is that failure. Every context string dpp signs or verifies under is
    /// a constant far shorter than 255 bytes, so no transition reaches it.
    pub(crate) fn from_library(error: LibraryError, refused_context: MlDsa65Error) -> Self {
        match error {
            LibraryError::InvalidPublicKeyLength(size) => MlDsa65Error::InvalidPublicKeySize(size),
            LibraryError::InvalidSignatureLength(size) => MlDsa65Error::InvalidSignatureSize(size),
            LibraryError::InvalidContextLength(_) => refused_context,
            LibraryError::MalformedSignature => MlDsa65Error::MalformedSignature,
            LibraryError::VerificationFailed => MlDsa65Error::VerifyFailed,
            LibraryError::SigningFailed => MlDsa65Error::SigningFailed,
        }
    }
}

/// Reads `private_key` as the seed of an ML_DSA_65 key. The one place that decides what size
/// a private key of the type has, for every caller that is handed one as a slice.
pub fn seed_from_private_key(private_key: &[u8]) -> Result<&[u8; SEED_SIZE], ProtocolError> {
    private_key
        .try_into()
        .map_err(|_| ProtocolError::PrivateKeySizeError {
            got: private_key.len() as u32,
        })
}

// Stack use. Expanding a key and signing with it each take several hundred KiB of stack inside
// the scheme, and a wasm32 module has 1 MiB in all, so what this module adds is kept off the
// frames above them:
// - a function that expands a key or runs the scheme is `#[inline(never)]`, so its frame is its
//   own and is given back when it returns. Inlined into a caller that derives a public key and
//   then signs, the two frames were laid side by side and their sizes added up;
// - an expanded key is held on the heap, so a caller that keeps one while it signs, or a `match`
//   with an arm that makes one, does not carry its tens of KiB in its own frame.

/// The key pair `seed` expands into, on the heap: it is some 60 KiB, which a caller that goes on
/// to sign with it would otherwise hold in its frame beneath the signing.
#[inline(never)]
fn expand_seed(seed: &[u8; SEED_SIZE]) -> Box<MlDsa65SecretKey> {
    Box::new(MlDsa65SecretKey::from_seed(seed))
}

/// The encoded public key of `secret_key`.
#[inline(never)]
fn encode_public_key(secret_key: &MlDsa65SecretKey) -> Vec<u8> {
    secret_key.public_key().to_bytes().to_vec()
}

/// The encoded public key of the key pair `seed` expands into.
#[inline(never)]
pub fn public_key_from_seed(seed: &[u8; SEED_SIZE]) -> Vec<u8> {
    encode_public_key(&expand_seed(seed))
}

/// Signs `data` under `context` with `secret_key`: the deterministic variant.
#[inline(never)]
fn sign_under_context(
    secret_key: &MlDsa65SecretKey,
    data: &[u8],
    context: &[u8],
) -> Result<Vec<u8>, MlDsa65Error> {
    secret_key
        .sign(data, context)
        .map(|signature| signature.to_vec())
        .map_err(|error| MlDsa65Error::from_library(error, MlDsa65Error::SigningFailed))
}

/// Signs `data` with the key pair `seed` expands into.
pub fn sign(data: &[u8], seed: &[u8; SEED_SIZE]) -> Result<Vec<u8>, MlDsa65Error> {
    sign_under_context(&expand_seed(seed), data, &[])
}

/// Verifies that `signature` is a signature over `data` made by the owner of `public_key` under
/// `context`. The sizes of the key and of the signature are checked first, in that order, then
/// that the signature is one `sigDecode` accepts, then the signature itself.
#[inline(never)]
fn verify_under_context(
    data: &[u8],
    signature: &[u8],
    public_key: &[u8],
    context: &[u8],
) -> Result<(), MlDsa65Error> {
    // Both sizes are checked here, before the library reads the key: reading it expands the
    // key's matrix, which bytes of the wrong size must not cost. This is also the order dpp has
    // always reported in, where the library would check the context string before the size of
    // the signature.
    if public_key.len() != PUBLIC_KEY_SIZE {
        return Err(MlDsa65Error::InvalidPublicKeySize(public_key.len()));
    }
    if signature.len() != SIGNATURE_SIZE {
        return Err(MlDsa65Error::InvalidSignatureSize(signature.len()));
    }
    let public_key = MlDsa65PublicKey::from_bytes(public_key)
        .map_err(|error| MlDsa65Error::from_library(error, MlDsa65Error::VerifyFailed))?;
    public_key
        .verify(data, context, signature)
        .map_err(|error| MlDsa65Error::from_library(error, MlDsa65Error::VerifyFailed))
}

/// Verifies that `signature` is a signature over `data` made by the owner of `public_key`.
pub fn verify_data_signature(
    data: &[u8],
    signature: &[u8],
    public_key: &[u8],
) -> Result<(), MlDsa65Error> {
    verify_under_context(data, signature, public_key, &[])
}

/// Signs `data` with the key pair `seed` expands into, under the context string `context`
/// (FIPS 204, `ctx`): the deterministic variant, as [`sign`] is. A signature made under one
/// context string verifies under no other, the empty one of [`sign`] included, so a caller
/// that signs for a purpose of its own names it here. A context string longer than 255 bytes
/// is not one, and signing with it fails.
pub fn sign_with_context(
    data: &[u8],
    seed: &[u8; SEED_SIZE],
    context: &[u8],
) -> Result<Vec<u8>, MlDsa65Error> {
    sign_under_context(&expand_seed(seed), data, context)
}

/// Verifies that `signature` is a signature over `data` made by the owner of `public_key`
/// under the context string `context`.
pub fn verify_data_signature_with_context(
    data: &[u8],
    signature: &[u8],
    public_key: &[u8],
    context: &[u8],
) -> Result<(), MlDsa65Error> {
    verify_under_context(data, signature, public_key, context)
}

/// The hash an ML_DSA_65_HASH256 identity key stores for `public_key`, the 1,952 bytes of an
/// encoded public key: its SHA-256. Bytes of any other size are not an encoded public key (a
/// key still in a DER or PEM wrapper, or a truncated one), and their digest would register as
/// a key nobody can sign for, so they are refused here.
///
/// The hash takes no domain tag. What it is a hash of is settled by where it is stored, the
/// data of a key of that type, and a signature only verifies against it with a 1,952 byte
/// preimage that is also the key the signature was made with, so there is no second reading of
/// the 32 bytes for a tag to rule out. Left plain, it is the digest any SHA-256 tool gives for
/// the encoded key, which a wallet, a hardware signer and Dash Core can compute without knowing
/// a Platform constant.
pub fn public_key_hash(public_key: &[u8]) -> Result<[u8; PUBLIC_KEY_HASH_SIZE], MlDsa65Error> {
    if public_key.len() != PUBLIC_KEY_SIZE {
        return Err(MlDsa65Error::InvalidPublicKeySize(public_key.len()));
    }
    Ok(hash_single(public_key))
}

/// The hash of the public key of the key pair `seed` expands into.
pub fn public_key_hash_from_seed(seed: &[u8; SEED_SIZE]) -> [u8; PUBLIC_KEY_HASH_SIZE] {
    hash_single(public_key_from_seed(seed))
}

/// Signs `data` with the key pair `seed` expands into, under
/// [`PUBLIC_KEY_HASH_SIGNING_CONTEXT`], and puts the public key in front of the signature: the
/// form an ML_DSA_65_HASH256 key signs in.
pub fn sign_with_public_key(data: &[u8], seed: &[u8; SEED_SIZE]) -> Result<Vec<u8>, MlDsa65Error> {
    let secret_key = expand_seed(seed);
    let signature = sign_under_context(&secret_key, data, PUBLIC_KEY_HASH_SIGNING_CONTEXT)?;
    let mut signature_with_public_key = Vec::with_capacity(SIGNATURE_WITH_PUBLIC_KEY_SIZE);
    signature_with_public_key.extend_from_slice(&encode_public_key(&secret_key));
    signature_with_public_key.extend_from_slice(signature.as_slice());
    Ok(signature_with_public_key)
}

/// Verifies that `signature_with_public_key` is a public key whose hash is
/// `expected_public_key_hash`, followed by a signature over `data` made by the owner of that key
/// under [`PUBLIC_KEY_HASH_SIGNING_CONTEXT`].
///
/// The sizes are checked first and the hash before the signature, so bytes of the wrong size
/// cost nothing and a key that is not the hashed one costs one SHA-256.
pub fn verify_data_signature_with_public_key(
    data: &[u8],
    signature_with_public_key: &[u8],
    expected_public_key_hash: &[u8],
) -> Result<(), MlDsa65Error> {
    if expected_public_key_hash.len() != PUBLIC_KEY_HASH_SIZE {
        return Err(MlDsa65Error::InvalidPublicKeyHashSize(
            expected_public_key_hash.len(),
        ));
    }
    if signature_with_public_key.len() != SIGNATURE_WITH_PUBLIC_KEY_SIZE {
        return Err(MlDsa65Error::InvalidSignatureWithPublicKeySize(
            signature_with_public_key.len(),
        ));
    }
    let Some((public_key, signature)) = signature_with_public_key.split_at_checked(PUBLIC_KEY_SIZE)
    else {
        return Err(MlDsa65Error::InvalidSignatureWithPublicKeySize(
            signature_with_public_key.len(),
        ));
    };
    if hash_single(public_key).as_slice() != expected_public_key_hash {
        return Err(MlDsa65Error::PublicKeyHashMismatch);
    }
    verify_under_context(data, signature, public_key, PUBLIC_KEY_HASH_SIGNING_CONTEXT)
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn should_refuse_a_signature_over_another_message() {
        let public_key = public_key_from_seed(&SEED);
        let signature = sign(b"message", &SEED).expect("expected to sign");
        assert_eq!(
            verify_data_signature(b"another message", &signature, &public_key),
            Err(MlDsa65Error::VerifyFailed)
        );
    }

    #[test]
    fn should_refuse_a_signature_made_with_another_key() {
        let public_key = public_key_from_seed(&[8; 32]);
        let signature = sign(b"message", &SEED).expect("expected to sign");
        assert_eq!(
            verify_data_signature(b"message", &signature, &public_key),
            Err(MlDsa65Error::VerifyFailed)
        );
    }

    #[test]
    fn should_refuse_a_public_key_or_a_signature_of_the_wrong_size() {
        let public_key = public_key_from_seed(&SEED);
        let signature = sign(b"message", &SEED).expect("expected to sign");
        assert_eq!(
            verify_data_signature(b"message", &signature, &public_key[1..]),
            Err(MlDsa65Error::InvalidPublicKeySize(PUBLIC_KEY_SIZE - 1))
        );
        assert_eq!(
            verify_data_signature(b"message", &signature[1..], &public_key),
            Err(MlDsa65Error::InvalidSignatureSize(SIGNATURE_SIZE - 1))
        );
        assert_eq!(
            verify_data_signature(b"message", &[], &public_key),
            Err(MlDsa65Error::InvalidSignatureSize(0))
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
            Err(MlDsa65Error::MalformedSignature)
        );
    }

    /// Pins the key pair and the signature of a seed to the values OpenSSL 4.1.0 gives for it
    /// (`openssl genpkey -algorithm ML-DSA-65 -pkeyopt hexseed:0707…07`, then
    /// `openssl pkeyutl -sign -rawin -pkeyopt deterministic:1` over `message`), each as its
    /// double SHA-256. A release of `dashcore-crypto`, or of the `ml-dsa` crate under it, that
    /// derived or signed differently would make wallets disagree with each other and with other
    /// implementations of FIPS 204, and one that verified differently would fork the chain.
    #[test]
    fn should_keep_the_public_key_and_the_signature_openssl_gives_for_a_seed() {
        use crate::util::hash::hash_double;

        let public_key = public_key_from_seed(&SEED);
        let signature = sign(b"message", &SEED).expect("expected to sign");
        assert_eq!(
            hex::encode(hash_double(&public_key)),
            "8e1d00af5f3afd10b9c2d2c2574b9a997f1b8284fc5645a1962a80ce7b36cdb8"
        );
        assert_eq!(
            hex::encode(hash_double(&signature)),
            "0c5d1550c4d72e91f7d23c7b6b2770a8c5796725b83b157b2fd79e58c54d9870"
        );
    }

    /// A signature made under a context string verifies under that one alone: not under the
    /// empty one an ML_DSA_65 identity key signs under, not under the one of the hashed key
    /// type, and the signatures of those do not verify under it.
    #[test]
    fn should_verify_a_signature_only_under_the_context_it_was_made_under() {
        let context = b"a context of its own";
        let public_key = public_key_from_seed(&SEED);
        let signature = sign_with_context(b"message", &SEED, context).expect("expected to sign");
        assert_eq!(signature.len(), SIGNATURE_SIZE);
        assert_eq!(
            verify_data_signature_with_context(b"message", &signature, &public_key, context),
            Ok(())
        );
        assert_eq!(
            sign_with_context(b"message", &SEED, context),
            Ok(signature.clone())
        );
        for other in [
            &b""[..],
            PUBLIC_KEY_HASH_SIGNING_CONTEXT,
            b"another context",
        ] {
            assert_eq!(
                verify_data_signature_with_context(b"message", &signature, &public_key, other),
                Err(MlDsa65Error::VerifyFailed)
            );
        }
        assert_eq!(
            verify_data_signature(b"message", &signature, &public_key),
            Err(MlDsa65Error::VerifyFailed)
        );
        let under_the_empty_context = sign(b"message", &SEED).expect("expected to sign");
        assert_eq!(
            verify_data_signature_with_context(
                b"message",
                &under_the_empty_context,
                &public_key,
                context
            ),
            Err(MlDsa65Error::VerifyFailed)
        );
        // The empty context string is the one `sign` signs under.
        assert_eq!(
            sign_with_context(b"message", &SEED, b""),
            Ok(under_the_empty_context)
        );
        assert_eq!(
            sign_with_context(b"message", &SEED, &[0; 256]),
            Err(MlDsa65Error::SigningFailed)
        );
    }

    #[test]
    fn should_hash_a_public_key_to_32_bytes_and_the_same_key_to_the_same_hash() {
        let public_key = public_key_from_seed(&SEED);
        let hash = public_key_hash(&public_key).expect("expected the hash of a 1,952 byte key");
        assert_eq!(hash.len(), PUBLIC_KEY_HASH_SIZE);
        assert_eq!(public_key_hash_from_seed(&SEED), hash);
        assert_ne!(
            public_key_hash_from_seed(&SEED),
            public_key_hash_from_seed(&[8; 32])
        );
    }

    /// Bytes that are not the 1,952 of an encoded public key have no hash to register: a key
    /// in a wrapper, a truncated key and a seed are refused, where their digest would be a key
    /// nobody can sign for.
    #[test]
    fn should_not_hash_bytes_that_are_not_an_encoded_public_key() {
        let public_key = public_key_from_seed(&SEED);
        let mut wrapped = vec![0x30, 0x82, 0x07, 0xb2];
        wrapped.extend_from_slice(&public_key);
        for bytes in [&[][..], &SEED[..], &public_key[1..], &wrapped[..]] {
            assert_eq!(
                public_key_hash(bytes),
                Err(MlDsa65Error::InvalidPublicKeySize(bytes.len())),
                "{} bytes",
                bytes.len()
            );
        }
    }

    /// A signature by a hashed key is the public key followed by a signature of the size the
    /// same seed makes for an ML_DSA_65 key, and not that signature: it is made under the
    /// context string of the hashed key type.
    #[test]
    fn should_sign_with_the_public_key_in_front_of_the_signature() {
        let signature_with_public_key =
            sign_with_public_key(b"message", &SEED).expect("expected to sign");
        assert_eq!(
            signature_with_public_key.len(),
            SIGNATURE_WITH_PUBLIC_KEY_SIZE
        );
        assert_eq!(SIGNATURE_WITH_PUBLIC_KEY_SIZE, 5261);
        assert_eq!(
            signature_with_public_key[..PUBLIC_KEY_SIZE],
            public_key_from_seed(&SEED)
        );
        assert_eq!(
            signature_with_public_key[PUBLIC_KEY_SIZE..].len(),
            SIGNATURE_SIZE
        );
        assert_ne!(
            signature_with_public_key[PUBLIC_KEY_SIZE..],
            sign(b"message", &SEED).expect("expected to sign")
        );
    }

    /// One key pair can be an ML_DSA_65 key and an ML_DSA_65_HASH256 key of the same identity,
    /// and a transition does not sign which of its keys signed it. A signature made for one
    /// form must therefore not verify for the other: not the full key's signature behind the
    /// public key, and not the hashed key's signature with the public key taken off.
    #[test]
    fn should_not_verify_a_signature_made_for_one_form_of_a_key_as_the_other() {
        let public_key = public_key_from_seed(&SEED);
        let hash = public_key_hash_from_seed(&SEED);
        let for_the_full_key = sign(b"message", &SEED).expect("expected to sign");
        let for_the_hashed_key = sign_with_public_key(b"message", &SEED).expect("expected to sign");

        let mut full_key_signature_behind_the_key = public_key.clone();
        full_key_signature_behind_the_key.extend_from_slice(&for_the_full_key);
        assert_eq!(
            verify_data_signature_with_public_key(
                b"message",
                &full_key_signature_behind_the_key,
                &hash
            ),
            Err(MlDsa65Error::VerifyFailed)
        );
        assert_eq!(
            verify_data_signature(
                b"message",
                &for_the_hashed_key[PUBLIC_KEY_SIZE..],
                &public_key
            ),
            Err(MlDsa65Error::VerifyFailed)
        );

        // Each verifies for the form it was made for.
        assert_eq!(
            verify_data_signature(b"message", &for_the_full_key, &public_key),
            Ok(())
        );
        assert_eq!(
            verify_data_signature_with_public_key(b"message", &for_the_hashed_key, &hash),
            Ok(())
        );
    }

    #[test]
    fn should_verify_a_signature_carrying_the_public_key_against_the_hash_of_the_key() {
        let signature_with_public_key =
            sign_with_public_key(b"message", &SEED).expect("expected to sign");
        assert_eq!(
            verify_data_signature_with_public_key(
                b"message",
                &signature_with_public_key,
                &public_key_hash_from_seed(&SEED)
            ),
            Ok(())
        );
    }

    /// Another key pair signs the message and carries its own key: the signature verifies under
    /// the key it carries, and is refused because that key is not the hashed one.
    #[test]
    fn should_refuse_a_signature_carrying_a_public_key_with_another_hash() {
        let by_another_key = sign_with_public_key(b"message", &[8; 32]).expect("expected to sign");
        assert_eq!(
            verify_data_signature_with_public_key(
                b"message",
                &by_another_key,
                &public_key_hash_from_seed(&SEED)
            ),
            Err(MlDsa65Error::PublicKeyHashMismatch)
        );

        // The hashed key in front of another key's signature: the hash matches and the
        // signature does not verify.
        let mut spliced = public_key_from_seed(&SEED);
        spliced.extend_from_slice(&by_another_key[PUBLIC_KEY_SIZE..]);
        assert_eq!(
            verify_data_signature_with_public_key(
                b"message",
                &spliced,
                &public_key_hash_from_seed(&SEED)
            ),
            Err(MlDsa65Error::VerifyFailed)
        );
    }

    #[test]
    fn should_refuse_a_signature_carrying_the_public_key_over_another_message() {
        let signature_with_public_key =
            sign_with_public_key(b"message", &SEED).expect("expected to sign");
        assert_eq!(
            verify_data_signature_with_public_key(
                b"another message",
                &signature_with_public_key,
                &public_key_hash_from_seed(&SEED)
            ),
            Err(MlDsa65Error::VerifyFailed)
        );
    }

    /// Every size but the one of a key followed by a signature is refused before anything is
    /// hashed: the signature alone, as an ML_DSA_65 key makes it, the key alone, one byte less
    /// and one byte more, and bytes far past the size.
    #[test]
    fn should_refuse_a_signature_carrying_the_public_key_of_any_other_size() {
        let signature_with_public_key =
            sign_with_public_key(b"message", &SEED).expect("expected to sign");
        let hash = public_key_hash_from_seed(&SEED);
        let mut one_byte_more = signature_with_public_key.clone();
        one_byte_more.push(0);
        let far_too_long = vec![0u8; 20_480];
        for bytes in [
            &[][..],
            &signature_with_public_key[PUBLIC_KEY_SIZE..],
            &signature_with_public_key[..PUBLIC_KEY_SIZE],
            &signature_with_public_key[1..],
            &one_byte_more[..],
            &far_too_long[..],
        ] {
            assert_eq!(
                verify_data_signature_with_public_key(b"message", bytes, &hash),
                Err(MlDsa65Error::InvalidSignatureWithPublicKeySize(bytes.len())),
                "{} bytes",
                bytes.len()
            );
        }
    }

    #[test]
    fn should_refuse_a_public_key_hash_of_the_wrong_size() {
        let signature_with_public_key =
            sign_with_public_key(b"message", &SEED).expect("expected to sign");
        let hash = public_key_hash_from_seed(&SEED);
        for size in [0, 20, 31] {
            assert_eq!(
                verify_data_signature_with_public_key(
                    b"message",
                    &signature_with_public_key,
                    &hash[..size]
                ),
                Err(MlDsa65Error::InvalidPublicKeyHashSize(size)),
                "{size} bytes"
            );
        }
    }

    /// A signature whose hint is not canonically encoded is refused behind a key as it is
    /// alone, so the 5,261 bytes cannot be rewritten into a second form that verifies either.
    #[test]
    fn should_refuse_a_signature_carrying_the_public_key_that_is_not_well_formed() {
        let mut signature_with_public_key =
            sign_with_public_key(b"message", &SEED).expect("expected to sign");
        let last = signature_with_public_key.len() - 1;
        signature_with_public_key[last] = 0xff;
        assert_eq!(
            verify_data_signature_with_public_key(
                b"message",
                &signature_with_public_key,
                &public_key_hash_from_seed(&SEED)
            ),
            Err(MlDsa65Error::MalformedSignature)
        );
    }

    /// Pins the hash of the public key of a seed to the SHA-256 OpenSSL 4.1.0 gives for it
    /// (`openssl genpkey -algorithm ML-DSA-65 -pkeyopt hexseed:0707…07`, the raw public key
    /// through `openssl dgst -sha256`), and the key followed by the signature over `message`
    /// (`openssl pkeyutl -sign -rawin -pkeyopt deterministic:1 -pkeyopt
    /// context-string:ML_DSA_65_HASH256`) to its double SHA-256. The hash is what an identity stores, so a change of what is hashed
    /// would leave every such key unable to sign.
    #[test]
    fn should_keep_the_public_key_hash_openssl_gives_for_a_seed() {
        use crate::util::hash::hash_double;

        assert_eq!(
            hex::encode(public_key_hash_from_seed(&SEED)),
            "d3a1e51ecf491b79ca7691bd269271f8d8e8d94313a6abcc6c8ae8bc34b5f9aa"
        );
        let signature_with_public_key =
            sign_with_public_key(b"message", &SEED).expect("expected to sign");
        assert_eq!(
            hex::encode(hash_double(&signature_with_public_key)),
            "9cc28f2922349c385e0443d4feb09737961d8a00f2845efc70e90b71204b1638"
        );
    }

    /// The signature is `c~` (48 bytes), then `z` (3,200 bytes), then the hints (61 bytes).
    /// Every value of `c~` and `z` decodes, so a bit changed in either leaves a well formed
    /// signature that does not verify.
    #[test]
    fn should_refuse_a_signature_with_a_bit_changed_in_its_commitment_or_its_response() {
        let public_key = public_key_from_seed(&SEED);
        let signature = sign(b"message", &SEED).expect("expected to sign");
        for position in [0, 47, 48, 1_600, 3_247] {
            let mut altered = signature.clone();
            altered[position] ^= 0x01;
            assert_eq!(
                verify_data_signature(b"message", &altered, &public_key),
                Err(MlDsa65Error::VerifyFailed),
                "byte {position}"
            );
        }
    }

    /// Every string of 1,952 bytes decodes as a public key, so a key with a bit changed is a
    /// key, and the signature does not verify under it.
    #[test]
    fn should_refuse_a_signature_under_a_public_key_with_a_bit_changed() {
        let signature = sign(b"message", &SEED).expect("expected to sign");
        for position in [0, 31, 32, PUBLIC_KEY_SIZE - 1] {
            let mut altered = public_key_from_seed(&SEED);
            altered[position] ^= 0x01;
            assert_eq!(
                verify_data_signature(b"message", &signature, &altered),
                Err(MlDsa65Error::VerifyFailed),
                "byte {position}"
            );
        }
    }

    /// Verification meets arbitrary bytes from a state transition. Each is answered with an
    /// error and none panics. Neither all zeros nor all ones is an encoding `sigDecode`
    /// accepts.
    #[test]
    fn should_refuse_arbitrary_keys_and_signatures_without_panicking() {
        use rand::rngs::StdRng;
        use rand::{Rng, SeedableRng};

        let mut rng = StdRng::seed_from_u64(204);
        let public_key = public_key_from_seed(&SEED);
        let signature = sign(b"message", &SEED).expect("expected to sign");
        for _ in 0..16 {
            let mut arbitrary_key = vec![0u8; PUBLIC_KEY_SIZE];
            rng.fill(&mut arbitrary_key[..]);
            let mut arbitrary_signature = vec![0u8; SIGNATURE_SIZE];
            rng.fill(&mut arbitrary_signature[..]);
            assert_eq!(
                verify_data_signature(b"message", &signature, &arbitrary_key),
                Err(MlDsa65Error::VerifyFailed)
            );
            assert!(matches!(
                verify_data_signature(b"message", &arbitrary_signature, &public_key),
                Err(MlDsa65Error::MalformedSignature | MlDsa65Error::VerifyFailed)
            ));
        }
        assert_eq!(
            verify_data_signature(b"message", &[0; SIGNATURE_SIZE], &public_key),
            Err(MlDsa65Error::MalformedSignature)
        );
        assert_eq!(
            verify_data_signature(b"message", &[0xff; SIGNATURE_SIZE], &public_key),
            Err(MlDsa65Error::MalformedSignature)
        );
    }

    /// The size of the key is checked before the size of the signature, and both before the
    /// signature is decoded, so a transition that is wrong in several ways is refused with the
    /// same error it always was.
    #[test]
    fn should_check_the_key_size_then_the_signature_size_then_the_encoding() {
        let public_key = public_key_from_seed(&SEED);
        assert_eq!(
            verify_data_signature(b"message", &[0xff; 10], &public_key[1..]),
            Err(MlDsa65Error::InvalidPublicKeySize(PUBLIC_KEY_SIZE - 1))
        );
        assert_eq!(
            verify_data_signature(b"message", &[0xff; 10], &public_key),
            Err(MlDsa65Error::InvalidSignatureSize(10))
        );
    }

    /// The library refuses a context string over 255 bytes with an error of its own. dpp
    /// reports it as the failed signing or verification it reported before, and still checks
    /// the sizes first. No caller passes such a context string: every one is a constant.
    #[test]
    fn should_report_a_context_string_over_255_bytes_as_a_failed_signing_or_verification() {
        let secret_key = MlDsa65SecretKey::from_seed(&SEED);
        let public_key = public_key_from_seed(&SEED);
        let signature = sign(b"message", &SEED).expect("expected to sign");
        assert_eq!(
            sign_under_context(&secret_key, b"message", &[0; 256]),
            Err(MlDsa65Error::SigningFailed)
        );
        assert_eq!(
            verify_under_context(b"message", &signature, &public_key, &[0; 256]),
            Err(MlDsa65Error::VerifyFailed)
        );
        assert_eq!(
            verify_under_context(b"message", &signature[1..], &public_key, &[0; 256]),
            Err(MlDsa65Error::InvalidSignatureSize(SIGNATURE_SIZE - 1))
        );
        let under_255_bytes = sign_under_context(&secret_key, b"message", &[0; 255])
            .expect("expected to sign under a context string of 255 bytes");
        assert_eq!(
            verify_under_context(b"message", &under_255_bytes, &public_key, &[0; 255]),
            Ok(())
        );
    }

    /// Each error of the library becomes the dpp error a consensus error is built from.
    #[test]
    fn should_read_each_library_error_as_the_error_dpp_reports() {
        for (error, expected) in [
            (
                LibraryError::InvalidPublicKeyLength(5),
                MlDsa65Error::InvalidPublicKeySize(5),
            ),
            (
                LibraryError::InvalidSignatureLength(6),
                MlDsa65Error::InvalidSignatureSize(6),
            ),
            (
                LibraryError::MalformedSignature,
                MlDsa65Error::MalformedSignature,
            ),
            (LibraryError::VerificationFailed, MlDsa65Error::VerifyFailed),
            (LibraryError::SigningFailed, MlDsa65Error::SigningFailed),
        ] {
            assert_eq!(
                MlDsa65Error::from_library(error, MlDsa65Error::VerifyFailed),
                expected
            );
        }
        for refused_context in [MlDsa65Error::SigningFailed, MlDsa65Error::VerifyFailed] {
            assert_eq!(
                MlDsa65Error::from_library(
                    LibraryError::InvalidContextLength(256),
                    refused_context
                ),
                refused_context
            );
        }
    }
}
