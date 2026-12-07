//! The public keys Platform addresses have stored (`getAddressesPublicKeys`, protocol
//! version 16).
//!
//! One export marshals `AddressPublicKey::fetch_many` of rs-sdk. The SDK owns every rule:
//! the protocol version gate, the limit on addresses per request, which addresses can store
//! a key, the key sizes and the proof. This module parses the addresses, calls the SDK and
//! copies its answer out.

use dash_sdk::dpp::address_funds::PlatformAddress;
use dash_sdk::platform::address_public_keys::{AddressPublicKey, AddressPublicKeys};
use dash_sdk::platform::FetchMany;
use std::collections::BTreeSet;
use std::panic::{self, AssertUnwindSafe};

use crate::sdk::SDKWrapper;
use crate::types::SDKHandle;
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, FFIError};

/// One address of the answer and the public key it has stored.
#[repr(C)]
pub struct DashSDKAddressPublicKeyEntry {
    /// The address in storage form (type byte then the hash). Owned by the map.
    pub address: *mut u8,
    /// Length of `address`.
    pub address_len: usize,
    /// Whether the address has stored a public key. `false` also for an address of a type
    /// that cannot store one.
    pub has_public_key: bool,
    /// The number of the stored key's `KeyType`. Meaningful only when `has_public_key`.
    pub key_type: u8,
    /// The encoded public key, owned by the map. Null without a stored key.
    pub public_key: *mut u8,
    /// Length of `public_key`, 0 without a stored key.
    pub public_key_len: usize,
}

/// The answer of [`dash_sdk_addresses_fetch_public_keys`]: one entry per distinct address
/// asked, in the SDK's order. Free it with [`dash_sdk_address_public_key_map_free`], or free
/// the whole result with `dash_sdk_result_free`.
#[repr(C)]
pub struct DashSDKAddressPublicKeyMap {
    /// The entries, null when `count` is 0.
    pub entries: *mut DashSDKAddressPublicKeyEntry,
    /// Number of entries.
    pub count: usize,
}

/// Fetch the public keys some Platform addresses have stored, verified against a proof.
///
/// # Parameters
/// - `sdk_handle`: SDK handle
/// - `addresses`: `addresses_count` pointers, each to one address in storage form (type byte
///   then 20 or 32 bytes), as `PlatformAddress::to_bytes` writes it. Any address type may be
///   asked.
/// - `address_lengths`: the length of each address
/// - `addresses_count`: number of addresses. With 0, both arrays may be null and the empty
///   set goes to the SDK unchanged; a node refuses a proved request without addresses, so
///   this returns that error.
///
/// # Returns
/// A `DashSDKResult` with `data_type = AddressPublicKeyMap` and a `DashSDKAddressPublicKeyMap`
/// holding one entry per distinct address: its stored key, or `has_public_key = false`. An
/// address repeated in the input is answered once. Errors:
/// - `InvalidParameter` for a null handle or array, a null or empty address, or bytes that are
///   not exactly one address;
/// - the SDK's error otherwise, among them a network below protocol version 16 and a node
///   refusing more addresses than it answers in one request.
///
/// # Safety
/// - `sdk_handle` must be a valid SDK handle.
/// - When `addresses_count > 0`, `addresses` and `address_lengths` must each point to
///   `addresses_count` elements, and each address pointer to as many bytes as its length.
/// - All pointers must stay valid for the duration of the call.
/// - The caller owns the returned map and frees it with `dash_sdk_address_public_key_map_free`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_addresses_fetch_public_keys(
    sdk_handle: *const SDKHandle,
    addresses: *const *const u8,
    address_lengths: *const usize,
    addresses_count: usize,
) -> DashSDKResult {
    // SAFETY: catch_unwind is kept intentionally despite `panic = "abort"` in the release profile.
    // With panic=abort, catch_unwind is optimized away (zero cost). But keeping it:
    // 1. Acts as a safety net if the panic strategy is ever changed (e.g., for debugging)
    // 2. Documents the intent that panics must not cross this FFI boundary
    // 3. Follows defense-in-depth for FFI safety
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        dash_sdk_addresses_fetch_public_keys_inner(
            sdk_handle,
            addresses,
            address_lengths,
            addresses_count,
        )
    }));

    match result {
        Ok(result) => result,
        Err(panic_info) => {
            let panic_message = if let Some(s) = panic_info.downcast_ref::<&str>() {
                s.to_string()
            } else if let Some(s) = panic_info.downcast_ref::<String>() {
                s.clone()
            } else {
                "Unknown panic occurred during address public keys fetch".to_string()
            };
            DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InternalError,
                format!("Panic during address public keys fetch: {}", panic_message),
            ))
        }
    }
}

unsafe fn dash_sdk_addresses_fetch_public_keys_inner(
    sdk_handle: *const SDKHandle,
    addresses: *const *const u8,
    address_lengths: *const usize,
    addresses_count: usize,
) -> DashSDKResult {
    if sdk_handle.is_null()
        || (addresses_count > 0 && (addresses.is_null() || address_lengths.is_null()))
    {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "SDK handle, addresses, or address lengths is null".to_string(),
        ));
    }

    let platform_addresses = match parse_addresses(addresses, address_lengths, addresses_count) {
        Ok(addresses) => addresses,
        Err(error) => return DashSDKResult::error(error),
    };

    let wrapper = &*(sdk_handle as *const SDKWrapper);
    // `try_block_on`, not `block_on`: a worker thread the OS will not create comes back as an
    // error instead of a panic, which aborts the host app on iOS.
    let result: Result<AddressPublicKeys, FFIError> = wrapper
        .runtime
        .try_block_on(AddressPublicKey::fetch_many(
            &wrapper.sdk,
            platform_addresses,
        ))
        .and_then(|answer| answer.map_err(FFIError::from));

    match result {
        Ok(public_keys) => DashSDKResult::success_address_public_key_map(into_map(public_keys)),
        Err(error) => DashSDKResult::error(error.into()),
    }
}

/// The addresses the caller named, each decoded with `PlatformAddress::from_bytes_exact`.
///
/// # Safety
/// As [`dash_sdk_addresses_fetch_public_keys`]; with `count == 0` no pointer is read.
unsafe fn parse_addresses(
    addresses: *const *const u8,
    address_lengths: *const usize,
    count: usize,
) -> Result<BTreeSet<PlatformAddress>, DashSDKError> {
    if count == 0 {
        return Ok(BTreeSet::new());
    }
    let pointers = std::slice::from_raw_parts(addresses, count);
    let lengths = std::slice::from_raw_parts(address_lengths, count);
    pointers
        .iter()
        .zip(lengths)
        .enumerate()
        .map(|(i, (&pointer, &len))| {
            if pointer.is_null() || len == 0 {
                return Err(DashSDKError::new(
                    DashSDKErrorCode::InvalidParameter,
                    format!("Address at index {} is null or empty", i),
                ));
            }
            PlatformAddress::from_bytes_exact(std::slice::from_raw_parts(pointer, len)).map_err(
                |e| {
                    DashSDKError::new(
                        DashSDKErrorCode::InvalidParameter,
                        format!("Invalid address bytes at index {}: {}", i, e),
                    )
                },
            )
        })
        .collect()
}

/// A heap copy of `bytes` the map owns: its pointer and length, or null and 0 for none.
fn into_raw_bytes(bytes: Vec<u8>) -> (*mut u8, usize) {
    if bytes.is_empty() {
        return (std::ptr::null_mut(), 0);
    }
    let len = bytes.len();
    (Box::into_raw(bytes.into_boxed_slice()) as *mut u8, len)
}

/// The SDK's answer as an FFI map, in its order, moving each key's bytes out.
fn into_map(public_keys: AddressPublicKeys) -> DashSDKAddressPublicKeyMap {
    let entries: Vec<DashSDKAddressPublicKeyEntry> = public_keys
        .into_iter()
        .map(|(address, stored)| {
            let (address, address_len) = into_raw_bytes(address.to_bytes());
            let (has_public_key, key_type, (public_key, public_key_len)) = match stored {
                Some(public_key) => {
                    let (key_type, data) = public_key.into_parts();
                    (true, key_type as u8, into_raw_bytes(data.0))
                }
                None => (false, 0, (std::ptr::null_mut(), 0)),
            };
            DashSDKAddressPublicKeyEntry {
                address,
                address_len,
                has_public_key,
                key_type,
                public_key,
                public_key_len,
            }
        })
        .collect();
    if entries.is_empty() {
        return DashSDKAddressPublicKeyMap {
            entries: std::ptr::null_mut(),
            count: 0,
        };
    }
    let count = entries.len();
    DashSDKAddressPublicKeyMap {
        entries: Box::into_raw(entries.into_boxed_slice()) as *mut DashSDKAddressPublicKeyEntry,
        count,
    }
}

/// Free a map [`dash_sdk_addresses_fetch_public_keys`] returned: every entry's address and
/// key bytes, the entries and the map.
///
/// # Safety
/// - `map` must be null (a no-op) or a map this SDK returned and not yet freed.
/// - Do not use `map` after this call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_address_public_key_map_free(
    map: *mut DashSDKAddressPublicKeyMap,
) {
    if map.is_null() {
        return;
    }
    let map = Box::from_raw(map);
    if map.entries.is_null() || map.count == 0 {
        return;
    }
    let entries = Box::from_raw(std::ptr::slice_from_raw_parts_mut(map.entries, map.count));
    for entry in entries.iter() {
        free_raw_bytes(entry.address, entry.address_len);
        free_raw_bytes(entry.public_key, entry.public_key_len);
    }
}

/// # Safety
/// `bytes` must be null or a buffer of `len` bytes [`into_raw_bytes`] made.
unsafe fn free_raw_bytes(bytes: *mut u8, len: usize) {
    if !bytes.is_null() && len > 0 {
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
            bytes, len,
        )));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_utils::test_utils::{
        create_mock_sdk_handle_at_latest_version, destroy_mock_sdk_handle,
    };
    use crate::{dash_sdk_error_free, dash_sdk_result_free, DashSDKResultDataType};
    use dash_sdk::dpp::identity::KeyType;

    fn ml_dsa_65_key() -> AddressPublicKey {
        AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &[7; 32])
            .expect("expected an ML-DSA-65 public key")
    }

    /// A mock SDK handle at the latest protocol version answering `addresses` with `answer`.
    fn handle_answering(
        addresses: BTreeSet<PlatformAddress>,
        answer: AddressPublicKeys,
    ) -> *mut SDKHandle {
        let handle = create_mock_sdk_handle_at_latest_version();
        // Registering expectations is async, and the export blocks on its own runtime, so
        // this runtime must be gone by the time it runs.
        let setup_runtime = tokio::runtime::Runtime::new().expect("create setup runtime");
        setup_runtime.block_on(async {
            // SAFETY: the handle was just made from a boxed `SDKWrapper` and nothing else
            // holds it.
            let wrapper = unsafe { &mut *(handle as *mut SDKWrapper) };
            wrapper
                .sdk
                .mock()
                .expect_fetch_many(addresses, Some(answer))
                .await
                .expect("register the answer");
        });
        drop(setup_runtime);
        handle
    }

    /// Call the export with `addresses` as storage-form byte strings.
    fn fetch(handle: *const SDKHandle, addresses: &[Vec<u8>]) -> DashSDKResult {
        let pointers: Vec<*const u8> = addresses.iter().map(|a| a.as_ptr()).collect();
        let lengths: Vec<usize> = addresses.iter().map(Vec::len).collect();
        unsafe {
            dash_sdk_addresses_fetch_public_keys(
                handle,
                pointers.as_ptr(),
                lengths.as_ptr(),
                addresses.len(),
            )
        }
    }

    /// The error code of a failed result, freeing the error.
    fn error_code(result: DashSDKResult) -> DashSDKErrorCode {
        assert!(!result.error.is_null(), "expected an error");
        assert!(result.data.is_null());
        let code = unsafe { (*result.error).code };
        unsafe { dash_sdk_error_free(result.error) };
        code
    }

    unsafe fn bytes(pointer: *const u8, len: usize) -> Vec<u8> {
        if pointer.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(pointer, len).to_vec()
        }
    }

    #[test]
    fn should_copy_out_a_stored_key_and_no_key_for_the_rest_in_the_sdk_order() {
        let public_key = ml_dsa_65_key();
        let stored_at = public_key.address();
        let without_key = PlatformAddress::P2pqkh([3; 32]);
        let p2pkh = PlatformAddress::P2pkh([1; 20]);
        let addresses = BTreeSet::from([stored_at, without_key, p2pkh]);
        let answer: AddressPublicKeys = addresses
            .iter()
            .map(|address| {
                let stored = (*address == stored_at).then(|| public_key.clone());
                (*address, stored)
            })
            .collect();
        let handle = handle_answering(addresses, answer.clone());

        // The P2PKH address is asked as its 21 bytes, the others as their 33. The address
        // with the stored key is asked twice and answered once.
        let result = fetch(
            handle,
            &[
                without_key.to_bytes(),
                p2pkh.to_bytes(),
                stored_at.to_bytes(),
                stored_at.to_bytes(),
            ],
        );

        assert!(result.error.is_null(), "the fetch must succeed");
        assert_eq!(result.data_type, DashSDKResultDataType::AddressPublicKeyMap);
        let map = result.data as *mut DashSDKAddressPublicKeyMap;
        let entries = unsafe { std::slice::from_raw_parts((*map).entries, (*map).count) };
        assert_eq!(entries.len(), 3);
        for (entry, (address, stored)) in entries.iter().zip(answer.iter()) {
            assert_eq!(
                unsafe { bytes(entry.address, entry.address_len) },
                address.to_bytes()
            );
            match stored {
                Some(key) => {
                    assert!(entry.has_public_key);
                    assert_eq!(entry.key_type, KeyType::ML_DSA_65 as u8);
                    assert_eq!(entry.public_key_len, 1952);
                    assert_eq!(
                        unsafe { bytes(entry.public_key, entry.public_key_len) },
                        key.data().to_vec()
                    );
                }
                None => {
                    assert!(!entry.has_public_key);
                    assert!(entry.public_key.is_null());
                    assert_eq!(entry.public_key_len, 0);
                }
            }
        }
        assert_eq!(entries.iter().filter(|e| e.has_public_key).count(), 1);

        unsafe { dash_sdk_address_public_key_map_free(map) };
        destroy_mock_sdk_handle(handle);
    }

    /// No addresses are not answered in the FFI: the empty set goes to the SDK, here a mock
    /// that answers it with an empty map (a node refuses it).
    #[test]
    fn should_hand_no_addresses_to_the_sdk_without_reading_null_arrays() {
        let handle = handle_answering(BTreeSet::new(), AddressPublicKeys::new());

        let result = unsafe {
            dash_sdk_addresses_fetch_public_keys(handle, std::ptr::null(), std::ptr::null(), 0)
        };

        assert!(result.error.is_null(), "the mock answers the empty set");
        let map = result.data as *mut DashSDKAddressPublicKeyMap;
        assert_eq!(unsafe { (*map).count }, 0);
        assert!(unsafe { (*map).entries.is_null() });
        unsafe { dash_sdk_address_public_key_map_free(map) };
        destroy_mock_sdk_handle(handle);
    }

    #[test]
    fn should_refuse_bytes_that_are_not_exactly_one_address() {
        let handle = create_mock_sdk_handle_at_latest_version();
        let mut too_long = PlatformAddress::P2pkh([1; 20]).to_bytes();
        too_long.push(0);
        let cases = [
            vec![0x02; 21],
            too_long,
            vec![0x09; 33],
            PlatformAddress::P2pqkh([2; 32]).to_bytes()[..21].to_vec(),
        ];
        for address in cases {
            assert_eq!(
                error_code(fetch(handle, std::slice::from_ref(&address))),
                DashSDKErrorCode::InvalidParameter,
                "{}",
                hex::encode(&address)
            );
        }
        destroy_mock_sdk_handle(handle);
    }

    #[test]
    fn should_refuse_a_null_or_empty_address_and_null_arrays() {
        let handle = create_mock_sdk_handle_at_latest_version();
        let lengths = [21usize];
        let null_address = [std::ptr::null::<u8>()];
        let result = unsafe {
            dash_sdk_addresses_fetch_public_keys(handle, null_address.as_ptr(), lengths.as_ptr(), 1)
        };
        assert_eq!(error_code(result), DashSDKErrorCode::InvalidParameter);
        assert_eq!(
            error_code(fetch(handle, &[Vec::new()])),
            DashSDKErrorCode::InvalidParameter
        );
        let result = unsafe {
            dash_sdk_addresses_fetch_public_keys(handle, std::ptr::null(), lengths.as_ptr(), 1)
        };
        assert_eq!(error_code(result), DashSDKErrorCode::InvalidParameter);
        destroy_mock_sdk_handle(handle);
    }

    #[test]
    fn should_refuse_a_null_sdk_handle() {
        let address = PlatformAddress::P2pqkh([2; 32]).to_bytes();
        assert_eq!(
            error_code(fetch(std::ptr::null(), &[address])),
            DashSDKErrorCode::InvalidParameter
        );
    }

    #[test]
    fn should_free_a_null_map_and_a_map_with_and_without_keys() {
        unsafe { dash_sdk_address_public_key_map_free(std::ptr::null_mut()) };

        let public_key = ml_dsa_65_key();
        let answer: AddressPublicKeys = [
            (public_key.address(), Some(public_key.clone())),
            (PlatformAddress::P2pkh([1; 20]), None),
        ]
        .into_iter()
        .collect();
        let map = Box::into_raw(Box::new(into_map(answer)));
        unsafe { dash_sdk_address_public_key_map_free(map) };

        let mut result = DashSDKResult::success_address_public_key_map(into_map(
            [(public_key.address(), Some(public_key))]
                .into_iter()
                .collect(),
        ));
        unsafe { dash_sdk_result_free(&mut result) };
        assert!(result.data.is_null());
    }
}
