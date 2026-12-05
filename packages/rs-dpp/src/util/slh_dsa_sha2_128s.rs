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
//!
//! The seed must be a secret of its own: fresh random bytes, or a key a wallet derives for this
//! purpose alone. The expansion makes the key pair unrelated to any other use of the same
//! bytes, but it cannot make the key stronger than its seed. A seed that is also the private
//! key of an ECDSA key is recovered by whoever breaks that ECDSA key, and with it this key
//! pair: such a key gives no protection against a quantum computer.

use crate::ProtocolError;
use hkdf::Hkdf;
use sha2::Sha256;
use slh_dsa::signature::{Keypair, Signer, Verifier};
use slh_dsa::{Sha2_128s, Signature, SigningKey, VerifyingKey};
use thiserror::Error;
use zeroize::Zeroizing;

/// The size of an encoded SLH-DSA-SHA2-128s public key: `PK.seed || PK.root`.
pub const PUBLIC_KEY_SIZE: usize = 32;

/// The size of an encoded SLH-DSA-SHA2-128s signature.
pub const SIGNATURE_SIZE: usize = 7856;

/// The size of an SLH_DSA_SHA2_128S private key: the seed its key pair is generated from.
pub const SEED_SIZE: usize = 32;

/// The HKDF info that binds the expansion of a seed to this scheme and parameter set, so the
/// same 32 bytes used as the private key of another key type give unrelated key material.
/// That separates the derivations and nothing more: use an independent seed, or a key a wallet
/// derives for this purpose alone. Whoever recovers a seed that is also an ECDSA private key
/// has this key pair too.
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
///
/// The first 32 bytes are the private key in the form FIPS 205 holds it, so the result is
/// private key material as much as the seed is. It is wiped when it is dropped.
pub fn key_generation_input_from_seed(seed: &[u8; SEED_SIZE]) -> Zeroizing<[u8; 3 * N]> {
    let mut key_generation_input = Zeroizing::new([0u8; 3 * N]);
    Hkdf::<Sha256>::new(None, seed)
        .expand(KEY_GENERATION_INFO, key_generation_input.as_mut_slice())
        .expect("48 bytes is within the 8,160 bytes HKDF-SHA256 can give");
    key_generation_input
}

/// The key pair a seed generates.
///
/// Generating it is most of what deriving a public key costs, some hundred times an ECDSA
/// signature, so a caller that needs both the public key and a signature generates the pair
/// once and asks it for both. Its private half is wiped when the pair is dropped.
pub struct KeyPair(SigningKey<Sha2_128s>);

impl KeyPair {
    /// Generates the key pair of `seed`.
    pub fn from_seed(seed: &[u8; SEED_SIZE]) -> Self {
        let key_generation_input = key_generation_input_from_seed(seed);
        let (sk_seed, rest) = key_generation_input.split_at(N);
        let (sk_prf, pk_seed) = rest.split_at(N);
        // `slh_keygen_internal` is FIPS 205's function of that name. The crate documents key
        // generation from a random source only; the exact version pin keeps this entry point.
        KeyPair(SigningKey::<Sha2_128s>::slh_keygen_internal(
            sk_seed, sk_prf, pk_seed,
        ))
    }

    /// The encoded public key.
    pub fn public_key(&self) -> Vec<u8> {
        self.0.verifying_key().to_bytes().to_vec()
    }

    /// Signs `data`.
    pub fn sign(&self, data: &[u8]) -> Result<Vec<u8>, SlhDsaSha2128sError> {
        self.0
            .try_sign(data)
            .map(|signature| signature.to_bytes().to_vec())
            .map_err(|_| SlhDsaSha2128sError::SigningFailed)
    }

    /// Signs `data` under the context string `context` (FIPS 205, `ctx`): the deterministic
    /// variant, as [`KeyPair::sign`] is. A signature made under one context string verifies
    /// under no other, the empty one of [`KeyPair::sign`] included. A context string longer
    /// than 255 bytes is not one, and signing with it fails.
    pub fn sign_with_context(
        &self,
        data: &[u8],
        context: &[u8],
    ) -> Result<Vec<u8>, SlhDsaSha2128sError> {
        self.0
            .try_sign_with_context(data, context, None)
            .map(|signature| signature.to_bytes().to_vec())
            .map_err(|_| SlhDsaSha2128sError::SigningFailed)
    }
}

/// The encoded public key of the key pair `seed` generates.
pub fn public_key_from_seed(seed: &[u8; SEED_SIZE]) -> Vec<u8> {
    KeyPair::from_seed(seed).public_key()
}

/// Signs `data` with the key pair `seed` generates.
pub fn sign(data: &[u8], seed: &[u8; SEED_SIZE]) -> Result<Vec<u8>, SlhDsaSha2128sError> {
    KeyPair::from_seed(seed).sign(data)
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

/// Signs `data` with the key pair `seed` generates, under the context string `context`.
pub fn sign_with_context(
    data: &[u8],
    seed: &[u8; SEED_SIZE],
    context: &[u8],
) -> Result<Vec<u8>, SlhDsaSha2128sError> {
    KeyPair::from_seed(seed).sign_with_context(data, context)
}

/// Verifies that `signature` is a signature over `data` made by the owner of `public_key`
/// under the context string `context`.
pub fn verify_data_signature_with_context(
    data: &[u8],
    signature: &[u8],
    public_key: &[u8],
    context: &[u8],
) -> Result<(), SlhDsaSha2128sError> {
    let public_key = VerifyingKey::<Sha2_128s>::try_from(public_key)
        .map_err(|_| SlhDsaSha2128sError::InvalidPublicKeySize(public_key.len()))?;
    let signature = Signature::<Sha2_128s>::try_from(signature)
        .map_err(|_| SlhDsaSha2128sError::InvalidSignatureSize(signature.len()))?;
    public_key
        .try_verify_with_context(data, context, &signature)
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

    /// A key pair generated once gives the public key and the signatures the helpers that
    /// take a seed give.
    #[test]
    fn should_give_the_same_public_key_and_signature_from_a_key_pair_as_from_its_seed() {
        let key_pair = KeyPair::from_seed(&SEED);
        assert_eq!(key_pair.public_key(), public_key_from_seed(&SEED));
        assert_eq!(key_pair.sign(b"message"), sign(b"message", &SEED));
        assert_eq!(
            verify_data_signature(
                b"another message",
                &key_pair.sign(b"another message").expect("expected to sign"),
                &key_pair.public_key()
            ),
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
            hex::encode(key_generation_input_from_seed(&SEED).as_slice()),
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
    /// A signature made under a context string verifies under that one alone, and the
    /// signature an identity key makes, under the empty one, does not verify under it.
    #[test]
    fn should_verify_a_signature_only_under_the_context_it_was_made_under() {
        let context = b"a context of its own";
        let key_pair = KeyPair::from_seed(&SEED);
        let public_key = key_pair.public_key();
        let signature = key_pair
            .sign_with_context(b"message", context)
            .expect("expected to sign");
        assert_eq!(signature.len(), SIGNATURE_SIZE);
        assert_eq!(
            verify_data_signature_with_context(b"message", &signature, &public_key, context),
            Ok(())
        );
        assert_eq!(
            sign_with_context(b"message", &SEED, context),
            Ok(signature.clone())
        );
        assert_eq!(
            verify_data_signature_with_context(
                b"message",
                &signature,
                &public_key,
                b"another context"
            ),
            Err(SlhDsaSha2128sError::VerifyFailed)
        );
        assert_eq!(
            verify_data_signature(b"message", &signature, &public_key),
            Err(SlhDsaSha2128sError::VerifyFailed)
        );
        let under_the_empty_context = key_pair.sign(b"message").expect("expected to sign");
        assert_eq!(
            verify_data_signature_with_context(
                b"message",
                &under_the_empty_context,
                &public_key,
                context
            ),
            Err(SlhDsaSha2128sError::VerifyFailed)
        );
        // The empty context string is the one `sign` signs under.
        assert_eq!(
            key_pair.sign_with_context(b"message", b""),
            Ok(under_the_empty_context)
        );
        assert_eq!(
            key_pair.sign_with_context(b"message", &[0; 256]),
            Err(SlhDsaSha2128sError::SigningFailed)
        );
    }
}
