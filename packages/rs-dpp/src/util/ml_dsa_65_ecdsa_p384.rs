//! The ML-DSA-65 and ECDSA P-384 composite signature, `id-MLDSA65-ECDSA-P384-SHA512` of RFC
//! 10073: the signature scheme of ML_DSA_65_ECDSA_P384 identity keys.
//!
//! A key is an ML-DSA-65 key and a P-384 key used together, and a signature verifies only if
//! both halves do: it holds while either scheme holds. Both halves sign the same message
//! representative, `M' = Prefix || Label || len(ctx) || ctx || SHA-512(M)`, where `Prefix` is
//! `CompositeAlgorithmSignatures2025` and `Label` is `COMPSIG-MLDSA65-ECDSA-P384-SHA512`.
//! ML-DSA-65 signs it under the label as its FIPS 204 context, and ECDSA P-384 signs its
//! SHA-384. Since `ctx` sits inside `M'`, a context string binds both halves.
//!
//! Each key and each signature has one encoding, the ML-DSA-65 part followed by the P-384 part:
//!
//! - A public key is 2,001 bytes: the 1,952 byte ML-DSA-65 key, then the 49 byte compressed
//!   P-384 point ([`crate::util::ecdsa_p384`]).
//! - A signature is 3,405 bytes: the 3,309 byte ML-DSA-65 signature, then the 96 byte P-384
//!   `r || s` with the lower `s`.
//! - A private key is 80 bytes: the 32 byte ML-DSA-65 seed, then the 48 byte P-384 scalar.
//!
//! RFC 10073 encodes the P-384 half as an uncompressed point and a DER signature. This
//! encoding differs only there, and converts to and from the RFC's with public operations.
//!
//! An identity key signs under the empty context string ([`IDENTITY_KEY_SIGNING_CONTEXT`]).
//! The functions that take a context are for other uses of the scheme, each under a context of
//! its own, so a signature made for one use does not verify for another.
//!
//! The scheme comes from `dashcore-crypto` (`dashcore_crypto::ml_dsa_ecdsa_p384`), the crypto
//! library Dash Core's Rust crates share, so a wallet signs with the code a node verifies with.
//! What is Platform's stays here: the sizes key data must have, the errors a consensus error is
//! built from, and the order of the checks. Which signatures verify decides consensus from
//! protocol version 16, so the tests below pin keys, signatures and refusals at this level,
//! and check each half against the scheme it is made with.

use crate::util::ecdsa_p384::{self, EcdsaP384Error};
use crate::util::ml_dsa_65::{self, MlDsa65Error};
use dashcore_crypto::ml_dsa_ecdsa_p384::{
    MlDsa65EcdsaP384Error as LibraryError, MlDsa65EcdsaP384PublicKey, MlDsa65EcdsaP384SecretKey,
    ML_DSA_65_ECDSA_P384_PK_LEN, ML_DSA_65_ECDSA_P384_SECRET_KEY_LEN, ML_DSA_65_ECDSA_P384_SIG_LEN,
};
use thiserror::Error;

/// The size of an encoded public key: the ML-DSA-65 key, then the compressed P-384 point.
pub const PUBLIC_KEY_SIZE: usize = ml_dsa_65::PUBLIC_KEY_SIZE + ecdsa_p384::PUBLIC_KEY_SIZE;

/// The size of an encoded signature: the ML-DSA-65 signature, then the P-384 `r || s`.
pub const SIGNATURE_SIZE: usize = ml_dsa_65::SIGNATURE_SIZE + ecdsa_p384::SIGNATURE_SIZE;

/// The size of a private key: the ML-DSA-65 seed, then the P-384 scalar.
pub const PRIVATE_KEY_SIZE: usize = ml_dsa_65::SEED_SIZE + ecdsa_p384::PRIVATE_KEY_SIZE;

/// The context string an identity key signs and is verified under: the empty one.
pub const IDENTITY_KEY_SIGNING_CONTEXT: &[u8] = &[];

// The sizes above are Platform's: key data of any other size is refused before a signature is
// read. They are built from the sizes of the two halves dpp already fixes, and checked against
// `dashcore-crypto`, so a release of it with other sizes fails to build instead of changing
// what Platform accepts.
const _: () = assert!(PUBLIC_KEY_SIZE == 2001);
const _: () = assert!(SIGNATURE_SIZE == 3405);
const _: () = assert!(PRIVATE_KEY_SIZE == 80);
const _: () = assert!(PUBLIC_KEY_SIZE == ML_DSA_65_ECDSA_P384_PK_LEN);
const _: () = assert!(SIGNATURE_SIZE == ML_DSA_65_ECDSA_P384_SIG_LEN);
const _: () = assert!(PRIVATE_KEY_SIZE == ML_DSA_65_ECDSA_P384_SECRET_KEY_LEN);

/// Why a composite signature was not made or did not verify.
#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum MlDsa65EcdsaP384Error {
    /// The public key does not have the size of an encoded key.
    #[error(
        "the public key is {0} bytes, an ML-DSA-65 + ECDSA P-384 public key is {PUBLIC_KEY_SIZE} bytes"
    )]
    InvalidPublicKeySize(usize),
    /// The signature does not have the size of an encoded signature.
    #[error(
        "the signature is {0} bytes, an ML-DSA-65 + ECDSA P-384 signature is {SIGNATURE_SIZE} bytes"
    )]
    InvalidSignatureSize(usize),
    /// The private key does not have the size of a seed followed by a scalar.
    #[error(
        "the private key is {0} bytes, an ML-DSA-65 + ECDSA P-384 private key is {PRIVATE_KEY_SIZE} bytes"
    )]
    InvalidPrivateKeySize(usize),
    /// The context string is longer than the 255 bytes its one byte length can say.
    #[error("the context string is {0} bytes, at most 255 bytes")]
    InvalidContextLength(usize),
    /// The ML-DSA-65 half is refused: its signature is malformed or does not verify.
    #[error("ML-DSA-65 half: {0}")]
    MlDsa65(MlDsa65Error),
    /// The P-384 half is refused: its point, its scalar or its signature, as
    /// [`crate::util::ecdsa_p384`] refuses them.
    #[error("ECDSA P-384 half: {0}")]
    EcdsaP384(EcdsaP384Error),
}

impl MlDsa65EcdsaP384Error {
    /// The error dpp reports for an error of `dashcore-crypto`, with dpp's own error of the
    /// half that failed. Exhaustive, so an error the library adds does not build until it is
    /// mapped here. `refused_context` is what the ML-DSA-65 half reports were the library to
    /// refuse its context string, which is a constant label, so no call reaches it.
    fn from_library(error: LibraryError, refused_context: MlDsa65Error) -> Self {
        match error {
            LibraryError::InvalidPublicKeyLength(size) => {
                MlDsa65EcdsaP384Error::InvalidPublicKeySize(size)
            }
            LibraryError::InvalidSignatureLength(size) => {
                MlDsa65EcdsaP384Error::InvalidSignatureSize(size)
            }
            LibraryError::InvalidContextLength(size) => {
                MlDsa65EcdsaP384Error::InvalidContextLength(size)
            }
            LibraryError::MlDsa65(error) => {
                MlDsa65EcdsaP384Error::MlDsa65(MlDsa65Error::from_library(error, refused_context))
            }
            LibraryError::EcdsaP384(error) => {
                MlDsa65EcdsaP384Error::EcdsaP384(EcdsaP384Error::from_library(error))
            }
        }
    }
}

/// Reads `private_key` as the private key of a composite key: the 32 byte ML-DSA-65 seed, then
/// the 48 byte P-384 scalar. The one place that decides what size such a private key has, for
/// every caller that is handed one as a slice.
pub fn private_key_from_slice(
    private_key: &[u8],
) -> Result<&[u8; PRIVATE_KEY_SIZE], MlDsa65EcdsaP384Error> {
    private_key
        .try_into()
        .map_err(|_| MlDsa65EcdsaP384Error::InvalidPrivateKeySize(private_key.len()))
}

/// The key pair of a private key.
///
/// Making it expands the ML-DSA-65 seed and multiplies on the curve, about what signing costs,
/// so a caller that needs both the public key and a signature makes the pair once and asks it
/// for both. Its private halves are wiped when the pair is dropped.
///
/// The pair is held on the heap. It is some 66 KiB, and a caller keeps it while it signs: by
/// value it sat in the caller's frame beneath the signing, and in the frame of every `match`
/// with an arm that makes one, whichever arm ran. The functions that make it and use it are
/// `#[inline(never)]`, so each frame is given back when it returns: a wasm32 module has 1 MiB
/// of stack in all, and the scheme takes several hundred KiB of it by itself.
pub struct KeyPair(Box<MlDsa65EcdsaP384SecretKey>);

impl KeyPair {
    /// The key pair of `private_key`, whose scalar must be between 1 and the order of the
    /// curve less 1. Every seed is an ML-DSA-65 key.
    #[inline(never)]
    pub fn from_private_key(
        private_key: &[u8; PRIVATE_KEY_SIZE],
    ) -> Result<Self, MlDsa65EcdsaP384Error> {
        match MlDsa65EcdsaP384SecretKey::from_bytes(private_key) {
            Ok(secret_key) => Ok(KeyPair(Box::new(secret_key))),
            Err(error) => Err(MlDsa65EcdsaP384Error::from_library(
                error,
                MlDsa65Error::SigningFailed,
            )),
        }
    }

    /// The encoded public key.
    #[inline(never)]
    pub fn public_key(&self) -> Vec<u8> {
        self.0.public_key().to_bytes().to_vec()
    }

    /// Signs `data` as an identity key does, under [`IDENTITY_KEY_SIGNING_CONTEXT`].
    pub fn sign(&self, data: &[u8]) -> Result<Vec<u8>, MlDsa65EcdsaP384Error> {
        self.sign_under_context(data, IDENTITY_KEY_SIGNING_CONTEXT)
    }

    /// Signs `data` under `context`. Both halves are deterministic, so a key, a message and a
    /// context always give the same signature.
    #[inline(never)]
    pub fn sign_under_context(
        &self,
        data: &[u8],
        context: &[u8],
    ) -> Result<Vec<u8>, MlDsa65EcdsaP384Error> {
        self.0
            .sign(data, context)
            .map(|signature| signature.to_vec())
            .map_err(|error| {
                MlDsa65EcdsaP384Error::from_library(error, MlDsa65Error::SigningFailed)
            })
    }
}

/// The encoded public key of `private_key`.
pub fn public_key_from_private_key(
    private_key: &[u8; PRIVATE_KEY_SIZE],
) -> Result<Vec<u8>, MlDsa65EcdsaP384Error> {
    Ok(KeyPair::from_private_key(private_key)?.public_key())
}

/// Signs `data` with `private_key` as an identity key does.
pub fn sign(
    data: &[u8],
    private_key: &[u8; PRIVATE_KEY_SIZE],
) -> Result<Vec<u8>, MlDsa65EcdsaP384Error> {
    KeyPair::from_private_key(private_key)?.sign(data)
}

/// Whether `public_key` is an encoded public key: 2,001 bytes whose last 49 are a compressed
/// point of the curve. Every 1,952 bytes are an ML-DSA-65 key, so its half is not read: reading
/// it expands the key's matrix, which registering a key must not cost before its proof of
/// possession is checked.
pub fn validate_public_key(public_key: &[u8]) -> Result<(), MlDsa65EcdsaP384Error> {
    if public_key.len() != PUBLIC_KEY_SIZE {
        return Err(MlDsa65EcdsaP384Error::InvalidPublicKeySize(
            public_key.len(),
        ));
    }
    ecdsa_p384::validate_public_key(&public_key[ml_dsa_65::PUBLIC_KEY_SIZE..])
        .map_err(MlDsa65EcdsaP384Error::EcdsaP384)
}

/// Verifies that `signature` is a signature over `data` made by the owner of `public_key`, as
/// an identity key signs, under [`IDENTITY_KEY_SIGNING_CONTEXT`].
pub fn verify_data_signature(
    data: &[u8],
    signature: &[u8],
    public_key: &[u8],
) -> Result<(), MlDsa65EcdsaP384Error> {
    verify_data_signature_under_context(data, signature, public_key, IDENTITY_KEY_SIGNING_CONTEXT)
}

/// Verifies that `signature` is a signature over `data` made by the owner of `public_key` under
/// `context`. The sizes of the key and of the signature are checked first, in that order, then
/// the P-384 point, then the ML-DSA-65 half of the signature, then the P-384 half.
#[inline(never)]
pub fn verify_data_signature_under_context(
    data: &[u8],
    signature: &[u8],
    public_key: &[u8],
    context: &[u8],
) -> Result<(), MlDsa65EcdsaP384Error> {
    // Both sizes are checked here, before the library reads the key: reading its ML-DSA-65
    // half expands the key's matrix, which bytes of the wrong size must not cost.
    if public_key.len() != PUBLIC_KEY_SIZE {
        return Err(MlDsa65EcdsaP384Error::InvalidPublicKeySize(
            public_key.len(),
        ));
    }
    if signature.len() != SIGNATURE_SIZE {
        return Err(MlDsa65EcdsaP384Error::InvalidSignatureSize(signature.len()));
    }
    let public_key = MlDsa65EcdsaP384PublicKey::from_bytes(public_key)
        .map_err(|error| MlDsa65EcdsaP384Error::from_library(error, MlDsa65Error::VerifyFailed))?;
    public_key
        .verify(data, context, signature)
        .map_err(|error| MlDsa65EcdsaP384Error::from_library(error, MlDsa65Error::VerifyFailed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dashcore::hashes::{sha256, sha512};
    use dashcore_crypto::ml_dsa::MlDsa65PublicKey;

    /// The seed `07…07` followed by the scalar `07…07`.
    const PRIVATE_KEY: [u8; PRIVATE_KEY_SIZE] = [7; PRIVATE_KEY_SIZE];

    /// `CompositeAlgorithmSignatures2025` (RFC 10073).
    const PREFIX: &[u8] = b"CompositeAlgorithmSignatures2025";

    /// The signature label of `id-MLDSA65-ECDSA-P384-SHA512` (RFC 10073).
    const LABEL: &[u8] = b"COMPSIG-MLDSA65-ECDSA-P384-SHA512";

    /// The SHA-256 of the public key of [`PRIVATE_KEY`].
    const PUBLIC_KEY_SHA256: &str =
        "8d49452e1c900b4deb9b5d8b762130f42d1a052075eafebd682c6321c443298d";

    /// The SHA-256 of the signature of [`PRIVATE_KEY`] over `message`.
    const SIGNATURE_SHA256: &str =
        "fffbd59e3da0e01551c424b79e618fa4e534f636627e4df20c7d2ed4277e6ed5";

    fn public_key() -> Vec<u8> {
        public_key_from_private_key(&PRIVATE_KEY).expect("expected a public key")
    }

    fn seed() -> [u8; ml_dsa_65::SEED_SIZE] {
        PRIVATE_KEY[..ml_dsa_65::SEED_SIZE]
            .try_into()
            .expect("expected a seed")
    }

    fn scalar() -> [u8; ecdsa_p384::PRIVATE_KEY_SIZE] {
        PRIVATE_KEY[ml_dsa_65::SEED_SIZE..]
            .try_into()
            .expect("expected a scalar")
    }

    /// `M'` for `message` under `context`, written out from RFC 10073.
    fn message_representative(message: &[u8], context: &[u8]) -> Vec<u8> {
        [
            PREFIX,
            LABEL,
            &[context.len() as u8],
            context,
            sha512::Hash::hash(message).as_byte_array(),
        ]
        .concat()
    }

    #[test]
    fn should_read_only_an_80_byte_private_key() {
        assert_eq!(
            private_key_from_slice(&PRIVATE_KEY).expect("expected a private key"),
            &PRIVATE_KEY
        );
        for size in [0, 32, 48, 79, 81, 96] {
            assert_eq!(
                private_key_from_slice(&vec![7; size]),
                Err(MlDsa65EcdsaP384Error::InvalidPrivateKeySize(size)),
                "{size} bytes"
            );
        }
    }

    /// The public key is the ML-DSA-65 key of the seed followed by the P-384 key of the
    /// scalar, each as dpp derives it for its own key type.
    #[test]
    fn should_derive_the_public_key_of_each_half_as_its_own_scheme_does() {
        let public_key = public_key();
        assert_eq!(public_key.len(), PUBLIC_KEY_SIZE);
        assert_eq!(
            public_key[..ml_dsa_65::PUBLIC_KEY_SIZE],
            ml_dsa_65::public_key_from_seed(&seed())[..]
        );
        assert_eq!(
            public_key[ml_dsa_65::PUBLIC_KEY_SIZE..],
            ecdsa_p384::public_key_from_private_key(&scalar()).expect("expected a P-384 key")[..]
        );
    }

    /// Each half of a signature is that scheme's signature over `M'` written out from RFC
    /// 10073: ML-DSA-65 under the label, P-384 over its SHA-384. This checks the composite
    /// construction apart from the code that makes it.
    #[test]
    fn should_sign_each_half_over_the_message_representative_of_rfc_10073() {
        let public_key = public_key();
        let (ml_dsa_key, p384_key) = public_key.split_at(ml_dsa_65::PUBLIC_KEY_SIZE);
        for context in [
            IDENTITY_KEY_SIGNING_CONTEXT,
            b"DASH_PLATFORM_ADDRESS".as_slice(),
        ] {
            let signature = KeyPair::from_private_key(&PRIVATE_KEY)
                .expect("expected a key pair")
                .sign_under_context(b"message", context)
                .expect("expected to sign");
            let (ml_dsa_half, p384_half) = signature.split_at(ml_dsa_65::SIGNATURE_SIZE);
            let representative = message_representative(b"message", context);

            MlDsa65PublicKey::from_bytes(ml_dsa_key)
                .expect("expected an ML-DSA-65 key")
                .verify(&representative, LABEL, ml_dsa_half)
                .expect("expected the ML-DSA-65 half to verify over M'");
            assert_eq!(
                ecdsa_p384::verify_data_signature(&representative, p384_half, p384_key),
                Ok(()),
                "the P-384 half over M'"
            );
        }
    }

    /// Pins the public key and the signature of a private key. Both halves are deterministic,
    /// so a release of `dashcore-crypto` that derived, signed or composed differently would
    /// make wallets disagree with each other and fails here.
    #[test]
    fn should_keep_the_public_key_and_the_signature_of_a_private_key() {
        let public_key = public_key();
        let signature = sign(b"message", &PRIVATE_KEY).expect("expected to sign");
        assert_eq!(signature.len(), SIGNATURE_SIZE);
        assert_eq!(
            sha256::Hash::hash(&public_key).to_string(),
            PUBLIC_KEY_SHA256
        );
        assert_eq!(sha256::Hash::hash(&signature).to_string(), SIGNATURE_SHA256);
        assert_eq!(
            verify_data_signature(b"message", &signature, &public_key),
            Ok(())
        );
    }

    #[test]
    fn should_sign_deterministically() {
        assert_eq!(
            sign(b"message", &PRIVATE_KEY),
            sign(b"message", &PRIVATE_KEY)
        );
    }

    /// A key pair made once gives the public key and the signatures the helpers that take a
    /// private key give.
    #[test]
    fn should_give_the_same_public_key_and_signature_from_a_key_pair_as_from_its_private_key() {
        let key_pair = KeyPair::from_private_key(&PRIVATE_KEY).expect("expected a key pair");
        assert_eq!(key_pair.public_key(), public_key());
        assert_eq!(key_pair.sign(b"message"), sign(b"message", &PRIVATE_KEY));
    }

    /// The context binds both halves: a signature made under one context does not verify under
    /// another, the empty one of identity keys included.
    #[test]
    fn should_verify_a_signature_only_under_the_context_it_was_made_under() {
        let key_pair = KeyPair::from_private_key(&PRIVATE_KEY).expect("expected a key pair");
        let public_key = key_pair.public_key();
        let contexts: [&[u8]; 3] = [
            IDENTITY_KEY_SIGNING_CONTEXT,
            b"DASH_PLATFORM_ADDRESS",
            b"DASH_PLATFORM_ADDRESS_STORE_KEY",
        ];
        for made_under in contexts {
            let signature = key_pair
                .sign_under_context(b"message", made_under)
                .expect("expected to sign");
            for verified_under in contexts {
                let result = verify_data_signature_under_context(
                    b"message",
                    &signature,
                    &public_key,
                    verified_under,
                );
                if made_under == verified_under {
                    assert_eq!(result, Ok(()));
                } else {
                    assert_eq!(
                        result,
                        Err(MlDsa65EcdsaP384Error::MlDsa65(MlDsa65Error::VerifyFailed)),
                        "made under {made_under:?}, verified under {verified_under:?}"
                    );
                }
            }
        }
    }

    /// A signature verifies only if both halves do: each half altered alone is refused, and
    /// the error names the half.
    #[test]
    fn should_refuse_a_signature_with_either_half_altered() {
        let public_key = public_key();
        let signature = sign(b"message", &PRIVATE_KEY).expect("expected to sign");

        let mut ml_dsa_altered = signature.clone();
        ml_dsa_altered[100] ^= 0x01;
        assert!(matches!(
            verify_data_signature(b"message", &ml_dsa_altered, &public_key),
            Err(MlDsa65EcdsaP384Error::MlDsa65(_))
        ));

        // The P-384 half with another valid signature over another message.
        let mut p384_altered = signature.clone();
        let other = sign(b"another message", &PRIVATE_KEY).expect("expected to sign");
        p384_altered[ml_dsa_65::SIGNATURE_SIZE..]
            .copy_from_slice(&other[ml_dsa_65::SIGNATURE_SIZE..]);
        assert_eq!(
            verify_data_signature(b"message", &p384_altered, &public_key),
            Err(MlDsa65EcdsaP384Error::EcdsaP384(
                EcdsaP384Error::VerifyFailed
            ))
        );

        assert_eq!(
            verify_data_signature(b"another message", &signature, &public_key),
            Err(MlDsa65EcdsaP384Error::MlDsa65(MlDsa65Error::VerifyFailed))
        );
    }

    /// The P-384 half keeps the rules of [`crate::util::ecdsa_p384`]: the signature with the
    /// upper `s` is refused.
    #[test]
    fn should_refuse_the_p384_half_with_the_upper_s() {
        const ORDER: &str = "ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf\
                             581a0db248b0a77aecec196accc52973";
        let order = hex::decode(ORDER).expect("expected hex");
        let public_key = public_key();
        let mut signature = sign(b"message", &PRIVATE_KEY).expect("expected to sign");
        let s = &mut signature[ml_dsa_65::SIGNATURE_SIZE + ecdsa_p384::SIGNATURE_SIZE / 2..];
        // s := n - s, the same signature in its other form.
        let mut borrow = 0i16;
        for index in (0..s.len()).rev() {
            let digit = i16::from(order[index]) - i16::from(s[index]) - borrow;
            borrow = i16::from(digit < 0);
            s[index] = digit.rem_euclid(256) as u8;
        }
        assert_eq!(
            verify_data_signature(b"message", &signature, &public_key),
            Err(MlDsa65EcdsaP384Error::EcdsaP384(EcdsaP384Error::HighS))
        );
    }

    /// A key and a signature of the wrong size are refused by their size, before either is
    /// read.
    #[test]
    fn should_refuse_a_public_key_or_a_signature_of_the_wrong_size() {
        let public_key = public_key();
        let signature = sign(b"message", &PRIVATE_KEY).expect("expected to sign");
        // An ML-DSA-65 key alone, a P-384 key alone, a byte short and a byte long.
        for size in [0, 49, 1952, 2000, 2002, 2049] {
            assert_eq!(
                verify_data_signature(b"message", &signature, &vec![0x02; size]),
                Err(MlDsa65EcdsaP384Error::InvalidPublicKeySize(size)),
                "{size} bytes"
            );
            assert_eq!(
                validate_public_key(&vec![0x02; size]),
                Err(MlDsa65EcdsaP384Error::InvalidPublicKeySize(size)),
                "{size} bytes"
            );
        }
        // An ML-DSA-65 signature alone, a P-384 one alone, a byte short and a byte long.
        for size in [0, 96, 3309, 3404, 3406] {
            assert_eq!(
                verify_data_signature(b"message", &vec![0x01; size], &public_key),
                Err(MlDsa65EcdsaP384Error::InvalidSignatureSize(size)),
                "{size} bytes"
            );
        }
    }

    /// The P-384 half of a key must be a compressed point of the curve, checked when a key is
    /// validated and when a signature is verified.
    #[test]
    fn should_refuse_a_public_key_whose_p384_half_is_not_a_compressed_point() {
        let signature = sign(b"message", &PRIVATE_KEY).expect("expected to sign");
        let mut public_key = public_key();
        assert_eq!(validate_public_key(&public_key), Ok(()));
        public_key[ml_dsa_65::PUBLIC_KEY_SIZE] = 0x04;
        assert_eq!(
            validate_public_key(&public_key),
            Err(MlDsa65EcdsaP384Error::EcdsaP384(
                EcdsaP384Error::InvalidPublicKey
            ))
        );
        assert_eq!(
            verify_data_signature(b"message", &signature, &public_key),
            Err(MlDsa65EcdsaP384Error::EcdsaP384(
                EcdsaP384Error::InvalidPublicKey
            ))
        );
    }

    /// A private key whose scalar is zero or not below the order of the curve has no key pair.
    #[test]
    fn should_refuse_a_private_key_whose_scalar_is_not_a_p384_scalar() {
        for scalar in [
            [0u8; ecdsa_p384::PRIVATE_KEY_SIZE],
            [0xff; ecdsa_p384::PRIVATE_KEY_SIZE],
        ] {
            let mut private_key = PRIVATE_KEY;
            private_key[ml_dsa_65::SEED_SIZE..].copy_from_slice(&scalar);
            assert!(matches!(
                KeyPair::from_private_key(&private_key),
                Err(MlDsa65EcdsaP384Error::EcdsaP384(
                    EcdsaP384Error::InvalidPrivateKey
                ))
            ));
        }
    }

    /// Verification is what meets arbitrary bytes from a state transition. It answers each
    /// with an error and never panics.
    #[test]
    fn should_refuse_arbitrary_signatures_without_panicking() {
        let public_key = public_key();
        for filler in [0x00, 0x01, 0x7f, 0xff] {
            assert!(
                verify_data_signature(b"message", &[filler; SIGNATURE_SIZE], &public_key).is_err()
            );
        }
    }
}
