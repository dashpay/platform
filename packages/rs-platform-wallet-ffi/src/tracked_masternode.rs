//! FFI for tracked (wallet-independent) masternodes: track / untrack /
//! rename, list, refresh, capabilities, and withdraw with a host-supplied
//! key. Thin marshalling over `platform_wallet::masternode::tracked`; the
//! records reuse [`MasternodeEntryV2FFI`] (`source == 1`) so hosts render
//! wallet and tracked masternodes with the same code.

use std::ffi::{c_char, CStr};
use std::ptr;

use platform_wallet::masternode::locator::parse_secret_for_role;
use platform_wallet::masternode::tracked::TrackedMasternodes;
use platform_wallet::masternode::{
    capabilities_for_roles, LocatorSecret, MasternodeKeyRole, MasternodeRecord,
};
use zeroize::Zeroizing;

use crate::core_wallet_types::{masternode_entry_v2_ffi, MasternodeEntryV2FFI};
use crate::error::*;
use crate::handle::*;
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::wait_result::{guarded_write, keep, WritePanic, WRITE_PANIC_GUIDANCE};
use crate::{check_ptr, unwrap_result_or_return};
use rs_sdk_ffi::wait_result::WaitEvidence;

pub(crate) fn invalid_handle() -> PlatformWalletFFIResult {
    PlatformWalletFFIResult::err(
        PlatformWalletFFIResultCode::ErrorInvalidHandle,
        "invalid platform wallet manager handle",
    )
}

pub(crate) unsafe fn optional_string(
    ptr: *const c_char,
) -> Result<Option<String>, PlatformWalletFFIResult> {
    if ptr.is_null() {
        return Ok(None);
    }
    match CStr::from_ptr(ptr).to_str() {
        Ok(text) => Ok(Some(text.to_string())),
        Err(e) => Err(e.into()),
    }
}

unsafe fn write_records(
    records: Vec<MasternodeRecord>,
    network: dashcore::Network,
    out_entries: *mut *const MasternodeEntryV2FFI,
    out_count: *mut usize,
) {
    let entries: Vec<MasternodeEntryV2FFI> = records
        .iter()
        .map(|record| masternode_entry_v2_ffi(record, network))
        .collect();
    let count = entries.len();
    if count == 0 {
        *out_entries = std::ptr::null();
        *out_count = 0;
    } else {
        *out_entries = Box::into_raw(entries.into_boxed_slice()) as *const _;
        *out_count = count;
    }
}

/// Track the masternode `pro_tx_hash` (32 wire bytes) independently of any
/// wallet. `label` is optional (null / blank = none). Seeds the record from
/// the current masternode list when available — local, no network; call
/// [`platform_wallet_manager_refresh_tracked_masternode`] afterwards for the
/// Platform / registration details. Returns the new record as a one-entry
/// array (free with `platform_wallet_manager_free_masternodes_v2`).
///
/// Whether the row survives a restart depends on the configured persister —
/// see `PLATFORM_WALLET_PERSISTENCE_CAPABILITY_TRACKED_MASTERNODES`.
///
/// Errors: `ErrorInvalidParameter` when already tracked.
///
/// # Safety
/// `pro_tx_hash` must point at 32 readable bytes; `label` may be null;
/// `out_entry` / `out_count` must be writable.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_track_masternode(
    manager_handle: Handle,
    pro_tx_hash: *const u8,
    label: *const c_char,
    out_entry: *mut *const MasternodeEntryV2FFI,
    out_count: *mut usize,
) -> PlatformWalletFFIResult {
    check_ptr!(pro_tx_hash);
    check_ptr!(out_entry);
    check_ptr!(out_count);
    *out_entry = std::ptr::null();
    *out_count = 0;

    let target: [u8; 32] = std::ptr::read(pro_tx_hash as *const [u8; 32]);
    let label = match optional_string(label) {
        Ok(label) => label,
        Err(e) => return e,
    };

    unwrap_result_or_return!(ensure_not_on_runtime("track a masternode"));
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(manager_handle, |manager| {
        (manager.tracked_masternodes_service(), manager.sdk().network)
    });
    let Some((service, network)) = option else {
        return invalid_handle();
    };
    let record = unwrap_result_or_return!(service.track_blocking(target, label));
    write_records(vec![record], network, out_entry, out_count);
    PlatformWalletFFIResult::ok()
}

/// Stop tracking `pro_tx_hash`. `out_removed` reports whether a row
/// existed. The host owns any keys it stored for this node (secure
/// storage) and deletes them itself.
///
/// # Safety
/// `pro_tx_hash` must point at 32 readable bytes; `out_removed` must be
/// writable.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_untrack_masternode(
    manager_handle: Handle,
    pro_tx_hash: *const u8,
    out_removed: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(pro_tx_hash);
    check_ptr!(out_removed);
    *out_removed = false;
    let target: [u8; 32] = std::ptr::read(pro_tx_hash as *const [u8; 32]);
    unwrap_result_or_return!(ensure_not_on_runtime("untrack a masternode"));
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(manager_handle, |manager| {
        manager.tracked_masternodes_service()
    });
    let Some(service) = option else {
        return invalid_handle();
    };
    *out_removed = unwrap_result_or_return!(service.untrack_blocking(&target));
    PlatformWalletFFIResult::ok()
}

/// Rename a tracked masternode (`label` null / blank clears it).
///
/// # Safety
/// `pro_tx_hash` must point at 32 readable bytes; `label` may be null.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_set_tracked_masternode_label(
    manager_handle: Handle,
    pro_tx_hash: *const u8,
    label: *const c_char,
) -> PlatformWalletFFIResult {
    check_ptr!(pro_tx_hash);
    let target: [u8; 32] = std::ptr::read(pro_tx_hash as *const [u8; 32]);
    let label = match optional_string(label) {
        Ok(label) => label,
        Err(e) => return e,
    };
    unwrap_result_or_return!(ensure_not_on_runtime("rename a tracked masternode"));
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(manager_handle, |manager| {
        manager.tracked_masternodes_service()
    });
    let Some(service) = option else {
        return invalid_handle();
    };
    unwrap_result_or_return!(service.set_label_blocking(&target, label));
    PlatformWalletFFIResult::ok()
}

/// Every tracked masternode as a [`MasternodeEntryV2FFI`] (`source == 1`,
/// `label` set when named), with its status resolved against the CURRENT
/// masternode list (Active / Inactive / Retired, `Unknown` while the list
/// is unavailable). Sorted by when they were tracked. Free with
/// [`crate::wallet::platform_wallet_manager_free_masternodes_v2`].
///
/// Errors: `ErrorPersisterLoadTransient` / `ErrorPersisterLoadFatal` while the
/// stored set cannot be read. Every call here that needs the set (track,
/// untrack, rename, refresh, withdraw) reads it first when it was not read
/// yet, and answers the same when that fails, with nothing changed.
/// `ErrorWalletOperation` when called inside a Tokio runtime, as from one of
/// the wallet's callbacks; so do track, untrack and rename.
///
/// # Safety
/// `out_entries` / `out_count` must be writable.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_list_tracked_masternodes(
    manager_handle: Handle,
    out_entries: *mut *const MasternodeEntryV2FFI,
    out_count: *mut usize,
) -> PlatformWalletFFIResult {
    check_ptr!(out_entries);
    check_ptr!(out_count);
    *out_entries = std::ptr::null();
    *out_count = 0;
    unwrap_result_or_return!(ensure_not_on_runtime("list tracked masternodes"));
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(manager_handle, |manager| {
        (manager.tracked_masternodes_service(), manager.sdk().network)
    });
    let Some((service, network)) = option else {
        return invalid_handle();
    };
    let records = unwrap_result_or_return!(service.list_blocking());
    write_records(records, network, out_entries, out_count);
    PlatformWalletFFIResult::ok()
}

/// Refresh everything the wallet layer can learn about a tracked
/// masternode: its list entry (local, only while the list follows the
/// chain; otherwise the cached entry stays and the status is Unknown), its
/// Platform owner / operator identities (owner + payout key hashes,
/// claimable balance), and — once — its ProRegTx via DAPI Core
/// (registration height, collateral, original keys). Blocks on the network
/// round-trips. Partial results are kept and
/// persisted even when a step fails (the error is still returned). On
/// success returns the refreshed record as a one-entry array (free with
/// `platform_wallet_manager_free_masternodes_v2`).
///
/// # Safety
/// `pro_tx_hash` must point at 32 readable bytes; `out_entry` / `out_count`
/// must be writable.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_refresh_tracked_masternode(
    manager_handle: Handle,
    pro_tx_hash: *const u8,
    out_entry: *mut *const MasternodeEntryV2FFI,
    out_count: *mut usize,
) -> PlatformWalletFFIResult {
    check_ptr!(pro_tx_hash);
    check_ptr!(out_entry);
    check_ptr!(out_count);
    *out_entry = std::ptr::null();
    *out_count = 0;
    let target: [u8; 32] = std::ptr::read(pro_tx_hash as *const [u8; 32]);

    // The refresh awaits Platform / DAPI, so snapshot the service handle
    // under the guard and run the future on a worker without holding it.
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(manager_handle, |manager| {
        (manager.tracked_masternodes_service(), manager.sdk().network)
    });
    let Some((service, network)) = option else {
        return invalid_handle();
    };
    let record =
        unwrap_result_or_return!(block_on_worker(
            async move { service.refresh(&target).await }
        ));
    write_records(vec![record], network, out_entry, out_count);
    PlatformWalletFFIResult::ok()
}

/// What a host can do with a masternode given the key roles it holds for
/// it, as a mask over `MasternodeKeyRole` (bit = role discriminant).
/// `out_capabilities` bits: 0 withdraw, 1 vote, 2 update service,
/// 3 identifies the platform node. Pure policy — shared with Android so
/// action gating never diverges.
///
/// # Safety
/// `out_capabilities` must be writable.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_masternode_capabilities(
    roles_mask: u8,
    out_capabilities: *mut u8,
) -> PlatformWalletFFIResult {
    check_ptr!(out_capabilities);
    let roles = MasternodeKeyRole::ALL
        .into_iter()
        .filter(|role| roles_mask & (1 << role.as_u8()) != 0);
    let caps = capabilities_for_roles(roles);
    let mut bits = 0u8;
    if caps.can_withdraw {
        bits |= 1;
    }
    if caps.can_vote {
        bits |= 1 << 1;
    }
    if caps.can_update_service {
        bits |= 1 << 2;
    }
    if caps.identifies_platform_node {
        bits |= 1 << 3;
    }
    *out_capabilities = bits;
    PlatformWalletFFIResult::ok()
}

/// Withdraw from a TRACKED masternode's owner identity with a
/// host-supplied key. `role` is 0 (owner key; pays the registered payout
/// address, `destination` must be null) or 4 (payout-address key;
/// `destination` optional, defaults to the payout address itself).
/// `key_text` is the private key as the user holds it — WIF
/// (network-checked) or 64-char hex. The key is used for this call only.
/// Returns the identity's new balance in credits.
///
/// Ambiguous outcomes surface as `ErrorMasternodeWithdrawalUnconfirmed`
/// with the same do-not-retry contract as the wallet-scoped withdraw. A
/// refusal of the arguments (an unknown role or handle, text that is not a
/// key of this network) is `NotSent`, as every refusal before the broadcast.
///
/// # Safety
/// `pro_tx_hash` must point at 32 readable bytes; `key_text` must be a
/// valid NUL-terminated UTF-8 string; `destination` may be null;
/// `out_new_balance` must be writable.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_tracked_masternode_withdraw(
    manager_handle: Handle,
    pro_tx_hash: *const u8,
    amount_credits: u64,
    role: u8,
    key_text: *const c_char,
    destination: *const c_char,
    out_new_balance: *mut u64,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_manager_tracked_masternode_withdraw",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            tracked_masternode_withdraw(
                manager_handle,
                pro_tx_hash,
                amount_credits,
                role,
                key_text,
                destination,
                out_new_balance,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_tracked_masternode_withdraw`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_tracked_masternode_withdraw_with_wait_result(
    manager_handle: Handle,
    pro_tx_hash: *const u8,
    amount_credits: u64,
    role: u8,
    key_text: *const c_char,
    destination: *const c_char,
    out_new_balance: *mut u64,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_manager_tracked_masternode_withdraw",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            tracked_masternode_withdraw(
                manager_handle,
                pro_tx_hash,
                amount_credits,
                role,
                key_text,
                destination,
                out_new_balance,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_tracked_masternode_withdraw`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn tracked_masternode_withdraw(
    manager_handle: Handle,
    pro_tx_hash: *const u8,
    amount_credits: u64,
    role: u8,
    key_text: *const c_char,
    destination: *const c_char,
    out_new_balance: *mut u64,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    if !out_new_balance.is_null() {
        *out_new_balance = 0;
    }
    let arguments = match read_withdrawal_arguments(
        manager_handle,
        pro_tx_hash,
        role,
        key_text,
        destination,
        out_new_balance,
    ) {
        Ok(arguments) => arguments,
        Err(refusal) => return refusal.refused_before_submission(),
    };

    // From here on the outcome and its delivery class are the wallet's.
    let new_balance = unwrap_result_or_return!(block_on_worker(async move {
        arguments
            .service
            .withdraw(
                &arguments.pro_tx_hash,
                amount_credits,
                arguments.role,
                &arguments.secret,
                arguments.destination,
            )
            .await
    }));
    *out_new_balance = keep(evidence, new_balance);
    PlatformWalletFFIResult::ok()
}

/// The arguments of a tracked withdrawal, read and accepted.
struct WithdrawalArguments {
    service: TrackedMasternodes,
    pro_tx_hash: [u8; 32],
    role: MasternodeKeyRole,
    secret: Zeroizing<[u8; 32]>,
    destination: Option<String>,
}

/// Read the arguments of [`platform_wallet_manager_tracked_masternode_withdraw`]. Local: it builds
/// and sends nothing, so every refusal it returns came before the payment.
///
/// # Safety
/// As the export's, with null accepted (and refused) for every pointer.
unsafe fn read_withdrawal_arguments(
    manager_handle: Handle,
    pro_tx_hash: *const u8,
    role: u8,
    key_text: *const c_char,
    destination: *const c_char,
    out_new_balance: *const u64,
) -> Result<WithdrawalArguments, PlatformWalletFFIResult> {
    let refused = |message: String| {
        PlatformWalletFFIResult::err(PlatformWalletFFIResultCode::ErrorInvalidParameter, message)
    };
    for (name, is_null) in [
        ("pro_tx_hash", pro_tx_hash.is_null()),
        ("key_text", key_text.is_null()),
        ("out_new_balance", out_new_balance.is_null()),
    ] {
        if is_null {
            return Err(PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorNullPointer,
                format!("{name} ptr is null"),
            ));
        }
    }
    let role = MasternodeKeyRole::from_u8(role)
        .ok_or_else(|| refused(format!("unknown masternode key role {role}")))?;
    let key_text = CStr::from_ptr(key_text).to_str()?;
    let destination = optional_string(destination)?;
    let (service, network) = PLATFORM_WALLET_MANAGER_STORAGE
        .with_item(manager_handle, |manager| {
            (manager.tracked_masternodes_service(), manager.sdk().network)
        })
        .ok_or_else(invalid_handle)?;
    let secret = match parse_secret_for_role(key_text, role, network) {
        Ok(LocatorSecret::Ecdsa { secret, .. }) => secret,
        Ok(_) => {
            return Err(refused(
                "a withdrawal key is a secp256k1 key (WIF or 64-char hex)".to_string(),
            ))
        }
        Err(e) => return Err(refused(e.to_string())),
    };
    Ok(WithdrawalArguments {
        service,
        pro_tx_hash: std::ptr::read(pro_tx_hash as *const [u8; 32]),
        role,
        secret,
        destination,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fixtures::mock_manager;
    use dashcore::{Network, PrivateKey};
    use std::ffi::CString;
    use std::ptr;

    #[test]
    fn unknown_handles_are_invalid_handles() {
        let hash = [0u8; 32];
        let mut entries: *const MasternodeEntryV2FFI = std::ptr::null();
        let mut count = 5usize;
        let mut r = unsafe {
            platform_wallet_manager_track_masternode(
                0,
                hash.as_ptr(),
                std::ptr::null(),
                &mut entries,
                &mut count,
            )
        };
        assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
        assert!(entries.is_null());
        assert_eq!(count, 0);
        unsafe { platform_wallet_ffi_result_free(&mut r) };

        let mut removed = true;
        let mut r =
            unsafe { platform_wallet_manager_untrack_masternode(0, hash.as_ptr(), &mut removed) };
        assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
        assert!(!removed);
        unsafe { platform_wallet_ffi_result_free(&mut r) };

        let mut r = unsafe {
            platform_wallet_manager_list_tracked_masternodes(0, &mut entries, &mut count)
        };
        assert_eq!(r.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
        unsafe { platform_wallet_ffi_result_free(&mut r) };
    }

    /// A wallet callback runs inside the runtime, where these calls can not wait for a lock.
    #[test]
    fn should_refuse_the_blocking_calls_inside_the_runtime() {
        let manager = PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager());
        let hash = [7u8; 32];
        crate::runtime::runtime().block_on(async {
            let mut entries: *const MasternodeEntryV2FFI = ptr::null();
            let (mut count, mut removed) = (0, false);
            let (hash, null) = (hash.as_ptr(), ptr::null());
            for (call, result) in [
                ("track", unsafe {
                    platform_wallet_manager_track_masternode(
                        manager,
                        hash,
                        null,
                        &mut entries,
                        &mut count,
                    )
                }),
                ("untrack", unsafe {
                    platform_wallet_manager_untrack_masternode(manager, hash, &mut removed)
                }),
                ("rename", unsafe {
                    platform_wallet_manager_set_tracked_masternode_label(manager, hash, null)
                }),
                ("list", unsafe {
                    platform_wallet_manager_list_tracked_masternodes(
                        manager,
                        &mut entries,
                        &mut count,
                    )
                }),
            ] {
                assert_eq!(
                    result.code,
                    PlatformWalletFFIResultCode::ErrorWalletOperation,
                    "{call}"
                );
            }
        });
        drop(PLATFORM_WALLET_MANAGER_STORAGE.remove(manager));
    }

    #[test]
    fn capabilities_mask_round_trips() {
        let mut out = 0xFFu8;
        let mut r = unsafe { platform_wallet_masternode_capabilities(0, &mut out) };
        assert_eq!(r.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(out, 0, "no roles ⇒ no capabilities");
        unsafe { platform_wallet_ffi_result_free(&mut r) };

        // Owner (bit 0) + voting (bit 1) ⇒ withdraw + vote.
        let mut r = unsafe { platform_wallet_masternode_capabilities(0b11, &mut out) };
        assert_eq!(out, 0b11);
        unsafe { platform_wallet_ffi_result_free(&mut r) };

        // Owner payout (bit 4) alone still withdraws.
        let mut r = unsafe { platform_wallet_masternode_capabilities(1 << 4, &mut out) };
        assert_eq!(out, 1);
        unsafe { platform_wallet_ffi_result_free(&mut r) };

        // Operator (bit 2) + platform node (bit 3).
        let mut r = unsafe { platform_wallet_masternode_capabilities(0b1100, &mut out) };
        assert_eq!(out, 0b1100);
        unsafe { platform_wallet_ffi_result_free(&mut r) };
    }

    /// Every check that runs before the wallet is asked to withdraw. A host holds its form for a
    /// failure without a class, so each of these has to say that nothing was sent.
    #[test]
    fn should_report_a_withdrawal_refused_at_the_boundary_as_not_sent() {
        use PlatformWalletFFIResultCode::*;

        let manager = PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager());
        let hash = [7u8; 32];
        let key = CString::new("11".repeat(32)).unwrap();
        let not_a_key = CString::new("xyz").unwrap();
        let mainnet_key = PrivateKey::from_byte_array(&[0x11; 32], Network::Mainnet)
            .unwrap()
            .to_wif();
        let mainnet_key = CString::new(mainnet_key).unwrap();
        let not_utf8 = CString::new([0xFF]).unwrap();
        let owner = MasternodeKeyRole::Owner.as_u8();
        let operator = MasternodeKeyRole::Operator.as_u8();
        let withdraw = |manager, hash: *const u8, role, key: *const c_char, destination| {
            let mut balance = 0;
            unsafe {
                platform_wallet_manager_tracked_masternode_withdraw(
                    manager,
                    hash,
                    1,
                    role,
                    key,
                    destination,
                    &mut balance,
                )
            }
        };
        let (hash, key, null) = (hash.as_ptr(), key.as_ptr(), ptr::null());

        for (case, result, code) in [
            (
                "no hash",
                withdraw(manager, ptr::null(), owner, key, null),
                ErrorNullPointer,
            ),
            (
                "no key",
                withdraw(manager, hash, owner, null, null),
                ErrorNullPointer,
            ),
            (
                "an unknown role",
                withdraw(manager, hash, 42, key, null),
                ErrorInvalidParameter,
            ),
            (
                "a key that is not UTF-8",
                withdraw(manager, hash, owner, not_utf8.as_ptr(), null),
                ErrorUtf8Conversion,
            ),
            (
                "a destination that is not UTF-8",
                withdraw(manager, hash, owner, key, not_utf8.as_ptr()),
                ErrorUtf8Conversion,
            ),
            (
                "an unknown manager",
                withdraw(0, hash, owner, key, null),
                ErrorInvalidHandle,
            ),
            (
                "text that is not a key",
                withdraw(manager, hash, owner, not_a_key.as_ptr(), null),
                ErrorInvalidParameter,
            ),
            (
                "a key of another network",
                withdraw(manager, hash, owner, mainnet_key.as_ptr(), null),
                ErrorInvalidParameter,
            ),
            (
                "a key of another curve",
                withdraw(manager, hash, operator, key, null),
                ErrorInvalidParameter,
            ),
        ] {
            assert_eq!(result.code, code, "{case}");
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::NotSent,
                "{case}"
            );
            assert!(!result.retryable, "{case}");
        }
        drop(PLATFORM_WALLET_MANAGER_STORAGE.remove(manager));
    }
}
