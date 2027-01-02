//! FFI bindings for DashPay contact-request lifecycle + payments on
//! the platform-wallet [`IdentityWallet`](platform_wallet::IdentityWallet).
//!
//! Replaces the local-state-only
//! `managed_identity_{send,accept}_contact_request` FFI
//! family with Platform-broadcasting equivalents. Those local
//! helpers still exist for in-memory manipulation (e.g. tests,
//! initial bootstrap), but iOS flows should now drive from here so
//! documents actually hit Platform and `ManagedIdentity` state +
//! persister changesets stay consistent with on-chain reality.
//!
//! Entry points:
//!
//! - [`platform_wallet_send_contact_request_with_signer`] — submit a
//!   contact request document, signing the document state-transition
//!   through the supplied `SignerHandle`. Returns a handle into
//!   `CONTACT_REQUEST_STORAGE` pointing at the freshly-created
//!   [`ContactRequest`](platform_wallet::ContactRequest).
//! - [`platform_wallet_sync_contact_requests`] — fetch all
//!   received contact requests for every managed identity. Returns
//!   an array of handles via `platform_wallet_contact_request_handle_array_free`.
//! - [`platform_wallet_accept_contact_request_with_signer`] —
//!   reciprocate an incoming request, returning a handle into
//!   `ESTABLISHED_CONTACT_STORAGE`.
//! - [`platform_wallet_ignore_contact_sender`] /
//!   [`platform_wallet_unignore_contact_sender`] — ignore (per-sender
//!   mute, = block, reversible) / un-ignore a sender. Local-only; no
//!   on-chain artifact.
//! - [`platform_wallet_fetch_sent_contact_requests`] — query
//!   Platform for the identity's sent requests.
//! - [`platform_wallet_send_payment`] — send a Dash payment to an
//!   established contact via their `DashpayExternalAccount`. Runs
//!   the Core transaction path internally.

use dashcore::ecdsa::EcdsaSecretKey;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;

use dash_sdk::platform::dashpay::PrivateContactRequest;
use dash_sdk::platform::private_document_entries::PrivateDocumentEntries;
use dash_sdk::platform::private_document_scan::PrivateDocumentScan;
use dash_sdk::platform::private_document_seal::PrivateDocumentEntryRequest;
use dpp::identity::dashpay_address_roots::DASHPAY_ADDRESS_ROOTS_PER_REQUEST;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, KeyType};
use dpp::platform_value::BinaryData;
use dpp::prelude::{DataContract, Identifier};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use platform_encryption::KEY_EXCHANGE_KEM_CIPHERTEXT_LEN;
use platform_wallet::{
    contact_code_kind, contact_code_username, AcceptedContactRequest, ContactCodeKind,
    ContactRequest, ContactRequestIntent, ContactRequestOutcome, KeyExchangeCryptoProvider,
    KeyExchangeDecapsulation, KeyExchangeWrappingKey, MissingShieldedAddress, PlatformWalletError,
    PrivateDocumentKeyPaths, ShieldedAddressChoice, Written,
};
use rs_sdk_ffi::{
    MnemonicResolverCoreSigner, MnemonicResolverHandle, MnemonicResolverSignerError, SignerHandle,
    VTableSigner,
};
use zeroize::Zeroizing;

use crate::contact_request::CONTACT_REQUEST_STORAGE;
use crate::core_wallet::classify_broadcast_result;
use crate::error::*;
use crate::established_contact::ESTABLISHED_CONTACT_STORAGE;
use crate::handle::*;
use crate::key_exchange_secret_store::KeyExchangeSecretStoreHandle;
use crate::runtime::{
    block_on_worker, ensure_not_on_runtime, keeping_other_tasks_running, runtime,
};
use crate::types::*;
use crate::wait_result::{guarded_write, keep, WritePanic, WRITE_PANIC_GUIDANCE};
use crate::{check_ptr, unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::wait_result::WaitEvidence;
use std::ptr;

// ---------------------------------------------------------------------------
// Managed identity lookup
// ---------------------------------------------------------------------------

/// Outcome of the layered [`platform_wallet_get_managed_identity`] lookup,
/// split out so the dual-error decision (dashpay/platform#4060, findings
/// `03ff842bd7d7` / `d7c06333de19`) is unit-testable without a fully-seeded
/// `PlatformWallet` fixture.
enum ManagedIdentityOutcome<T> {
    /// A present, live wallet manages the identity.
    Found(T),
    /// The `wallet_handle` no longer resolves to a live, managed wallet:
    /// either absent from `PLATFORM_WALLET_STORAGE` (the outer lookup miss) OR
    /// present as a handle but already removed from the shared `WalletManager`
    /// map (a `get_wallet_info` miss — a stale handle racing `removeWallet`,
    /// which clears the manager entry *before* destroying the handle). Both are
    /// real wallet failures and must surface as `ErrorInvalidHandle`, never be
    /// swallowed as "identity not managed".
    InvalidHandle,
    /// A valid, live wallet that simply does not manage the identity — the only
    /// outcome Kotlin's `translateManagedIdentityNotFoundToZero` turns into a
    /// zero handle.
    NotManaged,
}

/// Classify the nested lookup `Option` layers into the FFI result contract:
///  - outer  = `wallet_handle` presence in `PLATFORM_WALLET_STORAGE`,
///  - middle = `get_wallet_info` presence in the shared `WalletManager` map,
///  - inner  = `managed_identity` presence on that wallet.
///
/// The two distinct `None`-producing failures (handle absent, and wallet
/// removed from the manager map) must NOT collapse into `NotManaged` — see
/// [`ManagedIdentityOutcome`]. Pure and generic so both error arms are directly
/// unit-testable.
fn classify_managed_identity_outcome<T>(
    outcome: Option<Option<Option<T>>>,
) -> ManagedIdentityOutcome<T> {
    match outcome {
        None | Some(None) => ManagedIdentityOutcome::InvalidHandle,
        Some(Some(None)) => ManagedIdentityOutcome::NotManaged,
        Some(Some(Some(managed))) => ManagedIdentityOutcome::Found(managed),
    }
}

/// Look up the live [`ManagedIdentity`](platform_wallet::ManagedIdentity)
/// for `identity_id` under `wallet_handle` and return a fresh handle
/// into the shared `MANAGED_IDENTITY_STORAGE`.
///
/// The returned handle is a *snapshot clone* — it doesn't track
/// further mutations on the Rust-side live identity. Call again
/// after each mutation (e.g. after a sync round) to pick up fresh
/// state. Release via [`crate::managed_identity_destroy`].
///
/// This wraps `WalletManager::get_wallet_info(...).identity_manager
/// .managed_identity(...)` so callers on the new
/// `ManagedPlatformWallet` / `PlatformWallet` path can read
/// `ManagedIdentity` fields (contact requests, established contacts,
/// DPNS names, etc.) without spinning up a separate
/// `IdentityManager` handle.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_get_managed_identity(
    wallet_handle: Handle,
    identity_id: *const u8,
    out_managed_identity_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    check_ptr!(out_managed_identity_handle);
    let id = unwrap_result_or_return!(unsafe { read_identifier(identity_id) });

    // THREE distinct outcomes must stay distinct — they must NOT collapse into
    // one `NotFound` (dashpay/platform#4060, finding 03ff842bd7d7). Using `?`
    // inside the closure previously folded the `get_wallet_info` miss into the
    // same closure-`None` as the `managed_identity` miss, so a wallet removed
    // from the manager map (but not yet handle-destroyed) reported as "identity
    // not managed". `.map()` keeps the `get_wallet_info` presence in its own
    // layer instead:
    //   outer `None`           -> handle absent from PLATFORM_WALLET_STORAGE
    //   `Some(None)`           -> handle live, wallet REMOVED from the manager map
    //                             (a stale handle racing `removeWallet`)
    //   `Some(Some(None))`     -> valid live wallet, identity not managed
    //   `Some(Some(Some(mi)))` -> found
    // Kotlin's `translateManagedIdentityNotFoundToZero` (Dashpay.kt) turns ONLY
    // `NotFound` into a zero handle, so the two handle-invalid cases must surface
    // as `ErrorInvalidHandle` and never masquerade as an empty (zero-balance)
    // unmanaged identity. See [`classify_managed_identity_outcome`].
    let outcome = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let wm = wallet.wallet_manager().blocking_read();
        wm.get_wallet_info(&wallet.wallet_id())
            .map(|info| info.identity_manager.managed_identity(&id).cloned())
    });
    let managed = match classify_managed_identity_outcome(outcome) {
        ManagedIdentityOutcome::Found(managed) => managed,
        ManagedIdentityOutcome::InvalidHandle => {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidHandle,
                format!("platform wallet handle {wallet_handle} is not backed by a live wallet"),
            );
        }
        ManagedIdentityOutcome::NotManaged => {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::NotFound,
                format!("wallet {wallet_handle} does not manage the requested identity"),
            );
        }
    };
    unsafe { *out_managed_identity_handle = MANAGED_IDENTITY_STORAGE.insert(managed) };
    PlatformWalletFFIResult::ok()
}

// ---------------------------------------------------------------------------
// Array helpers
// ---------------------------------------------------------------------------

/// Heap-allocated array of `Handle` values. Returned by
/// [`platform_wallet_sync_contact_requests`] /
/// [`platform_wallet_fetch_sent_contact_requests`]; released via
/// [`platform_wallet_contact_request_handle_array_free`].
#[repr(C)]
pub struct ContactRequestHandleArray {
    pub handles: *mut Handle,
    pub count: usize,
}

impl ContactRequestHandleArray {
    /// Construct an empty array (null pointer, zero count).
    pub fn empty() -> Self {
        Self {
            handles: std::ptr::null_mut(),
            count: 0,
        }
    }

    /// Copy a slice of contact requests into the global handle storage.
    pub(crate) fn from_requests(requests: Vec<ContactRequest>) -> Self {
        if requests.is_empty() {
            return Self::empty();
        }
        let mut handles: Vec<Handle> = Vec::with_capacity(requests.len());
        for req in requests {
            handles.push(CONTACT_REQUEST_STORAGE.insert(req));
        }
        let count = handles.len();
        let boxed = handles.into_boxed_slice();
        let ptr = Box::into_raw(boxed) as *mut Handle;
        Self {
            handles: ptr,
            count,
        }
    }
}

/// Release an array previously returned by
/// [`platform_wallet_sync_contact_requests`] or
/// [`platform_wallet_fetch_sent_contact_requests`]. Does NOT free
/// the individual `ContactRequest` handles — they stay valid in
/// `CONTACT_REQUEST_STORAGE` so the caller can continue reading
/// fields off them via the existing `contact_request_get_*` FFI.
/// Use [`crate::contact_request_destroy`] to release a handle when
/// done with it.
///
/// Pointer-only signature: by-value `ContactRequestHandleArray`
/// (a 16-byte aggregate) sat at the AAPCS64 / Swift-ABI cliff.
/// Pass `&mut array`; on return the buffer is freed and the
/// fields are reset to a safe empty state so a double-free no-ops.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_contact_request_handle_array_free(
    array: *mut ContactRequestHandleArray,
) {
    if array.is_null() {
        return;
    }
    let array = unsafe { &mut *array };
    if array.handles.is_null() || array.count == 0 {
        return;
    }
    let slice = unsafe { std::slice::from_raw_parts_mut(array.handles, array.count) };
    let _ = unsafe { Box::from_raw(slice as *mut [Handle]) };
    array.handles = std::ptr::null_mut();
    array.count = 0;
}

// ---------------------------------------------------------------------------
// Sync received contact requests from Platform
// ---------------------------------------------------------------------------

/// Fetch and apply received contact requests for every managed
/// identity on the wallet. Returns an array of handles pointing at
/// the newly-discovered incoming requests (the ones that weren't
/// already in local state). Release the array via
/// [`platform_wallet_contact_request_handle_array_free`]; release
/// each handle via [`crate::contact_request_destroy`].
///
/// It fails only when not one identity could be read from Platform. A read
/// that missed some succeeds and does not say so:
/// [`crate::platform_wallet_sync_contact_requests_reporting`] does.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_sync_contact_requests(
    wallet_handle: Handle,
    out_array: *mut ContactRequestHandleArray,
) -> PlatformWalletFFIResult {
    check_ptr!(out_array);
    // Publish an FFI-safe sentinel before any fallible work so every early
    // return leaves `*out_array` well-defined — a caller that runs symmetric
    // cleanup-on-error then feeds an empty (null, 0) array into
    // `platform_wallet_contact_request_handle_array_free`, never stale stack
    // bytes.
    unsafe { *out_array = ContactRequestHandleArray::empty() };

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity = wallet.identity().clone();
        block_on_worker(async move { identity.dashpay().sync_contact_requests().await })
    });
    let result = unwrap_option_or_return!(option);
    let list = unwrap_result_or_return!(result);
    unsafe { *out_array = ContactRequestHandleArray::from_requests(list) };
    PlatformWalletFFIResult::ok()
}

// ---------------------------------------------------------------------------
// Send / accept contact request — external-signer variants
// ---------------------------------------------------------------------------

/// `intent` of the sends of DashPay's older contact request types
/// ([`platform_wallet_send_contact_request_with_signer`],
/// [`platform_wallet_send_contact_request_from_qr`] and
/// `platform_wallet_manager_send_private_contact_request`): the first request to
/// the contact. One the sender already sent them, of any type and from any
/// device, is the answer, and nothing is published or paid.
pub const CONTACT_REQUEST_INTENT_FIRST: u8 = 0;
/// `intent` of the same sends: another request, after the one the wallet knows
/// of, as the repair for a contact whose payments do not arrive. It is published
/// or paid again. It carries the same Core key as the one before it; only the
/// shielded address in it is new. One that was sent meanwhile, by another device
/// or by a call whose answer was lost, is the answer, and nothing is published or
/// paid.
pub const CONTACT_REQUEST_INTENT_AGAIN: u8 = 1;

/// `out_outcome` of the same sends: this call sent the request.
pub const CONTACT_REQUEST_OUTCOME_SENT: u8 = 0;
/// `out_outcome` of the same sends: this request was sent before, by this wallet
/// or another device with its phrase, and can be of another type than the one
/// asked for. Nothing was published or paid. Either intent can end so.
pub const CONTACT_REQUEST_OUTCOME_ALREADY_SENT: u8 = 1;

/// The intent a host gave as `intent`, or `ErrorInvalidParameter` for a number
/// that is none.
pub(crate) fn read_contact_request_intent(
    intent: u8,
) -> Result<ContactRequestIntent, PlatformWalletFFIResult> {
    match intent {
        CONTACT_REQUEST_INTENT_FIRST => Ok(ContactRequestIntent::First),
        CONTACT_REQUEST_INTENT_AGAIN => Ok(ContactRequestIntent::Again),
        unknown => Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!("unknown contact request intent {unknown}"),
        )),
    }
}

/// `reason` of a [`MissingShieldedAddressFFI`]: there is nothing to say. The request the call sent
/// carries the address, or the call sent none, or it failed.
pub const MISSING_SHIELDED_ADDRESS_NONE: u8 = 0;
/// The network's contact requests do not carry one yet.
pub const MISSING_SHIELDED_ADDRESS_NETWORK_DOES_NOT_CARRY_IT: u8 = 1;
/// This library was built without shielded support.
pub const MISSING_SHIELDED_ADDRESS_BUILT_WITHOUT_SHIELDED: u8 = 2;
/// The wallet's shielded side was not set up when the request was sent
/// (`platform_wallet_manager_bind_shielded`).
pub const MISSING_SHIELDED_ADDRESS_SHIELDED_NOT_SET_UP: u8 = 3;
/// The wallet could not prove that the identity is its own.
pub const MISSING_SHIELDED_ADDRESS_IDENTITY_NOT_PROVED: u8 = 4;
/// The identity moved to another index in the wallet while the address was derived.
pub const MISSING_SHIELDED_ADDRESS_IDENTITY_CHANGED: u8 = 5;
/// The identity's index is past the ones that have a shielded account.
pub const MISSING_SHIELDED_ADDRESS_NO_SHIELDED_ACCOUNT: u8 = 6;
/// The user did not want the contact to get one (`leave_out_shielded_address`).
pub const MISSING_SHIELDED_ADDRESS_NOT_WANTED: u8 = 7;

/// Why the contact request a call sent, a reply included, carries no shielded address of its sender:
/// the contact then has none of the sender's to pay them at privately. The request was sent all the
/// same.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MissingShieldedAddressFFI {
    /// One of the `MISSING_SHIELDED_ADDRESS_*` values.
    pub reason: u8,
    /// Whether there is nothing to tell the user, as that is so for every request this wallet sends,
    /// on this network and with this library, or is what they asked for
    /// (`MissingShieldedAddress::is_expected`). `false` where `reason` is
    /// `MISSING_SHIELDED_ADDRESS_NONE`.
    pub is_expected: bool,
}

impl From<Option<MissingShieldedAddress>> for MissingShieldedAddressFFI {
    fn from(missing: Option<MissingShieldedAddress>) -> Self {
        let Some(missing) = missing else {
            return Self::default();
        };
        let reason = match missing {
            MissingShieldedAddress::NetworkDoesNotCarryIt => {
                MISSING_SHIELDED_ADDRESS_NETWORK_DOES_NOT_CARRY_IT
            }
            MissingShieldedAddress::BuiltWithoutShielded => {
                MISSING_SHIELDED_ADDRESS_BUILT_WITHOUT_SHIELDED
            }
            MissingShieldedAddress::ShieldedNotSetUp => {
                MISSING_SHIELDED_ADDRESS_SHIELDED_NOT_SET_UP
            }
            MissingShieldedAddress::IdentityNotProved => {
                MISSING_SHIELDED_ADDRESS_IDENTITY_NOT_PROVED
            }
            MissingShieldedAddress::IdentityChanged => MISSING_SHIELDED_ADDRESS_IDENTITY_CHANGED,
            MissingShieldedAddress::NoShieldedAccount => {
                MISSING_SHIELDED_ADDRESS_NO_SHIELDED_ACCOUNT
            }
            MissingShieldedAddress::NotWanted => MISSING_SHIELDED_ADDRESS_NOT_WANTED,
        };
        Self {
            reason,
            is_expected: missing.is_expected(),
        }
    }
}

/// The choice a host gave as `leave_out_shielded_address`.
pub(crate) fn shielded_address_choice(leave_out_shielded_address: bool) -> ShieldedAddressChoice {
    if leave_out_shielded_address {
        ShieldedAddressChoice::LeaveOut
    } else {
        ShieldedAddressChoice::Give
    }
}

/// What a panic in [`platform_wallet_send_contact_request_with_signer`], in either of its forms,
/// is reported under ([`guarded_write`]).
pub(crate) const SEND_CONTACT_REQUEST_OPERATION: &str =
    "platform_wallet_send_contact_request_with_signer";
/// What a panic in [`platform_wallet_send_contact_request_from_qr`], in either of its forms, is
/// reported under ([`guarded_write`]).
pub(crate) const SEND_CONTACT_REQUEST_FROM_CODE_OPERATION: &str =
    "platform_wallet_send_contact_request_from_qr";
/// What a panic in [`platform_wallet_accept_contact_request_with_signer`], in either of its
/// forms, is reported under ([`guarded_write`]).
pub(crate) const ACCEPT_CONTACT_REQUEST_OPERATION: &str =
    "platform_wallet_accept_contact_request_with_signer";

/// Hands `outcome` to the host: the request as a handle, which outcome it is, and why the request
/// that was sent carries no shielded address.
///
/// # Safety
/// The pointers must be valid and writable.
pub(crate) unsafe fn hand_out_contact_request(
    outcome: ContactRequestOutcome,
    out_request_handle: *mut Handle,
    out_outcome: *mut u8,
    out_missing_address: *mut MissingShieldedAddressFFI,
) {
    let (request, number, missing) = match outcome {
        ContactRequestOutcome::Sent {
            request,
            missing_shielded_address,
        } => (
            request,
            CONTACT_REQUEST_OUTCOME_SENT,
            missing_shielded_address,
        ),
        ContactRequestOutcome::AlreadySent(request) => {
            (request, CONTACT_REQUEST_OUTCOME_ALREADY_SENT, None)
        }
    };
    unsafe {
        *out_request_handle = CONTACT_REQUEST_STORAGE.insert(request);
        *out_outcome = number;
        *out_missing_address = missing.into();
    }
}

/// The end both forms of a public contact request send share, once the wallet answered. A send
/// that succeeded keeps the evidence of its wait first, where it is wanted, and then hands out the
/// request ([`hand_out_contact_request`]). One that failed hands out nothing: the out pointers stay
/// as the export reset them, and no evidence is kept.
///
/// # Safety
/// The out pointers must be valid and writable.
pub(crate) unsafe fn kept_contact_request(
    evidence: &mut WaitEvidence,
    sent: Result<Written<ContactRequestOutcome>, PlatformWalletError>,
    out_request_handle: *mut Handle,
    out_outcome: *mut u8,
    out_missing_address: *mut MissingShieldedAddressFFI,
) -> PlatformWalletFFIResult {
    let outcome = keep(evidence, unwrap_result_or_return!(sent));
    unsafe {
        hand_out_contact_request(
            outcome,
            out_request_handle,
            out_outcome,
            out_missing_address,
        )
    };
    PlatformWalletFFIResult::ok()
}

/// The end every form of an accept with a reply of DashPay's older types shares, once the wallet
/// answered. An accept that succeeded keeps the evidence of its reply's wait first, where it is
/// wanted, and then hands out the contact ([`hand_out_accepted_contact`]). One that failed hands
/// out nothing and keeps no evidence: the error is the caller's to report.
///
/// # Safety
/// The out pointers must be valid and writable.
pub(crate) unsafe fn kept_accepted_contact(
    evidence: &mut WaitEvidence,
    accepted: Written<AcceptedContactRequest>,
    out_established_handle: *mut Handle,
    out_missing_address: *mut MissingShieldedAddressFFI,
) -> PlatformWalletFFIResult {
    let accepted = keep(evidence, accepted);
    unsafe { hand_out_accepted_contact(accepted, out_established_handle, out_missing_address) };
    PlatformWalletFFIResult::ok()
}

/// Hands an accept with a reply of DashPay's older types to the host: the contact as a handle, and
/// why the reply that was sent carries no shielded address.
///
/// # Safety
/// The pointers must be valid and writable.
pub(crate) unsafe fn hand_out_accepted_contact(
    accepted: AcceptedContactRequest,
    out_established_handle: *mut Handle,
    out_missing_address: *mut MissingShieldedAddressFFI,
) {
    let AcceptedContactRequest {
        contact,
        missing_shielded_address,
    } = accepted;
    unsafe {
        *out_established_handle = ESTABLISHED_CONTACT_STORAGE.insert(contact);
        *out_missing_address = missing_shielded_address.into();
    }
}

/// Send a contact request to `recipient_id` using an
/// externally-supplied signer for the document state-transition.
///
/// All the usual parameters (key indices, account index, ECDH
/// inputs) are resolved internally by the Rust side from the
/// sender's local `ManagedIdentity`. Optional:
/// - `account_label`: a NUL-terminated UTF-8 string, or null. The
///   label is encrypted by the SDK.
/// - `auto_accept_proof` / `auto_accept_proof_len`: optional byte
///   slice; pass `(null, 0)` to omit.
///
/// `intent` is one of the `CONTACT_REQUEST_INTENT_*` values, and the user's to
/// say. Where the wallet cannot read what the sender sent before, the call is
/// refused as `NotSent`.
///
/// `leave_out_shielded_address` is the user's to say too: `true` where this
/// contact is not to get a shielded address to pay the sender at. A repeated
/// request then takes away the one an earlier request gave them.
///
/// Returns the request the contact has as a handle into
/// `CONTACT_REQUEST_STORAGE` via `out_request_handle`, and one of the
/// `CONTACT_REQUEST_OUTCOME_*` values via `out_outcome`: only that says whether
/// this call sent it. On an error the handle is null and `out_outcome` is as the
/// caller set it. Release the handle via
/// [`crate::contact_request_destroy`]. `out_missing_address` says why the
/// request this call sent carries no shielded address of the sender
/// ([`MissingShieldedAddressFFI`]). `signer_handle` must be a
/// valid, non-destroyed handle produced by
/// `dash_sdk_signer_create_with_ctx`; caller retains ownership.
///
/// `core_signer_handle` is the wallet-HD resolver signer (the same handle the
/// drain takes): the Rust side derives the friendship xpub, the ECDH shared
/// secret, and the DIP-15 `accountReference` through it, so no resident seed is
/// needed and watch-only / external-signable wallets work. Where the wallet's
/// shielded side is bound and the sender's shielded account is not, as for an
/// identity registered or found since, the account is bound first with the
/// viewing key derived through it, so the request carries the shielded address.
/// Caller retains ownership of both handles for the duration of the call.
///
/// # Safety
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle`.
/// - `out_request_handle`, `out_outcome` and `out_missing_address` must be valid,
///   writable pointers.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_send_contact_request_with_signer(
    wallet_handle: Handle,
    sender_identity_id: *const u8,
    recipient_identity_id: *const u8,
    intent: u8,
    leave_out_shielded_address: bool,
    account_label: *const c_char,
    auto_accept_proof: *const u8,
    auto_accept_proof_len: usize,
    signer_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_request_handle: *mut Handle,
    out_outcome: *mut u8,
    out_missing_address: *mut MissingShieldedAddressFFI,
) -> PlatformWalletFFIResult {
    guarded_write(
        SEND_CONTACT_REQUEST_OPERATION,
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            send_contact_request(
                wallet_handle,
                sender_identity_id,
                recipient_identity_id,
                intent,
                leave_out_shielded_address,
                account_label,
                auto_accept_proof,
                auto_accept_proof_len,
                signer_handle,
                core_signer_handle,
                out_request_handle,
                out_outcome,
                out_missing_address,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_send_contact_request_with_signer`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// The request is one state transition, `dashpay_contact_request`. With
/// `CONTACT_REQUEST_OUTCOME_SENT` the evidence is what the wait for it established. With
/// `CONTACT_REQUEST_OUTCOME_ALREADY_SENT` this call sent nothing: the step carries
/// `earlier_result_adopted` where a proved read of this call returned the very request the call
/// hands out (the same sender, recipient, account reference and kind), and the evidence is
/// `{"steps": []}` where the wallet only tracked that request as sent already.
/// Empty steps say that this call holds no result of a wait, and no more: never that nothing
/// was sent, and not that any call waited for the request.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_send_contact_request_with_signer_with_wait_result(
    wallet_handle: Handle,
    sender_identity_id: *const u8,
    recipient_identity_id: *const u8,
    intent: u8,
    leave_out_shielded_address: bool,
    account_label: *const c_char,
    auto_accept_proof: *const u8,
    auto_accept_proof_len: usize,
    signer_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_request_handle: *mut Handle,
    out_outcome: *mut u8,
    out_missing_address: *mut MissingShieldedAddressFFI,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SEND_CONTACT_REQUEST_OPERATION,
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            send_contact_request(
                wallet_handle,
                sender_identity_id,
                recipient_identity_id,
                intent,
                leave_out_shielded_address,
                account_label,
                auto_accept_proof,
                auto_accept_proof_len,
                signer_handle,
                core_signer_handle,
                out_request_handle,
                out_outcome,
                out_missing_address,
                evidence,
            )
        },
    )
}

/// What both forms of [`platform_wallet_send_contact_request_with_signer`] do: the send, with the
/// evidence of its wait kept in `evidence`.
///
/// # Safety
/// As for [`platform_wallet_send_contact_request_with_signer`].
#[allow(clippy::too_many_arguments)]
unsafe fn send_contact_request(
    wallet_handle: Handle,
    sender_identity_id: *const u8,
    recipient_identity_id: *const u8,
    intent: u8,
    leave_out_shielded_address: bool,
    account_label: *const c_char,
    auto_accept_proof: *const u8,
    auto_accept_proof_len: usize,
    signer_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_request_handle: *mut Handle,
    out_outcome: *mut u8,
    out_missing_address: *mut MissingShieldedAddressFFI,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_request_handle);
    unsafe { *out_request_handle = NULL_HANDLE };
    check_ptr!(out_outcome);
    check_ptr!(out_missing_address);
    unsafe { *out_missing_address = MissingShieldedAddressFFI::default() };
    check_ptr!(signer_handle);
    check_ptr!(core_signer_handle);
    let intent = unwrap_result_or_return!(read_contact_request_intent(intent));

    let sender = unwrap_result_or_return!(read_identifier(sender_identity_id));
    let recipient = unwrap_result_or_return!(read_identifier(recipient_identity_id));
    let label = if account_label.is_null() {
        None
    } else {
        Some(unwrap_result_or_return!(CStr::from_ptr(account_label).to_str()).to_string())
    };
    let proof = match read_auto_accept_proof(auto_accept_proof, auto_accept_proof_len) {
        Ok(proof) => proof,
        Err(result) => return result,
    };

    let signer_addr = signer_handle as usize;
    let core_signer_addr = core_signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity = wallet.identity().clone();
        let wallet_id = wallet.wallet_id();
        let network = wallet.network();
        // SAFETY: same lifetime contract as the drain FFI — the caller pins
        // both handles for the duration of this call.
        let provider = unsafe {
            resolver_contact_crypto_provider(
                core_signer_addr as *mut MnemonicResolverHandle,
                wallet_id,
                network,
            )
        };
        block_on_worker(async move {
            let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
            identity
                .dashpay()
                .send_contact_request_with_external_signer(
                    &sender,
                    &recipient,
                    intent,
                    shielded_address_choice(leave_out_shielded_address),
                    label,
                    platform_wallet::AutoAcceptProofSource::from_option(proof),
                    signer,
                    &provider,
                )
                .await
        })
    });
    let sent = unwrap_option_or_return!(option);
    unsafe {
        kept_contact_request(
            evidence,
            sent,
            out_request_handle,
            out_outcome,
            out_missing_address,
        )
    }
}

/// Copy an optional auto-accept proof from `(ptr, len)`; `(null, 0)` omits it.
///
/// Defense-in-depth: the copy is bounded at the DIP-15 auto-accept proof
/// ceiling (102 bytes) BEFORE allocating, so a malformed binding or a hostile
/// (ptr, len) pair can't force an oversized allocation. The SDK re-validates
/// the exact 38..=102 range after this.
///
/// # Safety
/// A non-null `ptr` must point to `len` readable bytes.
pub(crate) unsafe fn read_auto_accept_proof(
    ptr: *const u8,
    len: usize,
) -> Result<Option<Vec<u8>>, PlatformWalletFFIResult> {
    if ptr.is_null() || len == 0 {
        return Ok(None);
    }
    if len > 102 {
        return Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!("auto_accept_proof length {len} exceeds the DIP-15 maximum of 102 bytes"),
        ));
    }
    Ok(Some(std::slice::from_raw_parts(ptr, len).to_vec()))
}

/// Send a public contact request from a scanned contact code
/// (`dash:?du=<username>&dapk=<key_blob>`), where the route names DashPay's older
/// types for it (`CONTACT_REQUEST_ROUTE_CLASSICAL`). Resolves the code's
/// username to the owner's identity and asks the route again. A request that has
/// to go another way is refused (`ErrorInvalidParameter`, `NotSent`):
/// `platform_wallet_manager_send_private_contact_request_v2_from_code` sends the
/// one through a key exchange.
///
/// From a code that holds a key for the older types the request carries a proof
/// that it came from the code. From one that holds a key for requests through a
/// key exchange it is sent without: `contact_request_has_contact_code_proof`
/// tells which it was. `intent`, `leave_out_shielded_address`,
/// `out_request_handle`, `out_outcome` and `out_missing_address` are as for
/// [`platform_wallet_send_contact_request_with_signer`]; a request already sent is
/// returned as it was sent, with or without a proof.
///
/// # Safety
/// - `sender_identity_id` must point to 32 readable bytes.
/// - `uri` must be a valid NUL-terminated UTF-8 C string.
/// - `signer_handle` / `core_signer_handle` must be valid, non-destroyed handles
///   (the caller pins both for the duration of this call).
/// - `out_request_handle`, `out_outcome` and `out_missing_address` must be valid,
///   writable pointers.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_send_contact_request_from_qr(
    wallet_handle: Handle,
    sender_identity_id: *const u8,
    uri: *const c_char,
    intent: u8,
    leave_out_shielded_address: bool,
    signer_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_request_handle: *mut Handle,
    out_outcome: *mut u8,
    out_missing_address: *mut MissingShieldedAddressFFI,
) -> PlatformWalletFFIResult {
    guarded_write(
        SEND_CONTACT_REQUEST_FROM_CODE_OPERATION,
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            send_contact_request_from_code(
                wallet_handle,
                sender_identity_id,
                uri,
                intent,
                leave_out_shielded_address,
                signer_handle,
                core_signer_handle,
                out_request_handle,
                out_outcome,
                out_missing_address,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_send_contact_request_from_qr`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// The evidence is as for [`platform_wallet_send_contact_request_with_signer_with_wait_result`].
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_send_contact_request_from_qr_with_wait_result(
    wallet_handle: Handle,
    sender_identity_id: *const u8,
    uri: *const c_char,
    intent: u8,
    leave_out_shielded_address: bool,
    signer_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_request_handle: *mut Handle,
    out_outcome: *mut u8,
    out_missing_address: *mut MissingShieldedAddressFFI,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        SEND_CONTACT_REQUEST_FROM_CODE_OPERATION,
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            send_contact_request_from_code(
                wallet_handle,
                sender_identity_id,
                uri,
                intent,
                leave_out_shielded_address,
                signer_handle,
                core_signer_handle,
                out_request_handle,
                out_outcome,
                out_missing_address,
                evidence,
            )
        },
    )
}

/// What both forms of [`platform_wallet_send_contact_request_from_qr`] do: the send, with the
/// evidence of its wait kept in `evidence`.
///
/// # Safety
/// As for [`platform_wallet_send_contact_request_from_qr`].
#[allow(clippy::too_many_arguments)]
unsafe fn send_contact_request_from_code(
    wallet_handle: Handle,
    sender_identity_id: *const u8,
    uri: *const c_char,
    intent: u8,
    leave_out_shielded_address: bool,
    signer_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_request_handle: *mut Handle,
    out_outcome: *mut u8,
    out_missing_address: *mut MissingShieldedAddressFFI,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_request_handle);
    unsafe { *out_request_handle = NULL_HANDLE };
    check_ptr!(out_outcome);
    check_ptr!(out_missing_address);
    unsafe { *out_missing_address = MissingShieldedAddressFFI::default() };
    check_ptr!(uri);
    check_ptr!(signer_handle);
    check_ptr!(core_signer_handle);
    let intent = unwrap_result_or_return!(read_contact_request_intent(intent));

    let sender = unwrap_result_or_return!(read_identifier(sender_identity_id));
    let uri = unwrap_result_or_return!(CStr::from_ptr(uri).to_str()).to_string();
    let signer_addr = signer_handle as usize;
    let core_signer_addr = core_signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity = wallet.identity().clone();
        let wallet_id = wallet.wallet_id();
        let network = wallet.network();
        // SAFETY: same lifetime contract as the send FFI — the caller pins both
        // handles for the duration of this call.
        let provider = unsafe {
            resolver_contact_crypto_provider(
                core_signer_addr as *mut MnemonicResolverHandle,
                wallet_id,
                network,
            )
        };
        block_on_worker(async move {
            let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
            identity
                .dashpay()
                .send_contact_request_from_qr(
                    &sender,
                    &uri,
                    intent,
                    shielded_address_choice(leave_out_shielded_address),
                    signer,
                    &provider,
                )
                .await
        })
    });
    let sent = unwrap_option_or_return!(option);
    unsafe {
        kept_contact_request(
            evidence,
            sent,
            out_request_handle,
            out_outcome,
            out_missing_address,
        )
    }
}

/// Write to `out_username` the username a scanned contact code names
/// (`dash:?du=<username>&dapk=<key_blob>`), for a host to show and look up
/// before anything is sent (`contact_code_username`). It signs, sends and looks
/// up nothing, and needs no wallet.
///
/// A text that is no contact code, or one whose key does not read, is an error,
/// and [`platform_wallet_send_contact_request_from_qr`] refuses the same ones.
/// The message says what is wrong and holds nothing of the key.
///
/// Release the string with `platform_wallet_string_free`. `out_username` is
/// reset to null first.
///
/// # Safety
/// - `code` must be a valid NUL-terminated UTF-8 C string.
/// - `out_username` must be a valid, writable pointer.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_contact_code_username(
    code: *const c_char,
    out_username: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    check_ptr!(out_username);
    unsafe { *out_username = std::ptr::null_mut() };
    check_ptr!(code);
    let code = unwrap_result_or_return!(unsafe { CStr::from_ptr(code) }.to_str());
    let username = unwrap_result_or_return!(contact_code_username(code));
    // Read from a C string, it holds no NUL
    let username = unwrap_result_or_return!(CString::new(username));
    unsafe { *out_username = username.into_raw() };
    PlatformWalletFFIResult::ok()
}

/// [`platform_wallet_contact_code_kind`]: the code holds a key for DashPay's
/// older request types, as those of every release before 5.2 do.
pub const CONTACT_CODE_KIND_OLDER_REQUEST: u8 = 1;
/// [`platform_wallet_contact_code_kind`]: the code holds a key for a request
/// through a key exchange.
pub const CONTACT_CODE_KIND_KEY_EXCHANGE_REQUEST: u8 = 2;

/// Write to `out_kind` which kind of contact request a scanned contact code holds
/// a key for (`contact_code_kind`): one of the `CONTACT_CODE_KIND_*` values. It
/// does not say which kind a request to its owner goes as: that is
/// [`platform_wallet_get_contact_request_route`](crate::platform_wallet_get_contact_request_route)'s.
/// Where the two differ, the request carries no proof that it came from the code.
///
/// It reads the code as [`platform_wallet_contact_code_username`] does, with the
/// same errors, and needs no wallet. `out_kind` is reset to 0 first, which is
/// neither value.
///
/// # Safety
/// - `code` must be a valid NUL-terminated UTF-8 C string.
/// - `out_kind` must be a valid, writable pointer.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_contact_code_kind(
    code: *const c_char,
    out_kind: *mut u8,
) -> PlatformWalletFFIResult {
    check_ptr!(out_kind);
    unsafe { *out_kind = 0 };
    check_ptr!(code);
    let code = unwrap_result_or_return!(unsafe { CStr::from_ptr(code) }.to_str());
    let kind = unwrap_result_or_return!(contact_code_kind(code));
    unsafe { *out_kind = code_kind_number(kind) };
    PlatformWalletFFIResult::ok()
}

/// Accept an incoming contact request using an externally-supplied
/// signer for the reciprocal request's document state-transition.
///
/// Sends a reciprocal request back to the sender via the supplied
/// `signer_handle` and returns a handle into
/// `ESTABLISHED_CONTACT_STORAGE` pointing at the newly-established
/// contact. Release via [`crate::established_contact_destroy`].
/// `leave_out_shielded_address` is for the reply, as for
/// [`platform_wallet_send_contact_request_with_signer`].
/// `out_missing_address` says why the reply this call sent carries no shielded
/// address of the accepting identity ([`MissingShieldedAddressFFI`]); a reply that
/// was sent before is adopted, and nothing is said of it.
///
/// `request_handle` must be a live handle from
/// `CONTACT_REQUEST_STORAGE` (typically obtained via
/// `managed_identity_get_incoming_contact_request` or
/// [`platform_wallet_sync_contact_requests`]). `core_signer_handle` is the
/// wallet-HD resolver signer (as for
/// [`platform_wallet_send_contact_request_with_signer`]): the reciprocal send
/// and the external-account registration source all key material through it, so
/// no resident seed is needed.
///
/// # Safety
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_accept_contact_request_with_signer(
    wallet_handle: Handle,
    request_handle: Handle,
    leave_out_shielded_address: bool,
    signer_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_established_handle: *mut Handle,
    out_missing_address: *mut MissingShieldedAddressFFI,
) -> PlatformWalletFFIResult {
    guarded_write(
        ACCEPT_CONTACT_REQUEST_OPERATION,
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            accept_contact_request(
                wallet_handle,
                request_handle,
                leave_out_shielded_address,
                signer_handle,
                core_signer_handle,
                out_established_handle,
                out_missing_address,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_accept_contact_request_with_signer`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// An accept sends one state transition at most, its reply, `dashpay_contact_request`: the
/// evidence is what the wait for it established, or `earlier_result_adopted` on that step where
/// this call found the reply on Platform with a proved read. An accept that sent no reply,
/// because the wallet tracked one already, hands out `{"steps": []}`: this call holds no result
/// of a wait. That does not say that no reply was sent, nor that any call waited for it.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_accept_contact_request_with_signer_with_wait_result(
    wallet_handle: Handle,
    request_handle: Handle,
    leave_out_shielded_address: bool,
    signer_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_established_handle: *mut Handle,
    out_missing_address: *mut MissingShieldedAddressFFI,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        ACCEPT_CONTACT_REQUEST_OPERATION,
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            accept_contact_request(
                wallet_handle,
                request_handle,
                leave_out_shielded_address,
                signer_handle,
                core_signer_handle,
                out_established_handle,
                out_missing_address,
                evidence,
            )
        },
    )
}

/// What both forms of [`platform_wallet_accept_contact_request_with_signer`] do: the accept, with
/// the evidence of its reply's wait kept in `evidence`.
///
/// # Safety
/// As for [`platform_wallet_accept_contact_request_with_signer`].
#[allow(clippy::too_many_arguments)]
unsafe fn accept_contact_request(
    wallet_handle: Handle,
    request_handle: Handle,
    leave_out_shielded_address: bool,
    signer_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_established_handle: *mut Handle,
    out_missing_address: *mut MissingShieldedAddressFFI,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_established_handle);
    check_ptr!(out_missing_address);
    unsafe { *out_missing_address = MissingShieldedAddressFFI::default() };
    check_ptr!(signer_handle);
    check_ptr!(core_signer_handle);

    let request_option = CONTACT_REQUEST_STORAGE.with_item(request_handle, |req| req.clone());
    let request = unwrap_option_or_return!(request_option);

    let signer_addr = signer_handle as usize;
    let core_signer_addr = core_signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity = wallet.identity().clone();
        let wallet_id = wallet.wallet_id();
        let network = wallet.network();
        // SAFETY: same lifetime contract as the drain FFI — the caller pins
        // both handles for the duration of this call.
        let provider = unsafe {
            resolver_contact_crypto_provider(
                core_signer_addr as *mut MnemonicResolverHandle,
                wallet_id,
                network,
            )
        };
        block_on_worker(async move {
            let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
            identity
                .dashpay()
                .accept_contact_request_with_external_signer(
                    &request,
                    shielded_address_choice(leave_out_shielded_address),
                    signer,
                    &provider,
                )
                .await
        })
    });
    let result = unwrap_option_or_return!(option);
    let accepted = unwrap_result_or_return!(result);
    unsafe {
        kept_accepted_contact(
            evidence,
            accepted,
            out_established_handle,
            out_missing_address,
        )
    }
}

// ---------------------------------------------------------------------------
// Ignore / un-ignore a contact sender (per-sender mute, local-only)
// ---------------------------------------------------------------------------

/// Ignore a contact sender (per-sender mute, = block, reversible).
///
/// Drops the sender's pending incoming request and records the sender as
/// ignored so the recurring sync sweep suppresses ALL of their requests
/// (including rotated ones) from the main pending list. Ignore is
/// **local-only** — no on-chain artifact (syncing it would leak who you
/// ignored); it is persisted through the changeset → SwiftData pipeline so
/// it survives a relaunch. Reverse with
/// [`platform_wallet_unignore_contact_sender`].
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_ignore_contact_sender(
    wallet_handle: Handle,
    our_identity_id: *const u8,
    contact_identity_id: *const u8,
) -> PlatformWalletFFIResult {
    let our_id = unwrap_result_or_return!(unsafe { read_identifier(our_identity_id) });
    let contact_id = unwrap_result_or_return!(unsafe { read_identifier(contact_identity_id) });

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity = wallet.identity().clone();
        block_on_worker(async move {
            identity
                .dashpay()
                .ignore_contact_sender(&our_id, &contact_id)
                .await
        })
    });
    let result = unwrap_option_or_return!(option);
    unwrap_result_or_return!(result);
    PlatformWalletFFIResult::ok()
}

/// Un-ignore a contact sender (reverse
/// [`platform_wallet_ignore_contact_sender`]).
///
/// Removes the sender from the ignore set AND rewinds the received
/// high-water cursor so the next sweep re-fetches the sender's on-chain
/// requests (otherwise the cursor has already passed them and they'd never
/// reappear). A no-op (returns OK) when the sender wasn't ignored.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_unignore_contact_sender(
    wallet_handle: Handle,
    our_identity_id: *const u8,
    contact_identity_id: *const u8,
) -> PlatformWalletFFIResult {
    let our_id = unwrap_result_or_return!(unsafe { read_identifier(our_identity_id) });
    let contact_id = unwrap_result_or_return!(unsafe { read_identifier(contact_identity_id) });

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity = wallet.identity().clone();
        block_on_worker(async move {
            identity
                .dashpay()
                .unignore_contact_sender(&our_id, &contact_id)
                .await
        })
    });
    let result = unwrap_option_or_return!(option);
    unwrap_result_or_return!(result);
    PlatformWalletFFIResult::ok()
}

// ---------------------------------------------------------------------------
// Fetch sent contact requests (query-side)
// ---------------------------------------------------------------------------

/// Query Platform for contact requests sent by `identity_id`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_fetch_sent_contact_requests(
    wallet_handle: Handle,
    identity_id: *const u8,
    out_array: *mut ContactRequestHandleArray,
) -> PlatformWalletFFIResult {
    check_ptr!(out_array);
    // Sentinel first: identifier parsing and the gRPC query below are both
    // fallible, so publish an empty array before them to keep every early
    // return FFI-safe for a cleanup-on-error caller.
    unsafe { *out_array = ContactRequestHandleArray::empty() };
    let id = unwrap_result_or_return!(unsafe { read_identifier(identity_id) });

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity = wallet.identity().clone();
        block_on_worker(async move { identity.dashpay().sent_contact_requests(&id).await })
    });
    let result = unwrap_option_or_return!(option);
    let list = unwrap_result_or_return!(result);
    unsafe { *out_array = ContactRequestHandleArray::from_requests(list) };
    PlatformWalletFFIResult::ok()
}

// ---------------------------------------------------------------------------
// Send payment
// ---------------------------------------------------------------------------

/// Reserve a contact Core address for a Platform or shielded withdrawal.
/// The address is durably consumed before success; callers must not reuse it.
/// It is one no earlier call returned while the contact watches such an address;
/// after that an earlier one is returned again, so an address does not identify
/// a payout.
/// This does not submit a payment or record payment history.
///
/// # Safety
/// - Identity pointers must each reference 32 readable bytes.
/// - `core_signer_handle` must remain valid throughout this synchronous call.
/// - `out_address` must point to writable pointer storage. On success, free
///   the returned string with `platform_wallet_string_free`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_reserve_dashpay_payment_address(
    wallet_handle: Handle,
    from_identity_id: *const u8,
    to_contact_identity_id: *const u8,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_address: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    check_ptr!(out_address);
    // Sentinel first, before any other fallible check, so every early return
    // leaves `*out_address` null for a cleanup-on-error caller.
    *out_address = std::ptr::null_mut();
    check_ptr!(core_signer_handle);
    let from_id = unwrap_result_or_return!(read_identifier(from_identity_id));
    let to_id = unwrap_result_or_return!(read_identifier(to_contact_identity_id));
    let signer_addr = core_signer_handle as usize;
    // Look the identity up under the registry guard, but wait outside it:
    // the reservation waits on the manager write lock, the contact-payment
    // gate, and the host store + flush, and a registry read guard held
    // across those would stall `platform_wallet_destroy` and, through
    // parking_lot's writer preference, every other registry reader.
    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        (
            wallet.identity().clone(),
            wallet.wallet_id(),
            wallet.network(),
        )
    });
    let (identity, wallet_id, network) = unwrap_option_or_return!(option);
    // SAFETY: `signer_addr` came from `core_signer_handle`, which the caller
    // pins alive for the duration of this synchronous call; the provider is
    // dropped when the worker task completes, before this call returns.
    let provider = unsafe {
        resolver_contact_crypto_provider(
            signer_addr as *mut MnemonicResolverHandle,
            wallet_id,
            network,
        )
    };
    let result = block_on_worker(async move {
        identity
            .dashpay()
            .reserve_payment_address(&from_id, &to_id, &provider)
            .await
    });
    let address = match result {
        Ok(address) => address,
        Err(e @ platform_wallet::PlatformWalletError::SeedMismatch { .. }) => {
            return PlatformWalletFFIResult::err_from_wallet_error(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                e.to_string(),
                &e,
            );
        }
        Err(e) => return e.into(),
    };
    let c_str = unwrap_result_or_return!(std::ffi::CString::new(address.to_string()));
    *out_address = c_str.into_raw();
    PlatformWalletFFIResult::ok()
}

/// Send a Dash payment from `from_identity_id` to `to_contact_identity_id`.
///
/// The funding inputs are signed through the supplied
/// [`MnemonicResolverHandle`] — the same vtable shape used by
/// [`crate::core_wallet::core_wallet_send_to_addresses`] — which the FFI
/// wraps in a [`MnemonicResolverCoreSigner`] for the lifetime of this call.
/// The wallet seed is never made resident; every signature is produced
/// inside the signer's atomic derive-and-sign step.
///
/// The payment is in the contact's payment history with its `memo` after a
/// success, and as pending after an unconfirmed outcome
/// (`ErrorTransactionBroadcastUnconfirmed`) if the wallet has the
/// transaction.
///
/// # Seed binding
///
/// The send begins by draining any deferred contact-crypto build for this
/// contact, which derives and registers contact accounts from whatever seed
/// the resolver resolves. That drain runs behind the same gate as
/// `platform_wallet_drain_pending_contact_crypto`: whenever there is drainable
/// work, the resolver is checked against this wallet's persisted BIP44
/// account-0 xpub first. A resolver mapped to a different wallet fails the
/// call with `ErrorInvalidParameter`, derives NOTHING, and leaves the queue
/// intact. Without the gate the wrong-seed contact account would be written
/// permanently (`register_contact_account` keys its existence check on the
/// contact pair, not the xpub) and the payment would then fail anyway on the
/// funding signatures — corruption first, error second.
///
/// # Safety
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle`. Ownership is retained by the caller —
///   this function does NOT destroy it.
/// - `out_fee_duffs` may be NULL to ignore the fee; when non-null it must
///   point to valid writable `u64` storage, written only on success.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_send_dashpay_payment(
    wallet_handle: Handle,
    from_identity_id: *const u8,
    to_contact_identity_id: *const u8,
    amount_duffs: u64,
    memo: *const c_char,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_txid: *mut [u8; 32],
    out_fee_duffs: *mut u64,
) -> PlatformWalletFFIResult {
    check_ptr!(core_signer_handle);
    check_ptr!(out_txid);

    let from_id = unwrap_result_or_return!(unsafe { read_identifier(from_identity_id) });
    let to_id = unwrap_result_or_return!(unsafe { read_identifier(to_contact_identity_id) });
    let memo_str: Option<String> = if memo.is_null() {
        None
    } else {
        Some(unwrap_result_or_return!(unsafe { CStr::from_ptr(memo) }.to_str()).to_string())
    };

    let signer_addr = core_signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity = wallet.identity().clone();
        let wallet_id = wallet.wallet_id();
        let network = wallet.network();
        // SAFETY: `signer_addr` came from `core_signer_handle`, which the
        // caller pinned alive for the duration of this call (see fn-level
        // safety doc). `MnemonicResolverCoreSigner` stores the handle as a
        // `usize` and is `Send + Sync`, so it can move into the worker task;
        // it is dropped when that task completes, before this call returns.
        let signer = unsafe {
            MnemonicResolverCoreSigner::new(
                signer_addr as *mut MnemonicResolverHandle,
                wallet_id,
                network,
            )
        };
        // Same resolver handle, wrapped as a `ContactCryptoProvider`, so
        // `send_payment` can drain a deferred external-account build for this
        // contact before resolving the account. Same lifetime contract as the
        // signer above (no new FFI surface).
        let provider = unsafe {
            resolver_contact_crypto_provider(
                signer_addr as *mut MnemonicResolverHandle,
                wallet_id,
                network,
            )
        };
        block_on_worker(async move {
            identity
                .dashpay()
                .send_payment(&from_id, &to_id, amount_duffs, memo_str, &signer, &provider)
                .await
        })
    });
    let result = unwrap_option_or_return!(option);
    // The send opens with the SEED-VERIFIED contact-crypto drain, so a
    // resolver mapped to a different wallet is refused here instead of
    // registering a wrong-seed contact account and only then failing on the
    // funding signatures. Reported with the same code the standalone verify
    // and the drain entry point use, so a host recognizes the wrong-seed
    // condition identically however it arrives.
    let (txid, _entry, fee_duffs) = match result {
        Ok(v) => v,
        Err(e @ platform_wallet::PlatformWalletError::SeedMismatch { .. }) => {
            return PlatformWalletFFIResult::err_from_wallet_error(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                e.to_string(),
                &e,
            );
        }
        Err(e) => return e.into(),
    };
    // Exact network fee of the broadcast transaction — Σ(selected input
    // values) − Σ(output values), computed by the transaction builder
    // itself since rust-dashcore#872, so a sub-dust change remainder
    // folded into the fee is reflected here. Nullable so callers that
    // don't care can pass NULL.
    if !out_fee_duffs.is_null() {
        unsafe { *out_fee_duffs = fee_duffs };
    }
    unsafe { *out_txid = txid_bytes(&txid) };
    PlatformWalletFFIResult::ok()
}

// ---------------------------------------------------------------------------
// Prepared (two-step) payment
// ---------------------------------------------------------------------------

/// A prepared contact payment together with the wallet it was prepared on,
/// held in `PREPARED_DASHPAY_PAYMENT_STORAGE` between prepare and
/// send / abandon. Keeping the wallet lets `free` release the inputs without
/// a wallet handle.
pub struct FFIPreparedDashPayPayment {
    pub(crate) wallet: std::sync::Arc<platform_wallet::PlatformWallet>,
    pub(crate) payment:
        platform_wallet::PreparedDashPayPayment<platform_wallet::broadcaster::SpvBroadcaster>,
}

/// Abandon `prepared` through the wallet it was prepared on.
fn abandon_prepared(prepared: FFIPreparedDashPayPayment) {
    let FFIPreparedDashPayPayment { wallet, payment } = prepared;
    block_on_worker(async move {
        wallet
            .identity()
            .dashpay()
            .abandon_prepared_payment(payment)
            .await
    });
}

/// Sign a Dash payment to an established contact WITHOUT broadcasting it,
/// so the host can show the exact network fee and total before the user
/// confirms.
///
/// Same funding, signing and seed-binding gate as
/// [`platform_wallet_send_dashpay_payment`]. On success `*out_payment` holds
/// a handle the caller must pass to exactly one of
/// [`platform_wallet_send_prepared_dashpay_payment`],
/// [`platform_wallet_abandon_prepared_dashpay_payment`] or
/// [`platform_wallet_prepared_dashpay_payment_free`]; until then the funding
/// inputs stay reserved. The contact's address is not claimed until the send,
/// so dropping the payment leaves no address state to undo.
///
/// A handle held while the wallet processes `RESERVATION_MAX_AGE_BLOCKS`
/// blocks is refused at send time with `ErrorStaleReservationToken` (34),
/// nothing sent, inputs released: prepare again.
///
/// # Safety
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle`, pinned by the caller for this call only.
/// - `out_payment`, `out_fee_duffs` and `out_total_duffs` must be valid
///   writable pointers, and `out_txid` must point to 32 writable bytes; they
///   are written only on success. The txid is the signed transaction's, the
///   one the send broadcasts.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_prepare_dashpay_payment(
    wallet_handle: Handle,
    from_identity_id: *const u8,
    to_contact_identity_id: *const u8,
    amount_duffs: u64,
    memo: *const c_char,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_payment: *mut Handle,
    out_fee_duffs: *mut u64,
    out_total_duffs: *mut u64,
    out_txid: *mut [u8; 32],
) -> PlatformWalletFFIResult {
    check_ptr!(core_signer_handle);
    check_ptr!(out_payment);
    check_ptr!(out_fee_duffs);
    check_ptr!(out_total_duffs);
    check_ptr!(out_txid);
    unsafe { *out_payment = NULL_HANDLE };

    let from_id = unwrap_result_or_return!(unsafe { read_identifier(from_identity_id) });
    let to_id = unwrap_result_or_return!(unsafe { read_identifier(to_contact_identity_id) });
    let memo_str: Option<String> = if memo.is_null() {
        None
    } else {
        Some(unwrap_result_or_return!(unsafe { CStr::from_ptr(memo) }.to_str()).to_string())
    };

    let signer_addr = core_signer_handle as usize;
    let wallet =
        unwrap_option_or_return!(PLATFORM_WALLET_STORAGE.with_item(wallet_handle, Clone::clone));
    let wallet_id = wallet.wallet_id();
    let network = wallet.network();
    // SAFETY: as in `platform_wallet_send_dashpay_payment` — the caller pins
    // the resolver for this call, and both wrappers are dropped when the
    // worker task completes, before this function returns.
    let signer = unsafe {
        MnemonicResolverCoreSigner::new(
            signer_addr as *mut MnemonicResolverHandle,
            wallet_id,
            network,
        )
    };
    let provider = unsafe {
        resolver_contact_crypto_provider(
            signer_addr as *mut MnemonicResolverHandle,
            wallet_id,
            network,
        )
    };
    let task_wallet = std::sync::Arc::clone(&wallet);
    let result = block_on_worker(async move {
        task_wallet
            .identity()
            .dashpay()
            .prepare_payment(
                task_wallet.core(),
                &from_id,
                &to_id,
                amount_duffs,
                memo_str,
                &signer,
                &provider,
            )
            .await
    });
    let payment = match result {
        Ok(payment) => payment,
        Err(e @ platform_wallet::PlatformWalletError::SeedMismatch { .. }) => {
            return PlatformWalletFFIResult::err_from_wallet_error(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                e.to_string(),
                &e,
            );
        }
        Err(e) => return e.into(),
    };
    // The signer ran with no gate held, so the wallet may have been removed
    // (and its teardown sweep already run) meanwhile. Check liveness and
    // publish under this generation's gate, as `core_wallet_tx_builder_finalize`
    // does, so no handle to a removed generation is ever published.
    let (lifecycle, wallet_is_live) = runtime().block_on(async {
        let gate = wallet.core().generation_payment_guard().await;
        let live = wallet.core().is_current_generation().await;
        (gate, live)
    });
    if !wallet_is_live {
        drop(lifecycle);
        abandon_prepared(FFIPreparedDashPayPayment {
            wallet: std::sync::Arc::clone(&wallet),
            payment,
        });
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::NotFound,
            "wallet is no longer registered in the manager (removed or re-created while the \
             payment was being signed); no payment handle was published",
        );
    }
    let fee = payment.fee_duffs();
    let total = payment.total_duffs();
    let txid = txid_bytes(&payment.txid());
    let handle = PREPARED_DASHPAY_PAYMENT_STORAGE.insert(FFIPreparedDashPayPayment {
        wallet: std::sync::Arc::clone(&wallet),
        payment,
    });
    drop(lifecycle);
    unsafe {
        *out_payment = handle;
        *out_fee_duffs = fee;
        *out_total_duffs = total;
        *out_txid = txid;
    }
    PlatformWalletFFIResult::ok()
}

/// Broadcast a prepared contact payment and record it. Consumes the handle
/// on every outcome.
///
/// A payment that did not go through (`ErrorTransactionBroadcastRejected`, 26) or a
/// stale handle (`ErrorStaleReservationToken`, 34) paid nothing: the inputs are
/// released, and the contact address is left or returned available unless
/// the wallet has since seen it paid. An unconfirmed outcome may have
/// reached the network and keeps both, and the payment is in the contact's
/// payment history as pending, with its memo, if the wallet has the
/// transaction. A payment whose contact address
/// another payment took while it waited is refused with the same
/// `ErrorStaleReservationToken` (34), nothing sent, inputs released: prepare
/// again. `wallet_handle` must name the wallet the payment
/// was prepared on, still registered: otherwise nothing is sent and the
/// payment is abandoned.
///
/// `out_txid` is written on success, and also on a definitive rejection and
/// an unconfirmed outcome, as `core_wallet_broadcast_signed_transaction`
/// does: after an unconfirmed outcome it is the id of the transaction that
/// may be on the network, to watch for instead of paying again.
///
/// # Safety
/// - `out_txid` must point to 32 writable bytes; `out_fee_duffs` may be NULL
///   and is written only on success.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_send_prepared_dashpay_payment(
    wallet_handle: Handle,
    payment_handle: Handle,
    out_txid: *mut [u8; 32],
    out_fee_duffs: *mut u64,
) -> PlatformWalletFFIResult {
    // Ownership crosses into this call; every failure below abandons —
    // including a bad output pointer, so a caller that already dropped its
    // copy of the handle never strands the payment.
    let prepared =
        unwrap_option_or_return!(PREPARED_DASHPAY_PAYMENT_STORAGE.remove(payment_handle));
    if out_txid.is_null() {
        abandon_prepared(prepared);
        let message = "out_txid is null; the payment was NOT broadcast and was abandoned";
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorNullPointer,
            message,
        );
    }
    let Some(wallet) = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, Clone::clone) else {
        abandon_prepared(prepared);
        let message = "invalid platform wallet handle";
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidHandle,
            message,
        );
    };
    if !wallet
        .core()
        .is_same_generation(prepared.payment.core_wallet())
    {
        abandon_prepared(prepared);
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "payment was prepared by a different wallet generation",
        );
    }

    let FFIPreparedDashPayPayment {
        wallet: origin,
        payment,
    } = prepared;
    let local_txid = payment.txid();
    // `send_prepared_payment` holds the generation's lifecycle gate across
    // its liveness check and the broadcast, so a removed wallet's payment
    // never reaches the network; it is abandoned and refused as
    // `WalletRemovedBeforeSend`. No gate is taken here: the lock is not
    // reentrant.
    let result = block_on_worker(async move {
        origin
            .identity()
            .dashpay()
            .send_prepared_payment(payment)
            .await
    });
    let outcome = result.map(|(txid, _entry, fee_duffs)| (txid, fee_duffs));
    let (txid, fee_duffs, ffi_result) = prepared_send_outcome(outcome, local_txid);
    if let Some(txid) = txid {
        unsafe { *out_txid = txid };
    }
    if let Some(fee_duffs) = fee_duffs {
        if !out_fee_duffs.is_null() {
            unsafe { *out_fee_duffs = fee_duffs };
        }
    }
    ffi_result
}

/// What a prepared send writes back: the txid when the transaction went
/// out, may have, or was rejected; the fee only on success. Any other
/// error — `WalletRemovedBeforeSend` (`NotFound`) among them — sent nothing
/// and carries no txid.
fn prepared_send_outcome(
    result: Result<(dashcore::Txid, u64), platform_wallet::PlatformWalletError>,
    local_txid: dashcore::Txid,
) -> (Option<[u8; 32]>, Option<u64>, PlatformWalletFFIResult) {
    let (result, fee_duffs) = match result {
        Ok((txid, fee_duffs)) => (Ok(txid), Some(fee_duffs)),
        Err(e) => (Err(e), None),
    };
    let (txid, ffi_result) = classify_broadcast_result(result, local_txid);
    (txid.map(|txid| txid_bytes(&txid)), fee_duffs, ffi_result)
}

/// A txid as the 32 bytes the FFI hands out.
fn txid_bytes(txid: &dashcore::Txid) -> [u8; 32] {
    txid.to_raw_hash().to_byte_array()
}

/// Drop a prepared contact payment without broadcasting it: its inputs are
/// released. Nothing is persisted. Consumes the handle.
#[no_mangle]
pub extern "C" fn platform_wallet_abandon_prepared_dashpay_payment(
    payment_handle: Handle,
) -> PlatformWalletFFIResult {
    let prepared =
        unwrap_option_or_return!(PREPARED_DASHPAY_PAYMENT_STORAGE.remove(payment_handle));
    abandon_prepared(prepared);
    PlatformWalletFFIResult::ok()
}

/// Idempotent cleanup for a prepared-payment handle: abandons it if it is
/// still held, does nothing otherwise.
#[no_mangle]
pub extern "C" fn platform_wallet_prepared_dashpay_payment_free(payment_handle: Handle) {
    if let Some(prepared) = PREPARED_DASHPAY_PAYMENT_STORAGE.remove(payment_handle) {
        abandon_prepared(prepared);
    }
}

/// Glue adapter implementing platform-wallet's [`ContactCryptoProvider`] over
/// the resolver-backed [`MnemonicResolverCoreSigner`]. The orphan rule needs
/// the impl's type local to this crate, so the signer is wrapped here rather
/// than implemented directly on it in `rs-sdk-ffi`. Serves the deferred-crypto
/// drain, the live send/accept flow, AND contactInfo publish.
pub(crate) struct ResolverContactCryptoProvider {
    signer: MnemonicResolverCoreSigner,
    /// The host's secure store for the key exchange wrapping key, for the
    /// key exchange entry points ([`resolver_key_exchange_crypto_provider`]).
    /// `None` for the contact-crypto ones, which never wrap: asked for the
    /// wrapping key without a store, the provider refuses rather than invent
    /// one.
    key_exchange_secret_store: Option<KeyExchangeSecretStoreRef>,
    /// The signer's resolver, by its address as the signer keeps it, for the Orchard keys, which
    /// this crate derives and `rs-sdk-ffi` does not.
    #[cfg(feature = "shielded")]
    resolver_addr: usize,
    #[cfg(feature = "shielded")]
    wallet_id: [u8; 32],
}

/// A caller-owned store handle and the wallet it answers for.
struct KeyExchangeSecretStoreRef {
    handle: *const KeyExchangeSecretStoreHandle,
    wallet_id: [u8; 32],
}

// The handle's callbacks are documented to be callable from any thread, and
// the caller pins the handle for the provider's use.
unsafe impl Send for KeyExchangeSecretStoreRef {}
unsafe impl Sync for KeyExchangeSecretStoreRef {}

impl ResolverContactCryptoProvider {
    fn key_exchange_secret_store(
        &self,
    ) -> Result<(&KeyExchangeSecretStoreHandle, &[u8; 32]), PlatformWalletError> {
        match &self.key_exchange_secret_store {
            Some(store) => Ok((unsafe { &*store.handle }, &store.wallet_id)),
            None => Err(PlatformWalletError::KeyDerivation(
                "no secure store was given for the key exchange wrapping key".to_string(),
            )),
        }
    }
}

/// Wrap a caller-owned resolver handle as a [`ContactCryptoProvider`] for a
/// `(wallet_id, network)` — the single construction the contact-crypto FFI
/// entry points (send / accept / drain / contactInfo) share.
///
/// # Safety
/// `core_signer_handle` must be a valid, non-destroyed `*mut MnemonicResolverHandle`;
/// the caller pins it for the duration of the provider's use.
pub(crate) unsafe fn resolver_contact_crypto_provider(
    core_signer_handle: *mut MnemonicResolverHandle,
    wallet_id: [u8; 32],
    network: key_wallet::Network,
) -> ResolverContactCryptoProvider {
    ResolverContactCryptoProvider {
        signer: MnemonicResolverCoreSigner::new(core_signer_handle, wallet_id, network),
        key_exchange_secret_store: None,
        #[cfg(feature = "shielded")]
        resolver_addr: core_signer_handle as usize,
        #[cfg(feature = "shielded")]
        wallet_id,
    }
}

/// [`resolver_contact_crypto_provider`] with the host's secure store for the
/// key exchange wrapping key: the construction the key exchange entry points
/// share.
///
/// # Safety
/// As [`resolver_contact_crypto_provider`]; `secret_store` must be a valid,
/// non-destroyed handle from `dash_sdk_key_exchange_secret_store_create`,
/// pinned for the duration of the provider's use.
pub(crate) unsafe fn resolver_key_exchange_crypto_provider(
    core_signer_handle: *mut MnemonicResolverHandle,
    wallet_id: [u8; 32],
    network: key_wallet::Network,
    secret_store: *const KeyExchangeSecretStoreHandle,
) -> ResolverContactCryptoProvider {
    ResolverContactCryptoProvider {
        key_exchange_secret_store: (!secret_store.is_null()).then_some(KeyExchangeSecretStoreRef {
            handle: secret_store,
            wallet_id,
        }),
        ..resolver_contact_crypto_provider(core_signer_handle, wallet_id, network)
    }
}

/// The key exchange half of the resolver-backed provider: the sender recovery
/// secret and the `ML_KEM_768_ECDH_P384` private keys are derived inside the
/// signer and never leave it; only a row, one exchange's secret, the two
/// derived keys of an identity's contact requests and the roots of the
/// addresses a request gives do, into the Rust wallet.
#[async_trait::async_trait]
impl KeyExchangeCryptoProvider for ResolverContactCryptoProvider {
    async fn key_exchange_row(
        &self,
        identity_index: u32,
        identity_id: &Identifier,
    ) -> Result<u8, PlatformWalletError> {
        self.signer
            .key_exchange_row(identity_index, identity_id.as_bytes())
            .map_err(private_document_signer_error)
    }

    async fn contact_request_v2_keys(
        &self,
        identity_index: u32,
    ) -> Result<platform_encryption::ContactRequestV2Keys, PlatformWalletError> {
        self.signer
            .contact_request_v2_keys(identity_index)
            .map_err(private_document_signer_error)
    }

    async fn contact_request_v2_address_roots(
        &self,
        account: u32,
        own_id: &Identifier,
        contact_id: &Identifier,
        version: u32,
    ) -> Result<[[u8; 32]; DASHPAY_ADDRESS_ROOTS_PER_REQUEST], PlatformWalletError> {
        // Not on a thread of its own: the caller pins the resolver for the call only, and a call
        // that is dropped would leave the thread with a freed one
        keeping_other_tasks_running(|| {
            self.signer
                .contact_request_v2_address_roots(account, own_id, contact_id, version)
        })
        .map_err(private_document_signer_error)
    }

    async fn open_key_exchange_recovery(
        &self,
        identity_index: u32,
        entry: &[u8],
    ) -> Result<Option<Zeroizing<[u8; 32]>>, PlatformWalletError> {
        match self
            .signer
            .open_key_exchange_recovery(identity_index, entry)
        {
            Ok(secret) => Ok(secret),
            // An entry the sync could not even split is not one this
            // identity wrote.
            Err(MnemonicResolverSignerError::InvalidKeyExchangeCiphertext(_)) => Ok(None),
            Err(error) => Err(private_document_signer_error(error)),
        }
    }

    async fn key_exchange_decapsulate(
        &self,
        identity_index: u32,
        key: &IdentityPublicKey,
        kem_ciphertext: &[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
    ) -> Result<KeyExchangeDecapsulation, PlatformWalletError> {
        // The SDK decides whether the seed holds the key; the signer
        // translates.
        match self
            .signer
            .key_exchange_shared_secret(identity_index, key, kem_ciphertext)
        {
            Ok(secret) => Ok(KeyExchangeDecapsulation::Secret(secret)),
            Err(MnemonicResolverSignerError::KeyNotHeld(_)) => {
                Ok(KeyExchangeDecapsulation::KeyNotHeld)
            }
            Err(MnemonicResolverSignerError::InvalidKeyExchangeCiphertext(_)) => {
                Ok(KeyExchangeDecapsulation::InvalidCiphertext)
            }
            Err(error) => Err(private_document_signer_error(error)),
        }
    }

    async fn key_exchange_wrapping_key(
        &self,
    ) -> Result<KeyExchangeWrappingKey, PlatformWalletError> {
        let (store, wallet_id) = self.key_exchange_secret_store()?;
        store.read_wrapping_key(wallet_id)
    }

    async fn store_key_exchange_wrapping_key(
        &self,
        key: &[u8; 32],
    ) -> Result<(), PlatformWalletError> {
        let (store, wallet_id) = self.key_exchange_secret_store()?;
        store.write_wrapping_key(wallet_id, key)
    }
}

/// The writing half: the recovery block is sealed and the exchange signed
/// inside the signer, from the mnemonic the resolver gives. Only the block and
/// the signature, which the entry carries, leave it.
#[async_trait::async_trait]
impl platform_wallet::KeyExchangeWriterCryptoProvider for ResolverContactCryptoProvider {
    async fn seal_key_exchange_recovery(
        &self,
        identity_index: u32,
        kem_ciphertext: &[u8; platform_encryption::KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
        shared_secret: &[u8; platform_encryption::KEY_EXCHANGE_SHARED_SECRET_LEN],
    ) -> Result<
        [u8; platform_encryption::KEY_EXCHANGE_RECOVERY_LEN],
        platform_wallet::PlatformWalletError,
    > {
        self.signer
            .seal_key_exchange_recovery(identity_index, kem_ciphertext, shared_secret)
            .map_err(private_document_signer_error)
    }

    async fn sign_key_exchange(
        &self,
        identity_index: u32,
        key: &dpp::identity::IdentityPublicKey,
        message: &[u8; 32],
    ) -> Result<platform_wallet::KeyExchangeSignature, platform_wallet::PlatformWalletError> {
        use platform_wallet::KeyExchangeSignature;
        match self.signer.sign_key_exchange(identity_index, key, message) {
            Ok(signature) => Ok(KeyExchangeSignature::Signature(signature)),
            Err(MnemonicResolverSignerError::KeyNotHeld(_)) => Ok(KeyExchangeSignature::KeyNotHeld),
            Err(error) => Err(private_document_signer_error(error)),
        }
    }
}

#[async_trait::async_trait]
impl platform_wallet::ContactCryptoProvider for ResolverContactCryptoProvider {
    async fn receiving_xpub(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<key_wallet::bip32::ExtendedPubKey, platform_wallet::PlatformWalletError> {
        use key_wallet::signer::ExtendedPubKeySigner;
        // A missing mnemonic stays the key-unavailable outcome: the private sync's seed check
        // derives through here before any page is read.
        self.signer
            .extended_public_key(path)
            .await
            .map_err(private_document_signer_error)
    }

    async fn extended_public_keys(
        &self,
        paths: &[key_wallet::bip32::DerivationPath],
    ) -> Result<Vec<key_wallet::bip32::ExtendedPubKey>, platform_wallet::PlatformWalletError> {
        // One Keychain read for every path, so a private document read does not
        // re-derive the seed per scanning key. A missing mnemonic stays the
        // key-unavailable outcome, as for `receiving_xpub`.
        self.signer
            .extended_public_keys(paths)
            .map_err(private_document_signer_error)
    }

    async fn master_key_hash(
        &self,
        network: key_wallet::Network,
        key_type: KeyType,
        identity_index: u32,
    ) -> Result<[u8; 20], platform_wallet::PlatformWalletError> {
        // From the seed, for every type: the post-quantum MASTER key of an identity registered
        // from protocol version 16 has no extended key to derive it from.
        self.signer
            .identity_master_key_hash(network, key_type, identity_index)
            .map_err(|error| match error {
                // The seed was read and gives no key of the type
                MnemonicResolverSignerError::DerivationFailed(reason) => {
                    PlatformWalletError::KeyDerivation(reason)
                }
                error => private_document_signer_error(error),
            })
    }

    #[cfg(feature = "shielded")]
    async fn shielded_viewing_keys(
        &self,
        network: key_wallet::Network,
        accounts: &[u32],
    ) -> Result<Vec<[u8; 96]>, PlatformWalletError> {
        use platform_wallet::{seed_for_mnemonic, wallet::shielded::OrchardKeySet};
        if self.resolver_addr == 0 {
            return Err(private_document_signer_error(
                MnemonicResolverSignerError::NullHandle,
            ));
        }
        // SAFETY: not null, and the caller pins the resolver for the provider's use, as for the
        // signer
        unsafe {
            rs_sdk_ffi::resolve_mnemonic_and_passphrase(
                self.resolver_addr as *const MnemonicResolverHandle,
                &self.wallet_id,
                |mnemonic, passphrase| {
                    let seed = seed_for_mnemonic(mnemonic, passphrase)?;
                    accounts
                        .iter()
                        .map(|&account| {
                            let keys = OrchardKeySet::from_seed(&seed[..], network, account)?;
                            Ok(keys.viewing_keys().to_fvk_bytes())
                        })
                        .collect()
                },
            )
        }
        .map_err(|error| private_document_signer_error(error.into()))?
    }

    async fn ecdh_shared_secret(
        &self,
        path: &key_wallet::bip32::DerivationPath,
        peer: &secp256k1::PublicKey,
    ) -> Result<zeroize::Zeroizing<[u8; 32]>, platform_wallet::PlatformWalletError> {
        self.signer
            .ecdh_shared_secret(path, peer)
            .map_err(|e| platform_wallet::PlatformWalletError::InvalidIdentityData(e.to_string()))
    }

    async fn export_auto_accept_private_key(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<EcdsaSecretKey, platform_wallet::PlatformWalletError> {
        let scalar = self
            .signer
            .export_auto_accept_private_key(path)
            .map_err(|e| {
                platform_wallet::PlatformWalletError::InvalidIdentityData(e.to_string())
            })?;
        EcdsaSecretKey::from_bytes(&scalar)
            .map_err(|e| platform_wallet::PlatformWalletError::InvalidIdentityData(e.to_string()))
    }

    async fn auto_accept_key(
        &self,
        path: &key_wallet::bip32::DerivationPath,
        owner_id: &Identifier,
    ) -> Result<platform_encryption::AutoAcceptKey, PlatformWalletError> {
        self.signer
            .auto_accept_key(path, owner_id.as_bytes())
            .map_err(private_document_signer_error)
    }

    async fn export_invitation_private_key(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<EcdsaSecretKey, platform_wallet::PlatformWalletError> {
        let scalar = self
            .signer
            .export_invitation_private_key(path)
            .map_err(|e| {
                platform_wallet::PlatformWalletError::InvalidIdentityData(e.to_string())
            })?;
        EcdsaSecretKey::from_bytes(&scalar)
            .map_err(|e| platform_wallet::PlatformWalletError::InvalidIdentityData(e.to_string()))
    }

    async fn account_reference(
        &self,
        path: &key_wallet::bip32::DerivationPath,
        compact_xpub: &[u8],
        account_index: u32,
        version: u32,
    ) -> Result<u32, platform_wallet::PlatformWalletError> {
        self.signer
            .account_reference(path, compact_xpub, account_index, version)
            .map_err(|e| platform_wallet::PlatformWalletError::InvalidIdentityData(e.to_string()))
    }

    async fn unmask_account_reference(
        &self,
        path: &key_wallet::bip32::DerivationPath,
        compact_xpub: &[u8],
        account_reference: u32,
    ) -> Result<(u32, u32), platform_wallet::PlatformWalletError> {
        self.signer
            .unmask_account_reference(path, compact_xpub, account_reference)
            .map_err(|e| platform_wallet::PlatformWalletError::InvalidIdentityData(e.to_string()))
    }

    async fn contact_info_seal(
        &self,
        root_path: &key_wallet::bip32::DerivationPath,
        derivation_index: u32,
        contact_id: &[u8; 32],
        private_data_plaintext: &[u8],
        private_data_iv: &[u8; 16],
    ) -> Result<platform_wallet::ContactInfoSealed, platform_wallet::PlatformWalletError> {
        let sealed = self
            .signer
            .contact_info_seal(
                root_path,
                derivation_index,
                contact_id,
                private_data_plaintext,
                private_data_iv,
            )
            .map_err(|e| {
                platform_wallet::PlatformWalletError::InvalidIdentityData(e.to_string())
            })?;
        Ok(platform_wallet::ContactInfoSealed {
            enc_to_user_id: sealed.enc_to_user_id,
            private_data: sealed.private_data,
        })
    }

    async fn contact_info_open(
        &self,
        root_path: &key_wallet::bip32::DerivationPath,
        derivation_index: u32,
        enc_to_user_id: &[u8; 32],
        private_data_blob: &[u8],
    ) -> Result<platform_wallet::ContactInfoOpened, platform_wallet::PlatformWalletError> {
        let opened = self
            .signer
            .contact_info_open(
                root_path,
                derivation_index,
                enc_to_user_id,
                private_data_blob,
            )
            .map_err(|e| {
                platform_wallet::PlatformWalletError::InvalidIdentityData(e.to_string())
            })?;
        Ok(platform_wallet::ContactInfoOpened {
            contact_id: opened.contact_id,
            private_data: opened.private_data,
        })
    }

    async fn scan_private_document_page(
        &self,
        keys: &PrivateDocumentKeyPaths,
        data_contract_id: Identifier,
        document_type_name: &str,
        start_position: u64,
        page: &PrivateDocumentEntries,
    ) -> Result<PrivateDocumentScan, PlatformWalletError> {
        self.signer
            .scan_private_document_page(
                &keys.recipients,
                &keys.senders,
                data_contract_id,
                document_type_name,
                start_position,
                page,
            )
            .map_err(private_document_signer_error)
    }

    async fn scan_private_document_pages(
        &self,
        keys: &PrivateDocumentKeyPaths,
        data_contract_id: Identifier,
        document_type_name: &str,
        pages: &[(u64, &PrivateDocumentEntries)],
    ) -> Result<Vec<PrivateDocumentScan>, PlatformWalletError> {
        // One Keychain read for the batch, not one per page.
        self.signer
            .scan_private_document_pages(
                &keys.recipients,
                &keys.senders,
                data_contract_id,
                document_type_name,
                pages,
            )
            .map_err(private_document_signer_error)
    }

    async fn seal_private_contact_request(
        &self,
        sender_encryption_key_path: &key_wallet::bip32::DerivationPath,
        dashpay_contract: &DataContract,
        sender: &Identity,
        sender_encryption_key_id: KeyID,
        signing_key_id: KeyID,
        signature: &[u8; 65],
        recipient: &Identity,
        recipient_key_id: KeyID,
        request: &PrivateContactRequest,
        esk_seed: &[u8; 32],
        platform_version: &PlatformVersion,
    ) -> Result<BinaryData, PlatformWalletError> {
        self.signer
            .seal_private_contact_request(
                sender_encryption_key_path,
                dashpay_contract,
                sender,
                sender_encryption_key_id,
                signing_key_id,
                signature,
                recipient,
                recipient_key_id,
                request,
                esk_seed,
                platform_version,
            )
            .map_err(private_document_signer_error)
    }

    async fn seal_private_document_entry(
        &self,
        sender_encryption_key_path: &key_wallet::bip32::DerivationPath,
        request: &PrivateDocumentEntryRequest<'_>,
        esk_seed: &[u8; 32],
        platform_version: &PlatformVersion,
    ) -> Result<BinaryData, PlatformWalletError> {
        self.signer
            .seal_private_document_entry(
                sender_encryption_key_path,
                request,
                esk_seed,
                platform_version,
            )
            .map_err(private_document_signer_error)
    }
}

/// A signer failure of a private document operation, or of the receiving xpub
/// derivation the private sync's seed check makes first, as a wallet error: the
/// SDK's refusal of a private contact request stays typed, and its refusal of
/// a private document entry converts by variant
/// (`From<PrivateDocumentSealError>`, the refused request an
/// `InvalidParameter`); a missing mnemonic is the key-unavailable
/// outcome (FFI code 31), carried as the signer's typed completion is, with
/// the reserved marker at position 0 of a `ProtocolError::Generic` payload
/// (`NotFound` renders it there), so the structural discriminator restores
/// it; the rest are reported as the other provider methods report theirs.
fn private_document_signer_error(error: MnemonicResolverSignerError) -> PlatformWalletError {
    match error {
        MnemonicResolverSignerError::PrivateContactRequest(error) => {
            PlatformWalletError::Sdk(error)
        }
        MnemonicResolverSignerError::PrivateDocument(error) => error.into(),
        error @ MnemonicResolverSignerError::NotFound => PlatformWalletError::Sdk(
            dash_sdk::Error::Protocol(ProtocolError::Generic(error.to_string())),
        ),
        error => PlatformWalletError::InvalidIdentityData(error.to_string()),
    }
}

/// Drain the persisted deferred-crypto queue using the Keychain signer for the
/// key material. Call when a signer is available (Keychain unlock, or any
/// signer-present DashPay action). Runs the provider-only ops (account build /
/// contactInfo decrypt) AND the DIP-15 auto-accept pass (which needs the
/// identity `signer_handle` to send the reciprocal). Writes the total number of
/// completed entries (drained + auto-accepted) to `out_drained`.
///
/// # Seed binding
///
/// Whenever there is drainable work, the resolver behind `core_signer_handle`
/// is first checked against this wallet's persisted BIP44 account-0 xpub
/// (`PlatformWallet::drain_pending_contact_crypto_verified`, the same gate the
/// startup sequence drains through). A resolver mapped to a different wallet
/// fails the call with `ErrorInvalidParameter` and derives NOTHING — the queue
/// is left intact for the next correct-seed drain. This is not advisory: a
/// wrong-seed drain writes contact receiving accounts that no later
/// correct-seed pass revisits (`register_contact_account` keys its existence
/// check on the contact pair, not on the xpub), so the corruption would be
/// permanent and its only symptom payments that never arrive. Any other
/// verification failure — a resolver that simply cannot answer — fails closed
/// the same way, with `ErrorWalletOperation`.
///
/// An empty queue skips the check entirely, so a poll with nothing to do still
/// costs no key material.
///
/// # Safety
/// - `signer_handle` (the identity document signer) is **optional**: pass null to
///   run only the provider-derived ops (account build / contactInfo decrypt) and
///   skip the auto-accept pass; pass a valid, non-destroyed `*mut SignerHandle`
///   to also auto-accept proof-bearing inbound requests.
/// - `core_signer_handle` (the wallet-HD resolver) must be a valid, non-destroyed
///   handle. The caller retains ownership of both for the duration of this call.
/// - `out_drained` must be a valid `*mut u32`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_drain_pending_contact_crypto(
    wallet_handle: Handle,
    signer_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_drained: *mut u32,
) -> PlatformWalletFFIResult {
    check_ptr!(core_signer_handle);
    check_ptr!(out_drained);
    // Zero-init before any fallible work so a refused drain leaves a truthful
    // count rather than whatever the caller's stack held — same discipline as
    // the cached seed-binding verify.
    unsafe { *out_drained = 0 };

    // The identity signer is optional — null means "provider-only drain".
    let signer_addr = if signer_handle.is_null() {
        0usize
    } else {
        signer_handle as usize
    };
    let core_signer_addr = core_signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let wallet_id = wallet.wallet_id();
        let network = wallet.network();
        // SAFETY: same lifetime contract as platform_wallet_send_dashpay_payment —
        // the caller pins both handles for the duration of this call.
        let provider = unsafe {
            resolver_contact_crypto_provider(
                core_signer_addr as *mut MnemonicResolverHandle,
                wallet_id,
                network,
            )
        };
        let wallet = wallet.clone();
        block_on_worker(async move {
            // The auto-accept pass needs the identity signer for the reciprocal;
            // `None` skips it, matching a null `signer_handle`.
            let signer: Option<&VTableSigner> = if signer_addr != 0 {
                Some(&*(signer_addr as *const VTableSigner))
            } else {
                None
            };
            // Unbounded, as this entry point has always been: it is called off
            // the main thread by a host that decided the work is worth waiting
            // for, not from the Core-SPV-gating startup path that owns a budget.
            wallet
                .drain_pending_contact_crypto_verified(&provider, signer, None)
                .await
        })
    });
    let result = unwrap_option_or_return!(option);
    match result {
        Ok(total) => {
            unsafe {
                *out_drained = total as u32;
            }
            PlatformWalletFFIResult::ok()
        }
        // Same code the standalone verify reports for a mis-mapped resolver, so
        // a host recognizes the wrong-seed condition identically whether it
        // checked up front or was refused at the drain.
        Err(e @ platform_wallet::PlatformWalletError::SeedMismatch { .. }) => {
            PlatformWalletFFIResult::err_from_wallet_error(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                e.to_string(),
                &e,
            )
        }
        Err(e) => PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            e.to_string(),
        ),
    }
}

/// Number of deferred **account-build** contact-crypto ops queued for this
/// wallet (the `RegisterReceiving` / `RegisterExternal` ops that build a
/// contact's payment account and need a signer unlock). Writes the count to
/// `out_count`.
///
/// Signerless read of in-memory state — no signer handle needed, safe to poll.
/// `> 0` means some contacts are waiting for an unlock to finish setup; it is a
/// wallet-scoped upper bound (aggregates the wallet's identities; may include
/// ops that resolve to channel-broken on the next drain). `ContactInfoDecrypt`
/// is excluded — it re-enqueues every sweep, so it is structurally always
/// present and is not an actionable backlog.
///
/// # Safety
/// - `out_count` must be a valid `*mut u32`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_pending_contact_crypto_count(
    wallet_handle: Handle,
    out_count: *mut u32,
) -> PlatformWalletFFIResult {
    check_ptr!(out_count);

    // Look the identity up under the registry guard, but wait outside it:
    // the count needs `wallet_manager.read()`, which parks behind any writer
    // (measured in minutes behind a slow host persistence round), and a
    // registry read guard held across that wait would stall
    // `platform_wallet_destroy` (a registry write) and, through parking_lot's
    // writer preference, every other registry reader.
    let option =
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone());
    let identity = unwrap_option_or_return!(option);
    let count =
        block_on_worker(async move { identity.dashpay().pending_contact_crypto_count().await });
    unsafe {
        *out_count = count as u32;
    }
    PlatformWalletFFIResult::ok()
}

/// The text of the contact code of
/// [`platform_wallet_show_contact_code`], without what else that says of it.
/// Writes a heap C string to `*out_uri`; the caller frees it with
/// `platform_wallet_string_free`.
///
/// # Safety
/// As [`platform_wallet_show_contact_code`]; `out_uri` must be a valid
/// `*mut *mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_build_auto_accept_qr(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    username: *const c_char,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_uri: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    check_ptr!(out_uri);
    unsafe { *out_uri = std::ptr::null_mut() };
    let mut shown = ShownContactCodeFFI::empty();
    let result = unsafe {
        platform_wallet_show_contact_code(
            wallet_handle,
            owner_identity_id,
            username,
            core_signer_handle,
            &mut shown,
        )
    };
    unsafe { *out_uri = shown.code };
    result
}

/// A contact code to show (`ShownContactCode`), as
/// [`platform_wallet_show_contact_code`] gives it.
#[repr(C)]
#[derive(Debug)]
pub struct ShownContactCodeFFI {
    /// What the QR code holds (`dash:?du=<username>&dapk=<key_blob>`). Release it
    /// with `platform_wallet_string_free`. Null when the call failed.
    pub code: *mut c_char,
    /// When it expires, in Unix seconds.
    pub valid_until: u32,
    /// Which kind of request it holds a key for: one of the
    /// `CONTACT_CODE_KIND_*` values. 0 when the call failed.
    pub kind: u8,
    /// Whether this device has a record of the code, by which
    /// [`platform_wallet_get_contact_requests_from_code`] tells the requests that
    /// came from it. False for `CONTACT_CODE_KIND_OLDER_REQUEST`, which has none,
    /// and where the record could not be kept. The code works all the same:
    /// requests from it are ordinary ones then.
    pub recorded: bool,
}

// Expected `ShownContactCodeFFI` layout on 64-bit targets:
//
//   0..=7    code         *mut c_char
//   8..=11   valid_until  u32
//   12       kind         u8
//   13       recorded     bool
//   14..=15  (tail padding to 8)
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(std::mem::size_of::<ShownContactCodeFFI>() == 16);
    assert!(std::mem::offset_of!(ShownContactCodeFFI, valid_until) == 8);
    assert!(std::mem::offset_of!(ShownContactCodeFFI, kind) == 12);
    assert!(std::mem::offset_of!(ShownContactCodeFFI, recorded) == 13);
};

impl ShownContactCodeFFI {
    /// What a call that failed leaves.
    pub const fn empty() -> Self {
        Self {
            code: std::ptr::null_mut(),
            valid_until: 0,
            kind: 0,
            recorded: false,
        }
    }
}

fn code_kind_number(kind: ContactCodeKind) -> u8 {
    match kind {
        ContactCodeKind::OlderRequest => CONTACT_CODE_KIND_OLDER_REQUEST,
        ContactCodeKind::KeyExchangeRequest => CONTACT_CODE_KIND_KEY_EXCHANGE_REQUEST,
    }
}

/// Write to `out_code` the contact code the identity `owner_identity_id` shows to
/// be added as a contact, valid for one hour (`DashPayView::show_contact_code`).
/// Its `du` is the owner's DPNS name (a scanner resolves it back to the owner's
/// identity). `username` is the locally-cached name when available; pass an
/// **empty** C string to resolve the name on-chain instead, which is needed for
/// imported/restored identities whose name isn't cached locally.
///
/// For an identity that can use key exchanges the code holds a key for a request
/// through one. It belongs to that identity, is recorded on this device before it
/// is given, and no private key leaves the resolver. Wallets released before 5.2
/// refuse such a code. For any other identity it holds the wallet's DIP-15
/// auto-accept private key, a bearer credential the code shares, which is derived
/// through the resolver. Which one it is, the wallet decides from the network, or
/// from its own copy of the identity where the network does not answer within some
/// seconds. It may also wait for the shielded store, which a scan can hold for a
/// while: do not call it on a main thread.
///
/// `out_code` is reset first, and stays so on an error: `ErrorIdentityNotFound` for
/// an identity that is not one of the wallet's own, and `ErrorWalletOperation` from
/// inside a callback of the wallet, where this cannot wait.
///
/// # Safety
/// - `owner_identity_id` must point to 32 readable bytes.
/// - `username` must be a valid NUL-terminated UTF-8 C string.
/// - `core_signer_handle` must be a valid, non-destroyed `*mut MnemonicResolverHandle`
///   (the caller pins it for the duration of this call).
/// - `out_code` must be a valid, writable pointer.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_show_contact_code(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    username: *const c_char,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_code: *mut ShownContactCodeFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_code);
    unsafe { *out_code = ShownContactCodeFFI::empty() };
    check_ptr!(username);
    check_ptr!(core_signer_handle);

    // `read_identifier` null-checks the pointer (matches the sibling QR FFIs).
    let owner = unwrap_result_or_return!(read_identifier(owner_identity_id));
    let username = unwrap_result_or_return!(CStr::from_ptr(username).to_str()).to_string();
    unwrap_result_or_return!(ensure_not_on_runtime("showing a contact code"));

    // Looked up under the registry guard, waited on outside it: a guard held across the wait would
    // stall `platform_wallet_destroy`
    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        (
            wallet.identity().clone(),
            wallet.wallet_id(),
            wallet.network(),
        )
    });
    let (identity, wallet_id, network) = unwrap_option_or_return!(option);
    // SAFETY: same lifetime contract as the send/drain FFIs: the caller pins the resolver handle for
    // the duration of this call, which blocks until the task completes.
    let provider =
        unsafe { resolver_contact_crypto_provider(core_signer_handle, wallet_id, network) };
    let result = block_on_worker(async move {
        identity
            .dashpay()
            .show_contact_code(&owner, &username, &provider)
            .await
    });
    let shown = unwrap_result_or_return!(result);
    let Ok(code) = CString::new(shown.code) else {
        return PlatformWalletFFIResult::from("contact code contained an interior NUL".to_string());
    };
    unsafe {
        *out_code = ShownContactCodeFFI {
            code: code.into_raw(),
            valid_until: shown.valid_until,
            kind: code_kind_number(shown.kind),
            recorded: shown.recorded,
        };
    }
    PlatformWalletFFIResult::ok()
}

/// Write to `out_senders` the senders of the pending contact requests to
/// `identity_id` that came from a contact code it showed on this device
/// (`DashPayView::requests_from_contact_code`), for a host to show those first.
/// Each is a pending request like any other: it waits for the user, who accepts it
/// as any other, and nothing is paid without a tap.
///
/// A request counts where its proof verifies for a code this device has a record
/// of, for this identity, and it was sent while that code was valid. A record is
/// made when the code is shown, and kept for 30 days after the code expired. A
/// request from a code shown on another device is not among them.
///
/// Ask after [`platform_wallet_sync_private_contact_requests_v2`](crate::platform_wallet_sync_private_contact_requests_v2)
/// and whenever the list of requests is shown: the answer is made from what the
/// wallet tracks now. It asks neither the network nor the signer, but may wait for
/// the shielded store, which a scan can hold for a while, so do not call it on a
/// main thread. Empty where the wallet has no shielded store.
///
/// Release the array with `platform_wallet_identifier_array_free`. It is reset to
/// empty first. `ErrorIdentityNotFound` for an identity the wallet does not
/// manage, and `ErrorWalletOperation` from inside a callback of the wallet, where
/// this cannot wait.
///
/// # Safety
/// - `identity_id` must point to 32 readable bytes.
/// - `out_senders` must be a valid, writable pointer.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_get_contact_requests_from_code(
    wallet_handle: Handle,
    identity_id: *const u8,
    out_senders: *mut IdentifierArray,
) -> PlatformWalletFFIResult {
    check_ptr!(out_senders);
    unsafe { *out_senders = IdentifierArray::empty() };
    let identity_id = unwrap_result_or_return!(read_identifier(identity_id));
    unwrap_result_or_return!(ensure_not_on_runtime(
        "reading the requests from a contact code"
    ));
    let option =
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone());
    let identity = unwrap_option_or_return!(option);
    let senders = unwrap_result_or_return!(block_on_worker(async move {
        identity
            .dashpay()
            .requests_from_contact_code(&identity_id)
            .await
    }));
    unsafe { *out_senders = IdentifierArray::new(senders) };
    PlatformWalletFFIResult::ok()
}

/// Verify the resolver signer resolves the seed that owns this wallet, before
/// trusting it to sign. Derives the wallet's BIP44 account-0 xpub through the
/// signer and compares it to the persisted account xpub; a mismatch means the
/// signer is mapped to the wrong wallet and the call fails with
/// `ErrorInvalidParameter`. Run once at unlock (alongside the deferred-crypto
/// drain) so a mis-mapped Keychain slot can never sign for a wallet it does not
/// own — the wrong-seed detection without a resident seed.
///
/// # Safety
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle`; ownership is retained by the caller.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_verify_seed_binds_to_wallet(
    wallet_handle: Handle,
    core_signer_handle: *mut MnemonicResolverHandle,
) -> PlatformWalletFFIResult {
    check_ptr!(core_signer_handle);

    let signer_addr = core_signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let wallet_id = wallet.wallet_id();
        let network = wallet.network();
        // SAFETY: same lifetime contract as the drain FFI — the caller pins the
        // resolver handle for the duration of this call.
        let provider = unsafe {
            resolver_contact_crypto_provider(
                signer_addr as *mut MnemonicResolverHandle,
                wallet_id,
                network,
            )
        };
        let wallet = wallet.clone();
        block_on_worker(async move { wallet.verify_seed_binds(&provider).await })
    });
    let result = unwrap_option_or_return!(option);
    match result {
        Ok(()) => PlatformWalletFFIResult::ok(),
        Err(e @ platform_wallet::PlatformWalletError::SeedMismatch { .. }) => {
            PlatformWalletFFIResult::err_from_wallet_error(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                e.to_string(),
                &e,
            )
        }
        Err(e) => PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            e.to_string(),
        ),
    }
}

/// Marker-aware variant of [`platform_wallet_verify_seed_binds_to_wallet`].
/// The binding check is a pure function of (mnemonic, network) against the
/// wallet's persisted account-0 xpub, so one successful verify holds for
/// every later launch **as long as the mnemonic Keychain item is untouched**.
/// The host passes `keychain_stamp` — an opaque identity/generation stamp of
/// that item (e.g. its creation+modification dates) that changes on every
/// write to it — and Rust binds the marker to BOTH the xpub and the stamp.
/// A marker that still matches proves the previously verified item is the
/// one in the Keychain and skips the resolver entirely — no mnemonic fetch,
/// no derivation. A rewritten mnemonic item, a re-imported wallet, or a
/// missing stamp all fall through to the full resolver check.
///
/// The stamp must cover everything the seed is read from. A host whose
/// resolver has a passphrase callback
/// (`dash_sdk_mnemonic_resolver_create_with_passphrase`) derives the seed from
/// two stored items, so its stamp must change when either is written or
/// deleted, and must tell a wallet with a passphrase from one without. A
/// mnemonic-only stamp there would let a marker match after the passphrase
/// was replaced or removed. A host that cannot build such a stamp passes
/// null, and the full check runs every time.
///
/// Contract: `*out_marker` is set to a heap C string (free with
/// [`platform_wallet_string_free`](crate::platform_wallet_string_free)) ONLY
/// when the full check ran, bound, and a stamp was supplied — that is the
/// host's signal to persist the new marker. It stays null when the supplied
/// marker matched (nothing to persist) and when no stamp was supplied
/// (nothing safe to cache; the host keeps verifying every launch). A
/// mismatched derivation fails with `ErrorInvalidParameter` exactly like the
/// non-cached variant, leaving `*out_marker` null.
///
/// # Safety
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle`; ownership is retained by the caller.
/// - `verified_marker` is **optional**: null means "no marker persisted yet"
///   (first launch); otherwise it must be a valid NUL-terminated UTF-8 C
///   string.
/// - `keychain_stamp` is **optional**: null means "stamp unavailable" and
///   disables the cache for this call; otherwise it must be a valid
///   NUL-terminated UTF-8 C string.
/// - `out_marker` must be a valid `*mut *mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_verify_seed_binds_to_wallet_cached(
    wallet_handle: Handle,
    core_signer_handle: *mut MnemonicResolverHandle,
    verified_marker: *const c_char,
    keychain_stamp: *const c_char,
    out_marker: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    check_ptr!(core_signer_handle);
    check_ptr!(out_marker);
    // Zero-init the out-param before any fallible work so an early return
    // leaves a safe null rather than uninitialized memory the caller might
    // free — same discipline as the QR / profile getters.
    unsafe { *out_marker = std::ptr::null_mut() };

    let marker: Option<String> = if verified_marker.is_null() {
        None
    } else {
        Some(
            unwrap_result_or_return!(unsafe { CStr::from_ptr(verified_marker) }.to_str())
                .to_string(),
        )
    };
    let stamp: Option<String> = if keychain_stamp.is_null() {
        None
    } else {
        Some(
            unwrap_result_or_return!(unsafe { CStr::from_ptr(keychain_stamp) }.to_str())
                .to_string(),
        )
    };
    let signer_addr = core_signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let wallet_id = wallet.wallet_id();
        let network = wallet.network();
        // SAFETY: same lifetime contract as the drain FFI — the caller pins the
        // resolver handle for the duration of this call.
        let provider = unsafe {
            resolver_contact_crypto_provider(
                signer_addr as *mut MnemonicResolverHandle,
                wallet_id,
                network,
            )
        };
        let wallet = wallet.clone();
        block_on_worker(async move {
            wallet
                .verify_seed_binds_with_marker(&provider, marker.as_deref(), stamp.as_deref())
                .await
        })
    });
    let result = unwrap_option_or_return!(option);
    match result {
        Ok((platform_wallet::SeedBindingVerification::MarkerMatched, _)) => {
            PlatformWalletFFIResult::ok()
        }
        Ok((platform_wallet::SeedBindingVerification::Verified, new_marker)) => {
            if let Some(new_marker) = new_marker {
                let c_marker = match std::ffi::CString::new(new_marker) {
                    Ok(c) => c,
                    Err(_) => {
                        return PlatformWalletFFIResult::from(
                            "seed-binding marker contained an interior NUL".to_string(),
                        )
                    }
                };
                unsafe {
                    *out_marker = c_marker.into_raw();
                }
            }
            PlatformWalletFFIResult::ok()
        }
        Err(e @ platform_wallet::PlatformWalletError::SeedMismatch { .. }) => {
            PlatformWalletFFIResult::err_from_wallet_error(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                e.to_string(),
                &e,
            )
        }
        Err(e) => PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            e.to_string(),
        ),
    }
}

/// Total number of queued contact-crypto entries for this wallet — every op
/// kind, **including** the `ContactInfoDecrypt` refreshes that
/// [`platform_wallet_pending_contact_crypto_count`] deliberately excludes.
/// This is the drain scheduler's probe: a signer-present drain should run
/// whenever anything at all is queued, or ContactInfoDecrypt-only queues
/// (cross-device contact metadata) would never be applied. Keep using the
/// filtered count for user-facing "waiting to finish setup" surfaces. Writes
/// the count to `out_count`. Signerless read; safe to poll.
///
/// # Safety
/// - `out_count` must be a valid `*mut u32`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_drainable_contact_crypto_count(
    wallet_handle: Handle,
    out_count: *mut u32,
) -> PlatformWalletFFIResult {
    check_ptr!(out_count);

    // Waited on outside the registry guard — see
    // `platform_wallet_pending_contact_crypto_count`. This one is called
    // inline from the host's unlock path, so a guard held across the wait
    // would freeze that caller AND every other registry user for the
    // duration of whatever holds `wallet_manager`.
    let option =
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone());
    let identity = unwrap_option_or_return!(option);
    let count =
        block_on_worker(async move { identity.dashpay().drainable_contact_crypto_count().await });
    unsafe {
        *out_count = count as u32;
    }
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::contract_bounds::ContractBounds;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{Purpose, SecurityLevel};
    use dpp::system_data_contracts::key_exchange_contract;
    use key_wallet::bip32::DerivationPath;
    use platform_encryption::AutoAcceptKey;
    use platform_wallet::master_key_for_mnemonic;
    use platform_wallet::test_support::TEST_PLATFORM_WALLET_MNEMONIC;
    use platform_wallet::wallet::identity::crypto::auto_accept::parse_dashpay_contact_uri;

    use super::*;
    use crate::handle::NULL_HANDLE;
    use crate::test_fixtures::{message, stored_wallet, test_mnemonic_resolver};

    const OWNER: [u8; 32] = [0x5a; 32];

    /// Hosts compare against these numbers, and a build against an older header keeps them.
    #[test]
    fn should_number_the_intents_and_the_outcomes_of_the_older_sends_as_hosts_read_them() {
        assert_eq!(CONTACT_REQUEST_INTENT_FIRST, 0);
        assert_eq!(CONTACT_REQUEST_INTENT_AGAIN, 1);
        for (number, intent) in [
            (0, ContactRequestIntent::First),
            (1, ContactRequestIntent::Again),
        ] {
            assert_eq!(read_contact_request_intent(number).expect("known"), intent);
        }

        let request =
            || ContactRequest::new([1; 32].into(), [2; 32].into(), 1, 2, 7, vec![7; 96], 0, 0);
        let sent = |missing_shielded_address| ContactRequestOutcome::Sent {
            request: request(),
            missing_shielded_address,
        };
        let not_proved = MissingShieldedAddress::IdentityNotProved;
        for (outcome, number, reason) in [
            (sent(None), 0, 0),
            (sent(Some(not_proved)), 0, 4),
            (ContactRequestOutcome::AlreadySent(request()), 1, 0),
        ] {
            let (mut handle, mut given) = (NULL_HANDLE, 9u8);
            let mut missing = STALE_MISSING;
            unsafe { hand_out_contact_request(outcome, &mut handle, &mut given, &mut missing) };
            assert_eq!((given, missing.reason), (number, reason));
            assert!(!missing.is_expected);
            let reference =
                CONTACT_REQUEST_STORAGE.with_item(handle, |request| request.account_reference);
            assert_eq!(reference, Some(7));
            CONTACT_REQUEST_STORAGE.remove(handle);
        }
    }

    /// What a caller can have left in the out-pointer before a call.
    const STALE_MISSING: MissingShieldedAddressFFI = MissingShieldedAddressFFI {
        reason: u8::MAX,
        is_expected: true,
    };

    /// Hosts compare against these numbers, and take from Rust which reasons are nothing to tell.
    #[test]
    fn should_number_the_reasons_for_a_missing_shielded_address_as_hosts_read_them() {
        assert_eq!(
            MissingShieldedAddressFFI::from(None),
            MissingShieldedAddressFFI {
                reason: MISSING_SHIELDED_ADDRESS_NONE,
                is_expected: false
            }
        );
        assert_eq!(MISSING_SHIELDED_ADDRESS_NONE, 0);
        for (missing, reason, is_expected) in [
            (MissingShieldedAddress::NetworkDoesNotCarryIt, 1, true),
            (MissingShieldedAddress::BuiltWithoutShielded, 2, true),
            (MissingShieldedAddress::ShieldedNotSetUp, 3, false),
            (MissingShieldedAddress::IdentityNotProved, 4, false),
            (MissingShieldedAddress::IdentityChanged, 5, false),
            (MissingShieldedAddress::NoShieldedAccount, 6, false),
            (MissingShieldedAddress::NotWanted, 7, true),
        ] {
            assert_eq!(
                MissingShieldedAddressFFI::from(Some(missing)),
                MissingShieldedAddressFFI {
                    reason,
                    is_expected
                },
                "{missing:?}"
            );
        }
    }

    /// Refused before the wallet is looked up, with the handle and the reason cleared and the outcome
    /// left alone.
    #[test]
    fn should_refuse_an_unknown_intent_on_the_older_public_sends() {
        let signer = std::ptr::NonNull::<SignerHandle>::dangling().as_ptr();
        let resolver = std::ptr::NonNull::<MnemonicResolverHandle>::dangling().as_ptr();
        for unknown in [2, u8::MAX] {
            let (mut handle, mut outcome, mut missing) = (41, 9u8, STALE_MISSING);
            let sent = unsafe {
                platform_wallet_send_contact_request_with_signer(
                    NULL_HANDLE,
                    OWNER.as_ptr(),
                    OWNER.as_ptr(),
                    unknown,
                    false,
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    signer,
                    resolver,
                    &mut handle,
                    &mut outcome,
                    &mut missing,
                )
            };
            assert_eq!(
                sent.code,
                PlatformWalletFFIResultCode::ErrorInvalidParameter
            );
            assert_eq!((handle, outcome), (NULL_HANDLE, 9));
            assert_eq!(missing, MissingShieldedAddressFFI::default());

            let mut handle = 41;
            missing = STALE_MISSING;
            let sent = unsafe {
                platform_wallet_send_contact_request_from_qr(
                    NULL_HANDLE,
                    OWNER.as_ptr(),
                    c"dash:?du=alice&dapk=x".as_ptr(),
                    unknown,
                    false,
                    signer,
                    resolver,
                    &mut handle,
                    &mut outcome,
                    &mut missing,
                )
            };
            assert_eq!(
                sent.code,
                PlatformWalletFFIResultCode::ErrorInvalidParameter
            );
            assert_eq!((handle, outcome), (NULL_HANDLE, 9));
            assert_eq!(missing, MissingShieldedAddressFFI::default());
        }
    }

    /// An identity without keys for key exchanges, where the network does not answer: the code is the
    /// one of the older types, with nothing recorded. The function that gives the text alone gives a
    /// code of the same owner.
    #[test]
    fn should_give_a_contact_code_with_its_kind_and_its_expiry() {
        let (_manager, wallet) = stored_wallet(Some(OWNER));
        let resolver = test_mnemonic_resolver();
        let mut shown = ShownContactCodeFFI {
            kind: 9,
            valid_until: 9,
            ..ShownContactCodeFFI::empty()
        };
        let result = unsafe {
            platform_wallet_show_contact_code(
                wallet,
                OWNER.as_ptr(),
                c"alice".as_ptr(),
                resolver,
                &mut shown,
            )
        };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::Success,
            "{}",
            message(&result)
        );
        assert_eq!(shown.kind, CONTACT_CODE_KIND_OLDER_REQUEST);
        assert!(!shown.recorded);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after 1970")
            .as_secs();
        assert!((now + 3_500..=now + 3_600).contains(&u64::from(shown.valid_until)));
        let mut text = std::ptr::null_mut();
        let alone = unsafe {
            platform_wallet_build_auto_accept_qr(
                wallet,
                OWNER.as_ptr(),
                c"alice".as_ptr(),
                resolver,
                &mut text,
            )
        };
        assert_eq!(alone.code, PlatformWalletFFIResultCode::Success);
        for code in [shown.code, text] {
            let read = unsafe { CStr::from_ptr(code) }.to_str().expect("UTF-8");
            assert_eq!(contact_code_username(read).expect("a code"), "alice");
            unsafe { crate::platform_wallet_string_free(code) };
        }

        for (wallet, owner, username, resolver) in [
            (NULL_HANDLE, OWNER.as_ptr(), c"alice".as_ptr(), resolver),
            (wallet, std::ptr::null(), c"alice".as_ptr(), resolver),
            (wallet, OWNER.as_ptr(), std::ptr::null(), resolver),
            (wallet, OWNER.as_ptr(), c"\xff".as_ptr(), resolver),
            (
                wallet,
                OWNER.as_ptr(),
                c"alice".as_ptr(),
                std::ptr::null_mut(),
            ),
        ] {
            let mut shown = ShownContactCodeFFI {
                kind: 9,
                valid_until: 9,
                recorded: true,
                ..ShownContactCodeFFI::empty()
            };
            let mut text = std::ptr::NonNull::<c_char>::dangling().as_ptr();
            let refused = unsafe {
                [
                    platform_wallet_show_contact_code(
                        wallet, owner, username, resolver, &mut shown,
                    ),
                    platform_wallet_build_auto_accept_qr(
                        wallet, owner, username, resolver, &mut text,
                    ),
                ]
            };
            for refused in refused {
                assert_ne!(refused.code, PlatformWalletFFIResultCode::Success);
            }
            assert!(shown.code.is_null() && text.is_null());
            assert_eq!(
                (shown.kind, shown.valid_until, shown.recorded),
                (0, 0, false)
            );
        }
        PLATFORM_WALLET_STORAGE.remove(wallet);
        unsafe { rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    /// The code of an identity that can use key exchanges, from the host's resolver on: its key is made
    /// at the path of its own. The private key at the older code's path leads to another.
    #[test]
    fn should_make_the_key_of_a_new_contact_code_at_its_own_path() {
        let (_manager, wallet) = stored_wallet(Some(OWNER));
        let resolver = test_mnemonic_resolver();
        let key = |id, key_type, purpose, contract_bounds| {
            IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id,
                purpose,
                security_level: SecurityLevel::MEDIUM,
                contract_bounds,
                key_type,
                ..Default::default()
            })
        };
        let for_exchanges = ContractBounds::SingleContractDocumentType {
            id: key_exchange_contract::ID,
            document_type_name: "keyExchange".to_string(),
        };
        PLATFORM_WALLET_STORAGE
            .with_item(wallet, |wallet| {
                let mut manager = runtime().block_on(wallet.wallet_manager().write());
                let identity = &mut manager
                    .get_wallet_info_mut(&wallet.wallet_id())
                    .expect("the wallet's info")
                    .identity_manager
                    .managed_identity_mut(&Identifier::from(OWNER))
                    .expect("the identity")
                    .identity;
                identity.add_public_keys([
                    key(1, KeyType::ECDSA_P384, Purpose::AUTHENTICATION, None),
                    key(
                        2,
                        KeyType::ML_KEM_768_ECDH_P384,
                        Purpose::DECRYPTION,
                        Some(for_exchanges),
                    ),
                ]);
            })
            .expect("the wallet");

        let mut shown = ShownContactCodeFFI::empty();
        let result = unsafe {
            platform_wallet_show_contact_code(
                wallet,
                OWNER.as_ptr(),
                c"alice".as_ptr(),
                resolver,
                &mut shown,
            )
        };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::Success,
            "{}",
            message(&result)
        );
        assert_eq!(shown.kind, CONTACT_CODE_KIND_KEY_EXCHANGE_REQUEST);
        let text = unsafe { CStr::from_ptr(shown.code) }
            .to_str()
            .expect("UTF-8");
        let (_, code) = parse_dashpay_contact_uri(text).expect("a code");

        let expiry = shown.valid_until;
        let network = key_wallet::Network::Testnet;
        let master = master_key_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "", network);
        let master = master.expect("the master key");
        for (path, is_its_own) in [
            (format!("m/9'/1'/16'/{expiry}'/0'"), true),
            (format!("m/9'/1'/16'/{expiry}'"), false),
        ] {
            let path = DerivationPath::from_str(&path).expect("a path");
            let derived = master.derive_priv(&path).expect("a key");
            let key = AutoAcceptKey::derive(&derived.private_key.to_bytes(), &OWNER);
            assert_eq!(code == key.to_code(expiry).to_vec(), is_its_own, "{path}");
        }
        unsafe { crate::platform_wallet_string_free(shown.code) };
        PLATFORM_WALLET_STORAGE.remove(wallet);
        unsafe { rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    /// A wallet gives the code of its own identities only, by either function: not of one it observes,
    /// nor of one it does not know.
    #[test]
    fn should_give_no_contact_code_of_an_identity_that_is_not_the_wallets_own() {
        const OBSERVED: [u8; 32] = [0x5b; 32];
        let (_manager, wallet) = stored_wallet(Some(OWNER));
        let resolver = test_mnemonic_resolver();
        PLATFORM_WALLET_STORAGE
            .with_item(wallet, |wallet| {
                let observed = Identity::V0(IdentityV0 {
                    id: Identifier::from(OBSERVED),
                    ..Default::default()
                });
                let mut manager = runtime().block_on(wallet.wallet_manager().write());
                manager
                    .get_wallet_info_mut(&wallet.wallet_id())
                    .expect("the wallet's info")
                    .identity_manager
                    .add_out_of_wallet_identity(observed, wallet.persister())
                    .expect("observed");
            })
            .expect("the wallet");
        for identity in [OBSERVED, [0xEE; 32]] {
            let mut shown = ShownContactCodeFFI {
                kind: 9,
                ..ShownContactCodeFFI::empty()
            };
            let mut text = std::ptr::NonNull::<c_char>::dangling().as_ptr();
            let (owner, alice) = (identity.as_ptr(), c"alice".as_ptr());
            let refused = unsafe {
                [
                    platform_wallet_show_contact_code(wallet, owner, alice, resolver, &mut shown),
                    platform_wallet_build_auto_accept_qr(wallet, owner, alice, resolver, &mut text),
                ]
            };
            for refused in refused {
                assert_eq!(
                    refused.code,
                    PlatformWalletFFIResultCode::ErrorIdentityNotFound,
                    "{}",
                    message(&refused)
                );
            }
            assert!(shown.code.is_null() && shown.kind == 0 && text.is_null());
        }
        PLATFORM_WALLET_STORAGE.remove(wallet);
        unsafe { rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    /// Called from inside a Tokio runtime, as from a callback of the wallet, the calls that block are
    /// refused with their outputs reset. The two that only read what they are given answer there too.
    #[test]
    fn should_refuse_the_blocking_contact_code_calls_inside_a_runtime() {
        let resolver = test_mnemonic_resolver();
        let code = CString::new(format!(
            "dash:?du=bob&dapk={}",
            bs58::encode([&[0x80, 1, 2, 3, 4, 0x20][..], &[1; 32]].concat()).into_string()
        ))
        .expect("no NUL");
        let mut shown = ShownContactCodeFFI {
            kind: 9,
            valid_until: 9,
            recorded: true,
            ..ShownContactCodeFFI::empty()
        };
        let mut text = std::ptr::NonNull::<c_char>::dangling().as_ptr();
        let mut senders = IdentifierArray {
            items: std::ptr::NonNull::dangling().as_ptr(),
            count: 3,
        };
        let mut kind = 0;
        let (refused, read) = runtime().block_on(async {
            let (wallet, owner, alice) = (NULL_HANDLE, OWNER.as_ptr(), c"alice".as_ptr());
            unsafe {
                let refused = [
                    platform_wallet_show_contact_code(wallet, owner, alice, resolver, &mut shown),
                    platform_wallet_build_auto_accept_qr(wallet, owner, alice, resolver, &mut text),
                    platform_wallet_get_contact_requests_from_code(wallet, owner, &mut senders),
                ];
                let read = platform_wallet_contact_code_kind(code.as_ptr(), &mut kind);
                (refused, read)
            }
        });
        for refused in refused {
            assert_eq!(
                refused.code,
                PlatformWalletFFIResultCode::ErrorWalletOperation
            );
            let message = message(&refused);
            assert!(message.contains("outside any Tokio runtime"), "{message}");
        }
        assert!(shown.code.is_null() && text.is_null() && senders.items.is_null());
        assert_eq!(
            (shown.kind, shown.valid_until, shown.recorded, senders.count),
            (0, 0, false, 0)
        );
        assert_eq!(read.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(kind, CONTACT_CODE_KIND_KEY_EXCHANGE_REQUEST);
        unsafe { rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    #[test]
    fn should_give_no_request_from_a_code_where_there_is_none() {
        let (_manager, wallet) = stored_wallet(Some(OWNER));
        let ask = |wallet, identity: *const u8| {
            let mut senders = IdentifierArray {
                items: std::ptr::NonNull::dangling().as_ptr(),
                count: 3,
            };
            let result = unsafe {
                platform_wallet_get_contact_requests_from_code(wallet, identity, &mut senders)
            };
            assert!(senders.items.is_null() && senders.count == 0);
            result.code
        };
        assert_eq!(
            ask(wallet, OWNER.as_ptr()),
            PlatformWalletFFIResultCode::Success
        );
        assert_eq!(
            ask(wallet, [0xEE; 32].as_ptr()),
            PlatformWalletFFIResultCode::ErrorIdentityNotFound
        );
        assert_ne!(
            ask(wallet, std::ptr::null()),
            PlatformWalletFFIResultCode::Success
        );
        assert_eq!(
            ask(NULL_HANDLE, OWNER.as_ptr()),
            PlatformWalletFFIResultCode::NotFound
        );
        PLATFORM_WALLET_STORAGE.remove(wallet);
    }

    /// The username of a code the wallet's own encoder makes, and the wallet's refusal of a text
    /// that is none, without the key the code holds.
    #[test]
    fn should_read_the_username_of_a_scanned_contact_code() {
        let read = |code: *const c_char| {
            let mut username = std::ptr::NonNull::<c_char>::dangling().as_ptr();
            let result = unsafe { platform_wallet_contact_code_username(code, &mut username) };
            (result, username)
        };
        // A key blob: its type, its expiry, its length and a secp256k1 key
        let mut blob = vec![0, 0, 0, 3, 231, 32];
        blob.extend([0x11; 32]);
        let key = bs58::encode(&blob).into_string();
        let code = CString::new(format!("dash:?du=bobspizza&dapk={key}")).expect("no NUL");
        let (result, username) = read(code.as_ptr());
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::Success,
            "{}",
            crate::test_fixtures::message(&result)
        );
        let name = unsafe { CStr::from_ptr(username) }
            .to_str()
            .expect("UTF-8")
            .to_string();
        unsafe { crate::platform_wallet_string_free(username) };
        assert_eq!(name, "bobspizza");

        let cut = CString::new(format!("dash:?du=bobspizza&dapk={}", &key[..20])).expect("no NUL");
        for refused in [
            c"bobspizza".as_ptr(),
            cut.as_ptr(),
            c"\xff".as_ptr(),
            std::ptr::null(),
        ] {
            let (result, username) = read(refused);
            assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
            assert!(username.is_null());
            assert!(!crate::test_fixtures::message(&result).contains(&key[..20]));
        }
        // The same key read as the kind it is, and one of the other kind
        let kind_of = |code: *const c_char| {
            let mut kind = 9;
            let result = unsafe { platform_wallet_contact_code_kind(code, &mut kind) };
            (result.code == PlatformWalletFFIResultCode::Success, kind)
        };
        blob[0] = 0x80;
        let other = bs58::encode(&blob).into_string();
        let other = CString::new(format!("dash:?du=bobspizza&dapk={other}")).expect("no NUL");
        assert_eq!(CONTACT_CODE_KIND_OLDER_REQUEST, 1);
        assert_eq!(CONTACT_CODE_KIND_KEY_EXCHANGE_REQUEST, 2);
        assert_eq!(kind_of(code.as_ptr()), (true, 1));
        assert_eq!(kind_of(other.as_ptr()), (true, 2));
        for refused in [cut.as_ptr(), c"\xff".as_ptr(), std::ptr::null()] {
            assert_eq!(kind_of(refused), (false, 0));
        }
        assert_eq!(
            unsafe { platform_wallet_contact_code_kind(code.as_ptr(), std::ptr::null_mut()) }.code,
            PlatformWalletFFIResultCode::ErrorNullPointer
        );
        let (result, username) = read(other.as_ptr());
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        unsafe { crate::platform_wallet_string_free(username) };

        let no_output =
            unsafe { platform_wallet_contact_code_username(code.as_ptr(), std::ptr::null_mut()) };
        assert_eq!(
            no_output.code,
            PlatformWalletFFIResultCode::ErrorNullPointer
        );
    }

    mod private_store_scan_errors {
        use super::*;
        use platform_wallet::ContactCryptoProvider;
        use rs_sdk_ffi::{
            dash_sdk_mnemonic_resolver_create, dash_sdk_mnemonic_resolver_destroy,
            mnemonic_resolver_result,
        };
        use std::ffi::c_void;
        use std::str::FromStr;

        unsafe extern "C" fn no_mnemonic(
            _ctx: *const c_void,
            _wallet_id_bytes: *const u8,
            _out_buf: *mut c_char,
            _out_capacity: usize,
            _out_len: *mut usize,
        ) -> i32 {
            mnemonic_resolver_result::NOT_FOUND
        }

        unsafe extern "C" fn noop_destroy(_ctx: *mut c_void) {}

        /// A scan of the private store whose resolver holds no mnemonic for the
        /// wallet reaches the host as the key-unavailable outcome (code 31), as
        /// a signer's missing key does, so the host routes it to key repair
        /// instead of reading a generic failure.
        #[test]
        fn should_report_a_missing_mnemonic_while_scanning_as_key_unavailable() {
            let resolver = unsafe {
                dash_sdk_mnemonic_resolver_create(std::ptr::null_mut(), no_mnemonic, noop_destroy)
            };
            let provider = unsafe {
                resolver_contact_crypto_provider(resolver, [0u8; 32], key_wallet::Network::Testnet)
            };
            let keys = PrivateDocumentKeyPaths {
                recipients: vec![(
                    Identifier::from([0xB0; 32]),
                    vec![(
                        2,
                        key_wallet::bip32::DerivationPath::from_str("m/9'/1'/5'/0'/0'/1'/2'")
                            .expect("valid path"),
                    )],
                )],
                senders: Vec::new(),
            };
            let page = PrivateDocumentEntries {
                chunk_power: None,
                entries: Vec::new(),
                total_count: 0,
            };
            let error = runtime()
                .block_on(provider.scan_private_document_page(
                    &keys,
                    Identifier::from([0xD0; 32]),
                    "privateContactRequest",
                    0,
                    &page,
                ))
                .expect_err("no mnemonic, no keys");
            let result = PlatformWalletFFIResult::from(error);
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable
            );

            // Another resolver failure keeps the code it had.
            let other = PlatformWalletFFIResult::from(private_document_signer_error(
                MnemonicResolverSignerError::BufferTooSmall,
            ));
            assert_ne!(
                other.code,
                PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable
            );

            unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
        }
    }

    /// A test wallet's mnemonic, counting how often the resolver reads it.
    unsafe extern "C" fn counting_resolve(
        ctx: *const std::ffi::c_void,
        _wallet_id_bytes: *const u8,
        out_buf: *mut c_char,
        out_capacity: usize,
        out_len: *mut usize,
    ) -> i32 {
        const PHRASE: &str =
            "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon \
             abandon about";
        (*(ctx as *const std::sync::atomic::AtomicUsize))
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let phrase = PHRASE.as_bytes();
        if phrase.len() + 1 > out_capacity {
            return rs_sdk_ffi::mnemonic_resolver_result::BUFFER_TOO_SMALL;
        }
        std::ptr::copy_nonoverlapping(phrase.as_ptr() as *const c_char, out_buf, phrase.len());
        *out_buf.add(phrase.len()) = 0;
        *out_len = phrase.len();
        rs_sdk_ffi::mnemonic_resolver_result::SUCCESS
    }

    unsafe extern "C" fn missing_resolve(
        _ctx: *const std::ffi::c_void,
        _wallet_id_bytes: *const u8,
        _out_buf: *mut c_char,
        _out_capacity: usize,
        _out_len: *mut usize,
    ) -> i32 {
        rs_sdk_ffi::mnemonic_resolver_result::NOT_FOUND
    }

    unsafe extern "C" fn noop_destroy(_ctx: *mut std::ffi::c_void) {}

    /// A page of entries no key of the wallet opens.
    fn store_page(start: u64, len: u64, total_count: u64) -> PrivateDocumentEntries {
        PrivateDocumentEntries {
            chunk_power: None,
            entries: (start..start + len)
                .map(|position| {
                    dash_sdk::platform::private_document_entries::PrivateDocumentEntry {
                        position,
                        block_height: position,
                        block_time_ms: position,
                        data: vec![position as u8; 589],
                    }
                })
                .collect(),
            total_count,
        }
    }

    /// The resolver-backed provider scans DashPay's private store, which a
    /// public send or accept reads first: a page, and a batch of pages with
    /// one Keychain read for the batch. A missing mnemonic is the
    /// key-unavailable error, never an empty page.
    #[test]
    fn should_scan_a_page_and_a_batch_with_one_resolve_each() {
        use platform_wallet::ContactCryptoProvider;
        use std::str::FromStr;

        let path =
            |path: &str| key_wallet::bip32::DerivationPath::from_str(path).expect("a valid path");
        let identity_id = Identifier::from([0xB0; 32]);
        let keys = PrivateDocumentKeyPaths {
            recipients: vec![(identity_id, vec![(2, path("m/9'/1'/5'/0'/0'/1'/2'"))])],
            senders: vec![(identity_id, 1, path("m/9'/1'/5'/0'/0'/0'/1'"))],
        };
        let contract_id = Identifier::from([0x44; 32]);
        let resolves = std::sync::atomic::AtomicUsize::new(0);
        let resolver = unsafe {
            rs_sdk_ffi::dash_sdk_mnemonic_resolver_create(
                &resolves as *const std::sync::atomic::AtomicUsize as *mut std::ffi::c_void,
                counting_resolve,
                noop_destroy,
            )
        };
        let provider = unsafe {
            resolver_contact_crypto_provider(resolver, [0u8; 32], key_wallet::Network::Testnet)
        };
        let reads = || resolves.load(std::sync::atomic::Ordering::SeqCst);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime");

        let first = store_page(0, 4, 6);
        let page = runtime
            .block_on(provider.scan_private_document_page(
                &keys,
                contract_id,
                "privateContactRequest",
                0,
                &first,
            ))
            .expect("the provider scans a page");
        assert_eq!(reads(), 1);
        assert!(page.is_of_store(&contract_id, "privateContactRequest"));
        assert_eq!(page.next_position, 4);
        assert!(page.received.is_empty() && page.sent.is_empty() && page.rejected.is_empty());

        let second = store_page(4, 2, 6);
        let batch = runtime
            .block_on(provider.scan_private_document_pages(
                &keys,
                contract_id,
                "privateContactRequest",
                &[(0, &first), (4, &second)],
            ))
            .expect("the provider scans a batch");
        assert_eq!(reads(), 2, "one Keychain read for the batch");
        assert_eq!(
            batch
                .iter()
                .map(|scan| (scan.next_position, scan.is_complete()))
                .collect::<Vec<_>>(),
            vec![(4, false), (6, true)]
        );
        unsafe { rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver) };

        let missing = unsafe {
            rs_sdk_ffi::dash_sdk_mnemonic_resolver_create(
                std::ptr::null_mut(),
                missing_resolve,
                noop_destroy,
            )
        };
        let provider = unsafe {
            resolver_contact_crypto_provider(missing, [0u8; 32], key_wallet::Network::Testnet)
        };
        let refused = runtime.block_on(provider.scan_private_document_pages(
            &keys,
            contract_id,
            "privateContactRequest",
            &[(0, &first)],
        ));
        assert!(
            matches!(refused, Err(PlatformWalletError::Sdk(_))),
            "the key is unavailable: {refused:?}"
        );
        unsafe { rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(missing) };
    }

    /// The resolver-backed provider, the one both apps send contact requests through, derives
    /// an identity's MASTER key hash from the resolved seed for every type: the composite
    /// post-quantum key a new identity registers, which the trait's default refuses, and the
    /// secp256k1 key of an older one. Each is the SDK's hash for the wallet's seed at that
    /// index. A missing mnemonic is the key-unavailable error.
    #[test]
    fn should_derive_the_master_key_hash_of_every_type_from_the_resolved_seed() {
        use dash_sdk::platform::identity_keys::master_key_hash_of_type;
        use platform_wallet::ContactCryptoProvider;

        const PHRASE: &str = "abandon abandon abandon abandon abandon abandon abandon abandon \
                              abandon abandon abandon about";
        let seed = *key_wallet::Mnemonic::from_phrase(PHRASE)
            .expect("a valid mnemonic")
            .to_seed("");
        let resolves = std::sync::atomic::AtomicUsize::new(0);
        let resolver = unsafe {
            rs_sdk_ffi::dash_sdk_mnemonic_resolver_create(
                &resolves as *const std::sync::atomic::AtomicUsize as *mut std::ffi::c_void,
                counting_resolve,
                noop_destroy,
            )
        };
        let provider = unsafe {
            resolver_contact_crypto_provider(resolver, [0u8; 32], key_wallet::Network::Testnet)
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime");

        for key_type in [KeyType::ML_DSA_65_ECDSA_P384, KeyType::ECDSA_SECP256K1] {
            let hash = runtime
                .block_on(provider.master_key_hash(key_wallet::Network::Testnet, key_type, 3))
                .unwrap_or_else(|e| panic!("{key_type}: {e}"));
            assert_eq!(
                hash,
                master_key_hash_of_type(&seed, key_wallet::Network::Testnet, key_type, 3)
                    .expect("derives"),
                "{key_type}"
            );
        }
        assert_eq!(resolves.load(std::sync::atomic::Ordering::SeqCst), 2);
        unsafe { rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver) };

        let missing = unsafe {
            rs_sdk_ffi::dash_sdk_mnemonic_resolver_create(
                std::ptr::null_mut(),
                missing_resolve,
                noop_destroy,
            )
        };
        let provider = unsafe {
            resolver_contact_crypto_provider(missing, [0u8; 32], key_wallet::Network::Testnet)
        };
        let refused = runtime.block_on(provider.master_key_hash(
            key_wallet::Network::Testnet,
            KeyType::ML_DSA_65_ECDSA_P384,
            3,
        ));
        assert!(
            matches!(refused, Err(PlatformWalletError::Sdk(_))),
            "the key is unavailable: {refused:?}"
        );
        unsafe { rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(missing) };
    }

    /// The provider both apps send contact requests through gives the viewing keys the wallet binds
    /// a new identity's shielded account with: those of the wallet's seed, all from one resolve. A
    /// missing mnemonic is the key-unavailable error, and a key type the seed derives none of is
    /// told apart from it.
    #[cfg(feature = "shielded")]
    #[test]
    fn should_derive_shielded_viewing_keys_from_one_resolved_seed() {
        use platform_wallet::wallet::shielded::OrchardKeySet;
        use platform_wallet::ContactCryptoProvider;
        use std::sync::atomic::{AtomicUsize, Ordering};

        const PHRASE: &str = "abandon abandon abandon abandon abandon abandon abandon abandon \
                              abandon abandon abandon about";
        let network = key_wallet::Network::Testnet;
        let seed = key_wallet::Mnemonic::from_phrase(PHRASE)
            .expect("a valid mnemonic")
            .to_seed("");
        let accounts = [0, platform_wallet::SHIELDED_IDENTITY_ACCOUNT_BASE + 3];
        let resolves = AtomicUsize::new(0);
        let resolver = unsafe {
            rs_sdk_ffi::dash_sdk_mnemonic_resolver_create(
                &resolves as *const AtomicUsize as *mut std::ffi::c_void,
                counting_resolve,
                noop_destroy,
            )
        };
        let provider = unsafe { resolver_contact_crypto_provider(resolver, [0u8; 32], network) };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime");

        let keys = runtime
            .block_on(provider.shielded_viewing_keys(network, &accounts))
            .expect("the viewing keys");
        assert_eq!(
            keys,
            accounts.map(|account| {
                OrchardKeySet::from_seed(&seed[..], network, account)
                    .expect("derives")
                    .viewing_keys()
                    .to_fvk_bytes()
            })
        );
        assert_eq!(resolves.load(Ordering::SeqCst), 1);
        let underivable =
            runtime.block_on(provider.master_key_hash(network, KeyType::BIP13_SCRIPT_HASH, 3));
        assert!(
            matches!(underivable, Err(PlatformWalletError::KeyDerivation(_))),
            "{underivable:?}"
        );
        unsafe { rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver) };

        let missing = unsafe {
            rs_sdk_ffi::dash_sdk_mnemonic_resolver_create(
                std::ptr::null_mut(),
                missing_resolve,
                noop_destroy,
            )
        };
        let provider = unsafe { resolver_contact_crypto_provider(missing, [0u8; 32], network) };
        let refused = runtime
            .block_on(provider.shielded_viewing_keys(network, &accounts))
            .expect_err("no mnemonic");
        assert_eq!(
            PlatformWalletFFIResult::from(refused).code,
            PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable
        );
        unsafe { rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(missing) };
    }

    /// A private sync whose resolver has no mnemonic is refused at its seed check, before any
    /// page is read, with the key-unavailable code (31), as the page scan is, so a host routes
    /// it to key repair rather than reporting an unknown failure.
    #[test]
    fn should_report_a_missing_mnemonic_at_the_private_sync_seed_check_as_key_unavailable() {
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::identity::v0::IdentityV0;
        use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
        use key_wallet::wallet::initialization::WalletAccountCreationOptions;

        let manager = crate::test_fixtures::mock_manager();
        let wallet = runtime()
            .block_on(manager.create_wallet_from_seed_bytes(
                key_wallet::Network::Testnet,
                &[7; 64],
                WalletAccountCreationOptions::Default,
                Some(0),
            ))
            .expect("a wallet");
        let key = secp256k1::PublicKey::from_secret_key(
            &secp256k1::SecretKey::from_secret_bytes([3; 32]).expect("a secret key"),
        );
        let identity = Identity::V0(IdentityV0 {
            id: Identifier::from([0xB1; 32]),
            public_keys: [(
                1,
                IdentityPublicKey::V0(IdentityPublicKeyV0 {
                    id: 1,
                    purpose: Purpose::ENCRYPTION,
                    security_level: SecurityLevel::MEDIUM,
                    contract_bounds: None,
                    key_type: KeyType::ECDSA_SECP256K1,
                    read_only: false,
                    data: BinaryData::new(key.serialize().to_vec()),
                    disabled_at: None,
                }),
            )]
            .into_iter()
            .collect(),
            balance: 0,
            revision: 0,
        });
        runtime().block_on(async {
            let mut wm = wallet.wallet_manager().write().await;
            wm.get_wallet_info_mut(&wallet.wallet_id())
                .expect("the wallet's info")
                .identity_manager
                .add_identity(identity, 0, wallet.wallet_id(), wallet.persister())
                .expect("the identity");
        });

        let missing = unsafe {
            rs_sdk_ffi::dash_sdk_mnemonic_resolver_create(
                std::ptr::null_mut(),
                missing_resolve,
                noop_destroy,
            )
        };
        let provider = unsafe {
            resolver_contact_crypto_provider(
                missing,
                wallet.wallet_id(),
                key_wallet::Network::Testnet,
            )
        };
        let refused = runtime().block_on(
            wallet
                .identity()
                .dashpay()
                .sync_private_contact_requests(&provider, 1),
        );
        let error = refused.expect_err("the mnemonic is missing");
        assert_eq!(
            PlatformWalletFFIResult::from(error).code,
            PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable
        );
        unsafe { rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(missing) };
    }

    // Marshalling-boundary coverage for the verify entry point, replacing what
    // the removed attach FFI's input-validation tests upheld. The crypto
    // semantics (matching seed binds, wrong seed rejected) are pinned library-
    // side in `platform_wallet::...::seed_binding`.

    /// A null `core_signer_handle` is rejected with `ErrorNullPointer` (the
    /// `check_ptr!` contract) before any wallet lookup.
    #[test]
    fn verify_seed_binds_null_signer_is_null_pointer() {
        let r = unsafe { platform_wallet_verify_seed_binds_to_wallet(1, std::ptr::null_mut()) };
        assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }

    /// An unknown `wallet_handle` surfaces `NotFound` via the `with_item`
    /// lookup miss. The signer handle is never dereferenced (the wallet lookup
    /// fails first), so a non-null dummy pointer is safe here.
    #[test]
    fn verify_seed_binds_unknown_wallet_is_not_found() {
        let dummy_signer = std::ptr::dangling_mut::<MnemonicResolverHandle>();
        let r = unsafe { platform_wallet_verify_seed_binds_to_wallet(0xDEAD_BEEF, dummy_signer) };
        assert_eq!(r.code, PlatformWalletFFIResultCode::NotFound);
    }

    /// The cached variant rejects a null `core_signer_handle` with
    /// `ErrorNullPointer` before any wallet lookup — same `check_ptr!`
    /// contract as the non-cached entry point.
    #[test]
    fn verify_seed_binds_cached_null_signer_is_null_pointer() {
        let mut out_marker: *mut c_char = std::ptr::null_mut();
        let r = unsafe {
            platform_wallet_verify_seed_binds_to_wallet_cached(
                1,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                &mut out_marker,
            )
        };
        assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        assert!(out_marker.is_null());
    }

    /// The cached variant rejects a null `out_marker` with `ErrorNullPointer`.
    #[test]
    fn verify_seed_binds_cached_null_out_marker_is_null_pointer() {
        let dummy_signer = std::ptr::dangling_mut::<MnemonicResolverHandle>();
        let r = unsafe {
            platform_wallet_verify_seed_binds_to_wallet_cached(
                1,
                dummy_signer,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }

    /// An unknown `wallet_handle` surfaces `NotFound` via the `with_item`
    /// lookup miss, and `*out_marker` is left at the zero-initialized null.
    /// A null `verified_marker` is the legitimate "no marker yet" input, so
    /// this also covers that path's marshalling. The signer handle is never
    /// dereferenced (the wallet lookup fails first).
    #[test]
    fn verify_seed_binds_cached_unknown_wallet_is_not_found() {
        let dummy_signer = std::ptr::dangling_mut::<MnemonicResolverHandle>();
        let mut out_marker: *mut c_char = std::ptr::dangling_mut();
        let r = unsafe {
            platform_wallet_verify_seed_binds_to_wallet_cached(
                0xDEAD_BEEF,
                dummy_signer,
                std::ptr::null(),
                std::ptr::null(),
                &mut out_marker,
            )
        };
        assert_eq!(r.code, PlatformWalletFFIResultCode::NotFound);
        assert!(
            out_marker.is_null(),
            "out_marker is zero-initialized before the lookup"
        );
    }

    /// Prepare rejects each null required pointer with `ErrorNullPointer`
    /// before any wallet lookup, and publishes no payment handle.
    #[test]
    fn should_reject_null_pointers_on_prepare() {
        let id = [0u8; 32];
        let dummy_signer = std::ptr::dangling_mut::<MnemonicResolverHandle>();
        let mut payment: Handle = 0x5EED;
        let mut fee: u64 = 0;
        let mut total: u64 = 0;
        let mut txid = [0u8; 32];
        type Outs = (
            *mut MnemonicResolverHandle,
            *mut Handle,
            *mut u64,
            *mut u64,
            *mut [u8; 32],
        );
        let cases: [Outs; 5] = [
            (
                std::ptr::null_mut(),
                &mut payment,
                &mut fee,
                &mut total,
                &mut txid,
            ),
            (
                dummy_signer,
                std::ptr::null_mut(),
                &mut fee,
                &mut total,
                &mut txid,
            ),
            (
                dummy_signer,
                &mut payment,
                std::ptr::null_mut(),
                &mut total,
                &mut txid,
            ),
            (
                dummy_signer,
                &mut payment,
                &mut fee,
                std::ptr::null_mut(),
                &mut txid,
            ),
            (
                dummy_signer,
                &mut payment,
                &mut fee,
                &mut total,
                std::ptr::null_mut(),
            ),
        ];
        for (signer, out_payment, out_fee, out_total, out_txid) in cases {
            let r = unsafe {
                platform_wallet_prepare_dashpay_payment(
                    1,
                    id.as_ptr(),
                    id.as_ptr(),
                    1_000,
                    std::ptr::null(),
                    signer,
                    out_payment,
                    out_fee,
                    out_total,
                    out_txid,
                )
            };
            assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        }
        assert_eq!(payment, 0x5EED, "no handle is written on a pointer failure");
    }

    /// An unknown wallet fails the prepare and leaves `*out_payment` at the
    /// null handle, so a caller can never mistake a failure for a payment.
    #[test]
    fn should_publish_no_handle_when_preparing_for_an_unknown_wallet() {
        let id = [0u8; 32];
        let dummy_signer = std::ptr::dangling_mut::<MnemonicResolverHandle>();
        let mut payment: Handle = 0x5EED;
        let mut fee: u64 = 7;
        let mut total: u64 = 7;
        let mut txid = [0xAAu8; 32];
        let r = unsafe {
            platform_wallet_prepare_dashpay_payment(
                0xDEAD_BEEF,
                id.as_ptr(),
                id.as_ptr(),
                1_000,
                std::ptr::null(),
                dummy_signer,
                &mut payment,
                &mut fee,
                &mut total,
                &mut txid,
            )
        };
        assert_eq!(r.code, PlatformWalletFFIResultCode::NotFound);
        assert_eq!(payment, NULL_HANDLE);
        assert_eq!(
            (fee, total, txid),
            (7, 7, [0xAAu8; 32]),
            "fee, total and txid are written only on success"
        );
    }

    /// Send, abandon and free with a payment handle that is not (or no
    /// longer) held: send and abandon report `NotFound` without touching the
    /// outputs, and free stays a no-op however often it is called.
    #[test]
    fn should_consume_nothing_for_an_unknown_prepared_payment_handle() {
        let mut txid = [0xAAu8; 32];
        let mut fee: u64 = 7;
        let r = unsafe {
            platform_wallet_send_prepared_dashpay_payment(
                0xDEAD_BEEF,
                0xDEAD_BEEF,
                &mut txid,
                &mut fee,
            )
        };
        assert_eq!(r.code, PlatformWalletFFIResultCode::NotFound);
        assert_eq!(txid, [0xAAu8; 32]);
        assert_eq!(fee, 7);

        // A null `out_txid` with a handle that is not held is still a lookup
        // miss: nothing to abandon, nothing written.
        let r = unsafe {
            platform_wallet_send_prepared_dashpay_payment(
                0xDEAD_BEEF,
                0xDEAD_BEEF,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(r.code, PlatformWalletFFIResultCode::NotFound);

        for _ in 0..2 {
            let r = platform_wallet_abandon_prepared_dashpay_payment(0xDEAD_BEEF);
            assert_eq!(r.code, PlatformWalletFFIResultCode::NotFound);
            platform_wallet_prepared_dashpay_payment_free(0xDEAD_BEEF);
        }
    }

    type TestCore = platform_wallet::CoreWallet<platform_wallet::broadcaster::SpvBroadcaster>;

    /// Try to sign a payment on `core`'s single fixture UTXO, reserving it.
    fn try_finalize_on_the_only_input(
        core: &TestCore,
        signer: &platform_wallet::test_support::WalletSigner,
        tag: u8,
    ) -> Result<platform_wallet::SignedCoreTransaction, platform_wallet::PlatformWalletError> {
        use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
        use platform_wallet::core_transaction_builder;

        runtime().block_on(core.finalize_transaction(
            core_transaction_builder().add_output(
                &dashcore::Address::dummy(dashcore::Network::Testnet, usize::from(tag)),
                1_000_000,
            ),
            &[AccountTypePreference::BIP44],
            0,
            signer,
        ))
    }

    /// Sign a payment on `core`'s single fixture UTXO, reserving it.
    fn finalize_on_the_only_input(
        core: &TestCore,
        signer: &platform_wallet::test_support::WalletSigner,
        tag: u8,
    ) -> platform_wallet::SignedCoreTransaction {
        try_finalize_on_the_only_input(core, signer, tag).expect("the fixture UTXO is free")
    }

    /// Prove a cleanup branch released the payment's funding reservation:
    /// the wallet's only UTXO funds a new payment.
    fn assert_inputs_released(
        core: &TestCore,
        signer: &platform_wallet::test_support::WalletSigner,
        tag: u8,
    ) {
        let rebuilt = finalize_on_the_only_input(core, signer, tag);
        runtime().block_on(core.abandon_transaction(&rebuilt));
    }

    /// Prove the payment's funding is reserved: a second payment finds no
    /// spendable input, so a release check after a cleanup branch is not
    /// passing vacuously.
    fn assert_inputs_held(
        core: &TestCore,
        signer: &platform_wallet::test_support::WalletSigner,
        tag: u8,
    ) {
        let result = try_finalize_on_the_only_input(core, signer, tag);
        assert!(
            matches!(
                result,
                Err(platform_wallet::PlatformWalletError::CoreInsufficientFunds { .. })
            ),
            "the held payment reserves the wallet's only UTXO, got {result:?}"
        );
    }

    /// A held prepared payment whose transaction reserves the funded core
    /// wallet's only UTXO, so a cleanup branch that skips the abandon leaves
    /// that input unselectable. The abandon goes through the payment's own
    /// core wallet; `wallet` only carries the handle, and the manager is
    /// returned to keep it alive for the test.
    fn live_prepared_payment_handle(
        tag: u8,
    ) -> (
        std::sync::Arc<
            platform_wallet::PlatformWalletManager<
                platform_wallet::test_support::NoopTestPersister,
            >,
        >,
        Handle,
        TestCore,
        platform_wallet::test_support::WalletSigner,
    ) {
        use key_wallet::account::account_type::StandardAccountType;
        use platform_wallet::test_support::{funded_spv_core_wallet, test_platform_wallet_manager};
        use platform_wallet::PreparedDashPayPayment;

        let (manager, wallet) = runtime().block_on(async {
            let (manager, wallet_id) = test_platform_wallet_manager().await;
            let wallet = manager
                .get_wallet(&wallet_id)
                .await
                .expect("wallet present");
            (manager, wallet)
        });
        let (core, signer) =
            runtime().block_on(funded_spv_core_wallet(StandardAccountType::BIP44Account));
        let signed = finalize_on_the_only_input(&core, &signer, tag);
        assert_inputs_held(&core, &signer, tag.wrapping_add(100));
        let address = dashcore::Address::new(
            dashcore::Network::Testnet,
            dashcore::address::Payload::PubkeyHash(dashcore::PubkeyHash::all_zeros()),
        );
        let payment = PreparedDashPayPayment::new_for_test(
            core.clone(),
            signed,
            address,
            dpp::prelude::Identifier::from([1u8; 32]),
            dpp::prelude::Identifier::from([2u8; 32]),
            1_000,
        );
        let handle =
            PREPARED_DASHPAY_PAYMENT_STORAGE.insert(FFIPreparedDashPayPayment { wallet, payment });
        (manager, handle, core, signer)
    }

    /// What a prepared send hands back for each outcome: the txid whenever
    /// the transaction went out, may have, or was rejected; the fee only on
    /// success; nothing for the pre-network `WalletRemovedBeforeSend` refusal or a
    /// stale payment.
    #[test]
    fn should_carry_the_txid_for_every_send_outcome_that_built_it() {
        use platform_wallet::PlatformWalletError;
        let local = dashcore::Txid::from_byte_array([0x42; 32]);

        let (txid, fee, r) = prepared_send_outcome(Ok((local, 226)), local);
        assert_eq!(r.code, PlatformWalletFFIResultCode::Success);
        assert_eq!((txid, fee), (Some([0x42; 32]), Some(226)));

        let (txid, fee, r) = prepared_send_outcome(
            Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                "timeout".to_string(),
            )),
            local,
        );
        assert_eq!(
            r.code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed
        );
        assert_eq!(
            (txid, fee),
            (Some([0x42; 32]), None),
            "the host can watch the transaction that may be on the network"
        );

        let (txid, fee, _) = prepared_send_outcome(
            Err(PlatformWalletError::TransactionBroadcast(
                "rejected".to_string(),
            )),
            local,
        );
        assert_eq!((txid, fee), (Some([0x42; 32]), None));

        let (txid, fee, r) = prepared_send_outcome(
            Err(PlatformWalletError::WalletRemovedBeforeSend(
                "00".to_string(),
            )),
            local,
        );
        assert_eq!(r.code, PlatformWalletFFIResultCode::NotFound);
        assert_eq!((txid, fee), (None, None));

        let (txid, fee, r) =
            prepared_send_outcome(Err(PlatformWalletError::StaleReservation), local);
        assert_eq!(
            r.code,
            PlatformWalletFFIResultCode::ErrorStaleReservationToken
        );
        assert_eq!((txid, fee), (None, None));
    }

    /// A held payment sent with a null `out_txid` is refused before anything
    /// is sent, its inputs are released, and the handle is consumed on the
    /// way: a second send and an abandon both find nothing.
    #[test]
    fn should_abandon_and_consume_a_prepared_payment_with_a_null_out_txid() {
        let (_manager, payment, core, signer) = live_prepared_payment_handle(60);
        let mut fee: u64 = 7;
        let r = unsafe {
            platform_wallet_send_prepared_dashpay_payment(
                0xDEAD_BEEF,
                payment,
                std::ptr::null_mut(),
                &mut fee,
            )
        };
        assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        assert_eq!(fee, 7, "nothing is written on a refusal");
        assert_eq!(
            r.payment_delivery,
            crate::error::PlatformWalletFFIPaymentDelivery::Unknown
        );
        assert!(!r.retryable);
        assert_inputs_released(&core, &signer, 61);

        let mut txid = [0xAAu8; 32];
        let r = unsafe {
            platform_wallet_send_prepared_dashpay_payment(0xDEAD_BEEF, payment, &mut txid, &mut fee)
        };
        assert_eq!(r.code, PlatformWalletFFIResultCode::NotFound);
        assert_eq!(txid, [0xAAu8; 32]);
        assert_eq!(
            platform_wallet_abandon_prepared_dashpay_payment(payment).code,
            PlatformWalletFFIResultCode::NotFound
        );
    }

    /// A held payment sent through a wallet handle that is not registered is
    /// abandoned — its inputs released — and consumed, with nothing written.
    #[test]
    fn should_abandon_and_consume_a_prepared_payment_sent_through_an_unknown_wallet() {
        let (_manager, payment, core, signer) = live_prepared_payment_handle(62);
        let mut txid = [0xAAu8; 32];
        let mut fee: u64 = 7;
        let r = unsafe {
            platform_wallet_send_prepared_dashpay_payment(0xDEAD_BEEF, payment, &mut txid, &mut fee)
        };
        assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
        assert_eq!((txid, fee), ([0xAAu8; 32], 7));
        assert_eq!(
            r.payment_delivery,
            crate::error::PlatformWalletFFIPaymentDelivery::Unknown
        );
        assert!(!r.retryable);
        assert_inputs_released(&core, &signer, 63);
        assert_eq!(
            platform_wallet_abandon_prepared_dashpay_payment(payment).code,
            PlatformWalletFFIResultCode::NotFound
        );
    }

    /// A held payment sent through a registered wallet it was not prepared on
    /// is refused as `ErrorInvalidParameter`, abandoned — its inputs
    /// released — and consumed, with nothing written. The FFI generation
    /// check and the native same-wallet check both refuse this pairing; the
    /// test pins the outcome either way, and which wallets
    /// `is_same_generation` tells apart is covered natively.
    #[test]
    fn should_abandon_and_consume_a_prepared_payment_sent_through_another_wallet() {
        let (_manager, payment, core, signer) = live_prepared_payment_handle(68);
        // A wallet of its own manager: not the payment's, nor the handle's.
        let (_unrelated_manager, unrelated) = runtime().block_on(async {
            let (manager, wallet_id) =
                platform_wallet::test_support::test_platform_wallet_manager().await;
            let wallet = manager
                .get_wallet(&wallet_id)
                .await
                .expect("wallet present");
            (manager, wallet)
        });
        let wallet_handle = PLATFORM_WALLET_STORAGE.insert(unrelated);
        let mut txid = [0xAAu8; 32];
        let mut fee: u64 = 7;
        let r = unsafe {
            platform_wallet_send_prepared_dashpay_payment(
                wallet_handle,
                payment,
                &mut txid,
                &mut fee,
            )
        };
        PLATFORM_WALLET_STORAGE.remove(wallet_handle);
        assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorInvalidParameter);
        assert_eq!((txid, fee), ([0xAAu8; 32], 7));
        assert_inputs_released(&core, &signer, 69);
        assert_eq!(
            r.payment_delivery,
            crate::error::PlatformWalletFFIPaymentDelivery::Unknown
        );
        assert!(!r.retryable);
        assert_eq!(
            platform_wallet_abandon_prepared_dashpay_payment(payment).code,
            PlatformWalletFFIResultCode::NotFound
        );
    }

    /// Abandoning a held payment releases its inputs and consumes the handle:
    /// a repeated abandon finds nothing, and a free after it is a no-op.
    #[test]
    fn should_release_inputs_once_when_a_prepared_payment_is_abandoned() {
        let (_manager, payment, core, signer) = live_prepared_payment_handle(64);
        assert_eq!(
            platform_wallet_abandon_prepared_dashpay_payment(payment).code,
            PlatformWalletFFIResultCode::Success
        );
        assert_inputs_released(&core, &signer, 65);
        assert_eq!(
            platform_wallet_abandon_prepared_dashpay_payment(payment).code,
            PlatformWalletFFIResultCode::NotFound
        );
        platform_wallet_prepared_dashpay_payment_free(payment);
    }

    /// Freeing a held payment abandons it, releasing its inputs; a second
    /// free and an abandon after it find nothing.
    #[test]
    fn should_release_inputs_once_when_a_prepared_payment_is_freed() {
        let (_manager, payment, core, signer) = live_prepared_payment_handle(66);
        platform_wallet_prepared_dashpay_payment_free(payment);
        assert_inputs_released(&core, &signer, 67);
        platform_wallet_prepared_dashpay_payment_free(payment);
        assert_eq!(
            platform_wallet_abandon_prepared_dashpay_payment(payment).code,
            PlatformWalletFFIResultCode::NotFound
        );
    }

    /// A null `core_signer_handle` is rejected with `ErrorNullPointer`, and
    /// `*out_address` is already nulled when it is, so a cleanup-on-error
    /// caller that did not pre-initialize the slot never frees garbage.
    #[test]
    fn reserve_dashpay_payment_address_null_signer_nulls_out_address() {
        let id = [0u8; 32];
        let mut out_address: *mut c_char = std::ptr::dangling_mut();
        let r = unsafe {
            platform_wallet_reserve_dashpay_payment_address(
                1,
                id.as_ptr(),
                id.as_ptr(),
                std::ptr::null_mut(),
                &mut out_address,
            )
        };
        assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        assert!(out_address.is_null());
    }

    /// A null `out_count` is rejected with `ErrorNullPointer` (the `check_ptr!`
    /// contract) before any wallet lookup.
    #[test]
    fn pending_contact_crypto_count_null_out_is_null_pointer() {
        let r = unsafe { platform_wallet_pending_contact_crypto_count(1, std::ptr::null_mut()) };
        assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }

    /// An unknown `wallet_handle` surfaces `NotFound` via the `with_item`
    /// lookup miss; `out_count` is left untouched.
    #[test]
    fn pending_contact_crypto_count_unknown_wallet_is_not_found() {
        let mut count: u32 = 7;
        let r = unsafe { platform_wallet_pending_contact_crypto_count(0xDEAD_BEEF, &mut count) };
        assert_eq!(r.code, PlatformWalletFFIResultCode::NotFound);
        assert_eq!(count, 7, "out_count is untouched on a lookup miss");
    }

    /// An unknown `wallet_handle` surfaces `ErrorInvalidHandle` — the OUTER
    /// `with_item` miss — NOT `NotFound` (dashpay/platform#4060). This is the
    /// load-bearing half of the dual-error contract: the Kotlin `Dashpay` layer
    /// translates only `NotFound` (a valid wallet that does not manage the id)
    /// into a zero handle, so a stale/closed wallet MUST arrive as
    /// `ErrorInvalidHandle` to avoid masquerading as an unmanaged identity. The
    /// 32-byte `identity_id` is read before the wallet lookup (`read_identifier`),
    /// so a real buffer is supplied; `out_managed_identity_handle` must be left
    /// untouched on the miss.
    ///
    /// The complementary inner outcome (a valid wallet lacking the managed
    /// identity → `NotFound`) needs a fully seeded wallet in
    /// `PLATFORM_WALLET_STORAGE`, which this unit-test module has no fixture for;
    /// that path is covered at the translation layer by the Kotlin
    /// `ManagedIdentityNotFoundTranslationTest`.
    #[test]
    fn get_managed_identity_unknown_wallet_is_invalid_handle() {
        let id = [0u8; 32];
        let mut out: Handle = 0;
        let r = unsafe { platform_wallet_get_managed_identity(0xDEAD_BEEF, id.as_ptr(), &mut out) };
        assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
        assert_eq!(out, 0, "out handle is untouched on an invalid-handle miss");
    }

    /// The dual-error decision (dashpay/platform#4060, findings 03ff842bd7d7 &
    /// d7c06333de19), exercised at the `classify_managed_identity_outcome` seam
    /// so BOTH error codes are covered without a fully-seeded `PlatformWallet`
    /// fixture (which this unit-test module cannot build). This is exactly the
    /// layer where the two `None` outcomes previously collapsed:
    ///
    /// - Outer `None` (handle absent from `PLATFORM_WALLET_STORAGE`) AND
    ///   `Some(None)` (handle live but the wallet was REMOVED from the shared
    ///   `WalletManager` map — the removed-but-not-destroyed race the finding
    ///   describes) both classify as `InvalidHandle` → `ErrorInvalidHandle`, so
    ///   Kotlin's `translateManagedIdentityNotFoundToZero` never swallows a real
    ///   wallet failure as a zero-balance unmanaged identity.
    /// - `Some(Some(None))` (valid live wallet that does not manage the id)
    ///   classifies as `NotManaged` → `NotFound`, the only outcome Kotlin
    ///   translates to a zero handle.
    /// - `Some(Some(Some(_)))` classifies as `Found`.
    ///
    /// The full FFI path for the outer-`None` arm is additionally covered by
    /// `get_managed_identity_unknown_wallet_is_invalid_handle` above.
    #[test]
    fn classify_managed_identity_outcome_distinguishes_removed_wallet_from_unmanaged() {
        // Handle absent from storage → invalid handle.
        assert!(matches!(
            classify_managed_identity_outcome::<u32>(None),
            ManagedIdentityOutcome::InvalidHandle
        ));
        // Removed-but-not-destroyed: handle live, wallet gone from the manager
        // map (get_wallet_info miss). Must NOT be "not managed".
        assert!(matches!(
            classify_managed_identity_outcome::<u32>(Some(None)),
            ManagedIdentityOutcome::InvalidHandle
        ));
        // Valid live wallet that simply does not manage the identity.
        assert!(matches!(
            classify_managed_identity_outcome::<u32>(Some(Some(None))),
            ManagedIdentityOutcome::NotManaged
        ));
        // Found.
        assert!(matches!(
            classify_managed_identity_outcome(Some(Some(Some(7u32)))),
            ManagedIdentityOutcome::Found(7)
        ));
    }
}
