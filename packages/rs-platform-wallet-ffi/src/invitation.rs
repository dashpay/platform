//! FFI bindings for DashPay invitations (DIP-13 sub-feature 3').
//!
//! Three entry points wrap
//! [`IdentityWallet`](platform_wallet::IdentityWallet)'s invitation flow:
//!
//! - [`platform_wallet_create_invitation`] (inviter) — fund a one-time
//!   asset-lock voucher at the invitation derivation path, export the voucher
//!   key, and return a shareable `dashpay://invite` link. **Only the Core-side
//!   resolver signer is needed** (no identity signer): this is pure voucher
//!   creation, no identity is registered. The single resolver handle is used
//!   twice — as the asset-lock signer (funding-input + credit-output
//!   signatures) and, wrapped as a [`ContactCryptoProvider`], to export the
//!   voucher private key at the path-gated invitation sub-feature.
//! - [`platform_wallet_invitation_link`] (inviter) — make that link again from
//!   the tracked voucher lock, with the same resolver handle.
//! - [`platform_wallet_claim_invitation`] (invitee) — parse the link and
//!   register a NEW identity for the invitee funded by the imported voucher.
//!   The invitee's own identity keys are signed by the supplied `SignerHandle`;
//!   the asset-lock's outer signature uses the imported raw voucher key, so no
//!   Core-side resolver signer is needed here.
//!
//! The link the inviter's two return **contains the plaintext voucher key** — it is a
//! bearer credential. Callers MUST NOT log or persist it (mirrors the treatment
//! of the auto-accept `dapk` URI in [`crate::dashpay`]).
//!
//! Marshaling mirrors
//! [`crate::identity_registration_funded_with_signer`] (signer-handle `usize`
//! round-trip, `block_on_worker`, `MANAGED_IDENTITY_STORAGE` insert).

use std::ffi::{CStr, CString};
use std::os::raw::c_char;

use dpp::identity::accessors::IdentityGettersV0;
use platform_wallet::broadcaster::SpvBroadcaster;
use platform_wallet::wallet::identity::crypto::{
    parse_invitation_uri, InviterInfo, ParsedInvitation,
};
use platform_wallet::{AssetLockManager, PlatformWalletError};
use rs_sdk_ffi::{MnemonicResolverCoreSigner, MnemonicResolverHandle, SignerHandle, VTableSigner};

use platform_wallet::wallet::identity::network::{
    InvitationClaimStatus, MAX_INVITATION_DUFFS, MAX_INVITATION_TTL_SECS, MIN_INVITATION_DUFFS,
};

use crate::core_wallet_types::OutPointFFI;
use crate::dashpay::resolver_contact_crypto_provider;
use crate::error::*;
use crate::handle::*;
use crate::identity_registration_with_signer::{decode_identity_pubkeys, IdentityPubkeyFFI};
use crate::new_identity_keys::identity_wallet_of;
use crate::runtime::{block_on_worker, ensure_not_on_runtime, runtime};
use crate::wait_result::{guarded_write, keep, WritePanic};
use crate::{check_ptr, unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::wait_result::WaitEvidence;
use std::ptr;

/// The maximum amount (duffs) an invitation voucher may lock.
///
/// The cap is enforced Rust-side by [`platform_wallet_create_invitation`] — it
/// bounds the blast radius of a leaked bearer link. Clients read it through
/// this getter to pre-validate and label the amount field; mirroring the value
/// client-side lets the UI reject amounts Rust accepts the moment the constant
/// moves.
#[no_mangle]
pub extern "C" fn platform_wallet_invitation_max_duffs() -> u64 {
    MAX_INVITATION_DUFFS
}

/// The fixed floor (duffs) under every invitation voucher: no voucher below it can fund a claim
/// or a register-reclaim on any network. It is NOT the minimum a new voucher needs: from
/// protocol version 16 a new identity's keys cost more than this floor holds. A screen that
/// creates invitations asks [`platform_wallet_invitation_minimum_duffs`], the figure
/// [`platform_wallet_create_invitation`] enforces.
#[no_mangle]
pub extern "C" fn platform_wallet_invitation_min_duffs() -> u64 {
    MIN_INVITATION_DUFFS
}

/// The smallest amount (duffs) [`platform_wallet_create_invitation`] funds a voucher with from
/// the wallet behind `wallet_handle`, for a screen to show and check before it is called: the
/// wallet's own figure (`IdentityWallet::invitation_minimum_duffs_now`), what a claim needs to
/// register a new identity's keys at the protocol version the network proves now, or at the
/// latest this build knows when that costs more. It needs no seed. The network is asked, so
/// call it off the main thread. Written to `out_duffs` on success.
///
/// Errors: `ErrorNullPointer`, `NotFound` for an unknown wallet handle, `ErrorWalletOperation`
/// inside a Tokio runtime, `ErrorNetworkProtocolVersionUnsupported` for a network version this
/// build has no tables for, and the SDK's error when the network's version cannot be proved. A
/// panic is `ErrorWalletOperation` too, where panics unwind (see [`catch_panic_to_code`]).
/// The query pays for nothing.
///
/// # Safety
/// `out_duffs` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_invitation_minimum_duffs(
    wallet_handle: Handle,
    out_duffs: *mut u64,
) -> PlatformWalletFFIResult {
    catch_panic_to_code(
        "platform_wallet_invitation_minimum_duffs",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        "Nothing was paid; ask again.",
        || unsafe { invitation_minimum_duffs_inner(wallet_handle, out_duffs) },
    )
}

/// [`platform_wallet_invitation_minimum_duffs`] without its panic guard.
///
/// # Safety
/// As [`platform_wallet_invitation_minimum_duffs`].
unsafe fn invitation_minimum_duffs_inner(
    wallet_handle: Handle,
    out_duffs: *mut u64,
) -> PlatformWalletFFIResult {
    check_ptr!(out_duffs);
    if let Err(result) = ensure_not_on_runtime("invitation minimum") {
        return result;
    }
    let (_, identity_wallet) = match identity_wallet_of(wallet_handle) {
        Ok(found) => found,
        Err(result) => return result,
    };
    match block_on_worker(async move { identity_wallet.invitation_minimum_duffs_now().await }) {
        Ok(duffs) => {
            *out_duffs = duffs;
            PlatformWalletFFIResult::ok()
        }
        Err(error) => error.into(),
    }
}

/// Whether an invitation holding `amount_duffs` (from
/// [`platform_wallet_invitation_claim_status_for_identity`]) looks large enough to claim now, for
/// a screen to warn before the claim. Advice only: `out_estimated_duffs` errs high, so a claim
/// with `out_may_be_too_small` set may still succeed, and a host must not refuse it or drop the
/// link. Platform decides, and its refusal (`ErrorInvitationVoucherTooSmall`) does not consume
/// the voucher. Forwards to `IdentityWallet::invitation_amount_check_now`. The network is asked
/// for its protocol version, so call it off the main thread. Both outputs are written only on
/// success.
///
/// Errors: those of [`platform_wallet_invitation_minimum_duffs`].
///
/// # Safety
/// `out_estimated_duffs` and `out_may_be_too_small` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_invitation_amount_check(
    wallet_handle: Handle,
    amount_duffs: u64,
    out_estimated_duffs: *mut u64,
    out_may_be_too_small: *mut bool,
) -> PlatformWalletFFIResult {
    catch_panic_to_code(
        "platform_wallet_invitation_amount_check",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        "Nothing was paid; ask again.",
        || unsafe {
            invitation_amount_check_inner(
                wallet_handle,
                amount_duffs,
                out_estimated_duffs,
                out_may_be_too_small,
            )
        },
    )
}

/// [`platform_wallet_invitation_amount_check`] without its panic guard.
///
/// # Safety
/// As [`platform_wallet_invitation_amount_check`].
unsafe fn invitation_amount_check_inner(
    wallet_handle: Handle,
    amount_duffs: u64,
    out_estimated_duffs: *mut u64,
    out_may_be_too_small: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_estimated_duffs);
    check_ptr!(out_may_be_too_small);
    if let Err(result) = ensure_not_on_runtime("invitation amount check") {
        return result;
    }
    let (_, identity_wallet) = match identity_wallet_of(wallet_handle) {
        Ok(found) => found,
        Err(result) => return result,
    };
    let checked = block_on_worker(async move {
        identity_wallet
            .invitation_amount_check_now(amount_duffs)
            .await
    });
    match checked {
        Ok(check) => {
            *out_estimated_duffs = check.estimated_duffs;
            *out_may_be_too_small = check.may_be_too_small;
            PlatformWalletFFIResult::ok()
        }
        Err(error) => error.into(),
    }
}

/// Create a DashPay invitation: fund a one-time asset-lock voucher at the
/// DIP-13 invitation path and return a shareable `dashpay://invite` link.
///
/// `inviter_identity_id` / `inviter_username` are **optional**: pass a non-null
/// 32-byte `inviter_identity_id` to opt into the contact-bootstrap (the link
/// then carries the inviter so the invitee can send a contact request back), in
/// which case `inviter_username` is **required** (non-null). Pass a null
/// `inviter_identity_id` for a pure funding voucher; `inviter_username` is then
/// ignored. The optional display name is not carried through this FFI (`None`).
///
/// `now_unix` is the current unix time in seconds, passed in from Swift (the
/// FFI can't read the clock deterministically). The advisory expiry is derived
/// as `now_unix + MAX_INVITATION_TTL_SECS` (a fixed ~24h window inside the
/// InstantSend validity bound); `now_unix == 0` is rejected to catch a failed
/// clock read (which would otherwise produce a 1970-relative expiry).
///
/// On success writes the link to `*out_uri` (heap C string; release with
/// [`crate::platform_wallet_string_free`]) and the funding outpoint to
/// `*out_outpoint`. **The URI embeds the bearer voucher key — never log it.**
///
/// The invitation is stored with its voucher lock before the funding transaction is sent, so an
/// invitation that was paid for is among the stored ones. A `LockHeld` failure names the voucher
/// lock: make its link with [`platform_wallet_invitation_link`]. After a `MaybeSent` one, look for
/// the invitation among the stored ones before creating another: it may be there. `NotSent`, and
/// an argument or a handle refused here (`Unknown`), left nothing stored and sent nothing.
///
/// # Safety
/// - `inviter_identity_id` is either null or points to 32 readable bytes (the
///   `*const u8` identity-id convention shared with `read_identifier` /
///   `platform_wallet_build_auto_accept_qr`).
/// - `inviter_username` is either null or a valid NUL-terminated UTF-8 C string.
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle` produced by
///   [`crate::dash_sdk_mnemonic_resolver_create`]. The caller retains ownership.
/// - `out_uri` must be a valid `*mut *mut c_char`; `out_outpoint` a valid
///   `*mut OutPointFFI`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_create_invitation(
    wallet_handle: Handle,
    amount_duffs: u64,
    funding_account_index: u32,
    inviter_identity_id: *const u8,
    inviter_username: *const c_char,
    now_unix: u32,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_uri: *mut *mut c_char,
    out_outpoint: *mut OutPointFFI,
) -> PlatformWalletFFIResult {
    // A panic must not unwind across this `extern "C"` frame: it can strike after the
    // asset lock reached the wire, so it becomes the ambiguous funding result.
    catch_funding_panic("invitation creation", || {
        platform_wallet_create_invitation_inner(
            wallet_handle,
            amount_duffs,
            funding_account_index,
            inviter_identity_id,
            inviter_username,
            now_unix,
            core_signer_handle,
            out_uri,
            out_outpoint,
        )
    })
}

/// Body of [`platform_wallet_create_invitation`].
///
/// An ordinary Rust function, so a panic unwinds into [`catch_funding_panic`] instead of
/// across the C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
#[allow(clippy::too_many_arguments)]
unsafe fn platform_wallet_create_invitation_inner(
    wallet_handle: Handle,
    amount_duffs: u64,
    funding_account_index: u32,
    inviter_identity_id: *const u8,
    inviter_username: *const c_char,
    now_unix: u32,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_uri: *mut *mut c_char,
    out_outpoint: *mut OutPointFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(core_signer_handle);
    check_ptr!(out_uri);
    check_ptr!(out_outpoint);
    // Publish FFI-safe sentinels before any fallible work so every early return
    // leaves the out-params well-defined (never uninitialized bytes a
    // cleanup-on-error caller might read or free).
    unsafe {
        *out_uri = std::ptr::null_mut();
        *out_outpoint = OutPointFFI {
            txid: [0u8; 32],
            vout: 0,
        };
    }

    // Reject a failed clock read up front (a zero `now` would derive a
    // 1970-relative expiry). The core `create_invitation` also guards the
    // resulting `expiry_unix == 0`, but catching `now == 0` here gives a
    // clearer, earlier error.
    if now_unix == 0 {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "now_unix must be a valid unix timestamp (non-zero)",
        );
    }
    // Derive the advisory expiry: a fixed ~24h window from now, inside the
    // InstantSend validity bound. `saturating_add` can't overflow a realistic
    // `now`, but keeps the arithmetic total.
    let expiry_unix = now_unix.saturating_add(MAX_INVITATION_TTL_SECS);

    // Build the optional inviter info: present iff `inviter_identity_id` is
    // non-null (the opt-in flag), and the username is required in that case. The
    // legacy link carries only the inviter's username (`du`), not the identity
    // id — the invitee resolves the id from the username via DPNS at
    // contact-bootstrap time — so the id bytes themselves are not embedded.
    let inviter: Option<InviterInfo> = if inviter_identity_id.is_null() {
        None
    } else {
        if inviter_username.is_null() {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                "inviter_username is required when inviter_identity_id is provided",
            );
        }
        let username =
            unwrap_result_or_return!(unsafe { CStr::from_ptr(inviter_username) }.to_str())
                .to_string();
        Some(InviterInfo {
            username: Some(username),
            display_name: None,
            avatar_url: None,
        })
    };

    // Round-trip the handle through `usize` so the spawned future's capture is
    // `Send + 'static` (raw pointers are `!Send`).
    let core_signer_addr = core_signer_handle as usize;

    // Wait for the build and broadcast after releasing the registry guard, so
    // they do not hold off other handles' open/destroy.
    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        (
            wallet.identity().clone(),
            wallet.asset_locks().clone(),
            wallet.wallet_id(),
            wallet.network(),
        )
    });
    let (identity_wallet, asset_locks, wallet_id, network) = unwrap_option_or_return!(option);
    let result = block_on_worker(async move {
        // SAFETY: see the fn-level safety doc — the caller pins
        // `core_signer_handle` for the duration of this call. Two views over
        // the same resolver handle: one as the asset-lock/Core signer, one
        // wrapped as the `ContactCryptoProvider` used to export the voucher
        // key. Both are `Send + Sync` and dropped when this task completes.
        let asset_lock_signer = unsafe {
            MnemonicResolverCoreSigner::new(
                core_signer_addr as *mut MnemonicResolverHandle,
                wallet_id,
                network,
            )
        };
        let provider = unsafe {
            resolver_contact_crypto_provider(
                core_signer_addr as *mut MnemonicResolverHandle,
                wallet_id,
                network,
            )
        };
        identity_wallet
            .create_invitation(
                amount_duffs,
                funding_account_index,
                inviter,
                expiry_unix,
                now_unix,
                &asset_lock_signer,
                &provider,
            )
            .await
    });
    let invitation = unwrap_result_or_return!(result);

    // Marshal the funding outpoint out through the crate's one conversion
    // authority (`From<&OutPoint> for OutPointFFI`) — this value joins the
    // same outpoint-keyed rows the sweep releases match on.
    unsafe {
        *out_outpoint = OutPointFFI::from(&invitation.out_point);
    }

    hand_back_link(&asset_locks, invitation.out_point, invitation.uri, out_uri)
}

/// Write `uri`, the link of the voucher at `out_point`, to `*out_uri`.
///
/// The URI is a secret (it embeds the voucher key): never logged, and the failure here reports
/// only a fixed message, not the URI.
///
/// # Safety
/// `out_uri` must be valid for writes.
unsafe fn hand_back_link(
    asset_locks: &AssetLockManager<SpvBroadcaster>,
    out_point: dashcore::OutPoint,
    uri: String,
    out_uri: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    match CString::new(uri) {
        Ok(uri) => {
            *out_uri = uri.into_raw();
            PlatformWalletFFIResult::ok()
        }
        Err(_) => voucher_handoff_failure(
            asset_locks,
            out_point,
            PlatformWalletFFIResult::from("invitation URI contained an interior NUL".to_string()),
        ),
    }
}

/// Make the link of an invitation this wallet funded again, from its voucher lock at `out_point`
/// (`IdentityWallet::invitation_link`), for a host that lost the link
/// [`platform_wallet_create_invitation`] returned or never got it. Nothing of the link is stored,
/// so every call derives it anew, with `core_signer_handle`. It carries no inviter, and may carry
/// a ChainLock proof instead of the InstantSend lock.
///
/// A voucher whose funding transaction was never sent, or has no proof yet, is resumed first: the
/// transaction is sent and the call waits for its proof, for minutes at most, so call it off the
/// main thread.
///
/// On success writes the link to `*out_uri` (heap C string; release with
/// [`crate::platform_wallet_string_free`]) and to `*out_state_checked` whether Platform proved
/// that the voucher is not used up, so that it can still be claimed. A claim Platform refused may
/// have taken part of it: it then holds less than the invitation's amount. `false` means that
/// Platform did not say (it was not reached, or does not serve the question yet): the voucher may
/// already be used, so tell the user.
/// **The URI embeds the bearer voucher key — never log it.**
///
/// Errors, none of which makes a link: `ErrorNullPointer`, `NotFound` for an unknown wallet
/// handle, `ErrorWalletOperation` inside a Tokio runtime, `ErrorAssetLockAlreadyConsumed` for a
/// voucher that was claimed or reclaimed, `ErrorAssetLockNotTracked` for a lock the wallet does
/// not track (a used one may no longer be), `ErrorAssetLockFundingMismatch` for a lock that is no
/// voucher, `ErrorAssetLockNotChainLocked` for a voucher rebuilt from the chain whose funding
/// transaction is not ChainLocked yet (ask again later), and `ErrorUnknown` where
/// [`platform_wallet_create_invitation`] would refuse too: a voucher above
/// [`platform_wallet_invitation_max_duffs`], or a host whose persistence lacks what it requires
/// (the message names it), which could hand out the same voucher key twice.
///
/// # Safety
/// - `out_point` must point to a readable `OutPointFFI`; the caller retains ownership.
/// - `core_signer_handle` must be a valid, non-destroyed `*mut MnemonicResolverHandle` produced
///   by [`crate::dash_sdk_mnemonic_resolver_create`]. The caller retains ownership.
/// - `out_uri` and `out_state_checked` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_invitation_link(
    wallet_handle: Handle,
    out_point: *const OutPointFFI,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_uri: *mut *mut c_char,
    out_state_checked: *mut bool,
) -> PlatformWalletFFIResult {
    // A panic must not unwind across this `extern "C"` frame: it can strike after a resumed
    // voucher reached the wire, so it becomes the ambiguous funding result.
    catch_funding_panic("invitation link", || {
        platform_wallet_invitation_link_inner(
            wallet_handle,
            out_point,
            core_signer_handle,
            out_uri,
            out_state_checked,
        )
    })
}

/// Body of [`platform_wallet_invitation_link`].
///
/// An ordinary Rust function, so a panic unwinds into [`catch_funding_panic`] instead of
/// across the C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
unsafe fn platform_wallet_invitation_link_inner(
    wallet_handle: Handle,
    out_point: *const OutPointFFI,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_uri: *mut *mut c_char,
    out_state_checked: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_uri);
    check_ptr!(out_state_checked);
    // FFI-safe sentinels before any fallible work.
    *out_uri = std::ptr::null_mut();
    *out_state_checked = false;
    check_ptr!(out_point);
    check_ptr!(core_signer_handle);
    if let Err(result) = ensure_not_on_runtime("invitation link") {
        return result;
    }

    let out_point = dashcore::OutPoint {
        txid: dashcore::Txid::from_byte_array((*out_point).txid),
        vout: (*out_point).vout,
    };
    // Through `usize`, so that the future is `Send`.
    let core_signer_addr = core_signer_handle as usize;
    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        (
            wallet.identity().clone(),
            wallet.asset_locks().clone(),
            wallet.wallet_id(),
            wallet.network(),
        )
    });
    let (identity_wallet, asset_locks, wallet_id, network) = unwrap_option_or_return!(option);
    let result = block_on_worker(async move {
        // SAFETY: see the fn-level safety doc — the caller keeps the handle alive for the
        // duration of this call.
        let provider = unsafe {
            resolver_contact_crypto_provider(
                core_signer_addr as *mut MnemonicResolverHandle,
                wallet_id,
                network,
            )
        };
        identity_wallet.invitation_link(&out_point, &provider).await
    });
    let link = unwrap_result_or_return!(result);
    let handed_back = hand_back_link(&asset_locks, out_point, link.uri, out_uri);
    if handed_back.code == PlatformWalletFFIResultCode::Success {
        *out_state_checked = link.state_checked;
    }
    handed_back
}

/// Stamp `failure`, an invitation whose voucher was funded and recorded but
/// whose link could not be handed back, with the class the wallet gives that
/// failure ([`AssetLockManager::handoff_failure`]): `MaybeSent`, naming no
/// lock, never retryable, so the host goes to that voucher in its Sent
/// invitations instead of funding a new one. Code and message stay
/// `failure`'s.
fn voucher_handoff_failure(
    asset_locks: &AssetLockManager<SpvBroadcaster>,
    out_point: dashcore::OutPoint,
    failure: PlatformWalletFFIResult,
) -> PlatformWalletFFIResult {
    let class = runtime().block_on(asset_locks.handoff_failure(out_point));
    failure.with_payment_class(payment_class(&class))
}

/// What a panic in [`platform_wallet_claim_invitation`], in either of its forms, is reported
/// under ([`guarded_write`]).
pub(crate) const CLAIM_INVITATION_OPERATION: &str = "platform_wallet_claim_invitation";

/// What a host is told after a claim panicked. The claim spends the voucher of the link, which
/// is no lock of this wallet, so there is nothing to resume: the invitation's identity tells
/// whether the claim went through.
pub(crate) const CLAIM_INVITATION_PANIC_GUIDANCE: &str =
    "The claim may or may not have been sent. Do not claim again before reading the \
     invitation's claim status: the identity it names is there once a claim went through.";

/// Claim a DashPay invitation: register a NEW identity for the invitee, funded
/// by the imported voucher carried in `uri`.
///
/// `uri` is the `dashpay://invite?…` link; it is parsed into a
/// `ParsedInvitation` and validated (fail-fast on a wrong-type / mismatched
/// link) before any network act. `identity_pubkeys` are the invitee's own
/// new-identity keys (derived from the invitee's seed), signed by
/// `signer_handle` (the Platform-side per-identity-key signer). The asset-lock's
/// outer signature is produced from the imported raw voucher key, so **no
/// Core-side resolver signer is needed**. `now_unix` is retained for C ABI
/// compatibility but currently ignored: the legacy link carries no expiry
/// field, so claim has no time gate.
///
/// The contact-bootstrap ("establish contact with the sender?") is **not** done
/// here — the UI asks the invitee and, on confirm, calls the existing
/// contact-request path
/// ([`crate::dashpay::platform_wallet_send_contact_request_with_signer`]).
///
/// Before broadcasting, the claim looks up the identities that would make
/// Platform refuse it and charge the voucher. Those outcomes have their own
/// codes, and as preflight refusals none of them broadcast or record anything:
/// `ErrorInvitationClaimedByThisWallet` (the invitation's identity is one
/// this wallet already records; JSON detail names the identity),
/// `ErrorAssetLockAlreadyConsumed` (claimed by an identity this wallet does
/// not record: whose it is is unknown, usually someone else's, possibly an
/// earlier claim of this wallet whose result was lost before it was
/// recorded; no key the identity holds decides it),
/// `ErrorInvitationKeysAlreadyRegistered` (another
/// identity holds a submitted key) and `ErrorInvitationNotReady` (the lookups
/// could not be verified yet). `ErrorInvitationKeysAlreadyRegistered` is also
/// returned when a key was registered after the lookup and Platform refused
/// the broadcast: that one carries the consensus error and an unknown owner,
/// and the voucher may have been charged. `ErrorAssetLockNotChainLocked` with a
/// `NotSent` class asks to retry once the funding transaction propagates or is
/// chain-locked; with `MaybeSent`, the claim submitted with its islock proof
/// was refused (stale islock, input cap, or a size verdict that may be a
/// node's) and no ChainLock fallback could be built yet: the claim may have
/// been sent, so check the invitation's identity before claiming again.
/// `ErrorInvitationVoucherTooSmall` is Platform's refusal of a voucher that does
/// not pay for the new identity: this attempt did not consume it.
///
/// On success writes the new identity id to `*out_identity_id` and a handle into
/// `MANAGED_IDENTITY_STORAGE` to `*out_identity_handle` (release via
/// [`crate::managed_identity_destroy`]).
///
/// # Safety
/// - `uri` must be a valid NUL-terminated UTF-8 C string.
/// - `identity_pubkeys` must point to `identity_pubkeys_count` readable
///   `IdentityPubkeyFFI` rows (`count >= 1`).
/// - `signer_handle` must be a valid, non-destroyed `*mut SignerHandle` produced
///   by `dash_sdk_signer_create_with_ctx`. The caller retains ownership.
/// - `out_identity_id` must be a valid `*mut [u8; 32]`; `out_identity_handle` a
///   valid `*mut Handle`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_claim_invitation(
    wallet_handle: Handle,
    uri: *const c_char,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    signer_handle: *mut SignerHandle,
    now_unix: u32,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
) -> PlatformWalletFFIResult {
    guarded_write(
        CLAIM_INVITATION_OPERATION,
        WritePanic::maybe_sent(CLAIM_INVITATION_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            claim_invitation(
                wallet_handle,
                uri,
                identity_index,
                identity_pubkeys,
                identity_pubkeys_count,
                signer_handle,
                now_unix,
                out_identity_id,
                out_identity_handle,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_claim_invitation`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// A claim is one state transition, the identity create the voucher pays for, `identity_create`.
/// Where a submission of this call created the identity, the evidence is what the wait for it
/// established. Where the wallet adopted a claim that had landed already (Platform refused this
/// one because the voucher is spent, and a proved read found, at the invitation's id, an
/// identity carrying exactly the keys submitted), nothing was waited for, and the step carries
/// the reason instead: `earlier_result_adopted` where this call's one submission was refused
/// outright, and `effect_proved_by_later_read` where the refusal came after a submission of
/// this call whose result is not known. Either read shows that such an identity exists, and
/// not which state transition created it.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_claim_invitation_with_wait_result(
    wallet_handle: Handle,
    uri: *const c_char,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    signer_handle: *mut SignerHandle,
    now_unix: u32,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        CLAIM_INVITATION_OPERATION,
        WritePanic::maybe_sent(CLAIM_INVITATION_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            claim_invitation(
                wallet_handle,
                uri,
                identity_index,
                identity_pubkeys,
                identity_pubkeys_count,
                signer_handle,
                now_unix,
                out_identity_id,
                out_identity_handle,
                evidence,
            )
        },
    )
}

/// What both forms of [`platform_wallet_claim_invitation`] do: the claim, with the evidence of
/// its wait kept in `evidence`.
///
/// # Safety
/// As for [`platform_wallet_claim_invitation`].
#[allow(clippy::too_many_arguments)]
unsafe fn claim_invitation(
    wallet_handle: Handle,
    uri: *const c_char,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    signer_handle: *mut SignerHandle,
    now_unix: u32,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(uri);
    check_ptr!(signer_handle);
    check_ptr!(identity_pubkeys);
    check_ptr!(out_identity_id);
    check_ptr!(out_identity_handle);
    // Publish FFI-safe sentinels before any fallible work so every early return
    // leaves the out-params well-defined (matching the create/parse siblings):
    // a caller that reads them without checking the result code gets zeros, not
    // an uninitialized handle it might feed into `MANAGED_IDENTITY_STORAGE`.
    unsafe {
        *out_identity_id = [0u8; 32];
        *out_identity_handle = NULL_HANDLE;
    }
    if identity_pubkeys_count == 0 {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "identity_pubkeys_count must be >= 1",
        );
    }

    // `now_unix` is retained for ABI stability but unused: the legacy link
    // carries no expiry, so the claim has no time-based gate.
    let _ = now_unix;

    let uri = unwrap_result_or_return!(unsafe { CStr::from_ptr(uri) }.to_str()).to_string();
    let keys_map = match decode_identity_pubkeys(identity_pubkeys, identity_pubkeys_count) {
        Ok(m) => m,
        Err(e) => return e,
    };

    let signer_addr = signer_handle as usize;

    // Release the wallet storage before the claim's lookups and broadcast.
    let option =
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone());
    let identity_wallet = unwrap_option_or_return!(option);
    let result = block_on_worker(async move {
        // SAFETY: see the fn-level safety doc — the caller pins
        // `signer_handle` for the duration of this call.
        let identity_signer: &VTableSigner = unsafe { &*(signer_addr as *const VTableSigner) };
        // The wallet decodes the off-chain link first (pure, no network): structural validity
        // (scheme/host, size cap, WIF network and compression) is checked before anything is
        // looked up, and a malformed link ends the slot's provisioning hold like any claim
        // refused before it was sent. The funding tx is fetched and the credit-output binding
        // resolved inside the claim.
        identity_wallet
            .claim_invitation_link(&uri, identity_index, keys_map, identity_signer, None)
            .await
    });
    let identity = keep(evidence, unwrap_result_or_return!(result));
    let id_bytes: [u8; 32] = identity.id().to_buffer();
    unsafe {
        *out_identity_id = id_bytes;
    }
    let managed = platform_wallet::ManagedIdentity::new(identity, identity_index);
    let handle = MANAGED_IDENTITY_STORAGE.insert(managed);
    unsafe {
        *out_identity_handle = handle;
    }
    PlatformWalletFFIResult::ok()
}

/// Parse a link for one of the read-only invitation queries. A malformed link
/// is definitive, not undetermined: there is no invitation to claim, so it is
/// its own code (`ErrorInvalidParameter`) and the caller can say so instead of
/// falling through the generic arm into "proceed anyway".
fn parse_invitation_for_query(uri: &str) -> Result<ParsedInvitation, PlatformWalletFFIResult> {
    parse_invitation_uri(uri).map_err(|e| {
        let e = PlatformWalletError::from(e);
        PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!("invitation link is malformed and cannot be claimed: {e}"),
        )
    })
}

/// The identity id this invitation WOULD create — a read-only probe that lets
/// the UI reject an already-claimed voucher up front.
///
/// Platform derives a created identity's id from the asset-lock outpoint, so
/// the caller can ask "does an identity already exist under this id?" (a plain
/// identity fetch) and answer "has this invitation been used?" without
/// attempting the claim. Without it, a spent voucher only surfaces at the very
/// end of registration as a raw "asset lock … already completely used", after
/// the invitee has chosen a username and entered their PIN.
///
/// Unlike [`platform_wallet_parse_invitation`] this DOES hit the network: the
/// funding transaction has to be refetched to locate the credit output the
/// voucher controls (it need not be output 0). It still claims nothing and
/// mutates no wallet state.
///
/// # What an identity id does and does not tell you
///
/// An identity existing under the returned id means the voucher was
/// **definitely** claimed. Its absence does **not** mean it is usable: the same
/// lock can be consumed by `IdentityTopUp` (the reclaim path behind
/// [`platform_wallet_topup_identity_with_existing_asset_lock_signer`] with
/// `consume_invitation_voucher: true`), which credits an existing identity
/// instead of creating this one. Platform exposes no client query for spent
/// asset locks, so that case is undetectable here. Reject on "identity exists";
/// otherwise proceed without concluding the voucher is good.
///
/// # Errors are NOT uniformly undetermined
///
/// Two failures are definitive and mean the link can never be claimed by this
/// wallet — the caller should surface them, not proceed:
///
/// * `ErrorInvalidParameter` — the URI is malformed, so there is no invitation.
/// * `ErrorInvalidNetwork` — the voucher key belongs to the other network;
///   [`platform_wallet_claim_invitation`] refuses it with the same code.
///
/// Every other failure (funding-tx not yet propagated, transport error) leaves
/// usability genuinely undetermined, and only those should be treated as
/// "proceed".
///
/// # Safety
/// - `uri` must be a valid NUL-terminated UTF-8 C string.
/// - `out_identity_id` must be a valid `*mut [u8; 32]`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_invitation_prospective_identity_id(
    wallet_handle: Handle,
    uri: *const c_char,
    out_identity_id: *mut [u8; 32],
) -> PlatformWalletFFIResult {
    check_ptr!(out_identity_id);
    // Sentinel before any fallible work, matching the claim/parse siblings.
    unsafe {
        *out_identity_id = [0u8; 32];
    }
    check_ptr!(uri);

    let uri = unwrap_result_or_return!(unsafe { CStr::from_ptr(uri) }.to_str());
    let invitation = match parse_invitation_for_query(uri) {
        Ok(invitation) => invitation,
        Err(e) => return e,
    };

    // A link for the other network comes back as the library's typed
    // mismatch, which maps to `ErrorInvalidNetwork`.
    // Wait for the lookup after releasing the registry guard, so a slow
    // network does not hold off other handles' open/destroy.
    let option =
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone());
    let identity_wallet = unwrap_option_or_return!(option);
    let result = block_on_worker(async move {
        identity_wallet
            .invitation_prospective_identity_id(&invitation)
            .await
    });
    let identifier = unwrap_result_or_return!(result);
    unsafe {
        *out_identity_id = identifier.to_buffer();
    }
    PlatformWalletFFIResult::ok()
}

/// The invitee's pre-claim view of an invitation (see
/// [`platform_wallet_invitation_claim_status`]).
#[repr(C)]
pub struct InvitationClaimStatusFFI {
    /// The identity the claim would create (derived from the credit outpoint).
    pub prospective_identity_id: [u8; 32],
    /// Value of the credit output the voucher key controls (duffs) — the
    /// tier signal (the link does not say whether it funds a contested name).
    pub amount_duffs: u64,
    /// The claim would submit an InstantSend proof.
    pub is_instant: bool,
    /// The funding transaction is chain-locked.
    pub is_chain_locked: bool,
    /// An identity already exists at `prospective_identity_id`: the invitation
    /// was claimed. `false` does NOT prove the voucher is unspent (see
    /// [`platform_wallet_invitation_prospective_identity_id`]).
    pub already_claimed: bool,
    /// Whether this wallet made the claim, as
    /// [`platform_wallet_invitation_claim_status_for_identity`] decides it:
    /// [`INVITATION_CLAIMED_BY_THIS_WALLET_NO`] (`already_claimed` is false),
    /// [`INVITATION_CLAIMED_BY_THIS_WALLET_YES`] (the wallet records the
    /// identity), or [`INVITATION_CLAIMED_BY_THIS_WALLET_UNKNOWN`] (any other
    /// claimed invitation). [`platform_wallet_invitation_claim_status`] does
    /// not decide it and reports `UNKNOWN` for a claimed invitation.
    pub claimed_by_this_wallet: u8,
}

/// [`InvitationClaimStatusFFI::claimed_by_this_wallet`]: not claimed at all.
pub const INVITATION_CLAIMED_BY_THIS_WALLET_NO: u8 = 0;
/// [`InvitationClaimStatusFFI::claimed_by_this_wallet`]: this wallet records
/// the invitation's identity in one of its registration slots.
pub const INVITATION_CLAIMED_BY_THIS_WALLET_YES: u8 = 1;
/// [`InvitationClaimStatusFFI::claimed_by_this_wallet`]: claimed, and this
/// wallet does not record the identity, so whose claim it is is unknown (no
/// key the identity holds decides it).
pub const INVITATION_CLAIMED_BY_THIS_WALLET_UNKNOWN: u8 = 2;

impl InvitationClaimStatusFFI {
    fn zeroed() -> Self {
        Self {
            prospective_identity_id: [0u8; 32],
            amount_duffs: 0,
            is_instant: false,
            is_chain_locked: false,
            already_claimed: false,
            claimed_by_this_wallet: INVITATION_CLAIMED_BY_THIS_WALLET_UNKNOWN,
        }
    }

    fn new(status: InvitationClaimStatus, claimed_by_this_wallet: Option<bool>) -> Self {
        Self {
            prospective_identity_id: status.prospective_identity_id.to_buffer(),
            amount_duffs: status.amount_duffs,
            is_instant: status.is_instant,
            is_chain_locked: status.is_chain_locked,
            already_claimed: status.already_claimed,
            claimed_by_this_wallet: match claimed_by_this_wallet {
                Some(false) => INVITATION_CLAIMED_BY_THIS_WALLET_NO,
                Some(true) => INVITATION_CLAIMED_BY_THIS_WALLET_YES,
                None => INVITATION_CLAIMED_BY_THIS_WALLET_UNKNOWN,
            },
        }
    }
}

impl From<InvitationClaimStatus> for InvitationClaimStatusFFI {
    fn from(status: InvitationClaimStatus) -> Self {
        let claimed_by_this_wallet = (!status.already_claimed).then_some(false);
        Self::new(status, claimed_by_this_wallet)
    }
}

/// What an invitation is worth and whether it was already claimed, without
/// claiming it: one funding-tx fetch (with the claim's propagation retry) and
/// one identity fetch. A ChainLock-only link whose funding tx is not
/// chain-locked yet is reported (`is_instant` and `is_chain_locked` both
/// false) rather than refused.
///
/// Same error contract as
/// [`platform_wallet_invitation_prospective_identity_id`]:
///
/// * `ErrorInvalidParameter` — the URI is malformed (definitive).
/// * `ErrorInvalidNetwork` — the voucher key belongs to the other network
///   (definitive).
/// * anything else — undetermined (not propagated yet, transport error).
///
/// `out_status` is zeroed before any fallible work.
///
/// # Safety
/// - `uri` must be a valid NUL-terminated UTF-8 C string.
/// - `out_status` must be a valid `*mut InvitationClaimStatusFFI`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_invitation_claim_status(
    wallet_handle: Handle,
    uri: *const c_char,
    out_status: *mut InvitationClaimStatusFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_status);
    unsafe {
        *out_status = InvitationClaimStatusFFI::zeroed();
    }
    check_ptr!(uri);

    let uri = unwrap_result_or_return!(unsafe { CStr::from_ptr(uri) }.to_str());
    let invitation = match parse_invitation_for_query(uri) {
        Ok(invitation) => invitation,
        Err(e) => return e,
    };

    // Wait for the lookup after releasing the registry guard, so a slow
    // network does not hold off other handles' open/destroy.
    let option =
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone());
    let identity_wallet = unwrap_option_or_return!(option);
    let result =
        block_on_worker(async move { identity_wallet.invitation_claim_status(&invitation).await });
    let status = unwrap_result_or_return!(result);
    unsafe {
        *out_status = status.into();
    }
    PlatformWalletFFIResult::ok()
}

/// [`platform_wallet_invitation_claim_status`], plus whether this wallet
/// made the claim (`out_status.claimed_by_this_wallet`): `YES` only when the
/// wallet records the invitation's identity in one of its registration
/// slots, `UNKNOWN` for any other claimed invitation. Forwards to
/// `IdentityWallet::invitation_claim_status_for_identity`. Errors are those
/// of [`platform_wallet_invitation_claim_status`].
///
/// # Safety
/// - `uri` must be a valid NUL-terminated UTF-8 C string.
/// - `out_status` must be a valid `*mut InvitationClaimStatusFFI`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_invitation_claim_status_for_identity(
    wallet_handle: Handle,
    uri: *const c_char,
    out_status: *mut InvitationClaimStatusFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_status);
    unsafe {
        *out_status = InvitationClaimStatusFFI::zeroed();
    }
    check_ptr!(uri);

    let uri = unwrap_result_or_return!(unsafe { CStr::from_ptr(uri) }.to_str());
    let invitation = match parse_invitation_for_query(uri) {
        Ok(invitation) => invitation,
        Err(e) => return e,
    };

    // Wait for the lookup after releasing the registry guard, so a slow
    // network does not hold off other handles' open/destroy.
    let option =
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone());
    let identity_wallet = unwrap_option_or_return!(option);
    let result = block_on_worker(async move {
        identity_wallet
            .invitation_claim_status_for_identity(&invitation)
            .await
    });
    let (status, claimed_by_this_wallet) = unwrap_result_or_return!(result);
    unsafe {
        *out_status = InvitationClaimStatusFFI::new(status, claimed_by_this_wallet);
    }
    PlatformWalletFFIResult::ok()
}

/// Read-only preview of a `dashpay://invite` link — decode + surface the
/// invitation's metadata WITHOUT claiming it (no wallet handle, no network, no
/// side effects). The claim UI uses this to show the amount, sender, and expiry
/// before the user commits, and to drive the contact-bootstrap prompt.
#[repr(C)]
pub struct InvitationPreviewFFI {
    /// The link decoded structurally (scheme/host + required fields + WIF). When
    /// false, every other field is unset/zero and the link is malformed.
    pub structurally_valid: bool,
    /// The link carried an `islock`, so the claim will build an InstantSend
    /// proof; `false` ⇒ a ChainLock-confirmed invite (islock absent / `"null"`).
    pub is_instant: bool,
    /// The link carried inviter METADATA (a `du` username, display name, or
    /// avatar). Presence does NOT mean the contact bootstrap is available: a
    /// metadata-only link (display-name/avatar without `du`) still sets this
    /// flag while `inviter_username` stays null, and the bootstrap needs the
    /// username. Gate contact features on a non-null `inviter_username`, not
    /// on this flag.
    pub has_inviter: bool,
    /// Inviter identity id (32 bytes) — always zeroed: the legacy link carries
    /// only the username (`du`), from which the id is resolved via DPNS.
    pub inviter_id: [u8; 32],
    /// Inviter DPNS username — heap C string, or null when the link carried no
    /// `du` username. A null username does **not** imply `has_inviter == false`:
    /// a metadata-only link (display-name/avatar but no `du`) sets
    /// `has_inviter = true` with a null username. Consumers must check this
    /// pointer, not `has_inviter`, before using the username. Free with
    /// [`crate::platform_wallet_string_free`].
    pub inviter_username: *mut c_char,
    /// Amount locked in the voucher (duffs) — always 0: unknown pre-fetch (the
    /// link carries the funding txid, not the proof). Read it with
    /// [`platform_wallet_invitation_claim_status`].
    pub amount_duffs: u64,
    /// Advisory expiry (unix seconds) — always 0: the legacy link carries no
    /// expiry field.
    pub expiry_unix: u32,
    /// Inviter display name (`display-name`) — heap C string, or null when the
    /// link carried none. Free with [`crate::platform_wallet_string_free`].
    pub inviter_display_name: *mut c_char,
    /// Inviter avatar URL (`avatar-url`, already percent-decoded) — heap C
    /// string, or null when the link carried none. Free with
    /// [`crate::platform_wallet_string_free`].
    pub inviter_avatar_url: *mut c_char,
}

impl InvitationPreviewFFI {
    /// An all-unset preview — the shape returned for a malformed link
    /// (`structurally_valid == false`) and the pre-work sentinel.
    fn invalid() -> Self {
        Self {
            structurally_valid: false,
            is_instant: false,
            has_inviter: false,
            inviter_id: [0u8; 32],
            inviter_username: std::ptr::null_mut(),
            amount_duffs: 0,
            expiry_unix: 0,
            inviter_display_name: std::ptr::null_mut(),
            inviter_avatar_url: std::ptr::null_mut(),
        }
    }
}

/// Heap C string for an optional link field, or null when absent. An interior
/// NUL cannot come out of a percent-decoded query value we accept, but falls
/// back to null rather than failing the whole preview.
fn optional_c_string(value: Option<&String>) -> *mut c_char {
    value
        .and_then(|v| std::ffi::CString::new(v.clone()).ok())
        .map(|c| c.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// Decode a `dashpay://invite?…` link into a read-only
/// [`InvitationPreviewFFI`] — NO claim, NO network, NO wallet handle.
///
/// A well-formed-but-invalid link (bad base58, unsupported version, truncated,
/// bad key/proof) yields `structurally_valid == false` rather than an error, so
/// the UI can render a clean "invalid invitation" state; only a null / non-UTF-8
/// `uri` argument returns an error result.
///
/// `out_preview.inviter_username`, `inviter_display_name` and
/// `inviter_avatar_url` are each either null or a heap C string the caller
/// frees with [`crate::platform_wallet_string_free`]. The username can be null
/// even when `has_inviter` is set (a metadata-only link) — see the field docs.
///
/// # Safety
/// - `uri` must be a valid NUL-terminated UTF-8 C string.
/// - `out_preview` must be a valid `*mut InvitationPreviewFFI`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_parse_invitation(
    uri: *const c_char,
    out_preview: *mut InvitationPreviewFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_preview);
    check_ptr!(uri);
    // Publish the invalid sentinel before any fallible work so every early
    // return leaves the out-param well-defined.
    unsafe {
        *out_preview = InvitationPreviewFFI::invalid();
    }

    let uri = unwrap_result_or_return!(unsafe { CStr::from_ptr(uri) }.to_str());

    // A malformed link is a normal "invalid invitation" preview, not an FFI
    // error — the UI shows it as unclaimable instead of surfacing an opaque
    // failure dialog.
    let parsed = match parse_invitation_uri(uri) {
        Ok(p) => p,
        Err(_) => return PlatformWalletFFIResult::ok(),
    };

    // The legacy link carries the funding txid, not the proof — so the amount
    // is unknown until the claim refetches the tx (shown as "—" pre-fetch), and
    // the InstantSend-vs-ChainLock signal is the presence of the `islock` field.
    let is_instant = parsed.islock_hex.is_some();
    let amount_duffs = 0;

    let (has_inviter, inviter_id, inviter_username, inviter_display_name, inviter_avatar_url) =
        match parsed.inviter.as_ref() {
            // Username is absent for a metadata-only (du-less) link. The link
            // has no inviter identity id (resolved from the username via DPNS
            // at contact-bootstrap); report zeros.
            Some(info) => (
                true,
                [0u8; 32],
                optional_c_string(info.username.as_ref()),
                optional_c_string(info.display_name.as_ref()),
                optional_c_string(info.avatar_url.as_ref()),
            ),
            None => (
                false,
                [0u8; 32],
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
        };

    unsafe {
        *out_preview = InvitationPreviewFFI {
            structurally_valid: true,
            is_instant,
            has_inviter,
            inviter_id,
            inviter_username,
            amount_duffs,
            // The link carries no expiry (legacy format); 0 ⇒ "no expiry".
            expiry_unix: 0,
            inviter_display_name,
            inviter_avatar_url,
        };
    }
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
    use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
    use dashcore::ecdsa::EcdsaSecretKey;
    use dashcore::{Network, PrivateKey};
    use dpp::asset_lock::StoredAssetLockInfo;
    use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
    use dpp::prelude::AssetLockProof;
    use dpp::version::PlatformVersion;
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use platform_wallet::changeset::PersistenceCapabilities;
    use platform_wallet::test_support::{
        test_platform_wallet_manager_on, NoopTestPersister, RecordingPersister,
    };
    use platform_wallet::{
        AssetLockFundingType, AssetLockStatus, PlatformWallet, TrackedAssetLock,
    };
    use std::sync::Arc;

    // Marshalling-boundary coverage. The invitation codec and claim semantics
    // are pinned library-side in `dash_sdk::platform::dashpay`'s invitation
    // module and `platform_wallet`'s `network::invitation`; these tests only
    // exercise the FFI's null/parameter guards and the wallet-lookup miss path.

    /// A created invitation whose link cannot be handed back carries the
    /// wallet's class for it: `MaybeSent`, naming no lock, not retryable,
    /// whether or not the wallet tracks the voucher lock (the host reclaims
    /// it from Sent invitations, never funds another invitation).
    #[test]
    fn should_name_no_voucher_lock_when_the_link_cannot_be_handed_back() {
        use platform_wallet::test_support::test_platform_wallet_manager;

        let tracked = dashcore::OutPoint {
            txid: dashcore::Txid::from_byte_array([5; 32]),
            vout: 2,
        };
        let untracked = dashcore::OutPoint {
            txid: dashcore::Txid::from_byte_array([6; 32]),
            vout: 0,
        };
        let (_manager, wallet) = runtime().block_on(async {
            let (manager, wallet_id) = test_platform_wallet_manager().await;
            let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
            wallet
                .wallet_manager()
                .write()
                .await
                .get_wallet_info_mut(&wallet_id)
                .expect("wallet registered")
                .tracked_asset_locks
                .insert(
                    tracked,
                    TrackedAssetLock {
                        operation_id: None,
                        shielded_recipient: None,
                        identity_recipient: None,
                        minimum_recipient_credits: None,
                        platform_address_recipients: None,
                        out_point: tracked,
                        transaction: dashcore::Transaction {
                            version: 3,
                            lock_time: 0,
                            input: vec![],
                            output: vec![],
                            special_transaction_payload: None,
                        },
                        account_index: 0,
                        funding_type: AssetLockFundingType::IdentityInvitation,
                        identity_index: 0,
                        amount: 1_000_000,
                        status: AssetLockStatus::ChainLocked,
                        proof: None,
                    },
                );
            (manager, wallet)
        });
        let link_failure = || {
            PlatformWalletFFIResult::from("invitation URI contained an interior NUL".to_string())
        };

        let mut held = voucher_handoff_failure(wallet.asset_locks(), tracked, link_failure());
        assert_eq!(
            held.payment_delivery,
            PlatformWalletFFIPaymentDelivery::MaybeSent
        );
        assert_eq!(held.held_asset_lock.txid, [0; 32]);
        assert!(!held.retryable);

        let mut gone = voucher_handoff_failure(wallet.asset_locks(), untracked, link_failure());
        assert_eq!(
            gone.payment_delivery,
            PlatformWalletFFIPaymentDelivery::MaybeSent
        );
        assert_eq!(gone.held_asset_lock.txid, [0; 32]);
        assert!(!gone.retryable);
        assert_eq!(gone.code, held.code);
        unsafe {
            crate::error::platform_wallet_ffi_result_free(&mut held);
            crate::error::platform_wallet_ffi_result_free(&mut gone);
        }
    }

    /// The lock at `[funding_type; 32]:0` in `wallet`, paid to the first address of the wallet's
    /// invitation account and proved by a ChainLock.
    async fn track_voucher_like_lock(
        wallet: &PlatformWallet,
        funding_type: AssetLockFundingType,
    ) -> dashcore::OutPoint {
        let out_point = dashcore::OutPoint {
            txid: dashcore::Txid::from_byte_array([funding_type as u8; 32]),
            vout: 0,
        };
        let mut wallets = wallet.wallet_manager().write().await;
        let info = wallets
            .get_wallet_info_mut(&wallet.wallet_id())
            .expect("wallet registered");
        let voucher_address = info
            .core_wallet
            .accounts
            .identity_invitation
            .as_ref()
            .expect("the invitation account")
            .managed_account_type()
            .address_pools()[0]
            .address_at_index(0)
            .expect("the first voucher address");
        let transaction = dashcore::Transaction {
            version: 3,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(
                AssetLockPayload::new(vec![dashcore::TxOut {
                    value: 1_000_000,
                    script_pubkey: voucher_address.script_pubkey(),
                }]),
            )),
        };
        info.tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                operation_id: None,
                shielded_recipient: None,
                identity_recipient: None,
                minimum_recipient_credits: None,
                platform_address_recipients: None,
                out_point,
                transaction,
                account_index: 0,
                funding_type,
                identity_index: 0,
                amount: 1_000_000,
                status: AssetLockStatus::ChainLocked,
                proof: Some(AssetLockProof::Chain(ChainAssetLockProof {
                    core_chain_locked_height: 42,
                    out_point,
                })),
            },
        );
        out_point
    }

    /// The export hands back the link of a tracked voucher and says whether Platform proved it
    /// unused; for a lock that is no voucher, or not tracked, it hands back nothing.
    #[test]
    fn should_hand_back_the_link_of_a_tracked_voucher_only() {
        let store =
            RecordingPersister::new().attesting(PersistenceCapabilities::INVITATION_CREATION);
        let (sdk, _manager, wallet) = runtime().block_on(async {
            let sdk = dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .with_version(PlatformVersion::latest())
                .build()
                .expect("a mock SDK");
            let (manager, wallet_id) =
                test_platform_wallet_manager_on(sdk.clone(), Arc::new(store)).await;
            let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
            (sdk, manager, wallet)
        });
        let (voucher, registration) = runtime().block_on(async {
            (
                track_voucher_like_lock(&wallet, AssetLockFundingType::IdentityInvitation).await,
                track_voucher_like_lock(&wallet, AssetLockFundingType::IdentityRegistration).await,
            )
        });
        let untracked = dashcore::OutPoint { vout: 9, ..voucher };
        let handle = PLATFORM_WALLET_STORAGE.insert(wallet);
        let resolver = crate::test_fixtures::test_mnemonic_resolver();
        // The outputs start as garbage: a failure must leave the sentinels.
        let link = |out_point: &dashcore::OutPoint| {
            let out_point = OutPointFFI::from(out_point);
            let mut uri = std::ptr::dangling_mut::<c_char>();
            let mut state_checked = true;
            let result = unsafe {
                platform_wallet_invitation_link(
                    handle,
                    &out_point,
                    resolver,
                    &mut uri,
                    &mut state_checked,
                )
            };
            (result, uri, state_checked)
        };

        for proved_unused in [false, true] {
            if proved_unused {
                runtime().block_on(async {
                    sdk.clone()
                        .mock()
                        .expect_fetch(voucher, Some(StoredAssetLockInfo::NotPresent))
                        .await
                        .expect("the state of the outpoint");
                });
            }
            let (result, uri, state_checked) = link(&voucher);
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            assert_eq!(state_checked, proved_unused);
            let parsed = parse_invitation_uri(unsafe { CStr::from_ptr(uri) }.to_str().unwrap())
                .expect("a link the claim reads");
            unsafe { crate::platform_wallet_string_free(uri) };
            assert_eq!(parsed.funding_txid, voucher.txid.to_string());
        }

        for (out_point, code) in [
            (
                registration,
                PlatformWalletFFIResultCode::ErrorAssetLockFundingMismatch,
            ),
            (
                untracked,
                PlatformWalletFFIResultCode::ErrorAssetLockNotTracked,
            ),
        ] {
            let (mut result, uri, state_checked) = link(&out_point);
            assert_eq!(result.code, code);
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::NotSent
            );
            assert!(uri.is_null());
            assert!(!state_checked);
            unsafe { platform_wallet_ffi_result_free(&mut result) };
        }

        PLATFORM_WALLET_STORAGE.remove(handle);
        unsafe { rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    #[test]
    fn should_refuse_an_invitation_link_without_its_arguments_or_wallet() {
        let resolver = std::ptr::dangling_mut::<MnemonicResolverHandle>();
        let out_point = OutPointFFI {
            txid: [1; 32],
            vout: 0,
        };
        let mut uri: *mut c_char = std::ptr::null_mut();
        let mut checked = false;
        let null = std::ptr::null_mut::<MnemonicResolverHandle>();
        let calls = unsafe {
            [
                platform_wallet_invitation_link(
                    1,
                    std::ptr::null(),
                    resolver,
                    &mut uri,
                    &mut checked,
                ),
                platform_wallet_invitation_link(1, &out_point, null, &mut uri, &mut checked),
                platform_wallet_invitation_link(
                    1,
                    &out_point,
                    resolver,
                    std::ptr::null_mut(),
                    &mut checked,
                ),
                platform_wallet_invitation_link(
                    1,
                    &out_point,
                    resolver,
                    &mut uri,
                    std::ptr::null_mut(),
                ),
            ]
        };
        for mut result in calls {
            assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
            unsafe { platform_wallet_ffi_result_free(&mut result) };
        }

        let mut unknown = unsafe {
            platform_wallet_invitation_link(
                Handle::MAX,
                &out_point,
                resolver,
                &mut uri,
                &mut checked,
            )
        };
        assert_eq!(unknown.code, PlatformWalletFFIResultCode::NotFound);
        unsafe { platform_wallet_ffi_result_free(&mut unknown) };
    }

    /// A null `core_signer_handle` is rejected with `ErrorNullPointer` before
    /// any wallet lookup (the `check_ptr!` contract).
    #[test]
    fn create_invitation_null_core_signer_is_null_pointer() {
        let mut uri: *mut c_char = std::ptr::null_mut();
        let mut outpoint = OutPointFFI {
            txid: [0u8; 32],
            vout: 0,
        };
        let r = unsafe {
            platform_wallet_create_invitation(
                1,
                1000,
                0,
                std::ptr::null(),
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                &mut uri,
                &mut outpoint,
            )
        };
        assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }

    /// Opting into the contact-bootstrap (non-null `inviter_identity_id`)
    /// without a `inviter_username` is rejected with `ErrorInvalidParameter`.
    #[test]
    fn create_invitation_inviter_without_username_is_invalid_parameter() {
        let dummy_signer = std::ptr::dangling_mut::<MnemonicResolverHandle>();
        let inviter_id = [0xABu8; 32];
        let mut uri: *mut c_char = std::ptr::null_mut();
        let mut outpoint = OutPointFFI {
            txid: [0u8; 32],
            vout: 0,
        };
        let r = unsafe {
            platform_wallet_create_invitation(
                1,
                1000,
                0,
                inviter_id.as_ptr(),
                std::ptr::null(),
                1_700_000_000,
                dummy_signer,
                &mut uri,
                &mut outpoint,
            )
        };
        assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorInvalidParameter);
    }

    /// An unknown `wallet_handle` surfaces `NotFound` via the `with_item`
    /// lookup miss. A pure funding voucher (null inviter) gets past the inviter
    /// build; the dangling signer is never dereferenced (the lookup fails first).
    #[test]
    fn create_invitation_unknown_wallet_is_not_found() {
        let dummy_signer = std::ptr::dangling_mut::<MnemonicResolverHandle>();
        let mut uri: *mut c_char = std::ptr::null_mut();
        let mut outpoint = OutPointFFI {
            txid: [0u8; 32],
            vout: 0,
        };
        let r = unsafe {
            platform_wallet_create_invitation(
                0xDEAD_BEEF,
                1000,
                0,
                std::ptr::null(),
                std::ptr::null(),
                1_700_000_000,
                dummy_signer,
                &mut uri,
                &mut outpoint,
            )
        };
        assert_eq!(r.code, PlatformWalletFFIResultCode::NotFound);
    }

    /// A zero `now_unix` (a failed Swift clock read) is rejected with
    /// `ErrorInvalidParameter` before any wallet lookup — the derived expiry
    /// would otherwise be 1970-relative. Runs after the pointer checks, so the
    /// dangling signer is never dereferenced.
    #[test]
    fn create_invitation_zero_now_is_invalid_parameter() {
        let dummy_signer = std::ptr::dangling_mut::<MnemonicResolverHandle>();
        let mut uri: *mut c_char = std::ptr::null_mut();
        let mut outpoint = OutPointFFI {
            txid: [0u8; 32],
            vout: 0,
        };
        let r = unsafe {
            platform_wallet_create_invitation(
                1,
                1000,
                0,
                std::ptr::null(),
                std::ptr::null(),
                0,
                dummy_signer,
                &mut uri,
                &mut outpoint,
            )
        };
        assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorInvalidParameter);
    }

    /// A null `uri` is rejected with `ErrorNullPointer` (the `check_ptr!`
    /// contract) before any parsing.
    #[test]
    fn claim_invitation_null_uri_is_null_pointer() {
        let dummy_signer = std::ptr::dangling_mut::<SignerHandle>();
        let dummy_pubkeys = std::ptr::dangling::<IdentityPubkeyFFI>();
        let mut id = [0u8; 32];
        let mut handle: Handle = 0;
        let r = unsafe {
            platform_wallet_claim_invitation(
                1,
                std::ptr::null(),
                0,
                dummy_pubkeys,
                1,
                dummy_signer,
                0,
                &mut id,
                &mut handle,
            )
        };
        assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }

    /// A malformed `uri` (wrong scheme) fails the wallet's codec parse before anything is
    /// looked up or signed, surfacing the invalid-data error rather than a network attempt.
    #[test]
    fn claim_invitation_bad_uri_is_rejected() {
        let manager = crate::test_fixtures::mock_manager();
        let wallet = crate::runtime::runtime()
            .block_on(manager.create_wallet_from_seed_bytes(
                key_wallet::Network::Testnet,
                &[0x42; 64],
                key_wallet::wallet::initialization::WalletAccountCreationOptions::Default,
                Some(0),
            ))
            .expect("a wallet");
        let wallet_handle = PLATFORM_WALLET_STORAGE.insert(wallet);
        let signer = crate::test_fixtures::refusing_signer();
        let pubkey = [0x02u8; 33];
        let row = IdentityPubkeyFFI {
            key_id: 0,
            key_type: 0,
            purpose: 0,
            security_level: 0,
            pubkey_bytes: pubkey.as_ptr(),
            pubkey_len: pubkey.len(),
            read_only: false,
            contract_bounds_kind: 0,
            contract_bounds_id: std::ptr::null(),
            contract_bounds_document_type: std::ptr::null(),
            has_total_budget: false,
            total_budget: 0,
            has_expires_at: false,
            expires_at: 0,
        };
        let bad = std::ffi::CString::new("https://not-an-invite").unwrap();
        let mut id = [0u8; 32];
        let mut handle: Handle = 0;
        let r = unsafe {
            platform_wallet_claim_invitation(
                wallet_handle,
                bad.as_ptr(),
                0,
                &row,
                1,
                signer,
                0,
                &mut id,
                &mut handle,
            )
        };
        // parse_invitation_uri rejects the scheme → surfaced as an error result.
        assert_ne!(r.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(handle, NULL_HANDLE);
        unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer) };
        PLATFORM_WALLET_STORAGE.remove(wallet_handle);
    }

    /// The invitation-claim export is the fifth production caller of
    /// `decode_identity_pubkeys`. Exercise that call path directly: a valid
    /// invitation URI gets past parsing, duplicate rows are rejected before the
    /// unknown wallet is looked up, and no signer/network work is attempted.
    #[test]
    fn claim_invitation_rejects_duplicate_key_ids_before_wallet_lookup() {
        let voucher = EcdsaSecretKey::from_bytes(&[0x11u8; 32]).expect("valid scalar");
        let wif = PrivateKey::from_byte_array(&voucher.to_bytes(), Network::Testnet)
            .expect("valid voucher")
            .to_wif();
        let uri =
            std::ffi::CString::new(format!("dashpay://invite?assetlocktx=aa&pk={wif}")).unwrap();

        let pk_a = [0x02u8; 33];
        let pk_b = [0x03u8; 33];
        let ffi_row = |pubkey: &[u8]| IdentityPubkeyFFI {
            key_id: 0,
            key_type: 0,
            purpose: 0,
            security_level: 0,
            pubkey_bytes: pubkey.as_ptr(),
            pubkey_len: pubkey.len(),
            read_only: false,
            contract_bounds_kind: 0,
            contract_bounds_id: std::ptr::null(),
            contract_bounds_document_type: std::ptr::null(),
            has_total_budget: false,
            total_budget: 0,
            has_expires_at: false,
            expires_at: 0,
        };
        let rows = [ffi_row(&pk_a), ffi_row(&pk_b)];
        let dummy_signer = std::ptr::dangling_mut::<SignerHandle>();
        let mut id = [0xFFu8; 32];
        let mut handle: Handle = 99;

        let mut result = unsafe {
            platform_wallet_claim_invitation(
                0xDEAD_BEEF,
                uri.as_ptr(),
                0,
                rows.as_ptr(),
                rows.len(),
                dummy_signer,
                0,
                &mut id,
                &mut handle,
            )
        };

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert_eq!(id, [0u8; 32]);
        assert_eq!(handle, NULL_HANDLE);
        unsafe { platform_wallet_ffi_result_free(&mut result) };
    }

    /// A null `uri` is rejected with `ErrorNullPointer` before any parsing.
    #[test]
    fn parse_invitation_null_uri_is_null_pointer() {
        let mut preview = InvitationPreviewFFI::invalid();
        let r = unsafe { platform_wallet_parse_invitation(std::ptr::null(), &mut preview) };
        assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }

    /// A malformed link (wrong scheme) is a clean invalid PREVIEW, not an FFI
    /// error — the sheet renders it as unclaimable instead of failing.
    #[test]
    fn parse_invitation_malformed_is_invalid_preview_not_error() {
        let bad = std::ffi::CString::new("https://not-an-invite").unwrap();
        let mut preview = InvitationPreviewFFI::invalid();
        let r = unsafe { platform_wallet_parse_invitation(bad.as_ptr(), &mut preview) };
        assert_eq!(r.code, PlatformWalletFFIResultCode::Success);
        assert!(!preview.structurally_valid);
        assert!(preview.inviter_username.is_null());
    }

    /// The inviter's display name and avatar URL travel through the preview
    /// (percent-decoded), and both are null for a link that carries neither.
    #[test]
    fn should_surface_inviter_display_name_and_avatar_in_the_preview() {
        let key = EcdsaSecretKey::from_bytes(&[0x11u8; 32]).unwrap();
        let wif = PrivateKey::from_byte_array(&key.to_bytes(), Network::Testnet)
            .expect("valid key")
            .to_wif();
        let txid = "ab".repeat(32);
        let take = |ptr: *mut c_char| -> Option<String> {
            if ptr.is_null() {
                return None;
            }
            let s = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_string();
            unsafe { crate::platform_wallet_string_free(ptr) };
            Some(s)
        };

        let with_meta = std::ffi::CString::new(format!(
            "dashpay://invite?du=alice&assetlocktx={txid}&pk={wif}&islock=null\
             &display-name=Alice%20B&avatar-url=https%3A%2F%2Fexample.org%2Fa.png"
        ))
        .unwrap();
        let mut preview = InvitationPreviewFFI::invalid();
        let r = unsafe { platform_wallet_parse_invitation(with_meta.as_ptr(), &mut preview) };
        assert_eq!(r.code, PlatformWalletFFIResultCode::Success);
        assert!(preview.structurally_valid);
        assert_eq!(take(preview.inviter_username).as_deref(), Some("alice"));
        assert_eq!(
            take(preview.inviter_display_name).as_deref(),
            Some("Alice B")
        );
        assert_eq!(
            take(preview.inviter_avatar_url).as_deref(),
            Some("https://example.org/a.png")
        );

        let bare = std::ffi::CString::new(format!(
            "dashpay://invite?du=alice&assetlocktx={txid}&pk={wif}&islock=null"
        ))
        .unwrap();
        let mut preview = InvitationPreviewFFI::invalid();
        let r = unsafe { platform_wallet_parse_invitation(bare.as_ptr(), &mut preview) };
        assert_eq!(r.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(take(preview.inviter_username).as_deref(), Some("alice"));
        assert!(preview.inviter_display_name.is_null());
        assert!(preview.inviter_avatar_url.is_null());
    }

    /// A malformed link is a definitive `ErrorInvalidParameter` from the status
    /// call — never a zeroed "not claimed" the caller could proceed on.
    #[test]
    fn should_refuse_a_malformed_link_in_claim_status_as_invalid_parameter() {
        let bad = std::ffi::CString::new("https://not-an-invite").unwrap();
        let mut status = InvitationClaimStatusFFI::zeroed();
        status.amount_duffs = 7;
        let r = unsafe { platform_wallet_invitation_claim_status(0, bad.as_ptr(), &mut status) };
        assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorInvalidParameter);
        assert_eq!(status.amount_duffs, 0, "the out-param is zeroed first");
    }

    /// A null `uri` is rejected with `ErrorNullPointer`, after the out-param
    /// is zeroed.
    #[test]
    fn should_refuse_a_null_uri_in_claim_status_and_still_zero_the_status() {
        let mut status = InvitationClaimStatusFFI::zeroed();
        status.already_claimed = true;
        let r =
            unsafe { platform_wallet_invitation_claim_status(0, std::ptr::null(), &mut status) };
        assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        assert!(!status.already_claimed, "the out-param is zeroed first");
    }

    /// The wallet-aware status refuses a malformed link and a null `uri` the
    /// same way, after zeroing the out-param (including the tri-state).
    #[test]
    fn should_refuse_bad_input_in_the_wallet_aware_claim_status() {
        let bad = std::ffi::CString::new("https://not-an-invite").unwrap();
        let mut status = InvitationClaimStatusFFI::zeroed();
        status.claimed_by_this_wallet = INVITATION_CLAIMED_BY_THIS_WALLET_YES;
        let r = unsafe {
            platform_wallet_invitation_claim_status_for_identity(0, bad.as_ptr(), &mut status)
        };
        assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorInvalidParameter);
        assert_eq!(
            status.claimed_by_this_wallet, INVITATION_CLAIMED_BY_THIS_WALLET_UNKNOWN,
            "a failed call never reads as a definite answer"
        );

        let r = unsafe {
            platform_wallet_invitation_claim_status_for_identity(0, std::ptr::null(), &mut status)
        };
        assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }

    /// The tri-state reaches hosts as 0/1/2. The wallet-unaware status
    /// cannot say whose claim it was, so a claimed invitation is unknown
    /// there, and an unclaimed one is never this wallet's.
    #[test]
    fn should_encode_whose_claim_it_was_as_a_tri_state() {
        let status = |already_claimed: bool| InvitationClaimStatus {
            prospective_identity_id: dpp::prelude::Identifier::new([3; 32]),
            amount_duffs: 1,
            is_instant: true,
            is_chain_locked: false,
            already_claimed,
        };
        for (claimed_by_this_wallet, raw) in [(Some(false), 0), (Some(true), 1), (None, 2)] {
            assert_eq!(
                InvitationClaimStatusFFI::new(status(true), claimed_by_this_wallet)
                    .claimed_by_this_wallet,
                raw
            );
        }
        assert_eq!(
            InvitationClaimStatusFFI::from(status(true)).claimed_by_this_wallet,
            INVITATION_CLAIMED_BY_THIS_WALLET_UNKNOWN
        );
        assert_eq!(
            InvitationClaimStatusFFI::from(status(false)).claimed_by_this_wallet,
            INVITATION_CLAIMED_BY_THIS_WALLET_NO
        );
    }

    /// A link for the other network is refused by the library with a typed
    /// error that must reach hosts as the definitive `ErrorInvalidNetwork`,
    /// not the undetermined catch-all.
    #[test]
    fn should_map_an_invitation_network_mismatch_to_invalid_network() {
        let result = PlatformWalletFFIResult::from(
            platform_wallet::PlatformWalletError::InvitationNetworkMismatch {
                invitation: Network::Testnet,
                wallet: Network::Mainnet,
            },
        );
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidNetwork
        );
    }

    /// The minimum a screen shows is the wallet's, whatever version the network runs; the fixed
    /// floor next to it stays a lower figure. Without a wallet or an out pointer there is none.
    #[test]
    fn should_give_the_invitation_minimum_the_create_enforces() {
        use dpp::version::PlatformVersion;
        use platform_wallet::invitation_minimum_duffs;
        use platform_wallet::test_support::{test_platform_wallet_manager_on, NoopTestPersister};
        use std::sync::Arc;

        for version in [15, PlatformVersion::latest().protocol_version] {
            let sdk = dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .with_version(PlatformVersion::latest())
                .build()
                .expect("a mock SDK");
            sdk.mock_verified_protocol_version(version)
                .expect("a mock SDK takes a verified version");
            let (_manager, wallet) = runtime().block_on(async {
                let (manager, wallet_id) =
                    test_platform_wallet_manager_on(sdk, Arc::new(NoopTestPersister)).await;
                let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
                (manager, wallet)
            });
            let handle = PLATFORM_WALLET_STORAGE.insert(wallet);
            let mut duffs = 0u64;
            let result = unsafe { platform_wallet_invitation_minimum_duffs(handle, &mut duffs) };
            PLATFORM_WALLET_STORAGE.remove(handle);
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            assert_eq!(
                duffs,
                invitation_minimum_duffs(Network::Testnet, version).expect("a minimum")
            );
            assert!(duffs > platform_wallet_invitation_min_duffs());
        }

        let mut duffs = 0u64;
        let result = unsafe { platform_wallet_invitation_minimum_duffs(Handle::MAX, &mut duffs) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
        let result =
            unsafe { platform_wallet_invitation_minimum_duffs(Handle::MAX, std::ptr::null_mut()) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }

    /// The check warns about a voucher below the estimate at the network's own version, and only
    /// warns: the call succeeds. A network still at version 15 has nothing to warn about.
    #[test]
    fn should_warn_about_a_voucher_that_may_be_too_small() {
        let latest = PlatformVersion::latest().protocol_version;
        for (version, amount, expected) in [(15, 300_000, false), (latest, 480_000, true)] {
            let sdk = dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .expect("a mock SDK");
            sdk.mock_verified_protocol_version(version)
                .expect("a mock SDK takes a verified version");
            let (_manager, wallet) = runtime().block_on(async {
                let (manager, wallet_id) =
                    test_platform_wallet_manager_on(sdk, Arc::new(NoopTestPersister)).await;
                let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
                (manager, wallet)
            });
            let handle = PLATFORM_WALLET_STORAGE.insert(wallet);
            let (mut estimated, mut too_small) = (0u64, !expected);
            let result = unsafe {
                platform_wallet_invitation_amount_check(
                    handle,
                    amount,
                    &mut estimated,
                    &mut too_small,
                )
            };
            PLATFORM_WALLET_STORAGE.remove(handle);
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            assert_eq!(too_small, expected, "network at version {version}");
            assert_eq!(estimated > amount, expected);
        }

        // A failed call writes neither output.
        let (mut estimated, mut too_small) = (7u64, true);
        let result = unsafe {
            platform_wallet_invitation_amount_check(Handle::MAX, 1, &mut estimated, &mut too_small)
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
        assert_eq!((estimated, too_small), (7, true));
        let result = unsafe {
            platform_wallet_invitation_amount_check(
                Handle::MAX,
                1,
                &mut estimated,
                std::ptr::null_mut(),
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        assert_eq!(estimated, 7);
    }

    /// The amount-bound getters hand back the library constants verbatim. This
    /// bridge exists precisely so clients stop mirroring the values, so a drift
    /// here would silently reinstate the mirror it replaced.
    #[test]
    fn invitation_amount_bound_getters_match_library_constants() {
        assert_eq!(platform_wallet_invitation_max_duffs(), MAX_INVITATION_DUFFS);
        assert_eq!(platform_wallet_invitation_min_duffs(), MIN_INVITATION_DUFFS);
        assert!(platform_wallet_invitation_min_duffs() < platform_wallet_invitation_max_duffs());
    }
}
