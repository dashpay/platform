//! JNI export for the public keys Platform addresses have stored
//! (`dash_sdk_addresses_fetch_public_keys`, Swift
//! `Addresses.getPublicKeys(addressesBytesList:)`).
//!
//! The export frames the addresses for the C function and copies its map into
//! a BLOB in the map's order. The protocol version gate, the limit per
//! request, which addresses can store a key and the key sizes are Rust's; the
//! frame reads no type byte and checks no length against one.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.AddressPublicKeysNative`.

use crate::destinations::{decode_rows, parse_address_rows};
use crate::results::take_error;
use crate::support::{guard, throw_sdk_exception};
use jni::objects::{JByteArray, JClass};
use jni::sys::{jbyteArray, jlong};
use jni::JNIEnv;
use rs_sdk_ffi::{
    dash_sdk_address_public_key_map_free, dash_sdk_addresses_fetch_public_keys,
    dash_sdk_result_free, DashSDKAddressPublicKeyEntry, DashSDKAddressPublicKeyMap,
    DashSDKResultDataType, SDKHandle,
};
use std::ptr;

/// The stored public keys of some Platform addresses, verified against a
/// proof. Null after throwing: code 1 for a null or malformed `addresses`
/// BLOB, the rs-sdk-ffi code for a refused address or a failed query, and
/// code 4 for a result of an unexpected type.
///
/// `addresses` layout (big-endian): `u32 rowCount` then per row
/// `u8 addressLen, u8[addressLen] address`, each address in storage form
/// (21 or 33 bytes), as the typed destination rows frame them.
///
/// Returned BLOB layout (big-endian): `u32 entryCount`, per entry
/// `bytes address, u8 hasPublicKey (0/1), u8 keyType, bytes publicKey`,
/// where `bytes` is `u32 len` then that many bytes. Without a stored key
/// `keyType` is 0 and `publicKey` is empty. One entry per distinct address,
/// in Rust's order.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_AddressPublicKeysNative_fetchPublicKeys(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    addresses: JByteArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(rows) = decode_rows(env, &addresses, "addresses", parse_address_rows) else {
            return ptr::null_mut();
        };
        let pointers: Vec<*const u8> = rows.iter().map(|row| row.as_ptr()).collect();
        let lengths: Vec<usize> = rows.iter().map(Vec::len).collect();
        // SAFETY: `rows`, `pointers` and `lengths` outlive the call.
        let mut result = unsafe {
            dash_sdk_addresses_fetch_public_keys(
                sdk as *const SDKHandle,
                pointers.as_ptr(),
                lengths.as_ptr(),
                rows.len(),
            )
        };
        if unsafe { take_error(env, &result) } {
            return ptr::null_mut();
        }
        if result.data.is_null() || result.data_type != DashSDKResultDataType::AddressPublicKeyMap {
            // Frees whatever payload it carries; the FFI returns neither case.
            unsafe { dash_sdk_result_free(&mut result) };
            throw_sdk_exception(env, 4, "the address query returned an unexpected result");
            return ptr::null_mut();
        }
        let map = result.data as *mut DashSDKAddressPublicKeyMap;
        let blob = unsafe { encode_public_key_map(&*map) };
        unsafe { dash_sdk_address_public_key_map_free(map) };
        env.byte_array_from_slice(&blob)
            .map(|array| array.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

fn put_bytes(out: &mut Vec<u8>, value: &[u8]) {
    out.extend_from_slice(&(value.len() as u32).to_be_bytes());
    out.extend_from_slice(value);
}

/// `len` bytes at `data`, or an empty slice for null or 0.
///
/// # Safety
/// `data` must be null or point to `len` bytes that outlive the slice.
unsafe fn bytes<'a>(data: *const u8, len: usize) -> &'a [u8] {
    if data.is_null() || len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(data, len) }
    }
}

/// Copy `map` into the BLOB the export documents, in the map's order.
///
/// # Safety
/// `map.entries` must be null or `map.count` entries, each pointer null or
/// as many bytes as its length.
unsafe fn encode_public_key_map(map: &DashSDKAddressPublicKeyMap) -> Vec<u8> {
    let entries: &[DashSDKAddressPublicKeyEntry] = if map.entries.is_null() || map.count == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(map.entries, map.count) }
    };
    let mut out = Vec::new();
    out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for entry in entries {
        put_bytes(&mut out, unsafe { bytes(entry.address, entry.address_len) });
        out.push(u8::from(entry.has_public_key));
        out.push(entry.key_type);
        put_bytes(&mut out, unsafe {
            bytes(entry.public_key, entry.public_key_len)
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::address_funds::PlatformAddress;

    /// Mirrored by `ADDRESS_PUBLIC_KEYS_GOLDEN_HEX` in the Kotlin
    /// `AddressPublicKeysDecodingTest`: a 33-byte address with a 3-byte key of
    /// type 5, then a 21-byte address without a key. Change both together.
    const ADDRESS_PUBLIC_KEYS_GOLDEN_HEX: &str = concat!(
        "00000002",
        "00000021",
        "021111111111111111111111111111111111111111111111111111111111111111",
        "01",
        "05",
        "00000003",
        "aabbcc",
        "00000015",
        "002222222222222222222222222222222222222222",
        "00",
        "00",
        "00000000",
    );

    fn entry(address: &mut [u8], key: Option<(u8, &mut [u8])>) -> DashSDKAddressPublicKeyEntry {
        let (has_public_key, key_type, public_key, public_key_len) = match key {
            Some((key_type, key)) => (true, key_type, key.as_mut_ptr(), key.len()),
            None => (false, 0, ptr::null_mut(), 0),
        };
        DashSDKAddressPublicKeyEntry {
            address: address.as_mut_ptr(),
            address_len: address.len(),
            has_public_key,
            key_type,
            public_key,
            public_key_len,
        }
    }

    #[test]
    fn should_encode_each_entry_with_its_key_or_none_in_the_map_order() {
        let mut p2pqkh = PlatformAddress::P2pqkh([0x11; 32]).to_bytes();
        let mut p2pkh = PlatformAddress::P2pkh([0x22; 20]).to_bytes();
        let mut key = vec![0xaa, 0xbb, 0xcc];
        let mut entries = [
            entry(&mut p2pqkh, Some((5, &mut key))),
            entry(&mut p2pkh, None),
        ];
        let map = DashSDKAddressPublicKeyMap {
            entries: entries.as_mut_ptr(),
            count: entries.len(),
        };

        let blob = unsafe { encode_public_key_map(&map) };

        assert_eq!(hex::encode(blob), ADDRESS_PUBLIC_KEYS_GOLDEN_HEX);
    }

    #[test]
    fn should_encode_an_empty_map_as_a_zero_count() {
        let map = DashSDKAddressPublicKeyMap {
            entries: ptr::null_mut(),
            count: 0,
        };
        assert_eq!(unsafe { encode_public_key_map(&map) }, vec![0, 0, 0, 0]);
    }

    /// A 21-byte and a 33-byte row reach the FFI whole and decode to the
    /// addresses they name: the frame carries each length.
    #[test]
    fn should_frame_21_and_33_byte_addresses_whole() {
        let p2pkh = PlatformAddress::P2pkh([0x11; 20]);
        let p2pqkh = PlatformAddress::P2pqkh([0x22; 32]);
        let mut blob = 2u32.to_be_bytes().to_vec();
        for address in [p2pkh, p2pqkh] {
            let bytes = address.to_bytes();
            blob.push(bytes.len() as u8);
            blob.extend_from_slice(&bytes);
        }

        let rows = parse_address_rows(&blob, "addresses").expect("parse");

        let decoded: Vec<PlatformAddress> = rows
            .iter()
            .map(|row| PlatformAddress::from_bytes_exact(row).expect("an address"))
            .collect();
        assert_eq!(decoded, vec![p2pkh, p2pqkh]);
    }

    /// The frame does not judge addresses: an empty row and bytes that are no
    /// address pass to the FFI, which refuses them.
    #[test]
    fn should_pass_rows_it_does_not_understand_to_the_ffi() {
        let mut blob = 2u32.to_be_bytes().to_vec();
        blob.push(0);
        blob.push(21);
        blob.extend_from_slice(&[0x02; 21]);

        let rows = parse_address_rows(&blob, "addresses").expect("the frame is fine");

        assert_eq!(rows, vec![Vec::new(), vec![0x02; 21]]);
    }

    #[test]
    fn should_refuse_a_truncated_address_blob_or_a_count_past_its_body() {
        let mut full = 1u32.to_be_bytes().to_vec();
        full.push(33);
        full.extend_from_slice(&PlatformAddress::P2pqkh([1; 32]).to_bytes());
        for cut in [0, 3, 4, 5, full.len() - 1] {
            assert!(
                parse_address_rows(&full[..cut], "addresses").is_err(),
                "cut at {cut}"
            );
        }
        let mut claims_too_many = 3u32.to_be_bytes().to_vec();
        claims_too_many.extend_from_slice(&[0, 0]);
        let error =
            parse_address_rows(&claims_too_many, "addresses").expect_err("count over the body");
        assert!(error.contains("too short"), "{error}");
        assert_eq!(
            parse_address_rows(&0u32.to_be_bytes(), "addresses"),
            Ok(Vec::new())
        );
    }
}
