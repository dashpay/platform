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
//! exactly as it is verified for an ML_DSA_65 key.

use crate::util::hash::hash_single;
use crate::ProtocolError;
use ml_dsa::{
    EncodedSignature, EncodedVerifyingKey, Keypair, MlDsa65, Seed, Signature, Signer, SigningKey,
    Verifier, VerifyingKey,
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

/// The size of an ML-DSA-65 private key: the seed its key pair is expanded from.
pub const SEED_SIZE: usize = 32;

/// Reads `private_key` as the seed of an ML_DSA_65 key. The one place that decides what size
/// a private key of the type has, for every caller that is handed one as a slice.
pub fn seed_from_private_key(private_key: &[u8]) -> Result<&[u8; SEED_SIZE], ProtocolError> {
    private_key
        .try_into()
        .map_err(|_| ProtocolError::PrivateKeySizeError {
            got: private_key.len() as u32,
        })
}

/// The encoded public key of the key pair `seed` expands into.
pub fn public_key_from_seed(seed: &[u8; SEED_SIZE]) -> Vec<u8> {
    SigningKey::<MlDsa65>::from_seed(&Seed::from(*seed))
        .verifying_key()
        .encode()
        .to_vec()
}

/// Signs `data` with the key pair `seed` expands into.
pub fn sign(data: &[u8], seed: &[u8; SEED_SIZE]) -> Result<Vec<u8>, MlDsa65Error> {
    SigningKey::<MlDsa65>::from_seed(&Seed::from(*seed))
        .try_sign(data)
        .map(|signature| signature.encode().to_vec())
        .map_err(|_| MlDsa65Error::SigningFailed)
}

/// Verifies that `signature` is a signature over `data` made by the owner of `public_key`.
pub fn verify_data_signature(
    data: &[u8],
    signature: &[u8],
    public_key: &[u8],
) -> Result<(), MlDsa65Error> {
    let public_key = EncodedVerifyingKey::<MlDsa65>::try_from(public_key)
        .map_err(|_| MlDsa65Error::InvalidPublicKeySize(public_key.len()))?;
    let signature = EncodedSignature::<MlDsa65>::try_from(signature)
        .map_err(|_| MlDsa65Error::InvalidSignatureSize(signature.len()))?;
    let signature =
        Signature::<MlDsa65>::decode(&signature).ok_or(MlDsa65Error::MalformedSignature)?;
    VerifyingKey::<MlDsa65>::decode(&public_key)
        .verify(data, &signature)
        .map_err(|_| MlDsa65Error::VerifyFailed)
}

/// The hash an ML_DSA_65_HASH256 identity key stores for `public_key`: its SHA-256.
///
/// The hash takes no domain tag. What it is a hash of is settled by where it is stored, the
/// data of a key of that type, and a signature only verifies against it with a 1,952 byte
/// preimage that is also the key the signature was made with, so there is no second reading of
/// the 32 bytes for a tag to rule out. Left plain, it is the digest any SHA-256 tool gives for
/// the encoded key, which a wallet, a hardware signer and Dash Core can compute without knowing
/// a Platform constant.
pub fn public_key_hash(public_key: &[u8]) -> [u8; PUBLIC_KEY_HASH_SIZE] {
    hash_single(public_key)
}

/// The hash of the public key of the key pair `seed` expands into.
pub fn public_key_hash_from_seed(seed: &[u8; SEED_SIZE]) -> [u8; PUBLIC_KEY_HASH_SIZE] {
    public_key_hash(&public_key_from_seed(seed))
}

/// Signs `data` with the key pair `seed` expands into and puts the public key in front of the
/// signature, the form an ML_DSA_65_HASH256 key signs in.
pub fn sign_with_public_key(data: &[u8], seed: &[u8; SEED_SIZE]) -> Result<Vec<u8>, MlDsa65Error> {
    let signing_key = SigningKey::<MlDsa65>::from_seed(&Seed::from(*seed));
    let signature = signing_key
        .try_sign(data)
        .map_err(|_| MlDsa65Error::SigningFailed)?;
    let mut signature_with_public_key = Vec::with_capacity(SIGNATURE_WITH_PUBLIC_KEY_SIZE);
    signature_with_public_key.extend_from_slice(&signing_key.verifying_key().encode());
    signature_with_public_key.extend_from_slice(&signature.encode());
    Ok(signature_with_public_key)
}

/// Verifies that `signature_with_public_key` is a public key whose hash is
/// `expected_public_key_hash`, followed by a signature over `data` made by the owner of that key.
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
    if public_key_hash(public_key).as_slice() != expected_public_key_hash {
        return Err(MlDsa65Error::PublicKeyHashMismatch);
    }
    verify_data_signature(data, signature, public_key)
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
    /// double SHA-256. A release of `ml-dsa` that derived or signed differently would make
    /// wallets disagree with each other and with other implementations of FIPS 204, and one
    /// that verified differently would fork the chain.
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

    #[test]
    fn should_hash_a_public_key_to_32_bytes_and_the_same_key_to_the_same_hash() {
        let public_key = public_key_from_seed(&SEED);
        assert_eq!(public_key_hash(&public_key).len(), PUBLIC_KEY_HASH_SIZE);
        assert_eq!(
            public_key_hash_from_seed(&SEED),
            public_key_hash(&public_key)
        );
        assert_ne!(
            public_key_hash_from_seed(&SEED),
            public_key_hash_from_seed(&[8; 32])
        );
    }

    /// A signature by a hashed key is the public key followed by the signature the same seed
    /// makes for an ML_DSA_65 key: nothing else is signed and nothing is signed differently.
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
            signature_with_public_key[PUBLIC_KEY_SIZE..],
            sign(b"message", &SEED).expect("expected to sign")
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
    /// through `openssl dgst -sha256`), and the key followed by the signature over `message` to
    /// its double SHA-256. The hash is what an identity stores, so a change of what is hashed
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
            "fc7a0406679cae232d5a81b580b7a6f8bd888870e2e2d6c08451b0563bb5e515"
        );
    }
}
