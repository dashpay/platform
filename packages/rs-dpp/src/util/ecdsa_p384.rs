//! ECDSA on the NIST P-384 curve (secp384r1) with SHA-384 (FIPS 186-5), the signature scheme of
//! ECDSA_P384 identity keys.
//!
//! A signature is over the SHA-384 of the message, the pairing FIPS 186-5 and every signer of
//! the curve use (`ecdsa-with-SHA384`): nothing is added to the message and nothing is hashed
//! beforehand, so a hardware signer handed the message gives the signature. Signing is the
//! deterministic variant of RFC 6979, so a private key and a message always give the same
//! signature and signing needs no random source.
//!
//! Each key and each signature has one encoding:
//!
//! - A public key is the 49 bytes of a compressed point (SEC 1): `0x02` or `0x03` and the 48
//!   byte x coordinate. An uncompressed point, a point in any other form and bytes that are
//!   not a point of the curve are refused. The point at infinity has no encoding of this size.
//!   The curve's cofactor is 1, so every point of the curve is a public key.
//! - A signature is the 96 bytes `r || s`, each 48 bytes big endian, with `r` and `s` between 1
//!   and the order of the curve less 1. `s` must be in the lower half of that range: for every
//!   signature `(r, s)` the pair `(r, n - s)` verifies as well, so without the rule anyone
//!   could turn a signature into a second one for the same message, and with it a transition
//!   into a second transition with another id. Signing gives the lower `s`.
//!
//! The private key is the 48 byte big endian scalar, the form SEC 1 gives it. It is 16 bytes
//! longer than the private key of most key types.
//!
//! The scheme itself comes from `dashcore-crypto` (`dashcore_crypto::ecdsa_p384`), the crypto
//! library Dash Core's Rust crates share, so a wallet signs with the code a node verifies with.
//! What is Platform's stays here: the sizes key data must have and the errors a consensus error
//! is built from. Which signatures verify decides consensus from protocol version 16, so the
//! tests below pin keys, signatures and refusals at this level: a release of the library that
//! behaved otherwise fails them.

use dashcore_crypto::ecdsa_p384::{
    EcdsaP384Error as LibraryError, EcdsaP384PublicKey, EcdsaP384SecretKey, ECDSA_P384_PK_LEN,
    ECDSA_P384_SECRET_KEY_LEN, ECDSA_P384_SIG_LEN,
};
use thiserror::Error;

/// The size of an encoded P-384 public key: a compressed point.
pub const PUBLIC_KEY_SIZE: usize = 49;

/// The size of an encoded ECDSA P-384 signature: `r || s`.
pub const SIGNATURE_SIZE: usize = 96;

/// The size of a P-384 private key: the scalar.
pub const PRIVATE_KEY_SIZE: usize = 48;

// The sizes above are Platform's: key data of any other size is refused before a signature is
// read. They are written out here rather than taken from `dashcore-crypto`, so a release of it
// with other sizes fails to build instead of changing what Platform accepts.
const _: () = assert!(PUBLIC_KEY_SIZE == ECDSA_P384_PK_LEN);
const _: () = assert!(SIGNATURE_SIZE == ECDSA_P384_SIG_LEN);
const _: () = assert!(PRIVATE_KEY_SIZE == ECDSA_P384_SECRET_KEY_LEN);

/// Why an ECDSA P-384 signature was not made or did not verify.
#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum EcdsaP384Error {
    /// The public key does not have the size of a compressed point.
    #[error(
        "the public key is {0} bytes, a compressed P-384 public key is {PUBLIC_KEY_SIZE} bytes"
    )]
    InvalidPublicKeySize(usize),
    /// The public key has the right size and does not start with the byte of a compressed
    /// point, or its x coordinate is not that of a point of the curve.
    #[error("the public key is not a compressed point of the P-384 curve")]
    InvalidPublicKey,
    /// The signature does not have the size of an encoded signature.
    #[error("the signature is {0} bytes, an ECDSA P-384 signature is {SIGNATURE_SIZE} bytes")]
    InvalidSignatureSize(usize),
    /// The signature has the right size and `r` or `s` is zero or not below the order of the
    /// curve.
    #[error("the signature is not a well formed ECDSA P-384 signature")]
    MalformedSignature,
    /// `s` is in the upper half of its range: the second form of a signature, which is refused
    /// so that a signature has one encoding.
    #[error("the s value of the ECDSA P-384 signature is not in the lower half of its range")]
    HighS,
    /// The signature is well formed and is not one the key made over the message.
    #[error("the ECDSA P-384 signature does not verify")]
    VerifyFailed,
    /// The private key is zero or not below the order of the curve.
    #[error("the private key is not a P-384 scalar")]
    InvalidPrivateKey,
    /// Signing made no signature. This is not expected for any message.
    #[error("ECDSA P-384 signing failed")]
    SigningFailed,
    /// The private key does not have the size of a scalar.
    #[error("the private key is {0} bytes, a P-384 private key is {PRIVATE_KEY_SIZE} bytes")]
    InvalidPrivateKeySize(usize),
    /// A tweak added to a key is not below the order of the curve. dpp tweaks no key, so no
    /// call here returns it; it is mapped so that every error of the library has one here.
    #[error("the tweak is not below the order of the P-384 curve")]
    InvalidTweak,
    /// A tweak added to a key cancels it. dpp tweaks no key, so no call here returns it; it is
    /// mapped so that every error of the library has one here.
    #[error("the tweak cancels the P-384 key")]
    InvalidTweakedKey,
}

impl EcdsaP384Error {
    /// The error dpp reports for an error of `dashcore-crypto`, so a consensus error built from
    /// one keeps the text dpp gives it. Exhaustive, so an error the library adds does not build
    /// until it is mapped here.
    pub(crate) fn from_library(error: LibraryError) -> Self {
        match error {
            LibraryError::InvalidPublicKeyLength(size) => {
                EcdsaP384Error::InvalidPublicKeySize(size)
            }
            LibraryError::InvalidPublicKey => EcdsaP384Error::InvalidPublicKey,
            LibraryError::InvalidSignatureLength(size) => {
                EcdsaP384Error::InvalidSignatureSize(size)
            }
            LibraryError::MalformedSignature => EcdsaP384Error::MalformedSignature,
            LibraryError::HighS => EcdsaP384Error::HighS,
            LibraryError::VerificationFailed => EcdsaP384Error::VerifyFailed,
            LibraryError::InvalidSecretKey => EcdsaP384Error::InvalidPrivateKey,
            LibraryError::InvalidSecretKeyLength(size) => {
                EcdsaP384Error::InvalidPrivateKeySize(size)
            }
            LibraryError::SigningFailed => EcdsaP384Error::SigningFailed,
            LibraryError::InvalidTweak => EcdsaP384Error::InvalidTweak,
            LibraryError::InvalidTweakedKey => EcdsaP384Error::InvalidTweakedKey,
        }
    }
}

/// Reads `private_key` as the scalar of a P-384 key. The one place that decides what size a
/// private key of the curve has, for every caller that is handed one as a slice.
pub fn private_key_from_slice(
    private_key: &[u8],
) -> Result<&[u8; PRIVATE_KEY_SIZE], EcdsaP384Error> {
    private_key
        .try_into()
        .map_err(|_| EcdsaP384Error::InvalidPrivateKeySize(private_key.len()))
}

/// The key pair of a private key.
///
/// Making it is one multiplication on the curve, about what signing costs, so a caller that
/// needs both the public key and a signature makes the pair once and asks it for both.
pub struct KeyPair(EcdsaP384SecretKey);

impl KeyPair {
    /// The key pair of `private_key`, which must be between 1 and the order of the curve
    /// less 1.
    pub fn from_private_key(private_key: &[u8; PRIVATE_KEY_SIZE]) -> Result<Self, EcdsaP384Error> {
        EcdsaP384SecretKey::from_bytes(private_key)
            .map(KeyPair)
            .map_err(EcdsaP384Error::from_library)
    }

    /// The encoded public key: the compressed point.
    pub fn public_key(&self) -> Vec<u8> {
        self.0.public_key().to_bytes().to_vec()
    }

    /// Signs `data`: the signature with the lower `s`.
    pub fn sign(&self, data: &[u8]) -> Result<Vec<u8>, EcdsaP384Error> {
        self.0
            .sign(data)
            .map(|signature| signature.to_vec())
            .map_err(EcdsaP384Error::from_library)
    }
}

/// The encoded public key of `private_key`.
pub fn public_key_from_private_key(
    private_key: &[u8; PRIVATE_KEY_SIZE],
) -> Result<Vec<u8>, EcdsaP384Error> {
    Ok(KeyPair::from_private_key(private_key)?.public_key())
}

/// Signs `data` with `private_key`.
pub fn sign(data: &[u8], private_key: &[u8; PRIVATE_KEY_SIZE]) -> Result<Vec<u8>, EcdsaP384Error> {
    KeyPair::from_private_key(private_key)?.sign(data)
}

/// Reads an encoded public key: its size, that it is a compressed point, and that the point is
/// on the curve. The size is checked here, before the library reads the point: reading it takes
/// a square root in the field, which bytes of the wrong size must not cost.
fn decode_public_key(public_key: &[u8]) -> Result<EcdsaP384PublicKey, EcdsaP384Error> {
    if public_key.len() != PUBLIC_KEY_SIZE {
        return Err(EcdsaP384Error::InvalidPublicKeySize(public_key.len()));
    }
    EcdsaP384PublicKey::from_bytes(public_key).map_err(EcdsaP384Error::from_library)
}

/// Whether `public_key` is an encoded public key: 49 bytes that are a compressed point of the
/// curve.
pub fn validate_public_key(public_key: &[u8]) -> Result<(), EcdsaP384Error> {
    decode_public_key(public_key).map(|_| ())
}

/// Verifies that `signature` is a signature over `data` made by the owner of `public_key`. The
/// key is checked first (size, form, point), then the signature (size, range of `r` and `s`,
/// lower `s`), then the signature itself.
pub fn verify_data_signature(
    data: &[u8],
    signature: &[u8],
    public_key: &[u8],
) -> Result<(), EcdsaP384Error> {
    let public_key = decode_public_key(public_key)?;
    if signature.len() != SIGNATURE_SIZE {
        return Err(EcdsaP384Error::InvalidSignatureSize(signature.len()));
    }
    public_key
        .verify(data, signature)
        .map_err(EcdsaP384Error::from_library)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::StdRng;
    use rand::{Rng, SeedableRng};

    const PRIVATE_KEY: [u8; PRIVATE_KEY_SIZE] = [7; PRIVATE_KEY_SIZE];

    /// The first byte of a compressed point whose y coordinate is even.
    const COMPRESSED_EVEN_Y: u8 = 0x02;

    /// The order of the curve, `n`.
    const ORDER: &str = "ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf\
                         581a0db248b0a77aecec196accc52973";

    /// The public key OpenSSL 4.1.0 gives for the private key `07…07`:
    /// `openssl ec -pubout -conv_form compressed`.
    const PUBLIC_KEY: &str = "03b01bfc4a2d7fe2095e6627cc5caf9abd153d5b551fe7f6da615da9d1bfd101e8\
                              d191e85902c0a34eaa3a16e666880b73";

    /// `r` and `s` of the signature OpenSSL 4.1.0 gives for that key over `message`:
    /// `openssl pkeyutl -sign -rawin -digest sha384 -pkeyopt nonce-type:1`, the deterministic
    /// signature of RFC 6979. Its `s` is in the upper half of the range.
    const OPENSSL_R: &str = "0b1ac807e4940246a4e098c40c742490deafd2538fac0daeb5b74ee3d4710c83\
                             9663b3c7850bb8939905bf52896a0bb6";
    const OPENSSL_S: &str = "c21c383c6b4024ad8dbe1a2cb38ddd67a46bb3922f034644d7973d84875bdd57\
                             9e40c0f89c06549d71d1fff961d71b64";

    /// The order of the curve less `OPENSSL_S`: the lower `s` of the same signature.
    const LOW_S: &str = "3de3c7c394bfdb527241e5d34c7222985b944c6dd0fcb9baefcc0ffd6cdb5087\
                         b9d94cb9acaa52dd7b1a19716aee0e0f";

    fn bytes(hex_string: &str) -> Vec<u8> {
        hex::decode(hex_string).expect("expected hex")
    }

    fn public_key() -> Vec<u8> {
        public_key_from_private_key(&PRIVATE_KEY).expect("expected a public key")
    }

    #[test]
    fn should_read_only_a_48_byte_private_key() {
        assert_eq!(
            private_key_from_slice(&PRIVATE_KEY).expect("expected a private key"),
            &PRIVATE_KEY
        );
        for size in [0, 32, 47, 49, 64, 96] {
            assert_eq!(
                private_key_from_slice(&vec![7; size]),
                Err(EcdsaP384Error::InvalidPrivateKeySize(size)),
                "{size} bytes"
            );
        }
    }

    /// A private key is a scalar between 1 and the order of the curve less 1.
    #[test]
    fn should_refuse_a_private_key_that_is_zero_or_not_below_the_order() {
        let order: [u8; PRIVATE_KEY_SIZE] = bytes(ORDER).try_into().expect("expected 48 bytes");
        let mut below_the_order = order;
        below_the_order[PRIVATE_KEY_SIZE - 1] -= 1;
        let mut one = [0u8; PRIVATE_KEY_SIZE];
        one[PRIVATE_KEY_SIZE - 1] = 1;

        for private_key in [[0u8; PRIVATE_KEY_SIZE], order, [0xff; PRIVATE_KEY_SIZE]] {
            assert!(matches!(
                KeyPair::from_private_key(&private_key),
                Err(EcdsaP384Error::InvalidPrivateKey)
            ));
            assert_eq!(
                sign(b"message", &private_key),
                Err(EcdsaP384Error::InvalidPrivateKey)
            );
        }
        for private_key in [one, below_the_order] {
            assert_eq!(
                public_key_from_private_key(&private_key)
                    .expect("expected a public key")
                    .len(),
                PUBLIC_KEY_SIZE
            );
        }
    }

    /// Pins the public key and the signature to the values OpenSSL 4.1.0 gives. A release of
    /// `dashcore-crypto` that derived or signed differently would make wallets disagree with each other
    /// and with every other implementation of the curve, and one that verified differently
    /// would fork the chain. OpenSSL gives the signature with the upper `s` here; signing gives
    /// the same `r` with the lower `s`.
    #[test]
    fn should_keep_the_public_key_and_the_signature_openssl_gives_for_a_private_key() {
        assert_eq!(hex::encode(public_key()), PUBLIC_KEY);

        let signature = sign(b"message", &PRIVATE_KEY).expect("expected to sign");
        assert_eq!(signature.len(), SIGNATURE_SIZE);
        assert_eq!(hex::encode(&signature), format!("{OPENSSL_R}{LOW_S}"));
        assert_eq!(
            verify_data_signature(b"message", &signature, &public_key()),
            Ok(())
        );
    }

    /// For every signature `(r, s)` the pair `(r, n - s)` satisfies the ECDSA equation too.
    /// Only the one with the lower `s` is a signature here, so nobody turns a signature into
    /// another one over the same message.
    #[test]
    fn should_refuse_the_signature_with_the_upper_s() {
        let upper = bytes(&format!("{OPENSSL_R}{OPENSSL_S}"));
        assert_eq!(
            verify_data_signature(b"message", &upper, &public_key()),
            Err(EcdsaP384Error::HighS)
        );
        // It is the same signature in its other form: OpenSSL made it, and its `s` and the
        // lower one add up to the order of the curve.
        assert_eq!(
            add_48_byte_numbers(&bytes(OPENSSL_S), &bytes(LOW_S)),
            bytes(ORDER)
        );
    }

    /// The sum of two 48 byte big endian numbers, modulo 2^384.
    fn add_48_byte_numbers(a: &[u8], b: &[u8]) -> Vec<u8> {
        let mut sum = vec![0u8; PRIVATE_KEY_SIZE];
        let mut carry = 0u16;
        for index in (0..PRIVATE_KEY_SIZE).rev() {
            let digit = u16::from(a[index]) + u16::from(b[index]) + carry;
            sum[index] = digit as u8;
            carry = digit >> 8;
        }
        sum
    }

    #[test]
    fn should_sign_deterministically() {
        assert_eq!(
            sign(b"message", &PRIVATE_KEY),
            sign(b"message", &PRIVATE_KEY)
        );
    }

    /// Signing always gives the lower `s`, whatever the message.
    #[test]
    fn should_always_sign_with_the_lower_s() {
        let key_pair = KeyPair::from_private_key(&PRIVATE_KEY).expect("expected a key pair");
        for message in 0u32..64 {
            let message = message.to_be_bytes();
            let signature = key_pair.sign(&message).expect("expected to sign");
            assert_eq!(
                verify_data_signature(&message, &signature, &key_pair.public_key()),
                Ok(()),
                "message {message:?}"
            );
        }
    }

    /// A key pair made once gives the public key and the signatures the helpers that take a
    /// private key give.
    #[test]
    fn should_give_the_same_public_key_and_signature_from_a_key_pair_as_from_its_private_key() {
        let key_pair = KeyPair::from_private_key(&PRIVATE_KEY).expect("expected a key pair");
        assert_eq!(key_pair.public_key(), public_key());
        assert_eq!(key_pair.sign(b"message"), sign(b"message", &PRIVATE_KEY));
    }

    #[test]
    fn should_refuse_a_signature_over_another_message() {
        let signature = sign(b"message", &PRIVATE_KEY).expect("expected to sign");
        assert_eq!(
            verify_data_signature(b"another message", &signature, &public_key()),
            Err(EcdsaP384Error::VerifyFailed)
        );
    }

    #[test]
    fn should_refuse_a_signature_made_with_another_key() {
        let other_public_key =
            public_key_from_private_key(&[8; PRIVATE_KEY_SIZE]).expect("expected a public key");
        let signature = sign(b"message", &PRIVATE_KEY).expect("expected to sign");
        assert_eq!(
            verify_data_signature(b"message", &signature, &other_public_key),
            Err(EcdsaP384Error::VerifyFailed)
        );
    }

    #[test]
    fn should_refuse_a_public_key_or_a_signature_of_the_wrong_size() {
        let public_key = public_key();
        let signature = sign(b"message", &PRIVATE_KEY).expect("expected to sign");
        for size in [0, 1, 33, 48, 50, 97, 1952] {
            assert_eq!(
                verify_data_signature(b"message", &signature, &vec![0x02; size]),
                Err(EcdsaP384Error::InvalidPublicKeySize(size)),
                "{size} bytes"
            );
            assert_eq!(
                validate_public_key(&vec![0x02; size]),
                Err(EcdsaP384Error::InvalidPublicKeySize(size)),
                "{size} bytes"
            );
        }
        // No signature, a signature a byte short or long, a recoverable signature of the
        // other curve, and a DER encoded signature of this one.
        for size in [0, 64, 65, 95, 97, 104, 3309] {
            assert_eq!(
                verify_data_signature(b"message", &vec![0x01; size], &public_key),
                Err(EcdsaP384Error::InvalidSignatureSize(size)),
                "{size} bytes"
            );
        }
    }

    /// A public key has one encoding, the compressed point. The same point in another form is
    /// refused: the uncompressed form by its size, and the compact form of SEC 1, which is 49
    /// bytes too, by its first byte.
    #[test]
    fn should_refuse_a_public_key_that_is_not_a_compressed_point() {
        let public_key = public_key();
        let signature = sign(b"message", &PRIVATE_KEY).expect("expected to sign");

        // The uncompressed form: `0x04`, then x and y. Its size refuses it before anything is
        // read, so the y coordinate does not need to be the right one here.
        let mut uncompressed = vec![0x04];
        uncompressed.extend_from_slice(&public_key[1..]);
        uncompressed.extend_from_slice(&[0x5a; PUBLIC_KEY_SIZE - 1]);
        assert_eq!(uncompressed.len(), 97);
        assert_eq!(
            verify_data_signature(b"message", &signature, &uncompressed),
            Err(EcdsaP384Error::InvalidPublicKeySize(97))
        );

        for first_byte in [0x00, 0x01, 0x04, 0x05, 0x06, 0x07, 0xff] {
            let mut other_form = public_key.clone();
            other_form[0] = first_byte;
            assert_eq!(
                verify_data_signature(b"message", &signature, &other_form),
                Err(EcdsaP384Error::InvalidPublicKey),
                "first byte {first_byte:#04x}"
            );
            assert_eq!(
                validate_public_key(&other_form),
                Err(EcdsaP384Error::InvalidPublicKey),
                "first byte {first_byte:#04x}"
            );
        }

        // The point with the other y coordinate is a key, and not this one.
        let mut other_y = public_key.clone();
        other_y[0] ^= 0x01;
        assert_eq!(validate_public_key(&other_y), Ok(()));
        assert_eq!(
            verify_data_signature(b"message", &signature, &other_y),
            Err(EcdsaP384Error::VerifyFailed)
        );
    }

    /// About half of all x coordinates belong to no point of the curve, and a coordinate must
    /// be below the modulus of the field. Neither is a public key.
    #[test]
    fn should_refuse_a_public_key_that_is_not_a_point_of_the_curve() {
        assert_eq!(validate_public_key(&public_key()), Ok(()));

        // The x coordinate 0xff…ff is not below the modulus of the field.
        let mut not_a_field_element = vec![0xff; PUBLIC_KEY_SIZE];
        not_a_field_element[0] = COMPRESSED_EVEN_Y;
        assert_eq!(
            validate_public_key(&not_a_field_element),
            Err(EcdsaP384Error::InvalidPublicKey)
        );

        // Of the x coordinates 1 to 16, some are on the curve and some are not: both kinds
        // are met, and each is answered without a panic.
        let mut on_the_curve = 0;
        let mut off_the_curve = 0;
        for x in 1u8..=16 {
            let mut key = vec![0u8; PUBLIC_KEY_SIZE];
            key[0] = COMPRESSED_EVEN_Y;
            key[PUBLIC_KEY_SIZE - 1] = x;
            match validate_public_key(&key) {
                Ok(()) => on_the_curve += 1,
                Err(EcdsaP384Error::InvalidPublicKey) => off_the_curve += 1,
                Err(other) => panic!("unexpected error {other:?}"),
            }
        }
        assert!(on_the_curve > 0 && off_the_curve > 0);
    }

    /// `r` and `s` are each between 1 and the order of the curve less 1.
    #[test]
    fn should_refuse_a_signature_whose_r_or_s_is_zero_or_not_below_the_order() {
        let public_key = public_key();
        let signature = sign(b"message", &PRIVATE_KEY).expect("expected to sign");
        let (r, s) = signature.split_at(SIGNATURE_SIZE / 2);
        let zero = [0u8; SIGNATURE_SIZE / 2];
        let order = bytes(ORDER);
        let above_the_order = [0xff; SIGNATURE_SIZE / 2];

        for (r, s, label) in [
            (&zero[..], s, "r is zero"),
            (r, &zero[..], "s is zero"),
            (&order[..], s, "r is the order"),
            (r, &order[..], "s is the order"),
            (&above_the_order[..], s, "r is above the order"),
            (r, &above_the_order[..], "s is above the order"),
        ] {
            assert_eq!(
                verify_data_signature(b"message", &[r, s].concat(), &public_key),
                Err(EcdsaP384Error::MalformedSignature),
                "{label}"
            );
        }
    }

    /// A signature with any one bit changed is refused, in `r` and in `s`.
    #[test]
    fn should_refuse_a_signature_with_any_bit_changed() {
        let public_key = public_key();
        let signature = sign(b"message", &PRIVATE_KEY).expect("expected to sign");
        for position in [0, 1, 47, 48, 49, 95] {
            for bit in [0x01, 0x80] {
                let mut altered = signature.clone();
                altered[position] ^= bit;
                assert!(
                    verify_data_signature(b"message", &altered, &public_key).is_err(),
                    "byte {position}, bit {bit:#04x}"
                );
            }
        }
    }

    /// Verification is what meets arbitrary bytes from a state transition. It answers each
    /// with an error and never panics.
    #[test]
    fn should_refuse_arbitrary_keys_and_signatures_without_panicking() {
        let mut rng = StdRng::seed_from_u64(384);
        let public_key = public_key();
        let signature = sign(b"message", &PRIVATE_KEY).expect("expected to sign");
        for _ in 0..64 {
            let mut arbitrary_key = [0u8; PUBLIC_KEY_SIZE];
            rng.fill(&mut arbitrary_key[..]);
            arbitrary_key[0] = COMPRESSED_EVEN_Y | (arbitrary_key[0] & 0x01);
            let mut arbitrary_signature = [0u8; SIGNATURE_SIZE];
            rng.fill(&mut arbitrary_signature[..]);
            // Below the order and in the lower half, so the signature is well formed.
            arbitrary_signature[0] &= 0x7f;
            arbitrary_signature[SIGNATURE_SIZE / 2] &= 0x7f;

            assert_eq!(
                verify_data_signature(b"message", &arbitrary_signature, &public_key),
                Err(EcdsaP384Error::VerifyFailed)
            );
            assert!(verify_data_signature(b"message", &signature, &arbitrary_key).is_err());
            assert!(
                verify_data_signature(b"message", &arbitrary_signature, &arbitrary_key).is_err()
            );
        }
        for filler in [0x00, 0xff] {
            assert!(verify_data_signature(
                b"message",
                &[filler; SIGNATURE_SIZE],
                &[filler; PUBLIC_KEY_SIZE]
            )
            .is_err());
        }
    }
}
