use super::{
    verify_address_entry, verify_asset_lock_key_entry, verify_identity_key_entry,
    verify_proof_of_possession_entry,
};
use crate::address_funds::{
    AddressFundsFeeStrategyStep, AddressKeySet, AddressKeySetKey, AddressPublicKey, AddressWitness,
    P2pqkhWitnessForm, P2pqshKeyWitness, PlatformAddress,
};
#[cfg(feature = "bls-signatures")]
use crate::bls::SecretKey as BlsSecretKey;
use crate::identity::KeyType::{self, *};
use crate::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use crate::state_transition::split_form::{
    slot_message, split_signed_part, AddressSlot, DecodedStateTransition, RawStateTransition,
    SlotDeclaration, SplitStateTransition, SplitStateTransitionV0,
};
use crate::state_transition::{StateTransition, StateTransitionWitnessSigned};
use crate::tests::utils::{high_s_twin, uncompressed_header_twin};
use crate::util::hash::{hash_double, ripemd160_sha256};
use crate::util::{ecdsa_p384, ml_dsa_44, ml_dsa_65, ml_dsa_65_ecdsa_p384, slh_dsa_sha2_128s};
use crate::ProtocolError;
use dashcore::blockdata::opcodes::all::{OP_CHECKMULTISIG, OP_PUSHNUM_1};
use dashcore::blockdata::script::ScriptBuf;
use platform_value::{BinaryData, Bytes32};
use platform_version::version::mocks::v8_test::TEST_PLATFORM_V8;
use platform_version::version::PlatformVersion;
use secp256k1::ecdsa::RecoverableSignature;
use secp256k1::{Message, PublicKey as Secp256k1PublicKey, SecretKey as Secp256k1SecretKey};
use std::collections::BTreeMap;
use std::sync::LazyLock;

const SIGNED_PART: &[u8] = b"\xff\x01 the signed part of a split-form transaction";
const SLOT_ZERO: &[u8] = b"\xff\x01 the signed part of a split-form transaction\x00";

/// `SIGNED_PART` with one bit of the byte at `position` flipped.
fn mutated(position: usize) -> Vec<u8> {
    let mut bytes = SIGNED_PART.to_vec();
    bytes[position] ^= 1;
    bytes
}

/// Positions whose change every signature must notice: both envelope tag bytes, the middle
/// of the body and its last byte.
fn mutated_parts() -> Vec<Vec<u8>> {
    [0, 1, SIGNED_PART.len() / 2, SIGNED_PART.len() - 1]
        .into_iter()
        .map(mutated)
        .collect()
}

fn version() -> &'static PlatformVersion {
    PlatformVersion::latest()
}

fn flip_last_byte(bytes: &[u8]) -> Vec<u8> {
    let mut bytes = bytes.to_vec();
    if let Some(last) = bytes.last_mut() {
        *last ^= 1;
    }
    bytes
}

fn wrong_lengths(bytes: &[u8]) -> [Vec<u8>; 2] {
    [bytes[..bytes.len() - 1].to_vec(), [bytes, &[0]].concat()]
}

// secp256k1

fn secp_secret(seed: u8) -> Secp256k1SecretKey {
    Secp256k1SecretKey::from_secret_bytes([seed; 32]).expect("a valid scalar")
}

fn compressed_key(seed: u8) -> Vec<u8> {
    Secp256k1PublicKey::from_secret_key(&secp_secret(seed))
        .serialize()
        .to_vec()
}

fn uncompressed_key(seed: u8) -> Vec<u8> {
    Secp256k1PublicKey::from_secret_key(&secp_secret(seed))
        .serialize_uncompressed()
        .to_vec()
}

fn key_hash(seed: u8) -> [u8; 20] {
    ripemd160_sha256(&compressed_key(seed))
}

/// A compact signature over the double SHA-256 digest of `message` with the header of a
/// compressed key, `31 + recid`, and a low `S`. Different `nonce` values give different valid
/// signatures by the same key.
fn secp_sign(seed: u8, message: &[u8], nonce: u8) -> Vec<u8> {
    let signature = RecoverableSignature::sign_ecdsa_recoverable_with_noncedata(
        Message::from_digest(hash_double(message)),
        &secp_secret(seed),
        &[nonce; 32],
    );
    let (recovery_id, compact) = signature.serialize_compact();
    [&[31 + recovery_id.to_u8()][..], &compact].concat()
}

/// The signature with each of the seven other first bytes a compact signature may have.
fn other_headers(signature: &[u8]) -> Vec<Vec<u8>> {
    (27..=34)
        .filter(|&header| header != signature[0])
        .map(|header| {
            let mut other = signature.to_vec();
            other[0] = header;
            other
        })
        .collect()
}

/// The signature with a first byte no compact signature has.
fn invalid_headers(signature: &[u8]) -> Vec<Vec<u8>> {
    [0, 26, 35, 0xff]
        .into_iter()
        .map(|header| {
            let mut other = signature.to_vec();
            other[0] = header;
            other
        })
        .collect()
}

/// The signature with `s` replaced by `n - s`, the high-S form of the same P-384 signature.
fn negate_p384_s(signature: &[u8]) -> Vec<u8> {
    let order = hex::decode(concat!(
        "ffffffffffffffffffffffffffffffffffffffffffffffff",
        "c7634d81f4372ddf581a0db248b0a77aecec196accc52973"
    ))
    .expect("P-384 order");
    let mut signature = signature.to_vec();
    let mut borrow = 0i16;
    for (s, n) in signature[48..].iter_mut().zip(order).rev() {
        let digit = i16::from(n) - i16::from(*s) - borrow;
        *s = digit.rem_euclid(256) as u8;
        borrow = i16::from(digit < 0);
    }
    signature
}

// Identity keys

/// An identity key and its entry over `SLOT_ZERO`.
struct IdentitySigner {
    key_type: KeyType,
    key_data: Vec<u8>,
    entry: Vec<u8>,
}

const P384_SECRET: [u8; 48] = [4; 48];
const COMPOSITE_SECRET: [u8; 80] = [9; 80];

fn identity_signer(key_type: KeyType) -> IdentitySigner {
    let (key_data, entry) = match key_type {
        ECDSA_SECP256K1 => (compressed_key(1), secp_sign(1, SLOT_ZERO, 0)),
        ECDSA_HASH160 => (key_hash(2).to_vec(), secp_sign(2, SLOT_ZERO, 0)),
        #[cfg(feature = "bls-signatures")]
        BLS12_381 => {
            let secret = BlsSecretKey::from_be_bytes(&[3; 32]).expect("a valid scalar");
            (
                secret.public_key().to_bytes().to_vec(),
                secret.sign(SLOT_ZERO).expect("signs").to_bytes().to_vec(),
            )
        }
        ECDSA_P384 => (
            ecdsa_p384::public_key_from_private_key(&P384_SECRET).expect("a valid scalar"),
            ecdsa_p384::sign(SLOT_ZERO, &P384_SECRET).expect("signs"),
        ),
        ML_DSA_44 => (
            ml_dsa_44::public_key_from_seed(&[5; 32]),
            ml_dsa_44::sign(SLOT_ZERO, &[5; 32]).expect("signs"),
        ),
        ML_DSA_65 => (
            ml_dsa_65::public_key_from_seed(&[6; 32]),
            ml_dsa_65::sign(SLOT_ZERO, &[6; 32]).expect("signs"),
        ),
        ML_DSA_65_HASH256 => (
            ml_dsa_65::public_key_hash_from_seed(&[7; 32]).to_vec(),
            ml_dsa_65::sign_with_public_key(SLOT_ZERO, &[7; 32]).expect("signs"),
        ),
        SLH_DSA_SHA2_128S => (
            slh_dsa_sha2_128s::public_key_from_seed(&[8; 32]),
            slh_dsa_sha2_128s::sign(SLOT_ZERO, &[8; 32]).expect("signs"),
        ),
        ML_DSA_65_ECDSA_P384 => (
            ml_dsa_65_ecdsa_p384::public_key_from_private_key(&COMPOSITE_SECRET)
                .expect("a valid key"),
            ml_dsa_65_ecdsa_p384::sign(SLOT_ZERO, &COMPOSITE_SECRET).expect("signs"),
        ),
        ML_DSA_65_ECDSA_P384_HASH256 => (
            ml_dsa_65_ecdsa_p384::public_key_hash_from_private_key(&COMPOSITE_SECRET)
                .expect("a valid key")
                .to_vec(),
            ml_dsa_65_ecdsa_p384::sign_with_public_key(SLOT_ZERO, &COMPOSITE_SECRET)
                .expect("signs"),
        ),
        other => panic!("{other} has no test signer"),
    };
    IdentitySigner {
        key_type,
        key_data,
        entry,
    }
}

/// Every identity key type that signs, signed once: SLH-DSA signing is slow.
static IDENTITY_SIGNERS: LazyLock<Vec<IdentitySigner>> = LazyLock::new(|| {
    [
        ECDSA_SECP256K1,
        ECDSA_HASH160,
        #[cfg(feature = "bls-signatures")]
        BLS12_381,
        ECDSA_P384,
        ML_DSA_44,
        ML_DSA_65,
        ML_DSA_65_HASH256,
        SLH_DSA_SHA2_128S,
        ML_DSA_65_ECDSA_P384,
        ML_DSA_65_ECDSA_P384_HASH256,
    ]
    .into_iter()
    .map(identity_signer)
    .collect()
});

fn signer(key_type: KeyType) -> &'static IdentitySigner {
    IDENTITY_SIGNERS
        .iter()
        .find(|signer| signer.key_type == key_type)
        .expect("a signer of the key type")
}

fn verify_identity(signed_part: &[u8], signer: &IdentitySigner, entry: &[u8]) -> bool {
    verify_identity_key_entry(signed_part, signer.key_type, &signer.key_data, entry).is_ok()
}

#[test]
fn should_verify_an_identity_key_entry_of_every_signing_key_type_over_the_signed_part() {
    for signer in IDENTITY_SIGNERS.iter() {
        let key_type = signer.key_type;
        assert!(
            verify_identity(SIGNED_PART, signer, &signer.entry),
            "{key_type}"
        );
        for part in mutated_parts() {
            assert!(!verify_identity(&part, signer, &signer.entry), "{key_type}");
        }
        assert!(
            !verify_identity(SIGNED_PART, signer, &flip_last_byte(&signer.entry)),
            "{key_type} with a corrupted signature"
        );
        for entry in wrong_lengths(&signer.entry) {
            assert!(
                !verify_identity(SIGNED_PART, signer, &entry),
                "{key_type} entry of {} bytes",
                entry.len()
            );
        }
    }
}

#[test]
fn should_accept_only_the_header_byte_that_names_the_identity_key() {
    // A compressed key: `31 + recid`, the header the signer makes.
    let compressed = signer(ECDSA_SECP256K1);
    assert!((31..=34).contains(&compressed.entry[0]));
    // The same key held uncompressed: `27 + recid`.
    let uncompressed_data = uncompressed_key(1);
    let uncompressed_entry = uncompressed_header_twin(&compressed.entry);
    assert!(verify_identity_key_entry(
        SIGNED_PART,
        ECDSA_SECP256K1,
        &uncompressed_data,
        &uncompressed_entry
    )
    .is_ok());
    // A key hash names the compressed key: `31 + recid` only.
    let hashed = signer(ECDSA_HASH160);

    for (key_data, entry, key_type) in [
        (&compressed.key_data, &compressed.entry, ECDSA_SECP256K1),
        (&uncompressed_data, &uncompressed_entry, ECDSA_SECP256K1),
        (&hashed.key_data, &hashed.entry, ECDSA_HASH160),
    ] {
        let others = other_headers(entry);
        assert_eq!(others.len(), 7);
        for other in others.iter().chain(&invalid_headers(entry)) {
            assert!(
                verify_identity_key_entry(SIGNED_PART, key_type, key_data, other).is_err(),
                "{key_type} key of {} bytes under header {}",
                key_data.len(),
                other[0]
            );
        }
    }
}

#[test]
fn should_refuse_a_high_s_signature_on_every_ecdsa_identity_key() {
    for key_type in [ECDSA_SECP256K1, ECDSA_HASH160] {
        let signer = signer(key_type);
        let twin = high_s_twin(&signer.entry);
        assert!(!verify_identity(SIGNED_PART, signer, &twin), "{key_type}");
    }
    let p384 = signer(ECDSA_P384);
    let twin = negate_p384_s(&p384.entry);
    assert_ne!(twin, p384.entry);
    assert!(!verify_identity(SIGNED_PART, p384, &twin));
}

#[test]
fn should_refuse_an_identity_entry_that_does_not_fit_its_key_type() {
    // Key types that cannot sign.
    for key_type in [
        BIP13_SCRIPT_HASH,
        EDDSA_25519_HASH160,
        ML_KEM_768,
        ML_KEM_1024,
        ML_KEM_768_ECDH_P384,
    ] {
        let ecdsa = signer(ECDSA_SECP256K1);
        assert!(
            verify_identity_key_entry(SIGNED_PART, key_type, &ecdsa.key_data, &ecdsa.entry)
                .is_err(),
            "{key_type}"
        );
    }
    // The same hash and signature verify only under the signing key type.
    let hashed = signer(ECDSA_HASH160);
    assert!(verify_identity(SIGNED_PART, hashed, &hashed.entry));
    assert!(verify_identity_key_entry(
        SIGNED_PART,
        BIP13_SCRIPT_HASH,
        &hashed.key_data,
        &hashed.entry
    )
    .is_err());
    // An ML-DSA-65 entry under an ML-DSA-44 key.
    let ml_dsa_65_signer = signer(ML_DSA_65);
    let ml_dsa_44_signer = signer(ML_DSA_44);
    assert!(verify_identity_key_entry(
        SIGNED_PART,
        ML_DSA_44,
        &ml_dsa_44_signer.key_data,
        &ml_dsa_65_signer.entry
    )
    .is_err());
    // An ECDSA_HASH160 key whose data is not a 20-byte hash.
    assert!(verify_identity_key_entry(
        SIGNED_PART,
        ECDSA_HASH160,
        &compressed_key(2),
        &hashed.entry
    )
    .is_err());
    // A P-384 signature of the wrong length.
    let p384 = signer(ECDSA_P384);
    for entry in wrong_lengths(&p384.entry) {
        assert!(!verify_identity(SIGNED_PART, p384, &entry));
    }
}

#[test]
fn should_require_the_carried_key_of_a_hashed_ml_dsa_65_identity_key_to_hash_to_it() {
    let hashed = signer(ML_DSA_65_HASH256);
    // The hash of another key.
    let other_hash = ml_dsa_65::public_key_hash_from_seed(&[0x77; 32]);
    assert!(
        verify_identity_key_entry(SIGNED_PART, ML_DSA_65_HASH256, &other_hash, &hashed.entry)
            .is_err()
    );
    // A stored hash of the wrong length.
    assert!(verify_identity_key_entry(
        SIGNED_PART,
        ML_DSA_65_HASH256,
        &hashed.key_data[..31],
        &hashed.entry
    )
    .is_err());
    // The right key, but a signature under the empty context string of a full ML_DSA_65 key.
    let public_key = ml_dsa_65::public_key_from_seed(&[7; 32]);
    let plain = ml_dsa_65::sign(SLOT_ZERO, &[7; 32]).expect("signs");
    let entry = [public_key, plain].concat();
    assert!(!verify_identity(SIGNED_PART, hashed, &entry));
}

/// The hashed composite key and the full one here are one key pair, as one identity may hold
/// them: an entry made for either form is refused as the other's.
#[test]
fn should_keep_the_entries_of_a_composite_key_and_of_its_hash_apart() {
    let full = signer(ML_DSA_65_ECDSA_P384);
    let hashed = signer(ML_DSA_65_ECDSA_P384_HASH256);
    let as_hashed = [&full.key_data[..], &full.entry].concat();
    assert_eq!(as_hashed.len(), hashed.entry.len());
    assert!(!verify_identity(SIGNED_PART, hashed, &as_hashed));
    let as_full = &hashed.entry[ml_dsa_65_ecdsa_p384::PUBLIC_KEY_SIZE..];
    assert_eq!(as_full.len(), full.entry.len());
    assert!(!verify_identity(SIGNED_PART, full, as_full));

    // The hash of another key, and a stored hash of the wrong length.
    let other_hash =
        ml_dsa_65_ecdsa_p384::public_key_hash_from_private_key(&[0x77; 80]).expect("a valid key");
    for key_data in [&other_hash[..], &hashed.key_data[..31]] {
        assert!(verify_identity_key_entry(
            SIGNED_PART,
            ML_DSA_65_ECDSA_P384_HASH256,
            key_data,
            &hashed.entry
        )
        .is_err());
    }
}

#[test]
fn should_require_both_halves_of_a_composite_identity_signature() {
    let composite = signer(ML_DSA_65_ECDSA_P384);
    let mut ml_dsa_half = composite.entry.clone();
    ml_dsa_half[0] ^= 1;
    let p384_half = flip_last_byte(&composite.entry);
    for entry in [ml_dsa_half, p384_half] {
        assert!(!verify_identity(SIGNED_PART, composite, &entry));
    }
}

#[cfg(feature = "bls-signatures")]
#[test]
fn should_refuse_a_bls_identity_signature_outside_the_subgroup() {
    let bls = signer(BLS12_381);
    // A point on the curve outside the prime-order subgroup: x.c0 = 2, x.c1 = 0.
    let mut off_subgroup = vec![0; 96];
    off_subgroup[0] = 0xa0;
    off_subgroup[95] = 2;
    assert!(!verify_identity(SIGNED_PART, bls, &off_subgroup));
}

// Proofs of possession

#[test]
fn should_verify_a_proof_of_possession_only_with_a_full_key_being_added() {
    for signer in IDENTITY_SIGNERS.iter() {
        let key_type = signer.key_type;
        let verify = |part: &[u8], entry: &[u8]| {
            verify_proof_of_possession_entry(part, 0, key_type, &signer.key_data, entry).is_ok()
        };
        if matches!(
            key_type,
            ECDSA_HASH160 | ML_DSA_65_HASH256 | ML_DSA_65_ECDSA_P384_HASH256
        ) {
            // A hashed key is added without a proof of possession.
            assert!(!verify(SIGNED_PART, &signer.entry), "{key_type}");
            continue;
        }
        assert!(verify(SIGNED_PART, &signer.entry), "{key_type}");
        for part in mutated_parts() {
            assert!(!verify(&part, &signer.entry), "{key_type}");
        }
        assert!(
            !verify(SIGNED_PART, &flip_last_byte(&signer.entry)),
            "{key_type}"
        );
        for entry in wrong_lengths(&signer.entry) {
            assert!(!verify(SIGNED_PART, &entry), "{key_type}");
        }
    }
    let ecdsa = signer(ECDSA_SECP256K1);
    assert!(verify_proof_of_possession_entry(
        SIGNED_PART,
        0,
        ML_KEM_768,
        &ecdsa.key_data,
        &ecdsa.entry
    )
    .is_err());
}

#[test]
fn should_refuse_a_proof_of_possession_in_any_but_its_one_secp256k1_form() {
    let ecdsa = signer(ECDSA_SECP256K1);
    let verify = |entry: &[u8]| {
        verify_proof_of_possession_entry(SIGNED_PART, 0, ECDSA_SECP256K1, &ecdsa.key_data, entry)
            .is_ok()
    };
    assert!(verify(&ecdsa.entry));
    assert!(!verify(&high_s_twin(&ecdsa.entry)));
    for other in other_headers(&ecdsa.entry) {
        assert!(!verify(&other), "header {}", other[0]);
    }
    let p384 = signer(ECDSA_P384);
    assert!(verify_proof_of_possession_entry(
        SIGNED_PART,
        0,
        ECDSA_P384,
        &p384.key_data,
        &negate_p384_s(&p384.entry)
    )
    .is_err());
}

// Asset lock key

#[test]
fn should_verify_an_asset_lock_signature_with_the_compressed_key_of_its_hash() {
    let hash = key_hash(0x11);
    let signature = secp_sign(0x11, SLOT_ZERO, 0);
    assert!(verify_asset_lock_key_entry(SIGNED_PART, &hash, &signature).is_ok());

    // Another asset lock key, and the hash of the uncompressed form of the signing key.
    let uncompressed_hash = ripemd160_sha256(&uncompressed_key(0x11));
    for wrong_hash in [key_hash(0x12), uncompressed_hash] {
        assert!(verify_asset_lock_key_entry(SIGNED_PART, &wrong_hash, &signature).is_err());
    }
    // A header naming an uncompressed key, every other first byte, and a high S.
    assert!(
        verify_asset_lock_key_entry(SIGNED_PART, &hash, &uncompressed_header_twin(&signature))
            .is_err()
    );
    for other in other_headers(&signature)
        .into_iter()
        .chain(invalid_headers(&signature))
        .chain([high_s_twin(&signature)])
        .chain(wrong_lengths(&signature))
    {
        assert!(verify_asset_lock_key_entry(SIGNED_PART, &hash, &other).is_err());
    }
    for part in mutated_parts() {
        assert!(verify_asset_lock_key_entry(&part, &hash, &signature).is_err());
    }
}

// P2PKH

fn verify_slot(
    signed_part: &[u8],
    address: &PlatformAddress,
    slot: &AddressSlot,
    witness: &AddressWitness,
) -> Result<(), ProtocolError> {
    verify_address_entry(signed_part, 0, address, slot, witness, None, version())
}

fn p2pkh_witness(signature: Vec<u8>) -> AddressWitness {
    AddressWitness::P2pkh {
        signature: signature.into(),
    }
}

#[test]
fn should_verify_a_p2pkh_slot_by_recovering_the_key_of_its_hash() {
    let address = PlatformAddress::P2pkh(key_hash(0x13));
    let signature = secp_sign(0x13, SLOT_ZERO, 0);
    let verify = |part: &[u8], address: &PlatformAddress, signature: Vec<u8>| {
        verify_slot(
            part,
            address,
            &AddressSlot::P2pkh,
            &p2pkh_witness(signature),
        )
        .is_ok()
    };
    assert!(verify(SIGNED_PART, &address, signature.clone()));
    assert!(!verify(
        SIGNED_PART,
        &PlatformAddress::P2pkh(key_hash(0x14)),
        signature.clone()
    ));
    for other in other_headers(&signature)
        .into_iter()
        .chain([high_s_twin(&signature)])
        .chain(wrong_lengths(&signature))
    {
        assert!(!verify(SIGNED_PART, &address, other));
    }
    for part in mutated_parts() {
        assert!(!verify(&part, &address, signature.clone()));
    }
    // The declaration and witness of a P2PKH input do not authorize another address type.
    assert!(!verify(
        SIGNED_PART,
        &PlatformAddress::P2sh(key_hash(0x13)),
        signature
    ));
}

// P2SH

/// `OP_threshold <keys> OP_n OP_CHECKMULTISIG` over the compressed keys of `seeds`.
fn multisig_script(threshold: u8, seeds: &[u8]) -> Vec<u8> {
    let mut script = vec![OP_PUSHNUM_1.to_u8() + threshold - 1];
    for &seed in seeds {
        let key = compressed_key(seed);
        script.push(key.len() as u8);
        script.extend_from_slice(&key);
    }
    script.push(OP_PUSHNUM_1.to_u8() + seeds.len() as u8 - 1);
    script.push(OP_CHECKMULTISIG.to_u8());
    script
}

fn p2sh_address(script: &[u8]) -> PlatformAddress {
    PlatformAddress::P2sh(
        *ScriptBuf::from_bytes(script.to_vec())
            .script_hash()
            .as_byte_array(),
    )
}

fn verify_p2sh_entry(
    signed_part: &[u8],
    address: &PlatformAddress,
    script: &[u8],
    checks: u8,
    signatures: &[Vec<u8>],
) -> bool {
    let witness = AddressWitness::P2sh {
        signatures: signatures.iter().cloned().map(BinaryData::new).collect(),
        redeem_script: script.to_vec().into(),
    };
    verify_slot(
        signed_part,
        address,
        &AddressSlot::P2sh { checks },
        &witness,
    )
    .is_ok()
}

fn sign_all(seeds: &[u8]) -> Vec<Vec<u8>> {
    seeds
        .iter()
        .map(|&seed| secp_sign(seed, SLOT_ZERO, 0))
        .collect()
}

#[test]
fn should_reject_a_non_point_only_when_the_multisig_walk_reaches_it() {
    let mut script = multisig_script(1, &[0x21, 0x22]);
    // Keep the compressed prefix and replace the second x coordinate with a non-field value.
    script[37..69].fill(0xff);
    let address = p2sh_address(&script);
    for checks in [1, 2] {
        assert!(verify_p2sh_entry(
            SIGNED_PART,
            &address,
            &script,
            checks,
            &sign_all(&[0x21])
        ));
    }
    let witness = AddressWitness::P2sh {
        signatures: vec![secp_sign(0x22, SLOT_ZERO, 0).into()],
        redeem_script: script.into(),
    };
    let error = verify_slot(
        SIGNED_PART,
        &address,
        &AddressSlot::P2sh { checks: 2 },
        &witness,
    )
    .unwrap_err();
    assert!(error
        .to_string()
        .contains("invalid public key in the redeem script"));
}

#[test]
fn should_bound_the_walk_of_a_two_of_three_script_by_its_check_count() {
    let script = multisig_script(2, &[0x21, 0x22, 0x23]);
    let address = p2sh_address(&script);
    let verify = |checks: u8, signers: &[u8]| {
        verify_p2sh_entry(SIGNED_PART, &address, &script, checks, &sign_all(signers))
    };
    // The first two keys sign under a bound of two or three.
    assert!(verify(2, &[0x21, 0x22]));
    assert!(verify(3, &[0x21, 0x22]));
    // The last two keys, or the first and the last, need a bound of three.
    for signers in [[0x22, 0x23], [0x21, 0x23]] {
        assert!(!verify(2, &signers), "{signers:?}");
        assert!(verify(3, &signers), "{signers:?}");
    }
    // A bound beyond the script's keys, and bounds below the last match.
    for signers in [[0x21, 0x22], [0x22, 0x23], [0x21, 0x23]] {
        assert!(!verify(4, &signers), "{signers:?}");
        assert!(!verify(0, &signers), "{signers:?}");
        assert!(!verify(1, &signers), "{signers:?}");
    }
    // Signatures out of the order of their keys.
    assert!(!verify(3, &[0x22, 0x21]));
}

#[test]
fn should_refuse_repeated_script_keys_only_in_split_form() {
    let (k, l) = (0x25, 0x26);
    let script = multisig_script(2, &[k, k, l]);
    let address = p2sh_address(&script);
    for signers in [[k, l], [k, k]] {
        let signatures = sign_all(&signers);
        let witness = AddressWitness::P2sh {
            signatures: signatures.iter().cloned().map(BinaryData::new).collect(),
            redeem_script: script.clone().into(),
        };
        for legacy in [PlatformVersion::get(15).unwrap(), version()] {
            address
                .verify_bytes_against_witness(&witness, None, SLOT_ZERO, legacy)
                .unwrap();
        }
        assert!(!verify_p2sh_entry(
            SIGNED_PART,
            &address,
            &script,
            3,
            &signatures
        ));
    }
    let script = multisig_script(1, &[k, l, l]);
    assert!(!verify_p2sh_entry(
        SIGNED_PART,
        &p2sh_address(&script),
        &script,
        1,
        &sign_all(&[k])
    ));
}

#[test]
fn should_refuse_a_p2sh_entry_with_a_wrong_script_or_signature() {
    let seeds = [0x28, 0x29, 0x2a];
    let script = multisig_script(2, &seeds);
    let address = p2sh_address(&script);
    let [s1, s2, s3]: [Vec<u8>; 3] = sign_all(&seeds).try_into().expect("three signatures");
    let verify = |address: &PlatformAddress, signatures: &[Vec<u8>]| {
        verify_p2sh_entry(SIGNED_PART, address, &script, 3, signatures)
    };
    assert!(verify(&address, &[s1.clone(), s2.clone()]));

    // A redeem script that does not hash to the address.
    let other_address = p2sh_address(&multisig_script(2, &[0x28, 0x29, 0x2b]));
    assert!(!verify(&other_address, &[s1.clone(), s2.clone()]));

    for signatures in [
        // High S, another header, and a signature by no key of the script.
        vec![high_s_twin(&s1), s2.clone()],
        vec![s1.clone(), high_s_twin(&s2)],
        vec![uncompressed_header_twin(&s1), s2.clone()],
        vec![s1.clone(), secp_sign(0x2b, SLOT_ZERO, 0)],
        // A placeholder in front of, between or instead of the signatures.
        vec![vec![], s1.clone(), s2.clone()],
        vec![vec![0], s2.clone()],
        vec![s1.clone(), vec![]],
        // Fewer or more signatures than the threshold.
        vec![s1.clone()],
        vec![s1.clone(), s2.clone(), s3.clone()],
    ] {
        assert!(!verify(&address, &signatures));
    }
    for other in other_headers(&s1) {
        assert!(!verify(&address, &[other, s2.clone()]));
    }
    for part in mutated_parts() {
        assert!(!verify_p2sh_entry(
            &part,
            &address,
            &script,
            3,
            &[s1.clone(), s2.clone()]
        ));
    }
}

// P2PQKH

const P2PQKH_SECRET: [u8; 32] = [0x31; 32];

fn p2pqkh_key(key_type: KeyType, secret: &[u8]) -> AddressPublicKey {
    AddressPublicKey::from_private_key(key_type, secret).expect("a valid key")
}

fn p2pqkh_sign(key_type: KeyType, secret: &[u8], form: P2pqkhWitnessForm) -> Vec<u8> {
    AddressPublicKey::sign_witness(key_type, secret, form, SLOT_ZERO).expect("signs")
}

fn carried(key_type: KeyType, public_key: &[u8], signature: &[u8]) -> AddressWitness {
    AddressWitness::P2pqkh {
        key_type,
        public_key: public_key.to_vec().into(),
        signature: signature.to_vec().into(),
        store_public_key: false,
    }
}

fn to_store(
    key_type: KeyType,
    public_key: &[u8],
    signature: &[u8],
) -> (AddressSlot, AddressWitness) {
    (
        AddressSlot::P2pqkh {
            key_type,
            public_key_to_store: Some(public_key.to_vec().into()),
        },
        AddressWitness::P2pqkh {
            key_type,
            public_key: public_key.to_vec().into(),
            signature: signature.to_vec().into(),
            store_public_key: true,
        },
    )
}

fn stored(key_type: KeyType, signature: &[u8]) -> (AddressSlot, AddressWitness) {
    (
        AddressSlot::P2pqkhStoredKey { key_type },
        AddressWitness::P2pqkhStoredKey {
            key_type,
            signature: signature.to_vec().into(),
        },
    )
}

fn carried_slot(key_type: KeyType) -> AddressSlot {
    AddressSlot::P2pqkh {
        key_type,
        public_key_to_store: None,
    }
}

#[test]
fn should_verify_each_p2pqkh_form_under_its_own_context_string() {
    for (key_type, secret) in [
        (ML_DSA_65, P2PQKH_SECRET.as_slice()),
        (ML_DSA_65_ECDSA_P384, COMPOSITE_SECRET.as_slice()),
    ] {
        let key = p2pqkh_key(key_type, secret);
        let address = key.address();
        let public_key = key.data().as_slice();
        let carries = p2pqkh_sign(key_type, secret, P2pqkhWitnessForm::CarriesPublicKey);
        let stores = p2pqkh_sign(key_type, secret, P2pqkhWitnessForm::CarriesPublicKeyToStore);
        let uses = p2pqkh_sign(key_type, secret, P2pqkhWitnessForm::UsesStoredPublicKey);

        let check_carried = |part: &[u8], signature: &[u8]| {
            verify_slot(
                part,
                &address,
                &carried_slot(key_type),
                &carried(key_type, public_key, signature),
            )
            .is_ok()
        };
        let check_to_store = |part: &[u8], signature: &[u8]| {
            let (slot, witness) = to_store(key_type, public_key, signature);
            verify_slot(part, &address, &slot, &witness).is_ok()
        };
        let check_stored = |part: &[u8], signature: &[u8]| {
            let (slot, witness) = stored(key_type, signature);
            verify_address_entry(part, 0, &address, &slot, &witness, Some(&key), version()).is_ok()
        };

        assert!(check_carried(SIGNED_PART, &carries), "{key_type}");
        assert!(check_to_store(SIGNED_PART, &stores), "{key_type}");
        assert!(check_stored(SIGNED_PART, &uses), "{key_type}");
        // A signature of one form verifies in no other.
        for signature in [&stores, &uses] {
            assert!(!check_carried(SIGNED_PART, signature), "{key_type}");
        }
        for signature in [&carries, &uses] {
            assert!(!check_to_store(SIGNED_PART, signature), "{key_type}");
        }
        for signature in [&carries, &stores] {
            assert!(!check_stored(SIGNED_PART, signature), "{key_type}");
        }
        for (signature, check) in [
            (&carries, &check_carried as &dyn Fn(&[u8], &[u8]) -> bool),
            (&stores, &check_to_store),
            (&uses, &check_stored),
        ] {
            assert!(
                !check(SIGNED_PART, &flip_last_byte(signature)),
                "{key_type}"
            );
            let mut first_half = signature.clone();
            first_half[0] ^= 1;
            assert!(!check(SIGNED_PART, &first_half), "{key_type}");
            for wrong in wrong_lengths(signature) {
                assert!(!check(SIGNED_PART, &wrong), "{key_type}");
            }
            for part in mutated_parts() {
                assert!(!check(&part, signature), "{key_type}");
            }
        }
    }
}

#[test]
fn should_refuse_a_p2pqkh_key_that_does_not_hash_to_the_address_or_fit_its_type() {
    let key = p2pqkh_key(ML_DSA_65, &P2PQKH_SECRET);
    let address = key.address();
    let public_key = key.data().as_slice();
    let other_address = p2pqkh_key(ML_DSA_65, &[0x32; 32]).address();
    let carries = p2pqkh_sign(
        ML_DSA_65,
        &P2PQKH_SECRET,
        P2pqkhWitnessForm::CarriesPublicKey,
    );
    let stores = p2pqkh_sign(
        ML_DSA_65,
        &P2PQKH_SECRET,
        P2pqkhWitnessForm::CarriesPublicKeyToStore,
    );

    // The key of another address.
    assert!(verify_slot(
        SIGNED_PART,
        &other_address,
        &carried_slot(ML_DSA_65),
        &carried(ML_DSA_65, public_key, &carries)
    )
    .is_err());
    let (slot, witness) = to_store(ML_DSA_65, public_key, &stores);
    assert!(verify_slot(SIGNED_PART, &other_address, &slot, &witness).is_err());

    // A key of the wrong length.
    for wrong in wrong_lengths(public_key) {
        assert!(verify_slot(
            SIGNED_PART,
            &address,
            &carried_slot(ML_DSA_65),
            &carried(ML_DSA_65, &wrong, &carries)
        )
        .is_err());
        let (slot, witness) = to_store(ML_DSA_65, &wrong, &stores);
        assert!(verify_slot(SIGNED_PART, &address, &slot, &witness).is_err());
    }

    // A declared type the key is not of, or one an address does not take.
    for key_type in [
        SLH_DSA_SHA2_128S,
        ML_DSA_65_ECDSA_P384,
        ECDSA_SECP256K1,
        ML_DSA_44,
    ] {
        assert!(verify_slot(
            SIGNED_PART,
            &address,
            &carried_slot(key_type),
            &carried(key_type, public_key, &carries)
        )
        .is_err());
        let (slot, witness) = to_store(key_type, public_key, &stores);
        assert!(verify_slot(SIGNED_PART, &address, &slot, &witness).is_err());
    }

    // A witness that does not match its declaration: another type, a key to store that differs
    // from the declared one, a carried key under a declaration to store one.
    assert!(verify_slot(
        SIGNED_PART,
        &address,
        &carried_slot(SLH_DSA_SHA2_128S),
        &carried(ML_DSA_65, public_key, &carries)
    )
    .is_err());
    let (slot, _) = to_store(ML_DSA_65, public_key, &stores);
    let (_, other_witness) = to_store(
        ML_DSA_65,
        p2pqkh_key(ML_DSA_65, &[0x32; 32]).data().as_slice(),
        &stores,
    );
    assert!(verify_slot(SIGNED_PART, &address, &slot, &other_witness).is_err());
    assert!(verify_slot(
        SIGNED_PART,
        &address,
        &slot,
        &carried(ML_DSA_65, public_key, &stores)
    )
    .is_err());
}

#[test]
fn should_refuse_a_stored_key_slot_without_a_stored_key_of_the_declared_type() {
    let key = p2pqkh_key(ML_DSA_65, &P2PQKH_SECRET);
    let address = key.address();
    let uses = p2pqkh_sign(
        ML_DSA_65,
        &P2PQKH_SECRET,
        P2pqkhWitnessForm::UsesStoredPublicKey,
    );
    let (slot, witness) = stored(ML_DSA_65, &uses);
    let verify =
        |stored_key: Option<&AddressPublicKey>, slot: &AddressSlot, witness: &AddressWitness| {
            verify_address_entry(
                SIGNED_PART,
                0,
                &address,
                slot,
                witness,
                stored_key,
                version(),
            )
            .is_ok()
        };
    assert!(verify(Some(&key), &slot, &witness));
    // No key stored, another key stored, and a stored key of another type.
    assert!(!verify(None, &slot, &witness));
    let other = p2pqkh_key(ML_DSA_65, &[0x32; 32]);
    assert!(!verify(Some(&other), &slot, &witness));
    let composite = p2pqkh_key(ML_DSA_65_ECDSA_P384, &COMPOSITE_SECRET);
    assert!(!verify(Some(&composite), &slot, &witness));
    // A declaration of another type than the stored key.
    let (other_slot, other_witness) = stored(ML_DSA_65_ECDSA_P384, &uses);
    assert!(!verify(Some(&key), &other_slot, &other_witness));
    assert!(!verify(Some(&key), &other_slot, &witness));
}

// P2PQSH

/// A member of a key set: its type, private key and public key.
struct Member {
    key_type: KeyType,
    secret: Vec<u8>,
    public_key: Vec<u8>,
}

fn member(key_type: KeyType, secret: &[u8]) -> Member {
    Member {
        key_type,
        secret: secret.to_vec(),
        public_key: AddressKeySet::public_key_from_private_key(key_type, secret)
            .expect("a valid key"),
    }
}

impl Member {
    fn set_key(&self) -> AddressKeySetKey {
        AddressKeySetKey {
            key_type: self.key_type,
            key_hash: AddressKeySet::key_hash(self.key_type, &self.public_key).expect("hashes"),
        }
    }

    fn witness(&self, signs: bool, address_hash: &[u8; 32]) -> P2pqshKeyWitness {
        if signs {
            P2pqshKeyWitness::Signature {
                key_type: self.key_type,
                public_key: self.public_key.clone().into(),
                signature: AddressKeySet::sign(
                    self.key_type,
                    &self.secret,
                    address_hash,
                    SLOT_ZERO,
                )
                .expect("signs")
                .into(),
            }
        } else {
            P2pqshKeyWitness::Hash {
                key_type: self.key_type,
                key_hash: Bytes32::new(self.set_key().key_hash),
            }
        }
    }
}

/// Two ML-DSA-65 keys and a composite key, two of which sign.
fn members() -> Vec<Member> {
    vec![
        member(ML_DSA_65, &[0x41; 32]),
        member(ML_DSA_65, &[0x42; 32]),
        member(ML_DSA_65_ECDSA_P384, &COMPOSITE_SECRET),
    ]
}

fn p2pqsh_slot(threshold: u8, key_types: &[KeyType], counts: &[(KeyType, u8)]) -> AddressSlot {
    AddressSlot::P2pqsh {
        threshold,
        key_types: key_types.to_vec(),
        signer_counts: counts.iter().copied().collect::<BTreeMap<_, _>>(),
    }
}

fn p2pqsh_witness(
    threshold: u8,
    members: &[&Member],
    signs: &[bool],
    address_hash: &[u8; 32],
) -> AddressWitness {
    AddressWitness::P2pqsh {
        threshold,
        keys: members
            .iter()
            .zip(signs)
            .map(|(member, &signs)| member.witness(signs, address_hash))
            .collect(),
    }
}

fn set_hash(threshold: u8, members: &[&Member]) -> [u8; 32] {
    let keys = members.iter().map(|member| member.set_key()).collect();
    AddressKeySet::new(threshold, keys, version())
        .expect("a valid set")
        .hash()
}

const SET_TYPES: [KeyType; 3] = [ML_DSA_65, ML_DSA_65, ML_DSA_65_ECDSA_P384];

#[test]
fn should_verify_different_p2pqsh_signer_subsets_with_the_same_counts() {
    let members = members();
    let members: Vec<&Member> = members.iter().collect();
    let hash = set_hash(2, &members);
    let address = PlatformAddress::P2pqsh(hash);

    // One ML-DSA-65 key and the composite key: either ML-DSA-65 key may sign.
    let slot = p2pqsh_slot(2, &SET_TYPES, &[(ML_DSA_65, 1), (ML_DSA_65_ECDSA_P384, 1)]);
    for signs in [[true, false, true], [false, true, true]] {
        let witness = p2pqsh_witness(2, &members, &signs, &hash);
        assert!(
            verify_slot(SIGNED_PART, &address, &slot, &witness).is_ok(),
            "{signs:?}"
        );
        for part in mutated_parts() {
            assert!(verify_slot(&part, &address, &slot, &witness).is_err());
        }
    }
    // Both ML-DSA-65 keys and no composite signer: the zero count is declared.
    let slot = p2pqsh_slot(2, &SET_TYPES, &[(ML_DSA_65, 2), (ML_DSA_65_ECDSA_P384, 0)]);
    let witness = p2pqsh_witness(2, &members, &[true, true, false], &hash);
    assert!(verify_slot(SIGNED_PART, &address, &slot, &witness).is_ok());
}

#[test]
fn should_refuse_a_p2pqsh_entry_that_breaks_its_declaration_or_the_key_set() {
    let owned = members();
    let members: Vec<&Member> = owned.iter().collect();
    let hash = set_hash(2, &members);
    let address = PlatformAddress::P2pqsh(hash);
    let counts = [(ML_DSA_65, 1), (ML_DSA_65_ECDSA_P384, 1)];
    let slot = p2pqsh_slot(2, &SET_TYPES, &counts);
    let signs = [true, false, true];
    let witness = p2pqsh_witness(2, &members, &signs, &hash);
    assert!(verify_slot(SIGNED_PART, &address, &slot, &witness).is_ok());
    let refused = |address: &PlatformAddress, slot: &AddressSlot, witness: &AddressWitness| {
        verify_slot(SIGNED_PART, address, slot, witness).is_err()
    };

    // The address of another set: the same keys in another order.
    let reordered = [members[1], members[0], members[2]];
    let other_address = PlatformAddress::P2pqsh(set_hash(2, &reordered));
    assert!(refused(&other_address, &slot, &witness));

    // A set holding one key twice, whose address commits to it.
    let doubled = [members[0], members[0], members[2]];
    let doubled_keys: Vec<AddressKeySetKey> = doubled.iter().map(|m| m.set_key()).collect();
    let doubled_hash =
        AddressKeySet::hash_of_keys(2, &doubled_keys).expect("an address of three keys");
    assert!(refused(
        &PlatformAddress::P2pqsh(doubled_hash),
        &slot,
        &p2pqsh_witness(2, &doubled, &signs, &doubled_hash)
    ));

    // A corrupted signature, and a signature made for another set.
    let AddressWitness::P2pqsh { keys, .. } = &witness else {
        unreachable!()
    };
    let mut corrupted = keys.clone();
    if let P2pqshKeyWitness::Signature { signature, .. } = &mut corrupted[0] {
        *signature = flip_last_byte(signature.as_slice()).into();
    }
    assert!(refused(
        &address,
        &slot,
        &AddressWitness::P2pqsh {
            threshold: 2,
            keys: corrupted
        }
    ));
    let other_set_hash = set_hash(2, &reordered);
    assert!(refused(
        &address,
        &slot,
        &p2pqsh_witness(2, &members, &signs, &other_set_hash)
    ));

    // Signers whose count by type differs from the declaration, with the right total.
    assert!(refused(
        &address,
        &slot,
        &p2pqsh_witness(2, &members, &[true, true, false], &hash)
    ));
    // Too few and too many signers.
    for signs in [[true, false, false], [true, true, true]] {
        assert!(refused(
            &address,
            &slot,
            &p2pqsh_witness(2, &members, &signs, &hash)
        ));
    }

    // Declarations the witness cannot meet: counts that do not sum to the threshold, exceed
    // the keys of a type, leave out a type present or name a type absent.
    for counts in [
        vec![(ML_DSA_65, 1), (ML_DSA_65_ECDSA_P384, 0)],
        vec![(ML_DSA_65, 3), (ML_DSA_65_ECDSA_P384, 1)],
        vec![(ML_DSA_65, 2)],
        vec![
            (ML_DSA_65, 1),
            (SLH_DSA_SHA2_128S, 0),
            (ML_DSA_65_ECDSA_P384, 1),
        ],
    ] {
        assert!(
            refused(&address, &p2pqsh_slot(2, &SET_TYPES, &counts), &witness),
            "{counts:?}"
        );
    }
    // A key type the witness does not hold, a key count it does not have, another threshold.
    assert!(refused(
        &address,
        &p2pqsh_slot(
            2,
            &[ML_DSA_65, ML_DSA_65, SLH_DSA_SHA2_128S],
            &[(ML_DSA_65, 1), (SLH_DSA_SHA2_128S, 1)]
        ),
        &witness
    ));
    assert!(refused(
        &address,
        &p2pqsh_slot(2, &SET_TYPES[..2], &[(ML_DSA_65, 2)]),
        &witness
    ));
    assert!(refused(
        &address,
        &p2pqsh_slot(1, &SET_TYPES, &[(ML_DSA_65, 1), (ML_DSA_65_ECDSA_P384, 0)]),
        &witness
    ));

    // A signing key whose bytes are not of its declared type.
    let mut wrong_type = keys.clone();
    if let P2pqshKeyWitness::Signature { key_type, .. } = &mut wrong_type[2] {
        *key_type = ML_DSA_65;
    }
    assert!(refused(
        &address,
        &p2pqsh_slot(2, &[ML_DSA_65; 3], &[(ML_DSA_65, 2)]),
        &AddressWitness::P2pqsh {
            threshold: 2,
            keys: wrong_type
        }
    ));
}

// Every slot kind

type Check = Box<dyn Fn(&[u8]) -> Result<(), ProtocolError>>;

/// An address input, its slot and witness, and the key stored for it.
type AddressCase = (
    PlatformAddress,
    AddressSlot,
    AddressWitness,
    Option<AddressPublicKey>,
);

#[test]
fn should_refuse_every_slot_kind_when_a_byte_of_the_signed_part_changes() {
    let mut checks: Vec<(&str, Check)> = Vec::new();
    for signer in IDENTITY_SIGNERS.iter() {
        checks.push((
            "identity key",
            Box::new(move |part| {
                verify_identity_key_entry(part, signer.key_type, &signer.key_data, &signer.entry)
            }),
        ));
        if signer.key_type.is_unique_key_type() {
            checks.push((
                "proof of possession",
                Box::new(move |part| {
                    verify_proof_of_possession_entry(
                        part,
                        0,
                        signer.key_type,
                        &signer.key_data,
                        &signer.entry,
                    )
                }),
            ));
        }
    }
    let asset_lock = secp_sign(0x51, SLOT_ZERO, 0);
    checks.push((
        "asset lock",
        Box::new(move |part| verify_asset_lock_key_entry(part, &key_hash(0x51), &asset_lock)),
    ));

    let mut addresses: Vec<AddressCase> = vec![(
        PlatformAddress::P2pkh(key_hash(0x52)),
        AddressSlot::P2pkh,
        p2pkh_witness(secp_sign(0x52, SLOT_ZERO, 0)),
        None,
    )];
    let script = multisig_script(2, &[0x53, 0x54, 0x55]);
    addresses.push((
        p2sh_address(&script),
        AddressSlot::P2sh { checks: 3 },
        AddressWitness::P2sh {
            signatures: sign_all(&[0x53, 0x55])
                .into_iter()
                .map(BinaryData::new)
                .collect(),
            redeem_script: script.into(),
        },
        None,
    ));
    let key = p2pqkh_key(ML_DSA_65, &P2PQKH_SECRET);
    let public_key = key.data().as_slice();
    let carries = p2pqkh_sign(
        ML_DSA_65,
        &P2PQKH_SECRET,
        P2pqkhWitnessForm::CarriesPublicKey,
    );
    addresses.push((
        key.address(),
        carried_slot(ML_DSA_65),
        carried(ML_DSA_65, public_key, &carries),
        None,
    ));
    let uses = p2pqkh_sign(
        ML_DSA_65,
        &P2PQKH_SECRET,
        P2pqkhWitnessForm::UsesStoredPublicKey,
    );
    let (slot, witness) = stored(ML_DSA_65, &uses);
    addresses.push((key.address(), slot, witness, Some(key.clone())));
    let stores = p2pqkh_sign(
        ML_DSA_65,
        &P2PQKH_SECRET,
        P2pqkhWitnessForm::CarriesPublicKeyToStore,
    );
    let (slot, witness) = to_store(ML_DSA_65, public_key, &stores);
    addresses.push((key.address(), slot, witness, None));
    let owned = members();
    let members: Vec<&Member> = owned.iter().collect();
    let hash = set_hash(2, &members);
    addresses.push((
        PlatformAddress::P2pqsh(hash),
        p2pqsh_slot(2, &SET_TYPES, &[(ML_DSA_65, 1), (ML_DSA_65_ECDSA_P384, 1)]),
        p2pqsh_witness(2, &members, &[false, true, true], &hash),
        None,
    ));
    for (address, slot, witness, stored_key) in addresses {
        checks.push((
            "address",
            Box::new(move |part| {
                verify_address_entry(
                    part,
                    0,
                    &address,
                    &slot,
                    &witness,
                    stored_key.as_ref(),
                    version(),
                )
            }),
        ));
    }

    for (name, check) in &checks {
        assert!(check(SIGNED_PART).is_ok(), "{name}");
        for part in mutated_parts() {
            assert!(check(&part).is_err(), "{name}");
        }
    }
}

// A decoded transaction

/// A transfer from a P2PKH, a P2SH, a P2PQKH and a P2PQSH address, with the templates of
/// their witnesses: what a signer supplies before the signatures exist.
fn transfer_templates() -> (AddressFundsTransferTransitionV0, Vec<Member>) {
    let p2pkh = PlatformAddress::P2pkh(key_hash(0x61));
    let script = multisig_script(2, &[0x62, 0x63, 0x64]);
    let p2sh = p2sh_address(&script);
    let p2pqkh = p2pqkh_key(ML_DSA_65, &P2PQKH_SECRET);
    let owned = members();
    let set: Vec<&Member> = owned.iter().collect();
    let set_hash = set_hash(2, &set);
    let p2pqsh = PlatformAddress::P2pqsh(set_hash);

    let mut templates = BTreeMap::new();
    templates.insert(p2pkh, p2pkh_witness(vec![]));
    templates.insert(
        p2sh,
        AddressWitness::P2sh {
            signatures: vec![],
            redeem_script: script.into(),
        },
    );
    templates.insert(
        p2pqkh.address(),
        carried(ML_DSA_65, p2pqkh.data().as_slice(), &[]),
    );
    let keys = owned
        .iter()
        .zip([true, false, true])
        .map(|(member, signs)| {
            if signs {
                P2pqshKeyWitness::Signature {
                    key_type: member.key_type,
                    public_key: member.public_key.clone().into(),
                    signature: BinaryData::default(),
                }
            } else {
                member.witness(false, &set_hash)
            }
        })
        .collect();
    templates.insert(p2pqsh, AddressWitness::P2pqsh { threshold: 2, keys });

    let inputs = templates
        .keys()
        .enumerate()
        .map(|(nonce, address)| (*address, (nonce as u32 + 1, 1_000_000)))
        .collect();
    let mut outputs = BTreeMap::new();
    outputs.insert(PlatformAddress::P2pkh(key_hash(0x65)), 3_000_000);
    let transfer = AddressFundsTransferTransitionV0 {
        inputs,
        outputs,
        fee_strategy: vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
        user_fee_increase: 0,
        input_witnesses: templates.into_values().collect(),
    };
    (transfer, owned)
}

/// The witness `template` signed over `signed_part`.
fn sign_template(
    template: &AddressWitness,
    address: &PlatformAddress,
    members: &[Member],
    signed_part: &[u8],
) -> AddressWitness {
    match template {
        AddressWitness::P2pkh { .. } => p2pkh_witness(secp_sign(0x61, signed_part, 0)),
        AddressWitness::P2sh { redeem_script, .. } => AddressWitness::P2sh {
            signatures: [0x62, 0x64]
                .into_iter()
                .map(|seed| BinaryData::new(secp_sign(seed, signed_part, 0)))
                .collect(),
            redeem_script: redeem_script.clone(),
        },
        AddressWitness::P2pqkh { public_key, .. } => AddressWitness::P2pqkh {
            key_type: ML_DSA_65,
            public_key: public_key.clone(),
            signature: AddressPublicKey::sign_witness(
                ML_DSA_65,
                &P2PQKH_SECRET,
                P2pqkhWitnessForm::CarriesPublicKey,
                signed_part,
            )
            .expect("signs")
            .into(),
            store_public_key: false,
        },
        AddressWitness::P2pqsh { threshold, keys } => {
            let PlatformAddress::P2pqsh(address_hash) = address else {
                unreachable!()
            };
            AddressWitness::P2pqsh {
                threshold: *threshold,
                keys: keys
                    .iter()
                    .zip(members)
                    .map(|(key, member)| match key {
                        P2pqshKeyWitness::Signature { .. } => P2pqshKeyWitness::Signature {
                            key_type: member.key_type,
                            public_key: member.public_key.clone().into(),
                            signature: AddressKeySet::sign(
                                member.key_type,
                                &member.secret,
                                address_hash,
                                signed_part,
                            )
                            .expect("signs")
                            .into(),
                        },
                        hash => hash.clone(),
                    })
                    .collect(),
            }
        }
        AddressWitness::P2pqkhStoredKey { .. } => unreachable!(),
    }
}

fn decode(raw: &RawStateTransition) -> SplitStateTransitionV0 {
    let DecodedStateTransition::Split(SplitStateTransition::V0(decoded)) =
        raw.decode(None, &TEST_PLATFORM_V8).expect("decodes")
    else {
        panic!("expected the split form")
    };
    decoded
}

/// The address slots of a decoded transfer, with their inputs and joined witnesses.
fn address_slots(
    decoded: &SplitStateTransitionV0,
) -> Vec<(PlatformAddress, AddressSlot, AddressWitness)> {
    let StateTransition::AddressFundsTransfer(transfer) = &decoded.transition else {
        panic!("expected a transfer")
    };
    let slots = decoded.slots.iter().map(|slot| match slot {
        SlotDeclaration::Address(slot) => slot.clone(),
        other => panic!("expected an address slot, got {other:?}"),
    });
    transfer
        .inputs()
        .keys()
        .zip(slots)
        .zip(transfer.witnesses())
        .map(|((address, slot), witness)| (*address, slot, witness.clone()))
        .collect()
}

#[test]
fn should_verify_the_address_slots_of_a_decoded_split_transfer() {
    let (mut transfer, members) = transfer_templates();
    let unsigned: StateTransition = AddressFundsTransferTransition::V0(transfer.clone()).into();
    let signed_part = split_signed_part(&unsigned, &TEST_PLATFORM_V8).expect("a signed part");
    transfer.input_witnesses = transfer
        .inputs
        .keys()
        .zip(&transfer.input_witnesses)
        .enumerate()
        .map(|(index, (address, template))| {
            sign_template(
                template,
                address,
                &members,
                &slot_message(&signed_part, index).unwrap(),
            )
        })
        .collect();
    let signed: StateTransition = AddressFundsTransferTransition::V0(transfer).into();

    let raw = RawStateTransition::split(&signed, None, &TEST_PLATFORM_V8).expect("splits");
    let decoded = decode(&raw);
    assert_eq!(decoded.signed_part, signed_part);
    let slots = address_slots(&decoded);
    assert_eq!(slots.len(), 4);
    for (index, (address, slot, witness)) in slots.iter().enumerate() {
        assert!(
            verify_address_entry(
                &decoded.signed_part,
                index,
                address,
                slot,
                witness,
                None,
                &TEST_PLATFORM_V8
            )
            .is_ok(),
            "{slot:?}"
        );
    }

    // Without its witness the transaction keeps its declarations and authorizes nothing.
    let pruned = decode(&RawStateTransition {
        transaction: raw.transaction,
        witness: None,
    });
    assert_eq!(pruned.signed_part, signed_part);
    for (index, (address, slot, witness)) in address_slots(&pruned).iter().enumerate() {
        assert!(
            verify_address_entry(
                &pruned.signed_part,
                index,
                address,
                slot,
                witness,
                None,
                &TEST_PLATFORM_V8
            )
            .is_err(),
            "{slot:?}"
        );
    }
}
