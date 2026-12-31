//! The C interface, for Swift. It converts arguments and results and nothing else.
//!
//! `build.rs` writes `dash_shielded.h` from this file. The header and the library must come from
//! the same build: nothing checks at run time that they match.

use std::ffi::{c_char, CStr, CString};
use std::{mem, ptr};

use zeroize::{Zeroize, Zeroizing};

use crate::answer::Answer;
use crate::api::{self, Arguments};

/// What a call answers. Give it back with `dash_shielded_answer_free`.
#[repr(C)]
pub struct DashShieldedAnswer {
    /// Null when the call succeeded. Otherwise the class of its failure: `SHIELDED_ERROR`, or from a
    /// call that spends `NOT_SENT`, `NOT_SENT_RETRYABLE` or `MAYBE_SENT`. Never freed.
    pub code: *const c_char,
    /// The call's result as JSON, or the reason of its failure in words. UTF-8.
    pub text: *mut c_char,
}

impl<T> From<T> for DashShieldedAnswer
where
    Answer: From<T>,
{
    fn from(result: T) -> Self {
        let Answer { code, mut text } = result.into();
        // Taken, not copied. JSON holds no NUL character, and a reason loses nothing by it.
        text.retain(|character| character != '\0');
        let text = CString::new(mem::take(&mut *text)).unwrap_or_default();
        Self {
            code: code.map_or(ptr::null(), CStr::as_ptr),
            text: text.into_raw(),
        }
    }
}

/// # Safety
/// `text` is null or a NUL-terminated string that outlives the call.
unsafe fn text(text: *const c_char) -> Result<String, String> {
    if text.is_null() {
        return Err("an argument is missing".into());
    }
    CStr::from_ptr(text)
        .to_str()
        .map(str::to_string)
        // Without the text, which may be the mnemonic.
        .map_err(|_| "an argument is not UTF-8".into())
}

/// # Safety
/// As [`text`].
unsafe fn secret(secret: *const c_char) -> Result<Zeroizing<String>, String> {
    text(secret).map(Zeroizing::new)
}

/// Gather the arguments of a call, or the first one that did not convert.
fn read<T>(read: impl FnOnce() -> Arguments<T>) -> Arguments<T> {
    read()
}

/// Free what a call answered, once.
///
/// # Safety
/// `answer` came from a call of this library and is not used afterwards.
#[no_mangle]
pub unsafe extern "C" fn dash_shielded_answer_free(answer: DashShieldedAnswer) {
    if !answer.text.is_null() {
        // A viewing key may have been in it.
        CString::from_raw(answer.text).into_bytes().zeroize();
    }
}

/// A new user of the library, such as one React Native instance. The wallets it opens are its own:
/// for another host, the alias is not open.
#[no_mangle]
pub extern "C" fn dash_shielded_host_new() -> u64 {
    api::host_new()
}

/// The host goes away for good: closes the wallets it opened, without waiting, and opens none any
/// more. Another host's `dash_shielded_initialize` of such an alias waits until it is closed.
#[no_mangle]
pub extern "C" fn dash_shielded_host_abandon(host: u64) {
    api::host_abandon(host);
}

/// Where wallet files go. Call it before `dash_shielded_initialize`.
///
/// # Safety
/// Every string is null or a NUL-terminated string that outlives the call.
#[no_mangle]
pub unsafe extern "C" fn dash_shielded_set_document_directory(
    path: *const c_char,
) -> DashShieldedAnswer {
    api::set_document_directory(text(path)).into()
}

/// # Safety
/// Every string is null or a NUL-terminated string that outlives the call.
#[no_mangle]
pub unsafe extern "C" fn dash_shielded_initialize(
    host: u64,
    mnemonic_seed: *const c_char,
    account: u32,
    alias: *const c_char,
    network: *const c_char,
    default_host: *const c_char,
    default_port: u32,
) -> DashShieldedAnswer {
    let arguments = read(|| {
        Ok((
            secret(mnemonic_seed)?,
            account,
            text(alias)?,
            text(network)?,
            text(default_host)?,
            default_port,
        ))
    });
    api::initialize(host, arguments).into()
}

/// # Safety
/// Every string is null or a NUL-terminated string that outlives the call.
#[no_mangle]
pub unsafe extern "C" fn dash_shielded_stop(host: u64, alias: *const c_char) -> DashShieldedAnswer {
    api::stop(host, text(alias)).into()
}

/// # Safety
/// Every string is null or a NUL-terminated string that outlives the call.
#[no_mangle]
pub unsafe extern "C" fn dash_shielded_start_sync(
    host: u64,
    alias: *const c_char,
) -> DashShieldedAnswer {
    api::start_sync(host, text(alias)).into()
}

/// # Safety
/// Every string is null or a NUL-terminated string that outlives the call.
#[no_mangle]
pub unsafe extern "C" fn dash_shielded_stop_sync(
    host: u64,
    alias: *const c_char,
) -> DashShieldedAnswer {
    api::stop_sync(host, text(alias)).into()
}

/// # Safety
/// Every string is null or a NUL-terminated string that outlives the call.
#[no_mangle]
pub unsafe extern "C" fn dash_shielded_derive_shielded_address(
    host: u64,
    alias: *const c_char,
) -> DashShieldedAnswer {
    api::derive_shielded_address(host, text(alias)).into()
}

/// # Safety
/// Every string is null or a NUL-terminated string that outlives the call.
#[no_mangle]
pub unsafe extern "C" fn dash_shielded_platform_receive_address(
    host: u64,
    alias: *const c_char,
    account: u32,
) -> DashShieldedAnswer {
    let arguments = read(|| Ok((text(alias)?, account)));
    api::platform_receive_address(host, arguments).into()
}

/// # Safety
/// Every string is null or a NUL-terminated string that outlives the call.
#[no_mangle]
pub unsafe extern "C" fn dash_shielded_poll(host: u64, alias: *const c_char) -> DashShieldedAnswer {
    api::poll(host, text(alias)).into()
}

/// `memo` may be null.
///
/// # Safety
/// Every string is null or a NUL-terminated string that outlives the call.
#[no_mangle]
pub unsafe extern "C" fn dash_shielded_propose_transfer(
    host: u64,
    alias: *const c_char,
    amount_credits: *const c_char,
    to_address: *const c_char,
    memo: *const c_char,
) -> DashShieldedAnswer {
    let arguments = read(|| {
        let memo = match memo.is_null() {
            true => None,
            false => Some(text(memo)?),
        };
        Ok((text(alias)?, text(amount_credits)?, text(to_address)?, memo))
    });
    api::propose_transfer(host, arguments).into()
}

/// # Safety
/// Every string is null or a NUL-terminated string that outlives the call.
#[no_mangle]
pub unsafe extern "C" fn dash_shielded_create_transfer(
    host: u64,
    alias: *const c_char,
    proposal_id: *const c_char,
    mnemonic_seed: *const c_char,
) -> DashShieldedAnswer {
    let arguments = read(|| Ok((text(alias)?, text(proposal_id)?, secret(mnemonic_seed)?)));
    api::create_transfer(host, arguments).into()
}

/// # Safety
/// Every string is null or a NUL-terminated string that outlives the call.
#[no_mangle]
pub unsafe extern "C" fn dash_shielded_transfer_hold(
    host: u64,
    alias: *const c_char,
) -> DashShieldedAnswer {
    api::transfer_hold(host, text(alias)).into()
}

/// # Safety
/// Every string is null or a NUL-terminated string that outlives the call.
#[no_mangle]
pub unsafe extern "C" fn dash_shielded_release_transfer_hold(
    host: u64,
    alias: *const c_char,
    account: u32,
    txid: *const c_char,
    acknowledge_possible_execution: bool,
) -> DashShieldedAnswer {
    let arguments = read(|| {
        Ok((
            text(alias)?,
            account,
            text(txid)?,
            acknowledge_possible_execution,
        ))
    });
    api::release_transfer_hold(host, arguments).into()
}

/// # Safety
/// Every string is null or a NUL-terminated string that outlives the call.
#[no_mangle]
pub unsafe extern "C" fn dash_shielded_release_unreadable_transfer_hold(
    host: u64,
    alias: *const c_char,
    acknowledge_possible_execution: bool,
) -> DashShieldedAnswer {
    let arguments = read(|| Ok((text(alias)?, acknowledge_possible_execution)));
    api::release_unreadable_transfer_hold(host, arguments).into()
}

/// # Safety
/// Every string is null or a NUL-terminated string that outlives the call.
#[no_mangle]
pub unsafe extern "C" fn dash_shielded_unshield(
    host: u64,
    alias: *const c_char,
    to_address: *const c_char,
    amount_credits: *const c_char,
    mnemonic_seed: *const c_char,
) -> DashShieldedAnswer {
    let arguments = read(|| {
        Ok((
            text(alias)?,
            text(to_address)?,
            text(amount_credits)?,
            secret(mnemonic_seed)?,
        ))
    });
    api::unshield(host, arguments).into()
}

/// # Safety
/// Every string is null or a NUL-terminated string that outlives the call.
#[no_mangle]
pub unsafe extern "C" fn dash_shielded_withdraw(
    host: u64,
    alias: *const c_char,
    to_core_address: *const c_char,
    amount_credits: *const c_char,
    core_fee_per_byte: u32,
    mnemonic_seed: *const c_char,
) -> DashShieldedAnswer {
    let arguments = read(|| {
        Ok((
            text(alias)?,
            text(to_core_address)?,
            text(amount_credits)?,
            core_fee_per_byte,
            secret(mnemonic_seed)?,
        ))
    });
    api::shielded_withdraw(host, arguments).into()
}

/// # Safety
/// Every string is null or a NUL-terminated string that outlives the call.
#[no_mangle]
pub unsafe extern "C" fn dash_shielded_is_valid_address(
    address: *const c_char,
    network: *const c_char,
) -> DashShieldedAnswer {
    api::is_valid_address(read(|| Ok((text(address)?, text(network)?)))).into()
}

/// # Safety
/// Every string is null or a NUL-terminated string that outlives the call.
#[no_mangle]
pub unsafe extern "C" fn dash_shielded_derive_viewing_key(
    mnemonic_seed: *const c_char,
    network: *const c_char,
) -> DashShieldedAnswer {
    api::derive_viewing_key(read(|| Ok((secret(mnemonic_seed)?, text(network)?)))).into()
}

/// # Safety
/// Every string is null or a NUL-terminated string that outlives the call.
#[no_mangle]
pub unsafe extern "C" fn dash_shielded_derive_shielded_address_from_seed(
    mnemonic_seed: *const c_char,
    network: *const c_char,
    account: u32,
) -> DashShieldedAnswer {
    let arguments = read(|| Ok((secret(mnemonic_seed)?, text(network)?, account)));
    api::derive_shielded_address_from_seed(arguments).into()
}

/// Build the proving key now, so the first spend does not wait for it.
#[no_mangle]
pub extern "C" fn dash_shielded_warm_up_prover() -> DashShieldedAnswer {
    api::warm_up_prover().into()
}

#[no_mangle]
pub extern "C" fn dash_shielded_is_prover_ready() -> DashShieldedAnswer {
    api::is_prover_ready().into()
}

#[cfg(test)]
mod tests;
