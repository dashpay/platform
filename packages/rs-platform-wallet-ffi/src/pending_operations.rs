//! FFI bindings for the pending operations of a wallet: the operations that
//! were sent with an outcome the wallet does not know yet, and the ones it
//! closed lately.
//!
//! Everything a host shows or decides from is decided in `platform-wallet`
//! and copied here: whether an operation still holds what it reserved,
//! whether the wallet stopped sending it again, whether the user may give up
//! on it.

use std::ptr;

use platform_wallet::{
    PendingOperationInfo, PendingOperationKind, PendingOperationStatus, PendingOperationStoreStatus,
};

use crate::check_ptr;
use crate::dpns_marketplace::publish_array;
use crate::error::{catch_panic_to_code, PlatformWalletFFIResult, PlatformWalletFFIResultCode};
use crate::handle::{Handle, PLATFORM_WALLET_MANAGER_STORAGE};
use crate::runtime::{big_stack_spawn_failed, run_on_big_stack_thread, runtime};
use crate::{unwrap_option_or_return, unwrap_result_or_return};

/// What a host should know after a write the wallet keeps as a pending operation panicked (a
/// credit transfer to an identity or to Platform addresses, a credit withdrawal): where the
/// record is and that the wallet goes on looking.
pub(crate) const PENDING_OPERATION_PANIC_GUIDANCE: &str = "The write may have been signed and \
     broadcast and may still execute: do NOT send it again. If it was sent, the wallet holds a \
     record of it among its pending operations and looks for its outcome itself; until then a \
     second write of its kind for this identity is refused. Read the pending operations for \
     the record and its outcome: a record that is only dispatched does not show whether it \
     was sent.";

/// What kind of operation a pending operation is.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PendingOperationKindFFI {
    /// A kind this build does not know, or one this enum has no value for
    /// yet; `PendingOperationFFI::kind_tag` is the tag it is stored under.
    #[default]
    Unknown = 0,
    /// A top-up of the identity `PendingOperationFFI::identity_id` from
    /// Platform addresses.
    IdentityTopUpFromAddresses = 1,
    /// A withdrawal of the credits of the identity
    /// `PendingOperationFFI::identity_id` to a Core address.
    IdentityCreditWithdrawal = 2,
    /// A top-up of the identity `PendingOperationFFI::identity_id` paid by an
    /// asset lock, which the row does not name.
    IdentityTopUpFromAssetLock = 4,
    /// A transfer of the credits of the identity
    /// `PendingOperationFFI::identity_id` to the identity
    /// `PendingOperationFFI::counterparty_id`.
    IdentityCreditTransfer = 16,
    /// A transfer of the credits of the identity
    /// `PendingOperationFFI::identity_id` to Platform addresses, which the
    /// row does not name.
    IdentityCreditTransferToAddresses = 17,
    /// A transfer from Platform addresses of the wallet to other Platform
    /// addresses. The row does not carry which ones: `identity_id` is zeros.
    AddressFundsTransfer = 19,
    /// A withdrawal from Platform addresses of the wallet to Core. The row
    /// carries neither them nor the Core address: `identity_id` is zeros.
    AddressCreditWithdrawal = 20,
    /// A shield from Platform addresses of the wallet into the shielded pool,
    /// for this wallet or for someone else. The row carries neither them nor
    /// whom it pays: `identity_id` is zeros.
    ShieldFromAddresses = 21,
    /// A shield of the credits of the identity
    /// `PendingOperationFFI::identity_id` into the shielded pool, for this
    /// wallet or for someone else, which the row does not tell.
    ShieldFromIdentity = 23,
}

/// Where a pending operation stands.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PendingOperationStatusFFI {
    /// Recorded, and nothing was sent: it is being signed now.
    #[default]
    Recorded = 0,
    /// Sent, or possibly sent, and its outcome is not known yet. With a
    /// `height` other than 0, one of its attempts failed and was paid for,
    /// and another may still execute.
    Dispatched = 1,
    /// It executed, by `height`.
    Landed = 2,
    /// It failed in a block, by `height`, with an error it paid for. With an
    /// `error_code` other than 0 the block at `height` holds it with that
    /// error. With 0 the state of its asset lock proves the failure, and
    /// `height` can be that of a later block.
    FailedPaid = 3,
    /// It did not execute and never will.
    CannotLand = 4,
    /// The wallet could not tell whether it executed, and stopped asking. Its
    /// inputs were used up by `height`, so it can no longer execute, except for
    /// an [`PendingOperationKindFFI::IdentityTopUpFromAssetLock`]: that is
    /// closed so too when nothing showed by `height` whether its lock was used.
    /// The lock is then still listed among the unfinished ones.
    Unattributed = 5,
    /// The user gave up on it. It may have executed, or may still execute.
    Abandoned = 6,
    /// This build cannot read where it stands.
    Unreadable = 7,
}

/// One pending operation of a wallet. Plain data: nothing in it is owned, so
/// a row can be copied and the array is released as a whole.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PendingOperationFFI {
    /// Its id, which `ErrorPendingOperationInProgress` and
    /// `ErrorEarlierOperationExecuted` name as 32 lowercase hex digits.
    pub id: [u8; 16],
    /// The wallet it belongs to.
    pub wallet_id: [u8; 32],
    pub kind: PendingOperationKindFFI,
    /// The stored tag of an [`PendingOperationKindFFI::Unknown`] kind, 0
    /// otherwise.
    pub kind_tag: u16,
    /// The identity of an
    /// [`PendingOperationKindFFI::IdentityTopUpFromAddresses`], an
    /// [`PendingOperationKindFFI::IdentityTopUpFromAssetLock`], an
    /// [`PendingOperationKindFFI::IdentityCreditWithdrawal`], an
    /// [`PendingOperationKindFFI::IdentityCreditTransfer`] or an
    /// [`PendingOperationKindFFI::IdentityCreditTransferToAddresses`] (the
    /// sender of either) or a
    /// [`PendingOperationKindFFI::ShieldFromIdentity`], zeros otherwise.
    pub identity_id: [u8; 32],
    /// The identity that receives an
    /// [`PendingOperationKindFFI::IdentityCreditTransfer`], zeros otherwise,
    /// also for an
    /// [`PendingOperationKindFFI::IdentityCreditTransferToAddresses`].
    pub counterparty_id: [u8; 32],
    pub status: PendingOperationStatusFFI,
    /// The height of `Landed`, `FailedPaid` and `Unattributed`. Of a
    /// `Dispatched` operation one of whose attempts failed and was paid for,
    /// the height that attempt is known to have failed by. 0 otherwise.
    pub height: u64,
    /// The error code of `FailedPaid`, or of the failed attempt of a
    /// `Dispatched` operation. 0 otherwise, and for a failure that the state
    /// of the asset lock proves: its code is not known. Of a `Dispatched`
    /// operation a non-zero `height` then shows that an attempt failed.
    pub error_code: u32,
    /// Whether it still holds what it reserved: while it does, the same
    /// operation and any spend from its inputs are refused.
    pub is_open: bool,
    /// Whether its outcome is written to the wallet's state.
    pub outcome_applied: bool,
    /// Whether the wallet stopped sending it again. It still looks for its
    /// outcome, and the operation still holds what it reserved.
    pub is_stalled: bool,
    /// Whether `platform_wallet_manager_abandon_pending_operation` takes it.
    pub can_abandon: bool,
    /// When it was recorded, in seconds since the Unix epoch.
    pub created_at: u64,
    /// Whether it was ever handed to the network.
    pub has_last_attempt_at: bool,
    /// When it was last handed to the network; valid with
    /// `has_last_attempt_at`.
    pub last_attempt_at: u64,
    /// Whether it is closed.
    pub has_closed_at: bool,
    /// When it was closed; valid with `has_closed_at`.
    pub closed_at: u64,
    /// How many times it was sent again after the first send.
    pub rebroadcasts: u32,
}

impl From<&PendingOperationInfo> for PendingOperationFFI {
    fn from(info: &PendingOperationInfo) -> Self {
        let (kind, kind_tag, identity_id) = match info.kind {
            PendingOperationKind::IdentityTopUpFromAddresses { identity_id } => (
                PendingOperationKindFFI::IdentityTopUpFromAddresses,
                0,
                identity_id.to_buffer(),
            ),
            PendingOperationKind::IdentityCreditWithdrawal { identity_id } => (
                PendingOperationKindFFI::IdentityCreditWithdrawal,
                0,
                identity_id.to_buffer(),
            ),
            PendingOperationKind::IdentityTopUpFromAssetLock { identity_id } => (
                PendingOperationKindFFI::IdentityTopUpFromAssetLock,
                0,
                identity_id.to_buffer(),
            ),
            PendingOperationKind::IdentityCreditTransfer { identity_id, .. } => (
                PendingOperationKindFFI::IdentityCreditTransfer,
                0,
                identity_id.to_buffer(),
            ),
            PendingOperationKind::IdentityCreditTransferToAddresses { identity_id } => (
                PendingOperationKindFFI::IdentityCreditTransferToAddresses,
                0,
                identity_id.to_buffer(),
            ),
            PendingOperationKind::AddressFundsTransfer { .. } => {
                (PendingOperationKindFFI::AddressFundsTransfer, 0, [0; 32])
            }
            PendingOperationKind::AddressCreditWithdrawal { .. } => {
                (PendingOperationKindFFI::AddressCreditWithdrawal, 0, [0; 32])
            }
            PendingOperationKind::ShieldFromAddresses { .. } => {
                (PendingOperationKindFFI::ShieldFromAddresses, 0, [0; 32])
            }
            PendingOperationKind::ShieldFromIdentity { identity_id } => (
                PendingOperationKindFFI::ShieldFromIdentity,
                0,
                identity_id.to_buffer(),
            ),
            // A registration paid by an asset lock has no value of its own here yet.
            kind @ (PendingOperationKind::IdentityCreateFromAssetLock { .. }
            | PendingOperationKind::Unknown { .. }) => {
                (PendingOperationKindFFI::Unknown, kind.stored_tag(), [0; 32])
            }
        };
        let counterparty_id = match info.kind {
            PendingOperationKind::IdentityCreditTransfer { recipient_id, .. } => {
                recipient_id.to_buffer()
            }
            // A new kind that has a counterparty needs an arm of its own above.
            _ => [0; 32],
        };
        let (status, height, error_code) = match info.status {
            PendingOperationStatus::Recorded => (PendingOperationStatusFFI::Recorded, 0, 0),
            PendingOperationStatus::Dispatched => {
                let (height, code) = info
                    .failed_attempt
                    .map_or((0, 0), |failed| (failed.height, failed.code));
                (PendingOperationStatusFFI::Dispatched, height, code)
            }
            PendingOperationStatus::Landed { height } => {
                (PendingOperationStatusFFI::Landed, height, 0)
            }
            PendingOperationStatus::FailedPaid { height, code } => {
                (PendingOperationStatusFFI::FailedPaid, height, code)
            }
            PendingOperationStatus::CannotLand => (PendingOperationStatusFFI::CannotLand, 0, 0),
            PendingOperationStatus::Unattributed { height } => {
                (PendingOperationStatusFFI::Unattributed, height, 0)
            }
            PendingOperationStatus::Abandoned => (PendingOperationStatusFFI::Abandoned, 0, 0),
            PendingOperationStatus::Unreadable => (PendingOperationStatusFFI::Unreadable, 0, 0),
        };
        Self {
            id: info.id,
            wallet_id: info.wallet_id,
            kind,
            kind_tag,
            identity_id,
            counterparty_id,
            status,
            height,
            error_code,
            is_open: info.is_open,
            outcome_applied: info.outcome_applied,
            is_stalled: info.is_stalled,
            can_abandon: info.can_abandon,
            created_at: info.created_at,
            has_last_attempt_at: info.last_attempt_at.is_some(),
            last_attempt_at: info.last_attempt_at.unwrap_or(0),
            has_closed_at: info.closed_at.is_some(),
            closed_at: info.closed_at.unwrap_or(0),
            rebroadcasts: info.rebroadcasts,
        }
    }
}

/// Where a manager keeps its pending operations.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingOperationStoreStatusFFI {
    /// In memory, because the manager was created without a store: a
    /// restart forgets them.
    InMemory = 0,
    /// In a file Rust owns. No constructor of this library builds such a
    /// manager.
    File = 1,
    /// In the host's storage, through the callbacks the manager was created
    /// with. A callback that fails refuses what needed it with
    /// `ErrorPendingOperationStore`: a new request is not sent, and for an
    /// operation sent earlier it decides nothing.
    Host = 2,
}

/// Every pending operation of the wallet the store holds, oldest first: the
/// open ones, and the closed ones the store still keeps.
///
/// On success `*out_rows` / `*out_count` hold the rows (null and 0 when
/// there are none); release them with
/// [`platform_wallet_pending_operations_free`]. Both slots are reset before
/// anything is checked, so an error leaves nothing to free. Fails with
/// `ErrorPendingOperationStore` when the store cannot be read.
///
/// # Safety
/// - `wallet_id`, when not null, must point to 32 readable bytes.
/// - `out_rows` and `out_count`, when not null, must be valid and writable.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_pending_operations(
    manager_handle: Handle,
    wallet_id: *const u8,
    out_rows: *mut *mut PendingOperationFFI,
    out_count: *mut usize,
) -> PlatformWalletFFIResult {
    unsafe {
        if !out_rows.is_null() {
            *out_rows = ptr::null_mut();
        }
        if !out_count.is_null() {
            *out_count = 0;
        }
    }
    catch_panic_to_code(
        "platform_wallet_manager_pending_operations",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        "Nothing was changed; read the pending operations again.",
        || {
            check_ptr!(wallet_id);
            check_ptr!(out_rows);
            check_ptr!(out_count);
            let wallet_id: [u8; 32] = unsafe { ptr::read_unaligned(wallet_id.cast()) };
            let listed = unwrap_option_or_return!(PLATFORM_WALLET_MANAGER_STORAGE
                .with_item(manager_handle, |manager| manager
                    .pending_operations(&wallet_id)));
            let listed = unwrap_result_or_return!(listed);
            let rows: Vec<PendingOperationFFI> =
                listed.iter().map(PendingOperationFFI::from).collect();
            unsafe { publish_array(rows, out_rows, out_count) };
            PlatformWalletFFIResult::ok()
        },
    )
}

/// Release an array [`platform_wallet_manager_pending_operations`] returned.
/// No-op on null or `count == 0`.
///
/// # Safety
/// `rows` must be null or an array that function returned with exactly
/// `count` elements, not previously freed.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_pending_operations_free(
    rows: *mut PendingOperationFFI,
    count: usize,
) {
    if rows.is_null() || count == 0 {
        return;
    }
    drop(unsafe { Box::from_raw(ptr::slice_from_raw_parts_mut(rows, count)) });
}

/// Give up on a pending operation of the wallet whose outcome is not known:
/// it is closed without an outcome, the wallet stops sending and resolving
/// it, and what it reserved is free again.
///
/// **This is not a cancel.** The operation may already have executed, and it
/// may still execute later; a send of its bytes that had already started
/// when it was given up on may still go out. Giving up does not make asking for the same
/// thing again safe: a new spend from the same Platform addresses competes
/// with the old one only while the old one has not executed, and one from
/// other inputs never does, so both can execute. The user checks the
/// balance before sending again. A host says so to the user first and passes `acknowledge_possible_execution` only once the
/// user accepted it; without it the call changes nothing.
///
/// Taken only for an operation whose `can_abandon` is set, and only once the
/// wallet wrote what giving up leaves in its state (the activity row of a
/// shield then reads as unknown). Every refusal leaves the operation as it
/// was and returns `ErrorPendingOperationNotAbandoned`. The call waits a
/// second at most for a busy wallet; a write to the host's storage or to the
/// store of the operations, once started, is not cut off.
///
/// # Safety
/// - `wallet_id`, when not null, must point to 32 readable bytes.
/// - `operation_id`, when not null, must point to 16 readable bytes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_abandon_pending_operation(
    manager_handle: Handle,
    wallet_id: *const u8,
    operation_id: *const u8,
    acknowledge_possible_execution: bool,
) -> PlatformWalletFFIResult {
    catch_panic_to_code(
        "platform_wallet_manager_abandon_pending_operation",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        "Read the pending operations again to see where this one stands.",
        || {
            check_ptr!(wallet_id);
            check_ptr!(operation_id);
            let wallet_id: [u8; 32] = unsafe { ptr::read_unaligned(wallet_id.cast()) };
            let operation_id: [u8; 16] = unsafe { ptr::read_unaligned(operation_id.cast()) };
            // Polled on the big-stack thread: a host calls this on any thread
            // it has, and the future borrows the manager.
            let spawned = run_on_big_stack_thread(|| {
                PLATFORM_WALLET_MANAGER_STORAGE.with_item(manager_handle, |manager| {
                    runtime().block_on(manager.abandon_pending_operation(
                        &wallet_id,
                        operation_id,
                        acknowledge_possible_execution,
                    ))
                })
            });
            let abandoned = match spawned {
                Ok(abandoned) => unwrap_option_or_return!(abandoned),
                Err(error) => return big_stack_spawn_failed("giving up on an operation", error),
            };
            unwrap_result_or_return!(abandoned);
            PlatformWalletFFIResult::ok()
        },
    )
}

/// Where the manager keeps its pending operations.
///
/// # Safety
/// `out_status` must be valid and writable.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_pending_operation_store_status(
    manager_handle: Handle,
    out_status: *mut PendingOperationStoreStatusFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_status);
    let status = unwrap_option_or_return!(PLATFORM_WALLET_MANAGER_STORAGE
        .with_item(manager_handle, |manager| manager
            .pending_operation_store_status()));
    unsafe {
        *out_status = store_status(status);
    }
    PlatformWalletFFIResult::ok()
}

fn store_status(status: PendingOperationStoreStatus) -> PendingOperationStoreStatusFFI {
    match status {
        PendingOperationStoreStatus::InMemory => PendingOperationStoreStatusFFI::InMemory,
        PendingOperationStoreStatus::File => PendingOperationStoreStatusFFI::File,
        PendingOperationStoreStatus::Host => PendingOperationStoreStatusFFI::Host,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::prelude::Identifier;
    use platform_wallet::FailedAttempt;

    fn info(kind: PendingOperationKind, status: PendingOperationStatus) -> PendingOperationInfo {
        PendingOperationInfo {
            id: [7; 16],
            wallet_id: [9; 32],
            kind,
            status,
            failed_attempt: None,
            is_open: true,
            outcome_applied: false,
            is_stalled: true,
            can_abandon: true,
            created_at: 100,
            last_attempt_at: Some(160),
            closed_at: None,
            rebroadcasts: 3,
        }
    }

    #[test]
    fn should_copy_every_field_of_a_dispatched_top_up() {
        let row = PendingOperationFFI::from(&info(
            PendingOperationKind::IdentityTopUpFromAddresses {
                identity_id: Identifier::from([5; 32]),
            },
            PendingOperationStatus::Dispatched,
        ));

        assert_eq!(
            row,
            PendingOperationFFI {
                id: [7; 16],
                wallet_id: [9; 32],
                kind: PendingOperationKindFFI::IdentityTopUpFromAddresses,
                kind_tag: 0,
                identity_id: [5; 32],
                counterparty_id: [0; 32],
                status: PendingOperationStatusFFI::Dispatched,
                height: 0,
                error_code: 0,
                is_open: true,
                outcome_applied: false,
                is_stalled: true,
                can_abandon: true,
                created_at: 100,
                has_last_attempt_at: true,
                last_attempt_at: 160,
                has_closed_at: false,
                closed_at: 0,
                rebroadcasts: 3,
            }
        );
    }

    #[test]
    fn should_carry_the_identity_of_a_withdrawal() {
        let withdrawal = PendingOperationKind::IdentityCreditWithdrawal {
            identity_id: Identifier::from([8; 32]),
        };

        let row = PendingOperationFFI::from(&info(withdrawal, PendingOperationStatus::Dispatched));

        assert_eq!(row.kind, PendingOperationKindFFI::IdentityCreditWithdrawal);
        assert_eq!(row.kind_tag, 0);
        assert_eq!(row.identity_id, [8; 32]);
        assert_eq!(row.counterparty_id, [0; 32]);
    }

    #[test]
    fn should_carry_the_identity_a_top_up_from_an_asset_lock_pays() {
        let top_up = PendingOperationKind::IdentityTopUpFromAssetLock {
            identity_id: Identifier::from([8; 32]),
        };

        let row = PendingOperationFFI::from(&info(top_up, PendingOperationStatus::Dispatched));

        assert_eq!(
            row.kind,
            PendingOperationKindFFI::IdentityTopUpFromAssetLock
        );
        // The stored tag and the C value are the same number.
        assert_eq!(row.kind as u16, 4);
        assert_eq!(top_up.stored_tag(), 4);
        assert_eq!(row.kind_tag, 0);
        assert_eq!(row.identity_id, [8; 32]);
        assert_eq!(row.counterparty_id, [0; 32]);
    }

    #[test]
    fn should_carry_the_sender_and_the_recipient_of_a_credit_transfer() {
        let transfer = PendingOperationKind::IdentityCreditTransfer {
            identity_id: Identifier::from([8; 32]),
            recipient_id: Identifier::from([9; 32]),
        };

        let row = PendingOperationFFI::from(&info(transfer, PendingOperationStatus::Dispatched));

        // The stored tag and the C value are the same number.
        assert_eq!(row.kind as u16, transfer.stored_tag());
        assert_eq!(row.kind_tag, 0);
        assert_eq!(row.identity_id, [8; 32]);
        assert_eq!(row.counterparty_id, [9; 32]);
    }

    #[test]
    fn should_name_a_spend_from_addresses_and_no_identity() {
        for (spend, named) in [
            (
                PendingOperationKind::AddressFundsTransfer { account_index: 3 },
                PendingOperationKindFFI::AddressFundsTransfer,
            ),
            (
                PendingOperationKind::AddressCreditWithdrawal { account_index: 3 },
                PendingOperationKindFFI::AddressCreditWithdrawal,
            ),
            (
                PendingOperationKind::ShieldFromAddresses { account_index: 3 },
                PendingOperationKindFFI::ShieldFromAddresses,
            ),
        ] {
            let row = PendingOperationFFI::from(&info(spend, PendingOperationStatus::Dispatched));

            assert_eq!(row.kind, named);
            // The stored tag and the C value are the same number.
            assert_eq!(row.kind as u16, spend.stored_tag());
            assert_eq!(row.kind_tag, 0);
            assert_eq!(row.identity_id, [0; 32]);
            assert_eq!(row.counterparty_id, [0; 32]);
        }
    }

    #[test]
    fn should_carry_the_height_and_code_of_each_known_outcome() {
        let top_up = PendingOperationKind::IdentityTopUpFromAddresses {
            identity_id: Identifier::from([5; 32]),
        };
        let seen = |status| {
            let row = PendingOperationFFI::from(&info(top_up, status));
            (row.status, row.height, row.error_code)
        };

        assert_eq!(
            seen(PendingOperationStatus::Recorded),
            (PendingOperationStatusFFI::Recorded, 0, 0)
        );
        assert_eq!(
            seen(PendingOperationStatus::Landed { height: 77 }),
            (PendingOperationStatusFFI::Landed, 77, 0)
        );
        assert_eq!(
            seen(PendingOperationStatus::FailedPaid {
                height: 78,
                code: 10_500
            }),
            (PendingOperationStatusFFI::FailedPaid, 78, 10_500)
        );
        assert_eq!(
            seen(PendingOperationStatus::CannotLand),
            (PendingOperationStatusFFI::CannotLand, 0, 0)
        );
        assert_eq!(
            seen(PendingOperationStatus::Unattributed { height: 79 }),
            (PendingOperationStatusFFI::Unattributed, 79, 0)
        );
        assert_eq!(
            seen(PendingOperationStatus::Abandoned),
            (PendingOperationStatusFFI::Abandoned, 0, 0)
        );
        assert_eq!(
            seen(PendingOperationStatus::Unreadable),
            (PendingOperationStatusFFI::Unreadable, 0, 0)
        );
    }

    #[test]
    fn should_carry_the_failed_attempt_of_an_operation_that_is_still_dispatched() {
        let mut operation = info(
            PendingOperationKind::IdentityTopUpFromAddresses {
                identity_id: Identifier::from([5; 32]),
            },
            PendingOperationStatus::Dispatched,
        );
        operation.failed_attempt = Some(FailedAttempt {
            height: 30,
            code: 1_005,
        });

        let row = PendingOperationFFI::from(&operation);

        assert_eq!(row.status, PendingOperationStatusFFI::Dispatched);
        assert_eq!((row.height, row.error_code), (30, 1_005));
    }

    #[test]
    fn should_carry_the_sender_of_a_credit_transfer_to_addresses() {
        let transfer = PendingOperationKind::IdentityCreditTransferToAddresses {
            identity_id: Identifier::from([8; 32]),
        };

        let row = PendingOperationFFI::from(&info(transfer, PendingOperationStatus::Dispatched));

        assert_eq!(
            row.kind,
            PendingOperationKindFFI::IdentityCreditTransferToAddresses
        );
        // The stored tag and the C value are the same number.
        assert_eq!(row.kind as u16, transfer.stored_tag());
        assert_eq!(row.kind_tag, 0);
        assert_eq!(row.identity_id, [8; 32]);
        assert_eq!(row.counterparty_id, [0; 32]);
    }

    #[test]
    fn should_carry_the_tag_of_a_kind_this_build_does_not_know() {
        let mut unknown = info(
            PendingOperationKind::Unknown { tag: 900 },
            PendingOperationStatus::Unreadable,
        );
        unknown.last_attempt_at = None;
        unknown.closed_at = Some(500);

        let row = PendingOperationFFI::from(&unknown);

        assert_eq!(row.kind, PendingOperationKindFFI::Unknown);
        assert_eq!(row.kind_tag, 900);
        assert_eq!(row.identity_id, [0; 32]);
        assert!(!row.has_last_attempt_at);
        assert!(row.has_closed_at);
        assert_eq!(row.closed_at, 500);
    }

    #[test]
    fn should_carry_a_registration_paid_by_an_asset_lock_as_unknown_with_its_tag() {
        let registration = PendingOperationKind::IdentityCreateFromAssetLock {
            identity_id: Identifier::from([8; 32]),
        };

        let row =
            PendingOperationFFI::from(&info(registration, PendingOperationStatus::Dispatched));

        assert_eq!(row.kind, PendingOperationKindFFI::Unknown);
        assert_eq!(row.kind_tag, 3);
        assert_eq!(row.identity_id, [0; 32]);
        assert!(row.can_abandon);
    }

    #[test]
    fn should_carry_the_identity_of_a_shield() {
        let shield = PendingOperationKind::ShieldFromIdentity {
            identity_id: Identifier::from([8; 32]),
        };

        let row = PendingOperationFFI::from(&info(shield, PendingOperationStatus::Dispatched));

        assert_eq!(row.kind, PendingOperationKindFFI::ShieldFromIdentity);
        assert_eq!(row.kind as u32, 23);
        assert_eq!(row.kind_tag, 0);
        assert_eq!(row.identity_id, [8; 32]);
        assert_eq!(row.counterparty_id, [0; 32]);
    }

    #[test]
    fn should_report_each_place_a_store_keeps_its_records() {
        assert_eq!(
            store_status(PendingOperationStoreStatus::InMemory),
            PendingOperationStoreStatusFFI::InMemory
        );
        assert_eq!(
            store_status(PendingOperationStoreStatus::File),
            PendingOperationStoreStatusFFI::File
        );
        assert_eq!(
            store_status(PendingOperationStoreStatus::Host),
            PendingOperationStoreStatusFFI::Host
        );
    }

    #[test]
    fn should_reset_the_out_slots_and_refuse_null_pointers() {
        let mut rows: *mut PendingOperationFFI = ptr::dangling_mut();
        let mut count: usize = 4;

        let mut result = unsafe {
            platform_wallet_manager_pending_operations(0, ptr::null(), &mut rows, &mut count)
        };

        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        assert!(rows.is_null());
        assert_eq!(count, 0);
        unsafe { crate::error::platform_wallet_ffi_result_free(&mut result) };

        let mut result = unsafe {
            platform_wallet_manager_abandon_pending_operation(
                0,
                [1u8; 32].as_ptr(),
                ptr::null(),
                true,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        unsafe { crate::error::platform_wallet_ffi_result_free(&mut result) };
    }

    #[test]
    fn should_report_an_unknown_manager_handle() {
        let mut rows: *mut PendingOperationFFI = ptr::null_mut();
        let mut count: usize = 0;
        let wallet = [1u8; 32];

        let mut result = unsafe {
            platform_wallet_manager_pending_operations(
                u64::MAX,
                wallet.as_ptr(),
                &mut rows,
                &mut count,
            )
        };

        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
        unsafe { crate::error::platform_wallet_ffi_result_free(&mut result) };
        unsafe { platform_wallet_pending_operations_free(rows, count) };
    }
}
