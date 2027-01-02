use super::*;
use crate::error::PaymentDelivery;
use crate::wallet::asset_lock::unfinished::rule::NewLockPayment;
use NewLockPayment::{Registration, TopUp};

mod payments_to_others;

/// The locks a refusal names, and the class the payer reads.
#[derive(Debug, PartialEq)]
struct Refusal {
    out_points: Vec<OutPoint>,
    delivery: PaymentDelivery,
}

/// A refused top-up goes on with the resume of `out_point`.
fn held_on(out_point: OutPoint) -> Option<Refusal> {
    Some(Refusal {
        out_points: vec![out_point],
        delivery: PaymentDelivery::LockHeld(out_point),
    })
}

/// A refused registration never holds the earlier lock, and a refused top-up does not when no
/// resume is known to take it on.
fn not_sent_beside(out_point: OutPoint) -> Option<Refusal> {
    Some(Refusal {
        out_points: vec![out_point],
        delivery: PaymentDelivery::NotSent,
    })
}

fn top_up_of(identity: &Identity) -> NewLockPayment<'static> {
    TopUp {
        identity_id: identity.id(),
    }
}

impl Tracking {
    /// What the rule answers to `payment`. Every lock it names has to be one the list shows.
    async fn refusal(
        &self,
        payment: NewLockPayment<'_>,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
    ) -> Option<Refusal> {
        let error = self.error_of(payment, key_seed).await?;
        let delivery = error.payment_delivery();
        assert!(!error.is_retryable());
        let PlatformWalletError::UnfinishedAssetLocks { out_points, .. } = error else {
            panic!("the rule answered with {error:?}");
        };
        let listed: Vec<_> = self
            .listed()
            .await
            .into_iter()
            .map(|lock| lock.out_point)
            .collect();
        assert!(
            out_points.iter().all(|lock| listed.contains(lock)),
            "{out_points:?} are not all in {listed:?}"
        );
        Some(Refusal {
            out_points,
            delivery,
        })
    }

    async fn refusal_of(&self, payment: NewLockPayment<'_>) -> Option<Refusal> {
        self.refusal(payment, Some(&wallet_seed)).await
    }

    async fn error_of(
        &self,
        payment: NewLockPayment<'_>,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
    ) -> Option<PlatformWalletError> {
        self.wallet
            .identity()
            .refuse_beside_an_unfinished_lock(payment, key_seed)
            .await
            .err()
    }

    /// Assert that the rule refuses `payment` because it found `used` used on Platform.
    async fn assert_told_of_used_locks(&self, payment: NewLockPayment<'_>, used: &[OutPoint]) {
        let error = self.error_of(payment, Some(&wallet_seed)).await;
        let Some(PlatformWalletError::EarlierAssetLocksUsed { out_points }) = &error else {
            panic!("the rule answered {payment:?} with {error:?}");
        };
        assert_eq!(out_points, used);
    }

    /// Platform proves `balance` for `identity`.
    async fn answer_balance(&self, identity: &Identity, balance: u64) {
        let mut sdk = self.wallet.sdk().clone();
        sdk.mock()
            .expect_fetch::<IdentityBalance, Identifier>(identity.id(), Some(balance))
            .await
            .unwrap();
    }

    async fn held_balance(&self, identity: &Identity) -> u64 {
        let wallets = self.wallet.wallet_manager().read().await;
        wallets
            .info(&self.wallet.wallet_id())
            .identity_manager
            .wallet_identity(&self.wallet.wallet_id(), &identity.id())
            .unwrap()
            .identity
            .balance()
    }

    /// Acknowledge the lock at [`out_point`], which a refusal of `payment` names.
    async fn acknowledge_for(&self, payment: NewLockPayment<'_>) {
        let refusal = self.refusal_of(payment).await.expect("a refusal");
        assert_eq!(refusal.out_points, [out_point()]);
        self.acknowledge(out_point()).await.unwrap();
    }

    async fn acknowledge(&self, out_point: OutPoint) -> WalletResult<()> {
        self.wallet
            .identity()
            .acknowledge_unfinished_lock(&out_point)
            .await
    }

    /// Remove the lock at [`out_point`], as a rejected broadcast does, and build it again there as
    /// a top-up of `identity`.
    async fn build_again_for(&self, identity: &Identity) {
        let mut rebuilt = self.row().await;
        rebuilt.identity_recipient = Some(identity.id());
        let asset_locks = self.wallet.asset_locks();
        asset_locks.untrack_asset_lock(&out_point()).await;
        assert_eq!(self.listed().await, []);
        asset_locks.track_asset_lock(rebuilt).await;
    }

    /// Record `identity_id` as the one the lock at [`out_point`] pays.
    async fn record_recipient(&self, identity_id: Identifier) {
        let mut row = self.row().await;
        row.identity_recipient = Some(identity_id);
        self.put_row(row).await;
    }
}

#[tokio::test]
async fn should_refuse_a_registration_while_a_registration_lock_of_any_slot_is_unfinished() {
    for status in [Built, Broadcast, InstantSendLocked, ChainLocked] {
        for state in [StoredAssetLockInfo::NotPresent, partially_consumed()] {
            let tracking = Tracking::lock(
                Platform::proving(state),
                IdentityRegistration,
                status.clone(),
            )
            .await;

            assert_eq!(
                tracking.refusal_of(Registration).await,
                not_sent_beside(out_point()),
                "{status:?}"
            );
            assert_eq!(
                tracking.refusal_of(top_up_of(&another_identity())).await,
                None
            );
        }
    }
}

#[tokio::test]
async fn should_let_a_payment_pass_without_a_lock_of_its_purpose() {
    for (funding_type, payments) in [
        (IdentityRegistration, vec![top_up_of(&another_identity())]),
        (IdentityTopUp, vec![Registration]),
        (IdentityTopUpNotBound, vec![Registration]),
        (
            IdentityInvitation,
            vec![Registration, top_up_of(&another_identity())],
        ),
    ] {
        // No read has an answer, so a lock the rule asked about would block.
        let tracking = Tracking::lock(Platform::default(), funding_type, ChainLocked).await;
        tracking.hold(another_identity()).await;

        for payment in payments {
            assert_eq!(
                tracking.refusal_of(payment).await,
                None,
                "{funding_type:?} {payment:?}"
            );
        }
    }
}

#[tokio::test]
async fn should_refuse_a_top_up_only_while_a_lock_pays_the_same_identity() {
    // The one the slot of a bound lock holds, and the one an unbound lock records.
    let bound = Tracking::lock(Platform::default(), IdentityTopUp, ChainLocked).await;
    bound.hold(another_identity()).await;
    let unbound = Tracking::lock(Platform::default(), IdentityTopUpNotBound, ChainLocked).await;
    unbound.record_recipient(another_identity().id()).await;

    for tracking in [bound, unbound] {
        assert_eq!(
            tracking.refusal_of(top_up_of(&another_identity())).await,
            held_on(out_point())
        );
        assert_eq!(
            tracking.refusal_of(top_up_of(&registered_identity())).await,
            None
        );
    }
}

/// Nobody can say whose top-up it is, so it stands in the list and against no payment.
#[tokio::test]
async fn should_not_count_a_top_up_lock_whose_identity_is_not_known() {
    for funding_type in [IdentityTopUp, IdentityTopUpNotBound] {
        let tracking = Tracking::lock(Platform::default(), funding_type, ChainLocked).await;

        assert_eq!(
            tracking.refusal_of(top_up_of(&another_identity())).await,
            None
        );
        assert_eq!(tracking.listed().await.len(), 1);
    }
}

/// The user may be repeating the top-up that went through, so its effect is shown first.
#[tokio::test]
async fn should_refuse_a_top_up_once_when_its_lock_is_proved_used() {
    let tracking = Tracking::lock(
        Platform::proving(StoredAssetLockInfo::FullyConsumed),
        IdentityTopUp,
        ChainLocked,
    )
    .await;
    tracking.hold(another_identity()).await;
    let topped_up = another_identity().balance() + 7_000;
    tracking
        .answer_balance(&another_identity(), topped_up)
        .await;
    let payment = top_up_of(&another_identity());

    tracking
        .assert_told_of_used_locks(payment, &[out_point()])
        .await;

    assert_eq!(tracking.held_balance(&another_identity()).await, topped_up);
    assert_eq!(tracking.committed_statuses(), [Consumed]);
    assert_eq!(tracking.refusal_of(payment).await, None);
}

/// The balance of an identity the wallet does not hold is nowhere to be shown, and a read that
/// fails must not let the payment through.
#[tokio::test(start_paused = true)]
async fn should_refuse_a_top_up_beside_a_used_lock_whose_balance_cannot_be_refreshed() {
    for held in [true, false] {
        let tracking = Tracking::lock(
            Platform::proving(StoredAssetLockInfo::FullyConsumed),
            IdentityTopUpNotBound,
            ChainLocked,
        )
        .await;
        tracking.record_recipient(another_identity().id()).await;
        if held {
            tracking.hold(another_identity()).await;
        }
        let payment = top_up_of(&another_identity());

        tracking
            .assert_told_of_used_locks(payment, &[out_point()])
            .await;
        assert_eq!(tracking.refusal_of(payment).await, None);
    }
}

#[tokio::test]
async fn should_refuse_a_registration_once_when_it_takes_in_the_identity_of_an_earlier_one() {
    let tracking = Tracking::lock(
        Platform::proving(StoredAssetLockInfo::FullyConsumed)
            .with_identity(Some(registered_identity())),
        IdentityRegistration,
        ChainLocked,
    )
    .await;

    tracking
        .assert_told_of_used_locks(Registration, &[out_point()])
        .await;

    assert_eq!(
        tracking.held_at_the_slot().await,
        Some(registered_identity().id())
    );
    assert_eq!(tracking.committed_statuses(), [Consumed]);
    assert_eq!(tracking.refusal_of(Registration).await, None);
}

/// A wallet restored from its seed has a lock for every registration it ever made. Once a scan
/// found their identities, the user sees them, and a new registration repeats none.
#[tokio::test]
async fn should_let_a_registration_pass_beside_a_used_lock_whose_identity_the_wallet_holds() {
    for status in [ChainLocked, RecoveredFromChain] {
        let tracking = Tracking::lock(
            Platform::proving(StoredAssetLockInfo::FullyConsumed)
                .with_identity(Some(registered_identity())),
            IdentityRegistration,
            status,
        )
        .await;
        tracking.hold(registered_identity()).await;

        assert_eq!(tracking.refusal_of(Registration).await, None);
        assert_eq!(tracking.committed_statuses(), [Consumed]);
    }
}

/// A wallet restored from its seed has a recovered lock for every top-up it ever made, and the
/// user repeats none of them. Only a lock built here may be the payment that is made again.
#[tokio::test]
async fn should_tell_only_of_used_locks_that_were_not_recovered_from_the_chain() {
    let recovered = other_out_point(0x80);
    for (status, told) in [(RecoveredFromChain, None), (ChainLocked, Some(out_point()))] {
        let tracking = Tracking::lock(
            Platform::proving(StoredAssetLockInfo::FullyConsumed),
            IdentityTopUp,
            status,
        )
        .await;
        tracking.hold(another_identity()).await;
        tracking
            .also_track(recovered, Some(StoredAssetLockInfo::FullyConsumed))
            .await;
        let mut row = tracking.row().await;
        row.out_point = recovered;
        row.status = RecoveredFromChain;
        tracking.put_row(row).await;
        let payment = top_up_of(&another_identity());

        if let Some(used) = told {
            tracking.assert_told_of_used_locks(payment, &[used]).await;
        }
        assert_eq!(tracking.refusal_of(payment).await, None);

        assert_eq!(tracking.committed_statuses(), [Consumed]);
        assert_eq!(tracking.listed().await, []);
    }
}

/// Only this refusal can tell of the used lock. The unfinished one is named by the next.
#[tokio::test]
async fn should_tell_of_a_used_lock_before_it_names_an_unfinished_one() {
    let tracking = Tracking::lock(
        Platform::proving(StoredAssetLockInfo::FullyConsumed),
        IdentityTopUpNotBound,
        ChainLocked,
    )
    .await;
    tracking.record_recipient(another_identity().id()).await;
    let (unfinished, also_used) = (other_out_point(0x80), other_out_point(0x90));
    for (lock, state) in [
        (unfinished, StoredAssetLockInfo::NotPresent),
        (also_used, StoredAssetLockInfo::FullyConsumed),
    ] {
        tracking.also_track(lock, Some(state)).await;
    }
    let payment = top_up_of(&another_identity());

    tracking
        .assert_told_of_used_locks(payment, &[out_point(), also_used])
        .await;

    assert_eq!(tracking.refusal_of(payment).await, held_on(unfinished));
}

#[tokio::test]
async fn should_refuse_a_registration_beside_a_used_lock_whose_identity_is_not_taken_in() {
    let locked_seed =
        || -> WalletResult<Zeroizing<[u8; 64]>> { Err(PlatformWalletError::WalletLocked) };
    for key_seed in [None, Some(&locked_seed as IdentityKeySeedResolver<'_>)] {
        let tracking = Tracking::lock(
            Platform::proving(StoredAssetLockInfo::FullyConsumed)
                .with_identity(Some(registered_identity())),
            IdentityRegistration,
            ChainLocked,
        )
        .await;

        assert_eq!(
            tracking.refusal(Registration, key_seed).await,
            not_sent_beside(out_point())
        );
        assert_eq!(tracking.held_at_the_slot().await, None);
    }
}

#[tokio::test]
async fn should_refuse_when_the_state_of_the_lock_cannot_be_read() {
    for status in [Built, ChainLocked] {
        let tracking =
            Tracking::lock(Platform::default(), IdentityRegistration, status.clone()).await;

        assert_eq!(
            tracking.refusal_of(Registration).await,
            not_sent_beside(out_point())
        );
        assert_eq!(tracking.row().await.status, status);
    }

    // It may be used, so no resume is offered for it.
    let recovered = Tracking::lock(
        Platform::default(),
        IdentityRegistration,
        RecoveredFromChain,
    )
    .await;
    assert_eq!(
        recovered.refusal_of(Registration).await,
        not_sent_beside(out_point())
    );
}

#[tokio::test]
async fn should_refuse_beside_a_recovered_lock_proved_to_hold_value() {
    let tracking = Tracking::lock(
        Platform::proving(StoredAssetLockInfo::NotPresent),
        IdentityRegistration,
        RecoveredFromChain,
    )
    .await;

    assert_eq!(
        tracking.refusal_of(Registration).await,
        not_sent_beside(out_point())
    );
    assert_eq!(tracking.row().await.status, ChainLocked);
}

/// The identity is taken in when the slot the list names is the one the lock paid for. When it is
/// not, a discovery scan finds the identity, and the lock is settled all the same.
#[tokio::test]
async fn should_settle_a_used_lock_whose_slot_is_not_known() {
    for (slots_in_use, taken_in) in [(0, None), (SLOT, Some(registered_identity().id()))] {
        let tracking = rebuilt_from_the_chain(
            Platform::proving(StoredAssetLockInfo::FullyConsumed)
                .with_identity(Some(registered_identity())),
        )
        .await;
        for slot in 0..slots_in_use {
            let other = fixtures::identity(identifier(0x50 + slot as u8), BTreeMap::new());
            tracking.hold_at(other, slot).await;
        }

        assert_eq!(tracking.refusal_of(Registration).await, None);
        assert_eq!(tracking.row().await.status, Consumed);
        assert_eq!(tracking.held_at_the_slot().await, taken_in);
    }
}

/// Only the resume takes a slot for the lock.
#[tokio::test]
async fn should_offer_the_resume_of_an_unused_lock_whose_slot_is_not_known() {
    let tracking = rebuilt_from_the_chain(Platform::proving(StoredAssetLockInfo::NotPresent)).await;
    tracking.hold_at(another_identity(), 0).await;

    assert_eq!(
        tracking.refusal_of(Registration).await,
        not_sent_beside(out_point())
    );
    assert_eq!(
        tracking.row().await.identity_index,
        UNKNOWN_REGISTRATION_SLOT
    );
}

/// A wallet restored from its seed holds a recovered row for every bound top-up it ever made, and
/// nothing can settle them there.
#[tokio::test]
async fn should_not_count_a_recovered_bound_top_up_on_a_network_that_does_not_serve_the_read() {
    let tracking = Tracking::lock_on(
        test_sdks::sdk_pinned_at(15),
        IdentityTopUp,
        RecoveredFromChain,
    )
    .await;
    tracking.hold(another_identity()).await;

    assert_eq!(
        tracking.refusal_of(top_up_of(&another_identity())).await,
        None
    );
    assert_eq!(tracking.listed().await.len(), 1);
}

/// A lock sent from this device takes the recovered status when a ChainLock buries it before its
/// proof is stored: it was never submitted, and its resume pays. A past one does not get here: its
/// identity settles a registration, and an unbound top-up rebuilt from the chain records no
/// recipient.
#[tokio::test]
async fn should_count_a_recovered_registration_or_unbound_top_up_on_a_network_without_the_read() {
    for (funding_type, payment) in [
        (IdentityRegistration, Registration),
        (IdentityTopUpNotBound, top_up_of(&another_identity())),
    ] {
        let tracking = Tracking::lock_on(
            test_sdks::sdk_pinned_at(15),
            funding_type,
            RecoveredFromChain,
        )
        .await;
        tracking.record_recipient(another_identity().id()).await;

        assert_eq!(
            tracking.refusal_of(payment).await,
            not_sent_beside(out_point()),
            "{funding_type:?}"
        );
    }
}

/// See [`payments_to_others`] for why. The identity of a registration settles its lock there, so a
/// report alone does not.
#[tokio::test]
async fn should_not_count_an_unbound_top_up_reported_used_on_a_network_without_the_read() {
    for (funding_type, payment, refused) in [
        (IdentityTopUpNotBound, top_up_of(&another_identity()), None),
        (
            IdentityRegistration,
            Registration,
            not_sent_beside(out_point()),
        ),
    ] {
        let tracking =
            Tracking::lock_on(test_sdks::sdk_pinned_at(15), funding_type, ChainLocked).await;
        tracking.record_recipient(another_identity().id()).await;
        assert!(tracking.refusal_of(payment).await.is_some());

        tracking.report_used().await;

        assert_eq!(
            tracking.refusal_of(payment).await,
            refused,
            "{funding_type:?}"
        );
    }
}

#[tokio::test]
async fn should_count_a_lock_built_here_on_a_network_that_does_not_serve_the_read() {
    for status in [Built, Broadcast, InstantSendLocked, ChainLocked] {
        let tracking = Tracking::lock_on(
            test_sdks::sdk_pinned_at(15),
            IdentityRegistration,
            status.clone(),
        )
        .await;

        assert_eq!(
            tracking.refusal_of(Registration).await,
            not_sent_beside(out_point()),
            "{status:?}"
        );
    }
}

/// Platform charges a lock for a registration at a taken slot, so the refusal names the lock and
/// offers no resume of it.
#[tokio::test]
async fn should_offer_no_resume_of_a_lock_whose_slot_is_taken() {
    let tracking = Tracking::lock(
        Platform::proving(StoredAssetLockInfo::NotPresent),
        IdentityRegistration,
        ChainLocked,
    )
    .await;
    tracking.hold(another_identity()).await;

    assert_eq!(
        tracking.refusal_of(Registration).await,
        not_sent_beside(out_point())
    );
}

#[tokio::test]
async fn should_name_every_lock_that_blocks_and_hold_only_a_top_up_on_the_first_to_resume() {
    let recovered = other_out_point(0x01);
    for (funding_type, payment, delivery) in [
        (IdentityRegistration, Registration, PaymentDelivery::NotSent),
        (
            IdentityTopUpNotBound,
            top_up_of(&another_identity()),
            PaymentDelivery::LockHeld(out_point()),
        ),
    ] {
        let tracking = Tracking::lock(Platform::default(), funding_type, ChainLocked).await;
        tracking.record_recipient(another_identity().id()).await;
        let mut row = tracking.row().await;
        row.out_point = recovered;
        row.status = RecoveredFromChain;
        tracking.put_row(row).await;

        assert_eq!(
            tracking.refusal_of(payment).await,
            Some(Refusal {
                out_points: vec![recovered, out_point()],
                delivery,
            })
        );
    }
}

#[tokio::test]
async fn should_let_a_payment_pass_beside_an_acknowledged_lock_until_another_is_unfinished() {
    let tracking = Tracking::lock(Platform::default(), IdentityRegistration, ChainLocked).await;
    assert!(!tracking.listed().await[0].acknowledged);

    tracking.acknowledge_for(Registration).await;

    assert_eq!(tracking.refusal_of(Registration).await, None);
    // Still there to resume.
    assert!(tracking.listed().await[0].acknowledged);
    assert_eq!(tracking.row().await.status, ChainLocked);

    let next = other_out_point(0x90);
    tracking.also_track(next, None).await;
    assert_eq!(
        tracking.refusal_of(Registration).await,
        not_sent_beside(next)
    );
}

#[tokio::test]
async fn should_ask_about_an_acknowledged_lock_again_once_the_wallet_is_loaded_again() {
    let mut tracking = Tracking::lock(Platform::default(), IdentityRegistration, ChainLocked).await;
    tracking.acknowledge_for(Registration).await;

    tracking.load_again().await;

    assert_not_named(tracking.acknowledge(out_point()).await);
    assert!(!tracking.listed().await[0].acknowledged);
    assert_eq!(
        tracking.refusal_of(Registration).await,
        not_sent_beside(out_point())
    );
}

fn assert_not_named(answer: WalletResult<()>) {
    assert!(
        matches!(answer, Err(PlatformWalletError::UnfinishedAssetLockNotNamed(lock)) if lock == out_point()),
        "{answer:?}"
    );
}

/// The lock is rejected and built again for another identity while the warning is open.
#[tokio::test]
async fn should_not_take_the_answer_to_an_old_warning_for_a_lock_built_again_at_its_outpoint() {
    let tracking = Tracking::lock(Platform::default(), IdentityTopUpNotBound, Built).await;
    tracking.record_recipient(another_identity().id()).await;
    assert_eq!(
        tracking.refusal_of(top_up_of(&another_identity())).await,
        held_on(out_point())
    );
    tracking.build_again_for(&registered_identity()).await;

    assert_not_named(tracking.acknowledge(out_point()).await);

    assert!(!tracking.listed().await[0].acknowledged);
    // A warning about the new lock is another matter.
    tracking
        .acknowledge_for(top_up_of(&registered_identity()))
        .await;
    assert!(tracking.listed().await[0].acknowledged);
}

/// Rejection cleanup removes a lock, and a build for another identity can recreate its outpoint.
#[tokio::test]
async fn should_ask_about_a_lock_built_again_at_the_outpoint_of_an_acknowledged_one() {
    let tracking = Tracking::lock(Platform::default(), IdentityTopUpNotBound, Built).await;
    tracking.record_recipient(another_identity().id()).await;
    tracking
        .acknowledge_for(top_up_of(&another_identity()))
        .await;
    assert_eq!(
        tracking.refusal_of(top_up_of(&another_identity())).await,
        None
    );

    tracking.build_again_for(&registered_identity()).await;

    assert!(!tracking.listed().await[0].acknowledged);
    assert_eq!(
        tracking.refusal_of(top_up_of(&registered_identity())).await,
        held_on(out_point())
    );
}

#[tokio::test]
async fn should_acknowledge_only_an_unfinished_lock_that_a_refusal_can_name() {
    let tracking = Tracking::lock(Platform::default(), IdentityRegistration, ChainLocked).await;
    assert_not_named(tracking.acknowledge(out_point()).await);
    let unknown = other_out_point(0x90);
    assert!(matches!(
        tracking.acknowledge(unknown).await,
        Err(PlatformWalletError::AssetLockNotTracked(lock)) if lock == unknown
    ));

    let used = Tracking::lock(Platform::default(), IdentityTopUp, Consumed).await;
    assert!(matches!(
        used.acknowledge(out_point()).await,
        Err(PlatformWalletError::AssetLockAlreadyConsumed(lock)) if lock == out_point()
    ));

    let invitation = Tracking::lock(Platform::default(), IdentityInvitation, ChainLocked).await;
    assert!(matches!(
        invitation.acknowledge(out_point()).await,
        Err(PlatformWalletError::InvalidParameter(_))
    ));

    for refused in [tracking, used, invitation] {
        assert!(refused.wallet.identity().acknowledged_locks().is_empty());
    }
}
