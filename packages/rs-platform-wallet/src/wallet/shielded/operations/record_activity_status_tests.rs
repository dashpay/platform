use super::*;
use crate::{
    test_support::{fixtures, RecordingPersister},
    wallet::shielded::{
        activity::{ShieldedActivityEntry, ShieldedActivityKind, ShieldedDirection},
        store::InMemoryShieldedStore,
    },
};
use dpp::{
    shielded::SerializedAction,
    state_transition::{
        identity_top_up_from_shielded_pool_transition::v0::IdentityTopUpFromShieldedPoolTransitionV0,
        shielded_withdrawal_transition::v0::ShieldedWithdrawalTransitionV0,
        unshield_transition::v0::UnshieldTransitionV0,
    },
};

fn sub() -> SubwalletId {
    SubwalletId::new([0xCC; 32], 0)
}

fn captured_pending() -> ShieldedActivityEntry {
    ShieldedActivityEntry {
        direction: ShieldedDirection::In,
        fee: Some(10),
        note_cmxs: vec![[0x01; 32]],
        ..fixtures::outgoing([0xAA; 32], ShieldedActivityKind::Shield, 1_000)
    }
}

#[tokio::test]
async fn flip_does_not_clobber_scan_confirmed_row() {
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = sub();
    let pending = captured_pending();
    let scan_confirmed = with_status(&pending, ShieldedActivityStatus::Confirmed, Some(777));
    store
        .write()
        .await
        .save_activity(id, &scan_confirmed)
        .unwrap();

    record_activity_status(
        &store,
        None,
        id.wallet_id,
        id,
        &Some(pending),
        ShieldedActivityStatus::Failed,
        None,
    )
    .await;

    let stored = store
        .read()
        .await
        .get_activity_by_entry_id(id, &[0xAA; 32])
        .unwrap()
        .unwrap();
    assert_eq!(stored.status, ShieldedActivityStatus::Confirmed);
    assert_eq!(stored.block_height, Some(777));
}

#[tokio::test]
async fn flip_applies_when_row_is_still_pending() {
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = sub();
    let pending = captured_pending();
    store.write().await.save_activity(id, &pending).unwrap();

    record_activity_status(
        &store,
        None,
        id.wallet_id,
        id,
        &Some(pending),
        ShieldedActivityStatus::Confirmed,
        Some(900),
    )
    .await;

    let stored = store
        .read()
        .await
        .get_activity_by_entry_id(id, &[0xAA; 32])
        .unwrap()
        .unwrap();
    assert_eq!(stored.status, ShieldedActivityStatus::Confirmed);
    assert_eq!(stored.block_height, Some(900));
}

#[tokio::test]
async fn status_flip_by_id_flips_pending_to_failed() {
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = sub();
    let pending = captured_pending();
    store.write().await.save_activity(id, &pending).unwrap();

    record_activity_status_by_id(
        &store,
        None,
        id.wallet_id,
        id,
        &pending.id,
        ShieldedActivityStatus::Failed,
    )
    .await;

    let stored = store
        .read()
        .await
        .get_activity_by_entry_id(id, &pending.id)
        .unwrap()
        .unwrap();
    assert_eq!(stored.status, ShieldedActivityStatus::Failed);
}

/// Every status given to a row of every status, with and without a height: the row never goes back
/// to one that tells less, and the host is not told of one either.
#[tokio::test]
async fn should_only_move_a_row_forward() {
    use ShieldedActivityStatus::{Confirmed, Failed, Pending, Unknown};
    let given = [Pending, Unknown, Failed, Confirmed];
    let cases = [
        (Pending, [Pending, Unknown, Failed, Confirmed]),
        (Unknown, [Unknown, Unknown, Failed, Confirmed]),
        (Failed, [Failed, Failed, Failed, Confirmed]),
        (Confirmed, [Confirmed, Confirmed, Confirmed, Confirmed]),
    ];
    for (held, expected) in cases {
        for (status, expected) in given.into_iter().zip(expected) {
            for height in [None, Some(777)] {
                let id = sub();
                let host = Arc::new(RecordingPersister::new());
                let persister = WalletPersister::new(id.wallet_id, Arc::clone(&host) as _);
                let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
                let row = with_status(&captured_pending(), held, height);
                store.write().await.save_activity(id, &row).unwrap();

                let write = record_activity_status_by_id(
                    &store,
                    Some(&persister),
                    id.wallet_id,
                    id,
                    &row.id,
                    status,
                )
                .await;

                let context = format!("{status:?} given to {held:?} at {height:?}");
                assert_eq!(write, ActivityWrite::Recorded, "{context}");
                let rows = store.read().await.get_activity(id, 0, 10).unwrap();
                assert_eq!(rows, [with_status(&row, expected, None)], "{context}");
                for told in host.stored_changesets() {
                    let entries = &told.shielded.unwrap().activity_entries[&id];
                    assert_eq!(entries, &rows, "{context}");
                }
            }
        }
    }
}

#[tokio::test]
async fn status_flip_by_id_missing_entry_is_noop() {
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = sub();
    record_activity_status_by_id(
        &store,
        None,
        id.wallet_id,
        id,
        &[0xDE; 32],
        ShieldedActivityStatus::Failed,
    )
    .await;
    assert!(store
        .read()
        .await
        .get_activity_by_entry_id(id, &[0xDE; 32])
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn should_confirm_gross_spends_at_the_execution_fee() {
    let gross = 1_000_000_000;
    let actions = vec![
        SerializedAction {
            nullifier: [1; 32],
            rk: [2; 32],
            cmx: [3; 32],
            encrypted_note: vec![4; 216],
            cv_net: [5; 32],
            spend_auth_sig: [6; 64],
        };
        2
    ];
    let metadata = ResponseMetadata {
        protocol_version: PlatformVersion::latest().protocol_version,
        ..Default::default()
    };
    let execution = PlatformVersion::get(metadata.protocol_version).unwrap();
    let cases: [(ShieldedFeeKind, ShieldedActivityKind, StateTransition); 3] = [
        (
            ShieldedFeeKind::IdentityTopUp,
            ShieldedActivityKind::IdentityTopUp {
                identity_id: [7; 32],
            },
            IdentityTopUpFromShieldedPoolTransitionV0 {
                identity_id: [7; 32].into(),
                top_up_amount: gross,
                actions: actions.clone(),
                anchor: [8; 32],
                proof: vec![9; 1200],
                binding_signature: [10; 64],
            }
            .into(),
        ),
        (
            ShieldedFeeKind::Unshield,
            ShieldedActivityKind::Unshield,
            UnshieldTransitionV0 {
                output_address: PlatformAddress::P2pkh([7; 20]),
                unshielding_amount: gross,
                actions: actions.clone(),
                anchor: [8; 32],
                proof: vec![9; 1300],
                binding_signature: [10; 64],
            }
            .into(),
        ),
        (
            ShieldedFeeKind::Withdrawal,
            ShieldedActivityKind::Withdrawal,
            ShieldedWithdrawalTransitionV0 {
                output_script: CoreScript::new_p2pkh([7; 20]),
                unshielding_amount: gross,
                core_fee_per_byte: 1,
                pooling: Pooling::Never,
                actions,
                anchor: [8; 32],
                proof: vec![9; 1400],
                binding_signature: [10; 64],
            }
            .into(),
        ),
    ];
    for (kind, activity, st) in cases {
        let quoted = kind.compute(2, PlatformVersion::get(15).unwrap()).unwrap();
        let len = st.serialize_to_bytes().unwrap().len();
        let fee = kind.compute(2, execution).unwrap()
            + archive_fee(
                ArchiveBytes {
                    tx_bytes: len as u64,
                    declared_witness_bytes: 0,
                },
                execution,
            )
            .unwrap();
        assert!(fee > quoted);
        let pending = ShieldedActivityEntry {
            fee: Some(quoted),
            ..fixtures::outgoing([0xAA; 32], activity, gross - quoted)
        };
        for height in [None, Some(777)] {
            let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
            let id = sub();
            let row = match height {
                None => pending.clone(),
                Some(_) => with_status(&pending, ShieldedActivityStatus::Confirmed, height),
            };
            store.write().await.save_activity(id, &row).unwrap();
            let execution = ExecutionAmounts::from_result(&st, len, &metadata);
            confirm_unless_proved_failed(
                &store,
                None,
                id.wallet_id,
                id,
                &Some(pending.clone()),
                execution,
            )
            .await;
            let actual = store
                .read()
                .await
                .get_activity_by_entry_id(id, &pending.id)
                .unwrap()
                .unwrap();
            assert_eq!(actual.status, ShieldedActivityStatus::Confirmed);
            assert_eq!(actual.block_height, height);
            assert_eq!(
                (actual.amount, actual.fee),
                (gross - fee, Some(fee)),
                "{kind:?}"
            );
        }
    }
}
