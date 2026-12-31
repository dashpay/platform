//! FFI bindings for key exchanges (protocol version 16).
//!
//! A key exchange is an entry of the key exchange contract's private
//! `keyExchange` store: a secret two identities share, sealed to a key of the
//! recipient and paid for from the shielded pool, so nothing on chain names
//! either side. A contact is made by an exchange, and the documents the two
//! write each other afterwards are keyed by it. The wallet decides everything
//! (`IdentityWallet::sync_key_exchanges`, `PlatformWallet::send_key_exchange`);
//! these exports resolve the handles, call it and marshal what it gives.
//!
//! - [`platform_wallet_sync_key_exchanges`]: read the buckets of the wallet's
//!   identities and keep the exchanges written to them or by them.
//! - [`platform_wallet_get_key_exchanges`]: the exchanges one identity keeps.
//! - [`platform_wallet_manager_send_key_exchange`]: write an exchange to an
//!   identity, paying from an account's shielded notes. Built with the
//!   `shielded` feature only.
//! - [`platform_wallet_forget_key_exchange_wrapping_key`]: drop the wrapping
//!   key the session holds, for the host to call when it locks the wallet.
//!
//! An exchange's secret is kept wrapped under a random key the host's secure
//! store holds ([`KeyExchangeSecretStoreHandle`]): never derived from the
//! seed, and never handed to the host by these exports. Neither is an
//! exchange's id, which links every use of the exchange: a row names an
//! exchange by where its entry is.

use platform_wallet::{KeyExchangeSyncReport, StoredKeyExchange};
use rs_sdk_ffi::MnemonicResolverHandle;

use crate::dashpay::resolver_key_exchange_crypto_provider;
use crate::error::*;
use crate::handle::*;
use crate::key_exchange_contact_requests::disposition_number;
use crate::key_exchange_secret_store::KeyExchangeSecretStoreHandle;
use crate::private_contact_request::{saturating_count, seed_mismatch_result};
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::types::read_identifier;
use crate::{check_ptr, unwrap_option_or_return, unwrap_result_or_return};

#[cfg(feature = "shielded")]
use platform_wallet::wallet::shielded::CachedOrchardProver;
#[cfg(feature = "shielded")]
use platform_wallet::KeyExchangeSendOutcome;

#[cfg(feature = "shielded")]
use crate::identity_keys_from_mnemonic::resolve_seed_from_resolver;
#[cfg(feature = "shielded")]
use crate::shielded_send::{
    map_spend_result, poke_sync_on_unconfirmed, resolve_wallet_and_coordinator, spend_panic,
};
#[cfg(feature = "shielded")]
use crate::wait_result::{guarded_write, keep};
#[cfg(feature = "shielded")]
use platform_wallet::Written;
#[cfg(feature = "shielded")]
use rs_sdk_ffi::wait_result::WaitEvidence;
#[cfg(feature = "shielded")]
use std::os::raw::c_char;
#[cfg(feature = "shielded")]
use std::ptr;

/// What a panic in [`platform_wallet_manager_send_key_exchange`], in either of its forms, and a
/// refusal of its spend are reported under: the name the export had before its forms shared one
/// guard.
#[cfg(feature = "shielded")]
pub(crate) const KEY_EXCHANGE_OPERATION: &str = "key exchange";

/// Post-panic guidance for the key exchange exports that pay for nothing.
const KEY_EXCHANGE_READ_PANIC_GUIDANCE: &str =
    "Nothing was paid or sent. Every page the sync kept before the panic stays kept; call again.";

/// [`catch_panic_to_code`] for the key exchange exports that pay for nothing:
/// a panic, a worker's included, becomes `ErrorWalletOperation` instead of
/// crossing the C boundary. Each export writes its outputs' empty form first,
/// so a panic leaves them empty.
pub(crate) fn catch_key_exchange_read_panic(
    operation: &str,
    body: impl FnOnce() -> PlatformWalletFFIResult,
) -> PlatformWalletFFIResult {
    catch_panic_to_code(
        operation,
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        KEY_EXCHANGE_READ_PANIC_GUIDANCE,
        body,
    )
}

/// What one key exchange sync found (`KeyExchangeSyncReport`). The two
/// counts of identities and buckets saturate at `u32::MAX`.
///
/// `disposition` is what the wallet says of the sync as a whole: a host decides
/// from it whether exchanges may be missing and whether to sync again, never
/// from the counts.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyExchangeSyncReportFFI {
    /// Entries processed, over all pages.
    pub entries_read: u64,
    /// Exchanges this sync added, one per identity that is a party to one.
    pub exchanges_opened: u64,
    /// Entries left for a later sync: an identity they are checked against,
    /// or the signing cut-off, was proved before the block that appended
    /// them, or the exchange could not be wrapped (see
    /// `wrapping_key_unavailable`).
    pub deferred_entries: u64,
    /// Entries the sync's proved counts hold that no page served yet (a node
    /// behind the one that counted), over all buckets.
    pub entries_not_served: u64,
    /// The buckets whose pages were read.
    pub buckets_read_count: u32,
    /// Identities removed, or removed and loaded again, while the sync read
    /// for them: nothing read for them after that was kept.
    pub identities_replaced_count: u32,
    /// Whether an exchange was left for later because the host's secure
    /// store was locked. Sync again once it is unlocked.
    pub wrapping_key_unavailable: bool,
    /// Whether the sync is complete, and whether another one can get further:
    /// one of the `KEY_EXCHANGE_READ_*` values. 0 in the empty report of a call
    /// that failed.
    pub disposition: u8,
}

// Expected `KeyExchangeSyncReportFFI` layout on 64-bit targets:
//
//   0..=7     entries_read               u64
//   8..=15    exchanges_opened           u64
//   16..=23   deferred_entries           u64
//   24..=31   entries_not_served         u64
//   32..=35   buckets_read_count         u32
//   36..=39   identities_replaced_count  u32
//   40        wrapping_key_unavailable   bool
//   41        disposition                u8
//   42..=47   (tail padding to 8)
//
// Total size = 48, alignment = 8 (from the u64s).
const _: [u8; 48] = [0u8; std::mem::size_of::<KeyExchangeSyncReportFFI>()];
const _: [u8; 8] = [0u8; std::mem::align_of::<KeyExchangeSyncReportFFI>()];
const _: () = assert!(std::mem::offset_of!(KeyExchangeSyncReportFFI, exchanges_opened) == 8);
const _: () = assert!(std::mem::offset_of!(KeyExchangeSyncReportFFI, deferred_entries) == 16);
const _: () = assert!(std::mem::offset_of!(KeyExchangeSyncReportFFI, entries_not_served) == 24);
const _: () = assert!(std::mem::offset_of!(KeyExchangeSyncReportFFI, buckets_read_count) == 32);
const _: () =
    assert!(std::mem::offset_of!(KeyExchangeSyncReportFFI, identities_replaced_count) == 36);
const _: () =
    assert!(std::mem::offset_of!(KeyExchangeSyncReportFFI, wrapping_key_unavailable) == 40);
const _: () = assert!(std::mem::offset_of!(KeyExchangeSyncReportFFI, disposition) == 41);

impl From<&KeyExchangeSyncReport> for KeyExchangeSyncReportFFI {
    fn from(report: &KeyExchangeSyncReport) -> Self {
        Self {
            entries_read: report.entries_read,
            exchanges_opened: report.exchanges_opened,
            deferred_entries: report.deferred_entries,
            entries_not_served: report
                .entries_not_served
                .values()
                .fold(0u64, |sum, left| sum.saturating_add(*left)),
            buckets_read_count: saturating_count(report.buckets_read.len()),
            identities_replaced_count: saturating_count(report.identities_replaced.len()),
            wrapping_key_unavailable: report.wrapping_key_unavailable,
            disposition: disposition_number(report.disposition),
        }
    }
}

/// Read the key exchange buckets of every identity of the wallet and keep
/// the exchanges written to them or by them
/// (`IdentityWallet::sync_key_exchanges`): proved counts of the buckets
/// first, then pages only of the buckets whose count passed a cursor.
///
/// `core_signer_handle` is the wallet-HD resolver signer: each identity's
/// row, the recovery of its own entries and the decapsulation of those
/// written to it run inside it. `secret_store` is the host's secure store for
/// the wallet's wrapping key (`dash_sdk_key_exchange_secret_store_create`):
/// the secret of each exchange is kept wrapped under that key. A store that
/// answers locked ends nothing: the exchanges it would keep are left for a
/// later sync, and `out_report.wrapping_key_unavailable` says so.
///
/// A resolver that does not hold the wallet's seed is refused before any
/// bucket is read (`ErrorInvalidParameter`), and no cursor moves. One sync
/// runs at a time per wallet: a second call waits for the first.
///
/// # Safety
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle`; the caller pins it for the call.
/// - `secret_store` must be a valid, non-destroyed handle from
///   `dash_sdk_key_exchange_secret_store_create`; the caller pins it for the
///   call.
/// - `out_report` must be a valid, writable pointer.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_sync_key_exchanges(
    wallet_handle: Handle,
    core_signer_handle: *mut MnemonicResolverHandle,
    secret_store: *const KeyExchangeSecretStoreHandle,
    out_report: *mut KeyExchangeSyncReportFFI,
) -> PlatformWalletFFIResult {
    catch_key_exchange_read_panic("platform_wallet_sync_key_exchanges", || unsafe {
        sync_key_exchanges_inner(wallet_handle, core_signer_handle, secret_store, out_report)
    })
}

/// Body of [`platform_wallet_sync_key_exchanges`], as an ordinary Rust
/// function so a panic unwinds into its guard.
///
/// # Safety
/// Identical contract to the export that calls it.
unsafe fn sync_key_exchanges_inner(
    wallet_handle: Handle,
    core_signer_handle: *mut MnemonicResolverHandle,
    secret_store: *const KeyExchangeSecretStoreHandle,
    out_report: *mut KeyExchangeSyncReportFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(core_signer_handle);
    check_ptr!(secret_store);
    check_ptr!(out_report);
    unsafe { *out_report = KeyExchangeSyncReportFFI::default() };
    if let Err(result) = ensure_not_on_runtime("key exchange sync") {
        return result;
    }

    // Look the wallet up under the registry guard, but run the sync outside
    // it: a sync reads many pages, and a registry read guard held across
    // that wait would stall `platform_wallet_destroy`.
    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        (
            wallet.identity().clone(),
            wallet.wallet_id(),
            wallet.network(),
        )
    });
    let (identity, wallet_id, network) = unwrap_option_or_return!(option);
    // SAFETY: the caller pins the resolver and the store for the duration of
    // this call, and `block_on_worker` blocks this frame until the task
    // completes.
    let crypto = unsafe {
        resolver_key_exchange_crypto_provider(core_signer_handle, wallet_id, network, secret_store)
    };
    let result = block_on_worker(async move { identity.sync_key_exchanges(&crypto).await });
    let report = match result {
        Ok(report) => report,
        Err(error) => return seed_mismatch_result(error).unwrap_or_else(|error| error.into()),
    };
    unsafe { *out_report = KeyExchangeSyncReportFFI::from(&report) };
    PlatformWalletFFIResult::ok()
}

/// An exchange an identity keeps (`StoredKeyExchange`), without its secret
/// and without its id: it is named by where its entry is (`bucket`,
/// `position`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyExchangeFFI {
    /// The other party of the exchange, seen from the identity that keeps it.
    pub counterparty_id: [u8; 32],
    /// The entry's position in its bucket, from 0 in append order.
    pub position: u64,
    /// The height of the block that appended the entry.
    pub block_height: u64,
    /// The time of that block, in milliseconds: the time both keys were
    /// judged at.
    pub block_time_ms: u64,
    /// The initiator's `ECDSA_P384` key that signed the exchange.
    pub initiator_key_id: u32,
    /// The recipient's `ML_KEM_768_ECDH_P384` key it was written to.
    pub recipient_key_id: u32,
    /// The bucket the entry is in.
    pub bucket: u8,
    /// Whether the identity that keeps the exchange wrote it; otherwise it
    /// was written to it.
    pub initiated_by_owner: bool,
}

// Expected `KeyExchangeFFI` layout on 64-bit targets:
//
//   0..=31    counterparty_id     [u8; 32]
//   32..=39   position            u64
//   40..=47   block_height        u64
//   48..=55   block_time_ms       u64
//   56..=59   initiator_key_id    u32
//   60..=63   recipient_key_id    u32
//   64        bucket              u8
//   65        initiated_by_owner  bool
//   66..=71   (tail padding to 8)
//
// Total size = 72, alignment = 8 (from the u64s).
const _: [u8; 72] = [0u8; std::mem::size_of::<KeyExchangeFFI>()];
const _: [u8; 8] = [0u8; std::mem::align_of::<KeyExchangeFFI>()];
const _: () = assert!(std::mem::offset_of!(KeyExchangeFFI, position) == 32);
const _: () = assert!(std::mem::offset_of!(KeyExchangeFFI, block_height) == 40);
const _: () = assert!(std::mem::offset_of!(KeyExchangeFFI, block_time_ms) == 48);
const _: () = assert!(std::mem::offset_of!(KeyExchangeFFI, initiator_key_id) == 56);
const _: () = assert!(std::mem::offset_of!(KeyExchangeFFI, recipient_key_id) == 60);
const _: () = assert!(std::mem::offset_of!(KeyExchangeFFI, bucket) == 64);
const _: () = assert!(std::mem::offset_of!(KeyExchangeFFI, initiated_by_owner) == 65);

impl KeyExchangeFFI {
    /// `exchange` as `owner_id`, one of its two parties, keeps it.
    fn of(exchange: &StoredKeyExchange, owner_id: &dpp::prelude::Identifier) -> Self {
        Self {
            counterparty_id: exchange.counterparty(owner_id).to_buffer(),
            position: exchange.position,
            block_height: exchange.block_height,
            block_time_ms: exchange.block_time_ms,
            initiator_key_id: exchange.initiator_key_id,
            recipient_key_id: exchange.recipient_key_id,
            bucket: exchange.bucket,
            initiated_by_owner: exchange.is_initiated_by(owner_id),
        }
    }
}

/// Heap-allocated array of [`KeyExchangeFFI`] rows, from
/// [`platform_wallet_get_key_exchanges`]; released with
/// [`platform_wallet_key_exchange_array_free`].
#[repr(C)]
pub struct KeyExchangeArrayFFI {
    pub items: *mut KeyExchangeFFI,
    pub count: usize,
}

impl KeyExchangeArrayFFI {
    /// An empty array (null pointer, zero count).
    pub fn empty() -> Self {
        Self {
            items: std::ptr::null_mut(),
            count: 0,
        }
    }

    fn from_rows(rows: Vec<KeyExchangeFFI>) -> Self {
        if rows.is_empty() {
            return Self::empty();
        }
        let count = rows.len();
        let items = Box::into_raw(rows.into_boxed_slice()) as *mut KeyExchangeFFI;
        Self { items, count }
    }
}

/// Release an array [`platform_wallet_get_key_exchanges`] returned. Pass
/// `&mut array`; on return the buffer is freed and the fields are reset to
/// the empty state, so a second call is a no-op. Null is a no-op.
///
/// # Safety
/// `array`, when non-null, must point to an array this crate filled, not
/// freed already by another copy of it.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_key_exchange_array_free(array: *mut KeyExchangeArrayFFI) {
    if array.is_null() {
        return;
    }
    let array = unsafe { &mut *array };
    if array.items.is_null() || array.count == 0 {
        return;
    }
    let slice = unsafe { std::slice::from_raw_parts_mut(array.items, array.count) };
    drop(unsafe { Box::from_raw(slice as *mut [KeyExchangeFFI]) });
    array.items = std::ptr::null_mut();
    array.count = 0;
}

/// The exchanges `owner_identity_id`, one of the wallet's identities, keeps,
/// newest first (`IdentityWallet::kept_key_exchanges`), into `out_exchanges`
/// (release with [`platform_wallet_key_exchange_array_free`]). A read of the
/// wallet's memory: it asks neither the network nor the host's secure store,
/// so it lists what the last [`platform_wallet_sync_key_exchanges`] left.
/// The persister keeps no key exchange state, so the list is empty after a
/// process start until a sync has run: an empty list says the identity
/// keeps no exchange only after one has.
///
/// An exchange listed here was read from its bucket, proved, and checked.
/// Whether its recipient still holds the key it was written to is not
/// judged: the wallet judges that when a document is written under an
/// exchange. `ErrorIdentityNotFound` for an identity the wallet does not
/// hold.
///
/// # Safety
/// - `owner_identity_id` must point to 32 readable bytes.
/// - `out_exchanges` must be a valid, writable pointer.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_get_key_exchanges(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    out_exchanges: *mut KeyExchangeArrayFFI,
) -> PlatformWalletFFIResult {
    catch_key_exchange_read_panic("platform_wallet_get_key_exchanges", || unsafe {
        get_key_exchanges_inner(wallet_handle, owner_identity_id, out_exchanges)
    })
}

/// Body of [`platform_wallet_get_key_exchanges`], as an ordinary Rust
/// function so a panic unwinds into its guard.
///
/// # Safety
/// Identical contract to the export that calls it.
unsafe fn get_key_exchanges_inner(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    out_exchanges: *mut KeyExchangeArrayFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_exchanges);
    unsafe { *out_exchanges = KeyExchangeArrayFFI::empty() };
    if let Err(result) = ensure_not_on_runtime("key exchange list") {
        return result;
    }
    let owner_id = unwrap_result_or_return!(unsafe { read_identifier(owner_identity_id) });

    let option =
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone());
    let identity = unwrap_option_or_return!(option);
    let kept = unwrap_result_or_return!(block_on_worker(async move {
        identity.kept_key_exchanges(&owner_id).await
    }));
    let rows = kept
        .iter()
        .map(|exchange| KeyExchangeFFI::of(exchange, &owner_id))
        .collect();
    unsafe { *out_exchanges = KeyExchangeArrayFFI::from_rows(rows) };
    PlatformWalletFFIResult::ok()
}

/// Drop the key exchange wrapping key the wallet's session holds, zeroized
/// (`IdentityWallet::forget_key_exchange_wrapping_key`): for the host to call
/// when it locks the wallet. The next sync or send asks the host's secure
/// store for the key again. `NotFound` for an unknown handle.
#[no_mangle]
pub extern "C" fn platform_wallet_forget_key_exchange_wrapping_key(
    wallet_handle: Handle,
) -> PlatformWalletFFIResult {
    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        wallet.identity().forget_key_exchange_wrapping_key();
    });
    unwrap_option_or_return!(option);
    PlatformWalletFFIResult::ok()
}

/// A key exchange a send wrote and spent notes for (`KeyExchangeSendOutcome`).
#[cfg(feature = "shielded")]
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyExchangeSentFFI {
    /// The initiator's `ECDSA_P384` key that signed the exchange.
    pub initiator_key_id: u32,
    /// The recipient's `ML_KEM_768_ECDH_P384` key it was written to.
    pub recipient_key_id: u32,
    /// The bucket it was appended to.
    pub bucket: u8,
    /// Whether the wallet read the entry back from its bucket, proved, and
    /// keeps the exchange. When false the notes are spent and the entry is
    /// not read back yet: write nothing under the exchange and do not send
    /// again; a later [`platform_wallet_sync_key_exchanges`] reads it, and
    /// [`platform_wallet_get_key_exchanges`] then lists it.
    pub proved: bool,
}

// Expected `KeyExchangeSentFFI` layout on all targets:
//
//   0..=3     initiator_key_id  u32
//   4..=7     recipient_key_id  u32
//   8         bucket            u8
//   9         proved            bool
//   10..=11   (tail padding to 4)
//
// Total size = 12, alignment = 4 (from the u32s).
#[cfg(feature = "shielded")]
const _: [u8; 12] = [0u8; std::mem::size_of::<KeyExchangeSentFFI>()];
#[cfg(feature = "shielded")]
const _: [u8; 4] = [0u8; std::mem::align_of::<KeyExchangeSentFFI>()];
#[cfg(feature = "shielded")]
const _: () = assert!(std::mem::offset_of!(KeyExchangeSentFFI, recipient_key_id) == 4);
#[cfg(feature = "shielded")]
const _: () = assert!(std::mem::offset_of!(KeyExchangeSentFFI, bucket) == 8);
#[cfg(feature = "shielded")]
const _: () = assert!(std::mem::offset_of!(KeyExchangeSentFFI, proved) == 9);

#[cfg(feature = "shielded")]
impl From<&KeyExchangeSendOutcome> for KeyExchangeSentFFI {
    fn from(outcome: &KeyExchangeSendOutcome) -> Self {
        let sent = outcome.sent();
        Self {
            initiator_key_id: sent.initiator_key_id,
            recipient_key_id: sent.recipient_key_id,
            bucket: sent.bucket,
            proved: outcome.is_proved(),
        }
    }
}

/// Write a key exchange from `initiator_identity_id`, one of the wallet's
/// identities, to `recipient_identity_id`, paying for it from `account`'s
/// shielded notes (`PlatformWallet::send_key_exchange`), so nothing on chain
/// names either identity. Writes what was sent to `out_sent`.
///
/// `mnemonic_resolver_handle` supplies the Orchard spend authority and the
/// initiator's keys: its sender recovery secret and the `ECDSA_P384` key that
/// signs the exchange stay inside the resolver-backed signer. `secret_store`
/// is the host's secure store for the wallet's wrapping key: the send reads
/// the wallet's buckets before it pays and again after, and keeps what it
/// reads as [`platform_wallet_sync_key_exchanges`] does.
///
/// Before anything is paid the wallet refuses a second exchange for a pair
/// that has one unconfirmed, or keeps one whose recipient still holds the
/// key it was written to, an initiator or a recipient without the key an exchange needs, and an
/// account without spendable notes. Every such refusal carries the payment
/// class `NotSent`; `retryable` says whether the same call may be run again.
/// The first of these makes a second exchange rare and is no guarantee
/// against one: `PlatformWallet::send_key_exchange` lists the cases it does
/// not cover (a restart right after a payment settled, a restore from the
/// seed, reads all served by a node behind), each costing one more fee.
///
/// Errors after that follow the shielded spend contract:
/// `ErrorShieldedSpendUnconfirmed` means the payment may already be on
/// chain; do not send again.
///
/// # Safety
/// - `wallet_id_bytes`, `initiator_identity_id` and `recipient_identity_id`
///   must each point to 32 readable bytes.
/// - `mnemonic_resolver_handle` must be a valid, non-destroyed handle; the
///   caller retains ownership and pins it for the call.
/// - `secret_store` must be a valid, non-destroyed handle from
///   `dash_sdk_key_exchange_secret_store_create`; the caller pins it for the
///   call.
/// - `out_sent` must be a valid, writable pointer.
#[cfg(feature = "shielded")]
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_send_key_exchange(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    secret_store: *const KeyExchangeSecretStoreHandle,
    account: u32,
    initiator_identity_id: *const u8,
    recipient_identity_id: *const u8,
    out_sent: *mut KeyExchangeSentFFI,
) -> PlatformWalletFFIResult {
    guarded_write(
        KEY_EXCHANGE_OPERATION,
        spend_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            send_key_exchange_inner(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                secret_store,
                account,
                initiator_identity_id,
                recipient_identity_id,
                out_sent,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_send_key_exchange`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// A key exchange is one state transition, the private document create that appends it, paid
/// from the shielded pool: the evidence is what the wait for that payment established, under
/// `key_exchange`. A send that succeeds always paid and waited, so its steps are never empty.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[cfg(feature = "shielded")]
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_send_key_exchange_with_wait_result(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    secret_store: *const KeyExchangeSecretStoreHandle,
    account: u32,
    initiator_identity_id: *const u8,
    recipient_identity_id: *const u8,
    out_sent: *mut KeyExchangeSentFFI,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        KEY_EXCHANGE_OPERATION,
        spend_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            send_key_exchange_inner(
                handle,
                wallet_id_bytes,
                mnemonic_resolver_handle,
                secret_store,
                account,
                initiator_identity_id,
                recipient_identity_id,
                out_sent,
                evidence,
            )
        },
    )
}

/// Body of [`platform_wallet_manager_send_key_exchange`], as an ordinary Rust
/// function so a panic unwinds into the guard both forms share ([`guarded_write`]).
///
/// # Safety
/// Identical contract to the export that calls it.
#[cfg(feature = "shielded")]
#[allow(clippy::too_many_arguments)]
unsafe fn send_key_exchange_inner(
    handle: Handle,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    secret_store: *const KeyExchangeSecretStoreHandle,
    account: u32,
    initiator_identity_id: *const u8,
    recipient_identity_id: *const u8,
    out_sent: *mut KeyExchangeSentFFI,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id_bytes);
    check_ptr!(mnemonic_resolver_handle);
    check_ptr!(secret_store);
    check_ptr!(out_sent);
    unsafe { *out_sent = KeyExchangeSentFFI::default() };
    // Before the first blocking call, so a call from a wallet callback is
    // refused as not started rather than panicking into the spend guard.
    if let Err(result) = ensure_not_on_runtime("key exchange send") {
        return result;
    }

    let mut wallet_id = [0u8; 32];
    unsafe { std::ptr::copy_nonoverlapping(wallet_id_bytes, wallet_id.as_mut_ptr(), 32) };
    let initiator = unwrap_result_or_return!(unsafe { read_identifier(initiator_identity_id) });
    let recipient = unwrap_result_or_return!(unsafe { read_identifier(recipient_identity_id) });

    let (wallet, coordinator) = match resolve_wallet_and_coordinator(handle, &wallet_id) {
        Ok(pair) => pair,
        Err(result) => return result,
    };
    let seed = match unsafe { resolve_seed_from_resolver(mnemonic_resolver_handle, &wallet_id) } {
        Ok(seed) => seed,
        Err(result) => return result,
    };
    // SAFETY: the caller pins the resolver and the store for the duration of
    // this call, and `block_on_worker` blocks this frame until the task
    // completes.
    let crypto = unsafe {
        resolver_key_exchange_crypto_provider(
            mnemonic_resolver_handle,
            wallet_id,
            wallet.network(),
            secret_store,
        )
    };

    // The proof runs on a worker thread: Halo 2 synthesis recurses past the
    // iOS dispatch-thread stack.
    let result = block_on_worker(async move {
        let prover = CachedOrchardProver::new();
        let result = wallet
            .send_key_exchange(
                &coordinator,
                seed.as_ref(),
                account,
                &initiator,
                &recipient,
                &crypto,
                &prover,
            )
            .await;
        poke_sync_on_unconfirmed(&result, handle);
        result
    });
    match result {
        Ok(sent) => unsafe { kept_key_exchange(evidence, sent, out_sent) },
        Err(error) => seed_mismatch_result(error)
            .unwrap_or_else(|error| map_spend_result(Err(error), KEY_EXCHANGE_OPERATION)),
    }
}

/// The success exit both forms of a key exchange send share: the evidence of the payment's wait
/// is kept first, where it is wanted, and then what the send came to is written to `out_sent`.
///
/// # Safety
/// `out_sent` must be valid and writable.
#[cfg(feature = "shielded")]
pub(crate) unsafe fn kept_key_exchange(
    evidence: &mut WaitEvidence,
    sent: Written<KeyExchangeSendOutcome>,
    out_sent: *mut KeyExchangeSentFFI,
) -> PlatformWalletFFIResult {
    let outcome = keep(evidence, sent);
    unsafe { *out_sent = KeyExchangeSentFFI::from(&outcome) };
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests;
