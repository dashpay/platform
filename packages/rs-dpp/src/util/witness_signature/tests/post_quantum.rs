use super::classical::negate_p384_s;
use super::wrong_lengths;
use crate::util::ecdsa_p384::EcdsaP384Error;
use crate::util::ml_dsa_44::{self, MlDsa44Error};
use crate::util::ml_dsa_65::{self, MlDsa65Error};
use crate::util::ml_dsa_65_ecdsa_p384::{self, KeyPair, MlDsa65EcdsaP384Error};
use crate::util::witness_signature::{
    verify_ml_dsa_44, verify_ml_dsa_65, verify_ml_dsa_65_ecdsa_p384,
    verify_ml_dsa_65_ecdsa_p384_hash256, verify_ml_dsa_65_hash256, verify_slh_dsa_sha2_128s,
};
use std::fmt::Debug;

// Public fields of NIST ACVP-Server sigVer external/pure vectors, revision
// c719d09ba78c58c8a2083f0967c23fafb2e088bc, gen-val/json-files/*-sigVer-FIPS*/internalProjection.json.
// ML-DSA-44 tgId 1/tcId 3, ML-DSA-65 tgId 3/tcId 32, SLH-DSA-SHA2-128s tgId 19/tcId 258.
const ML44: &str = include_str!("vectors/ml-dsa-44.json");
const ML65: &str = include_str!("vectors/ml-dsa-65.json");
const SLH128S: &str = include_str!("vectors/slh-dsa-sha2-128s.json");

struct Vector {
    message: Vec<u8>,
    signature: Vec<u8>,
    key: Vec<u8>,
    context: Vec<u8>,
}

impl Vector {
    fn read(json: &str) -> Self {
        let fields: serde_json::Value = serde_json::from_str(json).expect("ACVP vector");
        let decode = |key: &str| hex::decode(fields[key].as_str().expect("field")).expect("hex");
        Self {
            message: decode("message"),
            signature: decode("signature"),
            key: decode("pk"),
            context: decode("context"),
        }
    }
}

fn check_known_answer<E: Debug>(
    vector: Vector,
    verify: impl Fn(&[u8], &[u8], &[u8], &[u8]) -> Result<(), E>,
) {
    let Vector {
        message,
        signature,
        key,
        context,
    } = vector;
    verify(&message, &signature, &key, &context).expect("valid NIST signature");
    assert!(
        verify(&message, &signature, &key, &[]).is_err(),
        "wrong context"
    );
    assert!(
        verify(b"wrong", &signature, &key, &context).is_err(),
        "wrong message"
    );
    let mut corrupt = signature.clone();
    corrupt[0] ^= 1;
    assert!(
        verify(&message, &corrupt, &key, &context).is_err(),
        "changed signature"
    );
    for invalid in wrong_lengths(&signature) {
        assert!(
            verify(&message, &invalid, &key, &context).is_err(),
            "signature length {}",
            invalid.len()
        );
    }
    for invalid in wrong_lengths(&key) {
        assert!(
            verify(&message, &signature, &invalid, &context).is_err(),
            "key length {}",
            invalid.len()
        );
    }
}

#[test]
fn should_verify_nist_ml_dsa_44_only_with_exact_inputs() {
    check_known_answer(Vector::read(ML44), verify_ml_dsa_44);
}

#[test]
fn should_verify_nist_ml_dsa_65_only_with_exact_inputs() {
    check_known_answer(Vector::read(ML65), verify_ml_dsa_65);
}

#[test]
fn should_verify_nist_slh_dsa_sha2_128s_only_with_exact_inputs() {
    check_known_answer(Vector::read(SLH128S), verify_slh_dsa_sha2_128s);
}

/// An SLH-DSA-SHA2-128s signature is `R` (16 bytes), the FORS signature (2,912 bytes) and the
/// hypertree signature (from byte 2,928). A changed byte in any of the three is refused, as in
/// NIST's negative categories "modified signature - R", "- SIGFORS" and "- SIGHT".
#[test]
fn should_refuse_a_changed_byte_in_each_part_of_an_slh_dsa_signature() {
    let v = Vector::read(SLH128S);
    verify_slh_dsa_sha2_128s(&v.message, &v.signature, &v.key, &v.context).expect("valid control");
    for (part, offset) in [("R", 0), ("FORS", 16), ("hypertree", 2928)] {
        let mut corrupt = v.signature.clone();
        corrupt[offset] ^= 1;
        assert!(
            verify_slh_dsa_sha2_128s(&v.message, &corrupt, &v.key, &v.context).is_err(),
            "{part}"
        );
    }
}

/// ML-DSA-44 witness entries are refused with dpp's own errors, as every other post-quantum
/// verifier here refuses: both sizes are checked before the key is expanded, the key's first,
/// and a context string the scheme cannot take is a failure to verify.
#[test]
fn should_refuse_ml_dsa_44_entries_with_dpp_errors() {
    let v = Vector::read(ML44);
    let short_key = &v.key[..v.key.len() - 1];
    let short_signature = &v.signature[..v.signature.len() - 1];
    assert_eq!(
        verify_ml_dsa_44(&v.message, short_signature, short_key, &v.context),
        Err(MlDsa44Error::InvalidPublicKeySize(
            ml_dsa_44::PUBLIC_KEY_SIZE - 1
        ))
    );
    assert_eq!(
        verify_ml_dsa_44(&v.message, short_signature, &v.key, &v.context),
        Err(MlDsa44Error::InvalidSignatureSize(
            ml_dsa_44::SIGNATURE_SIZE - 1
        ))
    );
    assert_eq!(
        verify_ml_dsa_44(&v.message, &v.signature, &v.key, &[0; 256]),
        Err(MlDsa44Error::VerifyFailed)
    );
}

fn check_hint_unpack<E: PartialEq + Debug>(
    signature: &[u8],
    omega: u8,
    polynomials: usize,
    verify: impl Fn(&[u8]) -> Result<(), E>,
    malformed: E,
) {
    verify(signature).expect("valid control");
    let cuts = signature.len() - polynomials;
    let indices = cuts - usize::from(omega);
    assert!(signature[cuts] >= 2);
    assert!(signature[signature.len() - 1] < omega);
    for (case, invalid) in [
        ("unordered indices", {
            let mut s = signature.to_vec();
            s.swap(indices, indices + 1);
            s
        }),
        ("duplicate index", {
            let mut s = signature.to_vec();
            s[indices + 1] = s[indices];
            s
        }),
        ("unused index", {
            let mut s = signature.to_vec();
            s[cuts - 1] = 1;
            s
        }),
        ("decreasing running count", {
            let mut s = signature.to_vec();
            s[cuts + 1] = s[cuts] - 1;
            s
        }),
        ("count exceeds omega", {
            let mut s = signature.to_vec();
            s[signature.len() - 1] = omega + 1;
            s
        }),
    ] {
        assert_eq!(verify(&invalid).expect_err(case), malformed, "{case}");
    }
}

#[test]
fn should_refuse_each_noncanonical_hint_encoding_for_ml_dsa_44() {
    let v = Vector::read(ML44);
    check_hint_unpack(
        &v.signature,
        80,
        4,
        |s| verify_ml_dsa_44(&v.message, s, &v.key, &v.context),
        MlDsa44Error::MalformedSignature,
    );
}

#[test]
fn should_refuse_each_noncanonical_hint_encoding_for_ml_dsa_65() {
    let v = Vector::read(ML65);
    check_hint_unpack(
        &v.signature,
        55,
        6,
        |s| verify_ml_dsa_65(&v.message, s, &v.key, &v.context),
        MlDsa65Error::MalformedSignature,
    );
}

fn check_z_bound<E: PartialEq + Debug>(
    signature: &[u8],
    challenge_len: usize,
    gamma1: i32,
    beta: i32,
    verify: impl Fn(&[u8]) -> Result<(), E>,
    malformed: E,
    well_formed_but_invalid: E,
) {
    verify(signature).expect("valid control");
    let bound = gamma1 - beta;
    for magnitude in [bound - 1, bound, bound + 1] {
        for z in [magnitude, -magnitude] {
            // BitPack encodes each coefficient as gamma1 - z, least significant bit first.
            let mut edited = signature.to_vec();
            let field_mask = (2 * gamma1 - 1) as u32;
            for (i, byte) in edited[challenge_len..challenge_len + 3]
                .iter_mut()
                .enumerate()
            {
                let shift = 8 * i;
                let mask = (field_mask >> shift) as u8;
                let encoded = ((gamma1 - z) >> shift) as u8;
                *byte = (*byte & !mask) | (encoded & mask);
            }
            let expected = if magnitude < bound {
                &well_formed_but_invalid
            } else {
                &malformed
            };
            assert_eq!(&verify(&edited).expect_err("changed z"), expected, "z={z}");
        }
    }
}

#[test]
fn should_enforce_the_strict_z_norm_bound_for_ml_dsa_44() {
    let v = Vector::read(ML44);
    check_z_bound(
        &v.signature,
        32,
        1 << 17,
        78,
        |s| verify_ml_dsa_44(&v.message, s, &v.key, &v.context),
        MlDsa44Error::MalformedSignature,
        MlDsa44Error::VerifyFailed,
    );
}

#[test]
fn should_enforce_the_strict_z_norm_bound_for_ml_dsa_65() {
    let v = Vector::read(ML65);
    check_z_bound(
        &v.signature,
        48,
        1 << 19,
        196,
        |s| verify_ml_dsa_65(&v.message, s, &v.key, &v.context),
        MlDsa65Error::MalformedSignature,
        MlDsa65Error::VerifyFailed,
    );
}

#[test]
fn should_bind_the_carried_ml_dsa_key_to_its_stored_hash() {
    let message = b"witness";
    let entry = ml_dsa_65::sign_with_public_key(message, &[7; 32]).expect("test signature");
    let hash = ml_dsa_65::public_key_hash_from_seed(&[7; 32]);
    assert_eq!(verify_ml_dsa_65_hash256(message, &entry, &hash), Ok(()));
    assert!(verify_ml_dsa_65_hash256(b"other", &entry, &hash).is_err());
    for invalid in wrong_lengths(&entry) {
        assert!(verify_ml_dsa_65_hash256(message, &invalid, &hash).is_err());
    }
    for invalid in wrong_lengths(&hash) {
        assert!(verify_ml_dsa_65_hash256(message, &entry, &invalid).is_err());
    }
    let mut changed = entry.clone();
    changed[0] ^= 1;
    assert_eq!(
        verify_ml_dsa_65_hash256(message, &changed, &hash),
        Err(MlDsa65Error::PublicKeyHashMismatch)
    );
    let (carried_key, signature) = entry.split_at(ml_dsa_65::PUBLIC_KEY_SIZE);
    check_hint_unpack(
        signature,
        55,
        6,
        |s| verify_ml_dsa_65_hash256(message, &[carried_key, s].concat(), &hash),
        MlDsa65Error::MalformedSignature,
    );
}

#[test]
fn should_bind_the_carried_composite_key_to_its_stored_hash() {
    let message = b"witness";
    let entry =
        ml_dsa_65_ecdsa_p384::sign_with_public_key(message, &[7; 80]).expect("test signature");
    let hash = ml_dsa_65_ecdsa_p384::public_key_hash_from_private_key(&[7; 80]).expect("test key");
    let verify = |entry: &[u8]| verify_ml_dsa_65_ecdsa_p384_hash256(message, entry, &hash);
    assert_eq!(verify(&entry), Ok(()));
    assert!(verify_ml_dsa_65_ecdsa_p384_hash256(b"other", &entry, &hash).is_err());
    for invalid in wrong_lengths(&entry) {
        assert!(verify(&invalid).is_err());
    }
    for invalid in wrong_lengths(&hash) {
        assert!(verify_ml_dsa_65_ecdsa_p384_hash256(message, &entry, &invalid).is_err());
    }
    // A changed byte in either half of the carried key is caught by the hash.
    for index in [0, ml_dsa_65::PUBLIC_KEY_SIZE] {
        let mut changed = entry.clone();
        changed[index] ^= 1;
        assert_eq!(
            verify(&changed),
            Err(MlDsa65EcdsaP384Error::PublicKeyHashMismatch)
        );
    }
    let (carried, p384_signature) =
        entry.split_at(ml_dsa_65_ecdsa_p384::PUBLIC_KEY_SIZE + ml_dsa_65::SIGNATURE_SIZE);
    let (carried_key, ml_signature) = carried.split_at(ml_dsa_65_ecdsa_p384::PUBLIC_KEY_SIZE);
    check_hint_unpack(
        ml_signature,
        55,
        6,
        |s| verify(&[carried_key, s, p384_signature].concat()),
        MlDsa65EcdsaP384Error::MlDsa65(MlDsa65Error::MalformedSignature),
    );
    let mut high_s = entry.clone();
    negate_p384_s(&mut high_s[carried.len()..]);
    assert_eq!(
        verify(&high_s),
        Err(MlDsa65EcdsaP384Error::EcdsaP384(EcdsaP384Error::HighS))
    );
}

#[test]
fn should_require_both_canonical_halves_of_a_composite_signature() {
    let message = b"witness";
    let context = b"test context";
    let pair = KeyPair::from_private_key(&[7; 80]).expect("test key");
    let key = pair.public_key();
    let signature = pair
        .sign_under_context(message, context)
        .expect("test signature");
    assert_eq!(
        verify_ml_dsa_65_ecdsa_p384(message, &signature, &key, context),
        Ok(())
    );
    assert!(verify_ml_dsa_65_ecdsa_p384(message, &signature, &key, b"").is_err());
    for invalid in wrong_lengths(&signature) {
        assert!(verify_ml_dsa_65_ecdsa_p384(message, &invalid, &key, context).is_err());
    }
    for invalid in wrong_lengths(&key) {
        assert!(verify_ml_dsa_65_ecdsa_p384(message, &signature, &invalid, context).is_err());
    }
    let (ml_signature, p384_signature) = signature.split_at(ml_dsa_65::SIGNATURE_SIZE);
    check_hint_unpack(
        ml_signature,
        55,
        6,
        |s| verify_ml_dsa_65_ecdsa_p384(message, &[s, p384_signature].concat(), &key, context),
        MlDsa65EcdsaP384Error::MlDsa65(MlDsa65Error::MalformedSignature),
    );
    let mut high_s = signature.clone();
    negate_p384_s(&mut high_s[ml_dsa_65::SIGNATURE_SIZE..]);
    assert_eq!(
        verify_ml_dsa_65_ecdsa_p384(message, &high_s, &key, context),
        Err(MlDsa65EcdsaP384Error::EcdsaP384(EcdsaP384Error::HighS))
    );
    for index in [0, ml_dsa_65::SIGNATURE_SIZE] {
        let mut invalid = signature.clone();
        invalid[index] ^= 1;
        assert!(verify_ml_dsa_65_ecdsa_p384(message, &invalid, &key, context).is_err());
    }
}
