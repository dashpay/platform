//! JNI export for an identity's public keys read with the proof's block time
//! (`platform_wallet_fetch_identity_public_keys`, Swift
//! `SDK.fetchIdentityPublicKeys(identityId:)`).
//!
//! The export hands the SDK's inner `Sdk` to the C function, as Swift does
//! through `dash_sdk_get_inner_sdk_ptr`, and copies what it wrote to its
//! out-params into a BLOB, freeing the key array on every path (a Drop guard,
//! so an unwind out of the encoder frees it too). Whether the
//! identity exists, the block time and each key's expiry at it are Rust's;
//! the frame decides nothing.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.QueriesNative`
//! (`identityFetchPublicKeysWithBlockTime`), decoded by
//! `org.dashfoundation.dashsdk.queries.decodeFetchedIdentityPublicKeys`.

use crate::decision_proposals::read_fixed_bytes;
use crate::results::throw_sdk_error;
use crate::support::guard;
use jni::objects::{JByteArray, JClass};
use jni::sys::{jbyteArray, jlong};
use jni::JNIEnv;
use platform_wallet_ffi::{
    platform_wallet_fetch_identity_public_keys, platform_wallet_free_fetched_identity_public_keys,
    FetchedIdentityPublicKeyFFI,
};
use rs_sdk_ffi::{dash_sdk_error_free, dash_sdk_get_inner_sdk_ptr, SDKHandle};
use std::ptr;

/// An identity's public keys as Platform proved them, with the block time of
/// the proof. Null after throwing: code 1 for an `identityId` that is not 32
/// bytes or a null SDK handle, otherwise the rs-sdk-ffi code of the failed
/// query.
///
/// Returned BLOB layout (big-endian): `u8 found (0/1), u64 blockTimeMs,
/// u32 keyCount`, then per key `u32 keyId, u8 purpose, u8 securityLevel,
/// u8 keyType, u8 readOnly, u8 hasDisabledAt, u64 disabledAt,
/// u8 hasTotalBudget, u64 totalBudget, u8 hasExpiresAt, u64 expiresAt,
/// u8 expiredAtProofTime, u32 dataLen, u8[dataLen] data`. An absent value is
/// written as 0 behind its `has` flag. When `found` is 0 there are no keys.
/// Every key is included, disabled ones too, in Rust's order.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_identityFetchPublicKeysWithBlockTime(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    identity_id: JByteArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(id) = read_fixed_bytes::<32>(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        // Null for a null handle; the C function then refuses `sdk_ptr`.
        let sdk_ptr = unsafe { dash_sdk_get_inner_sdk_ptr(sdk as *const SDKHandle) };
        let mut found = false;
        let mut block_time_ms = 0u64;
        let mut keys: *mut FetchedIdentityPublicKeyFFI = ptr::null_mut();
        let mut count = 0usize;
        // SAFETY: `id` is 32 bytes and every out-param is a local that outlives
        // the call. Kotlin keeps the SDK handle, and so its inner `Sdk`, alive.
        let error = unsafe {
            platform_wallet_fetch_identity_public_keys(
                sdk_ptr,
                id.as_ptr(),
                &mut found,
                &mut block_time_ms,
                &mut keys,
                &mut count,
            )
        };
        if !error.is_null() {
            // The key out-params hold `(null, 0)` on every error.
            unsafe {
                throw_sdk_error(env, &*error);
                dash_sdk_error_free(error);
            }
            return ptr::null_mut();
        }
        // Owns the array from here: freed when this scope ends, an unwind included.
        let fetched = FetchedKeys { keys, count };
        let blob = unsafe { encode_fetched_keys(found, block_time_ms, fetched.entries()) };
        drop(fetched);
        env.byte_array_from_slice(&blob)
            .map(|array| array.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// The key array `platform_wallet_fetch_identity_public_keys` wrote, freed
/// once when dropped, so an unwind out of the encoder does not leak it.
struct FetchedKeys {
    keys: *mut FetchedIdentityPublicKeyFFI,
    count: usize,
}

impl FetchedKeys {
    fn entries(&self) -> &[FetchedIdentityPublicKeyFFI] {
        if self.keys.is_null() || self.count == 0 {
            &[]
        } else {
            // SAFETY: the C function wrote `count` entries at `keys`, which
            // stay valid until `drop` frees them.
            unsafe { std::slice::from_raw_parts(self.keys, self.count) }
        }
    }
}

impl Drop for FetchedKeys {
    fn drop(&mut self) {
        // SAFETY: the array came from the C function and is freed once, here.
        unsafe { platform_wallet_free_fetched_identity_public_keys(self.keys, self.count) };
    }
}

fn put_optional_u64(out: &mut Vec<u8>, is_some: bool, value: u64) {
    out.push(u8::from(is_some));
    out.extend_from_slice(&(if is_some { value } else { 0 }).to_be_bytes());
}

/// Copy the call's answer into the BLOB the export documents.
///
/// # Safety
/// Each entry's `key.data_ptr` must be null or point to `key.data_len` bytes.
unsafe fn encode_fetched_keys(
    found: bool,
    block_time_ms: u64,
    entries: &[FetchedIdentityPublicKeyFFI],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(u8::from(found));
    out.extend_from_slice(&block_time_ms.to_be_bytes());
    out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for entry in entries {
        let key = &entry.key;
        out.extend_from_slice(&key.key_id.to_be_bytes());
        out.push(key.purpose);
        out.push(key.security_level);
        out.push(key.key_type);
        out.push(u8::from(key.read_only));
        put_optional_u64(&mut out, key.disabled_at_is_some, key.disabled_at);
        put_optional_u64(&mut out, key.total_budget_is_some, key.total_budget);
        put_optional_u64(&mut out, key.expires_at_is_some, key.expires_at);
        out.push(u8::from(entry.expired_at_proof_time));
        let data: &[u8] = if key.data_ptr.is_null() || key.data_len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(key.data_ptr, key.data_len) }
        };
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(data);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_wallet_ffi::IdentityPublicKeyFFI;

    /// Mirrored by `FETCHED_KEYS_GOLDEN_HEX` in the Kotlin
    /// `FetchedIdentityPublicKeysDecodingTest`: a found identity at block time
    /// 1_700_000_000_000 with two keys. Key 0 is AUTHENTICATION / MASTER /
    /// ECDSA_SECP256K1 with 3 bytes of data and no limits; key 7 is
    /// AUTHENTICATION / HIGH / ECDSA_HASH160, read-only, disabled at 5,
    /// budget 1000, expiring at 1_699_999_999_999 and expired at the proof's
    /// time, with 2 bytes of data. Change both together.
    const FETCHED_KEYS_GOLDEN_HEX: &str = concat!(
        "01",
        "0000018bcfe56800",
        "00000002",
        // key 0
        "00000000",
        "00",
        "00",
        "00",
        "00",
        "00",
        "0000000000000000",
        "00",
        "0000000000000000",
        "00",
        "0000000000000000",
        "00",
        "00000003",
        "aabbcc",
        // key 7
        "00000007",
        "00",
        "02",
        "02",
        "01",
        "01",
        "0000000000000005",
        "01",
        "00000000000003e8",
        "01",
        "0000018bcfe567ff",
        "01",
        "00000002",
        "ddee",
    );

    fn key(id: u32, data: &mut [u8]) -> IdentityPublicKeyFFI {
        IdentityPublicKeyFFI {
            key_id: id,
            purpose: 0,
            security_level: 0,
            key_type: 0,
            read_only: false,
            disabled_at_is_some: false,
            disabled_at: 0,
            data_ptr: data.as_mut_ptr(),
            data_len: data.len(),
            total_budget_is_some: false,
            total_budget: 0,
            expires_at_is_some: false,
            expires_at: 0,
        }
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn should_encode_a_found_identity_as_the_golden_blob() {
        let mut first = [0xaa, 0xbb, 0xcc];
        let mut second = [0xdd, 0xee];
        let mut limited = key(7, &mut second);
        limited.security_level = 2;
        limited.key_type = 2;
        limited.read_only = true;
        limited.disabled_at_is_some = true;
        limited.disabled_at = 5;
        limited.total_budget_is_some = true;
        limited.total_budget = 1_000;
        limited.expires_at_is_some = true;
        limited.expires_at = 1_699_999_999_999;
        let entries = [
            FetchedIdentityPublicKeyFFI {
                key: key(0, &mut first),
                expired_at_proof_time: false,
            },
            FetchedIdentityPublicKeyFFI {
                key: limited,
                expired_at_proof_time: true,
            },
        ];
        let blob = unsafe { encode_fetched_keys(true, 1_700_000_000_000, &entries) };
        assert_eq!(hex(&blob), FETCHED_KEYS_GOLDEN_HEX);
    }

    #[test]
    fn should_encode_an_absent_identity_with_its_block_time_and_no_keys() {
        let blob = unsafe { encode_fetched_keys(false, u64::MAX, &[]) };
        assert_eq!(hex(&blob), "00ffffffffffffffff00000000");
    }

    #[test]
    fn should_write_an_absent_limit_as_zero_even_when_the_value_is_set() {
        let mut data = [1u8];
        let mut stale = key(1, &mut data);
        stale.disabled_at = 9;
        let entries = [FetchedIdentityPublicKeyFFI {
            key: stale,
            expired_at_proof_time: false,
        }];
        let blob = unsafe { encode_fetched_keys(true, 0, &entries) };
        // found, block time, count, key id, 4 role/flag bytes, then disabledAt.
        let disabled = &blob[1 + 8 + 4 + 4 + 4..][..9];
        assert_eq!(disabled, [0u8; 9]);
    }
}
