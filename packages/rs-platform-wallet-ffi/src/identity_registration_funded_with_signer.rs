//! Asset-lock-funded identity registration driven by an external
//! `SignerHandle` (for the per-identity-key signatures) and a
//! `MnemonicResolverHandle` (for the Core-side asset-lock signature).
//!
//! Two signer surfaces are deliberately distinct:
//!
//! - `signer_handle` (a `*mut rs_sdk_ffi::SignerHandle`) is the
//!   Platform-side per-identity-key signer. It produces the `BLS` or
//!   `ECDSA` signatures over the IdentityCreate transition's
//!   per-public-key witnesses.
//! - `core_signer_handle` (a `*mut MnemonicResolverHandle`) is the
//!   Core-side ECDSA signer used for the asset-lock's outer
//!   state-transition signature. It reuses the existing
//!   Keychain-resolver vtable so the credit-output private key never
//!   crosses the FFI boundary as raw bytes — see
//!   [`rs_sdk_ffi::MnemonicResolverCoreSigner`].

use std::slice;
use std::time::Duration;

use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::SecurityLevel;
use dpp::prelude::Identifier;
use platform_wallet::{AssetLockFunding, CreationKeyPolicy};
use rs_sdk_ffi::{SignerHandle, VTableSigner};

use crate::check_ptr;
use crate::core_wallet_types::OutPointFFI;
use crate::error::*;
use crate::handle::*;
use crate::identity_registration_with_signer::{decode_identity_pubkeys, IdentityPubkeyFFI};
use crate::runtime::block_on_worker;
use crate::{unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::MnemonicResolverCoreSigner;
use rs_sdk_ffi::MnemonicResolverHandle;

fn existing_asset_lock_funding(
    out_point: dashcore::OutPoint,
    consume_invitation_voucher: bool,
) -> AssetLockFunding {
    AssetLockFunding::FromExistingAssetLock {
        out_point,
        consume_invitation_voucher,
    }
}

/// Register a new asset-lock-funded identity using an external signer.
///
/// `account_index` addresses the *standard* families: the asset-lock
/// funding POOLS the BIP44 and BIP32 accounts at that index together
/// with every DashPay receiving account (change returns to BIP44).
/// The index does not restrict which DashPay receiving accounts
/// contribute, so the UI must not present it as an account-scoped
/// funding or privacy choice. CoinJoin funding remains drain-only and
/// is not reachable here.
///
/// On success writes the new identity id to `*out_identity_id` and a handle into
/// `MANAGED_IDENTITY_STORAGE` to `*out_identity_handle` (release via
/// [`crate::managed_identity_destroy`]).
///
/// # Safety
/// - `signer_handle` must be a valid, non-destroyed `*mut SignerHandle`
///   produced by `dash_sdk_signer_create_with_ctx`. The caller retains
///   ownership.
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle` produced by
///   [`crate::dash_sdk_mnemonic_resolver_create`]. The caller retains
///   ownership.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_register_identity_with_funding_signer(
    wallet_handle: Handle,
    amount_duffs: u64,
    account_index: u32,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    signer_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    // A panic must not unwind across this `extern "C"` frame: it can strike after the
    // asset lock reached the wire, so it becomes the ambiguous funding result.
    catch_funding_panic("funded identity registration", || {
        platform_wallet_register_identity_with_funding_signer_inner(
            wallet_handle,
            AssetLockFunding::FromWalletBalance {
                amount_duffs,
                account_index,
            },
            identity_index,
            identity_pubkeys,
            identity_pubkeys_count,
            signer_handle,
            core_signer_handle,
            out_identity_id,
            out_identity_handle,
            CreationKeyPolicy::default(),
        )
    })
}

/// Default expiry margin in seconds for new identity keys.
pub const PLATFORM_WALLET_DEFAULT_CREATION_KEY_EXPIRY_MARGIN_SECS: u64 = 900;
const _: () = assert!(
    PLATFORM_WALLET_DEFAULT_CREATION_KEY_EXPIRY_MARGIN_SECS
        == CreationKeyPolicy::DEFAULT_EXPIRY_MARGIN_SECS
);

/// Caller-supplied policy for validating new identity keys.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CreationKeyPolicyFFI {
    /// DPP security-level bytes. May be null when the count is zero.
    pub allow_missing_levels: *const u8,
    /// Number of level bytes, at most four. Only CRITICAL (1) and HIGH (2) may be omitted.
    pub allow_missing_levels_count: usize,
    /// Expiry margin in seconds. Use `PLATFORM_WALLET_DEFAULT_CREATION_KEY_EXPIRY_MARGIN_SECS`
    /// for the wallet default or 0 to accept any key still unexpired at pre-flight.
    pub expiry_margin_secs: u64,
}

/// Register caller-built keys with asset-lock funding. A non-null `out_point`
/// resumes a tracked lock, ignores `amount_duffs` and `account_index`, and refuses
/// invitation vouchers. With a null `out_point`, `account_index` pools wallet accounts
/// as in [`platform_wallet_register_identity_with_funding_signer`].
///
/// An empty list in `policy` requires all three AUTHENTICATION levels
/// (MASTER, CRITICAL and HIGH).
///
/// On success writes the new identity id to `*out_identity_id` and a handle into
/// `MANAGED_IDENTITY_STORAGE` to `*out_identity_handle` (release via
/// [`crate::managed_identity_destroy`]).
///
/// # Safety
/// See [`platform_wallet_register_identity_with_funding_signer`]. A non-null `out_point`
/// must be readable. `policy` must point to a readable policy and its level array
/// must be readable for `allow_missing_levels_count` bytes when the count is nonzero.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_register_identity_with_custom_keys_signer(
    wallet_handle: Handle,
    amount_duffs: u64,
    account_index: u32,
    out_point: *const OutPointFFI,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    policy: *const CreationKeyPolicyFFI,
    signer_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    catch_funding_panic("custom-key funded identity registration", || {
        check_ptr!(policy);
        let CreationKeyPolicyFFI {
            allow_missing_levels,
            allow_missing_levels_count,
            expiry_margin_secs,
        } = *policy;
        if allow_missing_levels_count > SecurityLevel::full_range().len() {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                "allow_missing_levels_count exceeds the number of security levels",
            );
        }
        let bytes = if allow_missing_levels_count == 0 {
            &[]
        } else {
            check_ptr!(allow_missing_levels);
            slice::from_raw_parts(allow_missing_levels, allow_missing_levels_count)
        };
        let levels = unwrap_result_or_return!(bytes
            .iter()
            .map(|&level| SecurityLevel::try_from(level))
            .collect::<Result<_, _>>()
            .map_err(|error| PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                format!("allow_missing_levels: {error}"),
            )));
        let funding = match out_point.as_ref() {
            Some(out_point) => existing_asset_lock_funding(out_point.into(), false),
            None => AssetLockFunding::FromWalletBalance {
                amount_duffs,
                account_index,
            },
        };
        platform_wallet_register_identity_with_funding_signer_inner(
            wallet_handle,
            funding,
            identity_index,
            identity_pubkeys,
            identity_pubkeys_count,
            signer_handle,
            core_signer_handle,
            out_identity_id,
            out_identity_handle,
            CreationKeyPolicy {
                allow_missing_levels: levels,
                expiry_margin: Duration::from_secs(expiry_margin_secs),
            },
        )
    })
}

/// Body of [`platform_wallet_register_identity_with_funding_signer`].
///
/// An ordinary Rust function, so a panic unwinds into [`catch_funding_panic`] instead of
/// across the C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
#[allow(clippy::too_many_arguments)]
unsafe fn platform_wallet_register_identity_with_funding_signer_inner(
    wallet_handle: Handle,
    funding: AssetLockFunding,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    signer_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
    policy: CreationKeyPolicy,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);
    check_ptr!(core_signer_handle);
    check_ptr!(identity_pubkeys);
    check_ptr!(out_identity_id);
    check_ptr!(out_identity_handle);
    if identity_pubkeys_count == 0 {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "identity_pubkeys_count must be >= 1",
        );
    }

    let keys_map = match decode_identity_pubkeys(identity_pubkeys, identity_pubkeys_count) {
        Ok(m) => m,
        Err(e) => return e,
    };
    // Round-trip both handles through `usize` so the spawned future's
    // capture is `Send + 'static` — same pattern used by the existing
    // address-signer FFI (raw pointers are `!Send`, `usize` isn't).
    let signer_addr = signer_handle as usize;
    let core_signer_addr = core_signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity_wallet = wallet.identity().clone();
        let wallet_id = wallet.wallet_id();
        // Capture the network the asset-lock signer should derive
        // under. Pulled from the wallet itself rather than threaded
        // as an extra FFI parameter — it would be ambiguous if the
        // two disagreed.
        let network = wallet.sdk().network;
        block_on_worker(async move {
            // SAFETY: see the fn-level safety doc — both handles are
            // pinned alive for the duration of this FFI call.
            let identity_signer: &VTableSigner = unsafe { &*(signer_addr as *const VTableSigner) };
            let asset_lock_signer = unsafe {
                MnemonicResolverCoreSigner::new(
                    core_signer_addr as *mut MnemonicResolverHandle,
                    wallet_id,
                    network,
                )
            };
            identity_wallet
                .register_identity_with_funding_and_custom_keys(
                    funding,
                    identity_index,
                    keys_map,
                    policy,
                    identity_signer,
                    &asset_lock_signer,
                    None,
                )
                .await
        })
    });
    let result = unwrap_option_or_return!(option);
    let identity = unwrap_result_or_return!(result);
    let id_bytes: [u8; 32] = identity.id().to_buffer();
    *out_identity_id = id_bytes;
    let managed = platform_wallet::ManagedIdentity::new(identity, identity_index);
    let handle = MANAGED_IDENTITY_STORAGE.insert(managed);
    *out_identity_handle = handle;
    PlatformWalletFFIResult::ok()
}

/// Resume identity registration from an already-tracked asset lock.
///
/// Sister to [`platform_wallet_register_identity_with_funding_signer`]:
/// instead of building a fresh asset-lock transaction from wallet
/// balance, this entry point picks up an existing tracked lock by
/// outpoint and drives it through whatever stages remain (broadcast,
/// IS/CL wait, Platform submission). Use case is crash recovery — a
/// prior registration attempt left the lock in storage at
/// `InstantSendLocked` / `ChainLocked` but the IdentityCreate transition
/// never completed (app killed, network error, dismissed flow), and the
/// user now wants to consume the lock from the
/// "Fund from unused Asset Lock" picker in `CreateIdentityView`.
///
/// The Rust side dispatches via [`AssetLockFunding::FromExistingAssetLock`]
/// inside the same `register_identity_with_funding` helper used by the
/// wallet-balance path — the resume logic and IS→CL fallback live
/// there, not here. This FFI is a thin marshaler.
///
/// `consume_invitation_voucher` is the explicit authorization to consume an
/// `IdentityInvitation`-typed lock (a DashPay bearer voucher whose key is
/// shared in the invitation link). Pass `false` for every generic resume
/// surface — the resolver then refuses invitation locks, so a shared voucher
/// can never be silently consumed into an unrelated local identity. Only the
/// invitation reclaim flow passes `true`.
///
/// On success writes the new identity id to `*out_identity_id` and a handle into
/// `MANAGED_IDENTITY_STORAGE` to `*out_identity_handle` (release via
/// [`crate::managed_identity_destroy`]).
///
/// # Safety
/// - `out_point` must be a valid, non-null pointer to an
///   `OutPointFFI` (32-byte raw txid + u32 vout). The caller retains
///   ownership; the FFI does not free it.
/// - `signer_handle` must be a valid, non-destroyed `*mut SignerHandle`
///   produced by `dash_sdk_signer_create_with_ctx`. The caller retains
///   ownership.
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle` produced by
///   [`crate::dash_sdk_mnemonic_resolver_create`]. The caller retains
///   ownership.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_resume_identity_with_existing_asset_lock_signer(
    wallet_handle: Handle,
    out_point: *const OutPointFFI,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    signer_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    consume_invitation_voucher: bool,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    // A panic must not unwind across this `extern "C"` frame: it can strike after the
    // asset lock reached the wire, so it becomes the ambiguous funding result.
    catch_funding_panic("resumed identity registration", || {
        platform_wallet_resume_identity_with_existing_asset_lock_signer_inner(
            wallet_handle,
            out_point,
            identity_index,
            identity_pubkeys,
            identity_pubkeys_count,
            signer_handle,
            core_signer_handle,
            consume_invitation_voucher,
            out_identity_id,
            out_identity_handle,
        )
    })
}

/// Body of [`platform_wallet_resume_identity_with_existing_asset_lock_signer`].
///
/// An ordinary Rust function, so a panic unwinds into [`catch_funding_panic`] instead of
/// across the C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
#[allow(clippy::too_many_arguments)]
unsafe fn platform_wallet_resume_identity_with_existing_asset_lock_signer_inner(
    wallet_handle: Handle,
    out_point: *const OutPointFFI,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    signer_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    consume_invitation_voucher: bool,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    check_ptr!(out_point);
    check_ptr!(signer_handle);
    check_ptr!(core_signer_handle);
    check_ptr!(identity_pubkeys);
    check_ptr!(out_identity_id);
    check_ptr!(out_identity_handle);
    if identity_pubkeys_count == 0 {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "identity_pubkeys_count must be >= 1",
        );
    }

    // `OutPointFFI::txid` is `[u8; 32]` so the conversion is
    // infallible — `from_byte_array` consumes the array directly,
    // unlike `from_slice` which would defensively return a `Result`
    // for length checking we don't need here. Matches the
    // convention already used across `rs-drive-abci` /
    // `rs-platform-wallet-ffi/src/persistence.rs`.
    let out_point_ffi = *out_point;
    let resume_outpoint = dashcore::OutPoint {
        txid: dashcore::Txid::from_byte_array(out_point_ffi.txid),
        vout: out_point_ffi.vout,
    };

    let keys_map = match decode_identity_pubkeys(identity_pubkeys, identity_pubkeys_count) {
        Ok(m) => m,
        Err(e) => return e,
    };
    // The creation pre-flight runs before either signer is touched.
    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity_wallet = wallet.identity().clone();
        block_on_worker(async move { identity_wallet.identity_creation_keys(keys_map).await })
    });
    let result = unwrap_option_or_return!(option);
    let keys = unwrap_result_or_return!(result);

    let signer_addr = signer_handle as usize;
    let core_signer_addr = core_signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity_wallet = wallet.identity().clone();
        let wallet_id = wallet.wallet_id();
        let network = wallet.sdk().network;
        block_on_worker(async move {
            // SAFETY: see the fn-level safety doc — both handles are
            // pinned alive for the duration of this FFI call.
            let identity_signer: &VTableSigner = unsafe { &*(signer_addr as *const VTableSigner) };
            let asset_lock_signer = unsafe {
                MnemonicResolverCoreSigner::new(
                    core_signer_addr as *mut MnemonicResolverHandle,
                    wallet_id,
                    network,
                )
            };
            identity_wallet
                .register_identity_with_funding(
                    existing_asset_lock_funding(resume_outpoint, consume_invitation_voucher),
                    identity_index,
                    keys,
                    identity_signer,
                    &asset_lock_signer,
                    None,
                )
                .await
        })
    });
    let result = unwrap_option_or_return!(option);
    let identity = unwrap_result_or_return!(result);
    let id_bytes: [u8; 32] = identity.id().to_buffer();
    *out_identity_id = id_bytes;
    let managed = platform_wallet::ManagedIdentity::new(identity, identity_index);
    let handle = MANAGED_IDENTITY_STORAGE.insert(managed);
    *out_identity_handle = handle;
    PlatformWalletFFIResult::ok()
}

/// Top up an EXISTING identity from an already-tracked Core asset lock.
///
/// The crash-recovery counterpart to
/// [`crate::platform_wallet_top_up_identity_with_funding_signer`] (which
/// builds a *new* lock from wallet balance): this consumes a lock that
/// already confirmed on Core but whose `IdentityTopUp` never reached
/// Platform (app killed / network drop between broadcast and submit),
/// completing the top-up against `identity_id` from the stored outpoint.
/// Sister to
/// [`platform_wallet_resume_identity_with_existing_asset_lock_signer`],
/// which resumes the lock as a NEW-identity registration instead. Also the
/// DashPay invitation "reclaim into an existing identity" path (see
/// `consume_invitation_voucher` below).
///
/// The `FromExistingAssetLock` resume + IS→CL fallback logic lives in
/// `top_up_identity_with_funding`; this FFI is a thin marshaler. No
/// per-identity-key signer is needed (a top-up creates no keys); only the
/// Core-side asset-lock signature, produced by the wallet's own resolver.
///
/// `consume_invitation_voucher` is the explicit authorization to consume an
/// `IdentityInvitation`-typed lock (a DashPay bearer voucher whose key is
/// shared in the invitation link) — the invitation reclaim flow passes
/// `true`; every generic top-up/crash-recovery surface must pass `false`
/// and is refused invitation locks by the funding resolver.
///
/// # Safety
/// - `out_point` must be a valid, non-null `*const OutPointFFI`; the caller
///   retains ownership.
/// - `identity_id` must point to 32 readable bytes.
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle`; the caller retains ownership.
/// - `out_new_balance` must be a valid `*mut u64`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_topup_identity_with_existing_asset_lock_signer(
    wallet_handle: Handle,
    out_point: *const OutPointFFI,
    identity_id: *const [u8; 32],
    core_signer_handle: *mut MnemonicResolverHandle,
    consume_invitation_voucher: bool,
    out_new_balance: *mut u64,
) -> PlatformWalletFFIResult {
    // A panic must not unwind across this `extern "C"` frame: it can strike after the
    // asset lock reached the wire, so it becomes the ambiguous funding result.
    catch_funding_panic("resumed identity top-up", || {
        platform_wallet_topup_identity_with_existing_asset_lock_signer_inner(
            wallet_handle,
            out_point,
            identity_id,
            core_signer_handle,
            consume_invitation_voucher,
            out_new_balance,
        )
    })
}

/// Body of [`platform_wallet_topup_identity_with_existing_asset_lock_signer`].
///
/// An ordinary Rust function, so a panic unwinds into [`catch_funding_panic`] instead of
/// across the C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
unsafe fn platform_wallet_topup_identity_with_existing_asset_lock_signer_inner(
    wallet_handle: Handle,
    out_point: *const OutPointFFI,
    identity_id: *const [u8; 32],
    core_signer_handle: *mut MnemonicResolverHandle,
    consume_invitation_voucher: bool,
    out_new_balance: *mut u64,
) -> PlatformWalletFFIResult {
    check_ptr!(out_point);
    check_ptr!(identity_id);
    check_ptr!(core_signer_handle);
    check_ptr!(out_new_balance);
    // FFI-safe sentinel before any fallible work.
    *out_new_balance = 0;

    let out_point_ffi = *out_point;
    let reclaim_outpoint = dashcore::OutPoint {
        txid: dashcore::Txid::from_byte_array(out_point_ffi.txid),
        vout: out_point_ffi.vout,
    };
    let identity_id = Identifier::from(*identity_id);

    let core_signer_addr = core_signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity_wallet = wallet.identity().clone();
        let wallet_id = wallet.wallet_id();
        let network = wallet.sdk().network;
        block_on_worker(async move {
            // SAFETY: see the fn-level safety doc — the handle is pinned alive
            // for the duration of this FFI call.
            let asset_lock_signer = unsafe {
                MnemonicResolverCoreSigner::new(
                    core_signer_addr as *mut MnemonicResolverHandle,
                    wallet_id,
                    network,
                )
            };
            identity_wallet
                .top_up_identity_with_funding(
                    &identity_id,
                    existing_asset_lock_funding(reclaim_outpoint, consume_invitation_voucher),
                    &asset_lock_signer,
                    None,
                )
                .await
        })
    });
    let result = unwrap_option_or_return!(option);
    let new_balance = unwrap_result_or_return!(result);
    *out_new_balance = new_balance;
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod topup_existing_lock_guard_tests {
    use super::*;
    use crate::error::PlatformWalletFFIResultCode;

    /// Non-null but never-dereferenced core-signer pointer: the null guards
    /// under test return before the handle is used.
    fn dangling_core_signer() -> *mut MnemonicResolverHandle {
        std::ptr::NonNull::<MnemonicResolverHandle>::dangling().as_ptr()
    }

    fn zero_out_point() -> OutPointFFI {
        OutPointFFI {
            txid: [0u8; 32],
            vout: 0,
        }
    }

    #[test]
    fn rejects_null_out_point() {
        let id = [0u8; 32];
        let mut balance = 0u64;
        let res = unsafe {
            platform_wallet_topup_identity_with_existing_asset_lock_signer(
                0,
                std::ptr::null(),
                &id,
                dangling_core_signer(),
                false,
                &mut balance,
            )
        };
        assert_eq!(res.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }

    #[test]
    fn rejects_null_identity_id() {
        let op = zero_out_point();
        let mut balance = 0u64;
        let res = unsafe {
            platform_wallet_topup_identity_with_existing_asset_lock_signer(
                0,
                &op,
                std::ptr::null(),
                dangling_core_signer(),
                false,
                &mut balance,
            )
        };
        assert_eq!(res.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }

    #[test]
    fn rejects_null_core_signer() {
        let op = zero_out_point();
        let id = [0u8; 32];
        let mut balance = 0u64;
        let res = unsafe {
            platform_wallet_topup_identity_with_existing_asset_lock_signer(
                0,
                &op,
                &id,
                std::ptr::null_mut(),
                false,
                &mut balance,
            )
        };
        assert_eq!(res.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }

    #[test]
    fn rejects_null_out_balance() {
        let op = zero_out_point();
        let id = [0u8; 32];
        let res = unsafe {
            platform_wallet_topup_identity_with_existing_asset_lock_signer(
                0,
                &op,
                &id,
                dangling_core_signer(),
                false,
                std::ptr::null_mut(),
            )
        };
        assert_eq!(res.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }

    #[test]
    fn topup_reclaim_forwards_explicit_invitation_authority() {
        let out_point = dashcore::OutPoint::null();
        assert!(matches!(
            existing_asset_lock_funding(out_point, true),
            AssetLockFunding::FromExistingAssetLock {
                out_point: actual,
                consume_invitation_voucher: true,
            } if actual == out_point
        ));
    }
}

#[cfg(test)]
mod creation_keys_wiring_tests {
    use super::*;
    use std::ffi::CStr;
    use std::ptr::{self, NonNull};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use dpp::ProtocolError;
    use platform_wallet::{
        IdentityCreationKeyLayout, IdentityCreationKeysError, PlatformWalletError,
    };

    use crate::error::{platform_wallet_ffi_result_free, PlatformWalletFFIResultCode};
    use crate::test_fixtures::{
        assert_refused_for_two_master_keys, live_wallet_handle, rows_with_two_master_keys,
    };

    const PUBKEY: [u8; 33] = [0x02; 33];

    /// One FFI row per slot of the `NewIdentity` layout except `skip_key_id`.
    fn rows_without(skip_key_id: u32) -> Vec<IdentityPubkeyFFI> {
        IdentityCreationKeyLayout::NewIdentity
            .slots()
            .iter()
            .filter(|slot| slot.key_id != skip_key_id)
            .map(|slot| IdentityPubkeyFFI {
                key_id: slot.key_id,
                key_type: slot.key_type as u8,
                purpose: slot.purpose as u8,
                security_level: slot.security_level as u8,
                pubkey_bytes: PUBKEY.as_ptr(),
                pubkey_len: PUBKEY.len(),
                read_only: false,
                contract_bounds_kind: 0,
                contract_bounds_id: ptr::null(),
                contract_bounds_document_type: ptr::null(),
                has_total_budget: false,
                total_budget: 0,
                has_expires_at: false,
                expires_at: 0,
            })
            .collect()
    }

    /// Non-null signer handles that are never dereferenced: the creation
    /// pre-flight fails before either signer is touched.
    fn dangling_signers() -> (*mut SignerHandle, *mut MnemonicResolverHandle) {
        (
            NonNull::<SignerHandle>::dangling().as_ptr(),
            NonNull::<MnemonicResolverHandle>::dangling().as_ptr(),
        )
    }

    /// The result's code and message, freeing the result.
    fn take(mut result: PlatformWalletFFIResult) -> (PlatformWalletFFIResultCode, String) {
        let message = if result.message.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(result.message) }
                .to_string_lossy()
                .into_owned()
        };
        let code = result.code;
        unsafe { platform_wallet_ffi_result_free(&mut result) };
        (code, message)
    }

    #[test]
    fn should_refuse_a_wallet_funded_registration_without_a_high_key_before_signing() {
        let (_manager, wallet) = live_wallet_handle();
        let rows = rows_without(2);
        let resolver_calls = AtomicUsize::new(0);
        let signers = test_signers(&resolver_calls);
        let (signer, core_signer) = (signers.identity, signers.core);
        let mut out_id = [0u8; 32];
        let mut out_handle: Handle = 0;
        let (code, message) = take(unsafe {
            platform_wallet_register_identity_with_funding_signer(
                wallet,
                10_000_000,
                0,
                0,
                rows.as_ptr(),
                rows.len(),
                signer,
                core_signer,
                &mut out_id,
                &mut out_handle,
            )
        });
        assert_eq!(code, PlatformWalletFFIResultCode::ErrorInvalidParameter);
        assert!(message.contains("HIGH"), "unexpected message: {message}");
        assert_eq!(resolver_calls.load(Ordering::Relaxed), 0);
    }

    struct TestSigners<'a> {
        identity: *mut SignerHandle,
        core: *mut MnemonicResolverHandle,
        _resolver_calls: &'a AtomicUsize,
    }

    impl Drop for TestSigners<'_> {
        fn drop(&mut self) {
            use rs_sdk_ffi::{dash_sdk_mnemonic_resolver_destroy, dash_sdk_signer_destroy};
            unsafe {
                dash_sdk_mnemonic_resolver_destroy(self.core);
                dash_sdk_signer_destroy(self.identity);
            }
        }
    }

    fn test_signers(resolver_calls: &AtomicUsize) -> TestSigners<'_> {
        use rs_sdk_ffi::{
            dash_sdk_mnemonic_resolver_create, dash_sdk_signer_create_from_private_key, FFINetwork,
        };
        use std::ffi::{c_char, c_void};

        unsafe extern "C" fn resolve(
            ctx: *const c_void,
            _wallet_id: *const u8,
            _out: *mut c_char,
            _capacity: usize,
            _len: *mut usize,
        ) -> i32 {
            (*ctx.cast::<AtomicUsize>()).fetch_add(1, Ordering::Relaxed);
            -1
        }
        unsafe extern "C" fn destroy(_ctx: *mut c_void) {}

        let signer = unsafe {
            dash_sdk_signer_create_from_private_key([7u8; 32].as_ptr(), 32, FFINetwork::Testnet)
        };
        assert!(signer.error.is_null());
        let signer = signer.data.cast::<SignerHandle>();
        let core_signer = unsafe {
            dash_sdk_mnemonic_resolver_create(
                ptr::from_ref(resolver_calls).cast_mut().cast(),
                resolve,
                destroy,
            )
        };
        TestSigners {
            identity: signer,
            core: core_signer,
            _resolver_calls: resolver_calls,
        }
    }

    #[test]
    fn should_marshal_the_creation_key_policy_before_building_an_asset_lock() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let (_manager, wallet) = live_wallet_handle();
        let other_key = [0x03; 33];
        let mut rows = rows_without(2);
        rows.retain(|row| row.key_id != 3);
        rows[1].pubkey_bytes = other_key.as_ptr();
        rows[1].has_expires_at = true;
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        rows[1].expires_at = now_ms + 5 * 60_000;

        let resolver_calls = AtomicUsize::new(0);
        let signers = test_signers(&resolver_calls);
        let (signer, core_signer) = (signers.identity, signers.core);
        let invoke = |out_point: *const OutPointFFI, policy: *const CreationKeyPolicyFFI| {
            let mut out_id = [0xAA; 32];
            let mut out_handle: Handle = 0;
            let result = take(unsafe {
                platform_wallet_register_identity_with_custom_keys_signer(
                    wallet,
                    1,
                    0,
                    out_point,
                    0,
                    rows.as_ptr(),
                    rows.len(),
                    policy,
                    signer,
                    core_signer,
                    &mut out_id,
                    &mut out_handle,
                )
            });
            assert_eq!(out_id, [0xAA; 32]);
            assert_eq!(out_handle, 0);
            result
        };

        let high = [SecurityLevel::HIGH as u8];
        let policy = |levels, count, margin_secs| CreationKeyPolicyFFI {
            allow_missing_levels: levels,
            allow_missing_levels_count: count,
            expiry_margin_secs: margin_secs,
        };
        let allow_high = invoke(ptr::null(), &policy(high.as_ptr(), high.len(), 0));
        let expiry_margin = invoke(ptr::null(), &policy(high.as_ptr(), high.len(), 600));
        let allow_none = invoke(ptr::null(), &policy(ptr::null(), 0, 0));
        let null_policy = invoke(ptr::null(), ptr::null());
        let null_levels = invoke(ptr::null(), &policy(ptr::null(), 1, 0));
        let invalid = invoke(ptr::null(), &policy([u8::MAX].as_ptr(), 1, 0));
        let oversized = invoke(ptr::null(), &policy(high.as_ptr(), usize::MAX, 0));
        let master = invoke(
            ptr::null(),
            &policy([SecurityLevel::MASTER as u8].as_ptr(), 1, 0),
        );
        let out_point = OutPointFFI {
            txid: [7; 32],
            vout: 0,
        };
        let resume = invoke(&out_point, &policy(high.as_ptr(), high.len(), 0));
        assert_eq!(
            resume.0,
            PlatformWalletFFIResultCode::ErrorAssetLockNotTracked,
            "{resume:?}"
        );
        assert_eq!(
            allow_high.0,
            PlatformWalletFFIResultCode::ErrorAssetLockInsufficientFunds,
            "{allow_high:?}"
        );
        assert!(allow_high.1.contains("available 1 duffs"), "{allow_high:?}");
        assert_eq!(
            allow_none.0,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert!(allow_none.1.contains("HIGH"), "{allow_none:?}");
        assert_eq!(
            expiry_margin.0,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert!(
            expiry_margin
                .1
                .contains("expires within the required safety margin"),
            "{expiry_margin:?}"
        );
        assert_eq!(null_policy.0, PlatformWalletFFIResultCode::ErrorNullPointer);
        assert_eq!(null_levels.0, PlatformWalletFFIResultCode::ErrorNullPointer);
        assert_eq!(
            invalid.0,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert!(invalid.1.contains("allow_missing_levels"), "{invalid:?}");
        assert_eq!(
            oversized.0,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert!(
            oversized.1.contains("allow_missing_levels_count"),
            "{oversized:?}"
        );
        assert_eq!(master.0, PlatformWalletFFIResultCode::ErrorInvalidParameter);
        assert!(master.1.contains("MASTER"), "{master:?}");
        assert_eq!(resolver_calls.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn should_refuse_a_resume_without_a_critical_key_before_signing() {
        let (_manager, wallet) = live_wallet_handle();
        let rows = rows_without(1);
        let (signer, core_signer) = dangling_signers();
        let mut out_id = [0u8; 32];
        let mut out_handle: Handle = 0;
        let (code, message) = take(unsafe {
            platform_wallet_resume_identity_with_existing_asset_lock_signer(
                wallet,
                &OutPointFFI {
                    txid: [7; 32],
                    vout: 0,
                },
                0,
                rows.as_ptr(),
                rows.len(),
                signer,
                core_signer,
                false,
                &mut out_id,
                &mut out_handle,
            )
        });
        assert_eq!(code, PlatformWalletFFIResultCode::ErrorInvalidParameter);
        assert!(
            message.contains("CRITICAL"),
            "unexpected message: {message}"
        );
    }

    #[test]
    fn should_refuse_a_wallet_funded_registration_platform_would_refuse_before_any_funding() {
        let (_manager, wallet) = live_wallet_handle();
        let rows = rows_with_two_master_keys();
        let resolver_calls = AtomicUsize::new(0);
        let signers = test_signers(&resolver_calls);
        let (signer, core_signer) = (signers.identity, signers.core);
        let mut out_id = [0u8; 32];
        let mut out_handle: Handle = 0;
        assert_refused_for_two_master_keys(unsafe {
            platform_wallet_register_identity_with_funding_signer(
                wallet,
                10_000_000,
                0,
                0,
                rows.as_ptr(),
                rows.len(),
                signer,
                core_signer,
                &mut out_id,
                &mut out_handle,
            )
        });
        assert_eq!(resolver_calls.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn should_refuse_a_resume_platform_would_refuse_before_any_funding() {
        let (_manager, wallet) = live_wallet_handle();
        let rows = rows_with_two_master_keys();
        let (signer, core_signer) = dangling_signers();
        let mut out_id = [0u8; 32];
        let mut out_handle: Handle = 0;
        assert_refused_for_two_master_keys(unsafe {
            platform_wallet_resume_identity_with_existing_asset_lock_signer(
                wallet,
                &OutPointFFI {
                    txid: [7; 32],
                    vout: 0,
                },
                0,
                rows.as_ptr(),
                rows.len(),
                signer,
                core_signer,
                false,
                &mut out_id,
                &mut out_handle,
            )
        });
    }

    #[test]
    fn should_report_an_unknown_wallet_handle_before_the_key_set() {
        let rows = rows_with_two_master_keys();
        let resolver_calls = AtomicUsize::new(0);
        let signers = test_signers(&resolver_calls);
        let (signer, core_signer) = (signers.identity, signers.core);
        let mut out_id = [0u8; 32];
        let mut out_handle: Handle = 0;
        let (code, _) = take(unsafe {
            platform_wallet_register_identity_with_funding_signer(
                0,
                10_000_000,
                0,
                0,
                rows.as_ptr(),
                rows.len(),
                signer,
                core_signer,
                &mut out_id,
                &mut out_handle,
            )
        });
        assert_eq!(code, PlatformWalletFFIResultCode::NotFound);
    }

    #[test]
    fn should_not_blame_the_caller_when_the_structure_validation_cannot_run() {
        let result = PlatformWalletFFIResult::from(PlatformWalletError::from(
            IdentityCreationKeysError::ValidationUnavailable(Box::new(
                ProtocolError::UnknownVersionMismatch {
                    method: "validate_identity_public_keys_structure".to_string(),
                    known_versions: vec![0, 1],
                    received: 2,
                },
            )),
        ));
        let (code, _) = take(result);
        assert_eq!(code, PlatformWalletFFIResultCode::ErrorUnknown);
    }
}
