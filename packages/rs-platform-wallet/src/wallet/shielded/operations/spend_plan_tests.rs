use super::identity_create_key_admission_tests::deprecated_address;
use super::*;
use crate::wallet::shielded::activity_recorder::{build_pending_entry, LiveEntryParams};
use crate::wallet::shielded::tip_payment_tests::output_with_memo;
use crate::wallet::shielded::{ShieldedActivityKind, ShieldedDirection};
use crate::{
    test_support::prelude::*, wallet::shielded::store::InMemoryShieldedStore, PaymentDelivery,
};
use dash_sdk::{
    platform::{types::epoch::EpochQuery, LimitQuery},
    query_types::ExtendedEpochInfos,
};
use dpp::block::extended_epoch_info::{v0::ExtendedEpochInfoV0, ExtendedEpochInfo};
use dpp::shielded::compute_minimum_shielded_fee;
use grovedb_commitment_tree::ProvingKey;
use std::sync::{OnceLock, Weak};
use std::task::{Context, Poll, Waker};

const NOTE: u64 = 100_000_000_000;
const WALLET_ID: WalletId = [0x71; 32];
const ID: SubwalletId = SubwalletId {
    wallet_id: WALLET_ID,
    account_index: 0,
};

struct UnreachableProver;
impl OrchardProver for UnreachableProver {
    fn proving_key(&self) -> &ProvingKey {
        panic!("nothing is proved")
    }
}

fn note(position: u8, value: u64) -> ShieldedNote {
    ShieldedNote {
        position: position.into(),
        ..fixtures::note([position; 32], [position; 32], value, vec![])
    }
}

fn sdk() -> Arc<dash_sdk::Sdk> {
    Arc::new(fixtures::latest_sdk())
}

#[tokio::test]
async fn should_refuse_an_unshield_to_an_address_type_its_version_lacks_before_selecting_notes() {
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::get(15).unwrap())
            .build()
            .unwrap(),
    );
    // The network accepts this type, but the SDK is pinned below activation.
    sdk.mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
        .unwrap();
    let store = store_with(&[]).await;
    let keys = fixtures::orchard_keys(&[0x42; 32], 0);
    let error = unshield_with_plan(
        &sdk,
        &store,
        &RecordedAnchorCache::new(),
        None,
        WALLET_ID,
        &keys,
        0,
        &PlatformAddress::P2pqkh([9; 32]),
        NOTE,
        &UnreachableProver,
        None,
    )
    .await
    .unwrap_err();
    assert_matches!(&error, PlatformWalletError::RefusedBeforeDispatch { source }
            if matches!(&**source, PlatformWalletError::ShieldedBuildError(message)
                if message.contains("protocol version 15 does not have")));
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(unspent(&store).await, 0);
}

async fn unshield_at(
    version: u32,
    verified: Option<u32>,
    store: &Arc<RwLock<InMemoryShieldedStore>>,
    to_address: &PlatformAddress,
) -> PlatformWalletError {
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::get(version).unwrap())
            .build()
            .unwrap(),
    );
    if let Some(network) = verified {
        sdk.mock_verified_protocol_version(network).unwrap();
    }
    unshield_on(&sdk, store, to_address).await
}

async fn unshield_on(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<InMemoryShieldedStore>>,
    to_address: &PlatformAddress,
) -> PlatformWalletError {
    unshield_with_plan(
        sdk,
        store,
        &RecordedAnchorCache::new(),
        None,
        WALLET_ID,
        &fixtures::orchard_keys(&[0x42; 32], 0),
        0,
        to_address,
        NOTE,
        &UnreachableProver,
        None,
    )
    .await
    .unwrap_err()
}

async fn cold_sdk_on_network_at(network: u32) -> Arc<dash_sdk::Sdk> {
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_initial_version(PlatformVersion::get(14).unwrap())
        .build()
        .unwrap();
    let epoch = ExtendedEpochInfo::from(ExtendedEpochInfoV0 {
        index: 0,
        first_block_time: 0,
        first_block_height: 0,
        first_core_block_height: 0,
        fee_multiplier_permille: 0,
        protocol_version: network,
    });
    let mut mock = sdk.mock();
    mock.set_response_protocol_version(network);
    mock.expect_fetch::<ExtendedEpochInfo, _>(
        LimitQuery {
            query: EpochQuery::genesis(),
            limit: Some(1),
            start_info: None,
        },
        Some(epoch.clone()),
    )
    .await
    .unwrap();
    mock.expect_fetch_many::<_, ExtendedEpochInfo, _, ExtendedEpochInfos>(
        LimitQuery {
            query: EpochQuery::ascending_from(0),
            limit: Some(2),
            start_info: None,
        },
        Some(ExtendedEpochInfos::from_iter([(0, Some(epoch))])),
    )
    .await
    .unwrap();
    drop(mock);
    Arc::new(sdk)
}

fn assert_inactive_unshield_address(
    refused: &PlatformWalletError,
    address: &PlatformAddress,
    network: u32,
) {
    let PlatformWalletError::ShieldedBuildError(message) = refused.dispatched_source() else {
        panic!("expected an inactive address refusal, got {refused:?}");
    };
    let expected =
        check_unshield_output_address(address, PlatformVersion::get(network).unwrap()).unwrap_err();
    assert_eq!(message, &expected.to_string());
    assert!(message.contains(address.type_name()));
    assert!(message.contains(&format!("protocol version {network} does not have")));
    assert!(message.contains(&format!(
        "protocol version {} or later",
        address.initial_protocol_version()
    )));
}

#[tokio::test]
async fn should_refresh_a_cold_sdk_before_checking_an_unplanned_post_quantum_unshield() {
    for address in [
        PlatformAddress::P2pqkh([9; 32]),
        PlatformAddress::P2pqsh([9; 32]),
    ] {
        let since = address.initial_protocol_version();
        for network in [PlatformVersion::latest().protocol_version, since - 1] {
            let sdk = cold_sdk_on_network_at(network).await;
            assert_eq!(sdk.protocol_version_number(), 14);
            // A real proved query advances the unpinned SDK. A mock version
            // alone cannot do that, so let its epoch responses advance it.
            let result = payout::unshield_version(&sdk, &address, None, || async {
                assert_eq!(sdk.refresh_protocol_version().await?, network);
                Ok(network)
            })
            .await;
            assert_eq!(sdk.protocol_version_number(), network);
            if network >= since {
                assert_eq!(result.unwrap().protocol_version, network);
            } else {
                let refused = result.unwrap_err();
                assert_inactive_unshield_address(&refused, &address, network);
                assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
            }
        }
    }
}

#[tokio::test]
async fn should_preserve_a_failed_unshield_version_lookup_before_reserving_any_notes() {
    let store = store_with(&[note(0, 10 * NOTE)]).await;
    let held = store.read().await;
    for address in [
        PlatformAddress::P2pkh([9; 20]),
        PlatformAddress::P2sh([9; 20]),
        PlatformAddress::P2pqkh([9; 32]),
        PlatformAddress::P2pqsh([9; 32]),
    ] {
        let cold = Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_initial_version(PlatformVersion::get(14).unwrap())
                .build()
                .unwrap(),
        );
        let mut spend = Box::pin(unshield_on(&cold, &store, &address));
        let Poll::Ready(refused) = spend.as_mut().poll(&mut Context::from_waker(Waker::noop()))
        else {
            panic!("unshield to {address} waited for the store without a verified answer");
        };
        assert_matches!(
            refused.dispatched_source(),
            PlatformWalletError::Sdk(dash_sdk::Error::Config(_))
        );
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
        assert_eq!(held.get_unspent_notes(ID).unwrap().len(), 1);
    }
}

#[tokio::test]
async fn should_refuse_an_unshield_to_a_deprecated_address_before_reserving_notes() {
    let latest = PlatformVersion::latest().protocol_version;
    for address in [
        PlatformAddress::P2pkh([9; 20]),
        PlatformAddress::P2sh([9; 20]),
    ] {
        // No note to select: a refusal made after the selection would name the missing funds.
        let store = store_with(&[]).await;

        let refused = unshield_at(latest, None, &store, &address).await;

        assert_eq!(deprecated_address(&refused), Some(&address), "{refused:?}");
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    }
}

#[tokio::test]
async fn should_refuse_an_unplanned_unshield_to_an_address_deprecated_by_either_version() {
    let latest = PlatformVersion::latest().protocol_version;
    let p2pkh = PlatformAddress::P2pkh([9; 20]);
    let p2sh = PlatformAddress::P2sh([9; 20]);
    for (pinned, network, address) in [
        (15, latest, p2pkh),
        (15, latest, p2sh),
        (latest, 15, p2pkh),
        (latest, 15, p2sh),
    ] {
        let store = store_with(&[note(0, 10 * NOTE)]).await;
        // Holding the read lock exposes even a reservation that would later be released.
        let held = store.read().await;
        let mut spend = Box::pin(unshield_at(pinned, Some(network), &store, &address));
        let Poll::Ready(refused) = spend.as_mut().poll(&mut Context::from_waker(Waker::noop()))
        else {
            panic!("unshield to {address} waited for the store to reserve notes");
        };

        assert_eq!(deprecated_address(&refused), Some(&address), "{refused:?}");
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
        assert_eq!(held.get_unspent_notes(ID).unwrap().len(), 1);
    }
}

#[tokio::test]
async fn should_recheck_an_older_observation_before_crediting_a_classical_address() {
    let build = PlatformVersion::get(15).unwrap();
    for address in [
        PlatformAddress::P2pkh([9; 20]),
        PlatformAddress::P2sh([9; 20]),
    ] {
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(build)
            .build()
            .unwrap();
        sdk.mock_verified_protocol_version(build.protocol_version)
            .unwrap();
        payout::unshield_version(&sdk, &address, None, || sdk.network_protocol_version_now())
            .await
            .expect("a classical destination is still credited at version 15");
        let refused = payout::unshield_version(&sdk, &address, None, || async {
            sdk.mock_verified_protocol_version(PlatformVersion::latest().protocol_version)?;
            sdk.network_protocol_version_now().await
        })
        .await
        .unwrap_err();
        assert_eq!(deprecated_address(&refused), Some(&address), "{refused:?}");
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    }
}

#[tokio::test]
async fn should_recheck_a_pre_activation_observation_before_a_post_quantum_unshield() {
    let latest = PlatformVersion::latest();
    let unconfirmed = sdk();
    let store = store_with(&[]).await;
    for address in [
        PlatformAddress::P2pqkh([9; 32]),
        PlatformAddress::P2pqsh([9; 32]),
    ] {
        let since = address.initial_protocol_version();
        unconfirmed
            .mock_verified_protocol_version(since - 1)
            .unwrap();
        let unavailable = payout::unshield_version(&unconfirmed, &address, None, || async {
            Err(dash_sdk::Error::Config("no fresh answer".into()))
        })
        .await
        .unwrap_err();
        assert_matches!(
            unavailable.dispatched_source(),
            PlatformWalletError::Sdk(dash_sdk::Error::Config(_))
        );
        assert_eq!(unavailable.payment_delivery(), PaymentDelivery::NotSent);

        let activated = sdk();
        activated.mock_verified_protocol_version(since - 1).unwrap();
        payout::unshield_version(&activated, &address, None, || async {
            activated.mock_verified_protocol_version(since)?;
            activated.network_protocol_version_now().await
        })
        .await
        .expect("a new proof of activation supersedes the earlier observation");

        let refused = unshield_at(latest.protocol_version, Some(since - 1), &store, &address).await;
        assert_inactive_unshield_address(&refused, &address, since - 1);
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    }
}

#[tokio::test]
async fn should_report_an_unsupported_version_learned_after_the_unshield_observation() {
    let latest = PlatformVersion::latest();
    let sdk = sdk();
    let address = PlatformAddress::P2pqkh([9; 32]);
    let observed = address.initial_protocol_version() - 1;
    let unsupported = latest.protocol_version + 1;
    sdk.mock_verified_protocol_version(observed).unwrap();

    let refused = payout::unshield_version(&sdk, &address, None, || async {
        sdk.mock_verified_protocol_version(unsupported)?;
        sdk.network_protocol_version_now().await
    })
    .await
    .unwrap_err();

    assert_matches!(&refused, PlatformWalletError::NetworkProtocolVersionUnsupported {
        network, ..
    } if *network == unsupported);
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
}

#[tokio::test]
async fn should_let_an_unshield_past_the_address_check_to_a_type_its_version_credits() {
    let latest = PlatformVersion::latest().protocol_version;
    for (version, address) in [
        (15, PlatformAddress::P2pkh([9; 20])),
        (15, PlatformAddress::P2sh([9; 20])),
        (latest, PlatformAddress::P2pqkh([9; 32])),
        (latest, PlatformAddress::P2pqsh([9; 32])),
    ] {
        let store = store_with(&[]).await;

        let error = unshield_at(version, Some(version), &store, &address).await;

        assert_matches!(
            &error,
            PlatformWalletError::ShieldedNoUnspentNotes
                | PlatformWalletError::ShieldedInsufficientBalance { .. },
            "{address} at {version} reaches the note selection"
        );
    }
}

async fn store_with(notes: &[ShieldedNote]) -> Arc<RwLock<InMemoryShieldedStore>> {
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    for note in notes {
        store.write().await.save_note(ID, note).unwrap();
    }
    store
}

async fn unspent(store: &Arc<RwLock<InMemoryShieldedStore>>) -> usize {
    store.read().await.get_unspent_notes(ID).unwrap().len()
}

async fn plan(store: &Arc<RwLock<InMemoryShieldedStore>>, amount: u64) -> ShieldedSpendPlan {
    plan_spend(
        &sdk(),
        store,
        WALLET_ID,
        0,
        ShieldedSpendKind::Transfer,
        ShieldedSpendAmount::Exact(amount),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn should_plan_five_notes_at_their_fee_without_reserving_them() {
    let store = store_with(&(0..6).map(|i| note(i, NOTE)).collect::<Vec<_>>()).await;

    let plan = plan(&store, 4 * NOTE + 1).await;

    assert_eq!(plan.note_count(), 5);
    assert_eq!(
        plan.fee,
        ShieldedFeeKind::Base
            .estimate(5, PlatformVersion::latest())
            .unwrap()
    );
    assert_eq!(unspent(&store).await, 6);
}

#[tokio::test]
async fn should_reserve_the_planned_notes_when_nothing_moved() {
    let store = store_with(&(0..6).map(|i| note(i, NOTE)).collect::<Vec<_>>()).await;
    let amount = 4 * NOTE + 1;
    let plan = plan(&store, amount).await;

    let (selected, total_input, fee, reservation) = reserve_unspent_notes(
        &sdk(),
        &store,
        ID,
        amount,
        ShieldedSpendKind::Transfer,
        Some(&plan.digest),
        PlatformVersion::latest(),
    )
    .await
    .unwrap();

    let mut nullifiers: Vec<[u8; 32]> = selected.iter().map(|n| n.nullifier).collect();
    nullifiers.sort_unstable();
    assert_eq!(
        (nullifiers, total_input, fee),
        (plan.nullifiers.clone(), plan.total_input, plan.fee)
    );
    assert_eq!(unspent(&store).await, 1);
    reservation.cancel().await;
}

/// A host tells which History row its payment became by the plan's nullifiers, so the row
/// recorded for the planned notes lists the same set.
#[tokio::test]
async fn should_record_the_planned_nullifiers_on_the_spends_history_row() {
    let keys = fixtures::orchard_keys(&[0x42; 64], 0);
    let store = store_with(&(0..6).map(|i| note(i, NOTE)).collect::<Vec<_>>()).await;
    let amount = 4 * NOTE + 1;
    let plan = plan(&store, amount).await;
    let (selected, _, fee, reservation) = reserve_unspent_notes(
        &sdk(),
        &store,
        ID,
        amount,
        ShieldedSpendKind::Transfer,
        Some(&plan.digest),
        PlatformVersion::latest(),
    )
    .await
    .unwrap();

    let actions = [output_with_memo(
        keys.default_address,
        Some(keys.viewing_keys().outgoing_viewing_key.clone()),
        amount,
        [0; 36],
    )];
    let row = build_pending_entry(
        &keys.viewing_keys(),
        LiveEntryParams {
            kind: ShieldedActivityKind::Sent,
            direction: ShieldedDirection::Out,
            amount,
            fee: Some(fee),
            counterparty: None,
            memo: None,
            actions: &actions,
            spent_notes: &selected,
        },
    )
    .expect("the wallet sees the output");

    let mut spent = row.spent_nullifiers;
    spent.sort_unstable();
    assert_eq!(spent, plan.nullifiers);
    reservation.cancel().await;
}

#[tokio::test]
async fn should_refuse_a_spend_of_a_transition_not_active_at_its_version_and_reserve_nothing() {
    let store = store_with(&[note(0, NOTE)]).await;
    let reserve_at = |version| {
        let store = store.clone();
        async move {
            reserve_unspent_notes(
                &sdk(),
                &store,
                ID,
                NOTE / 2,
                ShieldedSpendKind::IdentityTopUp,
                None,
                PlatformVersion::get(version).unwrap(),
            )
            .await
        }
    };

    let refused = reserve_at(13).await;
    assert!(
        matches!(refused, Err(PlatformWalletError::ShieldedBuildError(_))),
        "an identity top-up is not active at protocol 13, got {:?}",
        refused.map(|(selected, ..)| selected.len())
    );
    assert_eq!(unspent(&store).await, 1);

    let (_, _, _, reservation) = reserve_at(14).await.unwrap();
    assert_eq!(unspent(&store).await, 0);
    reservation.cancel().await;
}

#[tokio::test]
async fn should_refuse_a_plan_whose_notes_moved_and_reserve_nothing() {
    let amount = 4 * NOTE + 1;
    for change in ["added", "spent"] {
        let store = store_with(&(0..6).map(|i| note(i, NOTE)).collect::<Vec<_>>()).await;
        let plan = plan(&store, amount).await;
        match change {
            "added" => store
                .write()
                .await
                .save_note(ID, &note(9, 10 * NOTE))
                .unwrap(),
            _ => {
                store
                    .write()
                    .await
                    .mark_spent(ID, &plan.nullifiers[0])
                    .unwrap();
            }
        }
        let before = unspent(&store).await;

        let refused = reserve_unspent_notes(
            &sdk(),
            &store,
            ID,
            amount,
            ShieldedSpendKind::Transfer,
            Some(&plan.digest),
            PlatformVersion::latest(),
        )
        .await;

        assert!(
            matches!(
                refused,
                Err(PlatformWalletError::ShieldedPlanChanged { .. })
            ),
            "a note {change} after the plan must refuse it, got {:?}",
            refused.map(|(selected, ..)| selected.len())
        );
        assert_eq!(unspent(&store).await, before, "nothing reserved ({change})");
    }
}

#[tokio::test]
async fn should_run_a_transfer_against_its_plan_or_refuse_it_unbuilt() {
    let keys = fixtures::orchard_keys(&[0x42; 64], 0);
    let store = store_with(&(0..3).map(|i| note(i, NOTE)).collect::<Vec<_>>()).await;
    let amount = NOTE;
    let plan = plan(&store, amount).await;
    let transfer = |expected: [u8; 32]| {
        let (store, keys) = (Arc::clone(&store), &keys);
        async move {
            transfer_with_plan(
                &sdk(),
                &store,
                &RecordedAnchorCache::with_ttl(Duration::ZERO),
                None,
                WALLET_ID,
                keys,
                0,
                &keys.default_address,
                amount,
                [0; 36],
                &UnreachableProver,
                Some(&expected),
            )
            .await
        }
    };

    let held = transfer(plan.digest).await;
    assert_matches!(held, Err(PlatformWalletError::Sdk(_)));

    store
        .write()
        .await
        .save_note(ID, &note(9, 10 * NOTE))
        .unwrap();
    let moved = transfer(plan.digest).await;
    assert_matches!(moved, Err(PlatformWalletError::ShieldedPlanChanged { .. }));
    assert_eq!(unspent(&store).await, 4);
}

#[tokio::test]
async fn should_check_the_plan_at_the_spends_captured_protocol_version() {
    let captured = PlatformVersion::get(13).unwrap();
    let notes: Vec<ShieldedNote> = (0..6).map(|i| note(i, NOTE)).collect();
    let amount = 4 * NOTE + 1;
    assert_ne!(
        compute_minimum_shielded_fee(5, captured).unwrap(),
        compute_minimum_shielded_fee(5, sdk().version()).unwrap()
    );
    let store = store_with(&notes).await;
    let plan = super::super::note_selection::plan_spend(
        &notes,
        ShieldedSpendKind::Transfer,
        ShieldedSpendAmount::Exact(amount),
        captured,
    )
    .unwrap();

    let moved = reserve_unspent_notes(
        &sdk(),
        &store,
        ID,
        amount,
        ShieldedSpendKind::Transfer,
        Some(&plan.digest),
        captured,
    )
    .await;
    assert!(
        matches!(
            moved,
            Err(PlatformWalletError::ShieldedPlanChanged {
                fresh_selection: None
            })
        ),
        "the SDK moved past the captured version, got {:?}",
        moved.map(|(selected, ..)| selected.len())
    );
    assert_eq!(unspent(&store).await, 6);

    let pinned = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_version(captured)
            .build()
            .unwrap(),
    );
    let (_, _, fee, reservation) = reserve_unspent_notes(
        &pinned,
        &store,
        ID,
        amount,
        ShieldedSpendKind::Transfer,
        Some(&plan.digest),
        captured,
    )
    .await
    .unwrap();

    assert_eq!(fee, plan.fee);
    reservation.cancel().await;
}

#[tokio::test]
async fn should_refuse_a_plan_made_at_another_protocol_version_even_at_an_equal_fee() {
    let kind = ShieldedSpendKind::IdentityTopUp;
    let planned_at = PlatformVersion::get(14).unwrap();
    let spent_at = PlatformVersion::get(15).unwrap();
    assert_ne!(planned_at.protocol_version, spent_at.protocol_version);
    let notes: Vec<ShieldedNote> = (0..3).map(|i| note(i, NOTE)).collect();
    let store = store_with(&notes).await;
    let plan = super::super::note_selection::plan_spend(
        &notes,
        kind,
        ShieldedSpendAmount::Exact(NOTE),
        planned_at,
    )
    .unwrap();
    let at_spend = super::super::note_selection::plan_spend(
        &notes,
        kind,
        ShieldedSpendAmount::Exact(NOTE),
        spent_at,
    )
    .unwrap();
    assert_eq!(
        (at_spend.fee, &at_spend.nullifiers),
        (plan.fee, &plan.nullifiers)
    );

    let refused = reserve_unspent_notes(
        &Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_version(spent_at)
                .build()
                .unwrap(),
        ),
        &store,
        ID,
        NOTE,
        kind,
        Some(&plan.digest),
        spent_at,
    )
    .await;

    assert!(
        matches!(
            refused,
            Err(PlatformWalletError::ShieldedPlanChanged { .. })
        ),
        "got {:?}",
        refused.map(|(selected, ..)| selected.len())
    );
    assert_eq!(unspent(&store).await, 3);
}

#[tokio::test]
async fn should_quote_no_fresh_selection_when_notes_and_network_version_both_moved() {
    use std::task::{Context, Poll, Waker};

    let kind = ShieldedSpendKind::Transfer;
    let network = PlatformVersion::latest().protocol_version;
    assert_ne!(start_version(kind), network);
    let case = VersionMovesDuringAnchorFetch::serving_pinned(kind, start_version(kind)).await;
    let mut held = case.store.write().await;
    let mut reserving = Box::pin(reserve_unspent_notes(
        &case.sdk,
        &case.store,
        ID,
        NOTE,
        kind,
        Some(&case.plan.digest),
        PlatformVersion::get(start_version(kind)).unwrap(),
    ));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(reserving.as_mut().poll(&mut cx).is_pending());
    held.mark_spent(ID, &case.plan.nullifiers[0]).unwrap();
    held.save_note(ID, &note(9, 10 * NOTE)).unwrap();
    case.sdk.mock_verified_protocol_version(network).unwrap();
    drop(held);

    let Poll::Ready(refused) = reserving.as_mut().poll(&mut cx) else {
        panic!("the reservation finishes once the store is free");
    };

    assert!(
        matches!(
            refused,
            Err(PlatformWalletError::ShieldedPlanChanged {
                fresh_selection: None
            })
        ),
        "got {:?}",
        refused.map(|(selected, ..)| selected.len())
    );
    assert_eq!(
        case.store.read().await.get_unspent_notes(ID).unwrap().len(),
        1
    );
    let _ = std::fs::remove_file(&case.path);
}

#[test]
fn should_refuse_a_built_fee_other_than_the_planned_one() {
    let digest = [7; 32];
    ensure_built_fee(500, 500, 500, Some(&digest)).unwrap();
    ensure_built_fee(500, 500, 500, None).unwrap();
    assert_matches!(
        ensure_built_fee(510, 500, 500, Some(&digest)),
        Err(PlatformWalletError::ShieldedPlanChanged {
            fresh_selection: None
        })
    );
    assert_matches!(
        ensure_built_fee(510, 500, 500, None),
        Err(PlatformWalletError::ShieldedBuildError(_))
    );
    assert_matches!(
        ensure_built_fee(500, 500, 530, Some(&digest)),
        Err(PlatformWalletError::ShieldedPlanChanged {
            fresh_selection: None
        })
    );
    assert_matches!(
        ensure_built_fee(500, 500, 530, None),
        Err(PlatformWalletError::ShieldedBuildError(_))
    );
}

#[tokio::test]
async fn should_report_an_exhausted_selection_as_a_changed_plan() {
    let amount = 4 * NOTE + 1;
    for (left, unplanned) in [(0, "no unspent notes"), (2, "insufficient balance")] {
        let store = store_with(&(0..6).map(|i| note(i, NOTE)).collect::<Vec<_>>()).await;
        let plan = plan(&store, amount).await;
        for position in left..6u8 {
            store.write().await.mark_spent(ID, &[position; 32]).unwrap();
        }
        let reserve = |expected: Option<[u8; 32]>| {
            let store = Arc::clone(&store);
            async move {
                reserve_unspent_notes(
                    &sdk(),
                    &store,
                    ID,
                    amount,
                    ShieldedSpendKind::Transfer,
                    expected.as_ref(),
                    PlatformVersion::latest(),
                )
                .await
                .map(|(selected, ..)| selected.len())
            }
        };

        let planned = reserve(Some(plan.digest)).await;
        assert_matches!(
            planned,
            Err(PlatformWalletError::ShieldedPlanChanged { .. }),
            "{unplanned} with a plan: got {planned:?}"
        );
        let bare = reserve(None).await;
        assert_matches!(
            bare,
            Err(PlatformWalletError::ShieldedNoUnspentNotes
                | PlatformWalletError::ShieldedInsufficientBalance { .. }),
            "{unplanned} without a plan: got {bare:?}"
        );
    }
}

#[tokio::test]
async fn should_report_a_selection_that_no_longer_fits_one_transition_as_a_changed_plan() {
    let amount = 16 * NOTE;
    let mut notes = vec![note(0, 20 * NOTE)];
    notes.extend((1..=17).map(|i| note(i, NOTE)));
    let store = store_with(&notes).await;
    let plan = plan(&store, amount).await;
    store.write().await.mark_spent(ID, &[0; 32]).unwrap();
    let reserve = |expected: Option<[u8; 32]>| {
        let store = Arc::clone(&store);
        async move {
            reserve_unspent_notes(
                &sdk(),
                &store,
                ID,
                amount,
                ShieldedSpendKind::Transfer,
                expected.as_ref(),
                PlatformVersion::latest(),
            )
            .await
            .map(|(selected, ..)| selected.len())
        }
    };

    let planned = reserve(Some(plan.digest)).await;
    assert_matches!(
        planned,
        Err(PlatformWalletError::ShieldedPlanChanged { .. })
    );
    let message = planned.unwrap_err().to_string();
    assert!(
        !message.contains("0 notes") && message.contains("plan the spend again"),
        "no fresh selection is quoted as 0 notes for a fee of 0: {message}"
    );
    let bare = reserve(None).await;
    assert_matches!(
        bare,
        Err(PlatformWalletError::ShieldedSpendTooManyNotes {
            needed: 17,
            max: 16
        })
    );
}

#[tokio::test]
async fn should_run_a_public_identity_top_up_against_its_plan() {
    let keys = fixtures::orchard_keys(&[0x42; 64], 0);
    let store = store_with(&(0..3).map(|i| note(i, NOTE)).collect::<Vec<_>>()).await;
    let amount = NOTE;
    let plan = plan_spend(
        &sdk(),
        &store,
        WALLET_ID,
        0,
        ShieldedSpendKind::IdentityTopUp,
        ShieldedSpendAmount::Exact(amount),
    )
    .await
    .unwrap();
    let top_up = |expected: [u8; 32]| {
        let (store, keys) = (Arc::clone(&store), &keys);
        async move {
            identity_top_up_from_pool_with_plan(
                &sdk(),
                &store,
                &RecordedAnchorCache::with_ttl(Duration::ZERO),
                None,
                WALLET_ID,
                keys,
                0,
                Identifier::new([5; 32]),
                amount,
                &UnreachableProver,
                Some(&expected),
            )
            .await
        }
    };

    let held = top_up(plan.digest).await;
    assert_matches!(held, Err(PlatformWalletError::Sdk(_)));

    store
        .write()
        .await
        .save_note(ID, &note(9, 10 * NOTE))
        .unwrap();
    let moved = top_up(plan.digest).await;
    assert_matches!(moved, Err(PlatformWalletError::ShieldedPlanChanged { .. }));
    assert_eq!(unspent(&store).await, 4);
}

fn start_version(kind: ShieldedSpendKind) -> u32 {
    match kind {
        ShieldedSpendKind::IdentityTopUp => 14,
        _ => 13,
    }
}

fn assert_fee_moved_with_version(
    kind: ShieldedSpendKind,
    fee_at_newest: Credits,
    planned_fee: Credits,
    context: &str,
) {
    assert_ne!(
        fee_at_newest, planned_fee,
        "the fee moved ({kind:?}, {context})"
    );
}

/// A spend whose version check is the only thing in its way: one real note in a real
/// tree, a plan made at the kind's start version ([`start_version`]), and a mocked anchor
/// fetch whose answer moves the SDK to the newest version.
struct VersionMovesDuringAnchorFetch {
    sdk: Arc<dash_sdk::Sdk>,
    store: Arc<RwLock<crate::wallet::shielded::file_store::FileBackedShieldedStore>>,
    plan: ShieldedSpendPlan,
    path: std::path::PathBuf,
    anchor_cache: RecordedAnchorCache,
    anchor: [u8; 32],
}

impl VersionMovesDuringAnchorFetch {
    async fn new(kind: ShieldedSpendKind) -> Self {
        Self::serving(kind, PlatformVersion::latest().protocol_version).await
    }

    async fn serving(kind: ShieldedSpendKind, served: u32) -> Self {
        Self::serving_with(kind, served, false).await
    }

    async fn serving_pinned(kind: ShieldedSpendKind, served: u32) -> Self {
        Self::serving_with(kind, served, true).await
    }

    async fn serving_with(kind: ShieldedSpendKind, served: u32, pinned: bool) -> Self {
        use dash_sdk::query_types::{NoParamQuery, ShieldedAnchors};

        let path = select_recorded_spends_tests::temp_tree_path("version_moves");
        let mut store = fixtures::open_store(&path);
        let owned = select_recorded_spends_tests::real_note_worth(0, 10 * NOTE);
        store.append_commitment(&owned.cmx, true).unwrap();
        store.checkpoint_tree(1).unwrap();
        let anchor = store.tree_anchor().unwrap();
        store.save_note(ID, &owned).unwrap();
        let store = Arc::new(RwLock::new(store));

        let start = PlatformVersion::get(start_version(kind)).unwrap();
        // A mock response advances the build version alone. Model a proved
        // anchor response by advancing the unshield preflight's observation
        // with it, without keeping the SDK alive through its observer.
        let network = Arc::new(OnceLock::<Weak<dash_sdk::Sdk>>::new());
        let observed = Arc::clone(&network);
        let builder = dash_sdk::SdkBuilder::new_mock().with_protocol_version_observer(Arc::new(
            move |version| {
                if let Some(sdk) = observed.get().and_then(Weak::upgrade) {
                    sdk.mock_verified_protocol_version(version).unwrap();
                }
            },
        ));
        let mut sdk = if pinned {
            builder.with_version(start)
        } else {
            builder.with_initial_version(start)
        }
        .build()
        .unwrap();
        assert_eq!(sdk.protocol_version_number(), start.protocol_version);
        sdk.mock().set_response_protocol_version(served);
        sdk.mock()
            .expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(vec![anchor])))
            .await
            .unwrap();
        let sdk = Arc::new(sdk);
        if matches!(kind, ShieldedSpendKind::Unshield) {
            sdk.mock_verified_protocol_version(start.protocol_version)
                .unwrap();
            network.set(Arc::downgrade(&sdk)).unwrap();
        }
        let plan = plan_spend(
            &sdk,
            &store,
            WALLET_ID,
            0,
            kind,
            ShieldedSpendAmount::Exact(NOTE),
        )
        .await
        .unwrap();
        Self {
            sdk,
            store,
            plan,
            path,
            anchor_cache: RecordedAnchorCache::with_ttl(Duration::ZERO),
            anchor,
        }
    }

    async fn with_warm_cache(mut self) -> Self {
        let size = self.store.read().await.tree_size().unwrap();
        let anchor_cache = RecordedAnchorCache::new();
        let bound = anchor_cache.for_sdk(&self.sdk).unwrap();
        bound.insert(
            Arc::new([self.anchor].into_iter().collect()),
            bound.stamp(),
            size,
            1,
        );
        assert!(bound.get(size).is_some());
        self.anchor_cache = anchor_cache;
        self
    }

    async fn run(
        &self,
        kind: ShieldedSpendKind,
        expected_plan: Option<&[u8; 32]>,
    ) -> WalletResult<()> {
        self.run_with(kind, expected_plan, &UnreachableProver).await
    }

    fn move_version_now(sdk: &Arc<dash_sdk::Sdk>) {
        use dash_sdk::platform::fetch_current_no_parameters::FetchCurrent;
        use dash_sdk::query_types::ShieldedAnchors;

        std::thread::scope(|scope| {
            scope.spawn(|| {
                sdk.as_ref()
                    .clone()
                    .mock()
                    .set_response_protocol_version(PlatformVersion::latest().protocol_version);
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(ShieldedAnchors::fetch_current_with_metadata(sdk))
                    .unwrap();
            });
        });
        assert_eq!(
            sdk.protocol_version_number(),
            PlatformVersion::latest().protocol_version
        );
    }

    async fn run_with<P: OrchardProver>(
        &self,
        kind: ShieldedSpendKind,
        expected_plan: Option<&[u8; 32]>,
        prover: &P,
    ) -> WalletResult<()> {
        let keys = fixtures::orchard_keys(&[0x42; 32], 0);
        let (sdk, store) = (&self.sdk, &self.store);
        match kind {
            ShieldedSpendKind::Transfer => {
                transfer_with_plan(
                    sdk,
                    store,
                    &self.anchor_cache,
                    None,
                    WALLET_ID,
                    &keys,
                    0,
                    &keys.default_address,
                    NOTE,
                    [0; 36],
                    prover,
                    expected_plan,
                )
                .await
            }
            ShieldedSpendKind::Unshield => {
                unshield_with_plan(
                    sdk,
                    store,
                    &self.anchor_cache,
                    None,
                    WALLET_ID,
                    &keys,
                    0,
                    &PlatformAddress::P2pkh([9; 20]),
                    NOTE,
                    prover,
                    expected_plan,
                )
                .await
            }
            ShieldedSpendKind::Withdrawal { core_fee_per_byte } => {
                withdraw_with_plan(
                    sdk,
                    store,
                    &self.anchor_cache,
                    None,
                    WALLET_ID,
                    &keys,
                    0,
                    &dashcore::Address::dummy(Network::Testnet, 1),
                    NOTE,
                    core_fee_per_byte,
                    prover,
                    expected_plan,
                )
                .await
            }
            ShieldedSpendKind::IdentityTopUp => identity_top_up_from_pool_with_plan(
                sdk,
                store,
                &self.anchor_cache,
                None,
                WALLET_ID,
                &keys,
                0,
                Identifier::new([5; 32]),
                NOTE,
                prover,
                expected_plan,
            )
            .await
            .map(|_| ()),
        }
    }
}

#[tokio::test]
async fn should_refuse_a_spend_when_the_protocol_version_moved_during_the_anchor_fetch() {
    for kind in [
        ShieldedSpendKind::Transfer,
        ShieldedSpendKind::Unshield,
        ShieldedSpendKind::Withdrawal {
            core_fee_per_byte: 1,
        },
        ShieldedSpendKind::IdentityTopUp,
    ] {
        for planned in [true, false] {
            let case = VersionMovesDuringAnchorFetch::new(kind).await;
            let refused = case.run(kind, planned.then_some(&case.plan.digest)).await;

            assert_eq!(
                case.sdk.protocol_version_number(),
                PlatformVersion::latest().protocol_version,
                "the anchor fetch moved the version ({kind:?})"
            );
            let fresh = plan_spend(
                &case.sdk,
                &case.store,
                WALLET_ID,
                0,
                kind,
                ShieldedSpendAmount::Exact(NOTE),
            )
            .await
            .unwrap();
            assert_fee_moved_with_version(kind, fresh.fee, case.plan.fee, &format!("{kind:?}"));
            match (planned, &refused) {
                (true, Err(PlatformWalletError::ShieldedPlanChanged { fresh_selection })) => {
                    assert_eq!(
                        *fresh_selection, None,
                        "a moved version quotes no selection it did not make ({kind:?})"
                    )
                }
                (false, Err(error @ PlatformWalletError::RefusedBeforeDispatch { source })) => {
                    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
                    let message = source.to_string();
                    assert!(
                        message.contains(&start_version(kind).to_string())
                            && message
                                .contains(&PlatformVersion::latest().protocol_version.to_string()),
                        "the build error names both versions: {message}"
                    )
                }
                _ => panic!("{kind:?} planned={planned}: got {refused:?}"),
            }
            let guard = case.store.read().await;
            assert_eq!(
                guard.get_unspent_notes(ID).unwrap().len(),
                1,
                "the note is released ({kind:?})"
            );
            assert!(
                guard.get_activity_ids(ID).unwrap().is_empty(),
                "no activity row ({kind:?})"
            );
            drop(guard);
            let _ = std::fs::remove_file(&case.path);
        }
    }
}

#[tokio::test]
async fn should_fetch_the_anchor_set_for_a_plan_checked_spend_despite_a_warm_cache() {
    use dash_sdk::dapi_grpc::platform::v0::get_shielded_anchors_request::{
        self, GetShieldedAnchorsRequestV0,
    };
    use dash_sdk::dapi_grpc::platform::v0::GetShieldedAnchorsRequest;

    let anchors_request = GetShieldedAnchorsRequest {
        version: Some(get_shielded_anchors_request::Version::V0(
            GetShieldedAnchorsRequestV0 {
                prove: true,
                token_id: None,
            },
        )),
    };
    for kind in [
        ShieldedSpendKind::Transfer,
        ShieldedSpendKind::Unshield,
        ShieldedSpendKind::Withdrawal {
            core_fee_per_byte: 1,
        },
        ShieldedSpendKind::IdentityTopUp,
    ] {
        let case = VersionMovesDuringAnchorFetch::new(kind)
            .await
            .with_warm_cache()
            .await;
        let refused = case.run(kind, Some(&case.plan.digest)).await;

        assert_matches!(
            refused,
            Err(PlatformWalletError::ShieldedPlanChanged {
                fresh_selection: None
            }),
            "{kind:?}: got {refused:?}"
        );
        assert_eq!(
            (*case.sdk)
                .clone()
                .mock()
                .request_count(&anchors_request)
                .await,
            1,
            "the spend fetched the recorded set ({kind:?})"
        );
        assert_eq!(
            case.sdk.protocol_version_number(),
            PlatformVersion::latest().protocol_version,
            "the fetch taught the SDK the network's version ({kind:?})"
        );
        let guard = case.store.read().await;
        assert_eq!(
            guard.get_unspent_notes(ID).unwrap().len(),
            1,
            "the note is released ({kind:?})"
        );
        assert!(
            guard.get_activity_ids(ID).unwrap().is_empty(),
            "no activity row ({kind:?})"
        );
        drop(guard);
        let _ = std::fs::remove_file(&case.path);
    }
}

/// When, after the spend checked the version at the anchor, the SDK learns the newer one.
#[derive(Clone, Copy, Debug)]
enum LearnsVersion {
    WhileProving,
    WhileRecordingActivity,
    VerifiedNetworkWhileProving,
}

/// The real prover, which first does what `when` asks of the world.
struct VersionMovingProver {
    when: LearnsVersion,
    sdk: Arc<dash_sdk::Sdk>,
    store: Arc<RwLock<crate::wallet::shielded::file_store::FileBackedShieldedStore>>,
    held: std::sync::Mutex<
        Option<
            tokio::sync::OwnedRwLockWriteGuard<
                crate::wallet::shielded::file_store::FileBackedShieldedStore,
            >,
        >,
    >,
    key: &'static crate::wallet::shielded::prover::CachedOrchardProver,
}

impl OrchardProver for VersionMovingProver {
    fn proving_key(&self) -> &ProvingKey {
        match self.when {
            LearnsVersion::WhileProving => {
                VersionMovesDuringAnchorFetch::move_version_now(&self.sdk)
            }
            LearnsVersion::VerifiedNetworkWhileProving => self
                .sdk
                .mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
                .unwrap(),
            LearnsVersion::WhileRecordingActivity => {
                *self.held.lock().unwrap() = Some(
                    self.store
                        .clone()
                        .try_write_owned()
                        .expect("nobody holds the store while proving"),
                );
            }
        }
        OrchardProver::proving_key(&self.key)
    }
}

#[tokio::test]
async fn should_refuse_a_spend_when_the_protocol_version_moved_after_the_anchor_check() {
    let key: &'static crate::wallet::shielded::prover::CachedOrchardProver =
        Box::leak(Box::default());
    for when in [
        LearnsVersion::WhileProving,
        LearnsVersion::WhileRecordingActivity,
    ] {
        for kind in [
            ShieldedSpendKind::Transfer,
            ShieldedSpendKind::Unshield,
            ShieldedSpendKind::Withdrawal {
                core_fee_per_byte: 1,
            },
            ShieldedSpendKind::IdentityTopUp,
        ] {
            let case = VersionMovesDuringAnchorFetch::serving(kind, start_version(kind)).await;
            let prover = VersionMovingProver {
                when,
                sdk: case.sdk.clone(),
                store: case.store.clone(),
                held: std::sync::Mutex::new(None),
                key,
            };
            let mut spend = Box::pin(case.run_with(kind, Some(&case.plan.digest), &prover));
            let refused = match when {
                LearnsVersion::WhileProving | LearnsVersion::VerifiedNetworkWhileProving => {
                    spend.await
                }
                LearnsVersion::WhileRecordingActivity => {
                    loop {
                        let polled = std::future::poll_fn(|cx| {
                            std::task::Poll::Ready(spend.as_mut().poll(cx))
                        })
                        .await;
                        if let std::task::Poll::Ready(done) = polled {
                            panic!("{kind:?} was not parked on the store: {done:?}");
                        }
                        if prover.held.lock().unwrap().is_some() {
                            break;
                        }
                        tokio::task::yield_now().await;
                    }
                    VersionMovesDuringAnchorFetch::move_version_now(&case.sdk);
                    drop(prover.held.lock().unwrap().take());
                    spend.await
                }
            };

            assert_matches!(
                refused,
                Err(PlatformWalletError::ShieldedPlanChanged { .. }),
                "{when:?} {kind:?} is refused as a changed plan, got {refused:?}"
            );
            let fresh = plan_spend(
                &case.sdk,
                &case.store,
                WALLET_ID,
                0,
                kind,
                ShieldedSpendAmount::Exact(NOTE),
            )
            .await
            .unwrap();
            assert_fee_moved_with_version(
                kind,
                fresh.fee,
                case.plan.fee,
                &format!("{when:?} {kind:?}"),
            );
            match &refused {
                Err(PlatformWalletError::ShieldedPlanChanged { fresh_selection }) => {
                    assert_eq!(
                        *fresh_selection, None,
                        "a moved version quotes no selection it did not make \
                         ({when:?} {kind:?})"
                    )
                }
                other => panic!("{when:?} {kind:?}: got {other:?}"),
            }
            let guard = case.store.read().await;
            assert_eq!(
                guard.get_unspent_notes(ID).unwrap().len(),
                1,
                "the note is released ({when:?} {kind:?})"
            );
            assert!(
                guard
                    .get_activity(ID, 0, 10)
                    .unwrap()
                    .iter()
                    .all(|row| row.status != ShieldedActivityStatus::Pending),
                "no activity row reads in flight ({when:?} {kind:?})"
            );
            assert!(
                guard.pending_redrives(ID).unwrap().is_empty(),
                "no recovery record stays ({when:?} {kind:?})"
            );
            drop(guard);
            let _ = std::fs::remove_file(&case.path);
        }
    }
}

async fn assert_pinned_spend_refused(
    case: &VersionMovesDuringAnchorFetch,
    kind: ShieldedSpendKind,
    refused: WalletResult<()>,
) {
    let network = PlatformVersion::latest().protocol_version;
    let info = case.sdk.protocol_version_info();
    assert_eq!(info.verified_version, Some(network), "{kind:?}");
    assert_eq!(case.sdk.protocol_version_number(), start_version(kind));
    let at_network = super::super::note_selection::plan_spend(
        &[note(0, 10 * NOTE)],
        kind,
        ShieldedSpendAmount::Exact(NOTE),
        PlatformVersion::latest(),
    )
    .unwrap()
    .fee;
    assert_fee_moved_with_version(kind, at_network, case.plan.fee, &format!("{kind:?}"));
    match refused {
        Err(PlatformWalletError::ShieldedPlanChanged { fresh_selection }) => assert_eq!(
            fresh_selection, None,
            "a moved version quotes no selection it did not make ({kind:?})"
        ),
        other => panic!("{kind:?}: got {other:?}"),
    }
    let guard = case.store.read().await;
    assert_eq!(
        guard.get_unspent_notes(ID).unwrap().len(),
        1,
        "the note is released ({kind:?})"
    );
    assert!(
        guard
            .get_activity(ID, 0, 10)
            .unwrap()
            .iter()
            .all(|row| row.status != ShieldedActivityStatus::Pending),
        "no activity row reads in flight ({kind:?})"
    );
    assert!(
        guard.pending_redrives(ID).unwrap().is_empty(),
        "no recovery record ({kind:?})"
    );
}

const EVERY_SPEND_KIND: [ShieldedSpendKind; 4] = [
    ShieldedSpendKind::Transfer,
    ShieldedSpendKind::Unshield,
    ShieldedSpendKind::Withdrawal {
        core_fee_per_byte: 1,
    },
    ShieldedSpendKind::IdentityTopUp,
];

#[tokio::test]
async fn should_refuse_a_pinned_sdk_spend_whose_verified_network_version_differs() {
    for kind in EVERY_SPEND_KIND {
        let case = VersionMovesDuringAnchorFetch::serving_pinned(kind, start_version(kind)).await;
        case.sdk
            .mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
            .unwrap();

        let refused = case.run(kind, Some(&case.plan.digest)).await;

        assert_pinned_spend_refused(&case, kind, refused).await;
        let _ = std::fs::remove_file(&case.path);
    }
}

#[tokio::test]
async fn should_refuse_a_pinned_sdk_spend_when_the_network_version_is_verified_while_proving() {
    let key: &'static crate::wallet::shielded::prover::CachedOrchardProver =
        Box::leak(Box::default());
    for kind in EVERY_SPEND_KIND {
        let case = VersionMovesDuringAnchorFetch::serving_pinned(kind, start_version(kind)).await;
        let prover = VersionMovingProver {
            when: LearnsVersion::VerifiedNetworkWhileProving,
            sdk: case.sdk.clone(),
            store: case.store.clone(),
            held: std::sync::Mutex::new(None),
            key,
        };

        let refused = case.run_with(kind, Some(&case.plan.digest), &prover).await;

        assert_pinned_spend_refused(&case, kind, refused).await;
        let _ = std::fs::remove_file(&case.path);
    }
}

#[tokio::test]
async fn should_refuse_to_plan_with_a_pinned_sdk_whose_verified_network_version_differs() {
    let network = PlatformVersion::latest().protocol_version;
    let case = VersionMovesDuringAnchorFetch::serving_pinned(ShieldedSpendKind::Unshield, 13).await;
    case.sdk.mock_verified_protocol_version(network).unwrap();

    let planned = plan_spend(
        &case.sdk,
        &case.store,
        WALLET_ID,
        0,
        ShieldedSpendKind::Unshield,
        ShieldedSpendAmount::Exact(NOTE),
    )
    .await;

    assert_matches!(&planned, Err(PlatformWalletError::ShieldedBuildError(message))
            if message.contains("13") && message.contains(&network.to_string()));
    let _ = std::fs::remove_file(&case.path);
}

#[tokio::test]
async fn should_refuse_to_plan_when_the_verified_network_version_is_unsupported() {
    let unsupported = PlatformVersion::latest().protocol_version + 1;
    let case = VersionMovesDuringAnchorFetch::serving_pinned(ShieldedSpendKind::Unshield, 13).await;
    case.sdk
        .mock_verified_protocol_version(unsupported)
        .unwrap();

    let planned = plan_spend(
        &case.sdk,
        &case.store,
        WALLET_ID,
        0,
        ShieldedSpendKind::Unshield,
        ShieldedSpendAmount::Exact(NOTE),
    )
    .await;

    assert_matches!(
            &planned,
            Err(PlatformWalletError::NetworkProtocolVersionUnsupported {
                network,
                latest_supported,
            }) if *network == unsupported
                && *latest_supported == PlatformVersion::latest().protocol_version);
    let _ = std::fs::remove_file(&case.path);
}

#[tokio::test]
async fn should_refuse_to_plan_when_the_network_version_is_verified_during_the_store_read() {
    use std::task::{Context, Poll, Waker};

    let network = PlatformVersion::latest().protocol_version;
    let case = VersionMovesDuringAnchorFetch::serving_pinned(ShieldedSpendKind::Unshield, 13).await;
    let held = case.store.write().await;
    let mut planning = Box::pin(plan_spend(
        &case.sdk,
        &case.store,
        WALLET_ID,
        0,
        ShieldedSpendKind::Unshield,
        ShieldedSpendAmount::Exact(NOTE),
    ));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(planning.as_mut().poll(&mut cx).is_pending());
    case.sdk.mock_verified_protocol_version(network).unwrap();
    drop(held);

    let Poll::Ready(planned) = planning.as_mut().poll(&mut cx) else {
        panic!("planning finishes once the store is free");
    };
    assert_matches!(&planned, Err(PlatformWalletError::ShieldedBuildError(message))
            if message.contains("13") && message.contains(&network.to_string()));
    let _ = std::fs::remove_file(&case.path);
}

#[tokio::test]
async fn should_refuse_a_spend_when_the_verified_network_version_is_unsupported() {
    let unsupported = PlatformVersion::latest().protocol_version + 1;
    for planned in [true, false] {
        let case =
            VersionMovesDuringAnchorFetch::serving_pinned(ShieldedSpendKind::Unshield, 13).await;
        case.sdk
            .mock_verified_protocol_version(unsupported)
            .unwrap();

        let refused = case
            .run(
                ShieldedSpendKind::Unshield,
                planned.then_some(&case.plan.digest),
            )
            .await;

        assert_matches!(
                &refused,
                Err(PlatformWalletError::NetworkProtocolVersionUnsupported {
                    network,
                    latest_supported,
                }) if *network == unsupported
                    && *latest_supported == PlatformVersion::latest().protocol_version,
            "planned={planned}: got {refused:?}");
        assert_eq!(
            case.store.read().await.get_unspent_notes(ID).unwrap().len(),
            1
        );
        let _ = std::fs::remove_file(&case.path);
    }
}

#[tokio::test]
async fn should_refuse_every_spend_before_reserving_when_the_verified_network_version_is_unsupported(
) {
    use std::task::{Context, Poll, Waker};

    let unsupported = PlatformVersion::latest().protocol_version + 1;
    for kind in EVERY_SPEND_KIND {
        for planned in [true, false] {
            let case =
                VersionMovesDuringAnchorFetch::serving_pinned(kind, start_version(kind)).await;
            case.sdk
                .mock_verified_protocol_version(unsupported)
                .unwrap();
            let held = case.store.read().await;

            let mut spend = Box::pin(case.run(kind, planned.then_some(&case.plan.digest)));
            let Poll::Ready(refused) = spend.as_mut().poll(&mut Context::from_waker(Waker::noop()))
            else {
                panic!("{kind:?} planned={planned} waited for the store to reserve notes");
            };

            assert_matches!(
                    &refused,
                    Err(PlatformWalletError::NetworkProtocolVersionUnsupported {
                        network,
                        latest_supported,
                    }) if *network == unsupported
                        && *latest_supported == PlatformVersion::latest().protocol_version,
                "{kind:?} planned={planned}: got {refused:?}");
            assert_eq!(
                held.get_unspent_notes(ID).unwrap().len(),
                1,
                "nothing reserved ({kind:?} planned={planned})"
            );
            drop(spend);
            drop(held);
            let _ = std::fs::remove_file(&case.path);
        }
    }
}

#[tokio::test]
async fn should_refuse_every_spend_when_the_network_version_turns_unsupported_while_it_waits_for_the_store(
) {
    use std::task::{Context, Poll, Waker};

    let unsupported = PlatformVersion::latest().protocol_version + 1;
    for kind in EVERY_SPEND_KIND {
        for planned in [true, false] {
            let case =
                VersionMovesDuringAnchorFetch::serving_pinned(kind, start_version(kind)).await;
            let held = case.store.read().await;
            let mut spend = Box::pin(case.run(kind, planned.then_some(&case.plan.digest)));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(
                spend.as_mut().poll(&mut cx).is_pending(),
                "{kind:?} planned={planned} waits for the store"
            );
            case.sdk
                .mock_verified_protocol_version(unsupported)
                .unwrap();
            drop(held);

            let Poll::Ready(refused) = spend.as_mut().poll(&mut cx) else {
                panic!("{kind:?} planned={planned} went on to the anchor fetch");
            };
            assert_matches!(
                    &refused,
                    Err(PlatformWalletError::NetworkProtocolVersionUnsupported { network, .. })
                        if *network == unsupported,
                "{kind:?} planned={planned}: got {refused:?}");
            drop(spend);
            assert_eq!(
                case.store.read().await.get_unspent_notes(ID).unwrap().len(),
                1,
                "nothing reserved ({kind:?} planned={planned})"
            );
            let _ = std::fs::remove_file(&case.path);
        }
    }
}

#[tokio::test]
async fn should_refuse_an_unsupported_network_version_before_any_check_priced_at_the_sdk_version() {
    let unsupported = PlatformVersion::latest().protocol_version + 1;
    let is_unsupported = |result: &WalletResult<()>| {
        matches!(
            result,
            Err(PlatformWalletError::NetworkProtocolVersionUnsupported { network, .. })
                if *network == unsupported
        )
    };
    async fn withdraw_one_credit(
        case: &VersionMovesDuringAnchorFetch,
        plan: Option<&[u8; 32]>,
    ) -> WalletResult<()> {
        let keys = fixtures::orchard_keys(&[0x42; 32], 0);
        withdraw_with_plan(
            &case.sdk,
            &case.store,
            &RecordedAnchorCache::with_ttl(Duration::ZERO),
            None,
            WALLET_ID,
            &keys,
            0,
            &dashcore::Address::dummy(Network::Testnet, 1),
            1,
            1,
            &UnreachableProver,
            plan,
        )
        .await
    }
    let withdrawal = ShieldedSpendKind::Withdrawal {
        core_fee_per_byte: 1,
    };

    for planned in [true, false] {
        let case =
            VersionMovesDuringAnchorFetch::serving_pinned(withdrawal, start_version(withdrawal))
                .await;
        let digest = planned.then_some(case.plan.digest);
        let out_of_range = withdraw_one_credit(&case, digest.as_ref()).await;
        assert_matches!(
            out_of_range,
            Err(PlatformWalletError::ShieldedWithdrawalAmountOutOfRange { .. }),
            "planned={planned}: got {out_of_range:?}"
        );
        case.sdk
            .mock_verified_protocol_version(unsupported)
            .unwrap();
        let refused = withdraw_one_credit(&case, digest.as_ref()).await;
        assert!(
            is_unsupported(&refused),
            "planned={planned}: got {refused:?}"
        );
        let _ = std::fs::remove_file(&case.path);

        let case =
            VersionMovesDuringAnchorFetch::serving_pinned(ShieldedSpendKind::Transfer, 13).await;
        let digest = planned.then_some(case.plan.digest);
        let is_not_active = |result: &WalletResult<()>| {
            matches!(
                result,
                Err(PlatformWalletError::Sdk(
                    dash_sdk::Error::ProtocolVersionNotActive { .. }
                ))
            )
        };
        let inactive = case
            .run(ShieldedSpendKind::IdentityTopUp, digest.as_ref())
            .await;
        assert!(
            is_not_active(&inactive),
            "planned={planned}: got {inactive:?}"
        );
        assert_eq!(
            case.store.read().await.get_unspent_notes(ID).unwrap().len(),
            1,
            "nothing reserved (planned={planned})"
        );
        case.sdk
            .mock_verified_protocol_version(unsupported)
            .unwrap();
        let refused = case
            .run(ShieldedSpendKind::IdentityTopUp, digest.as_ref())
            .await;
        assert!(
            is_not_active(&refused),
            "planned={planned}: got {refused:?}"
        );
        assert_eq!(
            case.store.read().await.get_unspent_notes(ID).unwrap().len(),
            1,
            "nothing reserved (planned={planned})"
        );
        let _ = std::fs::remove_file(&case.path);

        let case = VersionMovesDuringAnchorFetch::serving_pinned(
            ShieldedSpendKind::IdentityTopUp,
            start_version(ShieldedSpendKind::IdentityTopUp),
        )
        .await;
        let digest = planned.then_some(case.plan.digest);
        case.sdk
            .mock_verified_protocol_version(unsupported)
            .unwrap();
        let refused = case
            .run(ShieldedSpendKind::IdentityTopUp, digest.as_ref())
            .await;
        assert!(
            is_unsupported(&refused),
            "planned={planned}: got {refused:?}"
        );
        let _ = std::fs::remove_file(&case.path);
    }
}

#[tokio::test]
async fn should_reserve_archive_p2sh_withdrawals_at_the_planned_fee() {
    let pv = PlatformVersion::latest();
    let sdk = sdk();
    let kind = ShieldedSpendKind::Withdrawal {
        core_fee_per_byte: 1,
    };
    let script = CoreScript::new_p2sh([3; 20]);
    for amount in [ShieldedSpendAmount::Exact(NOTE), ShieldedSpendAmount::Sweep] {
        let notes = [note(0, 10 * NOTE)];
        let store = store_with(&notes).await;
        let plan = note_selection::plan_withdrawal(&notes, &script, amount, 1, pv).unwrap();
        let standard = note_selection::plan_spend(&notes, kind, amount, pv).unwrap();
        assert_eq!(standard.fee, plan.fee + 13_500);
        assert_ne!(standard.digest, plan.digest);
        let (_, _, fee, reservation) = reserve_priced_spend(
            &sdk,
            &store,
            ID,
            plan.amount,
            kind,
            Some(note_selection::withdrawal_shape(&script, 1)),
            Some(&plan.digest),
            pv,
        )
        .await
        .unwrap();
        assert_eq!(plan.fee, fee);
        reservation.cancel().await;
    }
}

#[tokio::test]
async fn should_cancel_archive_document_creation_when_the_anchor_read_moves_the_version() {
    let case = VersionMovesDuringAnchorFetch::serving(
        ShieldedSpendKind::Transfer,
        PlatformVersion::latest().protocol_version,
    )
    .await;
    let error = private_document_create_from_pool_with_metadata(
        &case.sdk,
        &case.store,
        None,
        WALLET_ID,
        &fixtures::orchard_keys(&[0x42; 32], 0),
        0,
        PrivateDocumentAppend::ToType {
            data_contract_id: Identifier::default(),
            document_type_name: "note".to_string(),
            entries: vec![BinaryData::from(vec![1; 1024])],
        },
        PrivateDocumentPurpose::Entry,
        &PaymentStarted::default(),
        None,
        &UnreachableProver,
    )
    .await
    .unwrap_err();
    assert_eq!(
        case.sdk.protocol_version_number(),
        PlatformVersion::latest().protocol_version
    );
    assert_matches!(error.dispatched_source(), PlatformWalletError::ShieldedBuildError(message) if message.contains("version moved"));
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(
        case.store.read().await.get_unspent_notes(ID).unwrap().len(),
        1
    );
    let _ = std::fs::remove_file(&case.path);
}

#[tokio::test]
async fn should_cancel_a_confirmed_archive_plan_that_now_needs_seventeen_notes() {
    let pv = PlatformVersion::latest();
    let amount = 16 * NOTE;
    let notes = (0..17).map(|i| note(i, NOTE)).collect::<Vec<_>>();
    let store = store_with(&notes).await;
    for kind in [
        ShieldedSpendKind::Unshield,
        ShieldedSpendKind::Withdrawal {
            core_fee_per_byte: 1,
        },
    ] {
        let plan = note_selection::plan_spend(
            &[note(20, 20 * NOTE)],
            kind,
            ShieldedSpendAmount::Exact(amount),
            pv,
        )
        .unwrap();
        let result =
            reserve_unspent_notes(&sdk(), &store, ID, amount, kind, Some(&plan.digest), pv).await;
        assert_matches!(
            result.map(|_| ()),
            Err(PlatformWalletError::ShieldedPlanChanged {
                fresh_selection: None
            })
        );
        assert_eq!(unspent(&store).await, notes.len());
    }
}

#[tokio::test]
async fn should_plan_a_spend_at_the_network_s_version_before_any_other_proved_read() {
    let latest = PlatformVersion::latest();
    let store = store_with(&[note(0, 10 * NOTE)]).await;
    let plan_on = |sdk: Arc<dash_sdk::Sdk>| {
        let store = &store;
        async move {
            plan_spend(
                &sdk,
                store,
                WALLET_ID,
                0,
                ShieldedSpendKind::Unshield,
                ShieldedSpendAmount::Exact(NOTE),
            )
            .await
            .unwrap()
        }
    };

    let behind = fixtures::sdk_behind_its_network(14, latest.protocol_version).await;
    let planned = plan_on(Arc::new(behind)).await;

    assert_eq!(planned, plan_on(Arc::new(fixtures::latest_sdk())).await);
}

/// The user's case: the only large note of the account pays for a request a node refused, and is
/// held. The next payment says so, planned or not, instead of reading as a nearly empty wallet.
#[tokio::test]
async fn should_say_that_a_payment_holds_the_credits_the_free_notes_lack() {
    let sdk = crate::test_support::fixtures::mock_sdk();
    let store = Arc::new(RwLock::new(
        crate::wallet::shielded::store::InMemoryShieldedStore::new(),
    ));
    let wallet_id = [0x4A; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let (small, large) = (12_168_000, 199_777_000_000);
    {
        let mut store = store.write().await;
        for (n, value) in [(1u8, small), (2, large)] {
            store
                .save_note(
                    id,
                    &ShieldedNote {
                        position: u64::from(n),
                        ..crate::test_support::fixtures::note([n; 32], [n; 32], value, vec![])
                    },
                )
                .unwrap();
        }
        store.mark_pending(id, &[2; 32]).unwrap();
    }
    let reserve = |amount| {
        let (store, version) = (Arc::clone(&store), sdk.version());
        async move {
            reserve_notes_covering(&store, id, amount, 2, ShieldedFeeKind::Base, version)
                .await
                .map(drop)
                .unwrap_err()
        }
    };
    let plan = |amount| {
        plan_spend(
            &sdk,
            &store,
            wallet_id,
            0,
            ShieldedSpendKind::Transfer,
            ShieldedSpendAmount::Exact(amount),
        )
    };

    for refusal in [reserve(small).await, plan(small).await.unwrap_err()] {
        assert_matches!(
            refusal,
            PlatformWalletError::ShieldedBalanceHeld {
                available,
                held,
                required: Some(required),
            } if available == small && held == large && required > small
        );
    }

    store.write().await.mark_pending(id, &[1; 32]).unwrap();
    for refusal in [reserve(small).await, plan(small).await.unwrap_err()] {
        assert_matches!(
            refusal,
            PlatformWalletError::ShieldedBalanceHeld {
                available: 0,
                held,
                required: None,
            } if held == small + large
        );
    }

    {
        let mut store = store.write().await;
        store.clear_pending(id, &[1; 32]).unwrap();
        store.mark_spent(id, &[2; 32]).unwrap();
    }
    for refusal in [reserve(small).await, plan(small).await.unwrap_err()] {
        assert_matches!(
            refusal,
            PlatformWalletError::ShieldedInsufficientBalance { available, .. }
                if available == small,
            "nothing is held any more"
        );
    }
}

#[test]
fn should_name_the_held_credits_in_the_text_of_the_refusal() {
    let text = |required| {
        PlatformWalletError::ShieldedBalanceHeld {
            available: 1,
            held: 3,
            required,
        }
        .to_string()
    };
    assert!(text(Some(2))
        .starts_with("Insufficient shielded balance: available 1, required 2; 3 more is held"));
    assert!(text(None).starts_with("Insufficient shielded balance: available 1; 3 more is held"));
}
