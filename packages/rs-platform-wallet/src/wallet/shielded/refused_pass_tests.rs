//! A spend that landed, in a pass whose changeset the host refused: the sweep of unresolvable
//! pending rows must not fail it after a restart (dashpay/platform#7321 review).
//!
//! The scan that sees the spend drops its saved record and confirms its row in memory. A refused
//! changeset is not sent again (one refused only for now, not before a restart takes it), and the
//! next pass hands the host a scan position past the spend. So after a restart the host still holds
//! the row Pending and the note unspent, and no scan reads the spend's block again: positions are
//! read from the start of a 2048-note chunk, and the spend's is over.

use crate::test_support::prelude::*;
use std::sync::Arc;

use dpp::{
    serialization::PlatformSerializable,
    shielded::SerializedAction,
    state_transition::{
        shielded_transfer_transition::v0::ShieldedTransferTransitionV0, StateTransition,
    },
};
use grovedb_commitment_tree::ExtractedNoteCommitment;
use tokio_util::sync::CancellationToken;

use super::{
    activity::{compute_activity_id, ShieldedActivityEntry, ShieldedActivityKind},
    activity_recorder::changeset_for_entry,
    cancelled_scan_tests::{
        chunked_pool_at, coordinator_at, note_parts_spending, opaque_note, owned_note, tree_path,
        viewing_keys, PartlyWritten, RecordingPersistence, WALLET,
    },
    NetworkShieldedCoordinator, ShieldedActivityStatus, ShieldedStore, SubwalletId,
};
use crate::changeset::ShieldedChangeSet;

const SPENT_VALUE: u64 = 1_000;
const CHANGE_VALUE: u64 = 400;

async fn status_of(
    coordinator: &NetworkShieldedCoordinator,
    entry_id: &[u8; 32],
) -> ShieldedActivityStatus {
    coordinator
        .store()
        .read()
        .await
        .get_activity_by_entry_id(SubwalletId::new(WALLET, 0), entry_id)
        .unwrap()
        .unwrap()
        .status
}

async fn completed_pass(coordinator: &NetworkShieldedCoordinator) {
    let summary = coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(summary.success_count(), 1, "{summary:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_fail_a_landed_spend_after_a_restart_when_the_host_refused_its_pass() {
    let cases: [(&str, PartlyWritten, ShieldedActivityStatus); 4] = [
        (
            "nothing written",
            |_| ShieldedChangeSet::default(),
            ShieldedActivityStatus::Pending,
        ),
        (
            "only the scan position written",
            |refused| ShieldedChangeSet {
                synced_indices: refused.synced_indices,
                ..Default::default()
            },
            ShieldedActivityStatus::Pending,
        ),
        (
            "the scan position and the spent mark written",
            |refused| ShieldedChangeSet {
                synced_indices: refused.synced_indices,
                nullifiers_spent: refused.nullifiers_spent,
                ..Default::default()
            },
            ShieldedActivityStatus::Pending,
        ),
        (
            "all but the row written",
            |refused| ShieldedChangeSet {
                activity_entries: Default::default(),
                ..refused
            },
            ShieldedActivityStatus::Confirmed,
        ),
    ];
    let mut misjudged = Vec::new();
    for (case, written, expected) in cases {
        let keys = viewing_keys();
        let sub = SubwalletId::new(WALLET, 0);
        let path = tree_path();
        let host = Arc::new(RecordingPersistence::default());
        let input = owned_note(&keys, SPENT_VALUE);

        // The host takes the note that is spent later, with the scan position after it.
        {
            let (sdk, _) = chunked_pool_at(&[vec![input.clone()]], 100).await;
            let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
            completed_pass(&coordinator).await;
        }

        let input_nullifier = host.start_state().per_subwallet[&sub].notes[0].nullifier;
        let (change, change_note) =
            note_parts_spending(input_nullifier, keys.default_address, CHANGE_VALUE);
        let change_cmx = ExtractedNoteCommitment::from(change_note.commitment()).to_bytes();
        let row = ShieldedActivityEntry {
            note_cmxs: vec![change_cmx],
            spent_nullifiers: vec![input_nullifier],
            ..fixtures::outgoing(
                compute_activity_id(&[change_cmx]),
                ShieldedActivityKind::ShieldedSpend,
                SPENT_VALUE - CHANGE_VALUE,
            )
        };
        let transition = StateTransition::from(ShieldedTransferTransitionV0 {
            actions: vec![SerializedAction {
                nullifier: input_nullifier,
                rk: [2; 32],
                cmx: change_cmx,
                encrypted_note: vec![4; 216],
                cv_net: [5; 32],
                spend_auth_sig: [6; 64],
            }],
            value_balance: 0,
            anchor: [0x52; 32],
            proof: vec![],
            binding_signature: [0; 64],
        });

        // The spend is armed and sent, and lands at the start of a chunk that is full by the time
        // the wallet syncs.
        let pool = [vec![input, change], vec![opaque_note(1)]];
        {
            let (sdk, _) = chunked_pool_at(&pool, 110).await;
            let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
            coordinator
                .restore_for_wallet(WALLET, &host.start_state())
                .await
                .unwrap();
            {
                let mut store = coordinator.store().write().await;
                store
                    .arm_redrive(
                        sub,
                        fixtures::redrive(
                            row.id,
                            [0x52; 32],
                            vec![input_nullifier],
                            transition.serialize_to_bytes().unwrap(),
                        ),
                    )
                    .unwrap();
                store.save_activity(sub, &row).unwrap();
            }
            host.store(
                WALLET,
                PlatformWalletChangeSet {
                    shielded: Some(changeset_for_entry(sub, row.clone())),
                    ..Default::default()
                },
            )
            .unwrap();

            host.refuse(Some(written));
            completed_pass(&coordinator).await;
            host.refuse(None);
            assert_eq!(
                status_of(&coordinator, &row.id).await,
                ShieldedActivityStatus::Confirmed,
                "{case}"
            );
            assert_eq!(
                coordinator
                    .store()
                    .read()
                    .await
                    .pending_redrives(sub)
                    .unwrap(),
                vec![],
                "{case}"
            );
            // The next pass finds nothing. The host takes its position.
            completed_pass(&coordinator).await;
        }

        // Nothing of the refused changeset is sent again.
        let kept = host.start_state().per_subwallet.remove(&sub).unwrap();
        assert_eq!(
            kept.activity.last().unwrap().status,
            ShieldedActivityStatus::Pending,
            "{case}"
        );
        let (sdk, range) = chunked_pool_at(&pool, 110).await;
        assert_eq!(kept.last_synced_index, range + 1, "{case}");
        let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
        coordinator
            .restore_for_wallet(WALLET, &host.start_state())
            .await
            .unwrap();
        completed_pass(&coordinator).await;

        let host_status = || {
            let kept = host.start_state().per_subwallet.remove(&sub).unwrap();
            kept.activity.last().unwrap().status
        };
        let left = status_of(&coordinator, &row.id).await;
        if (left, host_status()) != (expected, expected) {
            misjudged.push((case, left, host_status()));
        }

        // A restarted scan reads the spend again and confirms the row.
        coordinator.restart_scan().await.unwrap();
        completed_pass(&coordinator).await;
        assert_eq!(host_status(), ShieldedActivityStatus::Confirmed, "{case}");
        let _ = std::fs::remove_file(&path);
    }
    assert_eq!(misjudged, vec![], "after the restart");
}
