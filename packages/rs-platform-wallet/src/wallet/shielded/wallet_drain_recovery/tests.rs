use super::*;

const STATES: [AssetLockOperationState; 3] = [
    AssetLockOperationState::NotSent,
    AssetLockOperationState::Pending,
    AssetLockOperationState::Completed,
];

#[test]
fn should_forget_a_stored_id_only_when_the_operation_needs_nothing_more() {
    use WalletDrainMarkerDecision::{Forget, Keep};
    use WalletDrainStatusRead::{Failed, Reported};
    for (read, overlapped, expected) in [
        (Reported(AssetLockOperationState::Completed), false, Forget),
        (Reported(AssetLockOperationState::Completed), true, Forget),
        (Reported(AssetLockOperationState::NotSent), false, Forget),
        (Reported(AssetLockOperationState::NotSent), true, Keep),
        (Reported(AssetLockOperationState::Pending), false, Keep),
        (Reported(AssetLockOperationState::Pending), true, Keep),
        (Failed, false, Keep),
        (Failed, true, Keep),
    ] {
        assert_eq!(
            wallet_drain_marker_decision(read, overlapped),
            expected,
            "{read:?}, overlapped: {overlapped}"
        );
    }
}

#[test]
fn should_offer_a_resume_only_for_a_pending_report_that_named_an_asset_lock() {
    use WalletDrainRecoveryAction::{CheckAgain, InProgress, Resume};
    let reads = [
        None,
        Some(WalletDrainStatusRead::Failed),
        Some(WalletDrainStatusRead::Reported(
            AssetLockOperationState::NotSent,
        )),
        Some(WalletDrainStatusRead::Reported(
            AssetLockOperationState::Pending,
        )),
        Some(WalletDrainStatusRead::Reported(
            AssetLockOperationState::Completed,
        )),
    ];
    for read in reads {
        for named in [false, true] {
            assert_eq!(
                wallet_drain_recovery_action(true, read, named),
                InProgress,
                "a running attempt wins: {read:?}, named: {named}"
            );
            let pending_with_lock = named
                && read
                    == Some(WalletDrainStatusRead::Reported(
                        AssetLockOperationState::Pending,
                    ));
            assert_eq!(
                wallet_drain_recovery_action(false, read, named),
                if pending_with_lock {
                    Resume
                } else {
                    CheckAgain
                },
                "{read:?}, named: {named}"
            );
        }
    }
}

#[test]
fn should_report_not_sent_as_pending_only_while_a_host_call_is_active() {
    for state in STATES {
        assert_eq!(
            wallet_drain_status_during_host_call(state, false),
            state,
            "no call active: the wallet's answer stands"
        );
        assert_eq!(
            wallet_drain_status_during_host_call(state, true),
            if state == AssetLockOperationState::NotSent {
                AssetLockOperationState::Pending
            } else {
                state
            },
            "{state:?} while a call is active"
        );
    }
}

#[test]
fn should_count_only_a_completed_attempt_as_finished() {
    for state in STATES {
        assert_eq!(
            wallet_drain_attempt_finished(state),
            state == AssetLockOperationState::Completed
        );
    }
}

#[test]
fn should_refuse_a_start_only_when_the_preview_has_nothing_to_shield() {
    assert!(wallet_drain_preview_allows_start(
        WalletDrainPreviewStatus::Ready
    ));
    assert!(wallet_drain_preview_allows_start(
        WalletDrainPreviewStatus::InputLimitMayBeExceeded
    ));
    assert!(!wallet_drain_preview_allows_start(
        WalletDrainPreviewStatus::InsufficientFunds
    ));
}

#[test]
fn should_not_offer_a_new_drain_on_mainnet() {
    assert!(!wallet_drain_start_offered(Network::Mainnet));
    for network in [Network::Testnet, Network::Devnet, Network::Regtest] {
        assert!(wallet_drain_start_offered(network), "{network:?}");
    }
}

#[test]
fn should_list_a_drain_lock_by_its_stored_id_or_as_a_resumable_checkpoint() {
    use WalletDrainLockListing::{Hidden, Offered, Unaffected};
    let shielded = AssetLockFundingType::AssetLockShieldedAddressTopUp;
    let address = AssetLockFundingType::AssetLockAddressTopUp;
    for (funding, status, has_id, stored, expected) in [
        // No operation id: never a drain's lock, whatever the host holds.
        (shielded, AssetLockStatus::Built, false, false, Unaffected),
        (shielded, AssetLockStatus::Built, false, true, Unaffected),
        (
            shielded,
            AssetLockStatus::Broadcast,
            false,
            false,
            Unaffected,
        ),
        // A stored id owns the lock at every status.
        (shielded, AssetLockStatus::Built, true, true, Hidden),
        (shielded, AssetLockStatus::Broadcast, true, true, Hidden),
        (shielded, AssetLockStatus::ChainLocked, true, true, Hidden),
        (
            shielded,
            AssetLockStatus::DrainCompleted,
            true,
            true,
            Hidden,
        ),
        // No stored id: the Built checkpoint is offered, later statuses
        // follow the host's own rule.
        (shielded, AssetLockStatus::Built, true, false, Offered),
        (
            shielded,
            AssetLockStatus::Broadcast,
            true,
            false,
            Unaffected,
        ),
        (
            shielded,
            AssetLockStatus::DrainCompleted,
            true,
            false,
            Unaffected,
        ),
        (address, AssetLockStatus::Built, true, false, Unaffected),
    ] {
        assert_eq!(
            wallet_drain_lock_listing(funding, status.clone(), has_id, stored),
            expected,
            "{funding:?}, {status:?}, has id: {has_id}, stored: {stored}"
        );
    }
}
