//! FFI bindings for acting on contracts with code on `IdentityWallet`
//! (protocol version 17): calling a method, and storing code, managing
//! versions and jobs, depositing and proposing a network action.
//!
//! Thin: each function reads its C arguments and the JSON of what to do,
//! calls `IdentityWallet::call_smart_contract_with_signer` or
//! `IdentityWallet::act_on_smart_contract_with_signer` on the platform-wallet
//! 8 MB worker stack, and writes the result back as JSON. rs-sdk, the wallet
//! and Platform decide everything else.
//!
//! # JSON
//!
//! Every shape is the serde form the types of `dpp::smart_contract` define, as
//! in every other SDK: identifiers are base58 strings, bytes base64, and an
//! unsigned 64-bit integer above 2^53 - 1 a string of digits, which is
//! accepted for any other too.

use std::os::raw::c_char;
use std::ptr;

use dash_sdk::platform::transition::smart_contract::{ContractCall, ContractCallResult};
use dpp::smart_contract::action::SmartContractAction;
use platform_wallet::panicked_payment_class;
use rs_sdk_ffi::{SignerHandle, VTableSigner};
use serde_json::json;

use crate::check_ptr;
use crate::contract_fee_claim::write_paid_json;
use crate::decision_proposal::required_string;
use crate::error::*;
use crate::handle::*;
use crate::runtime::block_on_worker;
use crate::types::read_identifier;
use crate::{unwrap_option_or_return, unwrap_result_or_return};

/// What a host should know after a write panicked: the panic can strike after
/// the transition was broadcast.
const PANIC_GUIDANCE: &str = "The action may or may not have been broadcast; read the state of \
     the contract again before acting once more.";

/// Call a method of the contract `contract_id`, signed and paid for by
/// `identity_id`, an identity this wallet holds, via the external
/// `signer_handle`, and wait for the proof of what the call did.
///
/// `call_json` is the call:
///
/// ```json
/// {"method": "pot.pay", "arguments": [{"$identifier": "<base58>"}, 5],
///  "maxFee": 200000000, "maxUnits": 1000000, "version": 2,
///  "deposits": [{"asset": {"$type": "credits"}, "amount": 5}],
///  "rights": [{"$type": "pull",
///              "amount": {"asset": {"$type": "credits"}, "amount": 5}}]}
/// ```
///
/// Only `method` and `maxFee` are required. `maxFee` is the most the call may
/// cost in credits, beside its deposits, and the identity must hold it. An
/// argument JSON has no value for is written as an object of one member:
/// `{"$identifier": base58}`, `{"$bytes": base64}`, `{"$integer": digits}` or
/// `{"$float": number}`.
///
/// On success writes to `*out_json` `{"returned", "receiptId", "receipt"}`:
/// what the method returned, null when no receipt tells (the contract keeps
/// none, or the value is too long for one), the receipt's id, and the receipt
/// of a contract that keeps them. Release it with
/// `platform_wallet_string_free`. On any error `*out_json` is left null.
///
/// # Errors
/// - `ErrorInvalidParameter` for JSON that is not a call;
/// - `ErrorIdentityNotFound` when the wallet holds no signing identity
///   `identity_id`;
/// - `ErrorTransactionBroadcastUnconfirmed` for a panic inside, where panics
///   unwind: the call may or may not have been broadcast;
/// - a refusal by Platform carries its `consensus_code`: a call that failed in
///   the contract (`ContractCallFailedError`, 41605), which is charged for, a
///   version that is not supported, an identity that does not hold `maxFee`
///   and the deposits.
///
/// # Safety
/// - `identity_id` and `contract_id` must each point to 32 readable bytes.
/// - `call_json` must point to a NUL-terminated string.
/// - `signer_handle` must be a live signer, which the caller keeps owning.
/// - `out_json` must be a valid, writable pointer.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_smart_contract_call(
    wallet_handle: Handle,
    identity_id: *const u8,
    contract_id: *const u8,
    call_json: *const c_char,
    signer_handle: *mut SignerHandle,
    out_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    write(
        "platform_wallet_smart_contract_call",
        wallet_handle,
        identity_id,
        contract_id,
        call_json,
        |json| serde_json::from_str(json).map(Write::Call),
        signer_handle,
        out_json,
    )
}

/// Do anything else an identity can do with the contract `contract_id`, signed
/// and paid for by `identity_id`, an identity this wallet holds, via the
/// external `signer_handle`, and wait for the proof of it.
///
/// `action_json` is the action, tagged by its `$type`: `"storeCode"`,
/// `"deploy"`, `"cancelPendingVersion"`, `"setVersionStatus"`, `"cancelJob"`,
/// `"deposit"`, `"proposeNetworkAction"`, or `"call"`, whose arguments are then
/// the encoded bytes ([`platform_wallet_smart_contract_call`] encodes them). A
/// deposit, for example:
///
/// ```json
/// {"$type": "deposit", "bucket": "pot",
///  "amounts": [{"asset": {"$type": "credits"}, "amount": 5}]}
/// ```
///
/// On success writes to `*out_json` what the action left, as its proof shows
/// it, tagged by its `$type`. Release it with `platform_wallet_string_free`. On
/// any error `*out_json` is left null.
///
/// # Errors
/// As [`platform_wallet_smart_contract_call`].
///
/// # Safety
/// As [`platform_wallet_smart_contract_call`].
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_smart_contract_act(
    wallet_handle: Handle,
    identity_id: *const u8,
    contract_id: *const u8,
    action_json: *const c_char,
    signer_handle: *mut SignerHandle,
    out_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    write(
        "platform_wallet_smart_contract_act",
        wallet_handle,
        identity_id,
        contract_id,
        action_json,
        |json| serde_json::from_str(json).map(Write::Act),
        signer_handle,
        out_json,
    )
}

enum Write {
    Call(ContractCall),
    Act(SmartContractAction),
}

/// Runs [`write_inner`] inside the panic guard: `block_on_worker` re-raises a
/// worker's panic, which would abort the host in the `extern "C"` frame.
///
/// # Safety
/// As [`platform_wallet_smart_contract_call`].
#[allow(clippy::too_many_arguments)]
unsafe fn write(
    function: &str,
    wallet_handle: Handle,
    identity_id: *const u8,
    contract_id: *const u8,
    json: *const c_char,
    parse: fn(&str) -> serde_json::Result<Write>,
    signer_handle: *mut SignerHandle,
    out_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    catch_panic_to_code(
        function,
        PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
        Some(panicked_payment_class()),
        PANIC_GUIDANCE,
        || unsafe {
            write_inner(
                wallet_handle,
                identity_id,
                contract_id,
                json,
                parse,
                signer_handle,
                out_json,
            )
        },
    )
}

/// # Safety
/// As [`platform_wallet_smart_contract_call`].
unsafe fn write_inner(
    wallet_handle: Handle,
    identity_id: *const u8,
    contract_id: *const u8,
    json: *const c_char,
    parse: fn(&str) -> serde_json::Result<Write>,
    signer_handle: *mut SignerHandle,
    out_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    // The out slot is nulled before anything else can return, so every error leaves it null.
    check_ptr!(out_json);
    *out_json = ptr::null_mut();
    check_ptr!(signer_handle);
    check_ptr!(identity_id);
    check_ptr!(contract_id);

    let identity_id = unwrap_result_or_return!(read_identifier(identity_id));
    let contract_id = unwrap_result_or_return!(read_identifier(contract_id));
    let json = unwrap_result_or_return!(required_string(json, "the JSON of what to do"));
    let write = unwrap_result_or_return!(parse(&json).map_err(|error| {
        PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            error.to_string(),
        )
    }));
    let signer_addr = signer_handle as usize;

    // The host may use its wallets while it signs, so none stays locked until then.
    let wallet =
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone());
    let wallet = unwrap_option_or_return!(wallet);
    let result = block_on_worker(async move {
        let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
        match write {
            Write::Call(call) => wallet
                .call_smart_contract_with_signer(&identity_id, &contract_id, call, signer)
                .await
                .map(ContractCallResult::into_json),
            Write::Act(action) => wallet
                .act_on_smart_contract_with_signer(&identity_id, &contract_id, action, signer)
                .await
                .map(|outcome| json!(outcome)),
        }
    });
    let json = unwrap_result_or_return!(result);
    unwrap_result_or_return!(write_paid_json(json, out_json));
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    #[test]
    fn should_refuse_null_pointers_and_json_of_another_shape_before_the_wallet_is_looked_up() {
        let id = [0u8; 32];
        let signer = ptr::NonNull::<SignerHandle>::dangling().as_ptr();
        let call = CString::new(r#"{"method":"count.add","maxFee":5}"#).unwrap();
        let deposit = CString::new(
            r#"{"$type":"deposit","bucket":"pot","amounts":[{"asset":{"$type":"credits"},"amount":"5"}]}"#,
        )
        .unwrap();
        // A stale, non-null value the call must overwrite; never read.
        let mut out_json: *mut c_char = ptr::NonNull::<c_char>::dangling().as_ptr();
        type Export = unsafe extern "C" fn(
            Handle,
            *const u8,
            *const u8,
            *const c_char,
            *mut SignerHandle,
            *mut *mut c_char,
        ) -> PlatformWalletFFIResult;
        let exports: [(Export, &CString, &CString); 2] = [
            (platform_wallet_smart_contract_call, &call, &deposit),
            (platform_wallet_smart_contract_act, &deposit, &call),
        ];
        for (export, own, other) in exports {
            let mut run =
                |identity: *const u8, contract: *const u8, json: *const c_char, signer| {
                    let result =
                        unsafe { export(0, identity, contract, json, signer, &mut out_json) };
                    assert!(out_json.is_null());
                    result.code
                };
            let id = id.as_ptr();
            for refused in [
                run(id, id, own.as_ptr(), ptr::null_mut()),
                run(ptr::null(), id, own.as_ptr(), signer),
                run(id, ptr::null(), own.as_ptr(), signer),
                run(id, id, ptr::null(), signer),
            ] {
                assert_eq!(refused, PlatformWalletFFIResultCode::ErrorNullPointer);
            }
            assert_eq!(
                run(id, id, other.as_ptr(), signer),
                PlatformWalletFFIResultCode::ErrorInvalidParameter
            );
            assert_eq!(
                run(id, id, own.as_ptr(), signer),
                PlatformWalletFFIResultCode::NotFound
            );
            let no_slot = unsafe { export(0, id, id, own.as_ptr(), signer, ptr::null_mut()) };
            assert_eq!(no_slot.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        }
    }
}
