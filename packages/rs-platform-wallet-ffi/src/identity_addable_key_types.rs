//! FFI binding for the key types an identity update may add for a purpose
//! and security level.
//!
//! [`platform_wallet_addable_identity_key_types`] reads them from
//! `platform_wallet::IdentityWallet`, which judges each type at the protocol
//! version the network runs. A client offers them and preselects the first;
//! the wallet and the network still judge the key itself.

use dpp::identity::{Purpose, SecurityLevel};
use platform_wallet::AddableKeyType;

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::{unwrap_option_or_return, unwrap_result_or_return};

/// A key type an identity update may add, as
/// [`platform_wallet_addable_identity_key_types`] reports it. At least one
/// of `lasting` and `temporary` is set.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddableKeyTypeFFI {
    /// `KeyType` discriminant, as in `IdentityPubkeyFFI::key_type`.
    pub key_type: u8,
    /// The network takes such a key without an expiry and without a budget.
    pub lasting: bool,
    /// The network takes such a key with an expiry and a total budget,
    /// within the bounds of `platform_wallet_temporary_classical_key_bounds`
    /// where they apply.
    pub temporary: bool,
}

impl From<AddableKeyType> for AddableKeyTypeFFI {
    fn from(entry: AddableKeyType) -> Self {
        Self {
            key_type: entry.key_type as u8,
            lasting: entry.lasting,
            temporary: entry.temporary,
        }
    }
}

/// The key types an identity update may add for `purpose` at
/// `security_level` (their DPP discriminants), among those the wallet
/// derives and signs with, as of this call: judged at the protocol version
/// the network runs now (one proved query). Nothing is signed or sent.
///
/// The types that make a lasting key come first, then the temporary ones;
/// from protocol version 16 the classical types the network still takes
/// come after all the post-quantum ones. The first entry is the type a
/// client preselects. What is not judged is
/// listed on `IdentityWallet::addable_key_types`.
///
/// An error result when `purpose` or `security_level` is no DPP
/// discriminant, when the wallet handle is unknown (`NotFound`), when called
/// inside a Tokio runtime, where it cannot block (`ErrorWalletOperation`),
/// or when the network's protocol version cannot be proved or is one this
/// build has no tables for: the types are then not known.
///
/// On success `*out_types` holds a heap array of `*out_count` entries (null
/// with 0 when no type may be added); free it with
/// [`platform_wallet_free_addable_identity_key_types`]. On error it is null
/// with 0.
///
/// # Safety
///
/// `out_types` and `out_count` must each be null or point to writable
/// memory for one value.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_addable_identity_key_types(
    wallet_handle: Handle,
    purpose: u8,
    security_level: u8,
    out_types: *mut *mut AddableKeyTypeFFI,
    out_count: *mut usize,
) -> PlatformWalletFFIResult {
    check_ptr!(out_types);
    check_ptr!(out_count);
    *out_types = std::ptr::null_mut();
    *out_count = 0;
    let purpose = unwrap_result_or_return!(Purpose::try_from(purpose));
    let security_level = unwrap_result_or_return!(SecurityLevel::try_from(security_level));
    if let Err(result) = ensure_not_on_runtime("addable identity key types") {
        return result;
    }

    let option =
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone());
    let identity_wallet = unwrap_option_or_return!(option);
    let result = block_on_worker(async move {
        identity_wallet
            .addable_key_types(purpose, security_level)
            .await
    });
    let types = unwrap_result_or_return!(result);
    (*out_types, *out_count) = into_ffi_array(types);
    PlatformWalletFFIResult::ok()
}

/// `types` as an exact-length heap array: null with 0 when empty.
fn into_ffi_array(types: Vec<AddableKeyType>) -> (*mut AddableKeyTypeFFI, usize) {
    if types.is_empty() {
        return (std::ptr::null_mut(), 0);
    }
    let types: Box<[AddableKeyTypeFFI]> = types.into_iter().map(Into::into).collect();
    let count = types.len();
    (Box::into_raw(types) as *mut AddableKeyTypeFFI, count)
}

/// Free the array returned by
/// [`platform_wallet_addable_identity_key_types`].
///
/// # Safety
///
/// `types` and `count` must be exactly what that call returned (or null and
/// 0), freed once.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_free_addable_identity_key_types(
    types: *mut AddableKeyTypeFFI,
    count: usize,
) {
    if types.is_null() || count == 0 {
        return;
    }
    drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
        types, count,
    )));
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::identity::KeyType;

    /// The result code of a call with out pointers that held values before
    /// it, which every failed call must clear.
    fn code_of_failed_call(
        handle: Handle,
        purpose: u8,
        security_level: u8,
    ) -> PlatformWalletFFIResultCode {
        let mut types = std::ptr::NonNull::<AddableKeyTypeFFI>::dangling().as_ptr();
        let mut count = 7;
        let result = unsafe {
            platform_wallet_addable_identity_key_types(
                handle,
                purpose,
                security_level,
                &mut types,
                &mut count,
            )
        };
        assert!(types.is_null());
        assert_eq!(count, 0);
        result.code
    }

    #[test]
    fn should_refuse_null_out_pointers() {
        let mut types = std::ptr::null_mut();
        let mut count = 0;
        unsafe {
            for result in [
                platform_wallet_addable_identity_key_types(
                    0,
                    0,
                    2,
                    std::ptr::null_mut(),
                    &mut count,
                ),
                platform_wallet_addable_identity_key_types(
                    0,
                    0,
                    2,
                    &mut types,
                    std::ptr::null_mut(),
                ),
            ] {
                assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
            }
        }
    }

    #[test]
    fn should_report_an_unknown_wallet_handle() {
        assert_eq!(
            code_of_failed_call(u64::MAX, 0, 2),
            PlatformWalletFFIResultCode::NotFound
        );
    }

    #[test]
    fn should_refuse_an_unknown_purpose_or_security_level() {
        // Both are read before the handle, which is unknown too.
        for (purpose, security_level) in [(u8::MAX, 2), (0, u8::MAX)] {
            let code = code_of_failed_call(u64::MAX, purpose, security_level);
            assert_ne!(code, PlatformWalletFFIResultCode::NotFound);
            assert_ne!(code, PlatformWalletFFIResultCode::Success);
        }
    }

    #[test]
    fn should_refuse_a_call_from_inside_a_tokio_runtime_instead_of_blocking() {
        let code = crate::runtime::runtime().block_on(async {
            tokio::task::spawn_blocking(|| code_of_failed_call(u64::MAX, 0, 2))
                .await
                .expect("blocking task")
        });
        assert_eq!(code, PlatformWalletFFIResultCode::ErrorWalletOperation);
    }

    #[test]
    fn should_marshal_the_types_in_order_and_free_them() {
        let (types, count) = into_ffi_array(vec![
            AddableKeyType {
                key_type: KeyType::ML_DSA_65,
                lasting: true,
                temporary: true,
            },
            AddableKeyType {
                key_type: KeyType::ECDSA_SECP256K1,
                lasting: false,
                temporary: true,
            },
        ]);
        assert_eq!(
            unsafe { std::slice::from_raw_parts(types, count) },
            [
                AddableKeyTypeFFI {
                    key_type: 5,
                    lasting: true,
                    temporary: true,
                },
                AddableKeyTypeFFI {
                    key_type: 0,
                    lasting: false,
                    temporary: true,
                },
            ]
        );
        unsafe { platform_wallet_free_addable_identity_key_types(types, count) };

        let (types, count) = into_ffi_array(Vec::new());
        assert!(types.is_null());
        assert_eq!(count, 0);
        unsafe { platform_wallet_free_addable_identity_key_types(types, count) };
    }
}
