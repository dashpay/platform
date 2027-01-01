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
//!   [`rs_sdk_ffi::MnemonicResolverCoreSigner`]. The registrations also
//!   hand it to the wallet as the seed to check the identity's keys
//!   against: a key of a type not stamped with a derivation breadcrumb by
//!   type alone (`ML_DSA_65` among them) takes one when the wallet derives
//!   it from that seed at its slot. The seed is read before anything is
//!   signed, never after: by a registration from wallet balance before the
//!   lock is built, when such a key is registered and for each earlier
//!   registration lock Platform proves used, to take its identity into the
//!   wallet; by a resume from a tracked lock once, to refuse keys not
//!   derived at the lock's slot. It is wiped after.
//!
//! # A registration is a pending operation
//!
//! Once its lock is proved, a registration is recorded with its signed
//! bytes before it is sent. An answer that never comes leaves the record
//! open: the wallet looks for the outcome on its own, after a restart too,
//! and the host hears through `on_pending_operation_resolved_fn` when it is
//! proved. The identity is then in the wallet with nothing asked of the
//! user.
//!
//! A registration that a node refuses for its proof is signed again in the
//! same record, so one call may ask the signers more than once:
//!
//! - with a ChainLock proof in place of an InstantSend one. The call waits
//!   for the ChainLock without a bound, and giving up on the registration
//!   (`platform_wallet_manager_abandon_pending_operation`) does not end that
//!   wait: the call then sends nothing more, and returns once the ChainLock
//!   is there.
//! - every 30 seconds, for up to 210 seconds in one call, while Platform
//!   does not know the Core height of the ChainLock proof. Only these waits
//!   are bounded.
//!
//! A resume of the lock signs the open registration again too, when a node
//! refused it so, when the wallet has stopped sending it, or while no node
//! is known to have taken its InstantSend proof. It then registers at the
//! slot and with the keys of that registration, whatever slot the call
//! names. An open registration takes no more than 16 attempts, all at the
//! protocol version of the first one. After that only its outcome ends it,
//! or the user, who gives up on it: a resume then registers from the lock
//! in a new record.
//!
//! Besides its own errors a registration, resumed or new, answers:
//!
//! - `ErrorPendingOperationInProgress` (101): an earlier registration from
//!   an asset lock was sent and its outcome is not known yet. Nothing was
//!   signed for this one. An open operation this version cannot read, which
//!   may be such a registration, is answered the same way. That one never
//!   settles by itself: the user has to give up on it
//!   (`platform_wallet_manager_abandon_pending_operation`).
//! - `ErrorEarlierOperationExecuted` (102): an earlier registration, paid
//!   by another lock, turns out to have executed. Nothing was signed;
//!   calling again registers this one.
//! - `ErrorPendingOperationStore` (103): the operation could not be
//!   recorded, or the earlier ones could not be read, so nothing was sent
//!   to Platform.
//! - `ErrorInvalidParameter`: another registration of the wallet, a resume
//!   and an invitation taken back included, is being prepared and has no
//!   record yet, so nothing was built or signed for this one. It ends with
//!   that call, which may wait for a ChainLock without a bound; call again
//!   then. Also returned at an `identity_index` where a registration sent
//!   from another lock may still register, for an invitation taken back at
//!   one with an identity or an unfinished registration, and for a new lock
//!   at one the wallet has an identity at, or when any of the keys is
//!   registered on Platform already. That can happen at a slot the wallet
//!   provisioned: another device with the same seed may have registered at
//!   it since.
//! - `ErrorUnknown` (99), classed as not sent and not retryable, with a
//!   message that says to check: an earlier registration was closed by this
//!   call with nothing to show whether it executed. The refusal is made
//!   once.
//!
//! Any of them can come with the lock named as held (`LockHeld`): the lock
//! is paid for and stays in the unfinished list, so resume it rather than
//! pay for a new one. An error whose delivery class is "maybe sent" usually
//! leaves the operation open, and a second call is refused with 101 until it
//! is resolved; the pending-operations list says which.

use std::collections::BTreeMap;
use std::os::raw::c_char;

use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::{IdentityPublicKey, KeyID};
use dpp::prelude::Identifier;
use platform_wallet::{AssetLockFunding, RegisteredAtSlot};
use rs_sdk_ffi::{SignerHandle, VTableSigner};

use crate::check_ptr;
use crate::core_wallet_types::OutPointFFI;
use crate::error::*;
use crate::handle::*;
use crate::identity_keys_from_mnemonic::resolve_identity_key_seed;
use crate::identity_registration_with_signer::{decode_identity_pubkeys, IdentityPubkeyFFI};
use crate::identity_top_up::catch_top_up_panic;
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::wait_result::keep;
use crate::{unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::wait_result::{with_wait_result, WaitEvidence};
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
/// Refused with `ErrorUnfinishedAssetLocks` (132) while any registration lock
/// of the wallet is unfinished, whatever its slot, before anything is built:
/// the earlier registration may still execute, and then both pay. The slot
/// `identity_index` names is free again then. To pay anyway, after the user
/// agreed to a warning that names those locks, pass each to
/// [`crate::platform_wallet_acknowledge_unfinished_asset_lock`], provision a slot and its
/// keys again, and call with those: a new payment.
///
/// Refused once with `ErrorAssetLockAlreadyConsumed` (24, `NotSent`) when that
/// check finds that Platform has used an earlier registration lock: the user
/// may be repeating a registration that went through. Its identity is in the
/// wallet by then where it could be read. Show the message; to go on, provision
/// a slot and its keys again and call with those.
///
/// The module documentation says how it is recorded and what else it answers.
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
            amount_duffs,
            account_index,
            identity_index,
            identity_pubkeys,
            identity_pubkeys_count,
            signer_handle,
            core_signer_handle,
            out_identity_id,
            out_identity_handle,
            &mut WaitEvidence::discard(),
        )
    })
}

/// [`platform_wallet_register_identity_with_funding_signer`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// Where the write's wait returned no verified result and proved reads then showed that it
/// executed, its step carries no wait and one of two reasons, by what those reads showed:
/// `proved_by_later_read` where a proved block holds the write's own transition with result
/// code 0, and `effect_proved_by_later_read` where only its effect was read (an identity at the lock's id that holds a key this
/// call signed),
/// which does not tell this call's transition from another that leaves the same state.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_register_identity_with_funding_signer_with_wait_result(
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
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    with_wait_result(wait_result_json_out, |evidence| {
        // A panic must not unwind across this `extern "C"` frame: it can strike after the
        // asset lock reached the wire, so it becomes the ambiguous funding result.
        catch_funding_panic("funded identity registration", || {
            platform_wallet_register_identity_with_funding_signer_inner(
                wallet_handle,
                amount_duffs,
                account_index,
                identity_index,
                identity_pubkeys,
                identity_pubkeys_count,
                signer_handle,
                core_signer_handle,
                out_identity_id,
                out_identity_handle,
                evidence,
            )
        })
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
    amount_duffs: u64,
    account_index: u32,
    identity_index: u32,
    identity_pubkeys: *const IdentityPubkeyFFI,
    identity_pubkeys_count: usize,
    signer_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);
    check_ptr!(core_signer_handle);
    check_ptr!(identity_pubkeys);
    check_ptr!(out_identity_id);
    check_ptr!(out_identity_handle);
    // `block_on_worker` cannot block a runtime thread (a host calling from a
    // wallet callback): refused before anything is built.
    if let Err(result) = ensure_not_on_runtime("funded identity registration") {
        return result;
    }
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

    register_identity_from(
        wallet_handle,
        AssetLockFunding::FromWalletBalance {
            amount_duffs,
            account_index,
            max_fee_duffs: None,
        },
        identity_index,
        keys_map,
        signer_handle,
        core_signer_handle,
        out_identity_id,
        out_identity_handle,
        evidence,
    )
}

/// Register an identity paid as `funding` says, for both exports: hand it to the wallet and write
/// the registered identity out.
///
/// # Safety
/// `signer_handle`, `core_signer_handle`, `out_identity_id` and `out_identity_handle` are as the
/// exports require them, and not null.
#[allow(clippy::too_many_arguments)]
unsafe fn register_identity_from(
    wallet_handle: Handle,
    funding: AssetLockFunding,
    identity_index: u32,
    keys_map: BTreeMap<KeyID, IdentityPublicKey>,
    signer_handle: *mut SignerHandle,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_identity_id: *mut [u8; 32],
    out_identity_handle: *mut Handle,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    // Round-trip both handles through `usize` so the spawned future's
    // capture is `Send + 'static` — same pattern used by the existing
    // address-signer FFI (raw pointers are `!Send`, `usize` isn't).
    let signer_addr = signer_handle as usize;
    let core_signer_addr = core_signer_handle as usize;

    // Cloned, so that no other call that takes a wallet waits for this one: it may wait minutes for
    // the lock's proof.
    let wallet =
        unwrap_option_or_return!(PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |w| w.clone()));
    let wallet_id = wallet.wallet_id();
    // Capture the network the asset-lock signer should derive
    // under. Pulled from the wallet itself rather than threaded
    // as an extra FFI parameter — it would be ambiguous if the
    // two disagreed.
    let network = wallet.sdk().network;
    let result = block_on_worker(async move {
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
        // SAFETY: the same resolver, pinned alive for this call.
        let key_seed = move || unsafe { resolve_identity_key_seed(core_signer_addr, &wallet_id) };
        wallet
            .register_identity_with_funding_and_slot(
                funding,
                identity_index,
                keys_map,
                identity_signer,
                &asset_lock_signer,
                Some(&key_seed),
                None,
            )
            .await
    });
    let RegisteredAtSlot {
        identity,
        identity_index,
    } = keep(evidence, unwrap_result_or_return!(result));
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
/// inside the same `register_identity_with_funding` used by the
/// wallet-balance path — the resume logic and IS→CL fallback live
/// there, not here. This FFI is a thin marshaler. The module documentation
/// says how the registration is recorded and what else it answers.
///
/// An earlier registration that this lock paid for is looked for first. When
/// it executed, this call returns its identity, whatever the lock's row says,
/// and relays and signs nothing.
///
/// `consume_invitation_voucher` is the explicit authorization to consume an
/// `IdentityInvitation`-typed lock (a DashPay bearer voucher whose key is
/// shared in the invitation link). Pass `false` for every generic resume
/// surface — the resolver then refuses invitation locks, so a shared voucher
/// can never be silently consumed into an unrelated local identity. Only the
/// invitation reclaim flow passes `true`.
///
/// A lock pays the registration of the identity slot it was built for, with
/// the keys the wallet derives at that slot. Before anything is relayed or
/// signed, Rust refuses:
/// - an `identity_index` other than the tracked registration lock's recorded
///   registration index, with `ErrorAssetLockRegistrationSlotMismatch` (114):
///   not sent, not retryable, the lock stays tracked; resume it with its
///   recorded slot. An invitation lock reclaimed with
///   `consume_invitation_voucher` registers at any free slot. Such a resume
///   returned `ErrorAssetLockFundingMismatch` (25) before. Not refused so is
///   a resume that signs an open registration of this lock again: that one
///   keeps its own slot and keys.
/// - keys that are not all the keys the wallet derives from its seed at
///   `identity_index` for their key ids and types, with
///   `ErrorIdentityKeysNotDerivedAtSlot` (115): not retryable, the lock
///   named as held (`LockHeld`, in `held_asset_lock`) while a resume can
///   still take it on; derive the keys at the lock's slot again and resume
///   with them.
///
/// For that check the seed is read through `core_signer_handle`'s resolver
/// before submitting, once; a resolver that cannot give it, or gives another
/// wallet's seed, refuses the resume the same way, before anything is
/// relayed or signed.
///
/// When Platform proves that an earlier attempt already registered the lock's
/// identity, this call returns that identity and relays and signs nothing. The
/// identity then has the keys of that attempt: the keys given here are not
/// checked or used. Its handle reports the slot the wallet holds it at, which is
/// not `identity_index` when the lock was rebuilt from the chain (its slot is
/// not known then) and the wallet had already found the identity elsewhere. When
/// the lock is proved used but the identity could not be read, this call fails
/// with `ErrorIdentityLookupFailed` (80), the lock named as held (`LockHeld`):
/// resume it again to take the identity in.
///
/// Before this call relays a lock that has no finality proof (`Built`, or
/// `Broadcast` after an attempt whose outcome was unknown), Rust checks the
/// keys at the network's protocol version and the lock's recorded amount
/// against what they need. A lock holding less is refused with
/// `ErrorIdentityFundingBelowMinimum`, which means only that THIS call
/// withheld a relay: the outpoint stays tracked (held, `LockHeld`), and an
/// earlier send of the same lock may still confirm. A lock that already has
/// its proof goes on without a relay and is never refused for its amount.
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
            &mut WaitEvidence::discard(),
        )
    })
}

/// [`platform_wallet_resume_identity_with_existing_asset_lock_signer`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// Where the write's wait returned no verified result and proved reads then showed that it
/// executed, its step carries no wait and one of two reasons, by what those reads showed:
/// `proved_by_later_read` where a proved block holds the write's own transition with result
/// code 0, and `effect_proved_by_later_read` where only its effect was read (an identity at the lock's id that holds a key this
/// call signed),
/// which does not tell this call's transition from another that leaves the same state.
///
/// Where an earlier attempt had already registered the identity with this lock, this call sent
/// nothing, and the step carries no wait and `earlier_result_adopted`. Only a resume can adopt:
/// a registration that pays with a new lock
/// ([`platform_wallet_register_identity_with_funding_signer`]) never does.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_resume_identity_with_existing_asset_lock_signer_with_wait_result(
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
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    with_wait_result(wait_result_json_out, |evidence| {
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
                evidence,
            )
        })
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
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_point);
    check_ptr!(signer_handle);
    check_ptr!(core_signer_handle);
    check_ptr!(identity_pubkeys);
    check_ptr!(out_identity_id);
    check_ptr!(out_identity_handle);
    // `block_on_worker` cannot block a runtime thread (a host calling from a
    // wallet callback): refused before anything is resumed.
    if let Err(result) = ensure_not_on_runtime("resumed identity registration") {
        return result;
    }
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

    register_identity_from(
        wallet_handle,
        existing_asset_lock_funding(resume_outpoint, consume_invitation_voucher),
        identity_index,
        keys_map,
        signer_handle,
        core_signer_handle,
        out_identity_id,
        out_identity_handle,
        evidence,
    )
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
/// and is refused invitation locks by the funding resolver. While a
/// registration that the same invitation lock paid for may still execute, the
/// top-up is `ErrorPendingOperationInProgress` (101): nothing is sent, and the
/// lock is named as held.
///
/// `identity_id` must be one of this wallet's own identities; any other is
/// refused (`ErrorIdentityNotFound` (7) for one the wallet does not hold),
/// even when the lock records it. An unbound
/// top-up lock pays only the identity it recorded: another identity is
/// `ErrorAssetLockRecipientMismatch` (61), and a lock recording none is
/// `ErrorAssetLockRecipientUnknown` (89). For crash recovery prefer
/// [`platform_wallet_resume_identity_top_up_to_recorded_recipient_signer`],
/// which takes no identity, pays the one the lock is for (in this wallet or
/// not), and resumes bound and unbound top-up locks alike.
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
            &mut WaitEvidence::discard(),
        )
    })
}

/// [`platform_wallet_topup_identity_with_existing_asset_lock_signer`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_topup_identity_with_existing_asset_lock_signer_with_wait_result(
    wallet_handle: Handle,
    out_point: *const OutPointFFI,
    identity_id: *const [u8; 32],
    core_signer_handle: *mut MnemonicResolverHandle,
    consume_invitation_voucher: bool,
    out_new_balance: *mut u64,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    with_wait_result(wait_result_json_out, |evidence| {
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
                evidence,
            )
        })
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
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_point);
    check_ptr!(identity_id);
    check_ptr!(core_signer_handle);
    check_ptr!(out_new_balance);
    // FFI-safe sentinel before any fallible work.
    *out_new_balance = 0;
    // `block_on_worker` cannot block a runtime thread (a host calling from a
    // wallet callback): refused before anything is resumed.
    if let Err(result) = ensure_not_on_runtime("resumed identity top-up") {
        return result;
    }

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
    let new_balance = keep(evidence, unwrap_result_or_return!(result));
    *out_new_balance = new_balance;
    PlatformWalletFFIResult::ok()
}

/// Resume an interrupted identity top-up to the identity its lock pays — the
/// caller names no identity, so a recovery cannot pay someone else's top-up
/// into one of the host's identities, and needs no classification of its
/// own: this resumes every identity top-up lock. Wraps
/// `IdentityWallet::resume_identity_top_up_to_recorded_recipient`:
///
/// - a bound top-up lock pays the wallet's identity at the lock's
///   registration index;
/// - an unbound top-up lock pays the identity its row recorded.
///
/// An identity the wallet holds is topped up as a managed identity (its
/// local balance updated), any other as an external one.
///
/// On success `out_identity_id` receives the identity paid and
/// `out_new_balance` its proved new balance. Errors: `ErrorAssetLockNotTracked`
/// (23), `ErrorAssetLockAlreadyConsumed` (24), `ErrorIdentityNotFound` (7)
/// for a bound lock whose identity the wallet has not loaded yet (resume
/// once identities are synced), `ErrorAssetLockRecipientUnknown` (89) for an
/// unbound lock recording no identity (assign one first with
/// [`platform_wallet_assign_identity_top_up_recipient`]), and the funding
/// mismatch error for a lock that is not an identity top-up.
///
/// # Safety
/// - `out_point` must be a valid, non-null `*const OutPointFFI`.
/// - `core_signer_handle` must be a valid, non-destroyed
///   `*mut MnemonicResolverHandle`; the caller retains ownership.
/// - `out_identity_id` must point to 32 writable bytes and
///   `out_new_balance` must be a valid `*mut u64`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_resume_identity_top_up_to_recorded_recipient_signer(
    wallet_handle: Handle,
    out_point: *const OutPointFFI,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_identity_id: *mut [u8; 32],
    out_new_balance: *mut u64,
) -> PlatformWalletFFIResult {
    // A panic must not reach this `extern "C"` frame. The resume may have
    // broadcast the lock or submitted the top-up before it, so the ambiguous
    // broadcast-unconfirmed contract applies.
    catch_top_up_panic("identity top-up resume", || {
        resume_identity_top_up_to_recorded_recipient_signer_inner(
            wallet_handle,
            out_point,
            core_signer_handle,
            out_identity_id,
            out_new_balance,
            &mut WaitEvidence::discard(),
        )
    })
}

/// [`platform_wallet_resume_identity_top_up_to_recorded_recipient_signer`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_resume_identity_top_up_to_recorded_recipient_signer_with_wait_result(
    wallet_handle: Handle,
    out_point: *const OutPointFFI,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_identity_id: *mut [u8; 32],
    out_new_balance: *mut u64,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    with_wait_result(wait_result_json_out, |evidence| {
        // A panic must not reach this `extern "C"` frame. The resume may have
        // broadcast the lock or submitted the top-up before it, so the ambiguous
        // broadcast-unconfirmed contract applies.
        catch_top_up_panic("identity top-up resume", || {
            resume_identity_top_up_to_recorded_recipient_signer_inner(
                wallet_handle,
                out_point,
                core_signer_handle,
                out_identity_id,
                out_new_balance,
                evidence,
            )
        })
    })
}

/// Body of
/// [`platform_wallet_resume_identity_top_up_to_recorded_recipient_signer`], as
/// an ordinary Rust function so a panic unwinds into [`catch_top_up_panic`]
/// instead of across the C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
unsafe fn resume_identity_top_up_to_recorded_recipient_signer_inner(
    wallet_handle: Handle,
    out_point: *const OutPointFFI,
    core_signer_handle: *mut MnemonicResolverHandle,
    out_identity_id: *mut [u8; 32],
    out_new_balance: *mut u64,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_point);
    check_ptr!(core_signer_handle);
    check_ptr!(out_identity_id);
    check_ptr!(out_new_balance);
    // Copied before the outputs are cleared: a caller may reuse an output
    // buffer for the outpoint it passes.
    let out_point = dashcore::OutPoint::from(&*out_point);
    *out_identity_id = [0; 32];
    *out_new_balance = 0;
    // `block_on_worker` cannot block a runtime thread (a host calling from a
    // wallet callback): refused before anything is resumed.
    if let Err(result) = ensure_not_on_runtime("identity top-up resume") {
        return result;
    }
    let core_signer_addr = core_signer_handle as usize;

    // Read what the call needs out of the registry, then release it before
    // the resume awaits the network and the host's signer and persister.
    let (identity_wallet, wallet_id, network) = unwrap_option_or_return!(PLATFORM_WALLET_STORAGE
        .with_item(wallet_handle, |wallet| {
            (
                wallet.identity().clone(),
                wallet.wallet_id(),
                wallet.sdk().network,
            )
        }));
    let result = block_on_worker(async move {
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
            .resume_identity_top_up_to_recorded_recipient(out_point, &asset_lock_signer, None)
            .await
    });
    let (identity_id, new_balance) = keep(evidence, unwrap_result_or_return!(result));
    *out_identity_id = identity_id.to_buffer();
    *out_new_balance = new_balance;
    PlatformWalletFFIResult::ok()
}

/// Assign the identity an unassigned unbound identity top-up lock pays, as
/// the user chose it. A lock is unassigned when it records no identity: it
/// was rebuilt from the chain, for example after a restore from the seed, and
/// its credit output names none, so no resume pays it. The tracked-lock
/// lists flag such a lock `identity_recipient_unassigned` only at a live
/// status; an unbound lock at status 5 (`RecoveredFromChain`) with no
/// recorded identity is not flagged, because the chain may well have used
/// it, but it is just as assignable (with the acknowledgement below). A host
/// offering assignment for a lock the user picked tests for a missing
/// recorded identity, not the flag. Afterwards resume it with
/// [`platform_wallet_resume_identity_top_up_to_recorded_recipient_signer`],
/// which pays this identity, whether or not this wallet holds it, and
/// refuses any other.
///
/// The identity is looked up on Platform first, because an assignment is
/// permanent: an identity Platform does not know is `ErrorIdentityNotFound`
/// (7) and nothing is assigned; a failed lookup is
/// `ErrorIdentityLookupFailed` (80).
///
/// A lock that records no recipient was not built with one (it was rebuilt
/// from the chain or recovered from a host's record), so it may already have
/// been used on Platform, which the wallet cannot tell. It is assigned only
/// when `acknowledge_unknown_consumption` is `true`, after the user has been
/// told so; with `false` it is `ErrorAssetLockConsumptionUnknown` (90).
/// Assigning a lock the identity it already records needs no
/// acknowledgement. Platform
/// uses an outpoint once: if it already used this one, the resume is refused
/// there and reports `ErrorAssetLockAlreadyConsumed` (24), and nothing is paid
/// twice.
///
/// The persister records the recipient alone, in a round of its own, and
/// only once that commits can a resume pay it. On success the identity is
/// assigned. A refused backend write (a persistence error) stored nothing of
/// this call, but the backend may already record another recipient (it
/// refuses to overwrite one). Other errors do not establish that the lock is
/// unassigned either (the round may have committed before the lock was found
/// swept, consumed or recording another identity). After any error, read the
/// tracked outpoint before offering another recipient.
///
/// Errors: `ErrorAssetLockNotTracked` (23) for an unknown outpoint or one the
/// wallet stopped tracking meanwhile, `ErrorAssetLockAlreadyConsumed` (24) for
/// a consumed lock, `ErrorAssetLockConsumptionUnknown` (90) as above,
/// `ErrorAssetLockRecipientMismatch` (61) when the lock already records a
/// different identity (assigning the recorded one again is a no-op), and a
/// persistence error when the host's persister does not keep identity
/// recipients (`ASSET_LOCK_IDENTITY_RECIPIENTS` with `ATOMIC_CHANGESETS` and
/// `ASSET_LOCK_FUNDING_INDICES`) or refuses the assignment (it stores no row
/// at the outpoint, or the row records another identity). A lock that is not
/// an unbound identity top-up is refused. A wallet removed or re-created
/// under its id during the lookup is `NotFound`, with nothing assigned.
///
/// # Safety
/// - `out_point` must be a valid, non-null `*const OutPointFFI`.
/// - `identity_id` must point to 32 readable bytes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_assign_identity_top_up_recipient(
    wallet_handle: Handle,
    out_point: *const OutPointFFI,
    identity_id: *const [u8; 32],
    acknowledge_unknown_consumption: bool,
) -> PlatformWalletFFIResult {
    // `block_on_worker` cannot block a runtime thread (a host calling from a
    // wallet callback): refused before anything is assigned.
    if let Err(result) = ensure_not_on_runtime("identity top-up recipient assignment") {
        return result;
    }
    // A panic must not reach this `extern "C"` frame. An assignment pays
    // nothing, so a plain wallet-operation error is enough.
    catch_assignment_panic("identity top-up recipient assignment", || {
        assign_identity_top_up_recipient_inner(
            wallet_handle,
            out_point,
            identity_id,
            acknowledge_unknown_consumption,
        )
    })
}

/// [`catch_panic_to_code`] for [`platform_wallet_assign_identity_top_up_recipient`]:
/// an assignment sends nothing, so a panic is an `ErrorWalletOperation`.
fn catch_assignment_panic(
    operation: &str,
    body: impl FnOnce() -> PlatformWalletFFIResult,
) -> PlatformWalletFFIResult {
    catch_panic_to_code(
        operation,
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        // An assignment sends nothing: no payment class.
        None,
        "Nothing was paid. The assignment may or may not have been stored; assigning the same \
         identity again is safe.",
        body,
    )
}

/// Body of [`platform_wallet_assign_identity_top_up_recipient`], as an
/// ordinary Rust function so a panic unwinds into [`catch_assignment_panic`]
/// instead of across the C ABI.
///
/// # Safety
/// Identical contract to the export that calls it.
unsafe fn assign_identity_top_up_recipient_inner(
    wallet_handle: Handle,
    out_point: *const OutPointFFI,
    identity_id: *const [u8; 32],
    acknowledge_unknown_consumption: bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_point);
    check_ptr!(identity_id);
    let out_point = dashcore::OutPoint::from(&*out_point);
    let identity_id = Identifier::from(*identity_id);
    // Clone the identity wallet out of the registry, so the registry is not
    // held while the assignment looks the identity up on Platform, awaits the
    // wallet and calls the host's persister.
    let identity_wallet = unwrap_option_or_return!(
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone())
    );
    let result = block_on_worker(async move {
        identity_wallet
            .assign_identity_top_up_recipient(
                &out_point,
                &identity_id,
                acknowledge_unknown_consumption,
            )
            .await
    });
    unwrap_result_or_return!(result);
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
    fn should_refuse_a_recorded_recipient_resume_with_a_null_pointer_or_an_unknown_wallet() {
        let op = zero_out_point();
        let mut identity = [9u8; 32];
        let mut balance = 9u64;
        let call = |op: *const OutPointFFI,
                    signer: *mut MnemonicResolverHandle,
                    identity: *mut [u8; 32],
                    balance: *mut u64| unsafe {
            platform_wallet_resume_identity_top_up_to_recorded_recipient_signer(
                u64::MAX,
                op,
                signer,
                identity,
                balance,
            )
        };
        for code in [
            call(
                std::ptr::null(),
                dangling_core_signer(),
                &mut identity,
                &mut balance,
            )
            .code,
            call(&op, std::ptr::null_mut(), &mut identity, &mut balance).code,
            call(
                &op,
                dangling_core_signer(),
                std::ptr::null_mut(),
                &mut balance,
            )
            .code,
            call(
                &op,
                dangling_core_signer(),
                &mut identity,
                std::ptr::null_mut(),
            )
            .code,
        ] {
            assert_eq!(code, PlatformWalletFFIResultCode::ErrorNullPointer);
        }
        assert_eq!(
            call(&op, dangling_core_signer(), &mut identity, &mut balance).code,
            PlatformWalletFFIResultCode::NotFound
        );
        assert_eq!((identity, balance), ([0; 32], 0));
    }

    /// A panic inside the assignment export must not unwind into the
    /// `extern "C"` frame; an assignment pays nothing, so it is a plain
    /// wallet-operation error.
    #[test]
    fn should_map_an_assignment_panic_to_a_wallet_operation_error() {
        let mut result = catch_assignment_panic("identity top-up recipient assignment", || {
            panic!("tokio worker panicked");
        });

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        let message = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        assert!(
            message.contains("assignment panicked") && message.contains("Nothing was paid"),
            "{message}"
        );
        unsafe { platform_wallet_ffi_result_free(&mut result) };
    }

    /// Called from a callback this library invokes, the caller is inside the
    /// runtime the new top-up exports block on. They refuse instead of
    /// panicking there (the iOS profiles abort on a panic), with their outputs
    /// left zeroed.
    #[test]
    fn should_refuse_a_top_up_call_made_from_inside_the_runtime() {
        let op = zero_out_point();
        let id = [7u8; 32];
        let (assigned, resumed, resumed_outputs, topped_up, topped_up_outputs) =
            crate::runtime::runtime().block_on(async {
                let assigned =
                    unsafe { platform_wallet_assign_identity_top_up_recipient(0, &op, &id, false) };
                let mut identity = [9u8; 32];
                let mut balance = 9u64;
                let resumed = unsafe {
                    platform_wallet_resume_identity_top_up_to_recorded_recipient_signer(
                        0,
                        &op,
                        dangling_core_signer(),
                        &mut identity,
                        &mut balance,
                    )
                };
                let mut new_balance = 9u64;
                let mut built = OutPointFFI {
                    txid: [9u8; 32],
                    vout: 9,
                };
                let topped_up = unsafe {
                    crate::identity_top_up::platform_wallet_top_up_external_identity_with_funding_signer(
                        0,
                        &id,
                        100_000,
                        u64::MAX,
                        0,
                        dangling_core_signer(),
                        &mut new_balance,
                        &mut built,
                        None,
                        std::ptr::null_mut(),
                    )
                };
                (
                    assigned,
                    resumed,
                    (identity, balance),
                    topped_up,
                    (new_balance, built.txid, built.vout),
                )
            });
        assert_eq!(resumed_outputs, ([0; 32], 0));
        assert_eq!(topped_up_outputs, (0, [0; 32], 0));
        for mut result in [assigned, resumed, topped_up] {
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorWalletOperation
            );
            let message = unsafe { std::ffi::CStr::from_ptr(result.message) }
                .to_string_lossy()
                .into_owned();
            assert!(message.contains("outside any Tokio runtime"), "{message}");
            unsafe { platform_wallet_ffi_result_free(&mut result) };
        }
    }

    /// The two registrations and the resumed top-up refuse there too, before they read the keys
    /// or look the wallet up, and leave the registrations' outputs unwritten.
    #[test]
    fn should_refuse_a_registration_call_made_from_inside_the_runtime() {
        let op = zero_out_point();
        let id = [7u8; 32];
        let keys = std::ptr::NonNull::<IdentityPubkeyFFI>::dangling().as_ptr();
        let signer = std::ptr::NonNull::<SignerHandle>::dangling().as_ptr();
        let mut identity_id = [9u8; 32];
        let mut identity_handle: Handle = 9;
        let mut new_balance = 9u64;
        let refused = crate::runtime::runtime().block_on(async {
            unsafe {
                [
                    platform_wallet_register_identity_with_funding_signer(
                        0,
                        100_000,
                        0,
                        0,
                        keys,
                        1,
                        signer,
                        dangling_core_signer(),
                        &mut identity_id,
                        &mut identity_handle,
                    ),
                    platform_wallet_resume_identity_with_existing_asset_lock_signer(
                        0,
                        &op,
                        0,
                        keys,
                        1,
                        signer,
                        dangling_core_signer(),
                        false,
                        &mut identity_id,
                        &mut identity_handle,
                    ),
                    platform_wallet_topup_identity_with_existing_asset_lock_signer(
                        0,
                        &op,
                        &id,
                        dangling_core_signer(),
                        false,
                        &mut new_balance,
                    ),
                ]
            }
        });
        assert_eq!((identity_id, identity_handle), ([9; 32], 9));
        assert_eq!(new_balance, 0);
        for mut result in refused {
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorWalletOperation
            );
            let message = unsafe { std::ffi::CStr::from_ptr(result.message) }
                .to_string_lossy()
                .into_owned();
            assert!(message.contains("outside any Tokio runtime"), "{message}");
            unsafe { platform_wallet_ffi_result_free(&mut result) };
        }
    }

    #[test]
    fn should_refuse_an_assignment_with_a_null_pointer_or_an_unknown_wallet() {
        let op = zero_out_point();
        let id = [7u8; 32];
        let null_out_point = unsafe {
            platform_wallet_assign_identity_top_up_recipient(0, std::ptr::null(), &id, false)
        };
        assert_eq!(
            null_out_point.code,
            PlatformWalletFFIResultCode::ErrorNullPointer
        );
        let null_identity = unsafe {
            platform_wallet_assign_identity_top_up_recipient(0, &op, std::ptr::null(), false)
        };
        assert_eq!(
            null_identity.code,
            PlatformWalletFFIResultCode::ErrorNullPointer
        );
        let unknown_wallet =
            unsafe { platform_wallet_assign_identity_top_up_recipient(u64::MAX, &op, &id, false) };
        assert_eq!(unknown_wallet.code, PlatformWalletFFIResultCode::NotFound);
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
mod tests {
    use std::ffi::{c_char, c_void};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use dpp::identity::{KeyType, Purpose, SecurityLevel};
    use platform_wallet::{AssetLockFundingType, AssetLockStatus, TrackedAssetLock};

    use super::*;
    use crate::runtime::runtime;
    use crate::test_fixtures::{refusing_signer, stored_wallet};

    const SLOT: u32 = 3;

    fn out_point() -> dashcore::OutPoint {
        dashcore::OutPoint::new(dashcore::Txid::from_byte_array([7; 32]), 0)
    }

    /// Track an unfinished registration lock for [`SLOT`] in the wallet at `handle`.
    fn track_lock(handle: Handle) {
        let wallet = PLATFORM_WALLET_STORAGE
            .with_item(handle, |wallet| wallet.clone())
            .expect("the wallet");
        let row = TrackedAssetLock {
            operation_id: None,
            out_point: out_point(),
            transaction: dashcore::Transaction {
                version: 3,
                lock_time: 0,
                input: Vec::new(),
                output: Vec::new(),
                special_transaction_payload: None,
            },
            account_index: 0,
            funding_type: AssetLockFundingType::IdentityRegistration,
            identity_index: SLOT,
            amount: 1_000_000,
            status: AssetLockStatus::ChainLocked,
            proof: None,
            shielded_recipient: None,
            identity_recipient: None,
            minimum_recipient_credits: None,
            platform_address_recipients: None,
        };
        runtime().block_on(async {
            let mut wallets = wallet.wallet_manager().write().await;
            wallets
                .get_wallet_info_mut(&wallet.wallet_id())
                .expect("the wallet's info")
                .tracked_asset_locks
                .insert(row.out_point, row);
        });
    }

    static ASKED: AtomicUsize = AtomicUsize::new(0);
    static ASKED_WITH_THE_REGISTRY_HELD: AtomicUsize = AtomicUsize::new(0);

    /// A resolver without a phrase that looks whether the wallet registry is held while it is
    /// asked, which is in the middle of a registration.
    unsafe extern "C" fn look_at_the_registry(
        _: *const c_void,
        _: *const u8,
        _: *mut c_char,
        _: usize,
        _: *mut usize,
    ) -> i32 {
        ASKED.fetch_add(1, Ordering::SeqCst);
        if PLATFORM_WALLET_STORAGE.write_refused_for(Duration::from_secs(5)) {
            ASKED_WITH_THE_REGISTRY_HELD.fetch_add(1, Ordering::SeqCst);
        }
        rs_sdk_ffi::mnemonic_resolver_result::NOT_FOUND
    }

    unsafe extern "C" fn nothing_to_free(_: *mut c_void) {}

    /// A registration can wait minutes for its lock's proof. A call that destroys a wallet handle
    /// meanwhile, and every call after it, must not wait for that.
    #[test]
    fn should_let_other_calls_change_the_wallet_registry_while_a_registration_runs() {
        let (_manager, handle) = stored_wallet(None);
        track_lock(handle);
        let public_key = [2u8; 33];
        let key = IdentityPubkeyFFI {
            key_id: 0,
            key_type: KeyType::ECDSA_SECP256K1 as u8,
            purpose: Purpose::AUTHENTICATION as u8,
            security_level: SecurityLevel::MASTER as u8,
            pubkey_bytes: public_key.as_ptr(),
            pubkey_len: public_key.len(),
            read_only: false,
            contract_bounds_kind: 0,
            contract_bounds_id: std::ptr::null(),
            contract_bounds_document_type: std::ptr::null(),
            has_total_budget: false,
            total_budget: 0,
            has_expires_at: false,
            expires_at: 0,
        };
        let lock = OutPointFFI {
            txid: out_point().txid.to_byte_array(),
            vout: out_point().vout,
        };
        let signer = refusing_signer();
        let mut identity_id = [0; 32];
        let mut identity = NULL_HANDLE;

        let result = unsafe {
            let resolver = rs_sdk_ffi::dash_sdk_mnemonic_resolver_create(
                std::ptr::null_mut(),
                look_at_the_registry,
                nothing_to_free,
            );
            let result = platform_wallet_resume_identity_with_existing_asset_lock_signer(
                handle,
                &lock,
                SLOT,
                &key,
                1,
                signer,
                resolver,
                false,
                &mut identity_id,
                &mut identity,
            );
            rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver);
            rs_sdk_ffi::dash_sdk_signer_destroy(signer);
            result
        };

        assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(identity, NULL_HANDLE);
        assert!(ASKED.load(Ordering::SeqCst) > 0);
        assert_eq!(ASKED_WITH_THE_REGISTRY_HELD.load(Ordering::SeqCst), 0);
        PLATFORM_WALLET_STORAGE.remove(handle);
    }
}
