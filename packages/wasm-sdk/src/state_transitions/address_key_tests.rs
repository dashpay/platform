//! Every key type a platform address may use derives its key, signs a witness and verifies it,
//! in the module these tests are built into.
//!
//! On wasm32 that module is unoptimised and has Rust's default 1 MiB stack, and a stack that
//! runs out there traps with "memory access out of bounds". The post-quantum schemes keep large
//! keys and signing state on the stack, so a frame that grows by one more key pair is enough to
//! run a path out that fitted before. These tests are what CI has to see that with: one test for
//! each key type, so that the key type that ran out is the test that failed.

use dash_sdk::dpp::address_funds::{
    AddressKeySet, AddressKeySetKey, AddressPublicKey, AddressWitness, P2pqshSigningKey,
    PlatformAddress,
};
use dash_sdk::dpp::identity::KeyType;
use dash_sdk::dpp::version::PlatformVersion;

const SIGNABLE_BYTES: &[u8] = b"the signable bytes of a transition";

/// The private key of a key of `key_type` made of the byte 7: 80 bytes for an
/// ML_DSA_65_ECDSA_P384 key, the ML-DSA-65 seed and then the P-384 scalar, and 32 for the
/// others.
fn private_key(key_type: KeyType) -> Vec<u8> {
    let size = if key_type == KeyType::ML_DSA_65_ECDSA_P384 {
        80
    } else {
        32
    };
    vec![7; size]
}

/// Derives the `P2pqkh` address of a key of `key_type`, and spends from it with each form of
/// witness: the two that carry the key, and the one that leaves it out.
fn derive_sign_and_verify_a_p2pqkh_witness(key_type: KeyType) {
    let platform_version = PlatformVersion::latest();
    let private_key = private_key(key_type);
    let public_key =
        AddressPublicKey::from_private_key(key_type, &private_key).expect("expected a public key");
    let address = public_key.address();

    for store_public_key in [false, true] {
        let witness = AddressWitness::p2pqkh_from_private_key(
            key_type,
            &private_key,
            SIGNABLE_BYTES,
            store_public_key,
        )
        .expect("expected a witness that carries the public key");
        address
            .verify_bytes_against_witness(&witness, None, SIGNABLE_BYTES, platform_version)
            .expect("expected the witness that carries the public key to verify");
    }

    let witness =
        AddressWitness::p2pqkh_stored_key_from_private_key(key_type, &private_key, SIGNABLE_BYTES)
            .expect("expected a witness that leaves the public key out");
    address
        .verify_bytes_against_witness(
            &witness,
            Some(&public_key),
            SIGNABLE_BYTES,
            platform_version,
        )
        .expect("expected the witness that leaves the public key out to verify");
}

/// Derives the `P2pqsh` address of the set whose one key is of `key_type`, and spends from it.
fn derive_sign_and_verify_a_p2pqsh_witness(key_type: KeyType) {
    let platform_version = PlatformVersion::latest();
    let private_key = private_key(key_type);
    let public_key = AddressKeySet::public_key_from_private_key(key_type, &private_key)
        .expect("expected a public key");
    let key_hash = AddressKeySet::key_hash(key_type, &public_key).expect("expected a key hash");
    let address = AddressKeySet::new(
        1,
        vec![AddressKeySetKey { key_type, key_hash }],
        platform_version,
    )
    .expect("expected a key set")
    .address();
    assert!(matches!(address, PlatformAddress::P2pqsh(_)));

    let witness = AddressWitness::p2pqsh_from_keys(
        1,
        &[(key_type, P2pqshSigningKey::PrivateKey(&private_key))],
        SIGNABLE_BYTES,
    )
    .expect("expected a witness");
    address
        .verify_bytes_against_witness(&witness, None, SIGNABLE_BYTES, platform_version)
        .expect("expected the witness to verify");
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
#[cfg_attr(not(target_arch = "wasm32"), test)]
fn should_spend_from_a_p2pqkh_address_of_an_ml_dsa_65_key() {
    derive_sign_and_verify_a_p2pqkh_witness(KeyType::ML_DSA_65);
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
#[cfg_attr(not(target_arch = "wasm32"), test)]
fn should_spend_from_a_p2pqkh_address_of_an_slh_dsa_sha2_128s_key() {
    derive_sign_and_verify_a_p2pqkh_witness(KeyType::SLH_DSA_SHA2_128S);
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
#[cfg_attr(not(target_arch = "wasm32"), test)]
fn should_spend_from_a_p2pqkh_address_of_an_ml_dsa_65_ecdsa_p384_key() {
    derive_sign_and_verify_a_p2pqkh_witness(KeyType::ML_DSA_65_ECDSA_P384);
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
#[cfg_attr(not(target_arch = "wasm32"), test)]
fn should_spend_from_a_p2pqsh_address_of_an_ml_dsa_65_key() {
    derive_sign_and_verify_a_p2pqsh_witness(KeyType::ML_DSA_65);
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
#[cfg_attr(not(target_arch = "wasm32"), test)]
fn should_spend_from_a_p2pqsh_address_of_an_slh_dsa_sha2_128s_key() {
    derive_sign_and_verify_a_p2pqsh_witness(KeyType::SLH_DSA_SHA2_128S);
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
#[cfg_attr(not(target_arch = "wasm32"), test)]
fn should_spend_from_a_p2pqsh_address_of_an_ml_dsa_65_ecdsa_p384_key() {
    derive_sign_and_verify_a_p2pqsh_witness(KeyType::ML_DSA_65_ECDSA_P384);
}
