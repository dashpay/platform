//! The rule for payments from Core to someone else's Platform addresses.

use super::*;
use crate::changeset::PlatformAddressRecipients;
use dpp::address_funds::PlatformAddress;
use AssetLockFundingType::AssetLockAddressTopUp;
use NewLockPayment::ToPlatformAddresses;

const PAYEE: u8 = 0x61;
const ANOTHER_PAYEE: u8 = 0x62;
const CHANGE: u8 = 0x63;
const ANOTHER_CHANGE: u8 = 0x64;

/// Recipients with `amount` for each of `payees`, and the rest for `change`.
fn paying(payees: &[u8], amount: u64, change: u8) -> PlatformAddressRecipients {
    let address = |tag: u8| PlatformAddress::P2pkh([tag; 20]);
    PlatformAddressRecipients::new(
        payees
            .iter()
            .map(|payee| (address(*payee), Some(amount)))
            .chain([(address(change), None)])
            .collect(),
    )
    .unwrap()
}

/// A wallet with an unfinished lock to [`PAYEE`].
async fn unfinished_payment(sdk: dash_sdk::Sdk, status: AssetLockStatus) -> Tracking {
    let tracking = Tracking::lock_on(sdk, AssetLockAddressTopUp, status).await;
    tracking
        .edit_row(|row| {
            row.platform_address_recipients = Some(paying(&[PAYEE], 1_000_000, CHANGE));
        })
        .await;
    tracking
}

impl Tracking {
    async fn edit_row(&self, edit: impl FnOnce(&mut TrackedAssetLock)) {
        let mut row = self.row().await;
        edit(&mut row);
        self.put_row(row).await;
    }

    async fn take_row(&self) -> TrackedAssetLock {
        let mut wallets = self.wallet.wallet_manager().write().await;
        let locks = &mut wallets
            .info_mut(&self.wallet.wallet_id())
            .tracked_asset_locks;
        locks.remove(&out_point()).unwrap()
    }

    async fn assert_passes(&self, payment: NewLockPayment<'_>) {
        let error = self.error_of(payment, None).await;
        assert!(error.is_none(), "{payment:?}: {error:?}");
    }

    async fn assert_refused_beside(&self, payment: NewLockPayment<'_>, locks: &[OutPoint]) {
        let error = self.error_of(payment, None).await;
        let Some(PlatformWalletError::UnfinishedAssetLocks { out_points, .. }) = &error else {
            panic!("the rule answered {payment:?} with {error:?}");
        };
        assert_eq!(out_points, locks);
        let error = error.unwrap();
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert!(!error.is_retryable());
    }
}

/// A user who repeats a payment may enter another amount, or add a recipient. The change goes to
/// the sender, wherever it goes.
#[tokio::test]
async fn should_refuse_a_payment_to_platform_addresses_only_while_a_lock_pays_one_of_them() {
    let tracking = unfinished_payment(mock_sdk(), ChainLocked).await;

    for repeated in [
        paying(&[PAYEE], 1_000_000, ANOTHER_CHANGE),
        paying(&[PAYEE], 2_000_000, CHANGE),
        paying(&[ANOTHER_PAYEE, PAYEE], 1_000_000, CHANGE),
    ] {
        let payment = ToPlatformAddresses {
            recipients: &repeated,
        };
        tracking
            .assert_refused_beside(payment, &[out_point()])
            .await;
    }
    for another in [
        paying(&[ANOTHER_PAYEE], 1_000_000, CHANGE),
        paying(&[CHANGE], 1_000_000, ANOTHER_CHANGE),
        paying(&[ANOTHER_PAYEE], 1_000_000, PAYEE),
    ] {
        let payment = ToPlatformAddresses {
            recipients: &another,
        };
        tracking.assert_passes(payment).await;
    }
}

#[tokio::test]
async fn should_not_mix_payments_to_addresses_with_those_of_identities() {
    let recipients = paying(&[PAYEE], 1_000_000, CHANGE);
    let tracking = unfinished_payment(mock_sdk(), ChainLocked).await;
    for payment in [Registration, top_up_of(&another_identity())] {
        tracking.assert_passes(payment).await;
    }
    // It has its own flow, and no action of the list fits it.
    assert_eq!(tracking.listed().await, []);

    for funding_type in [IdentityRegistration, IdentityTopUpNotBound] {
        let tracking = Tracking::lock(Platform::default(), funding_type, ChainLocked).await;
        tracking.record_recipient(another_identity().id()).await;
        tracking.assert_passes(repeated(&recipients)).await;
    }
}

/// A used drain is never recorded as used by an ordinary read, so it would block for good. A lock
/// that does not say who it pays may have paid this wallet.
#[tokio::test]
async fn should_count_no_wallet_drain_and_no_lock_without_a_recorded_recipient() {
    let edits: [fn(&mut TrackedAssetLock); 2] = [
        |row| row.operation_id = Some([7; 16]),
        |row| row.platform_address_recipients = None,
    ];
    let recipients = paying(&[PAYEE], 1_000_000, CHANGE);
    for edit in edits {
        let tracking = unfinished_payment(mock_sdk(), ChainLocked).await;
        tracking.edit_row(edit).await;

        tracking.assert_passes(repeated(&recipients)).await;
        assert_matches!(
            tracking.acknowledge(out_point()).await,
            Err(PlatformWalletError::InvalidParameter(_))
        );
    }
}

/// The payment reached someone else, so there is no balance to show: the refusal itself is all the
/// user learns of it. A lock with the recovered status counts too: its row says who it pays, so the
/// payment was made here.
#[tokio::test]
async fn should_refuse_a_payment_to_someone_else_once_when_its_lock_is_proved_used() {
    let recipients = paying(&[PAYEE], 1_000_000, CHANGE);
    for status in [ChainLocked, RecoveredFromChain] {
        let sdk = Platform::proving(StoredAssetLockInfo::FullyConsumed)
            .sdk()
            .await;
        let tracking = unfinished_payment(sdk, status).await;
        let payment = repeated(&recipients);

        tracking
            .assert_told_of_used_locks(payment, &[out_point()])
            .await;

        assert_eq!(tracking.committed_statuses(), [Consumed]);
        tracking.assert_passes(payment).await;
    }
}

/// On such a network nothing says whether the lock was used. A recovered one was buried by a
/// ChainLock before its proof was stored: it was never submitted, and its resume pays.
#[tokio::test]
async fn should_count_a_payment_to_someone_else_on_a_network_that_does_not_serve_the_read() {
    let recipients = paying(&[PAYEE], 1_000_000, CHANGE);
    for status in [
        Built,
        Broadcast,
        InstantSendLocked,
        ChainLocked,
        RecoveredFromChain,
    ] {
        let tracking = unfinished_payment(test_sdks::sdk_pinned_at(15), status).await;

        tracking
            .assert_refused_beside(repeated(&recipients), &[out_point()])
            .await;
    }
}

/// No later resume says more than the first, which told the user that the payment may have gone
/// through. Without this they could never pay the address again there.
#[tokio::test]
async fn should_not_count_a_payment_reported_used_on_a_network_that_does_not_serve_the_read() {
    let recipients = paying(&[PAYEE], 1_000_000, CHANGE);
    let payment = repeated(&recipients);
    let mut tracking = unfinished_payment(test_sdks::sdk_pinned_at(15), ChainLocked).await;
    tracking
        .assert_refused_beside(payment, &[out_point()])
        .await;

    tracking.report_used().await;

    tracking.assert_passes(payment).await;
    let another = other_out_point(0x90);
    tracking.also_track(another, None).await;
    tracking.assert_refused_beside(payment, &[another]).await;

    // Nothing stored tells it from a lock that was never submitted.
    tracking.load_again().await;
    tracking
        .assert_refused_beside(payment, &[out_point()])
        .await;
    tracking.report_used().await;
    tracking.assert_passes(payment).await;
}

/// The user was told that the store failed, and not that the payment may have gone through.
#[tokio::test]
async fn should_count_a_payment_whose_used_report_could_not_be_stored() {
    let recipients = paying(&[PAYEE], 1_000_000, CHANGE);
    let payment = repeated(&recipients);
    let tracking = unfinished_payment(test_sdks::sdk_pinned_at(15), ChainLocked).await;
    let fail_to_store = async || {
        tracking
            .persister
            .fail_next_store(PersistenceErrorKind::Transient);
        assert_matches!(
            tracking.resume_answered_used().await,
            Err(PlatformWalletError::Persistence(_))
        );
    };

    fail_to_store().await;

    assert_eq!(tracking.row().await.status, ChainLocked);
    tracking
        .assert_refused_beside(payment, &[out_point()])
        .await;

    // A later failure takes nothing back of what the user was told before.
    tracking.report_used().await;
    fail_to_store().await;
    tracking.assert_passes(payment).await;
}

/// A node that lacks the query answers as a network that does not serve it, also after another
/// node proved the report wrong.
#[tokio::test]
async fn should_count_a_payment_reported_used_once_a_proof_contradicts_the_report() {
    let recipients = paying(&[PAYEE], 1_000_000, CHANGE);
    let payment = repeated(&recipients);
    let tracking = unfinished_payment(test_sdks::sdk_pinned_at(15), ChainLocked).await;
    tracking.report_used().await;
    tracking.assert_passes(payment).await;

    tracking
        .wallet
        .identity()
        .asset_locks
        .settle_proved_state(&out_point(), &StoredAssetLockInfo::NotPresent)
        .await
        .unwrap();

    assert_eq!(tracking.row().await.status, ChainLocked);
    tracking
        .assert_refused_beside(payment, &[out_point()])
        .await;
}

/// The network can prove the report right or wrong, so a read that fails decides nothing.
#[tokio::test]
async fn should_count_a_payment_reported_used_while_its_state_cannot_be_read() {
    let recipients = paying(&[PAYEE], 1_000_000, CHANGE);
    let tracking = unfinished_payment(mock_sdk(), ChainLocked).await;

    tracking.report_used().await;

    tracking
        .assert_refused_beside(repeated(&recipients), &[out_point()])
        .await;
}

#[tokio::test]
async fn should_let_a_payment_to_someone_else_pass_beside_an_acknowledged_lock() {
    let recipients = paying(&[PAYEE], 1_000_000, CHANGE);
    let tracking = unfinished_payment(mock_sdk(), ChainLocked).await;
    let payment = repeated(&recipients);
    assert_not_named(tracking.acknowledge(out_point()).await);
    tracking
        .assert_refused_beside(payment, &[out_point()])
        .await;

    tracking.acknowledge(out_point()).await.unwrap();

    tracking.assert_passes(payment).await;
    assert_eq!(tracking.row().await.status, ChainLocked);
    let next = other_out_point(0x90);
    tracking.also_track(next, None).await;
    tracking.assert_refused_beside(payment, &[next]).await;
}

/// What the build asks: the first look let the payment through before the other lock was there.
#[tokio::test]
async fn should_refuse_a_payment_to_someone_else_beside_a_lock_built_since() {
    let recipients = paying(&[PAYEE], 1_000_000, CHANGE);
    let tracking = unfinished_payment(mock_sdk(), ChainLocked).await;
    let lock = tracking.take_row().await;
    let admission = tracking
        .wallet
        .identity()
        .refuse_beside_an_unfinished_lock(repeated(&recipients), None)
        .await
        .unwrap();
    tracking.put_row(lock).await;

    let wallets = tracking.wallet.wallet_manager().read().await;
    let refused =
        admission.refuse_beside_a_lock_built_since(wallets.info(&tracking.wallet.wallet_id()));

    assert_matches!(refused, Err(PlatformWalletError::UnfinishedAssetLocks { out_points, .. })
        if out_points == [out_point()]);
}

/// The payment that repeats the one of [`unfinished_payment`].
fn repeated(recipients: &PlatformAddressRecipients) -> NewLockPayment<'_> {
    ToPlatformAddresses { recipients }
}
