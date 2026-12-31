//! FFI bindings for setting a token's direct-purchase price:
//! `IdentityWallet::token_set_price_with_external_signer` (one flat
//! price, `0` clears it) and
//! `IdentityWallet::token_set_price_schedule_with_external_signer` (a
//! tiered schedule).

use std::collections::BTreeMap;
use std::ffi::CStr;
use std::os::raw::c_char;
use std::ptr;
use std::slice;

use dpp::balances::credits::TokenAmount;
use dpp::fee::Credits;
use dpp::tokens::token_pricing_schedule::TokenPricingSchedule;
use rs_sdk_ffi::{SignerHandle, VTableSigner};

use super::group_info::decode_group_info;
use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::types::read_identifier;
use crate::wait_result::{guarded_write, keep, WritePanic, WRITE_PANIC_GUIDANCE};
use crate::{unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::wait_result::WaitEvidence;

/// Set the direct-purchase price for a token. `price_per_token == 0` clears
/// the schedule (disabling direct purchase).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_token_set_price(
    wallet_handle: Handle,
    identity_id: *const u8,
    token_contract_id: *const u8,
    token_position: u16,
    price_per_token: u64,
    public_note: *const c_char,
    group_info_kind: u8,
    group_info_position: u16,
    group_info_action_id: *const u8,
    group_info_action_is_proposer: bool,
    _signing_key_id: u32,
    signer_handle: *mut SignerHandle,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_token_set_price",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            token_set_price(
                wallet_handle,
                identity_id,
                token_contract_id,
                token_position,
                price_per_token,
                public_note,
                group_info_kind,
                group_info_position,
                group_info_action_id,
                group_info_action_is_proposer,
                _signing_key_id,
                signer_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_token_set_price`]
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
pub unsafe extern "C" fn platform_wallet_token_set_price_with_wait_result(
    wallet_handle: Handle,
    identity_id: *const u8,
    token_contract_id: *const u8,
    token_position: u16,
    price_per_token: u64,
    public_note: *const c_char,
    group_info_kind: u8,
    group_info_position: u16,
    group_info_action_id: *const u8,
    group_info_action_is_proposer: bool,
    _signing_key_id: u32,
    signer_handle: *mut SignerHandle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_token_set_price",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            token_set_price(
                wallet_handle,
                identity_id,
                token_contract_id,
                token_position,
                price_per_token,
                public_note,
                group_info_kind,
                group_info_position,
                group_info_action_id,
                group_info_action_is_proposer,
                _signing_key_id,
                signer_handle,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_token_set_price`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn token_set_price(
    wallet_handle: Handle,
    identity_id: *const u8,
    token_contract_id: *const u8,
    token_position: u16,
    price_per_token: u64,
    public_note: *const c_char,
    group_info_kind: u8,
    group_info_position: u16,
    group_info_action_id: *const u8,
    group_info_action_is_proposer: bool,
    _signing_key_id: u32,
    signer_handle: *mut SignerHandle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);

    let id = unwrap_result_or_return!(read_identifier(identity_id));
    let contract_id = unwrap_result_or_return!(read_identifier(token_contract_id));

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
                .token_set_price_with_external_signer(
                    id,
                    contract_id,
                    token_position,
                    price_per_token,
                    public_note_str,
                    group_info,
                    signer,
                )
                .await
        })
    });
    let result = unwrap_option_or_return!(option);
    keep(evidence, unwrap_result_or_return!(result));
    PlatformWalletFFIResult::ok()
}

/// One tier of a tiered direct-purchase schedule: buying at least
/// `amount` tokens costs `price` credits per token.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenPriceTierFFI {
    /// The smallest purchase, in raw token units, this tier applies to.
    pub amount: u64,
    /// Credits per token from that amount up to the next tier.
    pub price: u64,
}

/// Copy a caller-owned `[TokenPriceTierFFI; tiers_count]` array into the
/// map rs-dpp's `TokenPricingSchedule::SetPrices` holds.
///
/// Marshalling only. Amounts and prices are taken as given and an empty
/// list becomes an empty map, because the rules for a schedule belong to
/// rs-dpp's structure validation. Two tiers with the same `amount` are
/// refused: a map holds one price per amount, so one of the two would be
/// dropped here without Platform ever seeing it.
///
/// # Safety
/// When `tiers_count` is non-zero, `tiers` must point at that many
/// readable `TokenPriceTierFFI` values. `tiers` is not read when
/// `tiers_count` is zero.
unsafe fn decode_price_tiers(
    tiers: *const TokenPriceTierFFI,
    tiers_count: usize,
) -> Result<BTreeMap<TokenAmount, Credits>, PlatformWalletFFIResult> {
    if tiers_count == 0 {
        return Ok(BTreeMap::new());
    }
    if tiers.is_null() {
        return Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorNullPointer,
            "tiers ptr is null but tiers_count is not zero",
        ));
    }

    let mut prices = BTreeMap::new();
    for tier in slice::from_raw_parts(tiers, tiers_count) {
        if prices.insert(tier.amount, tier.price).is_some() {
            return Err(PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                format!("two price tiers have the same amount {}", tier.amount),
            ));
        }
    }
    Ok(prices)
}

/// Set a tiered direct-purchase price schedule for a token: each
/// [`TokenPriceTierFFI`] gives the price per token from its `amount` up.
/// The smallest `amount` is the minimum purchase.
///
/// The schedule is sent as given. Platform validates it and its refusal
/// comes back with `consensus_code` set (an empty schedule is refused
/// with 10461). To clear the schedule or set one flat price, call
/// [`platform_wallet_token_set_price`].
///
/// The call blocks until the broadcast settles. Made from inside a Tokio
/// runtime context (a callback the wallet invokes) it returns
/// `ErrorWalletOperation` and sends nothing: call it from a thread outside
/// any Tokio runtime.
///
/// # Safety
/// - `identity_id` and `token_contract_id` must each point at 32 readable
///   bytes.
/// - `tiers` must point at a valid `[TokenPriceTierFFI; tiers_count]`
///   array for the duration of the call; it is copied before the call
///   returns and the caller keeps ownership. It may be NULL only when
///   `tiers_count` is zero.
/// - `public_note` is NULL or a NUL-terminated UTF-8 string.
/// - `group_info_action_id` follows the rules of the `group_info_kind`
///   tag (NULL unless the tag is 2, then 32 readable bytes).
/// - `signer_handle` must be a valid, non-destroyed signer that outlives
///   the call.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_token_set_price_tiers(
    wallet_handle: Handle,
    identity_id: *const u8,
    token_contract_id: *const u8,
    token_position: u16,
    tiers: *const TokenPriceTierFFI,
    tiers_count: usize,
    public_note: *const c_char,
    group_info_kind: u8,
    group_info_position: u16,
    group_info_action_id: *const u8,
    group_info_action_is_proposer: bool,
    signer_handle: *mut SignerHandle,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_token_set_price_tiers",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            token_set_price_tiers(
                wallet_handle,
                identity_id,
                token_contract_id,
                token_position,
                tiers,
                tiers_count,
                public_note,
                group_info_kind,
                group_info_position,
                group_info_action_id,
                group_info_action_is_proposer,
                signer_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_token_set_price_tiers`]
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
pub unsafe extern "C" fn platform_wallet_token_set_price_tiers_with_wait_result(
    wallet_handle: Handle,
    identity_id: *const u8,
    token_contract_id: *const u8,
    token_position: u16,
    tiers: *const TokenPriceTierFFI,
    tiers_count: usize,
    public_note: *const c_char,
    group_info_kind: u8,
    group_info_position: u16,
    group_info_action_id: *const u8,
    group_info_action_is_proposer: bool,
    signer_handle: *mut SignerHandle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_token_set_price_tiers",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            token_set_price_tiers(
                wallet_handle,
                identity_id,
                token_contract_id,
                token_position,
                tiers,
                tiers_count,
                public_note,
                group_info_kind,
                group_info_position,
                group_info_action_id,
                group_info_action_is_proposer,
                signer_handle,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_token_set_price_tiers`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn token_set_price_tiers(
    wallet_handle: Handle,
    identity_id: *const u8,
    token_contract_id: *const u8,
    token_position: u16,
    tiers: *const TokenPriceTierFFI,
    tiers_count: usize,
    public_note: *const c_char,
    group_info_kind: u8,
    group_info_position: u16,
    group_info_action_id: *const u8,
    group_info_action_is_proposer: bool,
    signer_handle: *mut SignerHandle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);
    // Blocking on the runtime panics inside a Tokio context (a callback the
    // wallet invokes runs there): refused before anything is read.
    if let Err(result) = ensure_not_on_runtime("token set price tiers") {
        return result;
    }

    let id = unwrap_result_or_return!(read_identifier(identity_id));
    let contract_id = unwrap_result_or_return!(read_identifier(token_contract_id));
    let prices = unwrap_result_or_return!(decode_price_tiers(tiers, tiers_count));

    let public_note_str = if public_note.is_null() {
        None
    } else {
        let s = unwrap_result_or_return!(CStr::from_ptr(public_note).to_str());
        if s.is_empty() {
            None
        } else {
            Some(s.to_owned())
        }
    };

    let group_info = unwrap_result_or_return!(decode_group_info(
        group_info_kind,
        group_info_position,
        group_info_action_id,
        group_info_action_is_proposer,
    ));

    let signer_addr = signer_handle as usize;

    // Clone the identity wallet under the registry guard and wait for the
    // broadcast outside it, so a signer callback that touches the wallet
    // registry does not meet a held lock.
    let option =
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone());
    let identity_wallet = unwrap_option_or_return!(option);
    let result = block_on_worker(async move {
        let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
        identity_wallet
            .token_set_price_schedule_with_external_signer(
                id,
                contract_id,
                token_position,
                Some(TokenPricingSchedule::SetPrices(prices)),
                public_note_str,
                group_info,
                signer,
            )
            .await
    });
    keep(evidence, unwrap_result_or_return!(result));
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, size_of};
    use std::ptr;

    fn tier(amount: u64, price: u64) -> TokenPriceTierFFI {
        TokenPriceTierFFI { amount, price }
    }

    fn decode(
        tiers: &[TokenPriceTierFFI],
    ) -> Result<BTreeMap<TokenAmount, Credits>, PlatformWalletFFIResult> {
        unsafe { decode_price_tiers(tiers.as_ptr(), tiers.len()) }
    }

    #[test]
    fn should_lay_a_tier_out_as_two_u64s() {
        assert_eq!(size_of::<TokenPriceTierFFI>(), 16);
        assert_eq!(align_of::<TokenPriceTierFFI>(), align_of::<u64>());
    }

    #[test]
    fn should_decode_tiers_into_a_map_ordered_by_amount() {
        let prices = decode(&[tier(100, 50), tier(1, 100), tier(10, 80)]).expect("decode tiers");
        assert_eq!(
            prices.into_iter().collect::<Vec<_>>(),
            vec![(1, 100), (10, 80), (100, 50)]
        );
    }

    #[test]
    fn should_decode_zero_tiers_as_an_empty_map_without_reading_the_pointer() {
        let from_null = unsafe { decode_price_tiers(ptr::null(), 0) }.expect("null with count 0");
        assert!(from_null.is_empty());

        // A dangling pointer is the non-null pointer of an empty Swift or
        // Rust array; it must not be dereferenced either.
        let from_dangling =
            unsafe { decode_price_tiers(ptr::NonNull::dangling().as_ptr(), 0) }.expect("dangling");
        assert!(from_dangling.is_empty());
    }

    #[test]
    fn should_refuse_a_null_tier_pointer_with_a_non_zero_count() {
        let error = unsafe { decode_price_tiers(ptr::null(), 2) }.expect_err("null tiers");
        assert_eq!(error.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }

    #[test]
    fn should_refuse_two_tiers_with_the_same_amount() {
        let error = decode(&[tier(10, 80), tier(1, 100), tier(10, 70)]).expect_err("duplicate");
        assert_eq!(
            error.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
    }

    /// The schedule's rules are rs-dpp's: nothing here judges an amount
    /// or a price.
    #[test]
    fn should_keep_zero_and_maximum_amounts_and_prices_as_given() {
        let prices = decode(&[tier(0, 0), tier(u64::MAX, u64::MAX)]).expect("decode extremes");
        assert_eq!(
            prices.into_iter().collect::<Vec<_>>(),
            vec![(0, 0), (u64::MAX, u64::MAX)]
        );
    }

    #[test]
    fn should_refuse_a_null_signer_before_reading_anything_else() {
        let result = unsafe {
            platform_wallet_token_set_price_tiers(
                NULL_HANDLE,
                ptr::null(),
                ptr::null(),
                0,
                ptr::null(),
                1,
                ptr::null(),
                0,
                0,
                ptr::null(),
                false,
                ptr::null_mut(),
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }

    #[test]
    fn should_refuse_a_call_from_inside_a_tokio_runtime() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("build a runtime");
        // Never read: the refusal comes before any pointer but the null
        // check on the signer.
        let signer = ptr::NonNull::<SignerHandle>::dangling().as_ptr();
        let result = runtime.block_on(async {
            unsafe {
                platform_wallet_token_set_price_tiers(
                    NULL_HANDLE,
                    ptr::null(),
                    ptr::null(),
                    0,
                    ptr::null(),
                    1,
                    ptr::null(),
                    0,
                    0,
                    ptr::null(),
                    false,
                    signer,
                )
            }
        });
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
    }
}
