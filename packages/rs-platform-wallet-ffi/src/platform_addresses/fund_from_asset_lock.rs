//! Asset-lock-funded platform-address top-up driven by external signers.
//!
//! Two signer surfaces are deliberately distinct (mirrors the
//! identity-side `platform_wallet_register_identity_with_funding_signer`):
//!
//! - `signer_address_handle` (a `*mut rs_sdk_ffi::SignerHandle`) is
//!   the platform-address per-input-witness signer (ECDSA over each
//!   `AddressWitness`).
//! - `core_signer_handle` (a `*mut MnemonicResolverHandle`) is the
//!   Core-side ECDSA signer used for the asset-lock's outer
//!   state-transition signature, atomically deriving + signing +
//!   zeroising inside the Keychain-resolver trust boundary.
//!
//! Two entry points: one for fresh wallet-balance funding, one for
//! resuming a tracked asset lock by outpoint (crash-recovery shape).

use std::collections::BTreeMap;
use std::os::raw::c_void;

use dpp::address_funds::PlatformAddress;
use platform_wallet::panicked_payment_class;
use platform_wallet::wallet::asset_lock::AssetLockFunding;
use rs_sdk_ffi::{MnemonicResolverCoreSigner, MnemonicResolverHandle, SignerHandle, VTableSigner};

use crate::asset_lock::{observer_ref, AssetLockBuiltCallback, AssetLockBuiltFn};
use crate::check_ptr;
use crate::core_wallet_types::OutPointFFI;
use crate::error::*;
use crate::handle::*;
use crate::platform_address_types::*;
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::{unwrap_option_or_return, unwrap_result_or_return};

/// Fund platform addresses from a Core L1 asset lock, orchestrated
/// through the wallet's `AssetLockManager` (build → IS-or-CL → submit
/// → consume), with the asset-lock signature produced by an external
/// `MnemonicResolverHandle`.
///
/// `account_index` addresses the *standard* Core families: the asset
/// lock POOLS the BIP44 and BIP32 accounts at that index together with
/// every DashPay receiving account (change returns to BIP44); the index
/// does not restrict which DashPay receiving accounts contribute.
/// `platform_account_index` selects which platform-payment account the
/// recipient addresses belong to.
///
/// ## `fee_strategy` / `fee_strategy_count` are IGNORED
///
/// Retained for ABI compatibility only; pass `NULL` / `0`. The fee
/// strategy for this transition is derived inside `platform-wallet`
/// (`remainder_fee_strategy`) from the recipient map itself.
///
/// `ReduceOutput(i)` is positional and consensus resolves `i` against
/// the outputs `BTreeMap`'s LEXICOGRAPHIC key order
/// (`PlatformAddress`'s derived `Ord`: P2PKH before P2SH, then hash
/// bytes) — never the order entries appear in `addresses`. A caller
/// holding a flat array cannot compute that index without
/// reimplementing a consensus ordering rule, and every binding that
/// tried silently mis-targeted the fee whenever the remainder was not
/// also first lexicographically. So the index is no longer the
/// caller's to supply.
///
/// # Safety
/// - `signer_address_handle` must be a valid, non-destroyed
///   `*mut SignerHandle` produced by `dash_sdk_signer_create_with_ctx`.
///   The caller retains ownership.
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle` produced by
///   [`crate::dash_sdk_mnemonic_resolver_create`]. The caller retains
///   ownership.
/// - `on_asset_lock_built`, when non-null, must be a valid C function
///   pointer for the duration of the call; `on_asset_lock_built_context`
///   is passed to it opaquely and must remain valid for the duration of the
///   call (or be null). See [`AssetLockBuiltFn`] for its contract.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_fund_from_asset_lock_signer(
    handle: Handle,
    amount_duffs: u64,
    account_index: u32,
    platform_account_index: u32,
    addresses: *const FundingAddressEntryFFI,
    addresses_count: usize,
    _fee_strategy: *const FeeStrategyStepFFI,
    _fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    on_asset_lock_built: AssetLockBuiltFn,
    on_asset_lock_built_context: *mut c_void,
) -> PlatformWalletFFIResult {
    catch_funding_panic("platform-address funding", || unsafe {
        check_ptr!(out_changeset);
        // Sentinel first: address decoding, the wallet lookup, and the async
        // fund below are all fallible. See `PlatformAddressChangeSetFFI::empty`
        // for the double-free rationale.
        *out_changeset = PlatformAddressChangeSetFFI::empty();
        check_ptr!(addresses);
        check_ptr!(signer_address_handle);
        check_ptr!(core_signer_handle);

        // Blocking on the runtime may panic inside a Tokio context:
        // refused before anything is built.
        if let Err(result) = ensure_not_on_runtime("platform-address funding") {
            return result;
        }

        let address_map = match decode_funding_addresses(addresses, addresses_count) {
            Ok(m) => m,
            Err(e) => return e,
        };

        // Round-trip both handles through `usize` so the spawned future's
        // capture is `Send + 'static` (raw pointers are `!Send`).
        let signer_addr = signer_address_handle as usize;
        let core_signer_addr = core_signer_handle as usize;
        let built_callback =
            AssetLockBuiltCallback::new(on_asset_lock_built, on_asset_lock_built_context);

        let option = PLATFORM_ADDRESS_WALLET_STORAGE.with_item(handle, |wallet| {
            let wallet_clone = wallet.clone();
            let wallet_id = wallet.wallet_id();
            // Pull the network from the wallet rather than threading it
            // as an extra FFI parameter — it would be ambiguous if the
            // two disagreed.
            let network = wallet.network();
            block_on_worker(async move {
                // SAFETY: see the fn-level safety doc — both handles are
                // pinned alive for the duration of this FFI call.
                let address_signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
                let asset_lock_signer = MnemonicResolverCoreSigner::new(
                    core_signer_addr as *mut MnemonicResolverHandle,
                    wallet_id,
                    network,
                );
                let on_built = built_callback.map(AssetLockBuiltCallback::into_observer);
                wallet_clone
                    .fund_from_asset_lock(
                        AssetLockFunding::FromWalletBalance {
                            amount_duffs,
                            account_index,
                        },
                        platform_account_index,
                        address_map,
                        // Vestigial: the Rust method retains this argument
                        // for source compatibility and ignores it, deriving
                        // the remainder strategy from `address_map`.
                        Vec::new(),
                        address_signer,
                        &asset_lock_signer,
                        None,
                        observer_ref(&on_built),
                    )
                    .await
            })
        });
        let result = unwrap_option_or_return!(option);
        let changeset = unwrap_result_or_return!(result);
        *out_changeset = PlatformAddressChangeSetFFI::from(&changeset);
        PlatformWalletFFIResult::ok()
    })
}

/// Resume a platform-address funding flow from an already-tracked
/// asset lock by outpoint.
///
/// Sister to [`platform_address_wallet_fund_from_asset_lock_signer`]:
/// instead of building a fresh asset-lock transaction, pick up an
/// existing tracked lock and drive whatever stages remain
/// (broadcast, IS/CL wait, Platform submission). Use case mirrors
/// the identity-side resume path — a prior attempt left the lock
/// in storage at `Broadcast` / `InstantSendLocked` / `ChainLocked`
/// but the address-funding ST never completed, and the user wants
/// to consume the lock from the "Unused Asset Locks" picker.
///
/// ## `fee_strategy` / `fee_strategy_count` are IGNORED
///
/// Retained for ABI compatibility only; pass `NULL` / `0`. The fee
/// strategy for this transition is derived inside `platform-wallet`
/// (`remainder_fee_strategy`) from the recipient map itself.
///
/// `ReduceOutput(i)` is positional and consensus resolves `i` against
/// the outputs `BTreeMap`'s LEXICOGRAPHIC key order
/// (`PlatformAddress`'s derived `Ord`: P2PKH before P2SH, then hash
/// bytes) — never the order entries appear in `addresses`. A caller
/// holding a flat array cannot compute that index without
/// reimplementing a consensus ordering rule, and every binding that
/// tried silently mis-targeted the fee whenever the remainder was not
/// also first lexicographically. So the index is no longer the
/// caller's to supply.
///
/// # Safety
/// - `out_point` must be a valid, non-null pointer to an
///   `OutPointFFI` (32-byte raw txid + u32 vout). The caller retains
///   ownership; the FFI does not free it.
/// - `signer_address_handle` / `core_signer_handle` — see
///   [`platform_address_wallet_fund_from_asset_lock_signer`].
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_resume_fund_from_asset_lock_signer(
    handle: Handle,
    out_point: *const OutPointFFI,
    platform_account_index: u32,
    addresses: *const FundingAddressEntryFFI,
    addresses_count: usize,
    _fee_strategy: *const FeeStrategyStepFFI,
    _fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
) -> PlatformWalletFFIResult {
    catch_funding_panic("resumed platform-address funding", || unsafe {
        check_ptr!(out_changeset);
        // Sentinel first: address decoding, the wallet lookup, and the async
        // resume-fund below are all fallible. See
        // `PlatformAddressChangeSetFFI::empty` for the double-free rationale.
        *out_changeset = PlatformAddressChangeSetFFI::empty();
        check_ptr!(addresses);
        check_ptr!(out_point);
        check_ptr!(signer_address_handle);
        check_ptr!(core_signer_handle);

        // Blocking on the runtime may panic inside a Tokio context:
        // refused before anything is built.
        if let Err(result) = ensure_not_on_runtime("resumed platform-address funding") {
            return result;
        }

        let address_map = match decode_funding_addresses(addresses, addresses_count) {
            Ok(m) => m,
            Err(e) => return e,
        };

        let out_point_ffi = *out_point;
        let resume_outpoint = dashcore::OutPoint {
            txid: dashcore::Txid::from_byte_array(out_point_ffi.txid),
            vout: out_point_ffi.vout,
        };

        let signer_addr = signer_address_handle as usize;
        let core_signer_addr = core_signer_handle as usize;

        let option = PLATFORM_ADDRESS_WALLET_STORAGE.with_item(handle, |wallet| {
            let wallet_clone = wallet.clone();
            let wallet_id = wallet.wallet_id();
            let network = wallet.network();
            block_on_worker(async move {
                // SAFETY: see the fn-level safety doc — both handles are
                // pinned alive for the duration of this FFI call.
                let address_signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
                let asset_lock_signer = MnemonicResolverCoreSigner::new(
                    core_signer_addr as *mut MnemonicResolverHandle,
                    wallet_id,
                    network,
                );
                wallet_clone
                    .fund_from_asset_lock(
                        AssetLockFunding::FromExistingAssetLock {
                            out_point: resume_outpoint,
                            consume_invitation_voucher: false,
                        },
                        platform_account_index,
                        address_map,
                        // Vestigial: see the sibling call site above.
                        Vec::new(),
                        address_signer,
                        &asset_lock_signer,
                        None,
                        // A resume builds no new lock.
                        None,
                    )
                    .await
            })
        });
        let result = unwrap_option_or_return!(option);
        let changeset = unwrap_result_or_return!(result);
        *out_changeset = PlatformAddressChangeSetFFI::from(&changeset);
        PlatformWalletFFIResult::ok()
    })
}

/// Decode an FFI array of `FundingAddressEntryFFI` into the
/// `BTreeMap<PlatformAddress, Option<Credits>>` shape that
/// `fund_from_asset_lock` consumes.
///
/// # Safety
/// - `addresses` must be a valid, non-null pointer to an array of
///   at least `addresses_count` `FundingAddressEntryFFI` entries
///   WHEN `addresses_count > 0`. A `0`-count call is handled
///   short-circuit and does not dereference `addresses`, so a
///   dangling non-null sentinel pointer in that case is sound.
pub(super) unsafe fn decode_funding_addresses(
    addresses: *const FundingAddressEntryFFI,
    addresses_count: usize,
) -> Result<BTreeMap<PlatformAddress, Option<dpp::fee::Credits>>, PlatformWalletFFIResult> {
    // Short-circuit the empty case to dodge the
    // `slice::from_raw_parts` safety contract entirely when no
    // dereference is needed. Downstream `validate_recipient_addresses`
    // rejects empty with a typed error.
    if addresses_count == 0 {
        return Ok(BTreeMap::new());
    }
    let mut address_map = BTreeMap::new();
    for entry in std::slice::from_raw_parts(addresses, addresses_count) {
        let addr = PlatformAddress::try_from(entry.address).map_err(|e| {
            PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                format!("invalid platform address: {e}"),
            )
        })?;
        let balance = if entry.has_balance {
            Some(entry.balance)
        } else {
            None
        };
        // Reject duplicates rather than silently collapsing them.
        // The Swift wrapper's `fundFromAssetLockPreflight` already
        // dedupes client-side, but this is the FFI boundary —
        // callers other than our Swift code (or a future Swift
        // bug) could pass duplicates and we'd silently lose the
        // earlier entry's amount.
        if address_map.insert(addr, balance).is_some() {
            return Err(PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                "duplicate platform address in funding request".to_string(),
            ));
        }
    }
    Ok(address_map)
}

/// Fund a THIRD PARTY's platform address from a Core L1 asset lock,
/// with the caller's own address absorbing the remainder (change) and
/// the fee.
///
/// Sister to [`platform_address_wallet_fund_from_asset_lock_signer`]:
/// identical parameters, identical marshalling, identical orchestration.
/// The only delta is the recipient pre-flight on the Rust side —
/// explicit-amount (`has_balance == true`) entries may be ANY valid
/// P2PKH address, while the single remainder (`has_balance == false`)
/// entry must still belong to `platform_account_index`.
///
/// Callers that mean to fund only their own addresses should keep using
/// the non-`external` entry point: there, a mistyped recipient is
/// rejected before anything is broadcast, whereas here it is a valid
/// (and irreversible) payment to a stranger.
///
/// ## `fee_strategy` / `fee_strategy_count` are IGNORED
///
/// Retained for ABI compatibility only; pass `NULL` / `0`. The fee
/// strategy for this transition is derived inside `platform-wallet`
/// (`remainder_fee_strategy`) from the recipient map itself.
///
/// `ReduceOutput(i)` is positional and consensus resolves `i` against
/// the outputs `BTreeMap`'s LEXICOGRAPHIC key order
/// (`PlatformAddress`'s derived `Ord`: P2PKH before P2SH, then hash
/// bytes) — never the order entries appear in `addresses`. A caller
/// holding a flat array cannot compute that index without
/// reimplementing a consensus ordering rule, and every binding that
/// tried silently mis-targeted the fee whenever the remainder was not
/// also first lexicographically. So the index is no longer the
/// caller's to supply.
///
/// # Safety
/// - `addresses` must be non-null. When `addresses_count > 0` it must
///   point to `addresses_count` consecutive, properly aligned and
///   initialized `FundingAddressEntryFFI` values inside a single
///   allocation, and stay readable and unmutated for the whole call.
///   `addresses_count` must not exceed `isize::MAX` bytes' worth of
///   entries. A `0` count is short-circuited before any dereference, so
///   a dangling non-null sentinel is sound in that case only.
/// - `fee_strategy` / `fee_strategy_count` are never read (see above),
///   so they carry no validity obligation at all — any value, including
///   a dangling or misaligned pointer, is sound. Pass `NULL` / `0`.
/// - `out_changeset` must be non-null, properly aligned and valid for
///   writes of one `PlatformAddressChangeSetFFI`. It is overwritten
///   unconditionally (with an empty sentinel first, then the result),
///   so it need not be initialized on entry, but any changeset already
///   stored there is leaked rather than freed — pass a fresh slot.
///   Ownership of the written changeset transfers to the caller, which
///   must release it with `platform_address_wallet_free_changeset`.
/// - `signer_address_handle` must be a valid, non-destroyed
///   `*mut SignerHandle` produced by `dash_sdk_signer_create_with_ctx`.
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle` produced by
///   [`crate::dash_sdk_mnemonic_resolver_create`].
/// - The caller retains ownership of both handles, and both must stay
///   alive — and must not be destroyed, moved or otherwise mutated from
///   another thread — until this call returns. The call blocks on a
///   worker until the flow completes, so "until this returns" spans the
///   entire build/broadcast/submit pipeline, not just the marshalling.
/// - `handle` must be a live `PlatformAddressWallet` handle; a stale or
///   already-destroyed one is rejected by the handle table rather than
///   dereferenced.
/// - `on_asset_lock_built`, when non-null, must be a valid C function
///   pointer for the duration of the call; `on_asset_lock_built_context`
///   is passed to it opaquely and must remain valid for the duration of the
///   call (or be null). See [`AssetLockBuiltFn`] for its contract.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_fund_from_asset_lock_external_signer(
    handle: Handle,
    amount_duffs: u64,
    account_index: u32,
    platform_account_index: u32,
    addresses: *const FundingAddressEntryFFI,
    addresses_count: usize,
    _fee_strategy: *const FeeStrategyStepFFI,
    _fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    on_asset_lock_built: AssetLockBuiltFn,
    on_asset_lock_built_context: *mut c_void,
) -> PlatformWalletFFIResult {
    catch_address_funding_panic("external Platform-address funding", || unsafe {
        check_ptr!(out_changeset);
        // Sentinel first — see `platform_address_wallet_fund_from_asset_lock_signer`.
        *out_changeset = PlatformAddressChangeSetFFI::empty();
        check_ptr!(addresses);
        check_ptr!(signer_address_handle);
        check_ptr!(core_signer_handle);

        let address_map = match decode_funding_addresses(addresses, addresses_count) {
            Ok(m) => m,
            Err(e) => return e,
        };

        // `block_on_worker` cannot block a runtime thread (a host calling from a
        // wallet callback): refused before anything is built or resumed.
        if let Err(result) = ensure_not_on_runtime("external Platform-address funding") {
            return result;
        }
        let signer_addr = signer_address_handle as usize;
        let core_signer_addr = core_signer_handle as usize;
        let built_callback =
            AssetLockBuiltCallback::new(on_asset_lock_built, on_asset_lock_built_context);

        // Read what the call needs out of the registry, then release it
        // before the call awaits the network and the host's callbacks.
        let option = PLATFORM_ADDRESS_WALLET_STORAGE.with_item(handle, |wallet| {
            (wallet.clone(), wallet.wallet_id(), wallet.network())
        });
        let (wallet_clone, wallet_id, network) = unwrap_option_or_return!(option);
        let result = block_on_worker(async move {
            // SAFETY: see the fn-level safety doc — both handles are
            // pinned alive for the duration of this FFI call.
            let address_signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
            let asset_lock_signer = MnemonicResolverCoreSigner::new(
                core_signer_addr as *mut MnemonicResolverHandle,
                wallet_id,
                network,
            );
            let on_built = built_callback.map(AssetLockBuiltCallback::into_observer);
            wallet_clone
                .fund_from_asset_lock_external(
                    AssetLockFunding::FromWalletBalance {
                        amount_duffs,
                        account_index,
                    },
                    platform_account_index,
                    address_map,
                    address_signer,
                    &asset_lock_signer,
                    None,
                    observer_ref(&on_built),
                )
                .await
        });
        let changeset = unwrap_result_or_return!(result);
        *out_changeset = PlatformAddressChangeSetFFI::from(&changeset);
        PlatformWalletFFIResult::ok()
    })
}

/// Resume an external-recipient platform-address funding flow from an
/// already-tracked asset lock by outpoint.
///
/// Sister to
/// [`platform_address_wallet_fund_from_asset_lock_external_signer`]
/// (same relaxed recipient rules) and to
/// [`platform_address_wallet_resume_fund_from_asset_lock_signer`] (same
/// resume-by-outpoint shape).
///
/// ## The recipients must be the ones the lock recorded
///
/// The lock recorded its recipients when it was built
/// (`has_platform_address_recipients` on `TrackedAssetLockFFI`; read them
/// with `platform_wallet_get_asset_lock_platform_address_recipients`). Pass
/// exactly those back: a resume with a different recipient set, or any
/// resume of this lock through the owned entry point, is refused with
/// `ErrorAssetLockRecipientMismatch` before anything is submitted, so the
/// lock is never consumed into the wallet instead of paying the payee.
/// [`platform_address_wallet_resume_fund_from_asset_lock_to_recorded_recipients_signer`]
/// resumes it without the host naming them. A Platform-address lock that
/// records none pays whatever recipient set the caller passes, as before: it
/// is an owned funding or an external payment tracked before recipients were
/// recorded, which the wallet cannot tell apart, so the host resumes the
/// latter to the payees it saved with the payment.
///
/// ## `fee_strategy` / `fee_strategy_count` are IGNORED
///
/// Retained for ABI compatibility only; pass `NULL` / `0`. The fee
/// strategy for this transition is derived inside `platform-wallet`
/// (`remainder_fee_strategy`) from the recipient map itself.
///
/// `ReduceOutput(i)` is positional and consensus resolves `i` against
/// the outputs `BTreeMap`'s LEXICOGRAPHIC key order
/// (`PlatformAddress`'s derived `Ord`: P2PKH before P2SH, then hash
/// bytes) — never the order entries appear in `addresses`. A caller
/// holding a flat array cannot compute that index without
/// reimplementing a consensus ordering rule, and every binding that
/// tried silently mis-targeted the fee whenever the remainder was not
/// also first lexicographically. So the index is no longer the
/// caller's to supply.
///
/// # Safety
/// - `out_point` must be non-null, properly aligned, and point to one
///   fully initialized `OutPointFFI` (32-byte raw txid + `u32` vout)
///   that stays readable until this call returns. It is read once, by
///   value, before the worker is spawned; the caller retains ownership
///   and may free it once the call returns.
/// - `addresses` must be non-null. When `addresses_count > 0` it must
///   point to `addresses_count` consecutive, properly aligned and
///   initialized `FundingAddressEntryFFI` values inside a single
///   allocation, and stay readable and unmutated for the whole call.
///   `addresses_count` must not exceed `isize::MAX` bytes' worth of
///   entries. A `0` count is short-circuited before any dereference, so
///   a dangling non-null sentinel is sound in that case only.
/// - `fee_strategy` / `fee_strategy_count` are never read (see above),
///   so they carry no validity obligation at all — any value, including
///   a dangling or misaligned pointer, is sound. Pass `NULL` / `0`.
/// - `out_changeset` must be non-null, properly aligned and valid for
///   writes of one `PlatformAddressChangeSetFFI`. It is overwritten
///   unconditionally (with an empty sentinel first, then the result),
///   so it need not be initialized on entry, but any changeset already
///   stored there is leaked rather than freed — pass a fresh slot.
///   Ownership of the written changeset transfers to the caller, which
///   must release it with `platform_address_wallet_free_changeset`.
/// - `signer_address_handle` must be a valid, non-destroyed
///   `*mut SignerHandle` produced by `dash_sdk_signer_create_with_ctx`.
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle` produced by
///   [`crate::dash_sdk_mnemonic_resolver_create`].
/// - The caller retains ownership of both handles, and both must stay
///   alive — and must not be destroyed, moved or otherwise mutated from
///   another thread — until this call returns. The call blocks on a
///   worker until the flow completes, so "until this returns" spans the
///   entire build/broadcast/submit pipeline, not just the marshalling.
/// - `handle` must be a live `PlatformAddressWallet` handle; a stale or
///   already-destroyed one is rejected by the handle table rather than
///   dereferenced.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_resume_fund_from_asset_lock_external_signer(
    handle: Handle,
    out_point: *const OutPointFFI,
    platform_account_index: u32,
    addresses: *const FundingAddressEntryFFI,
    addresses_count: usize,
    _fee_strategy: *const FeeStrategyStepFFI,
    _fee_strategy_count: usize,
    signer_address_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
) -> PlatformWalletFFIResult {
    catch_address_funding_panic("external Platform-address funding resume", || unsafe {
        check_ptr!(out_changeset);
        // Copied before the output is cleared: the buffers may alias.
        let out_point_ffi = (!out_point.is_null()).then(|| *out_point);
        // Sentinel first — see `platform_address_wallet_fund_from_asset_lock_signer`.
        *out_changeset = PlatformAddressChangeSetFFI::empty();
        let Some(out_point_ffi) = out_point_ffi else {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorNullPointer,
                "out_point is null",
            );
        };
        check_ptr!(addresses);
        check_ptr!(signer_address_handle);
        check_ptr!(core_signer_handle);

        let address_map = match decode_funding_addresses(addresses, addresses_count) {
            Ok(m) => m,
            Err(e) => return e,
        };
        let resume_outpoint = dashcore::OutPoint {
            txid: dashcore::Txid::from_byte_array(out_point_ffi.txid),
            vout: out_point_ffi.vout,
        };

        // `block_on_worker` cannot block a runtime thread (a host calling from a
        // wallet callback): refused before anything is built or resumed.
        if let Err(result) = ensure_not_on_runtime("external Platform-address funding resume") {
            return result;
        }
        let signer_addr = signer_address_handle as usize;
        let core_signer_addr = core_signer_handle as usize;

        // Read what the call needs out of the registry, then release it
        // before the call awaits the network and the host's callbacks.
        let option = PLATFORM_ADDRESS_WALLET_STORAGE.with_item(handle, |wallet| {
            (wallet.clone(), wallet.wallet_id(), wallet.network())
        });
        let (wallet_clone, wallet_id, network) = unwrap_option_or_return!(option);
        let result = block_on_worker(async move {
            // SAFETY: see the fn-level safety doc — both handles are
            // pinned alive for the duration of this FFI call.
            let address_signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
            let asset_lock_signer = MnemonicResolverCoreSigner::new(
                core_signer_addr as *mut MnemonicResolverHandle,
                wallet_id,
                network,
            );
            wallet_clone
                .fund_from_asset_lock_external(
                    AssetLockFunding::FromExistingAssetLock {
                        out_point: resume_outpoint,
                        consume_invitation_voucher: false,
                    },
                    platform_account_index,
                    address_map,
                    address_signer,
                    &asset_lock_signer,
                    None,
                    // A resume builds no new lock.
                    None,
                )
                .await
        });
        let changeset = unwrap_result_or_return!(result);
        *out_changeset = PlatformAddressChangeSetFFI::from(&changeset);
        PlatformWalletFFIResult::ok()
    })
}

/// Resume an interrupted external Platform-address funding to the
/// recipients its tracked lock recorded, without the host naming them, so a
/// recovery cannot redirect the payment or consume it into the wallet. The
/// balances of the platform payment account holding the recorded remainder
/// address are updated.
///
/// Wraps
/// `PlatformAddressWallet::resume_platform_address_funding_to_recorded_recipients`.
/// Refused before anything is submitted for a lock that is not tracked
/// (`ErrorAssetLockNotTracked`, which alone does not establish that nothing
/// was sent: do not fund another payment on it), of another funding type
/// (`ErrorAssetLockFundingMismatch`), consumed (`ErrorAssetLockAlreadyConsumed`),
/// recording no recipients (`ErrorInvalidParameter`: an owned funding, or an
/// external payment tracked before recipients were recorded; the host resumes
/// the latter to the payees it saved with the payment, and only a lock it
/// knows funds the wallet's own addresses with
/// [`platform_address_wallet_resume_fund_from_asset_lock_signer`]), or whose
/// remainder address no platform payment account of the wallet holds.
///
/// # Safety
/// - `out_point` must be non-null, properly aligned, and point to one fully
///   initialized `OutPointFFI` that stays readable until this call returns.
///   It is read once, by value.
/// - `out_changeset` must be non-null, properly aligned and valid for writes
///   of one `PlatformAddressChangeSetFFI`. It is overwritten unconditionally;
///   any changeset already stored there is leaked rather than freed. The
///   caller releases the written changeset with
///   `platform_address_wallet_free_changeset`.
/// - `signer_address_handle` must be a valid, non-destroyed
///   `*mut SignerHandle` produced by `dash_sdk_signer_create_with_ctx`, and
///   `core_signer_handle` a valid, non-destroyed `*mut MnemonicResolverHandle`
///   produced by [`crate::dash_sdk_mnemonic_resolver_create`]. Both stay
///   owned by the caller and alive, unmoved and unmutated, until this call
///   returns.
/// - `handle` must be a live `PlatformAddressWallet` handle.
#[no_mangle]
pub unsafe extern "C" fn platform_address_wallet_resume_fund_from_asset_lock_to_recorded_recipients_signer(
    handle: Handle,
    out_point: *const OutPointFFI,
    signer_address_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
) -> PlatformWalletFFIResult {
    catch_address_funding_panic(
        "recorded-recipients Platform-address funding resume",
        || unsafe {
            check_ptr!(out_changeset);
            // Copied before the output is cleared: the buffers may alias.
            let out_point_ffi = (!out_point.is_null()).then(|| *out_point);
            // Sentinel first — see `platform_address_wallet_fund_from_asset_lock_signer`.
            *out_changeset = PlatformAddressChangeSetFFI::empty();
            let Some(out_point_ffi) = out_point_ffi else {
                return PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorNullPointer,
                    "out_point is null",
                );
            };
            check_ptr!(signer_address_handle);
            check_ptr!(core_signer_handle);
            let resume_outpoint = dashcore::OutPoint {
                txid: dashcore::Txid::from_byte_array(out_point_ffi.txid),
                vout: out_point_ffi.vout,
            };

            // `block_on_worker` cannot block a runtime thread (a host calling from a
            // wallet callback): refused before anything is built or resumed.
            if let Err(result) =
                ensure_not_on_runtime("recorded-recipients Platform-address funding resume")
            {
                return result;
            }
            let signer_addr = signer_address_handle as usize;
            let core_signer_addr = core_signer_handle as usize;

            // Read what the call needs out of the registry, then release it
            // before the call awaits the network and the host's callbacks.
            let option = PLATFORM_ADDRESS_WALLET_STORAGE.with_item(handle, |wallet| {
                (wallet.clone(), wallet.wallet_id(), wallet.network())
            });
            let (wallet_clone, wallet_id, network) = unwrap_option_or_return!(option);
            let result = block_on_worker(async move {
                // SAFETY: see the fn-level safety doc — both handles are
                // pinned alive for the duration of this FFI call.
                let address_signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
                let asset_lock_signer = MnemonicResolverCoreSigner::new(
                    core_signer_addr as *mut MnemonicResolverHandle,
                    wallet_id,
                    network,
                );
                wallet_clone
                    .resume_platform_address_funding_to_recorded_recipients(
                        resume_outpoint,
                        address_signer,
                        &asset_lock_signer,
                        None,
                    )
                    .await
            });
            let changeset = unwrap_result_or_return!(result);
            *out_changeset = PlatformAddressChangeSetFFI::from(&changeset);
            PlatformWalletFFIResult::ok()
        },
    )
}

/// [`catch_panic_to_code`] for the exports that fund or resume an external
/// Platform-address funding. A panic can strike after the lock reached the
/// wire or after Platform accepted the transition, so it is reported as
/// [`PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed`]: do
/// not retry, the lock stays tracked and resumable.
fn catch_address_funding_panic(
    operation: &str,
    body: impl FnOnce() -> PlatformWalletFFIResult,
) -> PlatformWalletFFIResult {
    catch_panic_to_code(
        operation,
        PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
        Some(panicked_payment_class()),
        "The asset lock may or may not have been broadcast and the funding may or may not have \
         been submitted — do NOT build a new lock to retry; resume the tracked lock: to its \
         recorded recipients if it records them, otherwise with the external resume and the \
         payees saved with the payment (the outpoint this call reported or resumed; if it reported none, \
         check the wallet's tracked asset locks for one before funding another), or the \
         recipients may be paid twice.",
        body,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform_address_types::PlatformAddressFFI;

    fn entry(address_type: u8, tag: u8, balance: Option<u64>) -> FundingAddressEntryFFI {
        FundingAddressEntryFFI {
            address: PlatformAddressFFI {
                address_type,
                hash: [tag; 20],
            },
            has_balance: balance.is_some(),
            balance: balance.unwrap_or(0),
        }
    }

    /// `decode_funding_addresses` is a pure marshalling step: the array
    /// becomes a set, and the caller's listing order carries no meaning
    /// downstream. Pinned because it is what lets every binding hand us
    /// recipients in whatever order it has them — the fee-paying
    /// output's consensus index is derived in `platform-wallet` from
    /// the resulting map, not from array position.
    #[test]
    fn decoding_is_order_insensitive() {
        let listed_payees_first = [
            entry(0, 0xBB, Some(500)),
            entry(0, 0xCC, Some(700)),
            entry(0, 0x0A, None),
        ];
        let listed_remainder_first = [
            entry(0, 0x0A, None),
            entry(0, 0xCC, Some(700)),
            entry(0, 0xBB, Some(500)),
        ];

        let a = unsafe {
            decode_funding_addresses(listed_payees_first.as_ptr(), listed_payees_first.len())
        }
        .expect("valid entries decode");
        let b = unsafe {
            decode_funding_addresses(
                listed_remainder_first.as_ptr(),
                listed_remainder_first.len(),
            )
        }
        .expect("valid entries decode");

        assert_eq!(a, b, "the decoded map must not depend on array order");
        assert_eq!(
            a.keys().copied().collect::<Vec<_>>(),
            vec![
                PlatformAddress::P2pkh([0x0A; 20]),
                PlatformAddress::P2pkh([0xBB; 20]),
                PlatformAddress::P2pkh([0xCC; 20]),
            ],
            "keys land in PlatformAddress's derived Ord regardless of input order"
        );
    }

    #[test]
    fn rejects_duplicate_recipients() {
        let entries = [entry(0, 0x0A, Some(500)), entry(0, 0x0A, None)];
        let err = unsafe { decode_funding_addresses(entries.as_ptr(), entries.len()) }
            .expect_err("duplicates must be rejected");
        assert_eq!(err.code, PlatformWalletFFIResultCode::ErrorInvalidParameter);
    }

    #[test]
    fn rejects_unknown_address_type() {
        let entries = [entry(9, 0x0A, None)];
        let err = unsafe { decode_funding_addresses(entries.as_ptr(), entries.len()) }
            .expect_err("an unknown address-type discriminant must be rejected");
        assert_eq!(err.code, PlatformWalletFFIResultCode::ErrorInvalidParameter);
    }

    /// The recipient-less resume checks its pointers before anything else,
    /// leaves the empty changeset sentinel, and reports an unknown wallet
    /// handle as not found.
    #[test]
    fn should_refuse_a_recorded_recipients_resume_with_a_null_pointer_or_an_unknown_wallet() {
        let op = OutPointFFI {
            txid: [0u8; 32],
            vout: 0,
        };
        let signer = std::ptr::NonNull::<SignerHandle>::dangling().as_ptr();
        let core_signer = std::ptr::NonNull::<MnemonicResolverHandle>::dangling().as_ptr();
        let mut changeset = PlatformAddressChangeSetFFI::empty();
        let call = |op: *const OutPointFFI,
                    signer: *mut SignerHandle,
                    core_signer: *mut MnemonicResolverHandle,
                    changeset: *mut PlatformAddressChangeSetFFI| unsafe {
            platform_address_wallet_resume_fund_from_asset_lock_to_recorded_recipients_signer(
                u64::MAX,
                op,
                signer,
                core_signer,
                changeset,
            )
        };
        for code in [
            call(&op, signer, core_signer, std::ptr::null_mut()).code,
            call(std::ptr::null(), signer, core_signer, &mut changeset).code,
            call(&op, std::ptr::null_mut(), core_signer, &mut changeset).code,
            call(&op, signer, std::ptr::null_mut(), &mut changeset).code,
        ] {
            assert_eq!(code, PlatformWalletFFIResultCode::ErrorNullPointer);
        }
        assert_eq!(
            call(&op, signer, core_signer, &mut changeset).code,
            PlatformWalletFFIResultCode::NotFound
        );
    }

    /// A panic in an external funding export is the unknown outcome, never a
    /// definite failure and never an unwind across the C ABI.
    #[test]
    fn should_report_a_panicking_address_funding_as_an_unknown_outcome() {
        let result = catch_address_funding_panic("external Platform-address funding", || {
            panic!("tokio worker panicked")
        });
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed
        );
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::MaybeSent
        );
        assert!(!result.retryable);
    }

    /// Each external funding export refuses a call from a runtime thread
    /// before it looks the wallet up (the unknown handle is not reported).
    #[tokio::test]
    async fn should_refuse_external_funding_exports_on_a_runtime_thread() {
        let op = OutPointFFI {
            txid: [0u8; 32],
            vout: 0,
        };
        let entries = [entry(0, 0x0A, None)];
        let signer = std::ptr::NonNull::<SignerHandle>::dangling().as_ptr();
        let core_signer = std::ptr::NonNull::<MnemonicResolverHandle>::dangling().as_ptr();
        let mut changeset = PlatformAddressChangeSetFFI::empty();
        let results = unsafe {
            [
                platform_address_wallet_fund_from_asset_lock_external_signer(
                    u64::MAX,
                    1,
                    0,
                    0,
                    entries.as_ptr(),
                    entries.len(),
                    std::ptr::null(),
                    0,
                    signer,
                    core_signer,
                    &mut changeset,
                    None,
                    std::ptr::null_mut(),
                ),
                platform_address_wallet_resume_fund_from_asset_lock_external_signer(
                    u64::MAX,
                    &op,
                    0,
                    entries.as_ptr(),
                    entries.len(),
                    std::ptr::null(),
                    0,
                    signer,
                    core_signer,
                    &mut changeset,
                ),
                platform_address_wallet_resume_fund_from_asset_lock_to_recorded_recipients_signer(
                    u64::MAX,
                    &op,
                    signer,
                    core_signer,
                    &mut changeset,
                ),
            ]
        };
        for result in results {
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorWalletOperation
            );
        }
    }

    /// A panic inside each address-funding export comes back as code 20,
    /// `MaybeSent` and not retryable, instead of crossing the C ABI. A call from
    /// a runtime thread, which would panic, is refused first and unclassified.
    #[test]
    fn should_catch_a_panic_and_refuse_a_runtime_thread_in_every_address_funding_export() {
        use crate::runtime::PANIC_ON_NEXT_USE;

        let manager = crate::test_fixtures::mock_manager();
        let wallet = crate::runtime::runtime().block_on(async {
            manager
                .create_wallet_from_seed_bytes(
                    dashcore::Network::Testnet,
                    &[42; 64],
                    key_wallet::wallet::initialization::WalletAccountCreationOptions::Default,
                    Some(0),
                )
                .await
                .expect("create wallet")
        });
        let handle = PLATFORM_ADDRESS_WALLET_STORAGE.insert(wallet.platform().clone());
        let entries = [entry(0, 0x0A, None)];
        let out_point = OutPointFFI {
            txid: [1; 32],
            vout: 0,
        };
        let signer = std::ptr::NonNull::<SignerHandle>::dangling().as_ptr();
        let core_signer = std::ptr::NonNull::<MnemonicResolverHandle>::dangling().as_ptr();
        let mut changeset = PlatformAddressChangeSetFFI::empty();
        let fresh = [
            platform_address_wallet_fund_from_asset_lock_signer
                as unsafe extern "C" fn(_, _, _, _, _, _, _, _, _, _, _, _, _) -> _,
            platform_address_wallet_fund_from_asset_lock_external_signer,
        ];
        let resumed = [
            platform_address_wallet_resume_fund_from_asset_lock_signer
                as unsafe extern "C" fn(_, _, _, _, _, _, _, _, _, _) -> _,
            platform_address_wallet_resume_fund_from_asset_lock_external_signer,
        ];
        let mut call_all = |panic: bool| {
            let mut results = Vec::new();
            for export in fresh {
                PANIC_ON_NEXT_USE.with(|flag| flag.set(panic));
                results.push(unsafe {
                    export(
                        handle,
                        100_000,
                        0,
                        0,
                        entries.as_ptr(),
                        entries.len(),
                        std::ptr::null(),
                        0,
                        signer,
                        core_signer,
                        &mut changeset,
                        None,
                        std::ptr::null_mut(),
                    )
                });
            }
            for export in resumed {
                PANIC_ON_NEXT_USE.with(|flag| flag.set(panic));
                results.push(unsafe {
                    export(
                        handle,
                        &out_point,
                        0,
                        entries.as_ptr(),
                        entries.len(),
                        std::ptr::null(),
                        0,
                        signer,
                        core_signer,
                        &mut changeset,
                    )
                });
            }
            results
        };
        let results: Vec<PlatformWalletFFIResult> = call_all(true);
        let refused = tokio::runtime::Runtime::new()
            .expect("runtime")
            .block_on(async { call_all(false) });
        PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
        assert!(changeset.updated.is_null());
        assert_eq!(results.len(), 4);
        assert_eq!(refused.len(), 4);
        for result in refused {
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorWalletOperation
            );
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::Unknown
            );
        }
        for result in results {
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed
            );
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::MaybeSent
            );
            assert!(!result.retryable);
        }
    }
}
