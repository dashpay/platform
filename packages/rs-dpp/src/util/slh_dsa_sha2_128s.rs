//! SLH-DSA-SHA2-128s (FIPS 205), the signature scheme of SLH_DSA_SHA2_128S identity keys.
//!
//! The scheme rests on the hash function alone, SHA-256 at this parameter set, so it stays
//! sound if the lattice problems ML-DSA rests on are broken. The price is the signature, which
//! is 7,856 bytes, and the time it takes to make one.
//!
//! A signature is over the message itself with the empty context string, as `slh_sign` and
//! `slh_verify` define it (the pure scheme, not HashSLH-DSA): nothing is hashed beforehand.
//! Signing is the deterministic variant, where the scheme takes `PK.seed` in place of fresh
//! randomness, so a private key and a message always give the same signature and signing needs
//! no random source. Both choices are the ones ML_DSA_65 keys make.
//!
//! The private key is a 32 byte seed, the same size as the private key of every other key
//! type. FIPS 205 generates a key pair from three 16 byte values (`SK.seed`, `SK.prf` and
//! `PK.seed`) and names no shorter form, so the seed is expanded into them with HKDF-SHA256
//! (RFC 5869): no salt, the seed as the input keying material, [`KEY_GENERATION_INFO`] as the
//! info, and 48 bytes of output read as `SK.seed || SK.prf || PK.seed`. Only wallets see this
//! step: a node handles public keys and signatures alone.

use crate::ProtocolError;
use hkdf::Hkdf;
use sha2::Sha256;
use slh_dsa::signature::{Keypair, Signer, Verifier};
use slh_dsa::{Sha2_128s, Signature, SigningKey, VerifyingKey};
use thiserror::Error;

/// The size of an encoded SLH-DSA-SHA2-128s public key: `PK.seed || PK.root`.
pub const PUBLIC_KEY_SIZE: usize = 32;

/// The size of an encoded SLH-DSA-SHA2-128s signature.
pub const SIGNATURE_SIZE: usize = 7856;

/// The size of an SLH_DSA_SHA2_128S private key: the seed its key pair is generated from.
pub const SEED_SIZE: usize = 32;

/// The HKDF info that binds the expansion of a seed to this scheme and parameter set, so the
/// same 32 bytes used as the private key of another key type give unrelated key material.
pub const KEY_GENERATION_INFO: &[u8] = b"SLH-DSA-SHA2-128s";

/// The security parameter `n` of the parameter set: the size of `SK.seed`, of `SK.prf` and of
/// `PK.seed`.
const N: usize = 16;

/// Why an SLH-DSA-SHA2-128s signature was not made or did not verify.
#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlhDsaSha2128sError {
    /// The public key does not have the size of an encoded key.
    #[error(
        "the public key is {0} bytes, an SLH-DSA-SHA2-128s public key is {PUBLIC_KEY_SIZE} bytes"
    )]
    InvalidPublicKeySize(usize),
    /// The signature does not have the size of an encoded signature.
    #[error(
        "the signature is {0} bytes, an SLH-DSA-SHA2-128s signature is {SIGNATURE_SIZE} bytes"
    )]
    InvalidSignatureSize(usize),
    /// The signature has the right size and is not one the key made over the message. Every
    /// string of the right size is read as a signature, so there is no malformed one.
    #[error("the SLH-DSA-SHA2-128s signature does not verify")]
    VerifyFailed,
    /// Signing made no signature. The scheme always makes one, so this is not expected for
    /// any message.
    #[error("SLH-DSA-SHA2-128s signing failed")]
    SigningFailed,
}

/// Reads `private_key` as the seed of an SLH_DSA_SHA2_128S key. The one place that decides
/// what size a private key of the type has, for every caller that is handed one as a slice.
pub fn seed_from_private_key(private_key: &[u8]) -> Result<&[u8; SEED_SIZE], ProtocolError> {
    private_key
        .try_into()
        .map_err(|_| ProtocolError::PrivateKeySizeError {
            got: private_key.len() as u32,
        })
}

/// The 48 bytes `seed` expands into: `SK.seed || SK.prf || PK.seed`, the three inputs of
/// `slh_keygen_internal` in the order it takes them.
pub fn key_generation_input_from_seed(seed: &[u8; SEED_SIZE]) -> [u8; 3 * N] {
    let mut key_generation_input = [0u8; 3 * N];
    Hkdf::<Sha256>::new(None, seed)
        .expand(KEY_GENERATION_INFO, &mut key_generation_input)
        .expect("48 bytes is within the 8,160 bytes HKDF-SHA256 can give");
    key_generation_input
}

/// The key pair `seed` generates.
fn signing_key_from_seed(seed: &[u8; SEED_SIZE]) -> SigningKey<Sha2_128s> {
    let key_generation_input = key_generation_input_from_seed(seed);
    let (sk_seed, rest) = key_generation_input.split_at(N);
    let (sk_prf, pk_seed) = rest.split_at(N);
    SigningKey::<Sha2_128s>::slh_keygen_internal(sk_seed, sk_prf, pk_seed)
}

/// The encoded public key of the key pair `seed` generates.
pub fn public_key_from_seed(seed: &[u8; SEED_SIZE]) -> Vec<u8> {
    signing_key_from_seed(seed)
        .verifying_key()
        .to_bytes()
        .to_vec()
}

/// Signs `data` with the key pair `seed` generates.
pub fn sign(data: &[u8], seed: &[u8; SEED_SIZE]) -> Result<Vec<u8>, SlhDsaSha2128sError> {
    signing_key_from_seed(seed)
        .try_sign(data)
        .map(|signature| signature.to_bytes().to_vec())
        .map_err(|_| SlhDsaSha2128sError::SigningFailed)
}

/// Verifies that `signature` is a signature over `data` made by the owner of `public_key`.
pub fn verify_data_signature(
    data: &[u8],
    signature: &[u8],
    public_key: &[u8],
) -> Result<(), SlhDsaSha2128sError> {
    let public_key = VerifyingKey::<Sha2_128s>::try_from(public_key)
        .map_err(|_| SlhDsaSha2128sError::InvalidPublicKeySize(public_key.len()))?;
    let signature = Signature::<Sha2_128s>::try_from(signature)
        .map_err(|_| SlhDsaSha2128sError::InvalidSignatureSize(signature.len()))?;
    public_key
        .verify(data, &signature)
        .map_err(|_| SlhDsaSha2128sError::VerifyFailed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::StdRng;
    use rand::{Rng, SeedableRng};

    const SEED: [u8; 32] = [7; 32];

    #[test]
    fn should_read_only_a_32_byte_private_key_as_a_seed() {
        assert_eq!(
            seed_from_private_key(&SEED).expect("expected a seed"),
            &SEED
        );
        for size in [0, 31, 33, 48, 64] {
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

    /// The public key starts with `PK.seed`, the last third of what the seed expands into.
    #[test]
    fn should_start_the_public_key_with_the_expanded_pk_seed() {
        let key_generation_input = key_generation_input_from_seed(&SEED);
        assert_eq!(
            public_key_from_seed(&SEED)[..N],
            key_generation_input[2 * N..]
        );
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
            Err(SlhDsaSha2128sError::VerifyFailed)
        );
    }

    #[test]
    fn should_refuse_a_signature_made_with_another_key() {
        let public_key = public_key_from_seed(&[8; 32]);
        let signature = sign(b"message", &SEED).expect("expected to sign");
        assert_eq!(
            verify_data_signature(b"message", &signature, &public_key),
            Err(SlhDsaSha2128sError::VerifyFailed)
        );
    }

    #[test]
    fn should_refuse_a_public_key_or_a_signature_of_the_wrong_size() {
        let public_key = public_key_from_seed(&SEED);
        let signature = sign(b"message", &SEED).expect("expected to sign");
        assert_eq!(
            verify_data_signature(b"message", &signature, &public_key[1..]),
            Err(SlhDsaSha2128sError::InvalidPublicKeySize(
                PUBLIC_KEY_SIZE - 1
            ))
        );
        assert_eq!(
            verify_data_signature(b"message", &signature[1..], &public_key),
            Err(SlhDsaSha2128sError::InvalidSignatureSize(
                SIGNATURE_SIZE - 1
            ))
        );
        assert_eq!(
            verify_data_signature(b"message", &[], &public_key),
            Err(SlhDsaSha2128sError::InvalidSignatureSize(0))
        );
        // The sizes of an ML-DSA-65 key and signature.
        assert_eq!(
            verify_data_signature(b"message", &signature, &[7; 1952]),
            Err(SlhDsaSha2128sError::InvalidPublicKeySize(1952))
        );
        assert_eq!(
            verify_data_signature(b"message", &[7; 3309], &public_key),
            Err(SlhDsaSha2128sError::InvalidSignatureSize(3309))
        );
    }

    /// A signature is hash values end to end, so every byte of it is checked: a signature with
    /// any one bit changed is refused, at the randomizer, in the FORS part and in the
    /// hypertree part.
    #[test]
    fn should_refuse_a_signature_with_any_bit_changed() {
        let public_key = public_key_from_seed(&SEED);
        let signature = sign(b"message", &SEED).expect("expected to sign");
        for position in [
            0,
            N - 1,
            N,
            2927,
            2928,
            SIGNATURE_SIZE / 2,
            SIGNATURE_SIZE - 1,
        ] {
            let mut altered = signature.clone();
            altered[position] ^= 0x01;
            assert_eq!(
                verify_data_signature(b"message", &altered, &public_key),
                Err(SlhDsaSha2128sError::VerifyFailed),
                "byte {position}"
            );
        }
    }

    /// Pins what a seed expands into, its public key and its signature to the values OpenSSL
    /// 4.1.0 gives: the 48 bytes of
    /// `openssl kdf -keylen 48 -kdfopt digest:SHA2-256 -kdfopt hexkey:0707…07 -kdfopt
    /// info:SLH-DSA-SHA2-128s HKDF`, the public key of
    /// `openssl genpkey -algorithm SLH-DSA-SHA2-128s -pkeyopt hexseed:<those 48 bytes>`, and
    /// the double SHA-256 of `openssl pkeyutl -sign -rawin -pkeyopt deterministic:1` over
    /// `message`. A release of `slh-dsa` that generated or signed differently would make
    /// wallets disagree with each other and with other implementations of FIPS 205, and one
    /// that verified differently would fork the chain.
    #[test]
    fn should_keep_the_public_key_and_the_signature_openssl_gives_for_a_seed() {
        use crate::util::hash::hash_double;

        assert_eq!(
            hex::encode(key_generation_input_from_seed(&SEED)),
            "bf214c4fdffa96a2dbfb9e2070435350010320803d98f4e556cbc2adf1d7ca37\
             af1fbe5703daa9cbb33c3a269f19df64"
        );
        let public_key = public_key_from_seed(&SEED);
        assert_eq!(
            hex::encode(&public_key),
            "af1fbe5703daa9cbb33c3a269f19df645c88ea3df50acd75ee36b3b950d7f0e0"
        );
        let signature = sign(b"message", &SEED).expect("expected to sign");
        assert_eq!(
            hex::encode(&signature[..16]),
            "9ce64a3e64cd4f31f5c97e1c6ec907bc"
        );
        assert_eq!(
            hex::encode(hash_double(&signature)),
            "0725b46a18ffd7772a372d8cb1c3ba457213fc47a7db54c08d0df5734520bcf9"
        );
    }

    /// Every string of 32 bytes is read as a public key and every string of 7,856 bytes as a
    /// signature, so verification is what meets arbitrary bytes from a state transition. It
    /// answers each with an error and never panics.
    #[test]
    fn should_refuse_arbitrary_keys_and_signatures_without_panicking() {
        let mut rng = StdRng::seed_from_u64(205);
        let public_key = public_key_from_seed(&SEED);
        let signature = sign(b"message", &SEED).expect("expected to sign");
        for _ in 0..16 {
            let mut arbitrary_key = [0u8; PUBLIC_KEY_SIZE];
            rng.fill(&mut arbitrary_key[..]);
            let mut arbitrary_signature = vec![0u8; SIGNATURE_SIZE];
            rng.fill(&mut arbitrary_signature[..]);
            assert_eq!(
                verify_data_signature(b"message", &arbitrary_signature, &public_key),
                Err(SlhDsaSha2128sError::VerifyFailed)
            );
            assert_eq!(
                verify_data_signature(b"message", &signature, &arbitrary_key),
                Err(SlhDsaSha2128sError::VerifyFailed)
            );
            assert_eq!(
                verify_data_signature(b"message", &arbitrary_signature, &arbitrary_key),
                Err(SlhDsaSha2128sError::VerifyFailed)
            );
        }
        for filler in [0x00, 0xff] {
            assert_eq!(
                verify_data_signature(
                    b"message",
                    &vec![filler; SIGNATURE_SIZE],
                    &[filler; PUBLIC_KEY_SIZE]
                ),
                Err(SlhDsaSha2128sError::VerifyFailed)
            );
        }
    }
}
