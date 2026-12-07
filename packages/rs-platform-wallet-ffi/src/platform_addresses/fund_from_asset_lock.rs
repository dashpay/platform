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
//! Each, and each of their `external` siblings, has a `_typed` sibling
//! whose recipients carry an address of any type
//! ([`PlatformAddressDestinationFundingFFI`]); the fixed-size recipients
//! name P2PKH addresses only, which protocol version 16 no longer credits.

use std::collections::BTreeMap;
use std::os::raw::c_void;

use dpp::address_funds::PlatformAddress;
use platform_wallet::wallet::asset_lock::AssetLockFunding;
use rs_sdk_ffi::{MnemonicResolverCoreSigner, MnemonicResolverHandle, SignerHandle, VTableSigner};

use crate::asset_lock::fee_ceiling;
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
/// `max_fee_duffs` is the highest Core miner fee the asset lock may pay: the
/// fee the user approved. `u64::MAX` sets no ceiling. A selection that would pay more
/// is refused before anything is tracked or broadcast, with
/// `ErrorAssetLockFeeAboveCeiling` carrying the fee it would pay.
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
/// ## Protocol version 16
///
/// `addresses` name P2PKH addresses only (see [`PlatformAddressFFI`]), and
/// from protocol version 16 no P2PKH or P2SH address may be credited, so
/// this entry point then funds no accepted address. Use
/// [`platform_address_wallet_fund_from_asset_lock_signer_typed`], whose
/// recipients carry an address of any type.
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
    max_fee_duffs: u64,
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
    fund_from_wallet_balance(
        RecipientScope::Owned,
        handle,
        amount_duffs,
        max_fee_duffs,
        account_index,
        platform_account_index,
        FundingRecipients::Fixed(addresses, addresses_count),
        signer_address_handle,
        core_signer_handle,
        out_changeset,
        on_asset_lock_built,
        on_asset_lock_built_context,
    )
}

/// Fund platform addresses of any type from a Core L1 asset lock.
///
/// Identical to [`platform_address_wallet_fund_from_asset_lock_signer`]
/// except for the recipients: each names its address as a
/// [`PlatformAddressDestinationFFI`] (the address's storage bytes, 21 or 33
/// bytes), and the vestigial fee-strategy parameters are gone. Rust decodes
/// every recipient and refuses a malformed one, or one named twice, with
/// `ErrorInvalidParameter` before anything is built. The recipient rules
/// stay `platform-wallet`'s: exactly one remainder (`has_credits = false`),
/// every recipient a member of `platform_account_index`, the address types
/// it supports, and those the protocol may credit (from protocol version 16
/// not a P2PKH or P2SH address), all checked before any lock is built.
///
/// # Safety
/// - `addresses` must be non-null and point to `addresses_count` valid
///   [`PlatformAddressDestinationFundingFFI`] values, each destination's
///   bytes readable for its length for the duration of the call. A `0`
///   count is not dereferenced.
/// - The handles, `out_changeset` and the callback follow
///   [`platform_address_wallet_fund_from_asset_lock_signer`].
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_fund_from_asset_lock_signer_typed(
    handle: Handle,
    amount_duffs: u64,
    max_fee_duffs: u64,
    account_index: u32,
    platform_account_index: u32,
    addresses: *const PlatformAddressDestinationFundingFFI,
    addresses_count: usize,
    signer_address_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    on_asset_lock_built: AssetLockBuiltFn,
    on_asset_lock_built_context: *mut c_void,
) -> PlatformWalletFFIResult {
    fund_from_wallet_balance(
        RecipientScope::Owned,
        handle,
        amount_duffs,
        max_fee_duffs,
        account_index,
        platform_account_index,
        FundingRecipients::Typed(addresses, addresses_count),
        signer_address_handle,
        core_signer_handle,
        out_changeset,
        on_asset_lock_built,
        on_asset_lock_built_context,
    )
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
/// ## Protocol version 16
///
/// As for [`platform_address_wallet_fund_from_asset_lock_signer`], from
/// protocol version 16 this funds no accepted address. Use
/// [`platform_address_wallet_resume_fund_from_asset_lock_signer_typed`].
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
    fund_from_tracked_lock(
        RecipientScope::Owned,
        handle,
        out_point,
        platform_account_index,
        FundingRecipients::Fixed(addresses, addresses_count),
        signer_address_handle,
        core_signer_handle,
        out_changeset,
    )
}

/// Resume a platform-address funding flow from an already-tracked asset
/// lock by outpoint, to recipients of any address type.
///
/// Identical to
/// [`platform_address_wallet_resume_fund_from_asset_lock_signer`] except
/// for the recipients, which are typed as on
/// [`platform_address_wallet_fund_from_asset_lock_signer_typed`], and the
/// vestigial fee-strategy parameters, which are gone.
///
/// # Safety
/// - `addresses` as on
///   [`platform_address_wallet_fund_from_asset_lock_signer_typed`].
/// - `out_point`, the handles and `out_changeset` follow
///   [`platform_address_wallet_resume_fund_from_asset_lock_signer`].
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_resume_fund_from_asset_lock_signer_typed(
    handle: Handle,
    out_point: *const OutPointFFI,
    platform_account_index: u32,
    addresses: *const PlatformAddressDestinationFundingFFI,
    addresses_count: usize,
    signer_address_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
) -> PlatformWalletFFIResult {
    fund_from_tracked_lock(
        RecipientScope::Owned,
        handle,
        out_point,
        platform_account_index,
        FundingRecipients::Typed(addresses, addresses_count),
        signer_address_handle,
        core_signer_handle,
        out_changeset,
    )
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
/// ## Protocol version 16
///
/// As for [`platform_address_wallet_fund_from_asset_lock_signer`], from
/// protocol version 16 this funds no accepted address. Use
/// [`platform_address_wallet_fund_from_asset_lock_external_signer_typed`].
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
    max_fee_duffs: u64,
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
    fund_from_wallet_balance(
        RecipientScope::External,
        handle,
        amount_duffs,
        max_fee_duffs,
        account_index,
        platform_account_index,
        FundingRecipients::Fixed(addresses, addresses_count),
        signer_address_handle,
        core_signer_handle,
        out_changeset,
        on_asset_lock_built,
        on_asset_lock_built_context,
    )
}

/// Fund a THIRD PARTY's platform address, of any address type, from a Core
/// L1 asset lock, with the caller's own address absorbing the remainder.
///
/// Identical to
/// [`platform_address_wallet_fund_from_asset_lock_external_signer`] except
/// for the recipients, which are typed as on
/// [`platform_address_wallet_fund_from_asset_lock_signer_typed`], and the
/// vestigial fee-strategy parameters, which are gone. The recipient rules
/// stay `platform-wallet`'s, as on the fixed-size sibling: the explicit
/// payees may be third parties, the remainder must be owned.
///
/// # Safety
/// - `addresses` as on
///   [`platform_address_wallet_fund_from_asset_lock_signer_typed`].
/// - The handles, `out_changeset` and the callback follow
///   [`platform_address_wallet_fund_from_asset_lock_external_signer`].
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_fund_from_asset_lock_external_signer_typed(
    handle: Handle,
    amount_duffs: u64,
    max_fee_duffs: u64,
    account_index: u32,
    platform_account_index: u32,
    addresses: *const PlatformAddressDestinationFundingFFI,
    addresses_count: usize,
    signer_address_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    on_asset_lock_built: AssetLockBuiltFn,
    on_asset_lock_built_context: *mut c_void,
) -> PlatformWalletFFIResult {
    fund_from_wallet_balance(
        RecipientScope::External,
        handle,
        amount_duffs,
        max_fee_duffs,
        account_index,
        platform_account_index,
        FundingRecipients::Typed(addresses, addresses_count),
        signer_address_handle,
        core_signer_handle,
        out_changeset,
        on_asset_lock_built,
        on_asset_lock_built_context,
    )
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
/// ## Why the recipients are a parameter and not recovered from state
///
/// The tracked asset lock records the L1 outpoint, its status and its
/// proof — it does NOT record who the credits were destined for. Nothing
/// on the Rust side ever learns the recipient set: it is chosen by the
/// host at ST-submit time and, for a third-party payment, is not even
/// derivable from the wallet's own key material. So a resume must be
/// told the recipients again, exactly as the shielded resume entry point
/// is (`platform_wallet_manager_shielded_resume_fund_from_asset_lock`).
///
/// The practical consequence is worth stating plainly: a resume with a
/// DIFFERENT recipient set than the original attempt is accepted, and
/// pays the new set. That is the correct behaviour for a flow whose
/// first attempt never landed on Platform — the asset lock is a bearer
/// input, not a commitment to a destination — but it does mean the host
/// is responsible for round-tripping the intended recipient (which is
/// what `PersistentAssetLock.recipientPlatformAddressHash` /
/// `recipientIsExternal` exist for on the Swift side).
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
/// ## Protocol version 16
///
/// As for [`platform_address_wallet_fund_from_asset_lock_signer`], from
/// protocol version 16 this funds no accepted address. Use
/// [`platform_address_wallet_resume_fund_from_asset_lock_external_signer_typed`].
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
    fund_from_tracked_lock(
        RecipientScope::External,
        handle,
        out_point,
        platform_account_index,
        FundingRecipients::Fixed(addresses, addresses_count),
        signer_address_handle,
        core_signer_handle,
        out_changeset,
    )
}

/// Resume an external-recipient funding flow from an already-tracked asset
/// lock by outpoint, to recipients of any address type.
///
/// Identical to
/// [`platform_address_wallet_resume_fund_from_asset_lock_external_signer`]
/// except for the recipients, which are typed as on
/// [`platform_address_wallet_fund_from_asset_lock_signer_typed`], and the
/// vestigial fee-strategy parameters, which are gone.
///
/// # Safety
/// - `addresses` as on
///   [`platform_address_wallet_fund_from_asset_lock_signer_typed`].
/// - `out_point`, the handles and `out_changeset` follow
///   [`platform_address_wallet_resume_fund_from_asset_lock_external_signer`].
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_address_wallet_resume_fund_from_asset_lock_external_signer_typed(
    handle: Handle,
    out_point: *const OutPointFFI,
    platform_account_index: u32,
    addresses: *const PlatformAddressDestinationFundingFFI,
    addresses_count: usize,
    signer_address_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
) -> PlatformWalletFFIResult {
    fund_from_tracked_lock(
        RecipientScope::External,
        handle,
        out_point,
        platform_account_index,
        FundingRecipients::Typed(addresses, addresses_count),
        signer_address_handle,
        core_signer_handle,
        out_changeset,
    )
}

/// The recipient array an export was handed, decoded inside the export's
/// panic guard by [`FundingRecipients::decode`].
#[derive(Clone, Copy)]
enum FundingRecipients {
    /// [`FundingAddressEntryFFI`] rows, P2PKH only.
    Fixed(*const FundingAddressEntryFFI, usize),
    /// [`PlatformAddressDestinationFundingFFI`] rows, any address type.
    Typed(*const PlatformAddressDestinationFundingFFI, usize),
}

impl FundingRecipients {
    fn is_null(&self) -> bool {
        match self {
            Self::Fixed(addresses, _) => addresses.is_null(),
            Self::Typed(addresses, _) => addresses.is_null(),
        }
    }

    /// # Safety
    /// The array must satisfy its export's `addresses` contract.
    unsafe fn decode(
        self,
    ) -> Result<BTreeMap<PlatformAddress, Option<dpp::fee::Credits>>, PlatformWalletFFIResult> {
        match self {
            Self::Fixed(addresses, count) => decode_funding_addresses(addresses, count),
            Self::Typed(addresses, count) => {
                parse_destination_fundings(addresses, count).map_err(|e| {
                    PlatformWalletFFIResult::err(
                        PlatformWalletFFIResultCode::ErrorInvalidParameter,
                        e,
                    )
                })
            }
        }
    }
}

/// Which recipient rule an export asks `platform-wallet` to enforce, chosen
/// by which export the host calls and never by a row.
#[derive(Clone, Copy)]
enum RecipientScope {
    /// Every recipient belongs to `platform_account_index`
    /// (`PlatformAddressWallet::fund_from_asset_lock`).
    Owned,
    /// Explicit-amount recipients may be third parties; the remainder still
    /// belongs to `platform_account_index`
    /// (`PlatformAddressWallet::fund_from_asset_lock_external`).
    External,
}

/// Body of the exports that fund from a new lock built out of the wallet's
/// balance.
///
/// # Safety
/// As [`platform_address_wallet_fund_from_asset_lock_signer`], with
/// `addresses` per its export.
#[allow(clippy::too_many_arguments)]
unsafe fn fund_from_wallet_balance(
    scope: RecipientScope,
    handle: Handle,
    amount_duffs: u64,
    max_fee_duffs: u64,
    account_index: u32,
    platform_account_index: u32,
    addresses: FundingRecipients,
    signer_address_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
    on_asset_lock_built: AssetLockBuiltFn,
    on_asset_lock_built_context: *mut c_void,
) -> PlatformWalletFFIResult {
    let operation = match scope {
        RecipientScope::Owned => "platform-address funding",
        RecipientScope::External => "external platform-address funding",
    };
    catch_funding_panic(operation, || unsafe {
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
        if let Err(result) = ensure_not_on_runtime(operation) {
            return result;
        }

        let address_map = match addresses.decode() {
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
            // as an extra FFI parameter: it would be ambiguous if the
            // two disagreed.
            let network = wallet.network();
            block_on_worker(async move {
                // SAFETY: see the fn-level safety doc: both handles are
                // pinned alive for the duration of this FFI call.
                let address_signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
                let asset_lock_signer = MnemonicResolverCoreSigner::new(
                    core_signer_addr as *mut MnemonicResolverHandle,
                    wallet_id,
                    network,
                );
                let on_built = built_callback.map(AssetLockBuiltCallback::into_observer);
                let funding = AssetLockFunding::FromWalletBalance {
                    amount_duffs,
                    account_index,
                    max_fee_duffs: fee_ceiling(max_fee_duffs),
                };
                match scope {
                    RecipientScope::Owned => {
                        wallet_clone
                            .fund_from_asset_lock(
                                funding,
                                platform_account_index,
                                address_map,
                                // Vestigial: the Rust method retains this
                                // argument for source compatibility and
                                // ignores it, deriving the remainder strategy
                                // from `address_map`.
                                Vec::new(),
                                address_signer,
                                &asset_lock_signer,
                                None,
                                observer_ref(&on_built),
                            )
                            .await
                    }
                    RecipientScope::External => {
                        wallet_clone
                            .fund_from_asset_lock_external(
                                funding,
                                platform_account_index,
                                address_map,
                                address_signer,
                                &asset_lock_signer,
                                None,
                                observer_ref(&on_built),
                            )
                            .await
                    }
                }
            })
        });
        let result = unwrap_option_or_return!(option);
        let changeset = unwrap_result_or_return!(result);
        *out_changeset = PlatformAddressChangeSetFFI::from(&changeset);
        PlatformWalletFFIResult::ok()
    })
}

/// Body of the exports that resume a funding from a tracked lock.
///
/// # Safety
/// As [`platform_address_wallet_resume_fund_from_asset_lock_signer`], with
/// `addresses` per its export.
#[allow(clippy::too_many_arguments)]
unsafe fn fund_from_tracked_lock(
    scope: RecipientScope,
    handle: Handle,
    out_point: *const OutPointFFI,
    platform_account_index: u32,
    addresses: FundingRecipients,
    signer_address_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_changeset: *mut PlatformAddressChangeSetFFI,
) -> PlatformWalletFFIResult {
    let operation = match scope {
        RecipientScope::Owned => "resumed platform-address funding",
        RecipientScope::External => "resumed external platform-address funding",
    };
    catch_funding_panic(operation, || unsafe {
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
        if let Err(result) = ensure_not_on_runtime(operation) {
            return result;
        }

        let address_map = match addresses.decode() {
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
                // SAFETY: see the fn-level safety doc: both handles are
                // pinned alive for the duration of this FFI call.
                let address_signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
                let asset_lock_signer = MnemonicResolverCoreSigner::new(
                    core_signer_addr as *mut MnemonicResolverHandle,
                    wallet_id,
                    network,
                );
                let funding = AssetLockFunding::FromExistingAssetLock {
                    out_point: resume_outpoint,
                    consume_invitation_voucher: false,
                };
                match scope {
                    RecipientScope::Owned => {
                        wallet_clone
                            .fund_from_asset_lock(
                                funding,
                                platform_account_index,
                                address_map,
                                // Vestigial: see `fund_from_wallet_balance`.
                                Vec::new(),
                                address_signer,
                                &asset_lock_signer,
                                None,
                                // A resume builds no new lock.
                                None,
                            )
                            .await
                    }
                    RecipientScope::External => {
                        wallet_clone
                            .fund_from_asset_lock_external(
                                funding,
                                platform_account_index,
                                address_map,
                                address_signer,
                                &asset_lock_signer,
                                None,
                                // A resume builds no new lock.
                                None,
                            )
                            .await
                    }
                }
            })
        });
        let result = unwrap_option_or_return!(option);
        let changeset = unwrap_result_or_return!(result);
        *out_changeset = PlatformAddressChangeSetFFI::from(&changeset);
        PlatformWalletFFIResult::ok()
    })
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

    fn typed_funding(address: &[u8], credits: Option<u64>) -> PlatformAddressDestinationFundingFFI {
        PlatformAddressDestinationFundingFFI {
            destination: PlatformAddressDestinationFFI {
                bytes: address.as_ptr(),
                len: address.len(),
            },
            has_credits: credits.is_some(),
            credits: credits.unwrap_or(0),
        }
    }

    /// Typed recipients decode to the map the wallet takes, whatever their
    /// storage length, and a malformed one is refused at the boundary with
    /// `ErrorInvalidParameter` and no wallet involved.
    #[test]
    fn should_decode_typed_recipients_and_refuse_a_malformed_one() {
        let remainder = PlatformAddress::P2pqkh([0x0A; 32]).to_bytes();
        let payee = PlatformAddress::P2pkh([0xBB; 20]).to_bytes();
        let rows = [
            typed_funding(&payee, Some(500)),
            typed_funding(&remainder, None),
        ];
        let map = unsafe { FundingRecipients::Typed(rows.as_ptr(), rows.len()).decode() }
            .expect("valid typed recipients decode");
        assert_eq!(map[&PlatformAddress::P2pqkh([0x0A; 32])], None);
        assert_eq!(map[&PlatformAddress::P2pkh([0xBB; 20])], Some(500));

        let short = &remainder[..21];
        let rows = [typed_funding(short, None)];
        let err = unsafe { FundingRecipients::Typed(rows.as_ptr(), rows.len()).decode() }
            .expect_err("a P2PQKH type byte with a 20-byte hash is no address");
        assert_eq!(err.code, PlatformWalletFFIResultCode::ErrorInvalidParameter);
    }

    /// A P2PQKH recipient passes the typed export and reaches
    /// `platform-wallet`'s recipient pre-flight, which is where the rules
    /// live: it takes a P2PQKH recipient, and refuses this remainder because
    /// the wallet does not hold it, with its own error, before any lock is
    /// built and without the signers being asked for anything.
    #[test]
    fn should_hand_a_p2pqkh_recipient_to_the_wallet_pre_flight() {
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
        let remainder = PlatformAddress::P2pqkh([0x0A; 32]).to_bytes();
        let rows = [typed_funding(&remainder, None)];
        let signer = crate::test_fixtures::refusing_signer();
        let core_signer = std::ptr::NonNull::<MnemonicResolverHandle>::dangling().as_ptr();
        let mut changeset = PlatformAddressChangeSetFFI::empty();
        let result = unsafe {
            platform_address_wallet_fund_from_asset_lock_signer_typed(
                handle,
                100_000,
                u64::MAX,
                0,
                0,
                rows.as_ptr(),
                rows.len(),
                signer,
                core_signer,
                &mut changeset,
                None,
                std::ptr::null_mut(),
            )
        };
        PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
        unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer) };
        assert!(changeset.updated.is_null());
        let message = unsafe { std::ffi::CStr::from_ptr(result.message) }.to_string_lossy();
        assert_ne!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "{message}"
        );
        assert!(
            message.contains("Remainder (change) address P2PQKH("),
            "{message}"
        );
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
        let typed_address = PlatformAddress::P2pkh([0x0A; 20]).to_bytes();
        let typed_entries = [typed_funding(&typed_address, None)];
        let out_point = OutPointFFI {
            txid: [1; 32],
            vout: 0,
        };
        let signer = std::ptr::NonNull::<SignerHandle>::dangling().as_ptr();
        let core_signer = std::ptr::NonNull::<MnemonicResolverHandle>::dangling().as_ptr();
        let mut changeset = PlatformAddressChangeSetFFI::empty();
        let fresh = [
            platform_address_wallet_fund_from_asset_lock_signer
                as unsafe extern "C" fn(_, _, _, _, _, _, _, _, _, _, _, _, _, _) -> _,
            platform_address_wallet_fund_from_asset_lock_external_signer,
        ];
        let resumed = [
            platform_address_wallet_resume_fund_from_asset_lock_signer
                as unsafe extern "C" fn(_, _, _, _, _, _, _, _, _, _) -> _,
            platform_address_wallet_resume_fund_from_asset_lock_external_signer,
        ];
        let fresh_typed = [
            platform_address_wallet_fund_from_asset_lock_signer_typed
                as unsafe extern "C" fn(_, _, _, _, _, _, _, _, _, _, _, _) -> _,
            platform_address_wallet_fund_from_asset_lock_external_signer_typed,
        ];
        let resumed_typed = [
            platform_address_wallet_resume_fund_from_asset_lock_signer_typed
                as unsafe extern "C" fn(_, _, _, _, _, _, _, _) -> _,
            platform_address_wallet_resume_fund_from_asset_lock_external_signer_typed,
        ];
        let mut call_all = |panic: bool| {
            let mut results = Vec::new();
            for export in fresh {
                PANIC_ON_NEXT_USE.with(|flag| flag.set(panic));
                results.push(unsafe {
                    export(
                        handle,
                        100_000,
                        u64::MAX,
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
            for export in fresh_typed {
                PANIC_ON_NEXT_USE.with(|flag| flag.set(panic));
                results.push(unsafe {
                    export(
                        handle,
                        100_000,
                        u64::MAX,
                        0,
                        0,
                        typed_entries.as_ptr(),
                        typed_entries.len(),
                        signer,
                        core_signer,
                        &mut changeset,
                        None,
                        std::ptr::null_mut(),
                    )
                });
            }
            for export in resumed_typed {
                PANIC_ON_NEXT_USE.with(|flag| flag.set(panic));
                results.push(unsafe {
                    export(
                        handle,
                        &out_point,
                        0,
                        typed_entries.as_ptr(),
                        typed_entries.len(),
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
        assert_eq!(results.len(), 8);
        assert_eq!(refused.len(), 8);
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
