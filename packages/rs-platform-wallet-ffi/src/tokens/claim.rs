//! FFI binding for `IdentityWallet::token_claim_with_external_signer`.
//!
//! Distribution-type mapping (mirrors
//! `dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType`):
//!
//! | discriminant | variant         |
//! |--------------|-----------------|
//! | `0`          | `PreProgrammed` |
//! | `1`          | `Perpetual`     |
//! | `2`          | `OncePerIdentity` |
//!
//! Any other value is rejected with `ErrorInvalidParameter`.

use std::ffi::CStr;
use std::os::raw::c_char;
use std::ptr;

use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType;
use rs_sdk_ffi::{SignerHandle, VTableSigner};

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::runtime::block_on_worker;
use crate::types::read_identifier;
use crate::wait_result::{guarded_write, keep, WritePanic, WRITE_PANIC_GUIDANCE};
use crate::{unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::wait_result::WaitEvidence;

/// Claim a distribution payout for `identity_id` from the token at
/// `token_position` on `token_contract_id`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_token_claim(
    wallet_handle: Handle,
    identity_id: *const u8,
    token_contract_id: *const u8,
    token_position: u16,
    distribution_type: u8,
    public_note: *const c_char,
    _signing_key_id: u32,
    signer_handle: *mut SignerHandle,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_token_claim",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            token_claim(
                wallet_handle,
                identity_id,
                token_contract_id,
                token_position,
                distribution_type,
                public_note,
                _signing_key_id,
                signer_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_token_claim`]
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
pub unsafe extern "C" fn platform_wallet_token_claim_with_wait_result(
    wallet_handle: Handle,
    identity_id: *const u8,
    token_contract_id: *const u8,
    token_position: u16,
    distribution_type: u8,
    public_note: *const c_char,
    _signing_key_id: u32,
    signer_handle: *mut SignerHandle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_token_claim",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            token_claim(
                wallet_handle,
                identity_id,
                token_contract_id,
                token_position,
                distribution_type,
                public_note,
                _signing_key_id,
                signer_handle,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_token_claim`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn token_claim(
    wallet_handle: Handle,
    identity_id: *const u8,
    token_contract_id: *const u8,
    token_position: u16,
    distribution_type: u8,
    public_note: *const c_char,
    _signing_key_id: u32,
    signer_handle: *mut SignerHandle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);

    let id = unwrap_result_or_return!(read_identifier(identity_id));
    let contract_id = unwrap_result_or_return!(read_identifier(token_contract_id));

    let dist_type = match distribution_type {
        0 => TokenDistributionType::PreProgrammed,
        1 => TokenDistributionType::Perpetual,
        2 => TokenDistributionType::OncePerIdentity,
        other => {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                format!("Invalid distribution_type: {other} (expected 0, 1 or 2)"),
            );
        }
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

    let signer_addr = signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity_wallet = wallet.identity().clone();
        block_on_worker(async move {
            let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
            identity_wallet
                .token_claim_with_external_signer(
                    id,
                    contract_id,
                    token_position,
                    dist_type,
                    public_note_str,
                    signer,
                )
                .await
        })
    });
    let result = unwrap_option_or_return!(option);
    keep(evidence, unwrap_result_or_return!(result));
    PlatformWalletFFIResult::ok()
}
