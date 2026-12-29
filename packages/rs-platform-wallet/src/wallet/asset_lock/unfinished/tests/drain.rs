use super::*;
use crate::changeset::{PersistenceCapabilities, PersistenceErrorKind};
use AssetLockFundingType::AssetLockShieldedAddressTopUp;
use AssetLockStatus::DrainCompleted;

const OPERATION_ID: [u8; 16] = [7; 16];

/// A wallet tracking the lock of the drain [`OPERATION_ID`] at [`out_point`].
async fn tracking_a_drain(platform: Platform, status: AssetLockStatus) -> Tracking {
    tracking_a_drain_on(platform.sdk().await, status).await
}

async fn tracking_a_drain_on(sdk: dash_sdk::Sdk, status: AssetLockStatus) -> Tracking {
    let tracking = Tracking::lock_in(
        sdk,
        RecordingPersister::new().attesting(PersistenceCapabilities::WALLET_DRAIN),
        AssetLockShieldedAddressTopUp,
        status,
    )
    .await;
    let mut row = tracking.row().await;
    row.operation_id = Some(OPERATION_ID);
    tracking.put_row(row).await;
    tracking
}

/// Protocol version 16 brings the query of an outpoint's state.
fn sdk_below_the_query() -> dash_sdk::Sdk {
    test_sdks::sdk_pinned_at(15)
}

impl Tracking {
    async fn reconcile_drain(&self) -> WalletResult<LockReconciliation> {
        self.wallet
            .asset_locks()
            .reconcile_wallet_drain(&out_point(), OPERATION_ID)
            .await
    }

    async fn settle_reported_drain(&self) -> WalletResult<()> {
        self.wallet
            .asset_locks()
            .settle_reported_drain_consumption(&out_point(), OPERATION_ID)
            .await
    }

    async fn assert_drain_completed(&self) {
        let row = self.row().await;
        assert_eq!((row.status, row.proof), (DrainCompleted, None));
        assert_eq!(self.committed_statuses(), [DrainCompleted]);
    }

    /// The drain can be resumed: its row is `ChainLocked` with its proof, and nothing was stored.
    async fn assert_drain_untouched(&self) {
        let row = self.row().await;
        assert_eq!((row.status, row.proof), (ChainLocked, Some(chain_proof())));
        assert!(self.committed_statuses().is_empty());
    }
}

#[tokio::test]
async fn should_complete_a_wallet_drain_when_platform_proves_its_lock_used() {
    for status in [InstantSendLocked, ChainLocked, RecoveredFromChain] {
        let tracking = tracking_a_drain(
            Platform::proving(StoredAssetLockInfo::FullyConsumed),
            status,
        )
        .await;

        assert_eq!(
            tracking.reconcile_drain().await.unwrap(),
            USED_BY_NO_IDENTITY
        );

        tracking.assert_drain_completed().await;
    }
}

#[tokio::test]
async fn should_leave_a_wallet_drain_pending_when_platform_proves_its_lock_holds_value() {
    for state in [StoredAssetLockInfo::NotPresent, partially_consumed()] {
        let tracking = tracking_a_drain(Platform::proving(state), ChainLocked).await;

        assert_eq!(
            tracking.reconcile_drain().await.unwrap(),
            LockReconciliation::Unconsumed
        );

        tracking.assert_drain_untouched().await;
    }
}

#[tokio::test]
async fn should_take_a_drain_row_out_of_consumption_unknown_when_its_lock_holds_value() {
    let tracking = tracking_a_drain(
        Platform::proving(StoredAssetLockInfo::NotPresent),
        RecoveredFromChain,
    )
    .await;

    assert_eq!(
        tracking.reconcile_drain().await.unwrap(),
        LockReconciliation::Unconsumed
    );

    let row = tracking.row().await;
    assert_eq!((row.status, row.proof), (ChainLocked, Some(chain_proof())));
    assert_eq!(tracking.committed_statuses(), [ChainLocked]);
}

#[tokio::test]
async fn should_leave_a_wallet_drain_pending_when_the_read_fails() {
    let tracking = tracking_a_drain(Platform::default(), ChainLocked).await;

    assert_eq!(
        tracking.reconcile_drain().await.unwrap(),
        LockReconciliation::ReadFailed
    );

    tracking.assert_drain_untouched().await;
}

#[tokio::test]
async fn should_leave_a_wallet_drain_pending_when_the_network_does_not_serve_the_read() {
    let tracking = tracking_a_drain_on(sdk_below_the_query(), ChainLocked).await;

    assert_eq!(
        tracking.reconcile_drain().await.unwrap(),
        LockReconciliation::NotServed
    );

    tracking.assert_drain_untouched().await;
}

#[tokio::test]
async fn should_keep_a_wallet_drain_pending_when_its_completion_is_not_stored() {
    let tracking = tracking_a_drain(
        Platform::proving(StoredAssetLockInfo::FullyConsumed),
        ChainLocked,
    )
    .await;
    tracking
        .persister
        .fail_next_store(PersistenceErrorKind::Fatal);

    assert_matches!(
        tracking.reconcile_drain().await,
        Err(PlatformWalletError::Persistence(_))
    );
    tracking.assert_drain_untouched().await;

    tracking.reconcile_drain().await.unwrap();
    tracking.assert_drain_completed().await;
}

#[tokio::test]
async fn should_not_complete_a_wallet_drain_of_another_operation() {
    let tracking = tracking_a_drain(
        Platform::proving(StoredAssetLockInfo::FullyConsumed),
        ChainLocked,
    )
    .await;

    let result = tracking
        .wallet
        .asset_locks()
        .reconcile_wallet_drain(&out_point(), [8; 16])
        .await;

    assert_matches!(result, Err(PlatformWalletError::AssetLockNotTracked(_)));
    tracking.assert_drain_untouched().await;
}

#[tokio::test]
async fn should_settle_a_reported_drain_consumption_only_from_proof() {
    let tracking = tracking_a_drain(
        Platform::proving(StoredAssetLockInfo::FullyConsumed),
        ChainLocked,
    )
    .await;
    tracking.settle_reported_drain().await.unwrap();
    tracking.assert_drain_completed().await;

    for unproved in [
        Platform::proving(StoredAssetLockInfo::NotPresent)
            .sdk()
            .await,
        Platform::proving(partially_consumed()).sdk().await,
        Platform::default().sdk().await,
        sdk_below_the_query(),
    ] {
        let tracking = tracking_a_drain_on(unproved, ChainLocked).await;

        let error = tracking.settle_reported_drain().await.unwrap_err();

        assert_matches!(
            error,
            PlatformWalletError::TransactionBroadcastUnconfirmed(_)
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
        tracking.assert_drain_untouched().await;
    }
}
