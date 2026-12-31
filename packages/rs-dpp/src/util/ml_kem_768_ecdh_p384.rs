//! The ML-KEM-768 and ECDH P-384 composite key encapsulation mechanism,
//! `id-MLKEM768-ECDH-P384-SHA3-256` of the IETF Composite ML-KEM specification
//! (draft-ietf-lamps-pq-composite-kem): the scheme of ML_KEM_768_ECDH_P384 identity keys.
//!
//! A key is an ML-KEM-768 key and a P-384 key used together. Whoever encapsulates to it makes
//! an ML-KEM-768 shared secret and an ephemeral P-384 key exchange, and hashes both into one 32
//! byte shared secret, so the secret stays hidden while either scheme holds. Nothing is signed:
//! like an ML-KEM key, a composite key cannot authorize a state transition or prove who
//! registered it.
//!
//! Each key and each ciphertext has one encoding, the ML-KEM-768 part followed by the P-384
//! part:
//!
//! - A public key, the encapsulation key, is 1,233 bytes: the 1,184 byte ML-KEM-768
//!   encapsulation key (FIPS 203), then the 49 byte compressed P-384 point (SEC 1: `0x02` or
//!   `0x03` and the x coordinate).
//! - A ciphertext is 1,137 bytes: the 1,088 byte ML-KEM-768 ciphertext, then the 49 byte
//!   compressed ephemeral P-384 point.
//! - A private key is 112 bytes: the 64 byte ML-KEM seed `d || z`, then the 48 byte P-384
//!   scalar.
//!
//! The shared secret is `SHA3-256(mlkemSS || tradSS || tradCT || tradPK || "MLKEM768-P384")`.
//! The specification encodes the P-384 points uncompressed. This encoding differs only there,
//! as the encoding of an ML_DSA_65_ECDSA_P384 key does: the points enter the hash
//! uncompressed, so the shared secret is the specification's, and a key or a ciphertext
//! converts to and from the specification's with public operations.
//!
//! The specification forbids using either half of a composite key by itself or in another key.
//! So the two halves are never handed out separately here, and the key type is one type, not an
//! ML_KEM_768 key beside an ECDSA_P384 key.
//!
//! The shared secret is bound to the key and the ciphertext and to nothing else. A protocol
//! that uses it to encrypt for an identity must bind the identities and the purpose itself: a
//! composite key carries no proof of possession, so the same key can be registered by more than
//! one identity.
//!
//! The scheme comes from `dashcore-crypto` (`dashcore_crypto::ml_kem_ecdh_p384`), the crypto
//! library Dash Core's Rust crates share, so a wallet encapsulates with the code a node checks
//! keys with. What is Platform's stays here: the sizes key data must have and the errors a
//! consensus error is built from. Which key data is an encapsulation key decides consensus from
//! protocol version 16, so the tests below pin keys, ciphertexts, secrets and refusals at this
//! level: a release of the library that behaved otherwise fails them.

use crate::util::ecdsa_p384;
use crate::util::ml_kem::{self, MlKemError};
use dashcore_crypto::ml_kem_ecdh_p384::{
    self as library, MlKem768EcdhP384DecapsulationKey, MlKem768EcdhP384EncapsulationKey,
    MlKem768EcdhP384Error as LibraryError, ML_KEM_768_ECDH_P384_CIPHERTEXT_LEN,
    ML_KEM_768_ECDH_P384_ENCAPSULATION_KEY_LEN, ML_KEM_768_ECDH_P384_ENCAPSULATION_RANDOMNESS_LEN,
    ML_KEM_768_ECDH_P384_SECRET_KEY_LEN, ML_KEM_768_ECDH_P384_SHARED_SECRET_LEN,
};
use rand::{CryptoRng, RngCore};
use thiserror::Error;
use zeroize::Zeroizing;

/// The size of an encoded encapsulation key: the ML-KEM-768 encapsulation key, then the
/// compressed P-384 point.
pub const ENCAPSULATION_KEY_SIZE: usize =
    ml_kem::ML_KEM_768_ENCAPSULATION_KEY_SIZE + ecdsa_p384::PUBLIC_KEY_SIZE;

/// The size of a ciphertext: the ML-KEM-768 ciphertext, then the compressed ephemeral P-384
/// point.
pub const CIPHERTEXT_SIZE: usize = ml_kem::ML_KEM_768_CIPHERTEXT_SIZE + ecdsa_p384::PUBLIC_KEY_SIZE;

/// The size of a private key: the ML-KEM seed, then the P-384 scalar.
pub const PRIVATE_KEY_SIZE: usize = ml_kem::SEED_SIZE + ecdsa_p384::PRIVATE_KEY_SIZE;

/// The size of the secret both sides share.
pub const SHARED_SECRET_SIZE: usize = 32;

/// The size of the randomness one encapsulation consumes: 32 bytes for ML-KEM-768, then 48
/// bytes the ephemeral P-384 scalar is made from.
pub const ENCAPSULATION_RANDOMNESS_SIZE: usize =
    ml_kem::ENCAPSULATION_RANDOMNESS_SIZE + ecdsa_p384::PRIVATE_KEY_SIZE;

// The sizes above are Platform's: key data of any other size is refused. They are built from
// the sizes of the two halves dpp already fixes, and checked against `dashcore-crypto`, so a
// release of it with other sizes fails to build instead of changing what Platform accepts.
const _: () = assert!(ENCAPSULATION_KEY_SIZE == 1233);
const _: () = assert!(CIPHERTEXT_SIZE == 1137);
const _: () = assert!(PRIVATE_KEY_SIZE == 112);
const _: () = assert!(ENCAPSULATION_RANDOMNESS_SIZE == 80);
const _: () = assert!(ENCAPSULATION_KEY_SIZE == ML_KEM_768_ECDH_P384_ENCAPSULATION_KEY_LEN);
const _: () = assert!(CIPHERTEXT_SIZE == ML_KEM_768_ECDH_P384_CIPHERTEXT_LEN);
const _: () = assert!(PRIVATE_KEY_SIZE == ML_KEM_768_ECDH_P384_SECRET_KEY_LEN);
const _: () = assert!(SHARED_SECRET_SIZE == ML_KEM_768_ECDH_P384_SHARED_SECRET_LEN);
const _: () =
    assert!(ENCAPSULATION_RANDOMNESS_SIZE == ML_KEM_768_ECDH_P384_ENCAPSULATION_RANDOMNESS_LEN);

/// Why bytes are not the encapsulation key, the ciphertext or the private key of a composite
/// key.
#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum MlKem768EcdhP384Error {
    /// The encapsulation key does not have the size of an encoded key.
    #[error(
        "the encapsulation key is {0} bytes, an ML-KEM-768 + ECDH P-384 encapsulation key is {ENCAPSULATION_KEY_SIZE} bytes"
    )]
    InvalidEncapsulationKeySize(usize),
    /// The ciphertext does not have the size of a ciphertext.
    #[error(
        "the ciphertext is {0} bytes, an ML-KEM-768 + ECDH P-384 ciphertext is {CIPHERTEXT_SIZE} bytes"
    )]
    InvalidCiphertextSize(usize),
    /// The private key does not have the size of a seed followed by a scalar.
    #[error(
        "the private key is {0} bytes, an ML-KEM-768 + ECDH P-384 private key is {PRIVATE_KEY_SIZE} bytes"
    )]
    InvalidPrivateKeySize(usize),
    /// The ML-KEM-768 half is refused: it fails the encapsulation key check of FIPS 203
    /// section 7.2.
    #[error("ML-KEM-768 half: {0}")]
    MlKem768(MlKemError),
    /// The P-384 half of the encapsulation key does not start with the byte of a compressed
    /// point, or its x coordinate is not that of a point of the curve.
    #[error(
        "P-384 half: the encapsulation key does not end with a compressed point of the P-384 curve"
    )]
    InvalidEncapsulationKeyPoint,
    /// The P-384 half of the ciphertext does not start with the byte of a compressed point, or
    /// its x coordinate is not that of a point of the curve.
    #[error("P-384 half: the ciphertext does not end with a compressed point of the P-384 curve")]
    InvalidCiphertextPoint,
    /// The P-384 half of the private key is zero or not below the order of the curve.
    #[error("P-384 half: the private key does not end with a scalar of the P-384 curve")]
    InvalidPrivateKey,
}

impl From<LibraryError> for MlKem768EcdhP384Error {
    /// The error dpp reports for an error of `dashcore-crypto`, with dpp's own error of the
    /// ML-KEM-768 half. Exhaustive, so an error the library adds does not build until it is
    /// mapped here.
    fn from(error: LibraryError) -> Self {
        match error {
            LibraryError::InvalidEncapsulationKeyLength(size) => {
                MlKem768EcdhP384Error::InvalidEncapsulationKeySize(size)
            }
            LibraryError::InvalidCiphertextLength(size) => {
                MlKem768EcdhP384Error::InvalidCiphertextSize(size)
            }
            LibraryError::MlKem768(error) => MlKem768EcdhP384Error::MlKem768(error.into()),
            LibraryError::InvalidEncapsulationKeyPoint => {
                MlKem768EcdhP384Error::InvalidEncapsulationKeyPoint
            }
            LibraryError::InvalidCiphertextPoint => MlKem768EcdhP384Error::InvalidCiphertextPoint,
            LibraryError::InvalidSecretKey => MlKem768EcdhP384Error::InvalidPrivateKey,
        }
    }
}

/// Reads `private_key` as the private key of a composite key: the 64 byte ML-KEM seed, then
/// the 48 byte P-384 scalar. The one place that decides what size such a private key has, for
/// every caller that is handed one as a slice.
pub fn private_key_from_slice(
    private_key: &[u8],
) -> Result<&[u8; PRIVATE_KEY_SIZE], MlKem768EcdhP384Error> {
    private_key
        .try_into()
        .map_err(|_| MlKem768EcdhP384Error::InvalidPrivateKeySize(private_key.len()))
}

/// Whether `encapsulation_key` is an encoded encapsulation key, which a key must be before
/// anything is encapsulated to it: 1,233 bytes whose first 1,184 pass the encapsulation key
/// check of FIPS 203 section 7.2 (every coefficient below the modulus) and whose last 49 are a
/// compressed point of the P-384 curve. The size is checked first, then the ML-KEM-768 half,
/// then the point.
///
/// This is the check a node makes when an identity adds a key of the type. It returns an error
/// for every input and never panics.
///
/// A key that passes is not thereby one anyone holds the private key of: no check on public
/// bytes can show that.
#[inline(never)]
pub fn validate_encapsulation_key(encapsulation_key: &[u8]) -> Result<(), MlKem768EcdhP384Error> {
    library::validate_encapsulation_key(encapsulation_key).map_err(MlKem768EcdhP384Error::from)
}

/// The encoded encapsulation key of `private_key`, whose scalar must be between 1 and the order
/// of the curve less 1. Every seed is an ML-KEM-768 key.
///
/// Like every function here that expands a key or runs the scheme, it is `#[inline(never)]`, so
/// its frame is given back when it returns and a `match` over key types does not carry it in
/// every arm: a wasm32 module has 1 MiB of stack in all.
#[inline(never)]
pub fn encapsulation_key_from_private_key(
    private_key: &[u8; PRIVATE_KEY_SIZE],
) -> Result<Vec<u8>, MlKem768EcdhP384Error> {
    Ok(MlKem768EcdhP384DecapsulationKey::from_bytes(private_key)?
        .encapsulation_key()
        .to_bytes()
        .to_vec())
}

/// Makes a shared secret for the holder of `encapsulation_key`, with randomness drawn from
/// `rng`. Returns the ciphertext to send and the secret to keep, which is wiped when dropped.
///
/// The key is checked first, as [`validate_encapsulation_key`] does.
pub fn encapsulate<R: RngCore + CryptoRng>(
    encapsulation_key: &[u8],
    rng: &mut R,
) -> Result<(Vec<u8>, Zeroizing<[u8; SHARED_SECRET_SIZE]>), MlKem768EcdhP384Error> {
    let mut randomness = Zeroizing::new([0u8; ENCAPSULATION_RANDOMNESS_SIZE]);
    rng.fill_bytes(randomness.as_mut_slice());
    encapsulate_deterministic(encapsulation_key, &randomness)
}

/// Makes a shared secret for the holder of `encapsulation_key` from the randomness given: 32
/// bytes for `ML-KEM.Encaps_internal`, then 48 bytes `c` that give the ephemeral P-384 scalar
/// `(c mod (n - 1)) + 1`, `n` being the order of the curve. Returns the ciphertext to send and
/// the secret to keep.
///
/// `randomness` decides the secret. It must be 80 fresh bytes of a cryptographic random source,
/// used once and never revealed: whoever learns it learns the secret. Prefer [`encapsulate`];
/// this is for a caller whose random source is not a Rust one, and for test vectors.
///
/// The key is checked first, as [`validate_encapsulation_key`] does.
#[inline(never)]
pub fn encapsulate_deterministic(
    encapsulation_key: &[u8],
    randomness: &[u8; ENCAPSULATION_RANDOMNESS_SIZE],
) -> Result<(Vec<u8>, Zeroizing<[u8; SHARED_SECRET_SIZE]>), MlKem768EcdhP384Error> {
    let (ciphertext, shared_secret) =
        MlKem768EcdhP384EncapsulationKey::from_bytes(encapsulation_key)?
            .encapsulate_deterministic(randomness);
    Ok((ciphertext.to_vec(), shared_secret))
}

/// The shared secret `ciphertext` carries for the key pair of `private_key`.
///
/// The size of the ciphertext is checked, and that its P-384 half is a compressed point of the
/// curve. A ciphertext that was made for another key, or was altered to another point or in
/// its ML-KEM-768 half, gives a secret too, one that matches nobody else's, with no error to
/// tell it apart: it shows when what the secret keys fails to decrypt.
#[inline(never)]
pub fn decapsulate(
    ciphertext: &[u8],
    private_key: &[u8; PRIVATE_KEY_SIZE],
) -> Result<Zeroizing<[u8; SHARED_SECRET_SIZE]>, MlKem768EcdhP384Error> {
    Ok(MlKem768EcdhP384DecapsulationKey::from_bytes(private_key)?.decapsulate(ciphertext)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::ml_kem::MlKemParameterSet;
    use dashcore::hashes::sha256;
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    /// The seed `07…07` followed by the scalar `07…07`.
    const PRIVATE_KEY: [u8; PRIVATE_KEY_SIZE] = [7; PRIVATE_KEY_SIZE];

    const RANDOMNESS: [u8; ENCAPSULATION_RANDOMNESS_SIZE] = [9; ENCAPSULATION_RANDOMNESS_SIZE];

    /// The SHA-256 of the ciphertext [`RANDOMNESS`] gives for the key of [`PRIVATE_KEY`].
    const CIPHERTEXT_SHA256: &str =
        "b60676a9189d53b562fa0cf8862d772c168cb9fd914edf0868a4453d77210df0";

    /// The shared secret of that ciphertext.
    const SHARED_SECRET: &str = "0ddb7e9ac94decc617c47d9327f349a426384253219d904cfaba9d987a197148";

    /// The SHA-256 of the encapsulation key of [`PRIVATE_KEY`], as OpenSSL 4.1.0 gives it: the
    /// key of `openssl genpkey -algorithm ML-KEM-768 -pkeyopt hexseed:0707…07`, then the
    /// compressed point `openssl ec -pubout -conv_form compressed` gives for the scalar.
    const ENCAPSULATION_KEY_SHA256: &str =
        "f9cd25f0bb1d06cff39795d7e02a85fd6c62632b5fbf887568d6aab373a1141f";

    /// The modulus of ML-KEM, `q`. A coefficient is 12 bits and must be below it.
    const MODULUS: u16 = 3329;

    fn encapsulation_key() -> Vec<u8> {
        encapsulation_key_from_private_key(&PRIVATE_KEY).expect("expected an encapsulation key")
    }

    /// Writes `coefficient` as the first 12 bit coefficient of the ML-KEM-768 half.
    fn set_first_coefficient(encapsulation_key: &mut [u8], coefficient: u16) {
        encapsulation_key[0] = (coefficient & 0xff) as u8;
        encapsulation_key[1] = (encapsulation_key[1] & 0xf0) | (coefficient >> 8) as u8;
    }

    #[test]
    fn should_read_only_a_112_byte_private_key() {
        assert_eq!(
            private_key_from_slice(&PRIVATE_KEY).expect("expected a private key"),
            &PRIVATE_KEY
        );
        for size in [0, 32, 48, 64, 80, 111, 113] {
            assert_eq!(
                private_key_from_slice(&vec![7; size]),
                Err(MlKem768EcdhP384Error::InvalidPrivateKeySize(size)),
                "{size} bytes"
            );
        }
    }

    /// The encapsulation key is the ML-KEM-768 key of the seed followed by the P-384 point of
    /// the scalar, each as its own scheme derives it.
    #[test]
    fn should_derive_each_half_of_the_encapsulation_key_as_its_own_scheme_does() {
        let encapsulation_key = encapsulation_key();
        assert_eq!(encapsulation_key.len(), ENCAPSULATION_KEY_SIZE);
        assert_eq!(validate_encapsulation_key(&encapsulation_key), Ok(()));
        assert_eq!(
            encapsulation_key[..ml_kem::ML_KEM_768_ENCAPSULATION_KEY_SIZE],
            ml_kem::encapsulation_key_from_seed(MlKemParameterSet::MlKem768, &[7; 64])[..]
        );
        assert_eq!(
            encapsulation_key[ml_kem::ML_KEM_768_ENCAPSULATION_KEY_SIZE..],
            ecdsa_p384::public_key_from_private_key(&[7; 48]).expect("expected a P-384 key")[..]
        );
    }

    /// Pins the encapsulation key of a private key to the one OpenSSL derives: a release of the
    /// library that derived either half differently would make wallets disagree with each
    /// other and fails here.
    #[test]
    fn should_keep_the_encapsulation_key_of_a_private_key() {
        assert_eq!(
            sha256::Hash::hash(&encapsulation_key()).to_string(),
            ENCAPSULATION_KEY_SHA256
        );
    }

    #[test]
    fn should_refuse_an_encapsulation_key_of_the_wrong_size() {
        // An ML-KEM-768 key alone, a P-384 key alone, a byte short and a byte long, and an
        // ML-KEM-1024 key.
        for size in [0, 49, 1184, 1232, 1234, 1568] {
            assert_eq!(
                validate_encapsulation_key(&vec![0x02; size]),
                Err(MlKem768EcdhP384Error::InvalidEncapsulationKeySize(size)),
                "{size} bytes"
            );
        }
    }

    /// The modulus check of FIPS 203 section 7.2 on the first half: 3328 is the largest
    /// coefficient a key may hold and 3329 the smallest it may not.
    #[test]
    fn should_refuse_an_ml_kem_768_half_with_a_coefficient_that_is_not_below_the_modulus() {
        let mut encapsulation_key = encapsulation_key();
        set_first_coefficient(&mut encapsulation_key, MODULUS - 1);
        assert_eq!(validate_encapsulation_key(&encapsulation_key), Ok(()));
        for coefficient in [MODULUS, MODULUS + 1, 0xfff] {
            set_first_coefficient(&mut encapsulation_key, coefficient);
            assert_eq!(
                validate_encapsulation_key(&encapsulation_key),
                Err(MlKem768EcdhP384Error::MlKem768(
                    MlKemError::InvalidEncapsulationKey
                )),
                "coefficient {coefficient}"
            );
        }
    }

    /// The second half must be a compressed point of the curve: not an uncompressed or a
    /// compact encoding, not the encoding of the point at infinity, and not an x coordinate no
    /// point has.
    #[test]
    fn should_refuse_a_p384_half_that_is_not_a_compressed_point_of_the_curve() {
        let point_at = ml_kem::ML_KEM_768_ENCAPSULATION_KEY_SIZE;
        for first_byte in [0x00, 0x04, 0x05, 0x06] {
            let mut encapsulation_key = encapsulation_key();
            encapsulation_key[point_at] = first_byte;
            assert_eq!(
                validate_encapsulation_key(&encapsulation_key),
                Err(MlKem768EcdhP384Error::InvalidEncapsulationKeyPoint),
                "first byte {first_byte:#04x}"
            );
        }

        // An x coordinate that is not below the modulus of the field, and one below it that no
        // point of the curve has.
        let mut encapsulation_key = encapsulation_key();
        encapsulation_key[point_at + 1..].fill(0xff);
        assert_eq!(
            validate_encapsulation_key(&encapsulation_key),
            Err(MlKem768EcdhP384Error::InvalidEncapsulationKeyPoint)
        );
        let off_the_curve = (0u8..=255)
            .map(|last_byte| {
                let mut encapsulation_key = encapsulation_key.clone();
                encapsulation_key[point_at + 1..].fill(0);
                encapsulation_key[ENCAPSULATION_KEY_SIZE - 1] = last_byte;
                validate_encapsulation_key(&encapsulation_key)
            })
            .filter(|result| *result == Err(MlKem768EcdhP384Error::InvalidEncapsulationKeyPoint))
            .count();
        // About half of all x coordinates are those of a point.
        assert!((64..=192).contains(&off_the_curve), "{off_the_curve}");
    }

    /// A key whose halves are both wrong is refused for its ML-KEM-768 half: the order of the
    /// checks is part of what the consensus error says.
    #[test]
    fn should_refuse_the_ml_kem_768_half_before_the_p384_half() {
        let mut encapsulation_key = encapsulation_key();
        set_first_coefficient(&mut encapsulation_key, MODULUS);
        encapsulation_key[ml_kem::ML_KEM_768_ENCAPSULATION_KEY_SIZE] = 0x04;
        assert_eq!(
            validate_encapsulation_key(&encapsulation_key),
            Err(MlKem768EcdhP384Error::MlKem768(
                MlKemError::InvalidEncapsulationKey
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
            private_key[ml_kem::SEED_SIZE..].copy_from_slice(&scalar);
            assert_eq!(
                encapsulation_key_from_private_key(&private_key),
                Err(MlKem768EcdhP384Error::InvalidPrivateKey)
            );
            assert_eq!(
                decapsulate(&[0; CIPHERTEXT_SIZE], &private_key),
                Err(MlKem768EcdhP384Error::InvalidPrivateKey)
            );
        }
    }

    /// Validation is what meets arbitrary bytes from a state transition. It answers each with
    /// an error and never panics.
    #[test]
    fn should_refuse_arbitrary_bytes_without_panicking() {
        for filler in [0x00, 0x01, 0x7f, 0xff] {
            assert!(validate_encapsulation_key(&[filler; ENCAPSULATION_KEY_SIZE]).is_err());
        }
    }

    /// The text of each error is what a consensus error for refused key data carries.
    #[test]
    fn should_keep_the_text_of_each_error() {
        assert_eq!(
            MlKem768EcdhP384Error::InvalidEncapsulationKeySize(5).to_string(),
            "the encapsulation key is 5 bytes, an ML-KEM-768 + ECDH P-384 encapsulation key is 1233 bytes"
        );
        assert_eq!(
            MlKem768EcdhP384Error::MlKem768(MlKemError::InvalidEncapsulationKey).to_string(),
            "ML-KEM-768 half: the encapsulation key holds a coefficient that is not below the modulus"
        );
        assert_eq!(
            MlKem768EcdhP384Error::InvalidEncapsulationKeyPoint.to_string(),
            "P-384 half: the encapsulation key does not end with a compressed point of the P-384 curve"
        );
    }

    /// The pinned ciphertext and shared secret of a private key and a randomness. The library
    /// checks the same values against OpenSSL 4.1.0 for each half and Python's SHA3-256 for
    /// the combiner, and decapsulates the test vector of the specification. A release that
    /// encapsulated or combined differently would leave wallets unable to read each other's
    /// ciphertexts, and fails here.
    #[test]
    fn should_keep_the_ciphertext_and_the_shared_secret_of_a_private_key_and_a_randomness() {
        let (ciphertext, sent) = encapsulate_deterministic(&encapsulation_key(), &RANDOMNESS)
            .expect("expected to encapsulate");
        assert_eq!(ciphertext.len(), CIPHERTEXT_SIZE);
        assert_eq!(
            sha256::Hash::hash(&ciphertext).to_string(),
            CIPHERTEXT_SHA256
        );
        assert_eq!(hex::encode(*sent), SHARED_SECRET);
        assert_eq!(decapsulate(&ciphertext, &PRIVATE_KEY), Ok(sent));
    }

    #[test]
    fn should_share_the_secret_of_a_ciphertext_with_the_holder_of_the_private_key() {
        let mut rng = StdRng::seed_from_u64(13);
        let first = encapsulate(&encapsulation_key(), &mut rng).expect("expected to encapsulate");
        let second = encapsulate(&encapsulation_key(), &mut rng).expect("expected to encapsulate");
        assert_eq!(decapsulate(&first.0, &PRIVATE_KEY), Ok(first.1.clone()));
        // Each encapsulation draws new randomness.
        assert_ne!(first.0, second.0);
        assert_ne!(first.1, second.1);
    }

    /// A ciphertext for another key, or one altered in either half, gives a secret that is not
    /// the sender's, or an error when its P-384 half is no longer a point.
    #[test]
    fn should_give_another_secret_for_a_ciphertext_that_is_not_the_keys_own() {
        let (ciphertext, sent) = encapsulate_deterministic(&encapsulation_key(), &RANDOMNESS)
            .expect("expected to encapsulate");

        let with_another_key =
            decapsulate(&ciphertext, &[8; PRIVATE_KEY_SIZE]).expect("expected a secret");
        assert_ne!(with_another_key, sent);

        let mut ml_kem_altered = ciphertext.clone();
        ml_kem_altered[100] ^= 0x01;
        assert_ne!(
            decapsulate(&ml_kem_altered, &PRIVATE_KEY).expect("expected a secret"),
            sent
        );

        // The point with the other y coordinate is a point of the curve, and another one.
        let mut p384_altered = ciphertext.clone();
        p384_altered[ml_kem::ML_KEM_768_CIPHERTEXT_SIZE] ^= 0x01;
        assert_ne!(
            decapsulate(&p384_altered, &PRIVATE_KEY).expect("expected a secret"),
            sent
        );

        let mut not_a_point = ciphertext.clone();
        not_a_point[ml_kem::ML_KEM_768_CIPHERTEXT_SIZE] = 0x04;
        assert_eq!(
            decapsulate(&not_a_point, &PRIVATE_KEY),
            Err(MlKem768EcdhP384Error::InvalidCiphertextPoint)
        );
    }

    #[test]
    fn should_refuse_a_ciphertext_of_the_wrong_size() {
        // An ML-KEM-768 ciphertext alone, a byte short and a byte long.
        for size in [0, 1088, 1136, 1138] {
            assert_eq!(
                decapsulate(&vec![0x02; size], &PRIVATE_KEY),
                Err(MlKem768EcdhP384Error::InvalidCiphertextSize(size)),
                "{size} bytes"
            );
        }
    }

    /// Nothing is encapsulated to a key that fails its checks.
    #[test]
    fn should_refuse_to_encapsulate_to_a_key_that_is_not_an_encapsulation_key() {
        let mut encapsulation_key = encapsulation_key();
        encapsulation_key[ml_kem::ML_KEM_768_ENCAPSULATION_KEY_SIZE] = 0x04;
        assert_eq!(
            encapsulate_deterministic(&encapsulation_key, &RANDOMNESS).map(|_| ()),
            Err(MlKem768EcdhP384Error::InvalidEncapsulationKeyPoint)
        );
        assert_eq!(
            encapsulate_deterministic(&[0; 1184], &RANDOMNESS).map(|_| ()),
            Err(MlKem768EcdhP384Error::InvalidEncapsulationKeySize(1184))
        );
    }

    /// Each error of the library becomes the dpp error a consensus error is built from.
    #[test]
    fn should_read_each_library_error_as_the_error_dpp_reports() {
        use dashcore_crypto::ml_kem::MlKemError as LibraryMlKemError;
        for (library_error, error) in [
            (
                LibraryError::InvalidEncapsulationKeyLength(5),
                MlKem768EcdhP384Error::InvalidEncapsulationKeySize(5),
            ),
            (
                LibraryError::InvalidCiphertextLength(6),
                MlKem768EcdhP384Error::InvalidCiphertextSize(6),
            ),
            (
                LibraryError::MlKem768(LibraryMlKemError::InvalidEncapsulationKey),
                MlKem768EcdhP384Error::MlKem768(MlKemError::InvalidEncapsulationKey),
            ),
            (
                LibraryError::InvalidEncapsulationKeyPoint,
                MlKem768EcdhP384Error::InvalidEncapsulationKeyPoint,
            ),
            (
                LibraryError::InvalidCiphertextPoint,
                MlKem768EcdhP384Error::InvalidCiphertextPoint,
            ),
            (
                LibraryError::InvalidSecretKey,
                MlKem768EcdhP384Error::InvalidPrivateKey,
            ),
        ] {
            assert_eq!(MlKem768EcdhP384Error::from(library_error), error);
        }
    }
}
