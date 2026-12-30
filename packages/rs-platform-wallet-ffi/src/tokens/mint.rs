//! FFI binding for `IdentityWallet::token_mint_with_external_signer`.

use std::ffi::CStr;
use std::os::raw::c_char;
use std::ptr;

use dash_sdk::platform::tokens::transitions::MintResult;
use rs_sdk_ffi::{SignerHandle, VTableSigner};

use super::balances_json::{single_token_balance_to_json_cstring, write_empty_balances_json};
use super::group_info::decode_group_info;
use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::runtime::block_on_worker;
use crate::types::read_identifier;
use crate::wait_result::{guarded_write, keep, WritePanic, WRITE_PANIC_GUIDANCE};
use crate::{unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::wait_result::WaitEvidence;

/// Mint `amount` of token at `token_position` on `token_contract_id`.
///
/// On success, `out_balances_json` is written with a heap-allocated C
/// string holding a JSON object mapping the recipient identity's base58
/// id to its proof-verified post-mint balance, encoded as a decimal
/// **string** (u64 exceeds JSON's safe-integer range), e.g.
/// `{"<recipientBase58>": "<newBalance>"}`. History-tracking / group
/// tokens carry no per-identity balance in the proof result, so an empty
/// object `{}` is written. The caller owns the string and must free it
/// via [`platform_wallet_string_free`](crate::types::platform_wallet_string_free).
/// On error nothing is written through `out_balances_json` (it is set to
/// null first) and the failure surfaces via the returned result.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_token_mint(
    wallet_handle: Handle,
    identity_id: *const u8,
    token_contract_id: *const u8,
    token_position: u16,
    issued_to_identity_id: *const u8,
    amount: u64,
    public_note: *const c_char,
    group_info_kind: u8,
    group_info_position: u16,
    group_info_action_id: *const u8,
    group_info_action_is_proposer: bool,
    _signing_key_id: u32,
    signer_handle: *mut SignerHandle,
    out_balances_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_token_mint",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            token_mint(
                wallet_handle,
                identity_id,
                token_contract_id,
                token_position,
                issued_to_identity_id,
                amount,
                public_note,
                group_info_kind,
                group_info_position,
                group_info_action_id,
                group_info_action_is_proposer,
                _signing_key_id,
                signer_handle,
                out_balances_json,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_token_mint`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_token_mint_with_wait_result(
    wallet_handle: Handle,
    identity_id: *const u8,
    token_contract_id: *const u8,
    token_position: u16,
    issued_to_identity_id: *const u8,
    amount: u64,
    public_note: *const c_char,
    group_info_kind: u8,
    group_info_position: u16,
    group_info_action_id: *const u8,
    group_info_action_is_proposer: bool,
    _signing_key_id: u32,
    signer_handle: *mut SignerHandle,
    out_balances_json: *mut *mut c_char,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_token_mint",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            token_mint(
                wallet_handle,
                identity_id,
                token_contract_id,
                token_position,
                issued_to_identity_id,
                amount,
                public_note,
                group_info_kind,
                group_info_position,
                group_info_action_id,
                group_info_action_is_proposer,
                _signing_key_id,
                signer_handle,
                out_balances_json,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_token_mint`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn token_mint(
    wallet_handle: Handle,
    identity_id: *const u8,
    token_contract_id: *const u8,
    token_position: u16,
    issued_to_identity_id: *const u8,
    amount: u64,
    public_note: *const c_char,
    group_info_kind: u8,
    group_info_position: u16,
    group_info_action_id: *const u8,
    group_info_action_is_proposer: bool,
    _signing_key_id: u32,
    signer_handle: *mut SignerHandle,
    out_balances_json: *mut *mut c_char,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);
    check_ptr!(out_balances_json);
    *out_balances_json = std::ptr::null_mut();

    let id = unwrap_result_or_return!(read_identifier(identity_id));
    let contract_id = unwrap_result_or_return!(read_identifier(token_contract_id));

    let recipient = if issued_to_identity_id.is_null() {
        None
    } else {
        Some(unwrap_result_or_return!(read_identifier(
            issued_to_identity_id
        )))
    };

    let public_note_str = if public_note.is_null() {
        None
    } else {
        {
            let s = unwrap_result_or_return!(CStr::from_ptr(public_note).to_str());
            if s.is_empty() {
                None
            } else {
                Some(s.to_owned())
            }
        }
    };

    let group_info = unwrap_result_or_return!(decode_group_info(
        group_info_kind,
        group_info_position,
        group_info_action_id,
        group_info_action_is_proposer,
    ));

    let signer_addr = signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity_wallet = wallet.identity().clone();
        block_on_worker(async move {
            let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
            identity_wallet
                .token_mint_with_external_signer(
                    id,
                    contract_id,
                    token_position,
                    recipient,
                    amount,
                    public_note_str,
                    group_info,
                    signer,
                )
                .await
        })
    });
    let result = unwrap_option_or_return!(option);
    let mint_result = keep(evidence, unwrap_result_or_return!(result));

    // Map the proof-verified outcome to the balances JSON, mirroring the
    // burn path. A standard mint carries the recipient's new balance
    // straight from the proof (`TokenBalance`), so it is always keyed
    // correctly. A group-authorized mint, once the action CLOSES, carries
    // only the raw balance — not the identity it belongs to — so we can
    // only key it when the caller passed an explicit `recipient`. A
    // `recipient == None` group mint resolves to the token's configured
    // `newTokensDestinationIdentity` on the Rust/DPP side, an identity we
    // do not have here; keying it under the signer would upsert the wrong
    // local row, so we emit an empty object and let the periodic sync
    // reconcile that holder. The document variants and an action still
    // awaiting co-signatures (`balance == None`) likewise persist nothing.
    match mint_result {
        MintResult::TokenBalance(recipient_id, new_balance) => {
            let c_str = unwrap_result_or_return!(single_token_balance_to_json_cstring(
                &recipient_id,
                new_balance
            ));
            *out_balances_json = c_str;
        }
        MintResult::GroupActionWithBalance(_, _, Some(new_balance)) => {
            if let Some(target) = recipient {
                let c_str = unwrap_result_or_return!(single_token_balance_to_json_cstring(
                    &target,
                    new_balance
                ));
                *out_balances_json = c_str;
            } else {
                *out_balances_json = unwrap_result_or_return!(write_empty_balances_json());
            }
        }
        MintResult::HistoricalDocument(_)
        | MintResult::GroupActionWithDocument(_, _)
        | MintResult::GroupActionWithBalance(_, _, None) => {
            *out_balances_json = unwrap_result_or_return!(write_empty_balances_json());
        }
    }

    PlatformWalletFFIResult::ok()
}
