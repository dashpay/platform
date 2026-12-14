//! What a host does with the operation id it stored for a pooled Core to
//! shielded drain ("Max").
//!
//! A host persists the operation id before it calls the drain, so that a
//! restart can ask what became of it
//! ([`PlatformWallet::shielded_wallet_drain_operation_status`](crate::wallet::PlatformWallet::shielded_wallet_drain_operation_status)).
//! The rules for acting on the answer live here, so every host applies the
//! same ones: the host gathers the facts it owns (whether one of its attempts
//! is running, whether it holds a stored id) and does what these return.

use dashcore::Network;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use crate::wallet::asset_lock::tracked::AssetLockStatus;
use crate::wallet::asset_lock::AssetLockOperationState;

use super::wallet_drain::WalletDrainPreviewStatus;

/// What one status read of a stored operation id produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalletDrainStatusRead {
    /// The read succeeded and reported this state.
    Reported(AssetLockOperationState),
    /// The read failed. That is never evidence that nothing was sent.
    Failed,
}

/// What a host does with its stored operation id after a status read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalletDrainMarkerDecision {
    /// The operation needs nothing more: remove the stored id.
    Forget,
    /// The operation may still be unfinished: keep the stored id.
    Keep,
}

/// Whether a host keeps the operation id it stored, given one status read.
///
/// `Completed` is done. `NotSent` from a successful durable read means
/// nothing was dispatched, unless one of the host's attempts for this id ran
/// or started while the read was in progress (`attempt_overlapped_read`): that
/// attempt may have dispatched after the read. `Pending` and a failed read
/// keep the id.
pub fn wallet_drain_marker_decision(
    read: WalletDrainStatusRead,
    attempt_overlapped_read: bool,
) -> WalletDrainMarkerDecision {
    match read {
        WalletDrainStatusRead::Reported(AssetLockOperationState::Completed) => {
            WalletDrainMarkerDecision::Forget
        }
        WalletDrainStatusRead::Reported(AssetLockOperationState::NotSent) => {
            if attempt_overlapped_read {
                WalletDrainMarkerDecision::Keep
            } else {
                WalletDrainMarkerDecision::Forget
            }
        }
        WalletDrainStatusRead::Reported(AssetLockOperationState::Pending)
        | WalletDrainStatusRead::Failed => WalletDrainMarkerDecision::Keep,
    }
}

/// The state a host reports for an operation while one of its own drain
/// calls for the same id may not have reached the wallet yet.
///
/// The wallet answers `NotSent` for an id it has never seen, and a host's
/// call sits between its wrapper and the wallet's operation registry while it
/// waits for a thread. A status read in that window (`host_call_active`)
/// would report "never sent" for a drain that is about to dispatch, so
/// `NotSent` is reported as `Pending` there. Once the wallet has seen the
/// operation its answer stands: `Pending` and `Completed` pass through, and
/// so does every state when no call is active.
pub fn wallet_drain_status_during_host_call(
    reported: AssetLockOperationState,
    host_call_active: bool,
) -> AssetLockOperationState {
    if host_call_active && reported == AssetLockOperationState::NotSent {
        AssetLockOperationState::Pending
    } else {
        reported
    }
}

/// The one thing a host offers for a stored operation id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalletDrainRecoveryAction {
    /// One of the host's attempts for this operation is running.
    InProgress,
    /// Resume the asset lock the last read named, by its exact outpoint.
    Resume,
    /// Read the status again. Sends nothing.
    CheckAgain,
}

/// What a host offers for a stored operation id.
///
/// A running attempt wins. Otherwise only a `Pending` report that named an
/// asset lock allows a spend, and that spend is a resume of that exact
/// outpoint, which can never build a second lock. Every other case (no read
/// yet, a failed read, `Pending` without a lock, `NotSent`, `Completed`) can
/// only read the status again: the drain is never called again for a stored
/// id, because a repeated call could build a lock while the state is `NotSent`.
pub fn wallet_drain_recovery_action(
    attempt_in_flight: bool,
    last_read: Option<WalletDrainStatusRead>,
    read_named_asset_lock: bool,
) -> WalletDrainRecoveryAction {
    if attempt_in_flight {
        return WalletDrainRecoveryAction::InProgress;
    }
    match last_read {
        Some(WalletDrainStatusRead::Reported(AssetLockOperationState::Pending))
            if read_named_asset_lock =>
        {
            WalletDrainRecoveryAction::Resume
        }
        _ => WalletDrainRecoveryAction::CheckAgain,
    }
}

/// Whether a returned drain attempt needs nothing more.
///
/// Only `Completed` does, and it does even when the call also returned an
/// error (a repeated operation id reports "already consumed" beside it).
/// `Pending` and `NotSent` are shown as a failure of that attempt, with the
/// error the call returned.
pub fn wallet_drain_attempt_finished(state: AssetLockOperationState) -> bool {
    state == AssetLockOperationState::Completed
}

/// Whether a host may start a drain after this preview.
///
/// Only `InsufficientFunds` refuses: there is nothing to shield.
/// `InputLimitMayBeExceeded` does not, because the preview counts inputs
/// other operations hold and the execution may still fit.
pub fn wallet_drain_preview_allows_start(status: WalletDrainPreviewStatus) -> bool {
    match status {
        WalletDrainPreviewStatus::Ready | WalletDrainPreviewStatus::InputLimitMayBeExceeded => true,
        WalletDrainPreviewStatus::InsufficientFunds => false,
    }
}

/// Whether a host offers to start a new drain on `network`.
///
/// Not on mainnet until a drain's completion is proof-backed
/// (dashpay/platform#5580): a drain can be recorded as completed from an
/// unauthenticated "already consumed" report. Recovering a drain that already
/// exists is offered on every network.
pub fn wallet_drain_start_offered(network: Network) -> bool {
    network != Network::Mainnet
}

/// Where a tracked asset lock that carries an operation id is listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalletDrainLockListing {
    /// Not decided here: the host's rule for resumable locks applies.
    Unaffected,
    /// The host's stored-operation row owns this lock: list it nowhere else.
    Hidden,
    /// List it with the resumable locks, although it is only `Built`.
    Offered,
}

/// Where a host lists a tracked asset lock, as far as drains are concerned.
///
/// A lock without an operation id is not a drain's. A lock whose operation
/// id the host holds a stored id for is shown by that stored operation alone.
/// A drain's lock with no stored id (a lost marker, another caller) is
/// reachable only by a resume of its exact outpoint, so it is offered even
/// while it is still the `Built` checkpoint, which a host otherwise hides as
/// a build in flight.
pub fn wallet_drain_lock_listing(
    funding_type: AssetLockFundingType,
    status: AssetLockStatus,
    has_operation_id: bool,
    host_holds_stored_id: bool,
) -> WalletDrainLockListing {
    if !has_operation_id {
        return WalletDrainLockListing::Unaffected;
    }
    if host_holds_stored_id {
        return WalletDrainLockListing::Hidden;
    }
    if funding_type == AssetLockFundingType::AssetLockShieldedAddressTopUp
        && status == AssetLockStatus::Built
    {
        return WalletDrainLockListing::Offered;
    }
    WalletDrainLockListing::Unaffected
}

#[cfg(test)]
mod tests;
