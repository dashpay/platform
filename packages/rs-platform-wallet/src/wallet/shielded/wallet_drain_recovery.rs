//! Host recovery state-machine rules for stored pooled Core -> Shielded drain operation ids.

use dashcore::Network;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use crate::wallet::asset_lock::tracked::AssetLockStatus;
use crate::wallet::asset_lock::AssetLockOperationState;

use super::wallet_drain::WalletDrainPreviewStatus;

/// Outcome of reading a stored drain operation's status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalletDrainStatusRead {
    Reported(AssetLockOperationState),
    /// Read failure is never evidence that nothing was sent.
    Failed,
}

/// Action on the host's stored drain operation id after a status read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalletDrainMarkerDecision {
    Forget,
    Keep,
}

/// Keep or forget a stored drain id: `Completed` forgets; `NotSent` forgets only when no
/// host attempt overlapped the read; `Pending` and `Failed` always keep.
pub fn wallet_drain_marker_decision(
    read: WalletDrainStatusRead,
    attempt_overlapped_read: bool,
) -> WalletDrainMarkerDecision {
    match read {
        WalletDrainStatusRead::Reported(AssetLockOperationState::Completed) => {
            WalletDrainMarkerDecision::Forget
        }
        WalletDrainStatusRead::Reported(AssetLockOperationState::NotSent)
            if !attempt_overlapped_read =>
        {
            WalletDrainMarkerDecision::Forget
        }
        _ => WalletDrainMarkerDecision::Keep,
    }
}

/// Upgrade `NotSent` to `Pending` while a host drain call is active before wallet registration.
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

/// Single recovery action offered for a stored drain operation id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalletDrainRecoveryAction {
    InProgress,
    /// Resume the exact asset-lock outpoint reported by the last status read.
    Resume,
    /// Re-read status without broadcasting anything.
    CheckAgain,
}

/// Running attempt wins; only a `Pending` read naming a lock allows `Resume`; everything else
/// falls back to `CheckAgain` so a repeated drain can never build a second lock.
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

/// Only `Completed` ends a drain attempt (even alongside an "already consumed" error).
pub fn wallet_drain_attempt_finished(state: AssetLockOperationState) -> bool {
    state == AssetLockOperationState::Completed
}

/// Allow starting a drain unless the preview reports `InsufficientFunds`.
pub fn wallet_drain_preview_allows_start(status: WalletDrainPreviewStatus) -> bool {
    status != WalletDrainPreviewStatus::InsufficientFunds
}

/// Starting a new drain is disabled on mainnet until completion is proof-backed (#5580);
/// recovery of existing drains stays available on all networks.
pub fn wallet_drain_start_offered(network: Network) -> bool {
    network != Network::Mainnet
}

/// Visibility of a tracked asset lock carrying a drain operation id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalletDrainLockListing {
    Unaffected,
    /// Owned by the host's stored-operation row; do not list elsewhere.
    Hidden,
    /// Surface even while `Built` when the host lost its stored operation id.
    Offered,
}

/// Classify how a host lists a tracked asset lock relative to drain recovery.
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
mod tests {
    use super::*;
    use AssetLockFundingType::{
        AssetLockAddressTopUp as Addr, AssetLockShieldedAddressTopUp as Sh,
    };
    use AssetLockOperationState::{Completed, NotSent, Pending};
    use AssetLockStatus::{Broadcast, Built, ChainLocked, DrainCompleted};
    use WalletDrainLockListing::{Hidden, Offered, Unaffected};
    use WalletDrainMarkerDecision::{Forget, Keep};
    use WalletDrainPreviewStatus::{InputLimitMayBeExceeded, InsufficientFunds, Ready};
    use WalletDrainRecoveryAction::{CheckAgain, InProgress, Resume};
    use WalletDrainStatusRead::{Failed, Reported};

    #[test]
    fn should_decide_marker_recovery_action_and_host_call_state() {
        for (read, overlapped, exp) in [
            (Reported(Completed), false, Forget),
            (Reported(Completed), true, Forget),
            (Reported(NotSent), false, Forget),
            (Reported(NotSent), true, Keep),
            (Reported(Pending), false, Keep),
            (Reported(Pending), true, Keep),
            (Failed, false, Keep),
            (Failed, true, Keep),
        ] {
            assert_eq!(wallet_drain_marker_decision(read, overlapped), exp);
        }

        for read in [
            None,
            Some(Failed),
            Some(Reported(NotSent)),
            Some(Reported(Pending)),
            Some(Reported(Completed)),
        ] {
            for named in [false, true] {
                assert_eq!(wallet_drain_recovery_action(true, read, named), InProgress);
                let exp = if named && read == Some(Reported(Pending)) {
                    Resume
                } else {
                    CheckAgain
                };
                assert_eq!(wallet_drain_recovery_action(false, read, named), exp);
            }
        }

        for s in [NotSent, Pending, Completed] {
            assert_eq!(wallet_drain_status_during_host_call(s, false), s);
            assert_eq!(
                wallet_drain_status_during_host_call(s, true),
                if s == NotSent { Pending } else { s }
            );
            assert_eq!(wallet_drain_attempt_finished(s), s == Completed);
        }
    }

    #[test]
    fn should_gate_start_and_classify_drain_lock_listing() {
        assert!(wallet_drain_preview_allows_start(Ready));
        assert!(wallet_drain_preview_allows_start(InputLimitMayBeExceeded));
        assert!(!wallet_drain_preview_allows_start(InsufficientFunds));
        assert!(!wallet_drain_start_offered(Network::Mainnet));
        for net in [Network::Testnet, Network::Devnet, Network::Regtest] {
            assert!(wallet_drain_start_offered(net));
        }

        for (ft, st, has_id, stored, exp) in [
            (Sh, Built, false, false, Unaffected),
            (Sh, Built, false, true, Unaffected),
            (Sh, Broadcast, false, false, Unaffected),
            (Sh, Built, true, true, Hidden),
            (Sh, Broadcast, true, true, Hidden),
            (Sh, ChainLocked, true, true, Hidden),
            (Sh, DrainCompleted, true, true, Hidden),
            (Sh, Built, true, false, Offered),
            (Sh, Broadcast, true, false, Unaffected),
            (Sh, DrainCompleted, true, false, Unaffected),
            (Addr, Built, true, false, Unaffected),
        ] {
            assert_eq!(wallet_drain_lock_listing(ft, st, has_id, stored), exp);
        }
    }
}
