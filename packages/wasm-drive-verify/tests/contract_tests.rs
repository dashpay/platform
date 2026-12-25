//! Tests for contract verification functions

use js_sys::Uint8Array;
use wasm_bindgen_test::*;
use wasm_drive_verify::contract_verification::verify_contract::verify_contract;
use wasm_drive_verify::contract_verification::verify_contract_bytes::{
    data_contract_from_proved_bytes, data_contract_from_proved_range_row, verify_contract_bytes,
    verify_contract_history_bytes, verify_contracts_by_range_bytes,
};
use wasm_drive_verify::contract_verification::verify_contract_history::verify_contract_history;

mod common;
use common::*;

wasm_bindgen_test_configure!(run_in_browser);

#[wasm_bindgen_test]
fn test_verify_contract_invalid_id_length() {
    let proof = Uint8Array::from(&mock_proof(100)[..]);
    let invalid_contract_id = Uint8Array::from(&[0u8; 31][..]); // One byte short
    let platform_version = test_platform_version();

    let result = verify_contract(
        &proof,
        None,
        false,
        false,
        &invalid_contract_id,
        platform_version,
    );
    assert_error_contains(
        &result.map(|_| ()),
        "Invalid contract_id length. Expected 32 bytes",
    );
}

#[wasm_bindgen_test]
fn test_verify_contract_history_invalid_parameters() {
    let proof = Uint8Array::from(&mock_proof(100)[..]);
    let contract_id = Uint8Array::from(&mock_identifier()[..]);
    let platform_version = test_platform_version();

    // Test with start_at_date of 0
    let result = verify_contract_history(&proof, &contract_id, 0, None, None, platform_version);
    // Should not panic, actual verification will fail due to mock proof
    assert!(result.is_err());
}

#[wasm_bindgen_test]
fn test_verify_contract_history_large_limit() {
    let proof = Uint8Array::from(&mock_proof(100)[..]);
    let contract_id = Uint8Array::from(&mock_identifier()[..]);
    let platform_version = test_platform_version();

    // Test with very large limit - should be handled gracefully
    let result = verify_contract_history(
        &proof,
        &contract_id,
        0,           // start_at_date
        Some(50000), // large limit within u16 range
        None,        // offset
        platform_version,
    );
    // Should not panic, actual verification will fail due to mock proof
    assert!(result.is_err());
}

#[wasm_bindgen_test]
fn test_verify_contract_bytes_invalid_id_length() {
    let proof = Uint8Array::from(&mock_proof(100)[..]);
    let invalid_contract_id = Uint8Array::from(&[0u8; 31][..]);
    let platform_version = test_platform_version();

    let result = verify_contract_bytes(
        &proof,
        None,
        false,
        false,
        &invalid_contract_id,
        platform_version,
    );
    assert_error_contains(
        &result.map(|_| ()),
        "Invalid contract_id length. Expected 32 bytes",
    );
}

#[wasm_bindgen_test]
fn test_verify_contract_bytes_refuses_a_proof_that_does_not_verify() {
    let proof = Uint8Array::from(&mock_proof(100)[..]);
    let contract_id = Uint8Array::from(&mock_identifier()[..]);
    let platform_version = test_platform_version();

    let result = verify_contract_bytes(&proof, None, false, false, &contract_id, platform_version);
    assert_error_contains(&result.map(|_| ()), "Verification failed");

    let result =
        verify_contract_history_bytes(&proof, &contract_id, 0, None, None, platform_version);
    assert_error_contains(&result.map(|_| ()), "Verification failed");

    let result = verify_contracts_by_range_bytes(&proof, None, None, 10, false, platform_version);
    assert_error_contains(&result.map(|_| ()), "Verification failed");
}

#[wasm_bindgen_test]
fn test_verify_contracts_by_range_bytes_refuses_two_cursors() {
    let proof = Uint8Array::from(&mock_proof(100)[..]);
    let cursor = Uint8Array::from(&mock_identifier()[..]);
    let result = verify_contracts_by_range_bytes(
        &proof,
        Some(cursor.clone()),
        Some(cursor),
        10,
        false,
        test_platform_version(),
    );
    assert_error_contains(
        &result.map(|_| ()),
        "start_after and start_at are mutually exclusive",
    );
}

#[wasm_bindgen_test]
fn test_data_contract_from_proved_bytes_refuses_bytes_that_are_no_contract() {
    let bytes = Uint8Array::from(&[0xFFu8; 40][..]);
    let result = data_contract_from_proved_bytes(&bytes, test_platform_version());
    assert_error_contains(&result.map(|_| ()), "Failed to build contract");

    let contract_id = Uint8Array::from(&mock_identifier()[..]);
    let result = data_contract_from_proved_range_row(&contract_id, &bytes, test_platform_version());
    assert_error_contains(&result.map(|_| ()), "Failed to build contract");

    let short_id = Uint8Array::from(&[0u8; 31][..]);
    let result = data_contract_from_proved_range_row(&short_id, &bytes, test_platform_version());
    assert_error_contains(
        &result.map(|_| ()),
        "Invalid contract_id length. Expected 32 bytes",
    );
}
