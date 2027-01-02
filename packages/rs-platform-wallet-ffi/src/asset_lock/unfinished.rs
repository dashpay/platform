//! FFI bindings for the identity asset locks a wallet has not finished.
//!
//! Which locks are listed and what takes each of them further is decided in `platform-wallet` and
//! copied here.

use std::ptr;
use std::sync::Arc;

use platform_wallet::{UnfinishedLock, UnfinishedLockAction, UnfinishedLocksRefresh};

use super::manager::{funding_type_code, status_code};
use crate::core_wallet_types::OutPointFFI;
use crate::dpns_marketplace::publish_array;
use crate::error::{catch_panic_to_code, PlatformWalletFFIResult, PlatformWalletFFIResultCode};
use crate::handle::{Handle, PLATFORM_WALLET_STORAGE};
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::{check_ptr, unwrap_option_or_return, unwrap_result_or_return};

/// What takes an unfinished asset lock further.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnfinishedAssetLockActionFFI {
    /// Resume the registration at `identity_index` with
    /// `platform_wallet_resume_identity_with_existing_asset_lock_signer`. When
    /// the lock already registered its identity, held by the wallet or not, the
    /// resume returns that one and sends nothing. For a lock rebuilt from the
    /// chain, whose slot is not known, `identity_index` is the lowest slot the
    /// wallet has free, the same for several such locks: read the list again
    /// after each resume.
    RegisterIdentity = 0,
    /// Nothing: another identity is at `identity_index`, the slot the lock
    /// registers. Do not resume it: Platform would refuse the registration and
    /// charge the lock for it.
    RegistrationSlotTaken = 1,
    /// Resume the top-up, which pays `identity_id`, with
    /// `platform_wallet_resume_identity_top_up_to_recorded_recipient_signer`.
    TopUpIdentity = 2,
    /// Load the identity at `identity_index` first: the lock tops it up, and
    /// the wallet does not hold it.
    LoadIdentity = 3,
    /// Assign the identity the top-up pays first, with
    /// `platform_wallet_assign_identity_top_up_recipient`: the lock records
    /// none.
    AssignRecipient = 4,
}

/// One unfinished asset lock of a wallet. Plain data: nothing in it is owned,
/// so a row can be copied and the array is released as a whole.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct UnfinishedAssetLockFFI {
    pub out_point: OutPointFFI,
    /// 0=IdentityRegistration, 1=IdentityTopUp, 2=IdentityTopUpNotBound, as in
    /// `TrackedAssetLockFFI::funding_type`.
    pub funding_type: u32,
    /// 0=Built, 1=Broadcast, 2=InstantSendLocked, 3=ChainLocked,
    /// 5=RecoveredFromChain, as in `TrackedAssetLockFFI::status`. With 5
    /// Platform may have used the lock, and no read has proved yet whether it
    /// did.
    pub status: u32,
    /// Amount in duffs.
    pub amount: u64,
    pub action: UnfinishedAssetLockActionFFI,
    /// The slot of `RegisterIdentity`, `RegistrationSlotTaken` and
    /// `LoadIdentity`, 0 otherwise.
    pub identity_index: u32,
    /// The identity of `TopUpIdentity`, zeros otherwise.
    pub identity_id: [u8; 32],
    /// Whether the user agreed to pay with a new lock although this one is
    /// unfinished ([`platform_wallet_acknowledge_unfinished_asset_lock`]). It
    /// can still be resumed. Not kept over a restart.
    pub acknowledged: bool,
}

impl From<&UnfinishedLock> for UnfinishedAssetLockFFI {
    fn from(lock: &UnfinishedLock) -> Self {
        let (action, identity_index, identity_id) = match lock.action {
            UnfinishedLockAction::RegisterIdentity { identity_index } => (
                UnfinishedAssetLockActionFFI::RegisterIdentity,
                identity_index,
                [0; 32],
            ),
            UnfinishedLockAction::RegistrationSlotTaken { identity_index } => (
                UnfinishedAssetLockActionFFI::RegistrationSlotTaken,
                identity_index,
                [0; 32],
            ),
            UnfinishedLockAction::TopUpIdentity { identity_id } => (
                UnfinishedAssetLockActionFFI::TopUpIdentity,
                0,
                identity_id.to_buffer(),
            ),
            UnfinishedLockAction::LoadIdentity { identity_index } => (
                UnfinishedAssetLockActionFFI::LoadIdentity,
                identity_index,
                [0; 32],
            ),
            UnfinishedLockAction::AssignRecipient => {
                (UnfinishedAssetLockActionFFI::AssignRecipient, 0, [0; 32])
            }
        };
        Self {
            out_point: OutPointFFI::from(&lock.out_point),
            funding_type: funding_type_code(lock.funding_type),
            status: status_code(&lock.status),
            amount: lock.amount_duffs,
            action,
            identity_index,
            identity_id,
            acknowledged: lock.acknowledged,
        }
    }
}

/// What a refresh of the unfinished asset locks got no answer about. Both are
/// 0 when Platform answered for every lock.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UnfinishedAssetLocksRefreshFFI {
    /// Locks whose read failed, for a reason that can pass, such as no
    /// connection.
    pub read_failed: usize,
    /// Locks whose state the network does not serve yet: its protocol version
    /// is below 16.
    pub not_served: usize,
}

impl From<UnfinishedLocksRefresh> for UnfinishedAssetLocksRefreshFFI {
    fn from(refresh: UnfinishedLocksRefresh) -> Self {
        Self {
            read_failed: refresh.read_failed,
            not_served: refresh.not_served,
        }
    }
}

/// The asset locks of the wallet for an identity's registration or top-up that
/// nothing says Platform used up, in the order of their outpoints, each with
/// what takes it further. Reads only what the wallet holds; call
/// [`platform_wallet_refresh_unfinished_asset_locks`] first to leave out the
/// ones Platform has used. A lock that a running registration or top-up is
/// paying with is listed too.
///
/// On success `*out_locks` / `*out_count` hold the rows (null and 0 when there
/// are none); release them with
/// [`platform_wallet_unfinished_asset_locks_free`]. Both slots are reset before
/// anything else is checked, so an error leaves nothing to free.
///
/// # Safety
/// `out_locks` and `out_count`, when not null, must be valid and writable.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_unfinished_asset_locks(
    wallet_handle: Handle,
    out_locks: *mut *mut UnfinishedAssetLockFFI,
    out_count: *mut usize,
) -> PlatformWalletFFIResult {
    unsafe {
        if !out_locks.is_null() {
            *out_locks = ptr::null_mut();
        }
        if !out_count.is_null() {
            *out_count = 0;
        }
    }
    catch_panic_to_code(
        "platform_wallet_unfinished_asset_locks",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        "Nothing was changed; read the unfinished asset locks again.",
        || {
            check_ptr!(out_locks);
            check_ptr!(out_count);
            unwrap_result_or_return!(ensure_not_on_runtime("the unfinished asset locks read"));
            let identity = unwrap_option_or_return!(PLATFORM_WALLET_STORAGE
                .with_item(wallet_handle, |wallet| wallet.identity().clone()));
            let locks = unwrap_result_or_return!(block_on_worker(async move {
                identity.unfinished_locks().await
            }));
            let rows: Vec<UnfinishedAssetLockFFI> =
                locks.iter().map(UnfinishedAssetLockFFI::from).collect();
            unsafe { publish_array(rows, out_locks, out_count) };
            PlatformWalletFFIResult::ok()
        },
    )
}

/// Release an array [`platform_wallet_unfinished_asset_locks`] returned. No-op
/// on null or `count == 0`.
///
/// # Safety
/// `locks` must be null or an array that function returned with exactly
/// `count` elements, not previously freed.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_unfinished_asset_locks_free(
    locks: *mut UnfinishedAssetLockFFI,
    count: usize,
) {
    if locks.is_null() || count == 0 {
        return;
    }
    drop(unsafe { Box::from_raw(ptr::slice_from_raw_parts_mut(locks, count)) });
}

/// Ask Platform about every unfinished asset lock of the wallet and store what
/// it proves: a used one leaves the list, and one of status 5
/// (RecoveredFromChain) that still holds value becomes 3 (ChainLocked). The
/// changed rows also reach the host's persister. Sends no transition and needs
/// no signer, so a used registration lock whose identity the wallet does not
/// hold, or could not store, stays in the list: its resume takes the identity
/// in.
///
/// Success with a count in `*out_refresh` means that Platform gave no answer
/// for that many locks; they stay as they were.
///
/// Blocks on the network, and with a Platform that does not answer for as long
/// as the SDK's timeouts. Call it off the main thread.
///
/// # Safety
/// `out_refresh`, when not null, must be valid and writable.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_refresh_unfinished_asset_locks(
    wallet_handle: Handle,
    out_refresh: *mut UnfinishedAssetLocksRefreshFFI,
) -> PlatformWalletFFIResult {
    catch_panic_to_code(
        "platform_wallet_refresh_unfinished_asset_locks",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        "Nothing was sent; read the unfinished asset locks again.",
        || {
            check_ptr!(out_refresh);
            unsafe { *out_refresh = UnfinishedAssetLocksRefreshFFI::default() };
            unwrap_result_or_return!(ensure_not_on_runtime("the unfinished asset locks refresh"));
            // Cloned out, so that no other call waits for this handle's guard during the reads.
            let identity = unwrap_option_or_return!(PLATFORM_WALLET_STORAGE
                .with_item(wallet_handle, |wallet| wallet.identity().clone()));
            let refresh = unwrap_result_or_return!(block_on_worker(async move {
                identity.refresh_unfinished_locks().await
            }));
            unsafe { *out_refresh = refresh.into() };
            PlatformWalletFFIResult::ok()
        },
    )
}

/// Record that the user agreed to pay with a new lock although the one at
/// `out_point` is unfinished: a new payment is then no longer refused for this
/// lock (`ErrorUnfinishedAssetLocks`, 132). When the lock executes after all,
/// both pay, so call this only after a warning that names it. The lock can
/// still be resumed. One of an identity stays in the list, with
/// `acknowledged` set; one that pays someone else's Platform address was never
/// in it.
///
/// Holds for this lock only, until the wallet is loaded again; nothing is
/// stored or sent.
///
/// Errors, with nothing recorded. The first two need opposite answers from
/// the host:
/// - `ErrorAssetLockNotTracked` (23): pass over this lock and go on. The
///   wallet does not track it, or no refusal (132) has named it since it was
///   built or the wallet was loaded: the warning was about an earlier lock at
///   this outpoint. The new payment is refused again when this one stands
///   against it.
/// - `ErrorAssetLockAlreadyConsumed` (24): stop, do not pay. The lock was used
///   meanwhile, so its payment may have gone through, and the wallet no longer
///   refuses a new one beside it. Tell the user, and pay only when they
///   confirm again. The lock keeps returning 24, so pass over it then.
/// - `ErrorInvalidParameter` (2): no new payment is refused for this lock. It
///   is an invitation, a wallet drain, or pays an address it does not record.
///
/// # Safety
/// `out_point`, when not null, must be valid and readable.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_acknowledge_unfinished_asset_lock(
    wallet_handle: Handle,
    out_point: *const OutPointFFI,
) -> PlatformWalletFFIResult {
    catch_panic_to_code(
        "platform_wallet_acknowledge_unfinished_asset_lock",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        "Nothing was sent; read the unfinished asset locks again.",
        || {
            check_ptr!(out_point);
            let out_point = dashcore::OutPoint::from(unsafe { &*out_point });
            unwrap_result_or_return!(ensure_not_on_runtime(
                "the acknowledgement of an unfinished asset lock"
            ));
            let identity = unwrap_option_or_return!(PLATFORM_WALLET_STORAGE
                .with_item(wallet_handle, |wallet| wallet.identity().clone()));
            unwrap_result_or_return!(block_on_worker(async move {
                identity.acknowledge_unfinished_lock(&out_point).await
            }));
            PlatformWalletFFIResult::ok()
        },
    )
}

/// Give up the registration lock at `out_point`, which the wallet does not
/// send because it is too small (`AssetLockStuckReasonFFI::BelowMinimum`). It
/// is not tracked any more, which is stored before this returns, and holds its
/// coins no longer. One that is locked for another reason as well stays locked.
///
/// Call this only after the user confirmed it for this lock: nothing proves
/// that it was never sent. If it was, the network refuses a payment made with
/// the same coins, and the wallet tracks the lock again once it sees it.
///
/// Errors. The wallet still tracks the lock, if it did, and keeps its coins:
/// - `ErrorAssetLockNotTracked` (23): the wallet does not track the lock.
/// - `ErrorInvalidParameter` (2): the wallet does not leave it unsent. It may
///   still pay, or has paid. Read the list and the reason again.
/// - The store's error when it did not take the removal. After
///   `ErrorPersisterStoreTransient` (51) call this again: a store that could not
///   settle its commit may show the lock gone after a restart all the same.
///
/// # Safety
/// `out_point`, when not null, must be valid and readable.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_give_up_unsent_asset_lock(
    wallet_handle: Handle,
    out_point: *const OutPointFFI,
) -> PlatformWalletFFIResult {
    catch_panic_to_code(
        "platform_wallet_give_up_unsent_asset_lock",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        "Nothing was sent; read the unfinished asset locks again.",
        || {
            check_ptr!(out_point);
            let out_point = dashcore::OutPoint::from(unsafe { &*out_point });
            unwrap_result_or_return!(ensure_not_on_runtime("giving up an unsent asset lock"));
            let asset_locks = unwrap_option_or_return!(PLATFORM_WALLET_STORAGE
                .with_item(wallet_handle, |wallet| Arc::clone(wallet.asset_locks())));
            unwrap_result_or_return!(block_on_worker(async move {
                asset_locks.give_up_unsent_lock(&out_point).await
            }));
            PlatformWalletFFIResult::ok()
        },
    )
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::runtime::runtime;
    use dash_sdk::platform::Identifier;
    use platform_wallet::test_support::{
        refuse_registration_beside_unfinished_locks, test_platform_wallet_manager,
    };
    use platform_wallet::{AssetLockFundingType, AssetLockStatus, TrackedAssetLock};

    pub(in crate::asset_lock) fn out_point() -> dashcore::OutPoint {
        dashcore::OutPoint {
            txid: dashcore::Txid::from_byte_array([0x71; 32]),
            vout: 1,
        }
    }

    /// The handle of a wallet that tracks one registration lock at
    /// [`out_point`] for slot 3, on an SDK that answers no read.
    pub(in crate::asset_lock) fn wallet_with_a_lock() -> (Handle, impl Sized) {
        runtime().block_on(async {
            let (manager, wallet_id) = test_platform_wallet_manager().await;
            let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
            wallet
                .wallet_manager()
                .write()
                .await
                .get_wallet_info_mut(&wallet_id)
                .expect("wallet info")
                .tracked_asset_locks
                .insert(
                    out_point(),
                    TrackedAssetLock {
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
                        identity_index: 3,
                        amount: 1_000_000,
                        status: AssetLockStatus::Broadcast,
                        proof: None,
                        shielded_recipient: None,
                        identity_recipient: None,
                        minimum_recipient_credits: None,
                        platform_address_recipients: None,
                    },
                );
            (PLATFORM_WALLET_STORAGE.insert(wallet), manager)
        })
    }

    #[test]
    fn should_hand_c_each_action_with_its_slot_or_identity_and_nothing_else() {
        let identity = [0x42; 32];
        for (action, expected) in [
            (
                UnfinishedLockAction::RegisterIdentity { identity_index: 3 },
                (UnfinishedAssetLockActionFFI::RegisterIdentity, 3, [0; 32]),
            ),
            (
                UnfinishedLockAction::RegistrationSlotTaken { identity_index: 4 },
                (
                    UnfinishedAssetLockActionFFI::RegistrationSlotTaken,
                    4,
                    [0; 32],
                ),
            ),
            (
                UnfinishedLockAction::TopUpIdentity {
                    identity_id: Identifier::from(identity),
                },
                (UnfinishedAssetLockActionFFI::TopUpIdentity, 0, identity),
            ),
            (
                UnfinishedLockAction::LoadIdentity { identity_index: 5 },
                (UnfinishedAssetLockActionFFI::LoadIdentity, 5, [0; 32]),
            ),
            (
                UnfinishedLockAction::AssignRecipient,
                (UnfinishedAssetLockActionFFI::AssignRecipient, 0, [0; 32]),
            ),
        ] {
            let lock = |acknowledged| UnfinishedLock {
                out_point: out_point(),
                funding_type: AssetLockFundingType::IdentityTopUpNotBound,
                status: AssetLockStatus::RecoveredFromChain,
                amount_duffs: 7,
                action,
                acknowledged,
            };
            let row = UnfinishedAssetLockFFI::from(&lock(false));

            assert_eq!((row.action, row.identity_index, row.identity_id), expected);
            assert_eq!((row.out_point.txid, row.out_point.vout), ([0x71; 32], 1));
            assert_eq!((row.funding_type, row.status, row.amount), (2, 5, 7));
            assert!(!row.acknowledged);
            assert!(UnfinishedAssetLockFFI::from(&lock(true)).acknowledged);
        }
    }

    #[test]
    fn should_list_and_refresh_the_unfinished_locks_of_a_wallet() {
        let (handle, _manager) = wallet_with_a_lock();
        let mut refresh = UnfinishedAssetLocksRefreshFFI::default();
        let mut locks: *mut UnfinishedAssetLockFFI = ptr::null_mut();
        let mut count = 0usize;
        unsafe {
            let result = platform_wallet_refresh_unfinished_asset_locks(handle, &mut refresh);
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            assert_eq!((refresh.read_failed, refresh.not_served), (1, 0));

            let result = platform_wallet_unfinished_asset_locks(handle, &mut locks, &mut count);
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            assert_eq!(count, 1);
            let row = *locks;
            assert_eq!((row.out_point.txid, row.out_point.vout), ([0x71; 32], 1));
            assert_eq!(
                (row.funding_type, row.status, row.amount),
                (0, 1, 1_000_000)
            );
            assert_eq!(
                (row.action, row.identity_index),
                (UnfinishedAssetLockActionFFI::RegisterIdentity, 3)
            );
            platform_wallet_unfinished_asset_locks_free(locks, count);
        }
        PLATFORM_WALLET_STORAGE.remove(handle);
    }

    #[test]
    fn should_acknowledge_only_the_refused_lock_it_is_given_and_keep_it_listed() {
        let (handle, _manager) = wallet_with_a_lock();
        let refused = OutPointFFI::from(&out_point());
        let acknowledged = || unsafe {
            let mut locks: *mut UnfinishedAssetLockFFI = ptr::null_mut();
            let mut count = 0usize;
            let result = platform_wallet_unfinished_asset_locks(handle, &mut locks, &mut count);
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            assert_eq!(count, 1);
            let acknowledged = (*locks).acknowledged;
            platform_wallet_unfinished_asset_locks_free(locks, count);
            acknowledged
        };
        let unknown = OutPointFFI {
            txid: [0x71; 32],
            vout: 2,
        };
        unsafe {
            assert_eq!(
                platform_wallet_acknowledge_unfinished_asset_lock(handle, &unknown).code,
                PlatformWalletFFIResultCode::ErrorAssetLockNotTracked
            );
            assert_eq!(
                platform_wallet_acknowledge_unfinished_asset_lock(handle, &refused).code,
                PlatformWalletFFIResultCode::ErrorAssetLockNotTracked,
                "before a refusal named it"
            );
            assert!(!acknowledged());

            let wallet = PLATFORM_WALLET_STORAGE
                .with_item(handle, |wallet| wallet.clone())
                .unwrap();
            runtime().block_on(refuse_registration_beside_unfinished_locks(&wallet));
            let result = platform_wallet_acknowledge_unfinished_asset_lock(handle, &refused);
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            assert!(acknowledged());

            assert_eq!(
                platform_wallet_acknowledge_unfinished_asset_lock(handle, ptr::null()).code,
                PlatformWalletFFIResultCode::ErrorNullPointer
            );
            assert_eq!(
                platform_wallet_acknowledge_unfinished_asset_lock(Handle::MAX, &unknown).code,
                PlatformWalletFFIResultCode::NotFound
            );
        }
        PLATFORM_WALLET_STORAGE.remove(handle);
    }

    #[test]
    fn should_give_up_no_lock_the_wallet_does_not_leave_unsent() {
        let (handle, _manager) = wallet_with_a_lock();
        let sent = OutPointFFI::from(&out_point());
        let unknown = OutPointFFI {
            vout: sent.vout + 1,
            ..sent
        };
        let give_up = |handle, lock: *const OutPointFFI| unsafe {
            platform_wallet_give_up_unsent_asset_lock(handle, lock).code
        };
        use PlatformWalletFFIResultCode as Code;
        assert_eq!(give_up(handle, &sent), Code::ErrorInvalidParameter);
        assert_eq!(give_up(handle, &unknown), Code::ErrorAssetLockNotTracked);
        assert_eq!(give_up(handle, ptr::null()), Code::ErrorNullPointer);
        assert_eq!(give_up(Handle::MAX, &sent), Code::NotFound);
        PLATFORM_WALLET_STORAGE.remove(handle);
    }

    #[test]
    fn should_refuse_a_null_pointer_or_an_unknown_wallet_and_leave_nothing_to_free() {
        let stale = ptr::NonNull::<UnfinishedAssetLockFFI>::dangling().as_ptr();
        let mut locks = stale;
        let mut count = 9usize;
        let mut refresh = UnfinishedAssetLocksRefreshFFI {
            read_failed: 9,
            not_served: 9,
        };
        unsafe {
            assert_eq!(
                platform_wallet_unfinished_asset_locks(Handle::MAX, ptr::null_mut(), &mut count)
                    .code,
                PlatformWalletFFIResultCode::ErrorNullPointer
            );
            assert_eq!(count, 0);
            assert_eq!(
                platform_wallet_unfinished_asset_locks(Handle::MAX, &mut locks, ptr::null_mut())
                    .code,
                PlatformWalletFFIResultCode::ErrorNullPointer
            );
            assert!(locks.is_null());

            (locks, count) = (stale, 9);
            assert_eq!(
                platform_wallet_unfinished_asset_locks(Handle::MAX, &mut locks, &mut count).code,
                PlatformWalletFFIResultCode::NotFound
            );
            assert!(locks.is_null());
            assert_eq!(count, 0);
            platform_wallet_unfinished_asset_locks_free(locks, count);

            assert_eq!(
                platform_wallet_refresh_unfinished_asset_locks(Handle::MAX, ptr::null_mut()).code,
                PlatformWalletFFIResultCode::ErrorNullPointer
            );
            assert_eq!(
                platform_wallet_refresh_unfinished_asset_locks(Handle::MAX, &mut refresh).code,
                PlatformWalletFFIResultCode::NotFound
            );
            assert_eq!(refresh, UnfinishedAssetLocksRefreshFFI::default());
        }
    }
}
