//! FFI binding for the bounds the network holds a temporary classical key
//! to (protocol version 16): the longest such a key may last and the most
//! credits it may carry as its total budget.
//!
//! [`platform_wallet_temporary_classical_key_bounds`] reads them from
//! `platform_wallet::IdentityWallet`, which reads the tables of the
//! protocol version the network runs. A client shows them and checks a
//! request against them before it asks for a key; the wallet and the
//! network still judge the key itself.

use platform_wallet::TemporaryClassicalKeyBounds;

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::{unwrap_option_or_return, unwrap_result_or_return};

/// The bounds of a temporary classical key, as
/// [`platform_wallet_temporary_classical_key_bounds`] reports them. Plain
/// data: nothing to free. Each bound is a `has_*` flag and the value, which
/// is meaningful only when the flag is set; a flag that is not set means
/// the network holds such a key to no bound of that kind.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TemporaryClassicalKeyBoundsFFI {
    /// The network bounds how long the key may last.
    pub has_max_lifetime_ms: bool,
    /// Longest the key may last, in milliseconds, counted from the time of
    /// the block that adds the key or moves its expiry.
    pub max_lifetime_ms: u64,
    /// The network bounds the key's total budget.
    pub has_max_total_budget: bool,
    /// Most credits the key may carry as its total budget.
    pub max_total_budget: u64,
}

impl From<TemporaryClassicalKeyBounds> for TemporaryClassicalKeyBoundsFFI {
    fn from(bounds: TemporaryClassicalKeyBounds) -> Self {
        Self {
            has_max_lifetime_ms: bounds.max_lifetime_ms.is_some(),
            max_lifetime_ms: bounds.max_lifetime_ms.unwrap_or_default(),
            has_max_total_budget: bounds.max_total_budget.is_some(),
            max_total_budget: bounds.max_total_budget.unwrap_or_default(),
        }
    }
}

/// The bounds the network holds a temporary classical key to as of this
/// call: those of the protocol version the network runs now (one proved
/// query). Nothing is signed or sent.
///
/// An error result when the wallet handle is unknown (`NotFound`), when
/// called inside a Tokio runtime, where it cannot block
/// (`ErrorWalletOperation`), or when the network's protocol version cannot
/// be proved or is one this build has no tables for: the bounds are then
/// not known.
///
/// On success `*out_bounds` is written; it holds no heap memory.
///
/// # Safety
///
/// `out_bounds` must be null or point to writable memory for one
/// [`TemporaryClassicalKeyBoundsFFI`].
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_temporary_classical_key_bounds(
    wallet_handle: Handle,
    out_bounds: *mut TemporaryClassicalKeyBoundsFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_bounds);
    if let Err(result) = ensure_not_on_runtime("temporary classical key bounds") {
        return result;
    }

    let option =
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone());
    let identity_wallet = unwrap_option_or_return!(option);
    let result =
        block_on_worker(async move { identity_wallet.temporary_classical_key_bounds().await });
    let bounds = unwrap_result_or_return!(result);
    *out_bounds = bounds.into();
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_refuse_a_null_out_pointer_before_touching_the_wallet() {
        let result =
            unsafe { platform_wallet_temporary_classical_key_bounds(0, std::ptr::null_mut()) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }

    #[test]
    fn should_report_an_unknown_wallet_handle() {
        let mut out = TemporaryClassicalKeyBoundsFFI::default();
        let result = unsafe { platform_wallet_temporary_classical_key_bounds(u64::MAX, &mut out) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
        assert_eq!(out, TemporaryClassicalKeyBoundsFFI::default());
    }

    #[test]
    fn should_refuse_a_call_from_inside_a_tokio_runtime_instead_of_blocking() {
        let code = crate::runtime::runtime().block_on(async {
            tokio::task::spawn_blocking(|| {
                let mut out = TemporaryClassicalKeyBoundsFFI::default();
                let result =
                    unsafe { platform_wallet_temporary_classical_key_bounds(u64::MAX, &mut out) };
                assert_eq!(out, TemporaryClassicalKeyBoundsFFI::default());
                result.code
            })
            .await
            .expect("blocking task")
        });
        assert_eq!(code, PlatformWalletFFIResultCode::ErrorWalletOperation);
    }

    #[test]
    fn should_carry_each_bound_as_a_flag_and_a_value() {
        assert_eq!(
            TemporaryClassicalKeyBoundsFFI::from(TemporaryClassicalKeyBounds {
                max_lifetime_ms: Some(7),
                max_total_budget: None,
            }),
            TemporaryClassicalKeyBoundsFFI {
                has_max_lifetime_ms: true,
                max_lifetime_ms: 7,
                has_max_total_budget: false,
                max_total_budget: 0,
            }
        );
        assert_eq!(
            TemporaryClassicalKeyBoundsFFI::from(TemporaryClassicalKeyBounds {
                max_lifetime_ms: None,
                max_total_budget: Some(9),
            }),
            TemporaryClassicalKeyBoundsFFI {
                has_max_lifetime_ms: false,
                max_lifetime_ms: 0,
                has_max_total_budget: true,
                max_total_budget: 9,
            }
        );
    }
}
