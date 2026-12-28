//! An identity Platform proves absent is an answer, not an error: the reads of
//! its balance, nonce, contract nonce and balance and revision return no data
//! and no error, which the JNI layer hands Kotlin as `null`. The keys read
//! passes on the empty key map `fetch_many` gives for it: `{}`.

use super::balance::dash_sdk_identity_fetch_balance;
use super::balance_and_revision::dash_sdk_identity_fetch_balance_and_revision;
use super::contract_nonce::dash_sdk_identity_fetch_contract_nonce;
use super::nonce::dash_sdk_identity_fetch_nonce;
use super::public_keys::dash_sdk_identity_fetch_public_keys;
use crate::sdk::SDKWrapper;
use crate::test_utils::test_utils::destroy_mock_sdk_handle;
use crate::types::{DashSDKResult, DashSDKResultDataType, SDKHandle};
use crate::{dash_sdk_error_free, dash_sdk_string_free};
use dash_sdk::dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dash_sdk::dpp::identity::{IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use dash_sdk::dpp::platform_value::string_encoding::Encoding;
use dash_sdk::dpp::platform_value::BinaryData;
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::query_types::{
    IdentityBalance, IdentityBalanceAndRevision, IdentityContractNonceFetcher,
    IdentityNonceFetcher, IdentityPublicKeys,
};
use std::ffi::{CStr, CString};
use std::os::raw::c_char;

const IDENTITY: [u8; 32] = [7u8; 32];
const CONTRACT: [u8; 32] = [9u8; 32];

fn base58(bytes: [u8; 32]) -> CString {
    CString::new(Identifier::new(bytes).to_string(Encoding::Base58)).expect("no NUL")
}

/// A mock SDK handle that answers a fetch of `$object` for `$query` with `$answer`.
macro_rules! mock_handle_answering {
    ($object:ty, $query:expr, $answer:expr) => {{
        let mut wrapper = Box::new(SDKWrapper::new_mock());
        // The FFI entry point blocks on its own runtime, so this one must be gone first.
        let setup_runtime = tokio::runtime::Runtime::new().expect("create setup runtime");
        setup_runtime.block_on(async {
            wrapper
                .sdk
                .mock()
                .expect_fetch::<$object, _>($query, $answer)
                .await
                .expect("register the answer");
        });
        drop(setup_runtime);
        Box::into_raw(wrapper) as *mut SDKHandle
    }};
}

/// Asserts the call succeeded with no data, and frees nothing (there is nothing).
unsafe fn assert_absent(result: DashSDKResult) {
    if !result.error.is_null() {
        let message = CStr::from_ptr((*result.error).message)
            .to_string_lossy()
            .into_owned();
        dash_sdk_error_free(result.error);
        panic!("an absent identity must not be an error, got: {message}");
    }
    assert!(result.data.is_null(), "an absent identity has no data");
}

/// The string a successful call returned; frees it.
unsafe fn string_of(result: DashSDKResult) -> String {
    assert!(result.error.is_null(), "the call must succeed");
    assert_eq!(result.data_type, DashSDKResultDataType::String);
    assert!(!result.data.is_null(), "a present value has data");
    let text = CStr::from_ptr(result.data as *const c_char)
        .to_string_lossy()
        .into_owned();
    dash_sdk_string_free(result.data as *mut c_char);
    text
}

#[test]
fn should_return_no_data_and_no_error_for_the_balance_of_an_absent_identity() {
    let handle = mock_handle_answering!(IdentityBalance, Identifier::new(IDENTITY), None);
    let id = base58(IDENTITY);
    unsafe { assert_absent(dash_sdk_identity_fetch_balance(handle, id.as_ptr())) };
    destroy_mock_sdk_handle(handle);
}

#[test]
fn should_return_the_balance_of_a_present_identity_as_a_decimal_string() {
    let handle = mock_handle_answering!(IdentityBalance, Identifier::new(IDENTITY), Some(42));
    let id = base58(IDENTITY);
    let balance = unsafe { string_of(dash_sdk_identity_fetch_balance(handle, id.as_ptr())) };
    assert_eq!(balance, "42");
    destroy_mock_sdk_handle(handle);
}

#[test]
fn should_return_no_data_and_no_error_for_the_nonce_of_an_absent_identity() {
    let handle = mock_handle_answering!(IdentityNonceFetcher, Identifier::new(IDENTITY), None);
    let id = base58(IDENTITY);
    unsafe { assert_absent(dash_sdk_identity_fetch_nonce(handle, id.as_ptr())) };
    destroy_mock_sdk_handle(handle);
}

#[test]
fn should_return_the_nonce_of_a_present_identity_as_a_decimal_string() {
    let handle = mock_handle_answering!(
        IdentityNonceFetcher,
        Identifier::new(IDENTITY),
        Some(IdentityNonceFetcher(3))
    );
    let id = base58(IDENTITY);
    let nonce = unsafe { string_of(dash_sdk_identity_fetch_nonce(handle, id.as_ptr())) };
    assert_eq!(nonce, "3");
    destroy_mock_sdk_handle(handle);
}

#[test]
fn should_return_no_data_and_no_error_for_an_absent_contract_nonce() {
    let handle = mock_handle_answering!(
        IdentityContractNonceFetcher,
        (Identifier::new(IDENTITY), Identifier::new(CONTRACT)),
        None
    );
    let id = base58(IDENTITY);
    let contract = base58(CONTRACT);
    unsafe {
        assert_absent(dash_sdk_identity_fetch_contract_nonce(
            handle,
            id.as_ptr(),
            contract.as_ptr(),
        ))
    };
    destroy_mock_sdk_handle(handle);
}

#[test]
fn should_return_a_present_contract_nonce_as_a_decimal_string() {
    let handle = mock_handle_answering!(
        IdentityContractNonceFetcher,
        (Identifier::new(IDENTITY), Identifier::new(CONTRACT)),
        Some(IdentityContractNonceFetcher(8))
    );
    let id = base58(IDENTITY);
    let contract = base58(CONTRACT);
    let nonce = unsafe {
        string_of(dash_sdk_identity_fetch_contract_nonce(
            handle,
            id.as_ptr(),
            contract.as_ptr(),
        ))
    };
    assert_eq!(nonce, "8");
    destroy_mock_sdk_handle(handle);
}

#[test]
fn should_return_no_data_and_no_error_for_the_balance_and_revision_of_an_absent_identity() {
    let handle =
        mock_handle_answering!(IdentityBalanceAndRevision, Identifier::new(IDENTITY), None);
    let id = base58(IDENTITY);
    unsafe {
        assert_absent(dash_sdk_identity_fetch_balance_and_revision(
            handle,
            id.as_ptr(),
        ))
    };
    destroy_mock_sdk_handle(handle);
}

#[test]
fn should_return_the_balance_and_revision_of_a_present_identity_as_json() {
    let handle = mock_handle_answering!(
        IdentityBalanceAndRevision,
        Identifier::new(IDENTITY),
        Some((42, 1))
    );
    let id = base58(IDENTITY);
    let json = unsafe {
        string_of(dash_sdk_identity_fetch_balance_and_revision(
            handle,
            id.as_ptr(),
        ))
    };
    assert_eq!(json, r#"{"balance":42,"revision":1}"#);
    destroy_mock_sdk_handle(handle);
}

#[test]
fn should_return_an_empty_object_for_the_keys_of_an_absent_identity() {
    let mut wrapper = Box::new(SDKWrapper::new_mock());
    // The FFI entry point blocks on its own runtime, so this one must be gone first.
    let setup_runtime = tokio::runtime::Runtime::new().expect("create setup runtime");
    setup_runtime.block_on(async {
        wrapper
            .sdk
            .mock()
            .expect_fetch_many::<KeyID, IdentityPublicKey, _, IdentityPublicKeys>(
                Identifier::new(IDENTITY),
                None,
            )
            .await
            .expect("register the keys answer");
    });
    drop(setup_runtime);
    let handle = Box::into_raw(wrapper) as *mut SDKHandle;
    let id = base58(IDENTITY);
    let json = unsafe { string_of(dash_sdk_identity_fetch_public_keys(handle, id.as_ptr())) };
    assert_eq!(json, "{}");
    destroy_mock_sdk_handle(handle);
}

#[test]
fn should_return_the_keys_of_a_present_identity_as_a_json_object() {
    let key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 0,
        key_type: KeyType::ECDSA_SECP256K1,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::MASTER,
        read_only: false,
        data: BinaryData::new(vec![2u8; 33]),
        disabled_at: None,
        contract_bounds: None,
    });
    let keys: IdentityPublicKeys = [(0, Some(key))].into_iter().collect();
    let mut wrapper = Box::new(SDKWrapper::new_mock());
    let setup_runtime = tokio::runtime::Runtime::new().expect("create setup runtime");
    setup_runtime.block_on(async {
        wrapper
            .sdk
            .mock()
            .expect_fetch_many::<KeyID, IdentityPublicKey, _, IdentityPublicKeys>(
                Identifier::new(IDENTITY),
                Some(keys),
            )
            .await
            .expect("register the keys answer");
    });
    drop(setup_runtime);
    let handle = Box::into_raw(wrapper) as *mut SDKHandle;
    let id = base58(IDENTITY);
    let json = unsafe { string_of(dash_sdk_identity_fetch_public_keys(handle, id.as_ptr())) };
    let json: serde_json::Value = serde_json::from_str(&json).expect("valid json");
    let keys = json.as_object().expect("an object keyed by key id");
    assert_eq!(keys.len(), 1);
    assert!(keys.contains_key("0"), "keyed by key id: {json}");
    destroy_mock_sdk_handle(handle);
}
