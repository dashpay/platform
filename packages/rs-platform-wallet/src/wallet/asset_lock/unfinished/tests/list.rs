use super::*;
use AssetLockFundingType::{AssetLockAddressTopUp, AssetLockShieldedAddressTopUp};
use AssetLockStatus::{DrainCompleted, Refunded};
use UnfinishedLockAction::{
    AssignRecipient, LoadIdentity, RegisterIdentity, RegistrationSlotTaken, TopUpIdentity,
};

const EVERY_LOCK_ANSWERED: UnfinishedLocksRefresh = UnfinishedLocksRefresh {
    read_failed: 0,
    not_served: 0,
};

/// An identity other than the one the lock at [`out_point`] registers.
fn another_identity() -> Identity {
    fixtures::identity(Identifier::from([0x55; 32]), Default::default())
}

fn other_out_point(tag: u8) -> OutPoint {
    OutPoint::new(Txid::from([tag; 32]), 0)
}

impl Tracking {
    async fn listed(&self) -> Vec<UnfinishedLock> {
        self.wallet.identity().unfinished_locks().await.unwrap()
    }

    async fn listed_action(&self) -> Option<UnfinishedLockAction> {
        self.listed().await.first().map(|lock| lock.action)
    }

    async fn refresh(&self) -> UnfinishedLocksRefresh {
        self.wallet
            .identity()
            .refresh_unfinished_locks()
            .await
            .unwrap()
    }

    /// Track a second lock like the one at [`out_point`], for which Platform answers `state`, or
    /// gives no answer.
    async fn also_track(&self, out_point: OutPoint, state: Option<StoredAssetLockInfo>) {
        let mut row = self.row().await;
        row.out_point = out_point;
        self.put_row(row).await;
        if let Some(state) = state {
            let mut sdk = self.wallet.sdk().clone();
            sdk.mock()
                .expect_fetch(out_point, Some(state))
                .await
                .unwrap();
        }
    }
}

#[tokio::test]
async fn should_list_every_identity_lock_that_is_not_consumed() {
    for status in [
        Built,
        Broadcast,
        InstantSendLocked,
        ChainLocked,
        RecoveredFromChain,
    ] {
        for (funding_type, action) in [
            (
                IdentityRegistration,
                RegisterIdentity {
                    identity_index: SLOT,
                },
            ),
            (
                IdentityTopUp,
                LoadIdentity {
                    identity_index: SLOT,
                },
            ),
            (IdentityTopUpNotBound, AssignRecipient),
        ] {
            let tracking = Tracking::lock(Platform::default(), funding_type, status.clone()).await;

            assert_eq!(
                tracking.listed().await,
                [UnfinishedLock {
                    out_point: out_point(),
                    funding_type,
                    status: status.clone(),
                    amount_duffs: 1_000_000,
                    action,
                }]
            );
        }
    }
}

#[tokio::test]
async fn should_list_no_consumed_lock_and_none_that_funds_no_identity_directly() {
    for (funding_type, status) in [
        (IdentityRegistration, Consumed),
        (IdentityTopUp, Consumed),
        (IdentityTopUpNotBound, DrainCompleted),
        (IdentityTopUpNotBound, Refunded),
        (IdentityInvitation, ChainLocked),
        (AssetLockAddressTopUp, ChainLocked),
        (AssetLockShieldedAddressTopUp, ChainLocked),
    ] {
        let tracking = Tracking::lock(Platform::default(), funding_type, status.clone()).await;

        assert_eq!(
            tracking.listed().await,
            [],
            "{funding_type:?} at {status:?}"
        );
    }
}

#[tokio::test]
async fn should_not_offer_a_registration_at_a_slot_that_holds_an_identity() {
    let tracking = Tracking::lock(Platform::default(), IdentityRegistration, ChainLocked).await;
    tracking.hold(another_identity()).await;

    assert_eq!(
        tracking.listed_action().await,
        Some(RegistrationSlotTaken {
            identity_index: SLOT
        })
    );
}

/// Its resume returns that identity and stores it, whatever holds the slot: a lock rebuilt from the
/// chain records slot 0 for an identity of any slot.
#[tokio::test]
async fn should_offer_the_resume_of_a_lock_whose_own_identity_the_wallet_holds() {
    let resume = Some(RegisterIdentity {
        identity_index: SLOT,
    });
    let at_its_slot = Tracking::lock(Platform::default(), IdentityRegistration, ChainLocked).await;
    at_its_slot.hold(registered_identity()).await;
    assert_eq!(at_its_slot.listed_action().await, resume);

    let elsewhere = Tracking::lock(
        Platform::default(),
        IdentityRegistration,
        RecoveredFromChain,
    )
    .await;
    elsewhere.hold(another_identity()).await;
    elsewhere.hold_at(registered_identity(), SLOT + 1).await;
    assert_eq!(elsewhere.listed_action().await, resume);
}

#[tokio::test]
async fn should_offer_a_free_slot_for_a_registration_lock_whose_slot_is_not_known() {
    // The second as a build before the unknown slot recorded it, with another identity there.
    for recorded in [UNKNOWN_REGISTRATION_SLOT, 0] {
        let tracking = Tracking::lock(
            Platform::default(),
            IdentityRegistration,
            RecoveredFromChain,
        )
        .await;
        tracking.record_slot(recorded).await;
        assert_eq!(
            tracking.listed_action().await,
            Some(RegisterIdentity { identity_index: 0 })
        );

        tracking.hold_at(another_identity(), 0).await;
        // Another lock is for slot 1.
        let mut other = tracking.row().await;
        other.out_point = other_out_point(0x72);
        other.identity_index = 1;
        tracking.put_row(other).await;
        let offered = Some(RegisterIdentity { identity_index: 2 });
        assert_eq!(tracking.listed_action().await, offered);

        // The snapshot the hosts resume from names the same slot.
        let (manager, wallet_id) = (Arc::clone(&tracking.manager), tracking.wallet.wallet_id());
        let shown: Vec<_> =
            tokio::task::spawn_blocking(move || manager.tracked_asset_locks_blocking(&wallet_id))
                .await
                .unwrap()
                .into_iter()
                .map(|lock| (lock.outpoint, lock.registration_index))
                .collect();
        assert_eq!(shown, [(out_point(), 2), (other_out_point(0x72), 1)]);

        tracking.hold(registered_identity()).await;
        assert_eq!(
            tracking.listed_action().await,
            Some(RegisterIdentity {
                identity_index: if recorded == 0 { 0 } else { SLOT }
            })
        );
    }
}

#[tokio::test]
async fn should_name_the_identity_a_top_up_lock_pays() {
    let bound = Tracking::lock(Platform::default(), IdentityTopUp, ChainLocked).await;
    bound.hold(another_identity()).await;
    assert_eq!(
        bound.listed_action().await,
        Some(TopUpIdentity {
            identity_id: another_identity().id()
        })
    );

    // The recorded identity, not the one at the slot an unbound lock does not have.
    let recorded = Identifier::from([0x66; 32]);
    let unbound = Tracking::lock(Platform::default(), IdentityTopUpNotBound, ChainLocked).await;
    unbound.hold(another_identity()).await;
    let mut row = unbound.row().await;
    row.identity_recipient = Some(recorded);
    unbound.put_row(row).await;
    assert_eq!(
        unbound.listed_action().await,
        Some(TopUpIdentity {
            identity_id: recorded
        })
    );
}

#[tokio::test]
async fn should_drop_a_used_top_up_lock_from_the_list_on_a_refresh() {
    for funding_type in [IdentityTopUp, IdentityTopUpNotBound] {
        let tracking = Tracking::lock(
            Platform::proving(StoredAssetLockInfo::FullyConsumed),
            funding_type,
            ChainLocked,
        )
        .await;

        assert_eq!(tracking.refresh().await, EVERY_LOCK_ANSWERED);

        assert_eq!(tracking.listed().await, []);
        assert_eq!(tracking.committed_statuses(), [Consumed]);
    }
}

#[tokio::test]
async fn should_keep_a_lock_that_holds_value_and_repair_its_recovered_status_on_a_refresh() {
    for state in [StoredAssetLockInfo::NotPresent, partially_consumed()] {
        let tracking = Tracking::lock(
            Platform::proving(state),
            IdentityRegistration,
            RecoveredFromChain,
        )
        .await;

        assert_eq!(tracking.refresh().await, EVERY_LOCK_ANSWERED);

        assert_eq!(tracking.listed().await[0].status, ChainLocked);
        assert_eq!(tracking.committed_statuses(), [ChainLocked]);
    }
}

/// Without the seed a refresh cannot take the identity in, so it leaves the lock to the resume,
/// which still does.
#[tokio::test]
async fn should_leave_a_used_registration_lock_for_the_resume_that_takes_its_identity_in() {
    let tracking = Tracking::lock(
        Platform::proving(StoredAssetLockInfo::FullyConsumed)
            .with_identity(Some(registered_identity())),
        IdentityRegistration,
        ChainLocked,
    )
    .await;

    assert_eq!(tracking.refresh().await, EVERY_LOCK_ANSWERED);

    assert_eq!(tracking.held_at_the_slot().await, None);
    assert_eq!(
        tracking.listed_action().await,
        Some(RegisterIdentity {
            identity_index: SLOT
        })
    );
    assert!(tracking.committed_statuses().is_empty());

    assert_eq!(tracking.reconcile().await, adopted());
    assert_eq!(tracking.listed().await, []);
}

#[tokio::test]
async fn should_drop_a_used_registration_lock_on_a_refresh_when_no_resume_can_take_an_identity_in()
{
    // Its identity is here already; another one is in its slot; it registered none.
    for (identity, held) in [
        (Some(registered_identity()), Some(registered_identity())),
        (Some(registered_identity()), Some(another_identity())),
        (None, None),
    ] {
        let tracking = Tracking::lock(
            Platform::proving(StoredAssetLockInfo::FullyConsumed).with_identity(identity),
            IdentityRegistration,
            RecoveredFromChain,
        )
        .await;
        let held_id = held.as_ref().map(|identity| identity.id());
        if let Some(held) = held {
            tracking.hold(held).await;
        }

        assert_eq!(tracking.refresh().await, EVERY_LOCK_ANSWERED);

        assert_eq!(tracking.listed().await, [], "{held_id:?}");
        assert_eq!(tracking.committed_statuses(), [Consumed]);
        assert_eq!(tracking.held_at_the_slot().await, held_id);
    }
}

#[tokio::test]
async fn should_count_a_lock_whose_read_fails_and_leave_it_as_it_is() {
    for (platform, funding_type) in [
        (Platform::default(), IdentityTopUp),
        (Platform::default(), IdentityRegistration),
        // Used, and the read of its identity fails.
        (
            Platform::proving(StoredAssetLockInfo::FullyConsumed),
            IdentityRegistration,
        ),
    ] {
        let tracking = Tracking::lock(platform, funding_type, RecoveredFromChain).await;
        let before = tracking.listed().await;

        assert_eq!(
            tracking.refresh().await,
            UnfinishedLocksRefresh {
                read_failed: 1,
                not_served: 0
            }
        );

        assert_eq!(tracking.listed().await, before);
        assert!(tracking.committed_statuses().is_empty());
    }
}

/// A lock that cannot be read keeps none of the others from their answer, wherever it is in the
/// list.
#[tokio::test]
async fn should_settle_every_answered_lock_next_to_one_whose_read_fails() {
    let tracking = Tracking::lock(Platform::default(), IdentityTopUp, ChainLocked).await;
    for tag in 0..20 {
        tracking
            .also_track(
                other_out_point(0x68 + tag),
                Some(StoredAssetLockInfo::FullyConsumed),
            )
            .await;
    }
    tracking
        .also_track(other_out_point(0x90), Some(StoredAssetLockInfo::NotPresent))
        .await;

    assert_eq!(
        tracking.refresh().await,
        UnfinishedLocksRefresh {
            read_failed: 1,
            not_served: 0
        }
    );

    let left: BTreeSet<_> = tracking
        .listed()
        .await
        .into_iter()
        .map(|lock| lock.out_point)
        .collect();
    assert_eq!(left, BTreeSet::from([out_point(), other_out_point(0x90)]));
}

#[tokio::test]
async fn should_count_a_read_no_node_answers_as_failed() {
    let (refusing, _port) = test_sdks::cold_sdk_refusing_connections();
    for sdk in [refusing, test_sdks::sdk_without_addresses()] {
        let tracking = Tracking::lock_on(sdk, IdentityTopUp, RecoveredFromChain).await;

        assert_eq!(
            tracking.refresh().await,
            UnfinishedLocksRefresh {
                read_failed: 1,
                not_served: 0
            }
        );
        assert_eq!(tracking.row().await.status, RecoveredFromChain);
    }
}

#[tokio::test]
async fn should_count_a_lock_the_network_does_not_serve_the_read_of() {
    let tracking = Tracking::lock_on(
        test_sdks::sdk_pinned_at(15),
        IdentityTopUp,
        RecoveredFromChain,
    )
    .await;

    assert_eq!(
        tracking.refresh().await,
        UnfinishedLocksRefresh {
            read_failed: 0,
            not_served: 1
        }
    );
    assert_eq!(tracking.listed().await[0].status, RecoveredFromChain);
}

#[tokio::test]
async fn should_settle_a_registration_lock_by_its_identity_without_a_seed_or_the_outpoint_read() {
    let without_identity = Tracking::lock(
        Platform::default().with_identity(None),
        IdentityRegistration,
        RecoveredFromChain,
    )
    .await;
    assert_eq!(
        without_identity
            .settle_without_seed(OutpointRead::NotServed)
            .await,
        LockReconciliation::NotServed
    );
    assert_eq!(without_identity.row().await.status, RecoveredFromChain);

    let with_identity = Tracking::lock(
        Platform::default().with_identity(Some(registered_identity())),
        IdentityRegistration,
        RecoveredFromChain,
    )
    .await;
    with_identity.hold(registered_identity()).await;
    assert_eq!(
        with_identity
            .settle_without_seed(OutpointRead::NotServed)
            .await,
        USED_BY_NO_IDENTITY
    );
    assert_eq!(with_identity.row().await.status, Consumed);
}

#[tokio::test]
async fn should_refuse_to_list_the_locks_of_a_removed_wallet() {
    let tracking = Tracking::lock(Platform::default(), IdentityTopUp, ChainLocked).await;
    let identity = tracking.wallet.identity().clone();
    tracking
        .manager
        .remove_wallet(&tracking.wallet.wallet_id())
        .await
        .unwrap();

    assert!(identity.unfinished_locks().await.is_err());
    assert!(identity.refresh_unfinished_locks().await.is_err());
}
