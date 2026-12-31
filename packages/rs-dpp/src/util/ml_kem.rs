//! ML-KEM-768 and ML-KEM-1024 (FIPS 203), the key encapsulation mechanisms of ML_KEM_768 and
//! ML_KEM_1024 identity keys.
//!
//! A key encapsulation mechanism lets anyone who has a public key, the encapsulation key, agree
//! on a 32 byte shared secret with the holder of the private key: [`encapsulate`] makes the
//! secret and a ciphertext, and [`decapsulate`] turns the ciphertext back into the secret. The
//! secret then keys a symmetric cipher. Nothing is signed, so an ML-KEM key cannot authorize a
//! state transition or prove who registered it.
//!
//! The private key is the 64 byte seed (`d || z`) that `ML-KEM.KeyGen_internal` expands into
//! the key pair, the form FIPS 203 recommends storing. It is twice the size of the private key
//! of every other key type.
//!
//! The shared secret is bound to the encapsulation key and to nothing else. A protocol that
//! uses it to encrypt for an identity must bind the identities and the purpose itself, for
//! example in the key derivation that follows: an ML-KEM identity key carries no proof of
//! possession, so the same encapsulation key can be registered by more than one identity.
//!
//! The scheme comes from `dashcore-crypto` (`dashcore_crypto::ml_kem`), the crypto library Dash
//! Core's Rust crates share, so a wallet encapsulates with the code a node checks keys with.
//! What is Platform's stays here: the sizes key data must have and the errors a consensus error
//! is built from. Which key data is an encapsulation key decides consensus from protocol
//! version 16, so the tests below pin keys, ciphertexts, secrets and refusals at this level: a
//! release of the library that behaved otherwise fails them.

use crate::ProtocolError;
use dashcore_crypto::ml_kem::{
    self as library, MlKemError as LibraryError, MlKemParameterSet as LibraryParameterSet,
    ML_KEM_1024_CIPHERTEXT_LEN, ML_KEM_1024_ENCAPSULATION_KEY_LEN, ML_KEM_768_CIPHERTEXT_LEN,
    ML_KEM_768_ENCAPSULATION_KEY_LEN, ML_KEM_ENCAPSULATION_RANDOMNESS_LEN, ML_KEM_SEED_LEN,
    ML_KEM_SHARED_SECRET_LEN,
};
use rand::{CryptoRng, RngCore};
use thiserror::Error;

/// The size of an encoded ML-KEM-768 encapsulation key.
pub const ML_KEM_768_ENCAPSULATION_KEY_SIZE: usize = 1184;

/// The size of an encoded ML-KEM-1024 encapsulation key.
pub const ML_KEM_1024_ENCAPSULATION_KEY_SIZE: usize = 1568;

/// The size of an ML-KEM-768 ciphertext.
pub const ML_KEM_768_CIPHERTEXT_SIZE: usize = 1088;

/// The size of an ML-KEM-1024 ciphertext.
pub const ML_KEM_1024_CIPHERTEXT_SIZE: usize = 1568;

/// The size of the secret both sides share, for every parameter set.
pub const SHARED_SECRET_SIZE: usize = 32;

/// The size of an ML-KEM private key, for every parameter set: the seed its key pair is
/// expanded from.
pub const SEED_SIZE: usize = 64;

/// The size of the randomness one encapsulation consumes.
pub const ENCAPSULATION_RANDOMNESS_SIZE: usize = 32;

// The sizes above are Platform's: key data of any other size is refused. They are written out
// here rather than taken from `dashcore-crypto`, so a release of it with other sizes fails to
// build instead of changing what Platform accepts.
const _: () = assert!(ML_KEM_768_ENCAPSULATION_KEY_SIZE == ML_KEM_768_ENCAPSULATION_KEY_LEN);
const _: () = assert!(ML_KEM_1024_ENCAPSULATION_KEY_SIZE == ML_KEM_1024_ENCAPSULATION_KEY_LEN);
const _: () = assert!(ML_KEM_768_CIPHERTEXT_SIZE == ML_KEM_768_CIPHERTEXT_LEN);
const _: () = assert!(ML_KEM_1024_CIPHERTEXT_SIZE == ML_KEM_1024_CIPHERTEXT_LEN);
const _: () = assert!(SHARED_SECRET_SIZE == ML_KEM_SHARED_SECRET_LEN);
const _: () = assert!(SEED_SIZE == ML_KEM_SEED_LEN);
const _: () = assert!(ENCAPSULATION_RANDOMNESS_SIZE == ML_KEM_ENCAPSULATION_RANDOMNESS_LEN);

/// Which ML-KEM parameter set a key belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MlKemParameterSet {
    /// ML-KEM-768, security category 3.
    MlKem768,
    /// ML-KEM-1024, security category 5.
    MlKem1024,
}

impl MlKemParameterSet {
    /// The size of an encoded encapsulation key of the parameter set.
    pub const fn encapsulation_key_size(&self) -> usize {
        match self {
            MlKemParameterSet::MlKem768 => ML_KEM_768_ENCAPSULATION_KEY_SIZE,
            MlKemParameterSet::MlKem1024 => ML_KEM_1024_ENCAPSULATION_KEY_SIZE,
        }
    }

    /// The size of a ciphertext of the parameter set.
    pub const fn ciphertext_size(&self) -> usize {
        match self {
            MlKemParameterSet::MlKem768 => ML_KEM_768_CIPHERTEXT_SIZE,
            MlKemParameterSet::MlKem1024 => ML_KEM_1024_CIPHERTEXT_SIZE,
        }
    }

    /// The library's name for the parameter set.
    const fn to_library(self) -> LibraryParameterSet {
        match self {
            MlKemParameterSet::MlKem768 => LibraryParameterSet::MlKem768,
            MlKemParameterSet::MlKem1024 => LibraryParameterSet::MlKem1024,
        }
    }
}

/// Why bytes are not an ML-KEM encapsulation key or ciphertext.
#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum MlKemError {
    /// The encapsulation key does not have the size of an encoded key: the type check of FIPS
    /// 203 section 7.2.
    #[error("the encapsulation key is {got} bytes, an encapsulation key of the parameter set is {expected} bytes")]
    InvalidEncapsulationKeySize {
        /// The size of an encapsulation key of the parameter set.
        expected: usize,
        /// The size of the bytes given.
        got: usize,
    },
    /// The encapsulation key has the right size and holds a coefficient that is not below the
    /// modulus, so decoding and encoding it again gives other bytes: the modulus check of FIPS
    /// 203 section 7.2.
    #[error("the encapsulation key holds a coefficient that is not below the modulus")]
    InvalidEncapsulationKey,
    /// The ciphertext does not have the size of a ciphertext of the parameter set.
    #[error(
        "the ciphertext is {got} bytes, a ciphertext of the parameter set is {expected} bytes"
    )]
    InvalidCiphertextSize {
        /// The size of a ciphertext of the parameter set.
        expected: usize,
        /// The size of the bytes given.
        got: usize,
    },
}

impl From<LibraryError> for MlKemError {
    /// The error dpp reports for an error of `dashcore-crypto`, so a consensus error built from
    /// one has the text it had before the scheme moved there.
    fn from(error: LibraryError) -> Self {
        match error {
            LibraryError::InvalidEncapsulationKeyLength { expected, got } => {
                MlKemError::InvalidEncapsulationKeySize { expected, got }
            }
            LibraryError::InvalidEncapsulationKey => MlKemError::InvalidEncapsulationKey,
            LibraryError::InvalidCiphertextLength { expected, got } => {
                MlKemError::InvalidCiphertextSize { expected, got }
            }
        }
    }
}

/// Reads `private_key` as the seed of an ML-KEM key. The one place that decides what size a
/// private key of the types has, for every caller that is handed one as a slice.
pub fn seed_from_private_key(private_key: &[u8]) -> Result<&[u8; SEED_SIZE], ProtocolError> {
    private_key
        .try_into()
        .map_err(|_| ProtocolError::PrivateKeyWrongSizeError {
            expected: SEED_SIZE as u32,
            got: private_key.len() as u32,
        })
}

/// The encapsulation key check of FIPS 203 section 7.2, which a key must pass before anything
/// is encapsulated to it: the key has the size of its parameter set (the type check), and
/// decoding its coefficients and encoding them again gives the same bytes, so every coefficient
/// is below the modulus (the modulus check).
///
/// A key that passes is not thereby one that `ML-KEM.KeyGen` made, or one whose private key
/// anyone holds: no check on public bytes can show that.
pub fn validate_encapsulation_key(
    parameter_set: MlKemParameterSet,
    encapsulation_key: &[u8],
) -> Result<(), MlKemError> {
    library::validate_encapsulation_key(parameter_set.to_library(), encapsulation_key)
        .map_err(MlKemError::from)
}

/// The encoded encapsulation key of the key pair `seed` expands into.
pub fn encapsulation_key_from_seed(
    parameter_set: MlKemParameterSet,
    seed: &[u8; SEED_SIZE],
) -> Vec<u8> {
    library::encapsulation_key_from_seed(parameter_set.to_library(), seed)
}

/// Makes a shared secret for the holder of `encapsulation_key`, with randomness drawn from
/// `rng`: `ML-KEM.Encaps`. Returns the ciphertext to send and the secret to keep.
///
/// The key is checked first, as [`validate_encapsulation_key`] does.
pub fn encapsulate<R: RngCore + CryptoRng>(
    parameter_set: MlKemParameterSet,
    encapsulation_key: &[u8],
    rng: &mut R,
) -> Result<(Vec<u8>, [u8; SHARED_SECRET_SIZE]), MlKemError> {
    let mut randomness = [0u8; ENCAPSULATION_RANDOMNESS_SIZE];
    rng.fill_bytes(&mut randomness);
    encapsulate_deterministic(parameter_set, encapsulation_key, &randomness)
}

/// Makes a shared secret for the holder of `encapsulation_key` from the randomness given:
/// `ML-KEM.Encaps_internal`. Returns the ciphertext to send and the secret to keep.
///
/// `randomness` decides the secret. It must be 32 fresh bytes of a cryptographic random source,
/// used once and never revealed: whoever learns it learns the secret. Prefer [`encapsulate`];
/// this is for a caller whose random source is not a Rust one, and for test vectors.
///
/// The key is checked first, as [`validate_encapsulation_key`] does.
pub fn encapsulate_deterministic(
    parameter_set: MlKemParameterSet,
    encapsulation_key: &[u8],
    randomness: &[u8; ENCAPSULATION_RANDOMNESS_SIZE],
) -> Result<(Vec<u8>, [u8; SHARED_SECRET_SIZE]), MlKemError> {
    let (ciphertext, shared_secret) = library::encapsulate_deterministic(
        parameter_set.to_library(),
        encapsulation_key,
        randomness,
    )?;
    Ok((ciphertext, *shared_secret))
}

/// The shared secret `ciphertext` carries for the key pair `seed` expands into:
/// `ML-KEM.Decaps`.
///
/// Only the size of the ciphertext is checked. A ciphertext that was made for another key, or
/// was altered, gives a secret too, one that matches nobody else's: the scheme rejects
/// implicitly, so that a wrong ciphertext cannot be told from a right one here. It shows when
/// what the secret keys fails to decrypt.
pub fn decapsulate(
    parameter_set: MlKemParameterSet,
    ciphertext: &[u8],
    seed: &[u8; SEED_SIZE],
) -> Result<[u8; SHARED_SECRET_SIZE], MlKemError> {
    let shared_secret = library::decapsulate(parameter_set.to_library(), ciphertext, seed)?;
    Ok(*shared_secret)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::hash::hash_double;
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    const SEED: [u8; SEED_SIZE] = [7; SEED_SIZE];
    const RANDOMNESS: [u8; ENCAPSULATION_RANDOMNESS_SIZE] = [9; ENCAPSULATION_RANDOMNESS_SIZE];
    const PARAMETER_SETS: [MlKemParameterSet; 2] =
        [MlKemParameterSet::MlKem768, MlKemParameterSet::MlKem1024];

    /// The modulus of ML-KEM, `q`. A coefficient is 12 bits and must be below it.
    const MODULUS: u16 = 3329;

    /// Writes `coefficient` as the first 12 bit coefficient of an encoded encapsulation key.
    fn set_first_coefficient(encapsulation_key: &mut [u8], coefficient: u16) {
        encapsulation_key[0] = (coefficient & 0xff) as u8;
        encapsulation_key[1] = (encapsulation_key[1] & 0xf0) | (coefficient >> 8) as u8;
    }

    #[test]
    fn should_read_only_a_64_byte_private_key_as_a_seed() {
        assert_eq!(
            seed_from_private_key(&SEED).expect("expected a seed"),
            &SEED
        );
        for size in [0, 32, 63, 65, 128] {
            assert!(
                matches!(
                    seed_from_private_key(&vec![7; size]),
                    Err(ProtocolError::PrivateKeyWrongSizeError { expected: 64, got })
                        if got as usize == size
                ),
                "{size} bytes"
            );
        }
    }

    #[test]
    fn should_derive_an_encapsulation_key_of_the_encoded_size_that_passes_the_check() {
        assert_eq!(MlKemParameterSet::MlKem768.encapsulation_key_size(), 1184);
        assert_eq!(MlKemParameterSet::MlKem1024.encapsulation_key_size(), 1568);
        for parameter_set in PARAMETER_SETS {
            let encapsulation_key = encapsulation_key_from_seed(parameter_set, &SEED);
            assert_eq!(
                encapsulation_key.len(),
                parameter_set.encapsulation_key_size()
            );
            assert_eq!(
                validate_encapsulation_key(parameter_set, &encapsulation_key),
                Ok(())
            );
        }
    }

    #[test]
    fn should_share_the_secret_of_a_ciphertext_with_the_holder_of_the_seed() {
        for parameter_set in PARAMETER_SETS {
            let encapsulation_key = encapsulation_key_from_seed(parameter_set, &SEED);
            let (ciphertext, sent) = encapsulate(
                parameter_set,
                &encapsulation_key,
                &mut StdRng::seed_from_u64(203),
            )
            .expect("expected to encapsulate");
            assert_eq!(ciphertext.len(), parameter_set.ciphertext_size());
            assert_eq!(
                decapsulate(parameter_set, &ciphertext, &SEED),
                Ok(sent),
                "{parameter_set:?}"
            );
        }
    }

    #[test]
    fn should_draw_new_randomness_for_each_encapsulation() {
        let mut rng = StdRng::seed_from_u64(203);
        for parameter_set in PARAMETER_SETS {
            let encapsulation_key = encapsulation_key_from_seed(parameter_set, &SEED);
            let first = encapsulate(parameter_set, &encapsulation_key, &mut rng)
                .expect("expected to encapsulate");
            let second = encapsulate(parameter_set, &encapsulation_key, &mut rng)
                .expect("expected to encapsulate");
            assert_ne!(first.0, second.0);
            assert_ne!(first.1, second.1);
        }
    }

    /// Decapsulation rejects implicitly: a ciphertext for another key, or an altered one, gives
    /// a secret that is not the sender's, and no error to tell the two cases apart by.
    #[test]
    fn should_give_another_secret_for_a_ciphertext_that_is_not_the_keys_own() {
        for parameter_set in PARAMETER_SETS {
            let encapsulation_key = encapsulation_key_from_seed(parameter_set, &SEED);
            let (ciphertext, sent) =
                encapsulate_deterministic(parameter_set, &encapsulation_key, &RANDOMNESS)
                    .expect("expected to encapsulate");

            let with_another_seed = decapsulate(parameter_set, &ciphertext, &[8; SEED_SIZE])
                .expect("expected a secret");
            assert_ne!(with_another_seed, sent);

            let mut altered = ciphertext.clone();
            altered[100] ^= 0x01;
            let of_altered =
                decapsulate(parameter_set, &altered, &SEED).expect("expected a secret");
            assert_ne!(of_altered, sent);
        }
    }

    #[test]
    fn should_refuse_an_encapsulation_key_or_a_ciphertext_of_the_wrong_size() {
        for parameter_set in PARAMETER_SETS {
            let encapsulation_key = encapsulation_key_from_seed(parameter_set, &SEED);
            let expected = parameter_set.encapsulation_key_size();
            for got in [0, 20, 33, expected - 1, expected + 1] {
                let bytes = vec![0u8; got];
                let error = MlKemError::InvalidEncapsulationKeySize { expected, got };
                assert_eq!(
                    validate_encapsulation_key(parameter_set, &bytes),
                    Err(error)
                );
                assert_eq!(
                    encapsulate_deterministic(parameter_set, &bytes, &RANDOMNESS),
                    Err(error)
                );
            }

            let (ciphertext, _) =
                encapsulate_deterministic(parameter_set, &encapsulation_key, &RANDOMNESS)
                    .expect("expected to encapsulate");
            let expected = parameter_set.ciphertext_size();
            for got in [0, expected - 1, expected + 1] {
                let mut bytes = ciphertext.clone();
                bytes.resize(got, 0);
                assert_eq!(
                    decapsulate(parameter_set, &bytes, &SEED),
                    Err(MlKemError::InvalidCiphertextSize { expected, got })
                );
            }
        }
    }

    /// A key of one parameter set is not a key of the other: the sizes differ.
    #[test]
    fn should_refuse_an_encapsulation_key_of_the_other_parameter_set() {
        let key_768 = encapsulation_key_from_seed(MlKemParameterSet::MlKem768, &SEED);
        let key_1024 = encapsulation_key_from_seed(MlKemParameterSet::MlKem1024, &SEED);
        assert_eq!(
            validate_encapsulation_key(MlKemParameterSet::MlKem1024, &key_768),
            Err(MlKemError::InvalidEncapsulationKeySize {
                expected: 1568,
                got: 1184
            })
        );
        assert_eq!(
            validate_encapsulation_key(MlKemParameterSet::MlKem768, &key_1024),
            Err(MlKemError::InvalidEncapsulationKeySize {
                expected: 1184,
                got: 1568
            })
        );
    }

    /// The modulus check of FIPS 203 section 7.2. Each coefficient of the key is 12 bits and
    /// must be below `q` = 3329, so 3328 is the largest a key may hold and 3329 the smallest
    /// it may not: such a key would decode to the same polynomial as another, valid one.
    #[test]
    fn should_refuse_an_encapsulation_key_with_a_coefficient_that_is_not_below_the_modulus() {
        for parameter_set in PARAMETER_SETS {
            let mut encapsulation_key = encapsulation_key_from_seed(parameter_set, &SEED);

            set_first_coefficient(&mut encapsulation_key, MODULUS - 1);
            assert_eq!(
                validate_encapsulation_key(parameter_set, &encapsulation_key),
                Ok(()),
                "{parameter_set:?}: the largest coefficient"
            );

            for coefficient in [MODULUS, MODULUS + 1, 0xfff] {
                set_first_coefficient(&mut encapsulation_key, coefficient);
                assert_eq!(
                    validate_encapsulation_key(parameter_set, &encapsulation_key),
                    Err(MlKemError::InvalidEncapsulationKey),
                    "{parameter_set:?}: coefficient {coefficient}"
                );
                assert_eq!(
                    encapsulate_deterministic(parameter_set, &encapsulation_key, &RANDOMNESS),
                    Err(MlKemError::InvalidEncapsulationKey),
                    "{parameter_set:?}: coefficient {coefficient}"
                );
            }

            // The last coefficient is checked as the first is: it ends 32 bytes before the end
            // of the key, where the seed of the matrix starts, and that seed is any 32 bytes.
            let mut encapsulation_key = encapsulation_key_from_seed(parameter_set, &SEED);
            let end_of_coefficients = encapsulation_key.len() - 32;
            encapsulation_key[end_of_coefficients - 1] = 0xff;
            assert_eq!(
                validate_encapsulation_key(parameter_set, &encapsulation_key),
                Err(MlKemError::InvalidEncapsulationKey),
                "{parameter_set:?}: the last coefficient"
            );
            let mut encapsulation_key = encapsulation_key_from_seed(parameter_set, &SEED);
            encapsulation_key[end_of_coefficients..].fill(0xff);
            assert_eq!(
                validate_encapsulation_key(parameter_set, &encapsulation_key),
                Ok(()),
                "{parameter_set:?}: the seed of the matrix"
            );
        }
        assert_eq!(
            validate_encapsulation_key(MlKemParameterSet::MlKem768, &[0xff; 1184]),
            Err(MlKemError::InvalidEncapsulationKey)
        );
        assert_eq!(
            validate_encapsulation_key(MlKemParameterSet::MlKem1024, &[0xff; 1568]),
            Err(MlKemError::InvalidEncapsulationKey)
        );
    }

    /// Pins the key pair, the ciphertext and the shared secret of a seed and a randomness to
    /// values checked against OpenSSL 4.1.0, each as its double SHA-256. The encapsulation key
    /// is the one `openssl genpkey -algorithm ML-KEM-768 -pkeyopt hexseed:0707…07` gives (and
    /// `ML-KEM-1024`), and the shared secret is the one `openssl pkeyutl -decap` gives for the
    /// ciphertext with that private key. A release of `ml-kem` that derived, encapsulated or
    /// decapsulated differently would leave wallets unable to read each other's ciphertexts,
    /// and one that checked a key differently would fork the chain: that covers a release of
    /// `dashcore-crypto` as much as one of the `ml-kem` crate under it.
    #[test]
    fn should_keep_the_key_pair_the_ciphertext_and_the_secret_openssl_agrees_with() {
        for (parameter_set, encapsulation_key_hash, ciphertext_hash, shared_secret) in [
            (
                MlKemParameterSet::MlKem768,
                ML_KEM_768_ENCAPSULATION_KEY_HASH,
                ML_KEM_768_CIPHERTEXT_HASH,
                ML_KEM_768_SHARED_SECRET,
            ),
            (
                MlKemParameterSet::MlKem1024,
                ML_KEM_1024_ENCAPSULATION_KEY_HASH,
                ML_KEM_1024_CIPHERTEXT_HASH,
                ML_KEM_1024_SHARED_SECRET,
            ),
        ] {
            let encapsulation_key = encapsulation_key_from_seed(parameter_set, &SEED);
            let (ciphertext, sent) =
                encapsulate_deterministic(parameter_set, &encapsulation_key, &RANDOMNESS)
                    .expect("expected to encapsulate");
            assert_eq!(
                hex::encode(hash_double(&encapsulation_key)),
                encapsulation_key_hash,
                "{parameter_set:?}"
            );
            assert_eq!(
                hex::encode(hash_double(&ciphertext)),
                ciphertext_hash,
                "{parameter_set:?}"
            );
            assert_eq!(hex::encode(sent), shared_secret, "{parameter_set:?}");
            assert_eq!(
                decapsulate(parameter_set, &ciphertext, &SEED),
                Ok(sent),
                "{parameter_set:?}"
            );
        }
    }

    const ML_KEM_768_ENCAPSULATION_KEY_HASH: &str =
        "5aac0d8129f37f7df44da4c7ac5843c15cc470d42606eb09301efe04f185e014";
    const ML_KEM_768_CIPHERTEXT_HASH: &str =
        "ede6217f11ddf2e32b190dcdadecfe0d2d7a8be9919ee136451d0b1a044dac0f";
    const ML_KEM_768_SHARED_SECRET: &str =
        "afcf18dfd6b710a09b5cf591d0eb8229d83aa10904934a3ca60a52da5ff36b96";
    const ML_KEM_1024_ENCAPSULATION_KEY_HASH: &str =
        "714483a30bb864cb6877e26cec0b190958884589691e30f0ee6a58f91c637956";
    const ML_KEM_1024_CIPHERTEXT_HASH: &str =
        "c747fcb26581df10a5ea0784f1e862e180aecb75c95851f18bc0a8140d99ccba";
    const ML_KEM_1024_SHARED_SECRET: &str =
        "a6b0741c68de147722d30abc60415c846f7130a51611c0de65cfe019cd9913f4";

    /// Each error of the library becomes the dpp error a consensus error is built from.
    #[test]
    fn should_read_each_library_error_as_the_error_dpp_reports() {
        assert_eq!(
            MlKemError::from(LibraryError::InvalidEncapsulationKeyLength {
                expected: 1184,
                got: 5
            }),
            MlKemError::InvalidEncapsulationKeySize {
                expected: 1184,
                got: 5
            }
        );
        assert_eq!(
            MlKemError::from(LibraryError::InvalidEncapsulationKey),
            MlKemError::InvalidEncapsulationKey
        );
        assert_eq!(
            MlKemError::from(LibraryError::InvalidCiphertextLength {
                expected: 1088,
                got: 6
            }),
            MlKemError::InvalidCiphertextSize {
                expected: 1088,
                got: 6
            }
        );
    }

    /// The text of each error is what a consensus error for refused key data carries.
    #[test]
    fn should_keep_the_text_of_each_error() {
        assert_eq!(
            MlKemError::InvalidEncapsulationKeySize {
                expected: 1184,
                got: 5
            }
            .to_string(),
            "the encapsulation key is 5 bytes, an encapsulation key of the parameter set is 1184 bytes"
        );
        assert_eq!(
            MlKemError::InvalidEncapsulationKey.to_string(),
            "the encapsulation key holds a coefficient that is not below the modulus"
        );
    }
}
