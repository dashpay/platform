//! FFI bindings for identity → identity credit transfer + identity →
//! platform-address credit transfer driven by an external `SignerHandle`.
//!
//! Every identity-state-transition signature crosses the FFI through
//! the supplied `signer_handle` (typically the iOS-side `KeychainSigner`),
//! so the wallet's own seed never participates Rust-side. This unblocks
//! watch-only wallets and avoids the inner-lock deadlock the legacy path
//! hit when its derivation tried to `blocking_read` the wallet manager
//! from inside a Tokio worker.
//!
//! Entry points:
//! - [`platform_wallet_transfer_credits_with_signer`] — identity → identity
//!   transfer.
//! - [`platform_wallet_transfer_credits_to_addresses_with_signer`] —
//!   identity → platform addresses transfer (1+ recipients).

use std::collections::BTreeMap;
use std::slice;

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::prelude::Identifier;
use rs_sdk_ffi::{SignerHandle, VTableSigner};

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::platform_address_types::{
    parse_destination_credits, PlatformAddressDestinationCreditFFI,
};
use crate::runtime::block_on_worker;
use crate::types::*;
use crate::{unwrap_option_or_return, unwrap_result_or_return};

/// One recipient of a credit transfer-to-addresses call.
///
/// Mirrors the platform-address-side `AddressBalanceEntryFFI` shape
/// but stripped down — only `address_type`, `hash`, and `credits` are
/// needed for the identity-side transfer (no nonce; the SDK fetches
/// it). `address_type` discriminates: `0 = P2PKH`, `1 = P2SH`.
#[repr(C)]
pub struct PlatformAddressCreditOutputFFI {
    pub address_type: u8,
    pub hash: [u8; 20],
    pub credits: u64,
}

/// Transfer `amount` credits from `from_identity_id` to
/// `to_identity_id` using the supplied `signer_handle` for the
/// identity-state-transition signature.
///
/// Wraps
/// [`IdentityWallet::transfer_credits_with_external_signer`](platform_wallet::IdentityWallet::transfer_credits_with_external_signer).
/// On success the sender's local balance on `ManagedIdentity` is
/// updated and a snapshot changeset is emitted via the persister so
/// the Swift `PersistentIdentity` row refreshes through the
/// `on_persist_identities_fn` callback.
///
/// # Safety
/// - `wallet_handle` must come from the platform-wallet handle registry.
/// - `from_identity_id` / `to_identity_id` must each point at a 32-byte
///   buffer for the duration of the call.
/// - `signer_handle` must be a valid, non-destroyed handle produced by
///   `dash_sdk_signer_create_with_ctx` (typically `KeychainSigner.handle`).
///   Caller retains ownership; this function does NOT destroy it.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_transfer_credits_with_signer(
    wallet_handle: Handle,
    from_identity_id: *const u8,
    to_identity_id: *const u8,
    amount: u64,
    signer_handle: *mut SignerHandle,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);

    let from_id = unwrap_result_or_return!(read_identifier(from_identity_id));
    let to_id = unwrap_result_or_return!(read_identifier(to_identity_id));

    // Round-trip the signer pointer through `usize` so the spawned
    // future has a `Send + 'static` capture (raw pointers are `!Send`,
    // but `usize` is). The `VTableSigner`'s `Inner::Callback { ctx,
    // vtable }` is `Send + Sync` (see the unsafe impls in
    // `rs-sdk-ffi/src/signer.rs`).
    let signer_addr = signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity_wallet = wallet.identity().clone();
        block_on_worker(async move {
            let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
            identity_wallet
                .transfer_credits_with_external_signer(&from_id, &to_id, amount, signer, None)
                .await
        })
    });
    let result = unwrap_option_or_return!(option);
    unwrap_result_or_return!(result);
    PlatformWalletFFIResult::ok()
}

/// Transfer credits from `from_identity_id` to a set of
/// [`PlatformAddressCreditOutputFFI`] recipients using the supplied
/// `signer_handle`.
///
/// Wraps the composite
/// [`PlatformWallet::transfer_credits_to_addresses_with_external_signer`](platform_wallet::PlatformWallet::transfer_credits_to_addresses_with_external_signer),
/// which also reconciles wallet-owned recipient addresses' platform
/// balances from the transfer proof.
///
/// `out_new_balance` (when non-null) receives the sender's remaining
/// balance after the transfer.
///
/// ## Protocol version 16
///
/// `outputs` name P2PKH or P2SH addresses only (a 20-byte hash), and from
/// protocol version 16 neither may be credited, so this entry point then
/// pays to no accepted address. Use
/// [`platform_wallet_transfer_credits_to_addresses_with_signer_typed`],
/// whose recipients carry an address of any type.
///
/// # Safety
/// Same null/lifetime rules as
/// [`platform_wallet_transfer_credits_with_signer`]. Additionally
/// `outputs` must point at a valid `[PlatformAddressCreditOutputFFI;
/// outputs_count]` array for the duration of the call (caller retains
/// ownership of the underlying buffers).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_transfer_credits_to_addresses_with_signer(
    wallet_handle: Handle,
    from_identity_id: *const u8,
    outputs: *const PlatformAddressCreditOutputFFI,
    outputs_count: usize,
    signer_handle: *mut SignerHandle,
    out_new_balance: *mut u64,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);
    check_ptr!(outputs);
    if outputs_count == 0 {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "`outputs_count` is zero",
        );
    }

    let from_id = unwrap_result_or_return!(read_identifier(from_identity_id));

    let entries = slice::from_raw_parts(outputs, outputs_count);
    let mut output_map: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
    for entry in entries {
        let address = match entry.address_type {
            0 => PlatformAddress::P2pkh(entry.hash),
            1 => PlatformAddress::P2sh(entry.hash),
            _ => {
                return PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorInvalidParameter,
                    "invalid address_type (expected 0 or 1)",
                );
            }
        };
        output_map.insert(address, entry.credits);
    }

    transfer_credits_to_addresses(
        wallet_handle,
        from_id,
        output_map,
        signer_handle,
        out_new_balance,
    )
}

/// Transfer credits from `from_identity_id` to recipients of any address
/// type, using the supplied `signer_handle`.
///
/// Identical to
/// [`platform_wallet_transfer_credits_to_addresses_with_signer`] except for
/// `outputs`: each names its recipient as a
/// [`PlatformAddressDestinationFFI`](crate::platform_address_types::PlatformAddressDestinationFFI)
/// (the address's storage bytes, 21 or 33 bytes), so a P2PQKH or P2PQSH address can be paid. Rust decodes every
/// recipient and refuses a malformed one, or one named twice, with
/// `ErrorInvalidParameter` before anything is signed. Whether an address of
/// the decoded type may be credited is the protocol's decision: from
/// protocol version 16 a P2PKH or P2SH recipient is refused with consensus
/// error 10830.
///
/// # Safety
/// Same null/lifetime rules as
/// [`platform_wallet_transfer_credits_with_signer`]. Additionally
/// `outputs` must point at `outputs_count` valid
/// [`PlatformAddressDestinationCreditFFI`] values, each destination's bytes
/// readable for its length for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_transfer_credits_to_addresses_with_signer_typed(
    wallet_handle: Handle,
    from_identity_id: *const u8,
    outputs: *const PlatformAddressDestinationCreditFFI,
    outputs_count: usize,
    signer_handle: *mut SignerHandle,
    out_new_balance: *mut u64,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);
    check_ptr!(outputs);
    if outputs_count == 0 {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "`outputs_count` is zero",
        );
    }

    let from_id = unwrap_result_or_return!(read_identifier(from_identity_id));
    let output_map = unwrap_result_or_return!(parse_destination_credits(outputs, outputs_count));

    transfer_credits_to_addresses(
        wallet_handle,
        from_id,
        output_map,
        signer_handle,
        out_new_balance,
    )
}

/// Body of the transfer-to-addresses exports, from the decoded recipients
/// on.
///
/// # Safety
/// `signer_handle` and `out_new_balance` as on
/// [`platform_wallet_transfer_credits_to_addresses_with_signer`].
unsafe fn transfer_credits_to_addresses(
    wallet_handle: Handle,
    from_id: Identifier,
    output_map: BTreeMap<PlatformAddress, Credits>,
    signer_handle: *mut SignerHandle,
    out_new_balance: *mut u64,
) -> PlatformWalletFFIResult {
    let signer_addr = signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let wallet = wallet.clone();
        block_on_worker(async move {
            let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
            // The composite transfers the credits AND reconciles any
            // wallet-owned recipient addresses' platform balances from
            // the proof (third-party recipients are skipped).
            wallet
                .transfer_credits_to_addresses_with_external_signer(
                    &from_id, output_map, signer, None,
                )
                .await
        })
    });
    let result = unwrap_option_or_return!(option);
    let new_balance = unwrap_result_or_return!(result);
    if !out_new_balance.is_null() {
        *out_new_balance = new_balance;
    }
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform_address_types::PlatformAddressDestinationFFI;
    use std::ffi::CStr;

    fn output(bytes: &[u8]) -> PlatformAddressDestinationCreditFFI {
        PlatformAddressDestinationCreditFFI {
            destination: PlatformAddressDestinationFFI {
                bytes: bytes.as_ptr(),
                len: bytes.len(),
            },
            credits: 1_000,
        }
    }

    fn transfer(outputs: &[PlatformAddressDestinationCreditFFI]) -> PlatformWalletFFIResult {
        let from = [7u8; 32];
        let signer = crate::test_fixtures::refusing_signer();
        let mut new_balance = 0u64;
        let result = unsafe {
            platform_wallet_transfer_credits_to_addresses_with_signer_typed(
                // No wallet is registered under this handle.
                Handle::MAX,
                from.as_ptr(),
                outputs.as_ptr(),
                outputs.len(),
                signer,
                &mut new_balance,
            )
        };
        unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer) };
        result
    }

    fn message(result: &PlatformWalletFFIResult) -> String {
        unsafe { CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned()
    }

    /// Recipients of both storage lengths pass the typed export's
    /// marshalling and the call goes on to the wallet lookup (an unknown
    /// handle here, so `NotFound`). A malformed recipient, or one named
    /// twice, is refused at the boundary with `ErrorInvalidParameter`.
    #[test]
    fn should_decode_typed_recipients_and_refuse_malformed_or_repeated_ones() {
        let p2pqkh = PlatformAddress::P2pqkh([0x22; 32]).to_bytes();
        let p2pkh = PlatformAddress::P2pkh([0x11; 20]).to_bytes();
        let result = transfer(&[output(&p2pqkh), output(&p2pkh)]);
        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);

        let result = transfer(&[output(&p2pkh), output(&p2pqkh[..32])]);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert!(
            message(&result).starts_with("output 1: invalid platform address"),
            "{}",
            message(&result)
        );

        let result = transfer(&[output(&p2pqkh), output(&p2pqkh)]);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert_eq!(message(&result), "Duplicate output address");
    }
}
