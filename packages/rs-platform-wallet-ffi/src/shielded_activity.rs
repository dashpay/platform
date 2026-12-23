//! FFI bindings for reading the shielded activity entries a host stores.
//!
//! Every decision lives in `platform-wallet`
//! (`platform_wallet::wallet::shielded::activity`): here, what a stored note
//! memo shows as text. These exports marshal the arguments in and the results
//! out.

use std::ffi::CString;
use std::os::raw::c_char;
use std::ptr;

use platform_wallet::wallet::shielded::shielded_memo_text;

use crate::check_ptr;
use crate::error::*;

/// The text a shielded note memo carries, for display, with
/// `platform_wallet::wallet::shielded::shielded_memo_text`: a text memo's
/// text, or a payment reference that is text once its zero padding is
/// removed. Pass the memo bytes a shielded activity entry stores
/// (`ShieldedActivityEntry::memo`, the 36-byte `DashMemo`) as stored.
///
/// No handle and no wallet: a pure read. `*out_text` is set to null on entry.
/// On success it stays null when the memo carries no text to show: no memo
/// (`memo_len` 0), an empty text, a memo that is not text (a payment
/// reference that is a hash, or a kind this version does not read), bytes
/// that are not one 36-byte memo, or text that contains a NUL character.
/// Otherwise it is an owned NUL-terminated
/// UTF-8 string the caller frees with `platform_wallet_string_free`. A host
/// with no text to show shows the memo's bytes, in hexadecimal.
///
/// Result codes:
/// - `ErrorNullPointer`: `out_text` is null, or `memo` is null with a nonzero
///   `memo_len`.
///
/// # Safety
/// - `memo` must point to `memo_len` readable bytes for the duration of the
///   call, or be null when `memo_len` is 0.
/// - `out_text` must point to writable memory for one `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_shielded_memo_text(
    memo: *const u8,
    memo_len: usize,
    out_text: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    check_ptr!(out_text);
    *out_text = ptr::null_mut();
    let memo = if memo_len == 0 {
        &[][..]
    } else {
        check_ptr!(memo);
        std::slice::from_raw_parts(memo, memo_len)
    };
    // The wallet gives no text with a NUL in it, so every text crosses whole.
    if let Some(text) = shielded_memo_text(memo).and_then(|text| CString::new(text).ok()) {
        *out_text = text.into_raw();
    }
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::shielded::ShieldedMemo;
    use std::ffi::CStr;

    use crate::platform_wallet_string_free;

    fn free(mut result: PlatformWalletFFIResult) {
        unsafe { platform_wallet_ffi_result_free(&mut result) };
    }

    /// A pointer the call must overwrite: never dereferenced or freed.
    fn dirty() -> *mut c_char {
        ptr::NonNull::<c_char>::dangling().as_ptr()
    }

    /// Run the C function on `memo` and return its text, freeing what it
    /// returned. Asserts that the call succeeds.
    fn memo_text(memo: &[u8]) -> Option<String> {
        let mut out = dirty();
        let result =
            unsafe { platform_wallet_shielded_memo_text(memo.as_ptr(), memo.len(), &mut out) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        free(result);
        if out.is_null() {
            return None;
        }
        let text = unsafe { CStr::from_ptr(out) }
            .to_str()
            .expect("UTF-8 text")
            .to_owned();
        unsafe { platform_wallet_string_free(out) };
        Some(text)
    }

    fn text_memo(text: &str) -> [u8; 36] {
        ShieldedMemo::text(text).expect("a short text").to_bytes()
    }

    #[test]
    fn should_return_the_text_of_a_text_memo_through_the_c_function() {
        assert_eq!(
            memo_text(&text_memo("qa-ios-a")).as_deref(),
            Some("qa-ios-a")
        );
        assert_eq!(
            memo_text(&text_memo("thanks 🍕")).as_deref(),
            Some("thanks 🍕")
        );
        let reference = ShieldedMemo::payment_ref(b"INV-2026-0042").expect("a reference");
        assert_eq!(
            memo_text(&reference.to_bytes()).as_deref(),
            Some("INV-2026-0042")
        );
    }

    #[test]
    fn should_return_no_text_for_a_memo_that_carries_none() {
        // No memo stored, the all-zero memo, an empty text.
        assert_eq!(memo_text(&[]), None);
        assert_eq!(memo_text(&[0; 36]), None);
        assert_eq!(memo_text(&text_memo("")), None);
        // Bytes that are not one 36-byte memo.
        assert_eq!(memo_text(&text_memo("qa")[..35]), None);
        let mut long = text_memo("qa").to_vec();
        long.push(0);
        assert_eq!(memo_text(&long), None);
        // A kind this version does not read.
        let mut unknown = text_memo("qa");
        unknown[0] = 9;
        assert_eq!(memo_text(&unknown), None);
    }

    /// The wallet shows no such text, so none is cut at its NUL.
    #[test]
    fn should_return_no_text_for_a_text_with_a_nul_character() {
        assert_eq!(memo_text(&text_memo("a\0b")), None);
    }

    #[test]
    fn should_read_a_null_memo_of_length_zero_as_no_memo() {
        let mut out = dirty();
        let result = unsafe { platform_wallet_shielded_memo_text(ptr::null(), 0, &mut out) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert!(out.is_null());
        free(result);
    }

    #[test]
    fn should_report_null_pointers_and_leave_the_output_null() {
        let mut out = dirty();
        let result = unsafe { platform_wallet_shielded_memo_text(ptr::null(), 36, &mut out) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        assert!(out.is_null());
        free(result);

        let memo = text_memo("qa");
        let result = unsafe {
            platform_wallet_shielded_memo_text(memo.as_ptr(), memo.len(), ptr::null_mut())
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        free(result);
    }
}
