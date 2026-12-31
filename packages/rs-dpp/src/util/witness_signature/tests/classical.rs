use super::wrong_lengths;
#[cfg(feature = "bls-signatures")]
use crate::bls::{SecretKey, Signature};
use crate::tests::utils::high_s_twin;
use crate::util::ecdsa_p384::{self, EcdsaP384Error};
use crate::util::hash::ripemd160_sha256;
#[cfg(feature = "bls-signatures")]
use crate::util::witness_signature::verify_bls;
use crate::util::witness_signature::{verify_ecdsa_p384, verify_secp256k1, Secp256k1Signer};
#[cfg(feature = "bls-signatures")]
use blst::min_pk::Signature as BlstSignature;
use dashcore_crypto::ecdsa::EcdsaSecretKey;
use secp256k1::constants::CURVE_ORDER;

#[test]
fn should_accept_only_the_header_that_recovers_the_named_key_in_its_encoding() {
    let digest = [23; 32];
    let sk = EcdsaSecretKey::from_bytes(&[7; 32]).expect("test scalar");
    let pk = sk.public_key();
    let signed = sk.sign_recoverable(&digest);
    let compressed_header = signed.as_bytes()[0];
    let compressed = pk.to_compressed();
    let uncompressed = pk.to_uncompressed();
    let hash = ripemd160_sha256(&compressed);

    for header in u8::MIN..=u8::MAX {
        let mut signature = signed.as_bytes().to_vec();
        signature[0] = header;
        for (key, expected_header) in [
            (Secp256k1Signer::PublicKey(&compressed), compressed_header),
            (
                Secp256k1Signer::PublicKey(&uncompressed),
                compressed_header - 4,
            ),
            (Secp256k1Signer::PublicKeyHash(&hash), compressed_header),
        ] {
            assert_eq!(
                verify_secp256k1(&digest, &signature, key).is_ok(),
                header == expected_header,
                "header {header}, expected {expected_header}"
            );
        }
    }
}

#[test]
fn should_refuse_high_s_wrong_lengths_and_unrelated_signers_on_secp256k1() {
    let digest = [23; 32];
    let sk = EcdsaSecretKey::from_bytes(&[7; 32]).expect("test scalar");
    let pk = sk.public_key().to_compressed();
    let hash = ripemd160_sha256(&pk);
    let signed = sk.sign_recoverable(&digest);
    let signature = signed.as_bytes();
    for invalid in wrong_lengths(signature)
        .into_iter()
        .chain([high_s_twin(signature)])
    {
        for signer in [
            Secp256k1Signer::PublicKey(&pk),
            Secp256k1Signer::PublicKeyHash(&hash),
        ] {
            assert!(verify_secp256k1(&digest, &invalid, signer).is_err());
        }
    }
    for signer in [
        Secp256k1Signer::PublicKey(&pk),
        Secp256k1Signer::PublicKeyHash(&hash),
    ] {
        assert!(verify_secp256k1(&[24; 32], signature, signer).is_err());
    }
    for invalid in wrong_lengths(&pk) {
        assert!(
            verify_secp256k1(&digest, signature, Secp256k1Signer::PublicKey(&invalid)).is_err()
        );
    }
    // A key hash names the compressed key whatever the header says: the hash of the
    // uncompressed key is refused under the compressed header and under the uncompressed one.
    let uncompressed_hash = ripemd160_sha256(&sk.public_key().to_uncompressed());
    let mut uncompressed_header = signature.to_vec();
    uncompressed_header[0] -= 4;
    for header in [signature.as_slice(), uncompressed_header.as_slice()] {
        assert!(
            verify_secp256k1(
                &digest,
                header,
                Secp256k1Signer::PublicKeyHash(&uncompressed_hash)
            )
            .is_err(),
            "header {}",
            header[0]
        );
    }
}

#[test]
fn should_refuse_zero_and_out_of_range_secp256k1_scalars() {
    let digest = [23; 32];
    let sk = EcdsaSecretKey::from_bytes(&[7; 32]).expect("test scalar");
    let key = sk.public_key().to_compressed();
    let hash = ripemd160_sha256(&key);
    let signed = sk.sign_recoverable(&digest);
    for (name, range) in [("r", 1..33), ("s", 33..65)] {
        for (case, scalar) in [
            ("zero", [0; 32]),
            ("order", CURVE_ORDER),
            ("maximum", [0xff; 32]),
        ] {
            let mut invalid = *signed.as_bytes();
            invalid[range.clone()].copy_from_slice(&scalar);
            for signer in [
                Secp256k1Signer::PublicKey(&key),
                Secp256k1Signer::PublicKeyHash(&hash),
            ] {
                assert!(
                    verify_secp256k1(&digest, &invalid, signer).is_err(),
                    "{name} at {case}"
                );
            }
        }
    }
}

pub(super) fn negate_p384_s(signature: &mut [u8]) {
    let order = hex::decode(concat!(
        "ffffffffffffffffffffffffffffffffffffffffffffffff",
        "c7634d81f4372ddf581a0db248b0a77aecec196accc52973"
    ))
    .expect("P-384 order");
    assert_eq!(signature.len(), 96);
    let mut borrow = 0i16;
    for (s, n) in signature[48..].iter_mut().zip(order).rev() {
        let digit = i16::from(n) - i16::from(*s) - borrow;
        *s = digit.rem_euclid(256) as u8;
        borrow = i16::from(digit < 0);
    }
}

#[test]
fn should_require_exact_encodings_and_low_s_for_p384() {
    let message = b"witness";
    let sk = [7; 48];
    let key = ecdsa_p384::public_key_from_private_key(&sk).expect("test key");
    let mut signature = ecdsa_p384::sign(message, &sk).expect("test signature");
    assert_eq!(verify_ecdsa_p384(message, &signature, &key), Ok(()));
    assert!(verify_ecdsa_p384(b"other", &signature, &key).is_err());
    for invalid in wrong_lengths(&signature) {
        assert!(verify_ecdsa_p384(message, &invalid, &key).is_err());
    }
    for invalid in wrong_lengths(&key) {
        assert!(verify_ecdsa_p384(message, &signature, &invalid).is_err());
    }
    negate_p384_s(&mut signature);
    assert_eq!(
        verify_ecdsa_p384(message, &signature, &key),
        Err(EcdsaP384Error::HighS)
    );
}

#[cfg(feature = "bls-signatures")]
#[test]
fn should_require_a_canonical_nonidentity_subgroup_signature_for_bls() {
    let message = b"witness";
    let sk = SecretKey::from_be_bytes(&[7; 32]).expect("test scalar");
    let key = sk.public_key().to_bytes();
    let signature = sk.sign(message).expect("test signature").to_bytes();
    assert!(verify_bls(message, &signature, &key).is_ok());
    assert!(verify_bls(b"other", &signature, &key).is_err());
    for invalid in wrong_lengths(&signature) {
        assert!(verify_bls(message, &invalid, &key).is_err());
    }
    for invalid in wrong_lengths(&key) {
        assert!(verify_bls(message, &signature, &invalid).is_err());
    }

    // dash-pkc's IETF G2 off-subgroup fixture: x.c0 = 2, x.c1 = 0.
    let mut off_subgroup = [0; 96];
    off_subgroup[0] = 0xa0;
    off_subgroup[95] = 2;
    let mut missing_compression = signature;
    missing_compression[0] &= 0x7f;
    let mut infinity = [0; 96];
    infinity[0] = 0xc0;
    let mut invalid_infinity = infinity;
    invalid_infinity[95] = 1;
    let mut out_of_field = signature;
    out_of_field[..48].fill(0xff);
    out_of_field[0] = 0x9f;
    // The fixture decodes to a point on the curve outside the prime-order subgroup, so its
    // refusal below is the subgroup check, not a failure to read a point.
    let point = BlstSignature::from_bytes(&off_subgroup).expect("a point on the curve");
    assert!(!point.subgroup_check());
    for invalid in [
        off_subgroup,
        missing_compression,
        invalid_infinity,
        out_of_field,
    ] {
        assert!(Signature::from_compressed(&invalid).is_none());
        assert!(verify_bls(message, &invalid, &key).is_err());
    }
    assert!(verify_bls(message, &infinity, &key).is_err());
    let mut identity_key = [0; 48];
    identity_key[0] = 0xc0;
    assert!(verify_bls(message, &signature, &identity_key).is_err());
    assert!(verify_bls(message, &infinity, &identity_key).is_err());
}
