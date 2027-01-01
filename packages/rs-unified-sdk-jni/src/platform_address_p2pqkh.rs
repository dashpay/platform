//! JNI bridge for the wallet's own post-quantum (P2PQKH) Platform addresses,
//! over the `platform_address_wallet_*p2pqkh*` entry points and the
//! `*_with_mnemonic_resolver` spends of `platform-wallet-ffi`: the list, the
//! forms of an address, the balance, the addresses awaiting storage, the receive address, how many to
//! derive, the derive, the refresh, the transfer, the withdrawals and their
//! preflights. The search for the wallet's addresses
//! (`platform_wallet_manager_discover_p2pqkh_addresses`) takes the manager's
//! handle and the handle of the stop that ends it early.
//!
//! Which addresses exist, which one is offered, how many are missing, when
//! more are derived, which inputs pay and the fee are all `platform-wallet`'s. This module narrows the
//! JVM values to the FFI widths (refusing a value out of range), runs each
//! call against a transient platform-address handle and copies the results,
//! each address in the forms Rust writes it out
//! (`platform_address_wallet_p2pqkh_address_forms`), into JSON.

#![allow(clippy::missing_safety_doc)]

use crate::destinations::{
    credit_destinations, decode_rows, parse_destination_credit_rows, DestinationCreditRow,
};
use crate::dpns_marketplace::read_cstring;
use crate::manager_snapshots::read_wallet_id;
use crate::platform_address_amounts::{
    amount_preflight_json, json_long, non_negative_u32, non_negative_u64, preflight_message,
    serialize_to_jstring, with_address_wallet,
};
use crate::support::{guard, long_array, take_pwffi_error, throw_sdk_exception};
use crate::wait_result::{wanted_into, WaitResultOut};
use crate::wallet_manager::run_address_funding;
use jni::objects::{JByteArray, JClass, JObjectArray, JString};
use jni::sys::{jbyteArray, jint, jlong, jlongArray, jstring};
use jni::JNIEnv;
use platform_wallet_ffi::error::{platform_wallet_ffi_result_free, PlatformWalletFFIResult};
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::platform_address_p2pqkh_types::P2pqkhAddressEntryFFI;
use platform_wallet_ffi::{
    InputSelectionType, P2pqkhBalanceFFI, P2pqkhDiscoveryFFI, PlatformAddressDestinationCreditFFI,
    WithdrawalAmountPreflightFFI, WithdrawalPreflightFFI, PLATFORM_WALLET_DEFAULT_P2PQKH_ACCOUNT,
    PLATFORM_WALLET_DEFAULT_P2PQKH_KEY_TYPE, PLATFORM_WALLET_P2PQKH_STORAGE_BYTES_LEN,
};
use rs_sdk_ffi::{MnemonicResolverHandle, SignerHandle};
use serde::Serialize;
use std::ffi::CStr;
use std::os::raw::c_char;
use std::ptr;

/// One P2PQKH address in the forms it is used in, as Rust writes them.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct AddressJson {
    /// The 32-byte hash, hex.
    hash: String,
    /// The storage bytes the calls that pay a Platform address take, hex.
    storage_bytes: String,
    /// The bech32m text on the wallet's network.
    bech32m: String,
}

/// What the last proof the wallet has for an address showed.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct FundsJson {
    balance: i64,
    nonce: u32,
    as_of_height: i64,
}

/// One of the wallet's P2PQKH addresses: where its key is derived and what
/// Platform is proven to hold for it.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct RecordJson {
    address: AddressJson,
    account_index: u32,
    key_class: u32,
    key_type: u8,
    address_index: u32,
    /// `null` until a proof has spoken for the address.
    funds: Option<FundsJson>,
    is_used: bool,
}

/// What a search for the wallet's P2PQKH addresses did and how it ended.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct DiscoveryJson {
    /// How the search ended: the number of its `P2pqkhDiscoveryEndFFI`.
    end: u32,
    /// How many addresses the search derived and stored.
    derived: i64,
    /// How many balance passes the search ran.
    passes: u32,
    /// Whether the credits the wallet shows for these addresses are all it
    /// owns there, as far as the search can say. Rust's answer: Kotlin tells
    /// the user the balance may be short when this is false or absent.
    shows_every_credit: bool,
}

fn discovery_json(discovery: &P2pqkhDiscoveryFFI) -> Result<DiscoveryJson, String> {
    Ok(DiscoveryJson {
        end: discovery.end as u32,
        derived: json_long(discovery.derived, "derived")?,
        passes: discovery.passes,
        shows_every_credit: discovery.shows_every_credit,
    })
}

/// The full-balance preflight with P2PQKH addresses counted.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct PreflightJson {
    can_withdraw: bool,
    net_withdrawable: i64,
    estimated_fee: i64,
    reason: Option<String>,
}

/// Why a call produced no value: an FFI result to throw, or a refusal of
/// this module's own (a value Kotlin can not hold).
enum Failure {
    Ffi(PlatformWalletFFIResult),
    Refused(String),
}

impl Failure {
    fn throw(self, env: &mut JNIEnv) {
        match self {
            Failure::Ffi(result) => {
                let _ = take_pwffi_error(env, result);
            }
            Failure::Refused(message) => throw_sdk_exception(env, 1, &message),
        }
    }
}

fn ok_or_failure(result: PlatformWalletFFIResult) -> Result<(), Failure> {
    if result.code == platform_wallet_ffi::error::PlatformWalletFFIResultCode::Success {
        let mut result = result;
        unsafe { platform_wallet_ffi_result_free(&mut result) };
        Ok(())
    } else {
        Err(Failure::Ffi(result))
    }
}

/// The address of `hash` in the forms Rust writes it out.
unsafe fn address_forms(handle: Handle, hash: &[u8; 32]) -> Result<AddressJson, Failure> {
    let mut storage = [0u8; PLATFORM_WALLET_P2PQKH_STORAGE_BYTES_LEN];
    let mut text: *mut c_char = ptr::null_mut();
    let result = platform_wallet_ffi::platform_address_wallet_p2pqkh_address_forms(
        handle,
        hash.as_ptr(),
        storage.as_mut_ptr(),
        &mut text,
    );
    let outcome = ok_or_failure(result);
    let bech32m = (!text.is_null()).then(|| CStr::from_ptr(text).to_string_lossy().into_owned());
    if !text.is_null() {
        platform_wallet_ffi::platform_wallet_string_free(text);
    }
    outcome?;
    let bech32m =
        bech32m.ok_or_else(|| Failure::Refused("a P2PQKH address without its text form".into()))?;
    Ok(AddressJson {
        hash: hex::encode(hash),
        storage_bytes: hex::encode(storage),
        bech32m,
    })
}

unsafe fn record(handle: Handle, entry: &P2pqkhAddressEntryFFI) -> Result<RecordJson, Failure> {
    let funds = if entry.has_funds {
        Some(FundsJson {
            balance: json_long(entry.balance, "balance").map_err(Failure::Refused)?,
            nonce: entry.nonce,
            as_of_height: json_long(entry.as_of_height, "asOfHeight").map_err(Failure::Refused)?,
        })
    } else {
        None
    };
    Ok(RecordJson {
        address: address_forms(handle, &entry.hash)?,
        account_index: entry.account_index,
        key_class: entry.key_class,
        key_type: entry.key_type,
        address_index: entry.address_index,
        funds,
        is_used: entry.used,
    })
}

/// Run an export that hands out an address array, copy every row and free
/// the array on every path.
unsafe fn records(
    handle: Handle,
    call: impl FnOnce(*mut *mut P2pqkhAddressEntryFFI, *mut usize) -> PlatformWalletFFIResult,
) -> Result<Vec<RecordJson>, Failure> {
    let mut entries: *mut P2pqkhAddressEntryFFI = ptr::null_mut();
    let mut count: usize = 0;
    let result = call(&mut entries, &mut count);
    let outcome = ok_or_failure(result);
    let rows = if outcome.is_ok() && !entries.is_null() {
        std::slice::from_raw_parts(entries, count)
            .iter()
            .map(|entry| record(handle, entry))
            .collect::<Result<Vec<_>, _>>()
    } else {
        Ok(Vec::new())
    };
    platform_wallet_ffi::platform_address_wallet_free_p2pqkh_addresses(entries, count);
    outcome?;
    rows
}

/// A JVM key type as the FFI's byte, refusing one outside `0..=255`; which
/// key types exist is Rust's to say.
fn key_type_byte(env: &mut JNIEnv, key_type: jint) -> Option<u8> {
    match u8::try_from(key_type) {
        Ok(byte) => Some(byte),
        Err(_) => {
            throw_sdk_exception(
                env,
                1,
                &format!("keyType {key_type} is not a key type byte"),
            );
            None
        }
    }
}

/// The 32-byte hashes `hashes` holds end to end, refusing an array of
/// another length.
fn hashes_end_to_end(env: &mut JNIEnv, hashes: &JByteArray) -> Option<Vec<[u8; 32]>> {
    let bytes = match env.convert_byte_array(hashes) {
        Ok(bytes) => bytes,
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, "hashes was null/invalid");
            return None;
        }
    };
    let (rows, rest) = bytes.as_chunks::<32>();
    if !rest.is_empty() {
        throw_sdk_exception(env, 1, "hashes must be 32-byte hashes end to end");
        return None;
    }
    Some(rows.to_vec())
}

/// The JSON of `value` as a Java string; `null` with an exception thrown
/// for a failure.
fn json_or_throw<T: Serialize>(env: &mut JNIEnv, value: Result<T, Failure>) -> jstring {
    match value {
        Ok(value) => serialize_to_jstring(env, Ok(value)),
        Err(failure) => {
            failure.throw(env);
            ptr::null_mut()
        }
    }
}

/// The explicit inputs of a spend: `None` (Rust chooses) for a null array,
/// the decoded rows otherwise. An empty list is passed on as it is: Rust
/// refuses it.
fn optional_inputs(
    env: &mut JNIEnv,
    inputs: &JByteArray,
) -> Result<Option<Vec<DestinationCreditRow>>, ()> {
    if inputs.is_null() {
        return Ok(None);
    }
    decode_rows(env, inputs, "inputs blob", parse_destination_credit_rows)
        .map(Some)
        .ok_or(())
}

fn selection(
    inputs: &Option<Vec<PlatformAddressDestinationCreditFFI>>,
) -> (
    InputSelectionType,
    *const PlatformAddressDestinationCreditFFI,
    usize,
) {
    match inputs {
        None => (InputSelectionType::Auto, ptr::null(), 0),
        Some(rows) => (InputSelectionType::Explicit, rows.as_ptr(), rows.len()),
    }
}

/// `P2pqkhNative.defaults(): LongArray`: `[keyType, accountIndex]`, the key
/// type and account Rust derives and receives in unless asked for others.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_P2pqkhNative_defaults(
    mut env: JNIEnv,
    _class: JClass,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        long_array(
            env,
            &[
                jlong::from(PLATFORM_WALLET_DEFAULT_P2PQKH_KEY_TYPE),
                jlong::from(PLATFORM_WALLET_DEFAULT_P2PQKH_ACCOUNT),
            ],
        )
    })
}

/// `P2pqkhNative.addresses(walletHandle): String`: a JSON array of every
/// P2PQKH address the wallet holds. No network call and no mnemonic.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_P2pqkhNative_addresses(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        with_address_wallet(env, wallet_handle, ptr::null_mut(), |env, handle| {
            let rows = unsafe {
                records(handle, |entries, count| {
                    platform_wallet_ffi::platform_address_wallet_p2pqkh_addresses(
                        handle, entries, count,
                    )
                })
            };
            json_or_throw(env, rows)
        })
    })
}

/// `P2pqkhNative.addressForms(walletHandle, hashes): String`: a JSON array of
/// the addresses whose 32-byte hashes `hashes` holds end to end, in that
/// order, written out on the wallet's network. It says nothing about whether
/// the wallet holds them. No network call and no mnemonic.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_P2pqkhNative_addressForms(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    hashes: JByteArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(hashes) = hashes_end_to_end(env, &hashes) else {
            return ptr::null_mut();
        };
        with_address_wallet(env, wallet_handle, ptr::null_mut(), |env, handle| {
            let addresses = hashes
                .iter()
                .map(|hash| unsafe { address_forms(handle, hash) })
                .collect::<Result<Vec<_>, _>>();
            json_or_throw(env, addresses)
        })
    })
}

/// `P2pqkhNative.balance(walletHandle): LongArray`: `[proven,
/// unprovenAddresses]`. No network call and no mnemonic.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_P2pqkhNative_balance(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        with_address_wallet(env, wallet_handle, ptr::null_mut(), |env, handle| {
            let mut balance = P2pqkhBalanceFFI {
                proven: 0,
                unproven_addresses: 0,
            };
            let result = unsafe {
                platform_wallet_ffi::platform_address_wallet_p2pqkh_balance(handle, &mut balance)
            };
            if take_pwffi_error(env, result) {
                return ptr::null_mut();
            }
            match (
                json_long(balance.proven, "proven"),
                json_long(balance.unproven_addresses, "unprovenAddresses"),
            ) {
                (Ok(proven), Ok(unproven)) => long_array(env, &[proven, unproven]),
                (Err(message), _) | (_, Err(message)) => {
                    throw_sdk_exception(env, 1, &message);
                    ptr::null_mut()
                }
            }
        })
    })
}

/// `P2pqkhNative.awaitingStorage(walletHandle): String`: a JSON array of the
/// addresses whose proven state or used marker the wallet holds and the
/// store does not. No network call and no mnemonic.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_P2pqkhNative_awaitingStorage(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        with_address_wallet(env, wallet_handle, ptr::null_mut(), |env, handle| {
            let mut hashes: *mut [u8; 32] = ptr::null_mut();
            let mut count: usize = 0;
            let addresses = unsafe {
                let result =
                    platform_wallet_ffi::platform_address_wallet_p2pqkh_addresses_awaiting_storage(
                        handle,
                        &mut hashes,
                        &mut count,
                    );
                let outcome = ok_or_failure(result);
                let rows = if outcome.is_ok() && !hashes.is_null() {
                    std::slice::from_raw_parts(hashes, count)
                        .iter()
                        .map(|hash| address_forms(handle, hash))
                        .collect::<Result<Vec<_>, _>>()
                } else {
                    Ok(Vec::new())
                };
                platform_wallet_ffi::platform_address_wallet_free_p2pqkh_hashes(hashes, count);
                outcome.and(rows)
            };
            json_or_throw(env, addresses)
        })
    })
}

/// `P2pqkhNative.receiveAddress(walletHandle, accountIndex, keyType):
/// String`: the address to receive at next, as one JSON address. Nothing is
/// derived; Rust may ask the network for its protocol version.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_P2pqkhNative_receiveAddress(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    account_index: jint,
    key_type: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(account) = non_negative_u32(env, account_index, "accountIndex") else {
            return ptr::null_mut();
        };
        let Some(key_type) = key_type_byte(env, key_type) else {
            return ptr::null_mut();
        };
        with_address_wallet(env, wallet_handle, ptr::null_mut(), |env, handle| {
            let mut hash = [0u8; 32];
            let address = unsafe {
                ok_or_failure(
                    platform_wallet_ffi::platform_address_wallet_p2pqkh_receive_address(
                        handle,
                        account,
                        key_type,
                        hash.as_mut_ptr(),
                    ),
                )
                .and_then(|()| address_forms(handle, &hash))
            };
            json_or_throw(env, address)
        })
    })
}

/// `P2pqkhNative.addressesToDerive(walletHandle, keyType): Long`: how many
/// P2PQKH addresses the wallet should hold and does not. No mnemonic.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_P2pqkhNative_addressesToDerive(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    key_type: jint,
) -> jlong {
    guard(&mut env, 0, |env| {
        let Some(key_type) = key_type_byte(env, key_type) else {
            return 0;
        };
        with_address_wallet(env, wallet_handle, 0, |env, handle| {
            let mut count: u64 = 0;
            let result = unsafe {
                platform_wallet_ffi::platform_address_wallet_p2pqkh_addresses_to_derive(
                    handle, key_type, &mut count,
                )
            };
            if take_pwffi_error(env, result) {
                return 0;
            }
            match json_long(count, "addressesToDerive") {
                Ok(count) => count,
                Err(message) => {
                    throw_sdk_exception(env, 1, &message);
                    0
                }
            }
        })
    })
}

/// `P2pqkhNative.derive(walletHandle, keyType, resolverHandle): String`: a
/// JSON array of the addresses derived and stored. Rust reads the mnemonic
/// through `resolverHandle` only when an address is missing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_P2pqkhNative_derive(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    key_type: jint,
    resolver_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(key_type) = key_type_byte(env, key_type) else {
            return ptr::null_mut();
        };
        if resolver_handle == 0 {
            throw_sdk_exception(env, 1, "resolverHandle must not be 0");
            return ptr::null_mut();
        }
        with_address_wallet(env, wallet_handle, ptr::null_mut(), |env, handle| {
            let rows = unsafe {
                records(handle, |entries, count| {
                    platform_wallet_ffi::platform_address_wallet_derive_p2pqkh_addresses(
                        handle,
                        key_type,
                        resolver_handle as *mut MnemonicResolverHandle,
                        entries,
                        count,
                    )
                })
            };
            json_or_throw(env, rows)
        })
    })
}

/// `P2pqkhNative.discoveryStopCreate(): Long`: a stop for one search for a
/// wallet's P2PQKH addresses. Kotlin makes it before it starts the search,
/// so a stop at any time after that ends the search, and frees it with
/// `discoveryStopDestroy` once the search returned.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_P2pqkhNative_discoveryStopCreate(
    mut env: JNIEnv,
    _class: JClass,
) -> jlong {
    guard(&mut env, 0, |env| {
        let handle = platform_wallet_ffi::platform_wallet_p2pqkh_discovery_stop_create();
        match jlong::try_from(handle) {
            Ok(handle) => handle,
            Err(_) => {
                platform_wallet_ffi::platform_wallet_p2pqkh_discovery_stop_destroy(handle);
                throw_sdk_exception(
                    env,
                    1,
                    "the discovery stop handle does not fit in a signed 64-bit value",
                );
                0
            }
        }
    })
}

/// `P2pqkhNative.discoveryStop(stopHandle)`: end the search that was handed
/// this stop. Returns at once; the search returns before its next step.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_P2pqkhNative_discoveryStop(
    mut env: JNIEnv,
    _class: JClass,
    stop_handle: jlong,
) {
    guard(&mut env, (), |env| {
        let result =
            platform_wallet_ffi::platform_wallet_p2pqkh_discovery_stop(stop_handle as Handle);
        let _ = take_pwffi_error(env, result);
    })
}

/// `P2pqkhNative.discoveryStopDestroy(stopHandle)`: free a stop. A handle
/// that names none is ignored.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_P2pqkhNative_discoveryStopDestroy(
    mut env: JNIEnv,
    _class: JClass,
    stop_handle: jlong,
) {
    guard(&mut env, (), |_env| {
        platform_wallet_ffi::platform_wallet_p2pqkh_discovery_stop_destroy(stop_handle as Handle);
    })
}

/// `P2pqkhNative.discover(managerHandle, walletId, keyType, resolverHandle,
/// stopHandle): String`: find every P2PQKH address of the wallet that holds
/// or held credits, in one call. Rust derives what the wallet lacks, runs
/// balance passes until one finds no further address used, and reads the
/// mnemonic through `resolverHandle` at most once, only when an address is
/// missing. `stopHandle` is the stop that ends it early, or `0` for a search
/// nothing stops. Returns `{end, derived, passes, showsEveryCredit}`, `end`
/// being the number of the search's `P2pqkhDiscoveryEndFFI`: only `1`
/// (complete) says that every address was found, and a false
/// `showsEveryCredit` says to tell the user the balance may be short. Blocks
/// for the search; Kotlin calls it off the main thread.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_P2pqkhNative_discover(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    key_type: jint,
    resolver_handle: jlong,
    stop_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(key_type) = key_type_byte(env, key_type) else {
            return ptr::null_mut();
        };
        let Some(wallet_id) = read_wallet_id(env, &wallet_id) else {
            return ptr::null_mut();
        };
        if resolver_handle == 0 {
            throw_sdk_exception(env, 1, "resolverHandle must not be 0");
            return ptr::null_mut();
        }
        let mut discovery = P2pqkhDiscoveryFFI::NOT_ENDED;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_discover_p2pqkh_addresses(
                manager_handle as Handle,
                wallet_id.as_ptr(),
                key_type,
                resolver_handle as *mut MnemonicResolverHandle,
                stop_handle as Handle,
                &mut discovery,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        serialize_to_jstring(env, discovery_json(&discovery))
    })
}

/// `P2pqkhNative.refresh(walletHandle, hashes): String`: ask Platform with a
/// proof what the addresses whose 32-byte hashes `hashes` holds end to end
/// hold now, store the answer, and return the rows recorded as a JSON array.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_P2pqkhNative_refresh(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    hashes: JByteArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(hashes) = hashes_end_to_end(env, &hashes) else {
            return ptr::null_mut();
        };
        with_address_wallet(env, wallet_handle, ptr::null_mut(), |env, handle| {
            let recorded = unsafe {
                records(handle, |entries, count| {
                    platform_wallet_ffi::platform_address_wallet_refresh_p2pqkh_addresses(
                        handle,
                        if hashes.is_empty() {
                            ptr::null()
                        } else {
                            hashes.as_ptr()
                        },
                        hashes.len(),
                        entries,
                        count,
                    )
                })
            };
            json_or_throw(env, recorded)
        })
    })
}

/// The two signer handles a spend borrows, refused when either is 0.
pub(crate) fn signers(env: &mut JNIEnv, signer_handle: jlong, resolver_handle: jlong) -> bool {
    if signer_handle == 0 {
        throw_sdk_exception(env, 1, "signerHandle must not be 0");
        return false;
    }
    if resolver_handle == 0 {
        throw_sdk_exception(env, 1, "resolverHandle must not be 0");
        return false;
    }
    true
}

/// `P2pqkhNative.transfer(walletHandle, accountIndex, inputsBlob,
/// outputsBlob, signerHandle, resolverHandle): ByteArray`: transfer to the
/// destinations, spending P2PQKH addresses as well as P2PKH ones. A null
/// `inputsBlob` lets Rust choose. Returns the changeset blob (P2PKH
/// addresses only).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_P2pqkhNative_transfer(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    account_index: jint,
    inputs_blob: JByteArray,
    outputs_blob: JByteArray,
    signer_handle: jlong,
    resolver_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(account) = non_negative_u32(env, account_index, "accountIndex") else {
            return ptr::null_mut();
        };
        let Ok(input_rows) = optional_inputs(env, &inputs_blob) else {
            return ptr::null_mut();
        };
        let Some(output_rows) = decode_rows(
            env,
            &outputs_blob,
            "outputs blob",
            parse_destination_credit_rows,
        ) else {
            return ptr::null_mut();
        };
        if !signers(env, signer_handle, resolver_handle) {
            return ptr::null_mut();
        }
        // Borrow the rows, which outlive the blocking call below.
        let inputs = input_rows.as_deref().map(credit_destinations);
        let outputs = credit_destinations(&output_rows);
        let (input_type, inputs_ptr, inputs_len) = selection(&inputs);
        run_address_funding(env, wallet_handle, |handle, changeset| unsafe {
            platform_wallet_ffi::platform_address_wallet_transfer_typed_with_mnemonic_resolver(
                handle,
                account,
                input_type,
                inputs_ptr,
                inputs_len,
                outputs.as_ptr(),
                outputs.len(),
                // No fee strategy: Rust's default.
                ptr::null(),
                0,
                signer_handle as *mut SignerHandle,
                resolver_handle as *mut MnemonicResolverHandle,
                changeset,
            )
        })
    })
}

/// `P2pqkhNative.withdraw(walletHandle, accountIndex, inputsBlob,
/// coreAddress, coreFeePerByte, signerHandle, resolverHandle): ByteArray`:
/// withdraw to Core from P2PQKH addresses as well as P2PKH ones; a null
/// `inputsBlob` withdraws everything the account can. Returns the changeset
/// blob (P2PKH addresses only).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_P2pqkhNative_withdraw(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    account_index: jint,
    inputs_blob: JByteArray,
    core_address: JString,
    core_fee_per_byte: jint,
    signer_handle: jlong,
    resolver_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(account) = non_negative_u32(env, account_index, "accountIndex") else {
            return ptr::null_mut();
        };
        let Ok(input_rows) = optional_inputs(env, &inputs_blob) else {
            return ptr::null_mut();
        };
        let Some(address) = read_cstring(env, &core_address, "coreAddress") else {
            return ptr::null_mut();
        };
        let Some(fee) = non_negative_u32(env, core_fee_per_byte, "coreFeePerByte") else {
            return ptr::null_mut();
        };
        if !signers(env, signer_handle, resolver_handle) {
            return ptr::null_mut();
        }
        let inputs = input_rows.as_deref().map(credit_destinations);
        let (input_type, inputs_ptr, inputs_len) = selection(&inputs);
        run_address_funding(env, wallet_handle, |handle, changeset| unsafe {
            platform_wallet_ffi::platform_address_wallet_withdraw_to_address_with_mnemonic_resolver(
                handle,
                account,
                input_type,
                inputs_ptr,
                inputs_len,
                address.as_ptr(),
                fee,
                // No fee strategy: Rust's default.
                ptr::null(),
                0,
                signer_handle as *mut SignerHandle,
                resolver_handle as *mut MnemonicResolverHandle,
                changeset,
            )
        })
    })
}

/// `P2pqkhNative.withdrawWithinFeeLimit(walletHandle, accountIndex,
/// coreAddress, coreFeePerByte, maxFeeCredits, signerHandle,
/// resolverHandle): ByteArray`: [`withdraw`] with no inputs, refused before
/// anything is signed when it would keep more than `maxFeeCredits` for the
/// transition fee. Returns the changeset blob (P2PKH addresses only).
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
///
/// [`withdraw`]: Java_org_dashfoundation_dashsdk_ffi_P2pqkhNative_withdraw
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_P2pqkhNative_withdrawWithinFeeLimit(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    account_index: jint,
    core_address: JString,
    core_fee_per_byte: jint,
    max_fee_credits: jlong,
    signer_handle: jlong,
    resolver_handle: jlong,
    wait_result_out: JObjectArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let Some(account) = non_negative_u32(env, account_index, "accountIndex") else {
            return ptr::null_mut();
        };
        let Some(address) = read_cstring(env, &core_address, "coreAddress") else {
            return ptr::null_mut();
        };
        let Some(fee) = non_negative_u32(env, core_fee_per_byte, "coreFeePerByte") else {
            return ptr::null_mut();
        };
        // A negative limit is refused, never read as a huge one.
        let Some(max_fee) = non_negative_u64(env, max_fee_credits, "maxFeeCredits") else {
            return ptr::null_mut();
        };
        if !signers(env, signer_handle, resolver_handle) {
            return ptr::null_mut();
        }
        let mut evidence = WaitResultOut::wallet();
        let slot = evidence.slot(wanted);
        let changeset = run_address_funding(env, wallet_handle, |handle, changeset| unsafe {
            platform_wallet_ffi::platform_address_wallet_withdraw_to_address_within_fee_limit_with_mnemonic_resolver_with_wait_result(
                handle,
                account,
                address.as_ptr(),
                fee,
                max_fee,
                signer_handle as *mut SignerHandle,
                resolver_handle as *mut MnemonicResolverHandle,
                changeset,
                slot,
            )
        });
        // A failed withdrawal leaves its exception pending, and `deliver` then
        // hands back nothing.
        evidence.deliver(env, &wait_result_out);
        changeset
    })
}

/// `P2pqkhNative.withdrawAmount(walletHandle, accountIndex, amountCredits,
/// coreAddress, coreFeePerByte, signerHandle, resolverHandle): ByteArray`:
/// withdraw exactly `amountCredits`, Rust choosing among P2PQKH and P2PKH
/// addresses. Returns the changeset blob (P2PKH addresses only).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_P2pqkhNative_withdrawAmount(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    account_index: jint,
    amount_credits: jlong,
    core_address: JString,
    core_fee_per_byte: jint,
    signer_handle: jlong,
    resolver_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(account) = non_negative_u32(env, account_index, "accountIndex") else {
            return ptr::null_mut();
        };
        let Some(amount) = non_negative_u64(env, amount_credits, "amountCredits") else {
            return ptr::null_mut();
        };
        let Some(address) = read_cstring(env, &core_address, "coreAddress") else {
            return ptr::null_mut();
        };
        let Some(fee) = non_negative_u32(env, core_fee_per_byte, "coreFeePerByte") else {
            return ptr::null_mut();
        };
        if !signers(env, signer_handle, resolver_handle) {
            return ptr::null_mut();
        }
        run_address_funding(env, wallet_handle, |handle, changeset| unsafe {
            platform_wallet_ffi::platform_address_wallet_withdraw_amount_to_address_with_mnemonic_resolver(
                handle,
                account,
                amount,
                address.as_ptr(),
                fee,
                signer_handle as *mut SignerHandle,
                resolver_handle as *mut MnemonicResolverHandle,
                changeset,
            )
        })
    })
}

fn preflight_json(
    preflight: &WithdrawalPreflightFFI,
    message: Option<String>,
) -> Result<PreflightJson, String> {
    Ok(PreflightJson {
        can_withdraw: preflight.can_withdraw,
        net_withdrawable: json_long(preflight.net_withdrawable, "netWithdrawable")?,
        estimated_fee: json_long(preflight.estimated_fee, "estimatedFee")?,
        reason: if preflight.can_withdraw {
            None
        } else {
            message.filter(|text| !text.is_empty())
        },
    })
}

/// `P2pqkhNative.preflightWithdrawal(walletHandle, accountIndex,
/// coreFeePerByte, signerHandle): String`: what [`withdraw`] with no inputs
/// would withdraw and the fee, as `{"canWithdraw","netWithdrawable",
/// "estimatedFee","reason"}`. No mnemonic is read and nothing is signed.
///
/// [`withdraw`]: Java_org_dashfoundation_dashsdk_ffi_P2pqkhNative_withdraw
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_P2pqkhNative_preflightWithdrawal(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    account_index: jint,
    core_fee_per_byte: jint,
    signer_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(account) = non_negative_u32(env, account_index, "accountIndex") else {
            return ptr::null_mut();
        };
        let Some(fee) = non_negative_u32(env, core_fee_per_byte, "coreFeePerByte") else {
            return ptr::null_mut();
        };
        if signer_handle == 0 {
            throw_sdk_exception(env, 1, "signerHandle must not be 0");
            return ptr::null_mut();
        }
        with_address_wallet(env, wallet_handle, ptr::null_mut(), |env, handle| {
            let mut out = WithdrawalPreflightFFI {
                can_withdraw: false,
                net_withdrawable: 0,
                estimated_fee: 0,
            };
            let result = unsafe {
                platform_wallet_ffi::platform_address_wallet_preflight_withdrawal_with_p2pqkh(
                    handle,
                    account,
                    fee,
                    signer_handle as *mut SignerHandle,
                    &mut out,
                )
            };
            let Some(message) = preflight_message(env, result) else {
                return ptr::null_mut();
            };
            serialize_to_jstring(env, preflight_json(&out, message))
        })
    })
}

/// `P2pqkhNative.preflightWithdrawalAmount(walletHandle, accountIndex,
/// amountCredits, coreFeePerByte, signerHandle): String`: the amount
/// preflight of `PlatformAddressAmountsNative.preflightWithdrawalAmount`,
/// with P2PQKH addresses counted.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_P2pqkhNative_preflightWithdrawalAmount(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    account_index: jint,
    amount_credits: jlong,
    core_fee_per_byte: jint,
    signer_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(account) = non_negative_u32(env, account_index, "accountIndex") else {
            return ptr::null_mut();
        };
        let Some(amount) = non_negative_u64(env, amount_credits, "amountCredits") else {
            return ptr::null_mut();
        };
        let Some(fee) = non_negative_u32(env, core_fee_per_byte, "coreFeePerByte") else {
            return ptr::null_mut();
        };
        if signer_handle == 0 {
            throw_sdk_exception(env, 1, "signerHandle must not be 0");
            return ptr::null_mut();
        }
        with_address_wallet(env, wallet_handle, ptr::null_mut(), |env, handle| {
            let mut out = WithdrawalAmountPreflightFFI {
                can_withdraw: false,
                amount: 0,
                estimated_fee: 0,
                input_count: 0,
                min_withdrawable: 0,
                max_withdrawable: 0,
            };
            let result = unsafe {
                platform_wallet_ffi::platform_address_wallet_preflight_withdrawal_amount_with_p2pqkh(
                    handle,
                    account,
                    amount,
                    fee,
                    signer_handle as *mut SignerHandle,
                    &mut out,
                )
            };
            let Some(message) = preflight_message(env, result) else {
                return ptr::null_mut();
            };
            serialize_to_jstring(env, amount_preflight_json(&out, message))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_wallet_ffi::P2pqkhDiscoveryEndFFI;

    #[test]
    fn should_name_the_record_fields_kotlin_reads() {
        let record = RecordJson {
            address: AddressJson {
                hash: "ab".repeat(32),
                storage_bytes: format!("02{}", "ab".repeat(32)),
                bech32m: "tdash1q".into(),
            },
            account_index: 0,
            key_class: 1,
            key_type: 5,
            address_index: 7,
            funds: Some(FundsJson {
                balance: 10,
                nonce: 2,
                as_of_height: 99,
            }),
            is_used: true,
        };
        let text = serde_json::to_string(&record).expect("serializable");
        for field in [
            "\"address\":{\"hash\"",
            "\"storageBytes\"",
            "\"bech32m\"",
            "\"accountIndex\":0",
            "\"keyClass\":1",
            "\"keyType\":5",
            "\"addressIndex\":7",
            "\"funds\":{\"balance\":10,\"nonce\":2,\"asOfHeight\":99}",
            "\"isUsed\":true",
        ] {
            assert!(text.contains(field), "{field} missing from {text}");
        }
    }

    #[test]
    fn should_name_the_discovery_fields_kotlin_reads_and_number_its_end() {
        let complete = discovery_json(&P2pqkhDiscoveryFFI {
            derived: 32,
            passes: 3,
            end: P2pqkhDiscoveryEndFFI::Complete,
            shows_every_credit: true,
        })
        .expect("fits");
        assert_eq!(
            serde_json::to_string(&complete).expect("serializable"),
            r#"{"end":1,"derived":32,"passes":3,"showsEveryCredit":true}"#
        );
        let failed = discovery_json(&P2pqkhDiscoveryFFI::NOT_ENDED).expect("fits");
        assert!(!failed.shows_every_credit);
        for (end, number) in [
            (P2pqkhDiscoveryEndFFI::NotEnded, 0),
            (P2pqkhDiscoveryEndFFI::Complete, 1),
            (P2pqkhDiscoveryEndFFI::NetworkWithoutAddressType, 2),
            (P2pqkhDiscoveryEndFFI::Unresolved, 3),
            (P2pqkhDiscoveryEndFFI::PassLimit, 4),
            (P2pqkhDiscoveryEndFFI::Stopped, 5),
            (P2pqkhDiscoveryEndFFI::SyncClosed, 6),
        ] {
            let json = discovery_json(&P2pqkhDiscoveryFFI {
                derived: 0,
                passes: 0,
                end,
                shows_every_credit: false,
            })
            .expect("fits");
            assert_eq!(json.end, number);
        }
        let too_many = discovery_json(&P2pqkhDiscoveryFFI {
            derived: u64::MAX,
            passes: 0,
            end: P2pqkhDiscoveryEndFFI::Complete,
            shows_every_credit: true,
        });
        assert!(too_many.is_err());
    }

    #[test]
    fn should_refuse_a_proven_balance_kotlin_can_not_hold() {
        let entry = P2pqkhAddressEntryFFI {
            account_index: 0,
            key_class: 0,
            address_index: 0,
            key_type: 5,
            used: false,
            has_funds: true,
            nonce: 0,
            balance: u64::MAX,
            as_of_height: 1,
            hash: [1; 32],
        };
        // The balance is read before the forms, so no handle is needed.
        let refused = unsafe { record(0, &entry) };
        assert!(matches!(refused, Err(Failure::Refused(_))));
    }

    #[test]
    fn should_carry_the_full_balance_preflight_and_its_reason() {
        let blocked = preflight_json(
            &WithdrawalPreflightFFI {
                can_withdraw: false,
                net_withdrawable: 0,
                estimated_fee: 0,
            },
            Some("nothing to withdraw".into()),
        )
        .expect("fits");
        assert_eq!(blocked.reason.as_deref(), Some("nothing to withdraw"));
        let open = preflight_json(
            &WithdrawalPreflightFFI {
                can_withdraw: true,
                net_withdrawable: 5,
                estimated_fee: 1,
            },
            Some("ignored".into()),
        )
        .expect("fits");
        assert_eq!(open.reason, None);
        assert_eq!(open.net_withdrawable, 5);
    }
}
