use super::*;
use crate::test_support::{RecordingPersister, WipeCountingPersistence};
use crate::wallet::persister::NoPlatformPersistence;
use crate::wallet::shielded::keys::OrchardKeySet;
use std::time::Duration;

use crate::changeset::{ClientStartState, PersistenceError, PlatformWalletPersistence};
use crate::wallet::shielded::activity::{
    compute_activity_id, ShieldedActivityEntry, ShieldedActivityKind, ShieldedDirection,
};
use crate::wallet::shielded::note_selection::compute_token_purchase_from_pool_fee;
use crate::wallet::shielded::operations::{
    record_pending_private_document_create, record_pending_token_purchase,
    settle_affected_state_spend, shielded_actions, PrivateDocumentPurpose,
};
use crate::wallet::shielded::prover::CachedOrchardProver;
use crate::wallet::shielded::store::{
    InMemoryShieldedStore, PendingRedrive, PrivateContactPayment, ShieldedNote,
};
use crate::wallet::shielded::sync::{sync_notes_from_stream, ShieldedSyncSummary, SyncNotesResult};
use dash_sdk::platform::shielded::notes_sync::types::{DecryptedNote, ShieldedChunkBatch};
use dash_sdk::platform::shielded::try_decrypt_note;
use dpp::address_funds::OrchardAddress;
use dpp::platform_value::BinaryData;
use dpp::platform_value::Identifier;
use dpp::serialization::PlatformSerializable;
use dpp::shielded::builder::{
    build_private_document_create_from_shielded_pool_transition,
    build_token_purchase_from_shielded_pool_transition, ShieldedFeePayer, SpendableNote,
};
use dpp::shielded::{compute_private_document_create_from_shielded_pool_fee, SerializedAction};
use dpp::state_transition::shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0;
use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::accessors::TokenPurchaseFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::tokens::calculate_token_id;
use dpp::version::PlatformVersion;
use drive_proof_verifier::types::ShieldedEncryptedNote;
use grovedb_commitment_tree::{
    DashMemo, Domain, ExtractedNoteCommitment, Note, NoteValue, Nullifier, OrchardDomain,
    RandomSeed, Rho, ValueCommitTrapdoor, ValueCommitment,
};
use rand::{rngs::OsRng, RngCore};

fn encrypted_identity_action(keys: &AccountViewingKeys) -> SerializedAction {
    let recipient = keys.default_address;
    let ovk = keys.outgoing_viewing_key.clone();
    let value_credits = 1_000;
    let memo = [0; 36];
    let mut rng = OsRng;

    let (nf, rho) = loop {
        let mut b = [0u8; 32];
        rng.fill_bytes(&mut b);
        if let (Some(nf), Some(rho)) = (
            Nullifier::from_bytes(&b).into_option(),
            Rho::from_bytes(&b).into_option(),
        ) {
            break (nf, rho);
        }
    };
    let rseed = loop {
        let mut b = [0u8; 32];
        rng.fill_bytes(&mut b);
        if let Some(rseed) = RandomSeed::from_bytes(b, &rho).into_option() {
            break rseed;
        }
    };
    let value = NoteValue::from_raw(value_credits);
    let note = Note::from_parts(recipient, value, rho, rseed)
        .into_option()
        .expect("valid note parts");
    let cmx = ExtractedNoteCommitment::from(note.commitment());

    let rcv = loop {
        let mut b = [0u8; 32];
        rng.fill_bytes(&mut b);
        if let Some(rcv) = ValueCommitTrapdoor::from_bytes(b).into_option() {
            break rcv;
        }
    };
    let cv = ValueCommitment::derive(value - NoteValue::from_raw(0), rcv);

    let ne = grovedb_commitment_tree::OrchardNoteEncryption::<DashMemo>::new(Some(ovk), note, memo);
    let epk = OrchardDomain::<DashMemo>::epk_bytes(ne.epk());
    let enc = ne.encrypt_note_plaintext();
    let out = ne.encrypt_outgoing_plaintext(&cv, &cmx, &mut rng);

    let mut encrypted_note = Vec::with_capacity(216);
    encrypted_note.extend_from_slice(&epk.0);
    encrypted_note.extend_from_slice(enc.as_ref());
    encrypted_note.extend_from_slice(&out);
    assert_eq!(encrypted_note.len(), 216, "wire note must be 216 bytes");

    SerializedAction {
        cmx: cmx.to_bytes(),
        nullifier: nf.to_bytes(),
        cv_net: cv.to_bytes(),
        rk: [0; 32],
        spend_auth_sig: [0; 64],
        encrypted_note,
    }
}

fn identity_guard(keys: &AccountViewingKeys) -> (PendingRedrive, Vec<[u8; 32]>) {
    // Real IVK/OVK encryption, without an expensive proof: this test exercises
    // recovery of stored wire bytes, not consensus admission.
    let actions = vec![
        encrypted_identity_action(keys),
        encrypted_identity_action(keys),
    ];
    let cmxs: Vec<_> = actions.iter().map(|action| action.cmx).collect();
    let transition: StateTransition = ShieldFromIdentityTransitionV0 {
        identity_id: [0x42; 32].into(),
        amount: 2_000,
        actions,
        anchor: [1; 32],
        proof: vec![],
        binding_signature: [0; 64],
        nonce: 7,
        user_fee_increase: 0,
        signature_public_key_id: 1,
        signature: BinaryData::new(vec![]),
    }
    .into();
    (
        PendingRedrive {
            activity_id: compute_activity_id(&cmxs),
            anchor: [1; 32],
            nullifiers: vec![],
            st_bytes: transition.serialize_to_bytes().unwrap(),
            attempts: 0,
            identity_nonce_finalized: true,
            identity_user_abandoned: false,
            spend_context: None,
            anchor_height: None,
        },
        cmxs,
    )
}

#[tokio::test]
async fn should_require_scoped_acknowledgement_and_preserve_unknown_recovery_across_restart() {
    use super::super::activity::{ShieldedActivityEntry, ShieldedActivityKind, ShieldedDirection};
    use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};
    let dir = temp_dir("explicit_recovery");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let keys = coordinator.accounts.read().await[&id].clone();
    let (mut guard, cmxs) = identity_guard(&keys);
    guard.identity_nonce_finalized = false; // nonce can still execute
    let entry = ShieldedActivityEntry {
        id: guard.activity_id,
        kind: ShieldedActivityKind::ShieldFromIdentity {
            identity_id: [0x42; 32],
        },
        direction: ShieldedDirection::In,
        amount: 2_000,
        fee: None,
        counterparty: None,
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Pending,
        created_at_ms: 1,
        min_note_position: None,
        note_cmxs: cmxs.clone(),
        spent_nullifiers: vec![],
    };
    {
        let mut store = coordinator.store.write().await;
        store.arm_redrive(id, guard.clone()).unwrap();
        store.save_activity(id, &entry).unwrap();
    }
    let listed = coordinator
        .identity_debit_recovery_records(id.wallet_id)
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(
        (listed[0].identity_id, listed[0].nonce, listed[0].amount),
        (Some([0x42; 32]), Some(7), Some(2_000))
    );
    assert_eq!(listed[0].status, IdentityDebitRecoveryStatus::Retrying);
    for (wallet, account, activity, ack) in [
        (id.wallet_id, 0, guard.activity_id, false),
        ([0x99; 32], 0, guard.activity_id, true),
        (id.wallet_id, 1, guard.activity_id, true),
        (id.wallet_id, 0, [0x99; 32], true),
    ] {
        assert!(matches!(
            coordinator
                .abandon_identity_debit(wallet, account, activity, ack)
                .await,
            Err(PlatformWalletError::InvalidParameter(_))
        ));
        assert_eq!(
            coordinator.store.read().await.pending_redrives(id).unwrap(),
            vec![guard.clone()]
        );
    }
    for _ in 0..2 {
        coordinator
            .abandon_identity_debit(id.wallet_id, 0, guard.activity_id, true)
            .await
            .unwrap();
    }
    let archived = coordinator
        .store
        .read()
        .await
        .pending_redrives(id)
        .unwrap()
        .remove(0);
    assert!(archived.identity_user_abandoned);
    assert_eq!(archived.st_bytes, guard.st_bytes);
    assert!(!archived.identity_nonce_finalized);
    assert_eq!(
        coordinator
            .store
            .read()
            .await
            .get_activity_by_entry_id(id, &entry.id)
            .unwrap()
            .unwrap()
            .status,
        ShieldedActivityStatus::Unknown
    );
    // A changed account set may now proceed, but cannot erase the audit record.
    coordinator
        .register_wallet(
            id.wallet_id,
            BTreeMap::new(),
            WalletPersister::new(id.wallet_id, Arc::new(NoPlatformPersistence)),
        )
        .await
        .unwrap();
    assert_eq!(
        coordinator.store.read().await.pending_redrives(id).unwrap(),
        vec![archived.clone()]
    );
    let path = coordinator.db_path.clone();
    drop(coordinator);
    let restarted = NetworkShieldedCoordinator::new(
        Arc::new(dash_sdk::Sdk::new_mock()),
        dashcore::Network::Testnet,
        path.clone(),
        FileBackedShieldedStore::open_path(&path, 100).unwrap(),
    );
    assert_eq!(
        restarted
            .identity_debit_recovery_records(id.wallet_id)
            .await
            .unwrap()[0]
            .status,
        IdentityDebitRecoveryStatus::Unknown
    );
    restarted
        .register_wallet(
            id.wallet_id,
            BTreeMap::from([(0, keys.clone())]),
            WalletPersister::new(id.wallet_id, Arc::new(NoPlatformPersistence)),
        )
        .await
        .unwrap();
    let snapshot = ShieldedSyncStartState {
        per_subwallet: BTreeMap::from([(
            id,
            ShieldedSubwalletStartState {
                activity: vec![entry.clone()],
                ..Default::default()
            },
        )]),
        ..Default::default()
    };
    restarted
        .restore_for_wallet(id.wallet_id, &snapshot)
        .await
        .unwrap();
    assert_eq!(
        restarted
            .store
            .read()
            .await
            .get_activity_by_entry_id(id, &entry.id)
            .unwrap()
            .unwrap()
            .status,
        ShieldedActivityStatus::Unknown,
        "stale host Pending cannot undo durable recovery"
    );
    // The original later lands. Unknown must still become Confirmed.
    {
        let mut store = restarted.store.write().await;
        for (position, cmx) in cmxs.into_iter().enumerate() {
            let mut note = test_note([position as u8; 32], position as u64, false);
            note.cmx = cmx;
            store.save_note(id, &note).unwrap();
        }
    }
    restarted
        .derive_activity_into_changeset(&[(id, keys)], &mut ShieldedChangeSet::default())
        .await
        .unwrap();
    assert!(restarted
        .identity_debit_recovery_records(id.wallet_id)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        restarted
            .store
            .read()
            .await
            .get_activity_by_entry_id(id, &entry.id)
            .unwrap()
            .unwrap()
            .status,
        ShieldedActivityStatus::Confirmed
    );
    drop(restarted);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn should_reject_identity_debit_disguised_as_note_spend_by_damaged_metadata() {
    let dir = temp_dir("identity_nullifier_corruption");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let keys = coordinator.accounts.read().await[&id].clone();
    let (mut guard, _) = identity_guard(&keys);
    // Both flags are false on an ordinary, still-executable identity debit.
    guard.identity_nonce_finalized = false;
    coordinator
        .store
        .write()
        .await
        .arm_redrive(id, guard.clone())
        .unwrap();
    let path = coordinator.db_path.clone();
    drop(coordinator);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute(
        "UPDATE shielded_pending_spends SET nullifiers = zeroblob(32)",
        [],
    )
    .unwrap();
    let result = FileBackedShieldedStore::open_path(&path, 100);
    assert!(
        matches!(
            result,
            Err(
                super::super::file_store::FileShieldedStoreError::RecoveryCorrupted {
                    account_index: Some(0),
                    ..
                }
            )
        ),
        "a valid-width nullifier must not turn an identity guard into purgeable note-spend state"
    );
    let persisted: Vec<u8> = conn
        .query_row("SELECT st_bytes FROM shielded_pending_spends", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(
        persisted, guard.st_bytes,
        "retain the signed debit for backup recovery"
    );
    drop(conn);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn should_surface_damaged_signed_recovery_and_allow_explicit_unknown_without_keys() {
    let dir = temp_dir("damaged_signed_recovery");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let keys = coordinator.accounts.read().await[&id].clone();
    let (mut guard, _) = identity_guard(&keys);
    guard.st_bytes = vec![0xff; 5];
    coordinator
        .store
        .write()
        .await
        .arm_redrive(id, guard.clone())
        .unwrap();
    let path = coordinator.db_path.clone();
    drop(coordinator);
    let restarted = NetworkShieldedCoordinator::new(
        Arc::new(dash_sdk::Sdk::new_mock()),
        dashcore::Network::Testnet,
        path.clone(),
        FileBackedShieldedStore::open_path(&path, 100).unwrap(),
    );
    assert!(matches!(
        restarted
            .register_wallet(
                id.wallet_id,
                BTreeMap::from([(0, keys)]),
                WalletPersister::new(id.wallet_id, Arc::new(NoPlatformPersistence))
            )
            .await,
        Err(PlatformWalletError::ShieldedRecoveryCorrupted {
            account_index: Some(0),
            ..
        })
    ));
    let records = restarted
        .identity_debit_recovery_records(id.wallet_id)
        .await
        .unwrap();
    assert_eq!(records[0].identity_id, None);
    assert_eq!(records[0].activity_id, guard.activity_id);
    // Inject failure into the authoritative store: no partial abandonment.
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TRIGGER reject_recovery BEFORE INSERT ON shielded_pending_spends BEGIN SELECT RAISE(FAIL, 'injected failure'); END;").unwrap();
    assert!(restarted
        .abandon_identity_debit(id.wallet_id, 0, guard.activity_id, true)
        .await
        .is_err());
    assert_eq!(
        restarted.store.read().await.pending_redrives(id).unwrap(),
        vec![guard.clone()]
    );
    conn.execute_batch("DROP TRIGGER reject_recovery;").unwrap();
    restarted
        .abandon_identity_debit(id.wallet_id, 0, guard.activity_id, true)
        .await
        .unwrap();
    assert_eq!(
        restarted
            .identity_debit_recovery_records(id.wallet_id)
            .await
            .unwrap()[0]
            .status,
        IdentityDebitRecoveryStatus::Unknown
    );
    drop(conn);
    drop(restarted);
    let reopened = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    let archived = reopened.pending_redrives(id).unwrap().remove(0);
    assert!(archived.identity_user_abandoned);
    assert_eq!(archived.st_bytes, guard.st_bytes);
    drop(reopened);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn should_reject_unobservable_identity_debit_keys_after_restart() {
    let dir = temp_dir("guard_key_restart");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let keys = coordinator.accounts.read().await[&id].clone();
    let (guard, _) = identity_guard(&keys);
    coordinator
        .store()
        .write()
        .await
        .arm_redrive(id, guard.clone())
        .unwrap();
    let path = coordinator.db_path.clone();
    drop(coordinator);
    let store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    let restarted = NetworkShieldedCoordinator::new(
        Arc::new(dash_sdk::Sdk::new_mock()),
        dashcore::Network::Testnet,
        path,
        store,
    );
    let persister = WalletPersister::new(id.wallet_id, Arc::new(NoPlatformPersistence));
    let wrong_keys = OrchardKeySet::from_seed(&[0x99; 64], dashcore::Network::Testnet, 0)
        .unwrap()
        .viewing_keys();
    assert!(matches!(
        restarted
            .register_wallet(
                id.wallet_id,
                BTreeMap::from([(0, wrong_keys)]),
                persister.clone()
            )
            .await,
        Err(PlatformWalletError::ShieldedRecoveryKeysRequired {
            account_index: 0,
            ..
        })
    ));
    assert!(restarted.registered_subwallets().await.is_empty());
    assert_eq!(
        restarted.store().read().await.pending_redrives(id).unwrap(),
        vec![guard.clone()]
    );
    let mut corrupt_guard = guard.clone();
    corrupt_guard.activity_id = [0; 32];
    assert!(identity_redrive_output_cmxs(&corrupt_guard, &keys).is_err());
    restarted
        .register_wallet(id.wallet_id, BTreeMap::from([(0, keys)]), persister)
        .await
        .expect("original keys must remain usable after restart");
    assert_eq!(restarted.registered_subwallets().await, vec![id]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_reconcile_identity_debit_outputs_without_live_activity_in_merged_scan() {
    let dir = temp_dir("guard_merged_scan");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let keys = coordinator.accounts.read().await[&id].clone();
    let (guard, cmxs) = identity_guard(&keys);
    let unrelated = encrypted_identity_action(&keys).cmx;
    let subwallets = vec![(id, keys)];
    {
        let mut store = coordinator.store().write().await;
        store.arm_redrive(id, guard.clone()).unwrap();
        // The live row was lost. A batch includes an unrelated output and
        // only part of the original payment, which cannot yet retire its guard.
        for (position, cmx) in [unrelated, cmxs[0]].into_iter().enumerate() {
            let mut note = test_note([position as u8; 32], position as u64, false);
            note.cmx = cmx;
            store.save_note(id, &note).unwrap();
        }
    }
    let mut changeset = ShieldedChangeSet::default();
    coordinator
        .derive_activity_into_changeset(&subwallets, &mut changeset)
        .await
        .unwrap();
    {
        let mut store = coordinator.store().write().await;
        assert_eq!(store.pending_redrives(id).unwrap(), vec![guard.clone()]);
        let entries = store.get_activity(id, 0, usize::MAX).unwrap();
        assert_eq!(entries.len(), 1);
        assert_ne!(
            entries[0].id, guard.activity_id,
            "scan batch has a different aggregate id"
        );
        let mut note = test_note([2; 32], 2, false);
        note.cmx = cmxs[1];
        store.save_note(id, &note).unwrap();
    }
    // All outputs are now observed, despite the original row still being absent.
    for _ in 0..2 {
        coordinator
            .derive_activity_into_changeset(&subwallets, &mut changeset)
            .await
            .unwrap();
        assert!(coordinator
            .store()
            .read()
            .await
            .pending_redrives(id)
            .unwrap()
            .is_empty());
    }
    let path = coordinator.db_path.clone();
    drop(coordinator);
    let reopened = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    assert!(
        reopened.pending_redrives(id).unwrap().is_empty(),
        "clear must survive restart"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A live token purchase row, pending, that spent the note with
/// nullifier `spent` and expects its change note `change`.
fn pending_purchase_row(spent: [u8; 32], change: [u8; 32]) -> ShieldedActivityEntry {
    ShieldedActivityEntry {
        id: compute_activity_id(&[change]),
        kind: ShieldedActivityKind::TokenPurchase,
        direction: ShieldedDirection::Out,
        amount: 1_000,
        fee: Some(100),
        counterparty: Some(vec![0x44; 32]),
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Pending,
        created_at_ms: 1,
        min_note_position: None,
        note_cmxs: vec![change],
        spent_nullifiers: vec![spent],
    }
}

const PURCHASE_INPUT_NF: [u8; 32] = [0xA1; 32];
const PURCHASE_CHANGE_CMX: [u8; 32] = [0xC1; 32];

/// A coordinator whose wallet holds the purchase's input note, unspent,
/// and the pending purchase row; returns it with the subwallet and keys.
async fn coordinator_with_pending_purchase(
    dir: &std::path::Path,
) -> (
    NetworkShieldedCoordinator,
    SubwalletId,
    AccountViewingKeys,
    ShieldedActivityEntry,
) {
    let coordinator = coordinator_with_one_wallet(dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let keys = coordinator.accounts.read().await[&id].clone();
    let row = pending_purchase_row(PURCHASE_INPUT_NF, PURCHASE_CHANGE_CMX);
    {
        let mut store = coordinator.store().write().await;
        let mut input = test_note(PURCHASE_INPUT_NF, 0, false);
        input.cmx = [0xA2; 32];
        store.save_note(id, &input).unwrap();
        store.save_activity(id, &row).unwrap();
    }
    (coordinator, id, keys, row)
}

async fn row_status(
    coordinator: &NetworkShieldedCoordinator,
    id: SubwalletId,
    entry_id: &[u8; 32],
) -> ShieldedActivityStatus {
    coordinator
        .store()
        .read()
        .await
        .get_activity_by_entry_id(id, entry_id)
        .unwrap()
        .expect("the row")
        .status
}

/// The purchase's own landing: the scan marks its input spent and finds
/// its change, so the row is Confirmed.
#[tokio::test]
async fn should_confirm_a_pending_spend_whose_own_change_the_scan_found() {
    let dir = temp_dir("own_landing");
    let (coordinator, id, keys, row) = coordinator_with_pending_purchase(&dir).await;
    {
        let mut store = coordinator.store().write().await;
        store.mark_spent(id, &PURCHASE_INPUT_NF).unwrap();
        let mut change = test_note([0xC2; 32], 1, false);
        change.cmx = PURCHASE_CHANGE_CMX;
        change.value = 0;
        store.save_note(id, &change).unwrap();
    }
    coordinator
        .derive_activity_into_changeset(&[(id, keys)], &mut ShieldedChangeSet::default())
        .await
        .unwrap();
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Confirmed
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A landed spend whose change the scan reads a pass after the action
/// that spends its input (the two sit in different actions of the bundle,
/// and so can sit in separately proved ranges). The first pass marks the
/// input spent by the saved transition's own action: the row is not
/// failed, and stays pending. The second pass reads the change and the
/// row is Confirmed.
#[tokio::test]
async fn should_keep_a_landed_spend_pending_until_a_later_pass_reads_its_change() {
    let dir = temp_dir("change_a_pass_later");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let views = coordinator.accounts.read().await[&id].clone();
    let keys = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
        .expect("the coordinator wallet's keys");

    // The change note the spend pays back to the wallet.
    let mut rng = OsRng;
    let (rho, rseed) = loop {
        let mut b = [0u8; 32];
        rng.fill_bytes(&mut b);
        let Some(rho) = Rho::from_bytes(&b).into_option() else {
            continue;
        };
        rng.fill_bytes(&mut b);
        if let Some(rseed) = RandomSeed::from_bytes(b, &rho).into_option() {
            break (rho, rseed);
        }
    };
    let change = Note::from_parts(keys.default_address, NoteValue::from_raw(400), rho, rseed)
        .into_option()
        .expect("a note");
    let change_cmx = ExtractedNoteCommitment::from(change.commitment()).to_bytes();

    // The saved transition: one action spends the wallet's note and
    // creates a note of the recipient's, the other holds the change.
    let mut recipient_cmx = [0u8; 32];
    recipient_cmx[0] = 7;
    let action = |nullifier: [u8; 32], cmx: [u8; 32]| SerializedAction {
        nullifier,
        rk: [2; 32],
        cmx,
        encrypted_note: vec![4; 216],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    };
    let padding_nullifier = [0xD0; 32];
    let transition: StateTransition = ShieldedTransferTransitionV0 {
        actions: vec![
            action(PURCHASE_INPUT_NF, recipient_cmx),
            action(padding_nullifier, change_cmx),
        ],
        value_balance: 0,
        anchor: [0x52; 32],
        proof: vec![],
        binding_signature: [0; 64],
    }
    .into();
    let row = pending_purchase_row(PURCHASE_INPUT_NF, change_cmx);
    {
        let mut store = coordinator.store().write().await;
        let mut input = test_note(PURCHASE_INPUT_NF, 0, false);
        input.cmx = [0xA2; 32];
        store.save_note(id, &input).unwrap();
        store.save_activity(id, &row).unwrap();
        store.mark_pending(id, &PURCHASE_INPUT_NF).unwrap();
        store
            .set_pending_spend(id, &PURCHASE_INPUT_NF, [0x52; 32], row.id, Some(5))
            .unwrap();
        store
            .arm_redrive(
                id,
                PendingRedrive {
                    spend_context: None,
                    activity_id: row.id,
                    anchor: [0x52; 32],
                    nullifiers: vec![PURCHASE_INPUT_NF],
                    st_bytes: transition.serialize_to_bytes().unwrap(),
                    attempts: 0,
                    identity_nonce_finalized: false,
                    identity_user_abandoned: false,
                    anchor_height: Some(5),
                },
            )
            .unwrap();
    }

    let wire = |nullifier: [u8; 32], cmx: [u8; 32]| ShieldedEncryptedNote {
        cmx: cmx.to_vec(),
        nullifier: nullifier.to_vec(),
        cv_net: vec![],
        encrypted_note: vec![],
    };
    let subwallets = [(id, views)];
    let cancel = CancellationToken::new();
    let epoch = StoreEpoch::default();
    let watch = epoch.watch();
    let pass = |batch: ShieldedChunkBatch| {
        sync_notes_from_stream(
            coordinator.store(),
            &watch,
            &subwallets,
            None,
            &cancel,
            move |_, _| futures::stream::iter([Ok(batch)]),
        )
    };

    // Pass 1: a range proved before the change's action was appended.
    pass(ShieldedChunkBatch {
        start_index: 0,
        notes: vec![wire(PURCHASE_INPUT_NF, recipient_cmx)],
        decrypted: vec![],
        block_height: 200,
        is_partial: true,
        total_count: 1,
    })
    .await
    .expect("the first pass");
    coordinator
        .derive_activity_into_changeset(&subwallets, &mut ShieldedChangeSet::default())
        .await
        .unwrap();
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Pending,
        "its own action spent the input: not failed, and not confirmed before its change"
    );
    assert!(
        coordinator
            .store()
            .read()
            .await
            .get_all_notes(id)
            .unwrap()
            .iter()
            .any(|note| note.nullifier == PURCHASE_INPUT_NF && note.is_spent),
        "the input is spent"
    );

    // Pass 2: the range again, now with the change.
    pass(ShieldedChunkBatch {
        start_index: 0,
        notes: vec![
            wire(PURCHASE_INPUT_NF, recipient_cmx),
            wire(padding_nullifier, change_cmx),
        ],
        decrypted: vec![DecryptedNote {
            position: 1,
            note: change,
            address: keys.default_address,
            nullifier: change.nullifier(&keys.full_viewing_key).to_bytes(),
            cmx: change_cmx,
        }],
        block_height: 201,
        is_partial: true,
        total_count: 2,
    })
    .await
    .expect("the second pass");
    coordinator
        .derive_activity_into_changeset(&subwallets, &mut ShieldedChangeSet::default())
        .await
        .unwrap();
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Confirmed
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Offline round trip of a token purchase built by the real builder from
/// one note holding exactly price plus fee, so its change is zero-valued.
/// Both bundles carry an output the wallet decrypts (the bought tokens and
/// the credit change), and the row the live recorder writes is keyed by
/// the credit change alone. Scanning only the fee bundle, as the wallet's
/// credit pool scan does, confirms that same row.
#[tokio::test]
async fn should_confirm_a_built_token_purchase_from_its_fee_bundle_change() {
    let dir = temp_dir("built_purchase");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let views = coordinator.accounts.read().await[&id].clone();
    let keys = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
        .expect("the coordinator wallet's keys");
    let own = OrchardAddress::from_raw_bytes(&keys.default_address.to_raw_address_bytes())
        .expect("the default address");
    let platform_version = PlatformVersion::latest();
    let price = 1_000_000;
    let fee = compute_token_purchase_from_pool_fee(2, platform_version).expect("the fee");

    // The input: one note to the wallet holding exactly price plus fee,
    // in the commitment tree the anchor comes from.
    let mut rng = OsRng;
    let (rho, rseed) = loop {
        let mut b = [0u8; 32];
        rng.fill_bytes(&mut b);
        let Some(rho) = Rho::from_bytes(&b).into_option() else {
            continue;
        };
        rng.fill_bytes(&mut b);
        if let Some(rseed) = RandomSeed::from_bytes(b, &rho).into_option() {
            break (rho, rseed);
        }
    };
    let input = Note::from_parts(
        keys.default_address,
        NoteValue::from_raw(price + fee),
        rho,
        rseed,
    )
    .into_option()
    .expect("a note");
    let input_cmx = ExtractedNoteCommitment::from(input.commitment());
    let input_nf = input.nullifier(&keys.full_viewing_key).to_bytes();
    let input_row = ShieldedNote {
        position: 0,
        cmx: input_cmx.to_bytes(),
        nullifier: input_nf,
        block_height: 100,
        is_spent: false,
        value: price + fee,
        note_data: vec![0u8; 115],
    };
    let merkle_path = {
        let mut store = coordinator.store().write().await;
        store
            .append_commitment(&input_cmx.to_bytes(), true)
            .unwrap();
        store.checkpoint_tree(1).unwrap();
        store.save_note(id, &input_row).unwrap();
        store.witness(0).unwrap().expect("a witness")
    };
    let anchor = merkle_path.root(input_cmx);

    let data_contract_id = Identifier::from([0x44; 32]);
    let token_id = Identifier::from(calculate_token_id(&data_contract_id.to_buffer(), 0));
    let prover = CachedOrchardProver::new();
    let (transition, fee_used) = build_token_purchase_from_shielded_pool_transition(
        token_id,
        data_contract_id,
        0,
        &own,
        &keys.full_viewing_key,
        10,
        price,
        [0u8; 36],
        ShieldedFeePayer {
            spends: vec![SpendableNote {
                note: input,
                merkle_path,
            }],
            change_address: &own,
            fvk: &keys.full_viewing_key,
            ask: &keys.spend_auth_key,
            anchor,
        },
        &&prover,
        platform_version,
    )
    .expect("the purchase builds");
    assert_eq!(fee_used, fee);
    let StateTransition::TokenPurchaseFromShieldedPool(purchase) = &transition else {
        panic!("a token purchase");
    };

    let wire = |action: &SerializedAction| ShieldedEncryptedNote {
        cmx: action.cmx.to_vec(),
        nullifier: action.nullifier.to_vec(),
        cv_net: action.cv_net.to_vec(),
        encrypted_note: action.encrypted_note.clone(),
    };
    let decrypted = |actions: &[SerializedAction]| -> Vec<(SerializedAction, Note)> {
        actions
            .iter()
            .filter_map(|action| {
                try_decrypt_note(&views.prepared_ivk, &wire(action))
                    .map(|(note, _)| (action.clone(), note))
            })
            .collect()
    };
    let token_outputs = decrypted(purchase.token_actions());
    let fee_outputs = decrypted(purchase.fee_actions());
    assert_eq!(token_outputs.len(), 1, "the bought tokens' note");
    assert_eq!(token_outputs[0].1.value().inner(), 10);
    assert_eq!(fee_outputs.len(), 1, "the credit change");
    assert_eq!(
        fee_outputs[0].1.value().inner(),
        0,
        "price plus fee leaves no change"
    );
    let change_cmx = fee_outputs[0].0.cmx;
    assert_ne!(token_outputs[0].0.cmx, change_cmx);

    let row = record_pending_token_purchase(
        coordinator.store(),
        None,
        wallet_id,
        id,
        &views,
        token_id,
        price,
        fee_used,
        &transition,
        std::slice::from_ref(&input_row),
    )
    .await
    .expect("the live row");
    assert_eq!(
        row.note_cmxs,
        vec![change_cmx],
        "keyed by the credit change alone"
    );
    assert_eq!(row.status, ShieldedActivityStatus::Pending);

    // The credit pool scan: it saves the fee bundle's change it decrypts
    // and marks the input spent from the nullifier its action reveals.
    {
        let mut store = coordinator.store().write().await;
        for (position, (action, note)) in (1u64..).zip(fee_outputs.iter()) {
            store
                .save_note(
                    id,
                    &ShieldedNote {
                        position,
                        cmx: action.cmx,
                        nullifier: note.nullifier(&keys.full_viewing_key).to_bytes(),
                        block_height: 200,
                        is_spent: false,
                        value: note.value().inner(),
                        note_data: vec![0u8; 115],
                    },
                )
                .unwrap();
        }
        for action in purchase.fee_actions() {
            store.mark_spent(id, &action.nullifier).unwrap();
        }
        assert!(
            store
                .get_all_notes(id)
                .unwrap()
                .iter()
                .any(|note| note.nullifier == input_nf && note.is_spent),
            "the scan marks the input spent"
        );
    }
    coordinator
        .derive_activity_into_changeset(&[(id, views)], &mut ShieldedChangeSet::default())
        .await
        .unwrap();
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Confirmed
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Unique temp directory for a test's SQLite tree (no `tempfile` dev-dep).
/// Offline round trip of a private document create (type 29) built by the
/// real builder. The row the live recorder writes names the operation
/// instead of the residual `ShieldedSpend`: a private document entry with
/// its data contract as the counterparty, or, when the entry is a DashPay
/// private contact request, a private contact request with the recipient
/// identity as the counterparty. Nothing but the fee leaves the pool, so
/// the row's amount is the fee. The credit pool scan then confirms that
/// same row from the spend's change and derives no second, reconstructed
/// row for it.
#[tokio::test]
async fn should_record_a_private_document_create_under_its_own_kind_with_its_fee() {
    let dir = temp_dir("private_document_activity");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let views = coordinator.accounts.read().await[&id].clone();
    let keys = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
        .expect("the coordinator wallet's keys");
    let own = OrchardAddress::from_raw_bytes(&keys.default_address.to_raw_address_bytes())
        .expect("the default address");
    let platform_version = PlatformVersion::latest();
    let entry = BinaryData::new(vec![1; 589]);
    let fee = compute_private_document_create_from_shielded_pool_fee(
        2,
        1,
        entry.len() as u32,
        platform_version,
    )
    .expect("the fee");
    let change = 5_000;

    // The input: one note to the wallet holding the fee and some change,
    // in the commitment tree the anchor comes from.
    let mut rng = OsRng;
    let (rho, rseed) = loop {
        let mut b = [0u8; 32];
        rng.fill_bytes(&mut b);
        let Some(rho) = Rho::from_bytes(&b).into_option() else {
            continue;
        };
        rng.fill_bytes(&mut b);
        if let Some(rseed) = RandomSeed::from_bytes(b, &rho).into_option() {
            break (rho, rseed);
        }
    };
    let input = Note::from_parts(
        keys.default_address,
        NoteValue::from_raw(fee + change),
        rho,
        rseed,
    )
    .into_option()
    .expect("a note");
    let input_cmx = ExtractedNoteCommitment::from(input.commitment());
    let input_nf = input.nullifier(&keys.full_viewing_key).to_bytes();
    let input_row = ShieldedNote {
        position: 0,
        cmx: input_cmx.to_bytes(),
        nullifier: input_nf,
        block_height: 100,
        is_spent: false,
        value: fee + change,
        note_data: vec![0u8; 115],
    };
    let merkle_path = {
        let mut store = coordinator.store().write().await;
        store
            .append_commitment(&input_cmx.to_bytes(), true)
            .unwrap();
        store.checkpoint_tree(1).unwrap();
        store.save_note(id, &input_row).unwrap();
        store.witness(0).unwrap().expect("a witness")
    };
    let anchor = merkle_path.root(input_cmx);

    let data_contract_id = Identifier::from([0x44; 32]);
    let prover = CachedOrchardProver::new();
    let (transition, fee_used) = build_private_document_create_from_shielded_pool_transition(
        vec![SpendableNote {
            note: input,
            merkle_path,
        }],
        data_contract_id,
        "note".to_string(),
        vec![entry],
        &own,
        &keys.full_viewing_key,
        &keys.spend_auth_key,
        anchor,
        &&prover,
        platform_version,
    )
    .expect("the private document create builds");
    assert_eq!(fee_used, fee);

    let wire = |action: &SerializedAction| ShieldedEncryptedNote {
        cmx: action.cmx.to_vec(),
        nullifier: action.nullifier.to_vec(),
        cv_net: action.cv_net.to_vec(),
        encrypted_note: action.encrypted_note.clone(),
    };
    let outputs: Vec<(SerializedAction, Note)> = shielded_actions(&transition)
        .iter()
        .filter_map(|action| {
            try_decrypt_note(&views.prepared_ivk, &wire(action))
                .map(|(note, _)| (action.clone(), note))
        })
        .collect();
    assert_eq!(outputs.len(), 1, "the change is its only output");
    assert_eq!(outputs[0].1.value().inner(), change);
    let change_cmx = outputs[0].0.cmx;

    // An entry of any private document type: named as one, to its contract.
    let document_row = record_pending_private_document_create(
        coordinator.store(),
        None,
        wallet_id,
        id,
        &views,
        data_contract_id,
        PrivateDocumentPurpose::Entry,
        fee_used,
        &transition,
        std::slice::from_ref(&input_row),
    )
    .await
    .expect("the live row");
    assert_eq!(
        document_row.kind,
        ShieldedActivityKind::PrivateDocumentCreate
    );
    assert_eq!(document_row.direction, ShieldedDirection::Out);
    assert_eq!(
        document_row.amount, fee,
        "the fee is all that left the pool"
    );
    assert_eq!(document_row.fee, Some(fee));
    assert_eq!(
        document_row.counterparty,
        Some(data_contract_id.to_vec()),
        "its data contract"
    );
    assert_eq!(document_row.memo, None);
    assert_eq!(document_row.status, ShieldedActivityStatus::Pending);
    assert_eq!(
        document_row.note_cmxs,
        vec![change_cmx],
        "keyed by its change"
    );
    assert_eq!(document_row.spent_nullifiers, vec![input_nf]);

    // The same spend as a DashPay private contact request: named as one,
    // to its recipient, under the same id (the row is replaced).
    let recipient = Identifier::from([0x77; 32]);
    let row = record_pending_private_document_create(
        coordinator.store(),
        None,
        wallet_id,
        id,
        &views,
        data_contract_id,
        PrivateDocumentPurpose::ContactRequest {
            sender: Identifier::from([0x66; 32]),
            recipient,
            account_reference: Some(3),
        },
        fee_used,
        &transition,
        std::slice::from_ref(&input_row),
    )
    .await
    .expect("the live row");
    assert_eq!(row.kind, ShieldedActivityKind::PrivateContactRequest);
    assert_eq!(row.direction, ShieldedDirection::Out);
    assert_eq!(row.amount, fee);
    assert_eq!(row.fee, Some(fee));
    assert_eq!(row.counterparty, Some(recipient.to_vec()), "its recipient");
    assert_eq!(row.id, document_row.id);

    // The credit pool scan: it saves the change it decrypts and marks the
    // input spent from the nullifier its action reveals.
    {
        let mut store = coordinator.store().write().await;
        for (position, (action, note)) in (1u64..).zip(outputs.iter()) {
            store
                .save_note(
                    id,
                    &ShieldedNote {
                        position,
                        cmx: action.cmx,
                        nullifier: note.nullifier(&keys.full_viewing_key).to_bytes(),
                        block_height: 200,
                        is_spent: false,
                        value: note.value().inner(),
                        note_data: vec![0u8; 115],
                    },
                )
                .unwrap();
        }
        store.mark_spent(id, &input_nf).unwrap();
    }
    coordinator
        .derive_activity_into_changeset(&[(id, views)], &mut ShieldedChangeSet::default())
        .await
        .unwrap();
    let rows = coordinator
        .store()
        .read()
        .await
        .get_activity(id, 0, usize::MAX)
        .unwrap();
    // The input note's own receipt is a row of its own; the spend has one
    // row, the live one, and nothing reconstructed beside it.
    assert!(
        rows.iter()
            .all(|row| row.kind != ShieldedActivityKind::ShieldedSpend),
        "the scan adds no reconstructed row: {rows:?}"
    );
    let spend_rows: Vec<&ShieldedActivityEntry> = rows
        .iter()
        .filter(|row| row.note_cmxs.contains(&change_cmx))
        .collect();
    assert_eq!(spend_rows.len(), 1, "one row for the spend: {rows:?}");
    assert_eq!(spend_rows[0].id, row.id);
    assert_eq!(spend_rows[0].status, ShieldedActivityStatus::Confirmed);
    assert_eq!(
        spend_rows[0].kind,
        ShieldedActivityKind::PrivateContactRequest
    );
    assert_eq!(spend_rows[0].amount, fee);
    assert_eq!(spend_rows[0].fee, Some(fee));
    assert_eq!(spend_rows[0].counterparty, Some(recipient.to_vec()));
    let _ = std::fs::remove_dir_all(&dir);
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("shielded_coordinator_test_{tag}_{nanos}"))
}

/// Build a coordinator backed by a fresh file store under `dir`, with one
/// wallet registered so `accounts` / `persisters` are both non-empty.
async fn coordinator_with_one_wallet(dir: &std::path::Path) -> NetworkShieldedCoordinator {
    coordinator_with_one_wallet_persisting_to(dir, Arc::new(NoPlatformPersistence)).await
}

/// [`coordinator_with_one_wallet`], with the wallet's changesets going to
/// `persistence`.
async fn coordinator_with_one_wallet_persisting_to(
    dir: &std::path::Path,
    persistence: Arc<dyn PlatformWalletPersistence>,
) -> NetworkShieldedCoordinator {
    coordinator_with_one_wallet_built(dir, dash_sdk::Sdk::new_mock(), persistence).await
}

/// [`coordinator_with_one_wallet`] scanning through `sdk`.
async fn coordinator_with_one_wallet_on(
    dir: &std::path::Path,
    sdk: dash_sdk::Sdk,
) -> NetworkShieldedCoordinator {
    coordinator_with_one_wallet_built(dir, sdk, Arc::new(NoPlatformPersistence)).await
}

/// The fixture behind [`coordinator_with_one_wallet`] and its variants.
async fn coordinator_with_one_wallet_built(
    dir: &std::path::Path,
    sdk: dash_sdk::Sdk,
    persistence: Arc<dyn PlatformWalletPersistence>,
) -> NetworkShieldedCoordinator {
    std::fs::create_dir_all(dir).expect("create temp dir");
    let db_path = dir.join("tree.sqlite");
    let store = FileBackedShieldedStore::open_path(&db_path, 100).expect("open file store");
    let coordinator =
        NetworkShieldedCoordinator::new(Arc::new(sdk), dashcore::Network::Testnet, db_path, store);

    let wallet_id: WalletId = [0x11; 32];
    let views = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
        .expect("derive viewing keys")
        .viewing_keys();
    let mut account_views = BTreeMap::new();
    account_views.insert(0u32, views);
    let persister = WalletPersister::new(wallet_id, persistence);
    coordinator
        .register_wallet(wallet_id, account_views, persister)
        .await
        .expect("register wallet");
    coordinator
}

/// A token pool spend (a shielded token transfer or a token unshield)
/// whose saved record is gone is settled from
/// how it was signed, how its record went, whether the token scan saw a
/// note it holds spent, and the token pool's own scan version, whatever
/// version the SDK has seen. A row is shown failed only where nothing can
/// have delivered it, and its notes stay held while it can still land.
#[tokio::test]
async fn should_settle_a_token_pool_spend_from_how_it_was_signed_and_its_record_went() {
    use super::super::store::PendingRedrive;
    use super::super::token_pool::{insert_note_for_test, insert_watch, TokenPoolNote};

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Record {
        NeverSaved,
        FeeAnchorPruned,
        FeeNoteSpent,
    }
    use ShieldedActivityStatus::{Failed, Pending};
    let kinds = [
        ShieldedActivityKind::TokenShieldedTransfer,
        ShieldedActivityKind::TokenUnshield {
            identity_id: Some([0x5E; 32]),
        },
    ];
    // (signed bound, how the record went, how many of its two held token
    // notes are spent, pool scan version, row after, notes still held)
    for ((signed_bound, record, token_spent, network, settled, held), kind) in [
        (false, Record::NeverSaved, 0, 14, Failed, false),
        (false, Record::NeverSaved, 0, 15, Failed, false),
        // Signed at 14: its token bundle can land with another fee bundle.
        (false, Record::FeeAnchorPruned, 0, 14, Pending, true),
        (false, Record::FeeAnchorPruned, 0, 15, Failed, false),
        (false, Record::FeeAnchorPruned, 2, 15, Pending, false),
        (false, Record::FeeNoteSpent, 2, 14, Pending, false),
        (false, Record::FeeNoteSpent, 0, 14, Pending, true),
        (false, Record::FeeNoteSpent, 0, 15, Failed, false),
        // One of its notes spent by another spend: its bundle spends both
        // at once, so it never landed and can no longer, at any version.
        (false, Record::FeeAnchorPruned, 1, 14, Failed, false),
        (false, Record::FeeNoteSpent, 1, 15, Failed, false),
        // Signed at 15: it cannot land without its own fee bundle.
        (true, Record::FeeAnchorPruned, 0, 15, Failed, false),
        (true, Record::FeeAnchorPruned, 2, 15, Failed, false),
        (true, Record::FeeNoteSpent, 2, 15, Pending, false),
        (true, Record::FeeNoteSpent, 1, 15, Failed, false),
        (true, Record::FeeNoteSpent, 0, 15, Failed, false),
    ]
    .into_iter()
    .flat_map(|case| kinds.clone().map(move |kind| (case, kind)))
    {
        let case = format!(
            "kind {}, signed bound {signed_bound}, {record:?}, token notes spent \
                 {token_spent}, scan at {network}",
            kind.tag()
        );
        let dir = temp_dir(&format!(
            "token_spend_settle_{}_{signed_bound}_{record:?}_{token_spent}_{network}",
            kind.tag()
        ));
        let sdk = dash_sdk::Sdk::new_mock();
        sdk.mock_verified_protocol_version(15).expect("a mock SDK");
        let coordinator = coordinator_with_one_wallet_on(&dir, sdk).await;
        let id = SubwalletId::new([0x11; 32], 0);
        let subwallets: Vec<(SubwalletId, AccountViewingKeys)> = coordinator
            .accounts
            .read()
            .await
            .iter()
            .map(|(id, views)| (*id, views.clone()))
            .collect();
        let token = ShieldedTokenPoolWatch {
            token_id: Identifier::from([0x77; 32]),
            data_contract_id: Identifier::from([0x66; 32]),
            token_contract_position: 0,
        };
        let fee_nf = [0xF1u8; 32];
        let pruned_anchor = [0xF2u8; 32];
        let row = ShieldedActivityEntry {
            kind: kind.clone(),
            ..pending_purchase_row(fee_nf, [0xF3; 32])
        };
        {
            let mut store = coordinator.store().write().await;
            store.save_note(id, &test_note(fee_nf, 0, false)).unwrap();
            store.save_activity(id, &row).unwrap();
            store
                .with_token_pool_conn(|conn| {
                    insert_watch(conn, id.wallet_id, &token)?;
                    conn.execute(
                        "INSERT INTO shielded_token_pool_scans \
                             (token_id, pool_note_count, scanned_height, \
                              scanned_protocol_version) VALUES (?1, 1, 10, ?2)",
                        rusqlite::params![token.token_id.as_slice(), network],
                    )
                    .expect("scan row");
                    for position in 0..2u8 {
                        insert_note_for_test(
                            conn,
                            &TokenPoolNote {
                                id,
                                token_id: token.token_id,
                                position: u64::from(position),
                                cmx: [1 + position; 32],
                                nullifier: [2 + position; 32],
                                value: 5,
                                note_data: vec![0; 115],
                                block_height: 1,
                                is_spent: position < token_spent,
                                reserved_by: Some(row.id),
                            },
                        )?;
                    }
                    // As the re-key to the record sets it.
                    conn.execute(
                        "UPDATE shielded_token_pool_notes SET signed_bound = ?1",
                        rusqlite::params![signed_bound],
                    )
                    .expect("signing era");
                    Ok(())
                })
                .unwrap();
            if record != Record::NeverSaved {
                // Saved as the spend saves it: the hold is marked saved in
                // the same transaction.
                store.mark_pending(id, &fee_nf).unwrap();
                store
                    .set_pending_spend(id, &fee_nf, pruned_anchor, row.id, Some(10))
                    .unwrap();
                store
                    .arm_redrive(
                        id,
                        PendingRedrive {
                            spend_context: None,
                            activity_id: row.id,
                            anchor: pruned_anchor,
                            nullifiers: vec![fee_nf],
                            st_bytes: vec![0],
                            attempts: 0,
                            identity_nonce_finalized: false,
                            identity_user_abandoned: false,
                            anchor_height: Some(10),
                        },
                    )
                    .unwrap();
            }
            if record == Record::FeeNoteSpent {
                store.mark_spent(id, &fee_nf).unwrap();
            }
        }

        if record == Record::FeeAnchorPruned {
            coordinator
                .release_stranded_spends(
                    vec![(id, (fee_nf, pruned_anchor, Some(row.id), Some(10)))],
                    PrunedAnchorEvidence {
                        recorded: &HashSet::new(),
                        height: 10,
                        scan_covered_height: Some(10),
                        heightless: None,
                    },
                )
                .await;
            assert_eq!(
                row_status(&coordinator, id, &row.id).await,
                Pending,
                "{case}: the fee anchor's pruning alone settles nothing"
            );
        }
        assert!(
            coordinator
                .store()
                .read()
                .await
                .pending_redrives(id)
                .unwrap()
                .is_empty(),
            "{case}: no saved record is left"
        );

        coordinator
            .release_orphaned_token_reservations(
                &subwallets,
                &BTreeSet::from([token.token_id]),
                Some(10),
            )
            .await;
        assert_eq!(
            row_status(&coordinator, id, &row.id).await,
            settled,
            "{case}"
        );
        let holds: i64 = coordinator
            .store()
            .read()
            .await
            .with_token_pool_conn(|conn| {
                Ok(conn
                    .query_row(
                        "SELECT COUNT(*) FROM shielded_token_pool_notes \
                             WHERE reserved_by IS NOT NULL",
                        [],
                        |row| row.get(0),
                    )
                    .expect("count holds"))
            })
            .unwrap();
        assert_eq!(holds > 0, held, "{case}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The height a credit scan marked a fee note spent at is kept before the
/// mark drops the spend's saved record, and survives a reopen: a later
/// pass whose scans are answered one block below cannot settle the
/// spend from token evidence that does not reach that height.
#[tokio::test]
async fn should_keep_the_height_a_fee_note_was_seen_spent_at_before_dropping_its_record() {
    use super::super::store::PendingRedrive;
    use super::super::token_pool::{
        insert_note_for_test, insert_watch, raise_sweep_height, TokenPoolNote,
    };

    let dir = temp_dir("token_spend_floor_before_record_drop");
    let sdk = dash_sdk::Sdk::new_mock();
    sdk.mock_verified_protocol_version(15).expect("a mock SDK");
    let coordinator = coordinator_with_one_wallet_on(&dir, sdk).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let subwallets: Vec<(SubwalletId, AccountViewingKeys)> = coordinator
        .accounts
        .read()
        .await
        .iter()
        .map(|(id, views)| (*id, views.clone()))
        .collect();
    let token = ShieldedTokenPoolWatch {
        token_id: Identifier::from([0x77; 32]),
        data_contract_id: Identifier::from([0x66; 32]),
        token_contract_position: 0,
    };
    let fee_nf = [0xF1u8; 32];
    let row = ShieldedActivityEntry {
        kind: ShieldedActivityKind::TokenShieldedTransfer,
        ..pending_purchase_row(fee_nf, [0xF3; 32])
    };
    let scan_token_pool = |height: i64, spent: bool| {
        move |conn: &mut rusqlite::Connection| {
            conn.execute(
                "INSERT INTO shielded_token_pool_scans \
                     (token_id, pool_note_count, scanned_height, scanned_protocol_version) \
                     VALUES (?1, 1, ?2, 15) ON CONFLICT(token_id) DO UPDATE SET \
                     scanned_height = excluded.scanned_height",
                rusqlite::params![token.token_id.as_slice(), height],
            )
            .expect("scan row");
            conn.execute(
                "UPDATE shielded_token_pool_notes SET spent = ?1",
                rusqlite::params![spent],
            )
            .expect("spent");
            Ok(())
        }
    };
    {
        let mut store = coordinator.store().write().await;
        store.save_note(id, &test_note(fee_nf, 0, false)).unwrap();
        store.save_activity(id, &row).unwrap();
        store
            .with_token_pool_conn(|conn| {
                insert_watch(conn, id.wallet_id, &token)?;
                insert_note_for_test(
                    conn,
                    &TokenPoolNote {
                        id,
                        token_id: token.token_id,
                        position: 0,
                        cmx: [1; 32],
                        nullifier: [2; 32],
                        value: 5,
                        note_data: vec![0; 115],
                        block_height: 1,
                        is_spent: false,
                        reserved_by: Some(row.id),
                    },
                )?;
                conn.execute("UPDATE shielded_token_pool_notes SET signed_bound = 1", [])
                    .expect("signing era");
                scan_token_pool(10, false)(conn)
            })
            .unwrap();
        store.mark_pending(id, &fee_nf).unwrap();
        store
            .arm_redrive(
                id,
                PendingRedrive {
                    spend_context: None,
                    activity_id: row.id,
                    anchor: [0xF2; 32],
                    nullifiers: vec![fee_nf],
                    st_bytes: vec![0],
                    attempts: 0,
                    identity_nonce_finalized: false,
                    identity_user_abandoned: false,
                    anchor_height: Some(10),
                },
            )
            .unwrap();
        // The credit scan at 11 sees the transfer's fee note spent: the
        // height is kept first, then the mark drops the record.
        store.note_spend_scan_height(11).unwrap();
        store.mark_spent(id, &fee_nf).unwrap();
        assert!(store.pending_redrives(id).unwrap().is_empty());
    }
    let holds = || async {
        coordinator
            .store()
            .read()
            .await
            .with_token_pool_conn(|conn| {
                Ok(conn
                    .query_row(
                        "SELECT COUNT(*) FROM shielded_token_pool_notes \
                             WHERE reserved_by IS NOT NULL",
                        [],
                        |row| row.get::<_, i64>(0),
                    )
                    .expect("count holds"))
            })
            .unwrap()
    };

    // A pass answered one block below: the token scan has not reached the
    // height the fee note was seen spent at, so nothing is concluded.
    coordinator
        .release_orphaned_token_reservations(
            &subwallets,
            &BTreeSet::from([token.token_id]),
            Some(10),
        )
        .await;
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Pending
    );
    assert_eq!(holds().await, 1);

    // The kept height is on disk: a store reopened on the same file reads it.
    let reopened =
        FileBackedShieldedStore::open_file_view(dir.join("tree.sqlite"), 100).expect("reopen");
    assert_eq!(
        reopened
            .with_token_pool_conn(|conn| raise_sweep_height(conn, 0))
            .unwrap(),
        11
    );
    drop(reopened);

    // The token scan catches up and sees the transfer's note spent: it
    // landed, so its hold goes and its row waits for its confirmation.
    coordinator
        .store()
        .read()
        .await
        .with_token_pool_conn(scan_token_pool(11, true))
        .unwrap();
    coordinator
        .release_orphaned_token_reservations(
            &subwallets,
            &BTreeSet::from([token.token_id]),
            Some(10),
        )
        .await;
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Pending
    );
    assert_eq!(holds().await, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A transfer signed at a binding version whose held token note another
/// spend used keeps the pool watched while its record lives, and once its
/// fee anchor is pruned the sweep settles it failed and releases the
/// hold, after which the pool can be unwatched.
#[tokio::test]
async fn should_settle_a_transfer_whose_token_note_another_spend_used() {
    use super::super::store::PendingRedrive;
    use super::super::token_pool::{insert_note_for_test, insert_watch, TokenPoolNote};

    let dir = temp_dir("token_transfer_competing_spend");
    let sdk = dash_sdk::Sdk::new_mock();
    sdk.mock_verified_protocol_version(15).expect("a mock SDK");
    let coordinator = coordinator_with_one_wallet_on(&dir, sdk).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let subwallets: Vec<(SubwalletId, AccountViewingKeys)> = coordinator
        .accounts
        .read()
        .await
        .iter()
        .map(|(id, views)| (*id, views.clone()))
        .collect();
    let token = ShieldedTokenPoolWatch {
        token_id: Identifier::from([0x77; 32]),
        data_contract_id: Identifier::from([0x66; 32]),
        token_contract_position: 0,
    };
    let fee_nf = [0xF1u8; 32];
    let pruned_anchor = [0xF2u8; 32];
    let row = ShieldedActivityEntry {
        kind: ShieldedActivityKind::TokenShieldedTransfer,
        ..pending_purchase_row(fee_nf, [0xF3; 32])
    };
    {
        let mut store = coordinator.store().write().await;
        store.save_note(id, &test_note(fee_nf, 0, false)).unwrap();
        store.save_activity(id, &row).unwrap();
        store
            .with_token_pool_conn(|conn| {
                insert_watch(conn, id.wallet_id, &token)?;
                conn.execute(
                    "INSERT INTO shielded_token_pool_scans \
                         (token_id, pool_note_count, scanned_height, scanned_protocol_version) \
                         VALUES (?1, 1, 10, 15)",
                    rusqlite::params![token.token_id.as_slice()],
                )
                .expect("scan row");
                // Held by this transfer, and seen spent by another.
                insert_note_for_test(
                    conn,
                    &TokenPoolNote {
                        id,
                        token_id: token.token_id,
                        position: 0,
                        cmx: [1; 32],
                        nullifier: [2; 32],
                        value: 5,
                        note_data: vec![0; 115],
                        block_height: 1,
                        is_spent: true,
                        reserved_by: Some(row.id),
                    },
                )?;
                // Signed at 15: it cannot land without its own fee bundle.
                conn.execute("UPDATE shielded_token_pool_notes SET signed_bound = 1", [])
                    .expect("signing era");
                Ok(())
            })
            .unwrap();
        store.mark_pending(id, &fee_nf).unwrap();
        store
            .set_pending_spend(id, &fee_nf, pruned_anchor, row.id, Some(10))
            .unwrap();
        store
            .arm_redrive(
                id,
                PendingRedrive {
                    spend_context: None,
                    activity_id: row.id,
                    anchor: pruned_anchor,
                    nullifiers: vec![fee_nf],
                    st_bytes: vec![0],
                    attempts: 0,
                    identity_nonce_finalized: false,
                    identity_user_abandoned: false,
                    anchor_height: Some(10),
                },
            )
            .unwrap();
    }
    let unwatch = || coordinator.unwatch_token_pool(id.wallet_id, token.token_id);
    assert!(
        matches!(
            unwatch().await,
            Err(PlatformWalletError::TokenShieldedPoolSpendPending { .. })
        ),
        "a hold on a spent note still keeps the pool watched"
    );

    // While its record lives, the sweep leaves it alone.
    coordinator
        .release_orphaned_token_reservations(
            &subwallets,
            &BTreeSet::from([token.token_id]),
            Some(10),
        )
        .await;
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Pending
    );

    coordinator
        .release_stranded_spends(
            vec![(id, (fee_nf, pruned_anchor, Some(row.id), Some(10)))],
            PrunedAnchorEvidence {
                recorded: &HashSet::new(),
                height: 10,
                scan_covered_height: Some(10),
                heightless: None,
            },
        )
        .await;
    coordinator
        .release_orphaned_token_reservations(
            &subwallets,
            &BTreeSet::from([token.token_id]),
            Some(10),
        )
        .await;
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Failed
    );
    unwatch().await.expect("nothing is held any more");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A credit scan's height is kept even from a pass in which no token
/// pool completed: a later pass answered from below cannot lower the
/// height a token pool's scan must reach before its holds are judged.
#[tokio::test]
async fn should_keep_the_credit_height_from_a_pass_with_no_token_pool_scanned() {
    use super::super::token_pool::{insert_note_for_test, insert_watch, TokenPoolNote};

    let dir = temp_dir("token_sweep_floor");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let subwallets: Vec<(SubwalletId, AccountViewingKeys)> = coordinator
        .accounts
        .read()
        .await
        .iter()
        .map(|(id, views)| (*id, views.clone()))
        .collect();
    let token = ShieldedTokenPoolWatch {
        token_id: Identifier::from([0x77; 32]),
        data_contract_id: Identifier::from([0x66; 32]),
        token_contract_position: 0,
    };
    let record_scan = |height: i64| {
        move |conn: &mut rusqlite::Connection| {
            conn.execute(
                "INSERT INTO shielded_token_pool_scans \
                     (token_id, pool_note_count, scanned_height, scanned_protocol_version) \
                     VALUES (?1, 1, ?2, 15) ON CONFLICT(token_id) DO UPDATE SET \
                     scanned_height = excluded.scanned_height",
                rusqlite::params![token.token_id.as_slice(), height],
            )
            .expect("scan row");
            Ok(())
        }
    };
    coordinator
        .store()
        .read()
        .await
        .with_token_pool_conn(|conn| {
            insert_watch(conn, id.wallet_id, &token)?;
            record_scan(100)(conn)?;
            insert_note_for_test(
                conn,
                &TokenPoolNote {
                    id,
                    token_id: token.token_id,
                    position: 0,
                    cmx: [1; 32],
                    nullifier: [2; 32],
                    value: 5,
                    note_data: vec![0; 115],
                    block_height: 1,
                    is_spent: false,
                    reserved_by: Some([0xD5; 32]),
                },
            )
        })
        .unwrap();
    let reserved = || async {
        coordinator
            .token_pool_balances(id.wallet_id)
            .await
            .expect("balances")[0]
            .reserved_balance
    };

    coordinator
        .release_orphaned_token_reservations(&subwallets, &BTreeSet::new(), Some(101))
        .await;
    coordinator
        .release_orphaned_token_reservations(
            &subwallets,
            &BTreeSet::from([token.token_id]),
            Some(100),
        )
        .await;
    assert_eq!(reserved().await, 5, "the token scan has not reached 101");

    coordinator
        .store()
        .read()
        .await
        .with_token_pool_conn(record_scan(101))
        .unwrap();
    coordinator
        .release_orphaned_token_reservations(
            &subwallets,
            &BTreeSet::from([token.token_id]),
            Some(100),
        )
        .await;
    assert_eq!(reserved().await, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A wallet purge whose token note delete fails keeps the wallet's
/// damaged-row guard, so the sweep keeps the reservation left behind; the
/// same reservation is released once nothing guards it.
#[tokio::test]
async fn should_keep_a_reservation_a_failed_wallet_purge_left_guarded() {
    use super::super::store::ShieldedStore;
    use super::super::token_pool::{insert_note_for_test, insert_watch, TokenPoolNote};

    let dir = temp_dir("token_sweep_failed_purge");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let subwallets: Vec<(SubwalletId, AccountViewingKeys)> = coordinator
        .accounts
        .read()
        .await
        .iter()
        .map(|(id, views)| (*id, views.clone()))
        .collect();
    let token = ShieldedTokenPoolWatch {
        token_id: Identifier::from([0x77; 32]),
        data_contract_id: Identifier::from([0x66; 32]),
        token_contract_position: 0,
    };
    coordinator
        .store()
        .read()
        .await
        .with_token_pool_conn(|conn| {
            insert_watch(conn, id.wallet_id, &token)?;
            conn.execute(
                "INSERT INTO shielded_token_pool_scans \
                 (token_id, pool_note_count, scanned_height, scanned_protocol_version) \
                 VALUES (?1, 1, 101, 15)",
                rusqlite::params![token.token_id.as_slice()],
            )
            .expect("scan row");
            insert_note_for_test(
                conn,
                &TokenPoolNote {
                    id,
                    token_id: token.token_id,
                    position: 0,
                    cmx: [1; 32],
                    nullifier: [2; 32],
                    value: 5,
                    note_data: vec![0; 115],
                    block_height: 1,
                    is_spent: false,
                    reserved_by: Some([0xD5; 32]),
                },
            )?;
            conn.execute_batch(
                "CREATE TRIGGER keep_token_notes BEFORE DELETE ON shielded_token_pool_notes \
                 BEGIN SELECT RAISE(ABORT, 'token notes kept'); END;",
            )
            .expect("trigger");
            Ok(())
        })
        .unwrap();
    {
        let mut store = coordinator.store().write().await;
        store.set_unloaded_note_spends_for_test(id.wallet_id, true);
        assert!(store.purge_wallet(id.wallet_id).is_err());
        assert!(store.has_unloaded_note_spends(id.wallet_id));
        store
            .with_token_pool_conn(|conn| {
                conn.execute_batch("DROP TRIGGER keep_token_notes;")
                    .expect("drop trigger");
                Ok(())
            })
            .unwrap();
    }
    let reserved = || async {
        coordinator
            .token_pool_balances(id.wallet_id)
            .await
            .expect("balances")[0]
            .reserved_balance
    };
    let scanned = BTreeSet::from([token.token_id]);
    let sweep =
        || coordinator.release_orphaned_token_reservations(&subwallets, &scanned, Some(100));

    sweep().await;
    assert_eq!(reserved().await, 5, "the guard keeps the reservation");

    coordinator
        .store()
        .write()
        .await
        .set_unloaded_note_spends_for_test(id.wallet_id, false);
    sweep().await;
    assert_eq!(reserved().await, 0, "unguarded, the same reservation goes");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The network-checked watch refuses a token whose verified configuration
/// has no shielded pool, and one whose contract does not fetch, and
/// records nothing for either.
#[tokio::test]
async fn should_refuse_to_watch_a_token_without_a_readable_shielded_pool() {
    use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
    use dpp::data_contract::associated_token::token_configuration::v1::TokenConfigurationV1;
    use dpp::data_contract::config::DataContractConfig;
    use dpp::data_contract::v1::DataContractV1;
    use dpp::data_contract::{DataContract, TokenConfiguration};

    let contract_id = Identifier::from([0x66; 32]);
    let platform_version = PlatformVersion::latest();
    let without_pool = DataContract::V1(DataContractV1 {
        id: contract_id,
        version: 1,
        owner_id: Identifier::from([0x67; 32]),
        document_types: BTreeMap::new(),
        config: DataContractConfig::default_for_version(platform_version)
            .expect("a contract config"),
        schema_defs: None,
        created_at: None,
        updated_at: None,
        created_at_block_height: None,
        updated_at_block_height: None,
        created_at_epoch: None,
        updated_at_epoch: None,
        groups: BTreeMap::new(),
        tokens: BTreeMap::from([(
            0,
            TokenConfiguration::V1(TokenConfigurationV1::from_v0(
                TokenConfigurationV0::default_most_restrictive(),
                false,
            )),
        )]),
        keywords: vec![],
        description: None,
    });
    let dir = temp_dir("token_pool_watch_refusals");
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let db_path = dir.join("tree.sqlite");
    let store = FileBackedShieldedStore::open_path(&db_path, 100).expect("open file store");
    let mut sdk = dash_sdk::Sdk::new_mock();
    sdk.mock()
        .expect_fetch(contract_id, Some(without_pool))
        .await
        .expect("contract expectation");
    sdk.mock()
        .expect_fetch(Identifier::from([0x68; 32]), None::<DataContract>)
        .await
        .expect("missing contract expectation");
    let coordinator =
        NetworkShieldedCoordinator::new(Arc::new(sdk), dashcore::Network::Testnet, db_path, store);
    let wallet_id: WalletId = [0x11; 32];
    let views = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
        .expect("derive viewing keys")
        .viewing_keys();
    coordinator
        .register_wallet(
            wallet_id,
            BTreeMap::from([(0u32, views)]),
            WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence)),
        )
        .await
        .expect("register wallet");

    let err = coordinator
        .watch_token_pool(wallet_id, contract_id, 0)
        .await
        .expect_err("no shielded pool");
    assert!(
        matches!(err, PlatformWalletError::TokenShieldedPoolDisabled { .. }),
        "got {err:?}"
    );
    let err = coordinator
        .watch_token_pool(wallet_id, Identifier::from([0x68; 32]), 0)
        .await
        .expect_err("the contract is not on Platform");
    assert!(
        matches!(
            err,
            PlatformWalletError::TokenConfigurationUnavailable { .. }
        ),
        "got {err:?}"
    );
    assert!(coordinator
        .token_pool_balances(wallet_id)
        .await
        .expect("balances")
        .is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A watch needs a bound wallet; a bound wallet's watched pool lists one
/// row per account, unscanned; removing the wallet and Clear drop it.
#[tokio::test]
async fn should_list_a_watched_token_pool_until_the_wallet_goes() {
    let dir = temp_dir("token_pool_watch");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let watch = ShieldedTokenPoolWatch {
        token_id: Identifier::from(calculate_token_id(&[0x66; 32], 1)),
        data_contract_id: Identifier::from([0x66; 32]),
        token_contract_position: 1,
    };

    assert!(matches!(
        coordinator.record_token_pool_watch([0x99; 32], watch).await,
        Err(PlatformWalletError::ShieldedNotBound)
    ));
    coordinator
        .record_token_pool_watch(wallet_id, watch)
        .await
        .expect("watch");
    let rows = coordinator
        .token_pool_balances(wallet_id)
        .await
        .expect("balances");
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].watch, rows[0].account_index, rows[0].balance),
        (watch, 0, 0)
    );
    assert_eq!(rows[0].scanned_note_count, None);

    coordinator
        .unwatch_token_pool(wallet_id, watch.token_id)
        .await
        .expect("unwatch");
    assert!(coordinator
        .token_pool_balances(wallet_id)
        .await
        .expect("balances")
        .is_empty());

    coordinator
        .record_token_pool_watch(wallet_id, watch)
        .await
        .expect("watch again");
    coordinator.unregister_wallet(wallet_id).await;
    let left = coordinator
        .store()
        .read()
        .await
        .with_token_pool_conn(|conn| super::super::token_pool::watches(conn))
        .expect("watches");
    assert!(left.is_empty(), "a removed wallet watches nothing");

    let _ = std::fs::remove_dir_all(&dir);
}

/// Success path: a healthy `clear()` empties the shared commitment tree
/// AND drops the in-memory account / persister registries, returning `Ok`.
#[tokio::test]
async fn clear_success_empties_tree_and_registries() {
    let dir = temp_dir("clear_ok");
    let coordinator = coordinator_with_one_wallet(&dir).await;

    // Put a leaf in the tree so the reset is observable.
    {
        let mut store = coordinator.store().write().await;
        store.append_commitment(&[7u8; 32], true).unwrap();
        assert_eq!(store.tree_size().unwrap(), 1);
    }
    assert!(!coordinator.accounts.read().await.is_empty());
    assert!(!coordinator.persisters.read().await.is_empty());

    let host = WipeCountingPersistence::default();
    coordinator
        .clear(&host)
        .await
        .expect("clear should succeed");

    assert_eq!(
        host.wipe_count(),
        1,
        "a successful clear wipes the host once"
    );
    assert_eq!(
        coordinator.store().read().await.tree_size().unwrap(),
        0,
        "tree must be empty after a successful clear"
    );
    assert!(coordinator.accounts.read().await.is_empty());
    assert!(coordinator.persisters.read().await.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

/// A Clear requested while a shielded operation is admitted does not
/// wait for it. It is refused at once and changes nothing: the tree, the
/// notes, the registrations and the Clear epoch stay as they were, and
/// the host is not asked to wipe. Once the operation has returned, the
/// same Clear goes through.
#[tokio::test]
async fn should_refuse_a_clear_at_once_and_change_nothing_while_an_operation_is_admitted() {
    let dir = temp_dir("clear_refused");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let host = WipeCountingPersistence::default();
    let id = SubwalletId::new([0x11; 32], 0);
    {
        let mut store = coordinator.store().write().await;
        store.append_commitment(&[7u8; 32], true).unwrap();
        store
            .save_note(id, &test_note([0xF0; 32], 3, false))
            .unwrap();
    }
    let epoch = coordinator.clear_epoch().await;

    let operation = coordinator.admit_operation().await.expect("admitted");
    // Polled once with the operation still admitted: a refusal is
    // decided without waiting, so a Clear that parks here has gone back
    // to waiting for the operation.
    let refused = futures::poll!(std::pin::pin!(coordinator.clear(&host)));
    assert!(
        matches!(
            refused,
            std::task::Poll::Ready(Err(PlatformWalletError::ShieldedOperationInProgress))
        ),
        "{refused:?}"
    );
    assert_eq!(host.wipe_count(), 0, "the host is not asked to wipe");
    {
        let store = coordinator.store().read().await;
        assert_eq!(store.tree_size().unwrap(), 1, "the tree is not reset");
        assert_eq!(
            store.get_all_notes(id).unwrap().len(),
            1,
            "the notes are not purged"
        );
        assert!(!store.host_wipe_pending(), "no host wipe is left pending");
    }
    assert_eq!(coordinator.registered_subwallets().await, vec![id]);
    assert!(!coordinator.persisters.read().await.is_empty());
    drop(operation);
    assert_eq!(
        coordinator.clear_epoch().await,
        epoch,
        "a refused Clear is no Clear to an operation admitted before it"
    );

    coordinator
        .clear(&host)
        .await
        .expect("clear succeeds once the operation has returned");
    assert_eq!(host.wipe_count(), 1);
    assert_eq!(coordinator.store().read().await.tree_size().unwrap(), 0);
    assert!(coordinator.registered_subwallets().await.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

/// The other direction is unchanged: an operation that arrives while a
/// Clear is admitted waits for it, and a second Clear requested
/// meanwhile is refused like any Clear behind an admitted operation.
#[tokio::test]
async fn should_make_an_operation_wait_for_an_admitted_clear() {
    let dir = temp_dir("operation_behind_clear");
    let coordinator = coordinator_with_one_wallet(&dir).await;

    let admission = coordinator
        .try_admit_clear()
        .expect("no operation admitted");
    let mut operation = std::pin::pin!(coordinator.admit_operation());
    assert!(
        futures::poll!(operation.as_mut()).is_pending(),
        "an operation waits for the Clear that was admitted first"
    );
    assert!(
        matches!(
            coordinator.try_admit_clear(),
            Err(PlatformWalletError::ShieldedOperationInProgress)
        ),
        "a second Clear is refused while the first is admitted"
    );

    admission
        .clear(&WipeCountingPersistence::default())
        .await
        .expect("clear succeeds");
    operation.await.expect("admitted once the Clear returned");

    let _ = std::fs::remove_dir_all(&dir);
}

/// What a Clear waits out is not refused: a sync pass, a balance read or
/// a restoration holds the admission without being an operation, so a
/// Clear requested meanwhile is admitted and waits for it.
#[tokio::test]
async fn should_admit_a_clear_while_only_a_plain_admission_is_held() {
    let dir = temp_dir("clear_behind_plain_admission");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let host = WipeCountingPersistence::default();

    let pass = coordinator.admit().await.expect("admitted");
    let mut clear = std::pin::pin!(coordinator.clear(&host));
    assert!(
        futures::poll!(clear.as_mut()).is_pending(),
        "the Clear is admitted and waits for the admission"
    );
    assert_eq!(host.wipe_count(), 0);

    drop(pass);
    clear.await.expect("clear runs once the admission is free");
    assert_eq!(host.wipe_count(), 1);

    let _ = std::fs::remove_dir_all(&dir);
}

/// ON-DISK durability of `clear()` — the regression guard for the
/// "Clear resets the in-memory tree but not the persisted SQLite" bug.
///
/// The prior test asserts `tree_size() == 0` on the SAME store handle,
/// which passes even if `clear()` only reset an in-memory shardtree /
/// frontier and left the on-disk `commitment_tree_*` rows intact. This
/// test instead reopens the persisted file through a COMPLETELY FRESH
/// `FileBackedShieldedStore` (independent connection, cold frontier) after
/// `clear()` and asserts both the tree AND the per-subwallet watermark
/// read back empty — proving the reset reached disk. Without the on-disk
/// reset + WAL checkpoint, this fresh handle would reload the full tree
/// (the on-device "tap Clear, relaunch, still 867/867" symptom).
#[tokio::test]
async fn clear_resets_the_persisted_on_disk_store_not_just_memory() {
    let dir = temp_dir("clear_ondisk");
    let db_path = dir.join("tree.sqlite");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);

    // Build a non-trivial tree AND advance the watermark, then checkpoint
    // — the exact durable state a real sync leaves behind.
    {
        let mut store = coordinator.store().write().await;
        for i in 0..8u8 {
            store.append_commitment(&[i + 1; 32], true).unwrap();
        }
        store.checkpoint_tree(8).unwrap();
        store.set_last_synced_note_index(id, 8).unwrap();
        assert_eq!(store.tree_size().unwrap(), 8);
        assert_eq!(store.last_synced_note_index(id).unwrap(), 8);
    }

    coordinator
        .clear(&WipeCountingPersistence::default())
        .await
        .expect("clear should succeed");

    // Reopen the persisted file with a FRESH handle: this reads the
    // on-disk tables cold (no shared in-memory frontier), so a non-zero
    // size here would mean clear() never wrote the disk.
    let reopened = FileBackedShieldedStore::open_file_view(&db_path, 100)
        .expect("reopen persisted store after clear");
    assert_eq!(
        reopened.tree_size().unwrap(),
        0,
        "on-disk commitment tree must read 0 through a fresh handle after clear — \
             a non-zero size means clear() only reset the in-memory tree"
    );
    // The watermark is in-memory per store handle (rebuilt from the host's
    // Room/SwiftData on bind, which Clear has the host wipe), so a fresh
    // handle starts it at 0 by construction; assert it to pin the contract
    // that a cold reopen is caught up to nothing.
    assert_eq!(
        reopened.last_synced_note_index(id).unwrap(),
        0,
        "a freshly reopened store must have no per-subwallet watermark"
    );
    drop(reopened);

    let _ = std::fs::remove_dir_all(&dir);
}

/// Failure path — regression guard for the partial-clear bug: when the
/// store reset fails, `clear()` must return `Err` and leave the account /
/// persister registries populated, so the coordinator does not silently
/// forget every bound wallet (turning future syncs into no-ops) while the
/// host is told to keep its own persisted state.
///
/// Unix-only: the failure injection relies on POSIX unlink-while-open
/// semantics — removing the directory orphans the inode the store's open
/// SQLite handle keeps using, but a fresh `Connection::open` at the now
/// missing path fails, which is what drives `reset_commitment_tree` to
/// error. Windows refuses to remove a directory with open files, so the
/// injection wouldn't model a reset failure there.
#[cfg(unix)]
#[tokio::test]
async fn clear_failure_preserves_registries() {
    let dir = temp_dir("clear_err");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let guard_id = SubwalletId::new([0x11; 32], 0);
    let identity_guard = super::super::store::PendingRedrive {
        activity_id: [0x31; 32],
        anchor: [0x32; 32],
        nullifiers: vec![],
        st_bytes: vec![0x33; 64],
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context: None,
        anchor_height: None,
    };
    coordinator
        .store()
        .write()
        .await
        .arm_redrive(guard_id, identity_guard.clone())
        .expect("arm identity guard");
    assert!(!coordinator.accounts.read().await.is_empty());
    assert!(!coordinator.persisters.read().await.is_empty());
    assert!(coordinator.is_wallet_registered(guard_id.wallet_id).await);

    // Force `reset_commitment_tree` to fail: remove the directory holding
    // the SQLite file so the reset's `Connection::open(path)` can't reopen
    // it. The store's already-open handle keeps working on the unlinked
    // inode, but a fresh open at the now-missing path errors.
    std::fs::remove_dir_all(&dir).expect("remove temp dir to break reopen");

    let host = WipeCountingPersistence::default();
    let result = coordinator.clear(&host).await;
    assert!(
        result.is_err(),
        "clear must surface the store-reset failure rather than swallow it"
    );
    assert_eq!(
        host.wipe_count(),
        0,
        "the host keeps its rows when the native reset failed"
    );
    assert!(
        !coordinator.accounts.read().await.is_empty(),
        "accounts must survive a failed clear so sync does not become a no-op"
    );
    assert!(
        !coordinator.persisters.read().await.is_empty(),
        "persisters must survive a failed clear"
    );
    assert!(
        !coordinator.is_wallet_registered(guard_id.wallet_id).await,
        "the wallet is scanned on, and pays again only once it is bound again"
    );
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .pending_redrives(guard_id)
            .expect("identity guard after failed clear"),
        vec![identity_guard],
        "a failed Clear must not reopen the wallet to a second identity debit"
    );
}

/// Even a failed tree reset may have changed persistent tree state before
/// reporting the error. Hydration and snapshots must therefore be
/// invalidated so the next bind cannot trust a pre-Clear view. Subwallet
/// state is purged only after a verified tree reset, which also preserves
/// unresolved identity-debit guards on this failure path.
///
/// Unix-only for the same reason as `clear_failure_preserves_registries`:
/// the failure injection relies on POSIX unlink-while-open.
#[cfg(unix)]
#[tokio::test]
async fn clear_failure_still_invalidates_hydration_and_snapshots() {
    let dir = temp_dir("clear_err_hydration");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];

    coordinator.mark_hydrated(wallet_id, true).await;
    // A scan completed in this session, so the account's ledger would
    // stand without hydration.
    coordinator
        .store()
        .write()
        .await
        .set_last_synced_note_index(SubwalletId::new(wallet_id, 0), 0)
        .unwrap();
    let epoch_before = coordinator.clear_epoch().await;

    // Break the tree reset's reopen. The subwallet purge must not run
    // after this failure.
    std::fs::remove_dir_all(&dir).expect("remove temp dir to break reopen");

    let result = coordinator.clear(&WipeCountingPersistence::default()).await;
    assert!(result.is_err(), "the store-reset failure must surface");
    assert_eq!(
        coordinator.local_balance_snapshot(wallet_id).await.unwrap(),
        ShieldedLocalBalanceState::RestoreIncomplete,
        "a reset that failed may have changed the tree, so evidence of a scan of the \
             tree as it was must not keep the balance reported as known"
    );
    assert!(
        !coordinator.is_hydrated(wallet_id).await,
        "a failed clear still purged the subwallet state, so hydration must not survive — \
             the next re-bind would otherwise fast-path over an emptied store"
    );
    assert_ne!(
        coordinator.clear_epoch().await,
        epoch_before,
        "admissions taken before a partial clear must see a new epoch"
    );
}

/// Common case: with no anchored reservation in the store, the pre-scan
/// prefetch short-circuits before any network round-trip — it never
/// touches the mock SDK (which has no anchor-query expectation), so this
/// both pins the fast-path skip and proves the pass is wired without
/// panic (sync() skips the release entirely on `None`).
#[tokio::test]
async fn release_stranded_spends_no_op_without_anchored_reservation() {
    let dir = temp_dir("release_noop");
    let coordinator = coordinator_with_one_wallet(&dir).await;

    let subwallets = vec![(
        SubwalletId::new([0x11; 32], 0),
        OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
            .expect("derive viewing keys")
            .viewing_keys(),
    )];

    // No reservation was armed, so `stale_pending_spends` is empty and
    // the prefetch returns None before fetching the recorded anchor set.
    let prefetched = coordinator.prefetch_stranded_release(&subwallets).await;
    assert!(
        prefetched.is_none(),
        "nothing armed ⇒ no anchor fetch, no release pass"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Build a minimal unspent [`super::super::store::ShieldedNote`]
/// carrying `nullifier` at `position`.
fn test_note(
    nullifier: [u8; 32],
    position: u64,
    is_spent: bool,
) -> crate::wallet::shielded::ShieldedNote {
    crate::wallet::shielded::ShieldedNote {
        position,
        cmx: [0x2A; 32],
        nullifier,
        block_height: 100,
        is_spent,
        value: 1_000,
        note_data: vec![0u8; 115],
    }
}

/// A sync pass's scan results for one wallet, with a saved recovery
/// record beside them: the notes and watermark the pass saved, the
/// changeset it would hand off, and the record.
async fn scanned_by_a_pass(
    coordinator: &NetworkShieldedCoordinator,
    id: SubwalletId,
) -> ShieldedChangeSet {
    let note = test_note([0x31; 32], 4, false);
    let mut store = coordinator.store().write().await;
    store
        .arm_redrive(
            id,
            PendingRedrive {
                activity_id: [0x32; 32],
                anchor: [0x33; 32],
                nullifiers: vec![[0x34; 32]],
                st_bytes: vec![0xAB; 96],
                attempts: 0,
                identity_nonce_finalized: false,
                identity_user_abandoned: false,
                anchor_height: None,
                spend_context: None,
            },
        )
        .unwrap();
    store.save_note(id, &note).unwrap();
    store.set_last_synced_note_index(id, 5).unwrap();
    let mut changeset = ShieldedChangeSet::default();
    changeset.record_note(id, note);
    changeset.record_synced_index(id, 5);
    changeset
}

/// A pass whose wallet was released before its handoff drops what it
/// scanned for that wallet and keeps its saved recovery record, so a
/// later bind hydrates from the host and rescans the notes the host
/// never received instead of resuming past them.
#[tokio::test]
async fn should_drop_the_scan_results_of_a_wallet_released_before_the_handoff() {
    let dir = temp_dir("handoff_released");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let changeset = scanned_by_a_pass(&coordinator, id).await;

    coordinator.release_wallet(id.wallet_id).await;
    let watch = coordinator.store_epoch.watch();
    let discarded = coordinator.queue_pass_changeset(&watch, changeset).await;

    assert_eq!(discarded, BTreeSet::from([id.wallet_id]));
    let store = coordinator.store().read().await;
    assert_eq!(store.last_synced_note_index(id).unwrap(), 0);
    assert!(store.get_all_notes(id).unwrap().is_empty());
    assert_eq!(store.pending_redrives(id).unwrap().len(), 1);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A pass whose wallet was removed before its handoff hands the host
/// nothing of what the removal purged, and reports the wallet as one
/// whose results it discarded.
#[tokio::test]
async fn should_discard_the_scan_results_of_a_wallet_removed_before_the_handoff() {
    let dir = temp_dir("handoff_removed");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let watch = coordinator.store_epoch.watch();
    let changeset = scanned_by_a_pass(&coordinator, id).await;

    coordinator.unregister_wallet(id.wallet_id).await;
    let discarded = coordinator.queue_pass_changeset(&watch, changeset).await;

    assert_eq!(discarded, BTreeSet::from([id.wallet_id]));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A pass whose wallet dropped an account in a re-bind before the handoff
/// hands the replacement persister only the accounts that kept their
/// state, and reports the wallet as one it did not hand the whole pass
/// for: the counts and amounts it computed include the dropped account.
#[tokio::test]
async fn should_discard_a_wallet_that_dropped_an_account_before_the_handoff() {
    let dir = temp_dir("handoff_dropped_account");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let account = |index| SubwalletId::new(wallet_id, index);
    let register = |accounts: &'static [u32], host: Arc<RoundRecordingPersistence>| {
        let account_views: BTreeMap<u32, AccountViewingKeys> = accounts
            .iter()
            .map(|account| {
                let views =
                    OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, *account)
                        .expect("derive viewing keys")
                        .viewing_keys();
                (*account, views)
            })
            .collect();
        coordinator.register_wallet(
            wallet_id,
            account_views,
            WalletPersister::new(wallet_id, host),
        )
    };
    register(&[0, 1], Arc::new(RoundRecordingPersistence::default()))
        .await
        .unwrap();
    let watch = coordinator.store_epoch.watch();
    let received = test_note([0xB7; 32], 3, false);
    let mut pass = ShieldedChangeSet::default();
    {
        let mut store = coordinator.store().write().await;
        store.save_note(account(1), &received).unwrap();
        for index in [0, 1] {
            store
                .set_last_synced_note_index(account(index), 4096)
                .unwrap();
            pass.record_synced_index(account(index), 4096);
        }
        pass.record_note(account(1), received);
    }

    let replacement = Arc::new(RoundRecordingPersistence::default());
    register(&[0], Arc::clone(&replacement)).await.unwrap();
    let discarded = coordinator.queue_pass_changeset(&watch, pass).await;

    assert_eq!(discarded, BTreeSet::from([wallet_id]));
    let rounds = replacement.0.lock().unwrap();
    let [round] = rounds.as_slice() else {
        panic!(
            "the replacement host receives one round, got {}",
            rounds.len()
        );
    };
    assert_eq!(round.synced_indices.get(&account(0)), Some(&4096));
    assert!(!round.synced_indices.contains_key(&account(1)));
    assert!(round.notes_saved.is_empty());
    drop(rounds);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A note the dropped scan results proved spent is not offered again when
/// a later bind restores the host's copy of it, still unspent because the
/// host never received that spend: it stays out of selection until a
/// scan marks it spent again.
#[tokio::test]
async fn should_withhold_a_note_the_dropped_scan_proved_spent_until_it_is_marked_spent_again() {
    let dir = temp_dir("handoff_spent");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let note = test_note([0x41; 32], 7, false);
    let mut store = coordinator.store().write().await;
    store.save_note(id, &note).unwrap();
    assert!(store.mark_spent(id, &note.nullifier).unwrap());

    store.forget_wallet_scan(id.wallet_id);
    // The rebind's restore: the host's copy, unspent.
    store.save_note(id, &note).unwrap();

    assert!(store.get_unspent_notes(id).unwrap().is_empty());
    assert!(
        store.mark_spent(id, &note.nullifier).unwrap(),
        "the next scan marks the restored copy spent, for the host this time"
    );
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A wallet still registered at the handoff has the pass's notes and
/// watermark handed to its host in one changeset, and keeps its scan
/// results.
#[tokio::test]
async fn should_hand_the_scan_results_of_a_registered_wallet_to_its_host() {
    let dir = temp_dir("handoff_registered");
    let host = Arc::new(RecordingPersister::new());
    let coordinator = coordinator_with_one_wallet_persisting_to(
        &dir,
        Arc::clone(&host) as Arc<dyn PlatformWalletPersistence>,
    )
    .await;
    let id = SubwalletId::new([0x11; 32], 0);
    let changeset = scanned_by_a_pass(&coordinator, id).await;

    let watch = coordinator.store_epoch.watch();
    let discarded = coordinator.queue_pass_changeset(&watch, changeset).await;

    assert!(discarded.is_empty());
    {
        let stored = host.stored();
        let [(wallet_id, handed)] = stored.as_slice() else {
            panic!("the host receives one changeset, got {}", stored.len());
        };
        assert_eq!(*wallet_id, id.wallet_id);
        let shielded = handed.shielded.as_ref().expect("a shielded changeset");
        let notes = shielded.notes_saved.get(&id).expect("the scanned note");
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].nullifier, [0x31; 32]);
        assert_eq!(shielded.synced_indices.get(&id), Some(&5));
    }
    let store = coordinator.store().read().await;
    assert_eq!(store.last_synced_note_index(id).unwrap(), 5);
    assert_eq!(store.get_all_notes(id).unwrap().len(), 1);
    assert_eq!(store.pending_redrives(id).unwrap().len(), 1);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A pass reports a wallet whose scan results it discarded as skipped,
/// and leaves the other wallets' results as they were.
#[test]
fn should_report_a_wallet_whose_scan_results_were_discarded_as_skipped() {
    let synced = || {
        WalletShieldedOutcome::Ok(ShieldedSyncSummary {
            notes_result: SyncNotesResult::default(),
            newly_spent_per_account: BTreeMap::new(),
            balances: BTreeMap::from([(0, 1_000)]),
            is_cooldown_skip: false,
        })
    };
    let (released, kept): (WalletId, WalletId) = ([0x11; 32], [0x22; 32]);
    let mut summary = ShieldedSyncPassSummary::default();
    summary.wallet_results.insert(released, synced());
    summary.wallet_results.insert(kept, synced());

    skip_discarded_wallets(&mut summary, &BTreeSet::from([released]));

    assert!(summary.wallet_results[&released].is_skipped());
    assert!(summary.wallet_results[&kept].is_ok());
}

/// Regression guard for the mid-session re-bind stomp: a
/// `restore_for_wallet` call whose snapshot predates a completed
/// sync pass (the exact state a re-bind that loaded its snapshot
/// while the pass was in flight applies) must not rewind the watermark and
/// must not overwrite notes the store already tracks.
///
/// Observed on iOS (rc.2, testnet): pass discovers a note and
/// advances the watermark 0 → 2248; a second launch-time bind then
/// applies its pre-pass snapshot, wiping the note from selection
/// ("No unspent shielded notes available" until app restart) and
/// rewinding the watermark so every subsequent pass rescanned the
/// full tree.
#[tokio::test]
async fn restore_with_stale_snapshot_does_not_rewind_watermark_or_clobber_notes() {
    use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};

    let dir = temp_dir("stale_restore");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);

    // State a completed sync pass left behind: one fresh unspent
    // note, watermark advanced to 2248.
    let fresh_nf = [0xF1; 32];
    {
        let mut store = coordinator.store().write().await;
        store
            .save_note(id, &test_note(fresh_nf, 2246, false))
            .unwrap();
        store.set_last_synced_note_index(id, 2248).unwrap();
    }

    // A stale snapshot loaded BEFORE that pass: no notes yet,
    // watermark still at the pre-pass value.
    let mut snapshot = ShieldedSyncStartState::default();
    snapshot.per_subwallet.insert(
        id,
        ShieldedSubwalletStartState {
            last_synced_index: 2046,
            ..Default::default()
        },
    );

    coordinator
        .restore_for_wallet(wallet_id, &snapshot)
        .await
        .expect("restore should succeed");

    let store = coordinator.store().read().await;
    assert_eq!(
        store.last_synced_note_index(id).unwrap(),
        2248,
        "a stale snapshot must not rewind the watermark below a completed pass"
    );
    let unspent = store.get_unspent_notes(id).unwrap();
    assert_eq!(unspent.len(), 1, "the pass's note must survive the restore");
    assert_eq!(unspent[0].nullifier, fresh_nf);

    let _ = std::fs::remove_dir_all(&dir);
}

/// A snapshot may never resurrect a note the store already marked
/// spent: `save_note` is overwrite-by-nullifier, so an
/// unconditional restore of a stale `is_spent = false` row would
/// re-offer a spent note to selection (a double-spend attempt at
/// broadcast). Restore must be additive-only over nullifiers.
#[tokio::test]
async fn restore_does_not_resurrect_a_spent_note() {
    use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};

    let dir = temp_dir("no_resurrect");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);

    let nf = [0xD0; 32];
    {
        let mut store = coordinator.store().write().await;
        store.save_note(id, &test_note(nf, 5, false)).unwrap();
        assert!(store.mark_spent(id, &nf).unwrap());
    }

    // Stale snapshot still carries the note as unspent, plus one
    // genuinely new note the store has never seen.
    let new_nf = [0xD1; 32];
    let mut snapshot = ShieldedSyncStartState::default();
    snapshot.per_subwallet.insert(
        id,
        ShieldedSubwalletStartState {
            notes: vec![test_note(nf, 5, false), test_note(new_nf, 6, false)],
            ..Default::default()
        },
    );

    coordinator
        .restore_for_wallet(wallet_id, &snapshot)
        .await
        .expect("restore should succeed");

    let store = coordinator.store().read().await;
    let unspent = store.get_unspent_notes(id).unwrap();
    assert_eq!(
        unspent.len(),
        1,
        "only the genuinely new note is restored; the spent one stays spent"
    );
    assert_eq!(unspent[0].nullifier, new_nf);
    assert_eq!(store.get_all_notes(id).unwrap().len(), 2);

    let _ = std::fs::remove_dir_all(&dir);
}

/// Every lifecycle mutation that would conflict with an in-flight sync
/// pass's commit invalidates that pass's snapshot (so it is superseded
/// and retried rather than writing over the change). Store-free
/// operations — above all the idempotent re-bind fast path — and changes
/// scoped to a wallet the pass isn't scanning leave it alone.
#[tokio::test]
async fn should_invalidate_in_flight_sync_snapshots_on_conflicting_lifecycle_changes() {
    use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};

    let dir = temp_dir("store_epoch");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let other_wallet: WalletId = [0x22; 32];
    let views = |account| {
        OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, account)
            .expect("derive viewing keys")
            .viewing_keys()
    };
    let coordinator = &coordinator;
    let register = |wallet: WalletId, accounts: &[u32]| {
        let account_views: BTreeMap<u32, AccountViewingKeys> =
            accounts.iter().map(|a| (*a, views(*a))).collect();
        coordinator.register_wallet(
            wallet,
            account_views,
            WalletPersister::new(wallet, Arc::new(NoPlatformPersistence)),
        )
    };
    let restore = |wallet: WalletId, account: u32| async move {
        let snapshot = ShieldedSyncStartState {
            per_subwallet: BTreeMap::from([(
                SubwalletId::new(wallet, account),
                ShieldedSubwalletStartState {
                    has_sync_state: true,
                    last_synced_index: 4096,
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        coordinator.restore_for_wallet(wallet, &snapshot).await
    };
    // What an in-flight pass over `wallet_id`'s account 0 depends on.
    let pass = vec![(SubwalletId::new(wallet_id, 0), views(0))];

    let watch = coordinator.store_epoch.watch();
    register(wallet_id, &[0]).await.unwrap();
    assert!(
        watch.still_current(&pass),
        "identical re-bind stays store-free"
    );
    register(wallet_id, &[0, 1]).await.unwrap();
    assert!(
        watch.still_current(&pass),
        "adding an account purges nothing"
    );
    restore(wallet_id, 7).await.unwrap();
    assert!(
        watch.still_current(&pass),
        "a restore that writes nothing (unregistered account) changes nothing"
    );
    register(other_wallet, &[0]).await.unwrap();
    restore(other_wallet, 0).await.unwrap();
    coordinator.unregister_wallet(other_wallet).await;
    assert!(
        watch.still_current(&pass),
        "another wallet's restore / removal doesn't touch this pass's state"
    );

    register(wallet_id, &[0]).await.unwrap();
    assert!(
        !watch.still_current(&pass),
        "dropping an account purges its state"
    );

    let watch = coordinator.store_epoch.watch();
    restore(wallet_id, 0).await.unwrap();
    assert!(!watch.still_current(&pass), "a restore writes watermarks");

    let watch = coordinator.store_epoch.watch();
    coordinator.unregister_wallet(wallet_id).await;
    assert!(!watch.still_current(&pass));

    let watch = coordinator.store_epoch.watch();
    coordinator
        .clear(&WipeCountingPersistence::default())
        .await
        .unwrap();
    assert!(
        !watch.still_current(&[]),
        "Clear resets the shared tree under every pass"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Records the shielded part of every changeset queued to it, running
/// `on_store` (if set) as each one arrives.
#[derive(Default)]
struct RoundRecordingPersistence(
    std::sync::Mutex<Vec<ShieldedChangeSet>>,
    std::sync::Mutex<Option<Box<dyn FnMut() + Send>>>,
);

impl PlatformWalletPersistence for RoundRecordingPersistence {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if let Some(on_store) = self.1.lock().unwrap().as_mut() {
            on_store();
        }
        self.0
            .lock()
            .unwrap()
            .push(changeset.shielded.unwrap_or_default());
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(Default::default())
    }
}

/// A pass's changeset reaches the host only for subwallets whose store
/// state no lifecycle change purged after the pass committed it: a re-bind
/// dropping an account, an unregister (even one followed by a same-key
/// re-bind) or a Clear must not see that state come back through a
/// replacement persister. A restore purges nothing, so it keeps the slice.
#[tokio::test]
async fn should_not_queue_a_completed_pass_to_state_purged_after_its_commit() {
    use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};

    let dir = temp_dir("fan_out_after_lifecycle");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let views = |account| {
        OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, account)
            .expect("derive viewing keys")
            .viewing_keys()
    };
    let account = |index| SubwalletId::new(wallet_id, index);
    let rebind = |accounts: &'static [u32]| {
        let coordinator = &coordinator;
        async move {
            let recorder = Arc::new(RoundRecordingPersistence::default());
            let account_views: BTreeMap<u32, AccountViewingKeys> =
                accounts.iter().map(|a| (*a, views(*a))).collect();
            coordinator
                .register_wallet(
                    wallet_id,
                    account_views,
                    WalletPersister::new(wallet_id, recorder.clone()),
                )
                .await
                .unwrap();
            recorder
        }
    };
    // A pass's changeset covers the accounts it scanned.
    let queue_pass = |epoch, scanned: &'static [u32]| {
        let coordinator = &coordinator;
        async move {
            let mut cs = ShieldedChangeSet::default();
            for index in scanned {
                cs.record_synced_index(account(*index), 4096);
            }
            coordinator.queue_pass_changeset(&epoch, cs).await;
        }
    };
    let delivered = |recorder: &RoundRecordingPersistence| -> Vec<BTreeMap<SubwalletId, u64>> {
        let rounds = recorder.0.lock().unwrap();
        rounds.iter().map(|cs| cs.synced_indices.clone()).collect()
    };

    let old = rebind(&[0, 1]).await;
    let epoch = coordinator.store_epoch.watch();
    let replacement = rebind(&[0]).await;
    queue_pass(epoch, &[0, 1]).await;
    assert!(delivered(&old).is_empty());
    assert_eq!(
        delivered(&replacement),
        vec![BTreeMap::from([(account(0), 4096)])],
        "the dropped account's watermark must not reach the replacement persister"
    );

    let epoch = coordinator.store_epoch.watch();
    let snapshot = ShieldedSyncStartState {
        per_subwallet: BTreeMap::from([(
            account(0),
            ShieldedSubwalletStartState {
                has_sync_state: true,
                last_synced_index: 1024,
                ..Default::default()
            },
        )]),
        ..Default::default()
    };
    coordinator
        .restore_for_wallet(wallet_id, &snapshot)
        .await
        .unwrap();
    queue_pass(epoch, &[0]).await;
    assert_eq!(
        delivered(&replacement).last(),
        Some(&BTreeMap::from([(account(0), 4096)])),
        "a restore keeps the pass's results, so the host still needs them"
    );

    let epoch = coordinator.store_epoch.watch();
    coordinator.unregister_wallet(wallet_id).await;
    let same_keys = rebind(&[0]).await;
    queue_pass(epoch, &[0]).await;
    assert!(
        delivered(&same_keys).is_empty(),
        "an unregister purged the state even though the same keys came back"
    );

    let epoch = coordinator.store_epoch.watch();
    coordinator
        .clear(&WipeCountingPersistence::default())
        .await
        .unwrap();
    let after_clear = rebind(&[0]).await;
    queue_pass(epoch, &[0]).await;
    assert!(
        delivered(&after_clear).is_empty(),
        "nothing from before a Clear reaches the re-bound wallet"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A re-bind that drops an account keeps the account's store state when
/// a spend saved its record from it after the bind's check (the
/// `holds_a_spend` branch), so it does not mark that state purged: a pass that
/// committed a receipt for the account before the re-bind and fans out
/// after it still hands the host the note and its watermark. Otherwise
/// the store's watermark would move past a note the host never got, and
/// a later re-bind restoring from the host's rows would never find it.
#[tokio::test]
async fn should_queue_a_pass_to_a_dropped_account_kept_for_its_spend() {
    use crate::wallet::shielded::store::PendingRedrive;

    let dir = temp_dir("fan_out_after_kept_drop");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let views = |account| {
        OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, account)
            .expect("derive viewing keys")
            .viewing_keys()
    };
    let account = |index| SubwalletId::new(wallet_id, index);
    let register = |accounts: &'static [u32], recorder: Arc<RoundRecordingPersistence>| {
        let account_views: BTreeMap<u32, AccountViewingKeys> =
            accounts.iter().map(|a| (*a, views(*a))).collect();
        coordinator.register_wallet(
            wallet_id,
            account_views,
            WalletPersister::new(wallet_id, recorder),
        )
    };
    register(&[0, 1], Arc::new(RoundRecordingPersistence::default()))
        .await
        .unwrap();

    // A pass over both accounts commits a receipt and the watermarks,
    // and has not fanned out yet.
    let epoch = coordinator.store_epoch.watch();
    let received = test_note([0xB1; 32], 3, false);
    let mut pass = ShieldedChangeSet::default();
    {
        let mut store = coordinator.store().write().await;
        store.save_note(account(1), &received).unwrap();
        for index in [0, 1] {
            store
                .set_last_synced_note_index(account(index), 4096)
                .unwrap();
            pass.record_synced_index(account(index), 4096);
        }
        pass.record_note(account(1), received.clone());
    }

    // The re-bind dropping account 1 passes its check for unresolved
    // spends, then waits for the fan-out lock. A spend from account 1
    // saves its record meanwhile.
    let fan_out = coordinator.fan_out.lock().await;
    let replacement = Arc::new(RoundRecordingPersistence::default());
    let rebind = register(&[0], replacement.clone());
    futures::pin_mut!(rebind);
    assert!(
        futures::poll!(rebind.as_mut()).is_pending(),
        "the re-bind passed its check and waits for the fan-out lock"
    );
    coordinator
        .store()
        .try_write()
        .expect("the re-bind must release the store before waiting for fan-out")
        .arm_redrive(
            account(1),
            PendingRedrive {
                activity_id: [0xA1; 32],
                anchor: [0xA2; 32],
                nullifiers: vec![[0xC1; 32]],
                st_bytes: vec![0],
                attempts: 0,
                identity_nonce_finalized: false,
                identity_user_abandoned: false,
                anchor_height: Some(1),
                // An unresolved spend keeps the dropped account; no
                // fee-bound recovery attempt is needed for that.
                spend_context: None,
            },
        )
        .unwrap();
    drop(fan_out);
    rebind.await.unwrap();
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .last_synced_note_index(account(1))
            .unwrap(),
        4096,
        "the dropped account holding a spend keeps its store state"
    );
    coordinator.queue_pass_changeset(&epoch, pass).await;

    let rounds = replacement.0.lock().unwrap();
    assert!(
        rounds.iter().any(
            |round| round.notes_saved.get(&account(1)).is_some_and(|notes| notes
                .iter()
                .any(|note| note.nullifier == received.nullifier))
        ),
        "the kept account's receipt reaches the host: {rounds:?}"
    );
    assert!(
        rounds
            .iter()
            .any(|round| round.synced_indices.get(&account(1)) == Some(&4096)),
        "the kept account's watermark reaches the host: {rounds:?}"
    );
    drop(rounds);

    let _ = std::fs::remove_dir_all(&dir);
}

/// A re-bind whose purge of a dropped account fails leaves that account's
/// store state in place, so it must not mark it purged: a pass that
/// committed a receipt for the account before the re-bind still hands the
/// host the note together with the watermark the store kept.
#[tokio::test]
async fn should_queue_a_pass_to_a_dropped_account_whose_purge_failed() {
    let dir = temp_dir("fan_out_after_failed_purge");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let views = |account| {
        OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, account)
            .expect("derive viewing keys")
            .viewing_keys()
    };
    let account = |index| SubwalletId::new(wallet_id, index);
    let register = |accounts: &'static [u32], recorder: Arc<RoundRecordingPersistence>| {
        let account_views: BTreeMap<u32, AccountViewingKeys> =
            accounts.iter().map(|a| (*a, views(*a))).collect();
        coordinator.register_wallet(
            wallet_id,
            account_views,
            WalletPersister::new(wallet_id, recorder),
        )
    };
    register(&[0, 1], Arc::new(RoundRecordingPersistence::default()))
        .await
        .unwrap();

    let epoch = coordinator.store_epoch.watch();
    let received = test_note([0xB2; 32], 3, false);
    let mut pass = ShieldedChangeSet::default();
    {
        let mut store = coordinator.store().write().await;
        store.save_note(account(1), &received).unwrap();
        for index in [0, 1] {
            store
                .set_last_synced_note_index(account(index), 4096)
                .unwrap();
            pass.record_synced_index(account(index), 4096);
        }
        pass.record_note(account(1), received.clone());
    }

    let conn = rusqlite::Connection::open(dir.join("tree.sqlite")).expect("open db");
    conn.execute_batch("ALTER TABLE shielded_pending_spends RENAME TO unavailable_pending_spends;")
        .expect("break schema");
    let replacement = Arc::new(RoundRecordingPersistence::default());
    let rebound = register(&[0], replacement.clone()).await;
    conn.execute_batch("ALTER TABLE unavailable_pending_spends RENAME TO shielded_pending_spends;")
        .expect("restore schema");
    rebound.unwrap();
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .last_synced_note_index(account(1))
            .unwrap(),
        4096,
        "the failed purge left the dropped account's store state"
    );
    coordinator.queue_pass_changeset(&epoch, pass).await;

    let rounds = replacement.0.lock().unwrap();
    assert!(
        rounds.iter().any(
            |round| round.notes_saved.get(&account(1)).is_some_and(|notes| notes
                .iter()
                .any(|note| note.nullifier == received.nullifier))
        ),
        "the unpurged account's receipt reaches the host: {rounds:?}"
    );
    assert!(
        rounds
            .iter()
            .any(|round| round.synced_indices.get(&account(1)) == Some(&4096)),
        "the unpurged account's watermark reaches the host: {rounds:?}"
    );
    drop(rounds);

    let _ = std::fs::remove_dir_all(&dir);
}

/// A re-bind that replaces an account's viewing key marks the old key's
/// state purged even when the purge fails, so a pass that committed under
/// the old key never hands its receipts to the replacement persister.
#[tokio::test]
async fn should_not_queue_old_key_state_to_a_rekeyed_account_whose_purge_failed() {
    let dir = temp_dir("fan_out_after_failed_rekey_purge");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let views = |seed: u8, account| {
        OrchardKeySet::from_seed(&[seed; 64], dashcore::Network::Testnet, account)
            .expect("derive viewing keys")
            .viewing_keys()
    };
    let account = |index| SubwalletId::new(wallet_id, index);
    let register = |seed_of_account_1: u8, recorder: Arc<RoundRecordingPersistence>| {
        let account_views: BTreeMap<u32, AccountViewingKeys> =
            [(0, views(0x42, 0)), (1, views(seed_of_account_1, 1))]
                .into_iter()
                .collect();
        coordinator.register_wallet(
            wallet_id,
            account_views,
            WalletPersister::new(wallet_id, recorder),
        )
    };
    register(0x42, Arc::new(RoundRecordingPersistence::default()))
        .await
        .unwrap();

    let epoch = coordinator.store_epoch.watch();
    let received = test_note([0xB3; 32], 3, false);
    let mut pass = ShieldedChangeSet::default();
    {
        let mut store = coordinator.store().write().await;
        store.save_note(account(1), &received).unwrap();
        store.set_last_synced_note_index(account(1), 4096).unwrap();
        pass.record_synced_index(account(1), 4096);
        pass.record_note(account(1), received.clone());
    }

    let conn = rusqlite::Connection::open(dir.join("tree.sqlite")).expect("open db");
    conn.execute_batch("ALTER TABLE shielded_pending_spends RENAME TO unavailable_pending_spends;")
        .expect("break schema");
    let replacement = Arc::new(RoundRecordingPersistence::default());
    let rebound = register(0x43, replacement.clone()).await;
    conn.execute_batch("ALTER TABLE unavailable_pending_spends RENAME TO shielded_pending_spends;")
        .expect("restore schema");
    rebound.unwrap();
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .last_synced_note_index(account(1))
            .unwrap(),
        4096,
        "the injected purge failure must leave the old watermark in the store"
    );
    coordinator.queue_pass_changeset(&epoch, pass).await;

    let rounds = replacement.0.lock().unwrap();
    assert!(
        !rounds
            .iter()
            .any(|round| round.notes_saved.contains_key(&account(1))
                || round.synced_indices.contains_key(&account(1))),
        "the old key's receipt and watermark must not reach the replacement persister: {rounds:?}"
    );
    drop(rounds);

    let _ = std::fs::remove_dir_all(&dir);
}

/// A send that spends one of a pass's notes after the pass's commit must
/// not have that spend reverted on the host by the pass's stale unspent
/// copy, whether it finalizes before the fan-out or during the host write.
#[tokio::test]
async fn should_not_let_a_pass_revert_a_spend_finalized_after_its_commit() {
    let dir = temp_dir("fan_out_after_spend");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let recorder = Arc::new(RoundRecordingPersistence::default());
    let views = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
        .expect("derive viewing keys")
        .viewing_keys();
    coordinator
        .register_wallet(
            wallet_id,
            BTreeMap::from([(0, views)]),
            WalletPersister::new(wallet_id, recorder.clone()),
        )
        .await
        .unwrap();
    // The pass commits both notes unspent.
    let (before, during) = (
        test_note([0xA1; 32], 7, false),
        test_note([0xA2; 32], 8, false),
    );
    let epoch = coordinator.store_epoch.watch();
    let mut pass = ShieldedChangeSet::default();
    for note in [&before, &during] {
        coordinator
            .store()
            .write()
            .await
            .save_note(id, note)
            .unwrap();
        pass.record_note(id, note.clone());
    }

    // One send finalizes before the fan-out, the other during its host
    // write (the store is free then: no guard spans host I/O).
    coordinator
        .store()
        .write()
        .await
        .mark_spent(id, &before.nullifier)
        .unwrap();
    let store = Arc::clone(coordinator.store());
    let nullifier = during.nullifier;
    *recorder.1.lock().unwrap() = Some(Box::new(move || {
        if let Ok(mut store) = store.try_write() {
            store.mark_spent(id, &nullifier).unwrap();
        }
    }));
    coordinator.queue_pass_changeset(&epoch, pass).await;

    let rounds = recorder.0.lock().unwrap();
    let spent =
        |nullifier: &[u8; 32]| {
            rounds.iter().rev().find_map(|round| {
                round
                    .nullifiers_spent
                    .get(&id)
                    .is_some_and(|spent| spent.contains(nullifier))
                    .then_some(true)
                    .or_else(|| {
                        round.notes_saved.get(&id)?.iter().find_map(|note| {
                            (note.nullifier == *nullifier).then_some(note.is_spent)
                        })
                    })
            })
        };
    assert_eq!(
        spent(&before.nullifier),
        Some(true),
        "spent before the fan-out"
    );
    assert_eq!(
        spent(&during.nullifier),
        Some(true),
        "spent during the host write: a correction round must follow"
    );
    drop(rounds);

    let _ = std::fs::remove_dir_all(&dir);
}

/// A send can confirm a note a pass found before the pass's receipt
/// round reaches the host, which then has no row for `nullifiers_spent`
/// to flip. The spend's round carries the note itself, so a host that
/// keeps a spent flag ([`ShieldedChangeSet::notes_saved`]) ends with it
/// spent even when the pass's correction round never lands.
#[tokio::test]
async fn should_keep_a_note_spent_when_its_spend_reaches_the_host_before_its_receipt() {
    let dir = temp_dir("spend_before_receipt");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let recorder = Arc::new(RoundRecordingPersistence::default());
    let views = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
        .expect("derive viewing keys")
        .viewing_keys();
    coordinator
        .register_wallet(
            wallet_id,
            BTreeMap::from([(0, views)]),
            WalletPersister::new(wallet_id, recorder.clone()),
        )
        .await
        .unwrap();

    // The pass commits a new note; its receipt round is still pending.
    let note = test_note([0xA3; 32], 9, false);
    let epoch = coordinator.store_epoch.watch();
    coordinator
        .store()
        .write()
        .await
        .save_note(id, &note)
        .unwrap();
    let mut pass = ShieldedChangeSet::default();
    pass.record_note(id, note.clone());

    // A send confirms it first, then the pass delivers its receipt.
    super::super::operations::mark_notes_spent(
        coordinator.store(),
        Some(&WalletPersister::new(wallet_id, recorder.clone())),
        wallet_id,
        id,
        std::slice::from_ref(&note),
    )
    .await
    .unwrap();
    coordinator.queue_pass_changeset(&epoch, pass).await;

    // Replay the spend and receipt rounds onto a host that keeps spent
    // flags, dropping the correction round as if it had failed.
    let rounds = recorder.0.lock().unwrap();
    assert!(rounds.len() >= 2, "a spend round, then the receipt round");
    let mut host: BTreeMap<[u8; 32], bool> = BTreeMap::new();
    for round in &rounds[..2] {
        for saved in round.notes_saved.get(&id).into_iter().flatten() {
            *host.entry(saved.nullifier).or_default() |= saved.is_spent;
        }
        for nullifier in round.nullifiers_spent.get(&id).into_iter().flatten() {
            if let Some(spent) = host.get_mut(nullifier) {
                *spent = true;
            }
        }
    }
    assert_eq!(
        host.get(&note.nullifier),
        Some(&true),
        "the receipt landing after the spend must not leave the note selectable"
    );
    drop(rounds);

    let _ = std::fs::remove_dir_all(&dir);
}

/// A spend's round saves the store's copy of the note, not the one taken
/// when it was selected: a sync pass that re-saved the note with newer
/// metadata in between must not have it rolled back on the host.
#[tokio::test]
async fn should_save_the_current_note_not_the_selection_copy_when_a_spend_confirms() {
    let dir = temp_dir("spend_saves_current_note");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let recorder = Arc::new(RoundRecordingPersistence::default());

    let selected = test_note([0xA4; 32], 10, false);
    let rescanned = ShieldedNote {
        block_height: selected.block_height + 50,
        ..selected.clone()
    };
    {
        let mut store = coordinator.store().write().await;
        store.save_note(id, &selected).unwrap();
        // A sync pass re-saves it between selection and confirmation.
        store.save_note(id, &rescanned).unwrap();
    }
    super::super::operations::mark_notes_spent(
        coordinator.store(),
        Some(&WalletPersister::new(wallet_id, recorder.clone())),
        wallet_id,
        id,
        std::slice::from_ref(&selected),
    )
    .await
    .unwrap();

    let rounds = recorder.0.lock().unwrap();
    let saved = rounds[0]
        .notes_saved
        .get(&id)
        .expect("the spend saves the note");
    assert_eq!(saved.len(), 1);
    assert!(saved[0].is_spent);
    assert_eq!(
        saved[0].block_height, rescanned.block_height,
        "the spend must not roll back the re-saved metadata"
    );
    drop(rounds);

    let _ = std::fs::remove_dir_all(&dir);
}

/// A spend's round reaches the host before any sync pass can commit a
/// newer copy of the note, so a pass's later round can't overtake it with
/// metadata the spend then rolls back. The guard it holds over the round
/// is a read guard, so balance reads still go ahead.
#[tokio::test]
async fn should_keep_writers_but_not_readers_out_during_a_spend_round() {
    let dir = temp_dir("spend_round_under_read_guard");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let recorder = Arc::new(RoundRecordingPersistence::default());

    let note = test_note([0xA5; 32], 11, false);
    coordinator
        .store()
        .write()
        .await
        .save_note(id, &note)
        .unwrap();
    let store = Arc::clone(coordinator.store());
    let during_round = Arc::new(std::sync::Mutex::new(None));
    let observed = Arc::clone(&during_round);
    *recorder.1.lock().unwrap() = Some(Box::new(move || {
        observed
            .lock()
            .unwrap()
            .get_or_insert((store.try_write().is_ok(), store.try_read().is_ok()));
    }));
    super::super::operations::mark_notes_spent(
        coordinator.store(),
        Some(&WalletPersister::new(wallet_id, recorder.clone())),
        wallet_id,
        id,
        std::slice::from_ref(&note),
    )
    .await
    .unwrap();

    let (writer_got_in, reader_got_in) = during_round
        .lock()
        .unwrap()
        .expect("the spend queues a round");
    assert!(
        !writer_got_in,
        "no pass may commit while the spend's round is being delivered"
    );
    assert!(reader_got_in, "reads must not wait out the spend's round");
    assert_eq!(recorder.0.lock().unwrap().len(), 1);

    let _ = std::fs::remove_dir_all(&dir);
}

/// Clear must not wipe the host while a spend's round is still on its way
/// to it. Clear has the host delete its shielded rows before it returns,
/// and the round carries the whole note, so landing after that deletion
/// would put the deleted note back. The round here is held up in the host
/// (as one waiting on the persister's round lock would be) while Clear
/// runs.
#[tokio::test]
async fn should_not_let_a_delayed_spend_round_recreate_a_note_after_clear() {
    let dir = temp_dir("spend_round_vs_clear");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let recorder = Arc::new(RoundRecordingPersistence::default());

    let note = test_note([0xA6; 32], 12, false);
    coordinator
        .store()
        .write()
        .await
        .save_note(id, &note)
        .unwrap();
    let (parked_tx, parked_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let mut park = Some((parked_tx, release_rx));
    *recorder.1.lock().unwrap() = Some(Box::new(move || {
        if let Some((parked, release)) = park.take() {
            let _ = parked.send(());
            let _ = release.recv();
        }
    }));
    // The host round blocks its thread, so the send runs on its own.
    let spend = {
        let store = Arc::clone(coordinator.store());
        let persister = WalletPersister::new(wallet_id, recorder.clone());
        let note = note.clone();
        std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .build()
                .expect("spend runtime")
                .block_on(super::super::operations::mark_notes_spent(
                    &store,
                    Some(&persister),
                    wallet_id,
                    id,
                    std::slice::from_ref(&note),
                ))
        })
    };
    tokio::time::timeout(Duration::from_secs(5), parked_rx)
        .await
        .expect("timed out waiting for the spend's host round")
        .expect("the spend's round reaches the host");

    // Clear wipes the host's rows before it returns; the host notes how
    // many rounds had landed when its wipe ran.
    let landed_at_wipe = Arc::new(std::sync::Mutex::new(Vec::new()));
    let host = {
        let rounds = Arc::clone(&recorder);
        let landed_at_wipe = Arc::clone(&landed_at_wipe);
        RecordingPersister::new()
            .attesting(crate::changeset::PersistenceCapabilities::SHIELDED_STATE_WIPE)
            .on_wipe(move || {
                let landed = rounds.0.lock().unwrap().len();
                landed_at_wipe.lock().unwrap().push(landed);
            })
    };
    let clear = coordinator.clear(&host);
    tokio::pin!(clear);
    match tokio::time::timeout(Duration::from_millis(200), clear.as_mut()).await {
        Ok(cleared) => {
            cleared.unwrap();
            release_tx.send(()).unwrap();
        }
        Err(_) => {
            // Clear is still waiting, with the round held up in the host:
            // it must not have wiped the host yet, or the round lands on
            // the wiped rows whatever Clear waits for afterwards.
            assert_eq!(
                host.wipe_count(),
                0,
                "the host was wiped while the spend's round was still on its way"
            );
            release_tx.send(()).unwrap();
            clear.await.unwrap();
        }
    }
    assert_eq!(host.wipe_count(), 1);
    let wiped_at = landed_at_wipe.lock().unwrap()[0];
    spend.join().expect("spend thread").unwrap();

    {
        let rounds = recorder.0.lock().unwrap();
        assert_eq!(rounds.len(), 1, "the spend's round");
        assert!(
            rounds[0].notes_saved.contains_key(&id),
            "the spend's round saves the note"
        );
        let recreated: Vec<_> = rounds[wiped_at..]
            .iter()
            .filter_map(|round| round.notes_saved.get(&id))
            .flatten()
            .collect();
        assert!(
            recreated.is_empty(),
            "a spend round landing after the host's wipe recreates the deleted note"
        );
    }
    assert!(coordinator
        .store()
        .read()
        .await
        .get_note(id, &note.nullifier)
        .unwrap()
        .is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

/// A changed-set re-register purges ONLY the dropped subwallet's
/// store state: accounts that remain bound with the same viewing
/// key keep their in-memory notes and watermark across the
/// re-bind, and the persister handle survives throughout. This is
/// the account-set-change analog of the identical-re-bind fast
/// path — a registration replacement racing an in-flight sync
/// pass can no longer wipe results for accounts the caller kept.
#[tokio::test]
async fn changed_set_reregister_keeps_retained_account_state_and_purges_dropped() {
    let dir = temp_dir("reg_partial_purge");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let keep = SubwalletId::new(wallet_id, 0);
    let drop_id = SubwalletId::new(wallet_id, 1);

    // Register accounts {0, 1} and give both live store state.
    let views0 = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
        .expect("derive viewing keys")
        .viewing_keys();
    let views1 = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 1)
        .expect("derive viewing keys")
        .viewing_keys();
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
    let mut both = BTreeMap::new();
    both.insert(0u32, views0.clone());
    both.insert(1u32, views1);
    coordinator
        .register_wallet(wallet_id, both, persister.clone())
        .await
        .expect("register wallet");
    {
        let mut store = coordinator.store().write().await;
        store
            .save_note(keep, &test_note([0xA0; 32], 10, false))
            .unwrap();
        store.set_last_synced_note_index(keep, 500).unwrap();
        store
            .save_note(drop_id, &test_note([0xB0; 32], 11, false))
            .unwrap();
        store.set_last_synced_note_index(drop_id, 500).unwrap();
    }

    // Re-register with only account 0.
    let mut only0 = BTreeMap::new();
    only0.insert(0u32, views0);
    coordinator
        .register_wallet(wallet_id, only0, persister)
        .await
        .expect("register wallet");

    let store = coordinator.store().read().await;
    assert_eq!(
        store.get_unspent_notes(keep).unwrap().len(),
        1,
        "retained account keeps its notes across a changed-set re-bind"
    );
    assert_eq!(
        store.last_synced_note_index(keep).unwrap(),
        500,
        "retained account keeps its watermark across a changed-set re-bind"
    );
    assert!(
        store.get_all_notes(drop_id).unwrap().is_empty(),
        "dropped account's notes are purged"
    );
    assert_eq!(
        store.last_synced_note_index(drop_id).unwrap(),
        0,
        "dropped account's watermark is purged"
    );
    drop(store);
    assert!(
        coordinator.persisters.read().await.contains_key(&wallet_id),
        "the persister handle survives the whole re-bind"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Re-registering the same account index under a DIFFERENT viewing
/// key purges its store state: the stored notes were decrypted
/// under — and belong to — the old key, and must not survive into
/// the new registration.
#[tokio::test]
async fn rekeyed_account_state_is_purged_on_reregister() {
    let dir = temp_dir("reg_rekey_purge");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);

    {
        let mut store = coordinator.store().write().await;
        store
            .save_note(id, &test_note([0xC0; 32], 3, false))
            .unwrap();
        store.set_last_synced_note_index(id, 42).unwrap();
    }

    // Same account index, different seed ⇒ different FVK.
    let rekeyed = OrchardKeySet::from_seed(&[0x99u8; 64], dashcore::Network::Testnet, 0)
        .expect("derive viewing keys")
        .viewing_keys();
    let mut views = BTreeMap::new();
    views.insert(0u32, rekeyed);
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
    coordinator
        .register_wallet(wallet_id, views, persister)
        .await
        .expect("register wallet");

    let store = coordinator.store().read().await;
    assert!(
        store.get_all_notes(id).unwrap().is_empty(),
        "a re-keyed account's old-key notes must not survive"
    );
    assert_eq!(store.last_synced_note_index(id).unwrap(), 0);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_reject_rekey_without_replacing_keys_or_purging_guarded_notes() {
    let dir = temp_dir("reg_rekey_identity_guard");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let old_views = coordinator
        .accounts
        .read()
        .await
        .get(&id)
        .expect("old account")
        .clone();
    let identity_guard = super::super::store::PendingRedrive {
        activity_id: [0x71; 32],
        anchor: [0x72; 32],
        nullifiers: vec![],
        st_bytes: vec![0x73; 64],
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context: None,
        anchor_height: None,
    };
    coordinator
        .store()
        .write()
        .await
        .arm_redrive(id, identity_guard.clone())
        .expect("arm identity guard");

    let rekeyed = OrchardKeySet::from_seed(&[0x99u8; 64], dashcore::Network::Testnet, 0)
        .expect("derive viewing keys")
        .viewing_keys();
    let mut views = BTreeMap::new();
    views.insert(0u32, rekeyed.clone());
    {
        let mut store = coordinator.store().write().await;
        store
            .save_note(id, &test_note([0xC0; 32], 3, false))
            .unwrap();
        store.set_last_synced_note_index(id, 77).unwrap();
    }
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
    coordinator
        .register_wallet(wallet_id, views, persister)
        .await
        .expect_err("guarded rekey must fail");

    assert_eq!(
        coordinator
            .accounts
            .read()
            .await
            .get(&id)
            .expect("guarded account")
            .to_fvk_bytes(),
        old_views.to_fvk_bytes(),
        "a rejected registration must retain the original key"
    );
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .pending_redrives(id)
            .expect("identity guard"),
        vec![identity_guard.clone()]
    );

    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .last_synced_note_index(id)
            .unwrap(),
        77,
        "a rejected registration must not purge the original notes or watermark"
    );
    coordinator
        .store()
        .write()
        .await
        .clear_redrive(id, &identity_guard.activity_id)
        .unwrap();
    coordinator
        .register_wallet(
            wallet_id,
            BTreeMap::from([(0, rekeyed.clone())]),
            WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence)),
        )
        .await
        .unwrap();
    assert_eq!(
        coordinator
            .accounts
            .read()
            .await
            .get(&id)
            .unwrap()
            .to_fvk_bytes(),
        rekeyed.to_fvk_bytes()
    );
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .last_synced_note_index(id)
            .unwrap(),
        0
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_reject_omitting_guarded_account_including_after_restart() {
    let dir = temp_dir("reg_omitted_guard");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    coordinator
        .store()
        .write()
        .await
        .arm_redrive(
            id,
            super::super::store::PendingRedrive {
                activity_id: [0x71; 32],
                anchor: [0x72; 32],
                nullifiers: vec![],
                st_bytes: vec![0x73; 64],
                attempts: 0,
                identity_nonce_finalized: true,
                identity_user_abandoned: false,
                spend_context: None,
                anchor_height: None,
            },
        )
        .unwrap();
    let views = OrchardKeySet::from_seed(&[0x42; 64], dashcore::Network::Testnet, 1)
        .unwrap()
        .viewing_keys();
    let registration = BTreeMap::from([(1, views)]);
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
    assert!(coordinator
        .register_wallet(wallet_id, registration.clone(), persister.clone())
        .await
        .is_err());
    assert_eq!(coordinator.registered_subwallets().await, vec![id]);
    // Reopen the durable store with no in-memory accounts, as at startup.
    let path = coordinator.db_path.clone();
    drop(coordinator);
    let store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    let restarted = NetworkShieldedCoordinator::new(
        Arc::new(dash_sdk::Sdk::new_mock()),
        dashcore::Network::Testnet,
        path,
        store,
    );
    assert!(
        restarted
            .register_wallet(wallet_id, registration, persister)
            .await
            .is_err(),
        "durable guard must prevent omission even before its owner is registered"
    );
    assert!(restarted.registered_subwallets().await.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Hydration-flag mechanics: unset by default, set/cleared via
/// `mark_hydrated`, cleared by a changed-set re-register (the new
/// shape hasn't been hydrated) but preserved by an identical
/// re-register (the fast path's precondition), and cleared by
/// unregister.
#[tokio::test]
async fn hydration_flag_follows_registration_lifecycle() {
    let dir = temp_dir("hydration_flag");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];

    assert!(!coordinator.is_hydrated(wallet_id).await, "unset initially");
    coordinator.mark_hydrated(wallet_id, true).await;
    assert!(coordinator.is_hydrated(wallet_id).await);

    // Identical re-register preserves the flag.
    let views0 = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
        .expect("derive viewing keys")
        .viewing_keys();
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
    let mut same = BTreeMap::new();
    same.insert(0u32, views0.clone());
    coordinator
        .register_wallet(wallet_id, same.clone(), persister.clone())
        .await
        .expect("register wallet");
    assert!(
        coordinator.is_hydrated(wallet_id).await,
        "identical re-register must not clear hydration"
    );

    // Changed-set re-register clears it.
    let views1 = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 1)
        .expect("derive viewing keys")
        .viewing_keys();
    let mut expanded = same.clone();
    expanded.insert(1u32, views1);
    coordinator
        .register_wallet(wallet_id, expanded, persister.clone())
        .await
        .expect("register wallet");
    assert!(
        !coordinator.is_hydrated(wallet_id).await,
        "a changed account set invalidates prior hydration"
    );

    // And unregister clears it too.
    coordinator.mark_hydrated(wallet_id, true).await;
    coordinator.unregister_wallet(wallet_id).await;
    assert!(!coordinator.is_hydrated(wallet_id).await);

    let _ = std::fs::remove_dir_all(&dir);
}

/// A snapshot produced under a viewing key the account no longer
/// holds must not be restored: its notes are unspendable under the
/// registered key and its watermark would hide that key's own
/// history from the scan. Durable rows are keyed by
/// `(wallet_id, account_index)` only, so the snapshot's own viewing
/// key is the only thing that distinguishes them.
///
/// The second half pins that the filter is key-based, not a blanket
/// skip: the same snapshot restores once its key matches.
#[tokio::test]
async fn restore_skips_a_snapshot_produced_under_a_different_viewing_key() {
    use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};

    let dir = temp_dir("restore_rekeyed");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);

    // `coordinator_with_one_wallet` registers account 0 under the
    // 0x42 seed's key; stage a snapshot from a different one.
    let old_key = OrchardKeySet::from_seed(&[0x99u8; 64], dashcore::Network::Testnet, 0)
        .expect("derive viewing keys")
        .viewing_keys();
    let mut snapshot = ShieldedSyncStartState::default();
    snapshot.per_subwallet.insert(
        id,
        ShieldedSubwalletStartState {
            notes: vec![test_note([0xD0; 32], 7, false)],
            last_synced_index: 5_000,
            ..Default::default()
        },
    );
    snapshot
        .viewing_keys
        .insert(id, old_key.to_fvk_bytes().to_vec());

    coordinator
        .restore_for_wallet(wallet_id, &snapshot)
        .await
        .expect("restore reports success, having skipped the stale subwallet");

    {
        let store = coordinator.store().read().await;
        assert!(
            store.get_all_notes(id).unwrap().is_empty(),
            "notes decrypted under a replaced viewing key must not be restored"
        );
        assert_eq!(
            store.last_synced_note_index(id).unwrap(),
            0,
            "the replaced key's watermark must not carry over — it would make the \
                 scan skip the range holding the registered key's own notes"
        );
    }

    // Same snapshot, now carrying the registered key: restored.
    let current_key = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
        .expect("derive viewing keys")
        .viewing_keys();
    snapshot
        .viewing_keys
        .insert(id, current_key.to_fvk_bytes().to_vec());
    coordinator
        .restore_for_wallet(wallet_id, &snapshot)
        .await
        .expect("restore");

    let store = coordinator.store().read().await;
    assert_eq!(
        store.get_all_notes(id).unwrap().len(),
        1,
        "a snapshot matching the registered key restores as before"
    );
    assert_eq!(store.last_synced_note_index(id).unwrap(), 5_000);
    drop(store);

    let _ = std::fs::remove_dir_all(&dir);
}

/// An install transaction excludes wallet removal for its whole
/// scope. Without that, an `unregister_wallet` could purge between a
/// bind's registration check and its restore, and the restore would
/// repopulate the state the removal just dropped — then mark the
/// removed wallet hydrated.
///
/// Paused clock: `sleep` fires only once nothing is runnable, so the
/// assertion means "the runtime had no work left and the unregister
/// still had not landed" rather than "200 ms passed".
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn install_transaction_blocks_unregister_until_it_commits() {
    let dir = temp_dir("install_excludes_unregister");
    let coordinator = Arc::new(coordinator_with_one_wallet(&dir).await);
    let wallet_id: WalletId = [0x11; 32];

    let admission = coordinator.admit().await.unwrap();
    let install = admission.begin_install(wallet_id).await;
    let remover = {
        let coordinator = Arc::clone(&coordinator);
        tokio::spawn(async move { coordinator.unregister_wallet(wallet_id).await })
    };

    // Long enough that an unserialized unregister (a couple of
    // in-memory map writes) would certainly have landed.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !coordinator.registered_subwallets().await.is_empty(),
        "unregister must wait for the in-flight install transaction to commit"
    );

    drop(install);
    remover.await.expect("unregister task");
    assert!(
        coordinator.registered_subwallets().await.is_empty(),
        "the queued unregister runs as soon as the transaction commits"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// The store keeps the number of every identity account a wallet has had
/// registered: through a Clear, which wipes the host's viewing key rows,
/// and across a reopen. A removal of the wallet drops them.
#[tokio::test]
async fn should_keep_identity_accounts_through_a_clear_and_drop_them_with_the_wallet() {
    let dir = temp_dir("identity_accounts_kept");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let tip = crate::shielded_identity_account_index(7).expect("a tip account");
    let views = |account: u32| {
        OrchardKeySet::from_seed(&[0u8; 64], dashcore::Network::Testnet, account)
            .expect("derive keys")
            .viewing_keys()
    };
    assert!(coordinator
        .kept_identity_accounts(wallet_id)
        .await
        .is_empty());
    coordinator
        .register_wallet(
            wallet_id,
            BTreeMap::from([(0u32, views(0)), (tip, views(tip))]),
            WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence)),
        )
        .await
        .expect("register with a tip account");
    let kept = BTreeSet::from([tip]);
    assert_eq!(coordinator.kept_identity_accounts(wallet_id).await, kept);

    coordinator
        .clear(&WipeCountingPersistence::default())
        .await
        .expect("clear");
    assert_eq!(coordinator.kept_identity_accounts(wallet_id).await, kept);
    let reopened = || {
        FileBackedShieldedStore::open_file_view(coordinator.db_path(), 100)
            .expect("reopen the store")
            .kept_identity_accounts()
            .clone()
    };
    assert_eq!(
        reopened(),
        BTreeMap::from([(wallet_id, kept)]),
        "the next process reads them from the store"
    );

    coordinator.unregister_wallet(wallet_id).await;
    assert!(coordinator
        .kept_identity_accounts(wallet_id)
        .await
        .is_empty());
    assert!(reopened().is_empty(), "a removed wallet's are dropped");

    let _ = std::fs::remove_dir_all(&dir);
}

/// A bind dropped while its registration waited for the account registry
/// leaves the wallet unbound: a payment is admitted only for a wallet
/// whose accounts a sync pass reads, and those were never installed.
#[tokio::test]
async fn should_leave_a_wallet_unbound_when_its_registration_is_dropped_midway() {
    let dir = temp_dir("register_dropped");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    coordinator
        .clear(&WipeCountingPersistence::default())
        .await
        .expect("clear");
    assert!(!coordinator.is_wallet_registered(wallet_id).await);

    let views = OrchardKeySet::from_seed(&[0u8; 64], dashcore::Network::Testnet, 0)
        .expect("derive keys")
        .viewing_keys();
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
    {
        // A sync pass reads the registry: the registration waits for it.
        let pass = coordinator.accounts.read().await;
        let mut registration = std::pin::pin!(coordinator.register_wallet(
            wallet_id,
            BTreeMap::from([(0u32, views)]),
            persister,
        ));
        assert!(
            futures::poll!(registration.as_mut()).is_pending(),
            "the registration waits for the account registry"
        );
        drop(pass);
    }

    assert!(coordinator.registered_subwallets().await.is_empty());
    assert!(
        !coordinator.is_wallet_registered(wallet_id).await,
        "no payment is admitted for a wallet whose accounts were never installed"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Clear must wait for an in-flight install transaction, purge and
/// host wipe included. The admission is taken before the store reset so
/// the purge cannot land between a bind's registration and its
/// restore — the bind would then put its snapshot back into the
/// store Clear had just emptied, which the host reads as "Clear did
/// nothing".
///
/// Paused clock, same reasoning as the unregister test above.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn clear_waits_for_an_in_flight_install_transaction() {
    let dir = temp_dir("clear_vs_install");
    let coordinator = Arc::new(coordinator_with_one_wallet(&dir).await);
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    {
        let mut store = coordinator.store().write().await;
        store
            .save_note(id, &test_note([0xF0; 32], 3, false))
            .unwrap();
    }

    let admission = coordinator.admit().await.unwrap();
    let install = admission.begin_install(wallet_id).await;
    let host = Arc::new(WipeCountingPersistence::default());
    let clearer = {
        let coordinator = Arc::clone(&coordinator);
        let host = Arc::clone(&host);
        tokio::spawn(async move { coordinator.clear(&*host).await })
    };

    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !coordinator.registered_subwallets().await.is_empty(),
        "clear must wait for the in-flight install transaction"
    );
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .get_all_notes(id)
            .unwrap()
            .len(),
        1,
        "the store purge must be inside the mutex too — a purge landing mid-install \
             is what lets the bind restore its snapshot back over a completed Clear"
    );

    assert_eq!(
        host.wipe_count(),
        0,
        "nor may the host wipe run mid-install"
    );

    drop(install);
    drop(admission);
    clearer.await.expect("clear task").expect("clear succeeds");
    assert_eq!(host.wipe_count(), 1);
    assert!(
        coordinator.registered_subwallets().await.is_empty(),
        "the queued clear runs as soon as the transaction commits"
    );
    assert!(
        coordinator
            .store()
            .read()
            .await
            .get_all_notes(id)
            .unwrap()
            .is_empty(),
        "and it purges the store once it does"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Clear waits out an in-flight sync pass, and no pass starts while it
/// runs: one starting between Clear's store reset and its registry clear
/// would snapshot the still-bound accounts and write into the emptied
/// store, where Clear's later epoch bump can no longer undo it.
///
/// Paused clock, same reasoning as the unregister test above.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn should_wait_for_an_in_flight_sync_pass_on_clear() {
    let dir = temp_dir("clear_vs_sync");
    let coordinator = Arc::new(coordinator_with_one_wallet(&dir).await);

    let pass = coordinator.sync_pass.lock().await;
    let clearer = {
        let coordinator = Arc::clone(&coordinator);
        tokio::spawn(async move { coordinator.clear(&WipeCountingPersistence::default()).await })
    };

    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !coordinator.registered_subwallets().await.is_empty(),
        "clear must wait for the in-flight sync pass"
    );

    drop(pass);
    clearer.await.expect("clear task").expect("clear succeeds");
    assert!(coordinator.registered_subwallets().await.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

/// A non-forced pass that waited behind another honors the cooldown
/// that pass just started instead of rescanning.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn should_recheck_the_cooldown_after_waiting_for_the_pass_in_flight() {
    let dir = temp_dir("cooldown_after_pass");
    let coordinator = Arc::new(coordinator_with_one_wallet(&dir).await);

    let pass = coordinator.sync_pass.lock().await;
    let waiter = {
        let coordinator = Arc::clone(&coordinator);
        tokio::spawn(async move { coordinator.sync(false, &CancellationToken::new()).await })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    // The pass in flight caught up.
    *coordinator.last_caught_up_at.lock().unwrap() = Some(Instant::now());
    drop(pass);

    let summary = waiter.await.expect("sync task");
    assert!(summary.wallet_results.values().all(|outcome| matches!(
        outcome,
        WalletShieldedOutcome::Ok(s) if s.is_cooldown_skip
    )));
    assert!(!summary.wallet_results.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

/// `wallet_registration_matches` — the idempotent-re-bind gate:
/// true only for the exact same wallet + account → FVK map; false
/// for an unknown wallet, a different account set, or a different
/// key on the same account index.
#[tokio::test]
async fn wallet_registration_matches_detects_identical_rebind() {
    let dir = temp_dir("reg_match");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];

    let same_views = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
        .expect("derive viewing keys")
        .viewing_keys();
    let mut same = BTreeMap::new();
    same.insert(0u32, same_views.clone());
    assert!(
        coordinator
            .wallet_registration_matches(wallet_id, &same)
            .await,
        "identical wallet + account + FVK must match"
    );

    // Unknown wallet id.
    assert!(
        !coordinator
            .wallet_registration_matches([0x99; 32], &same)
            .await
    );

    // Extra account on the request side.
    let extra_views = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 1)
        .expect("derive viewing keys")
        .viewing_keys();
    let mut extra = same.clone();
    extra.insert(1u32, extra_views.clone());
    assert!(
        !coordinator
            .wallet_registration_matches(wallet_id, &extra)
            .await,
        "a changed account set must not match"
    );

    // Same account index, different key material.
    let mut different_key = BTreeMap::new();
    different_key.insert(0u32, extra_views);
    assert!(
        !coordinator
            .wallet_registration_matches(wallet_id, &different_key)
            .await,
        "a different FVK on the same account must not match"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Full release-path coverage through `release_stranded_spends` itself
/// (not just the store predicate): of two armed reservations, the one
/// whose anchor is absent from the recorded set is released while the
/// one whose anchor is still recorded survives untouched.
#[tokio::test]
async fn release_stranded_spends_releases_pruned_and_retains_recorded() {
    let dir = temp_dir("release_paths");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);

    let pruned_nf = [0xAAu8; 32];
    let pruned_anchor = [0xABu8; 32];
    let pruned_act = [0xACu8; 32];
    let live_nf = [0xBAu8; 32];
    let live_anchor = [0xBBu8; 32];
    let live_act = [0xBCu8; 32];
    {
        let mut store = coordinator.store.write().await;
        store.mark_pending(id, &pruned_nf).expect("mark pruned");
        store
            .set_pending_spend(id, &pruned_nf, pruned_anchor, pruned_act, Some(10))
            .expect("arm pruned");
        store.mark_pending(id, &live_nf).expect("mark live");
        store
            .set_pending_spend(id, &live_nf, live_anchor, live_act, Some(10))
            .expect("arm live");
    }

    // Snapshot as the pre-scan prefetch would have produced it; the
    // recorded set holds only the live anchor (the other was "pruned").
    let snapshot = vec![
        (id, (pruned_nf, pruned_anchor, Some(pruned_act), Some(10))),
        (id, (live_nf, live_anchor, Some(live_act), Some(10))),
    ];
    let recorded: HashSet<[u8; 32]> = [live_anchor].into_iter().collect();

    coordinator
        .release_stranded_spends(
            snapshot,
            PrunedAnchorEvidence {
                recorded: &recorded,
                height: 10,
                scan_covered_height: Some(10),
                heightless: None,
            },
        )
        .await;

    let remaining = coordinator
        .store
        .read()
        .await
        .stale_pending_spends(id)
        .expect("stale_pending_spends");
    assert_eq!(
        remaining.len(),
        1,
        "pruned-anchor reservation released; recorded-anchor one retained"
    );
    assert_eq!(
        remaining[0].0, live_nf,
        "the still-recorded reservation must survive"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A pass whose scan stops at a gap between two fetched ranges
/// (dashpay/platform#6109) reports no completion, as a cut-short pass
/// does, and clears the caught-up stamp: the pool holds notes it did not
/// read, so the next pass must not be skipped as caught up.
#[tokio::test]
async fn should_report_no_completion_and_clear_the_cooldown_when_the_scan_stops_at_a_gap() {
    use drive_proof_verifier::types::{ShieldedEncryptedNotes, ShieldedEncryptedNotesQuery};

    let mut sdk = dash_sdk::Sdk::new_mock();
    let count = 2048
        * u32::from(
            sdk.version()
                .drive_abci
                .query
                .shielded_queries
                .max_query_chunks,
        );
    let opaque = |n: u8| {
        let mut cmx = [0u8; 32];
        cmx[0] = n;
        ShieldedEncryptedNote {
            cmx: cmx.to_vec(),
            nullifier: vec![0xAA; 32],
            cv_net: vec![],
            encrypted_note: vec![],
        }
    };
    // The first range comes back short of the second one's start, and
    // the second holds a note: the positions between them are in neither.
    for chunk in 0..16u64 {
        let notes = match chunk {
            0 => vec![opaque(1), opaque(2)],
            1 => vec![opaque(3)],
            _ => Vec::new(),
        };
        sdk.mock()
            .expect_fetch(
                ShieldedEncryptedNotesQuery {
                    start_index: u64::from(count) * chunk,
                    count,
                },
                Some(ShieldedEncryptedNotes {
                    notes,
                    total_count: u64::from(count) + 1,
                }),
            )
            .await
            .expect("a pool range");
    }
    let dir = temp_dir("gap_pass");
    let coordinator = coordinator_with_one_wallet_on(&dir, sdk).await;
    let id = SubwalletId::new([0x11; 32], 0);
    // A stamp an earlier pass that found nothing new left.
    *coordinator.last_caught_up_at.lock().unwrap() = Some(Instant::now());

    let summary = coordinator.sync(true, &CancellationToken::new()).await;

    assert!(
        summary.wallet_results.is_empty(),
        "a pass that stopped at a gap reports no completion: {summary:?}"
    );
    assert!(
        coordinator.last_caught_up_at.lock().unwrap().is_none(),
        "the next pass is not skipped as caught up"
    );
    let store = coordinator.store.read().await;
    assert_eq!(
        store.tree_size().expect("tree"),
        2,
        "the commitments read before the gap stay appended"
    );
    assert_eq!(store.last_synced_note_index(id).expect("watermark"), 0);
    drop(store);

    let _ = std::fs::remove_dir_all(&dir);
}

/// An expired spend's row is failed under the store guard that releases
/// its reservation (dashpay/platform#6160). A top-up whose anchor is
/// proven pruned is released while its result, a snapshot showing its
/// nullifiers spent, waits for the store right behind the release: the
/// settlement must find the row already failed, report the top-up as not
/// executed, and leave the row failed.
#[tokio::test]
async fn should_fail_an_expired_spend_s_row_before_a_waiting_result_can_confirm_it() {
    let dir = temp_dir("expiry_handoff");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let anchor = [0xABu8; 32];
    let row = ShieldedActivityEntry {
        id: [0xAC; 32],
        kind: ShieldedActivityKind::IdentityTopUp {
            identity_id: [0x33; 32],
        },
        direction: ShieldedDirection::Out,
        amount: 1_500,
        fee: Some(10),
        counterparty: None,
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Pending,
        created_at_ms: 1,
        min_note_position: None,
        note_cmxs: vec![[0x7C; 32]],
        spent_nullifiers: vec![[0xA1; 32], [0xA2; 32]],
    };
    let notes: Vec<ShieldedNote> = (100u64..)
        .zip(&row.spent_nullifiers)
        .map(|(position, nullifier)| ShieldedNote {
            position,
            cmx: [0x2A; 32],
            nullifier: *nullifier,
            block_height: 5,
            is_spent: false,
            value: 1_000,
            note_data: vec![0u8; 115],
        })
        .collect();
    {
        let mut store = coordinator.store.write().await;
        store.save_activity(id, &row).expect("save the row");
        for note in &notes {
            store.save_note(id, note).expect("save the note");
            store
                .mark_pending(id, &note.nullifier)
                .expect("reserve the note");
            store
                .set_pending_spend(id, &note.nullifier, anchor, row.id, Some(10))
                .expect("arm the reservation");
        }
    }
    let snapshot = notes
        .iter()
        .map(|note| (id, (note.nullifier, anchor, Some(row.id), Some(10))))
        .collect();
    // The set proved at height 20 lacks the anchor, and the scan covers it.
    let recorded: HashSet<[u8; 32]> = HashSet::new();
    let entry = Some(row.clone());

    // Both wait for the store in turn: the release, then the settlement
    // of the top-up's result.
    let held = coordinator.store.read().await;
    let mut release = Box::pin(coordinator.release_stranded_spends(
        snapshot,
        PrunedAnchorEvidence {
            recorded: &recorded,
            height: 20,
            scan_covered_height: Some(20),
            heightless: None,
        },
    ));
    assert!(futures::poll!(&mut release).is_pending());
    let mut settlement = Box::pin(settle_affected_state_spend(
        &coordinator.store,
        None,
        wallet_id,
        id,
        &entry,
        &notes,
        "identity top up from shielded pool",
    ));
    assert!(futures::poll!(&mut settlement).is_pending());
    drop(held);
    let ((), settled) = futures::join!(release, settlement);

    assert!(
        matches!(
            settled,
            Err(PlatformWalletError::ShieldedSpendNotExecuted { .. })
        ),
        "{settled:?}"
    );
    let store = coordinator.store.read().await;
    assert_eq!(
        store
            .get_activity_by_entry_id(id, &row.id)
            .expect("read the row")
            .expect("the row")
            .status,
        ShieldedActivityStatus::Failed
    );
    let stored_notes = store.get_all_notes(id).expect("notes");
    for selected in &notes {
        assert!(
            stored_notes
                .iter()
                .any(|note| note.nullifier == selected.nullifier && note.is_spent),
            "the result proves note {} spent",
            hex::encode(selected.nullifier)
        );
    }
    drop(store);

    let _ = std::fs::remove_dir_all(&dir);
}

/// The whole sync pass, its note scan proved a block below the anchor set
/// (within the SDK's one-block tolerance): a spend built on an anchor the
/// set lacks may have executed in that block, which the scan has not
/// shown, so its note stays reserved, its saved record stays and its
/// activity stays Pending. Once the scan covers the set's height, the
/// pass releases it. An anchor read above the set's height, absent from
/// it, may be newer than the set and is never released by it.
#[tokio::test]
async fn should_release_a_stranded_spend_only_once_the_scan_covers_the_anchor_set() {
    use super::super::activity::{ShieldedActivityEntry, ShieldedActivityKind, ShieldedDirection};
    use crate::wallet::shielded::ShieldedNote;
    use drive_proof_verifier::types::{
        NoParamQuery, ShieldedAnchors, ShieldedEncryptedNotes, ShieldedEncryptedNotesQuery,
    };

    const SET_HEIGHT: u64 = 50;
    let mut sdk = dash_sdk::Sdk::new_mock();
    let count = 2048
        * u32::from(
            sdk.version()
                .drive_abci
                .query
                .shielded_queries
                .max_query_chunks,
        );
    // The scan's window of 16 chunk fetches, all of an empty pool.
    for chunk in 0..16 {
        sdk.mock()
            .expect_fetch(
                ShieldedEncryptedNotesQuery {
                    start_index: u64::from(count) * chunk,
                    count,
                },
                Some(ShieldedEncryptedNotes {
                    notes: Vec::new(),
                    total_count: 0,
                }),
            )
            .await
            .expect("an empty chunk");
    }
    sdk.mock()
        .expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(vec![[0xEE; 32]])))
        .await
        .expect("the anchor set");
    sdk.mock()
        .set_response_height_of::<ShieldedAnchors>(SET_HEIGHT)
        .set_response_height_of::<ShieldedEncryptedNotes>(SET_HEIGHT - 1);

    let dir = temp_dir("release_scan_below_set");
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let db_path = dir.join("tree.sqlite");
    let coordinator = NetworkShieldedCoordinator::new(
        Arc::new(sdk.clone()),
        dashcore::Network::Testnet,
        db_path.clone(),
        FileBackedShieldedStore::open_path(&db_path, 100).expect("open file store"),
    );
    let wallet_id: WalletId = [0x11; 32];
    let views = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
        .expect("derive viewing keys")
        .viewing_keys();
    coordinator
        .register_wallet(
            wallet_id,
            BTreeMap::from([(0u32, views)]),
            WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence)),
        )
        .await
        .expect("register wallet");
    let id = SubwalletId::new(wallet_id, 0);
    // Two broadcast spends whose anchors the set lacks: one read below
    // the set's height, one above it.
    let spends = [
        ([0x21; 32], [0x22; 32], [0x23; 32], SET_HEIGHT - 5),
        ([0x31; 32], [0x32; 32], [0x33; 32], SET_HEIGHT + 1),
    ];
    {
        let mut store = coordinator.store().write().await;
        for (index, (nullifier, anchor, activity, anchor_height)) in spends.iter().enumerate() {
            let note = ShieldedNote {
                position: index as u64,
                cmx: [0x40 + index as u8; 32],
                nullifier: *nullifier,
                block_height: 1,
                is_spent: false,
                value: 1_000,
                note_data: vec![0u8; 115],
            };
            store.save_note(id, &note).expect("note");
            store.mark_pending(id, nullifier).expect("reserved");
            store
                .set_pending_spend(id, nullifier, *anchor, *activity, Some(*anchor_height))
                .expect("anchored");
            store
                .arm_redrive(
                    id,
                    PendingRedrive {
                        activity_id: *activity,
                        anchor: *anchor,
                        nullifiers: vec![*nullifier],
                        st_bytes: vec![0xDE, 0xAD],
                        attempts: 0,
                        identity_nonce_finalized: false,
                        identity_user_abandoned: false,
                        spend_context: None,
                        anchor_height: Some(*anchor_height),
                    },
                )
                .expect("record");
            store
                .save_activity(
                    id,
                    &ShieldedActivityEntry {
                        id: *activity,
                        kind: ShieldedActivityKind::Unshield,
                        direction: ShieldedDirection::Out,
                        amount: 900,
                        fee: None,
                        counterparty: None,
                        memo: None,
                        block_height: None,
                        status: ShieldedActivityStatus::Pending,
                        created_at_ms: 1,
                        min_note_position: None,
                        note_cmxs: vec![],
                        spent_nullifiers: vec![*nullifier],
                    },
                )
                .expect("activity");
        }
    }
    let state = |store: &FileBackedShieldedStore, nullifier: [u8; 32], activity: [u8; 32]| {
        let reserved = !store
            .get_unspent_notes(id)
            .expect("notes")
            .iter()
            .any(|note| note.nullifier == nullifier);
        let saved = store
            .pending_redrives(id)
            .expect("records")
            .iter()
            .any(|record| record.activity_id == activity);
        let status = store
            .get_activity_by_entry_id(id, &activity)
            .expect("activity")
            .map(|entry| entry.status);
        (reserved, saved, status)
    };
    let held = (true, true, Some(ShieldedActivityStatus::Pending));

    coordinator.sync(true, &CancellationToken::new()).await;
    {
        let store = coordinator.store().read().await;
        for (nullifier, _, activity, _) in &spends {
            assert_eq!(
                state(&store, *nullifier, *activity),
                held,
                "a scan a block below the set releases nothing"
            );
        }
    }

    sdk.mock()
        .set_response_height_of::<ShieldedEncryptedNotes>(SET_HEIGHT);
    coordinator.sync(true, &CancellationToken::new()).await;
    let store = coordinator.store().read().await;
    assert_eq!(
        state(&store, spends[0].0, spends[0].2),
        (false, false, Some(ShieldedActivityStatus::Failed)),
        "proven pruned once the scan covers the set"
    );
    assert_eq!(
        state(&store, spends[1].0, spends[1].2),
        held,
        "an anchor read above the set may be newer than it"
    );
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A reservation restored from a record saved before anchor heights were
/// kept has no known height: its anchor absent from a set may be newer
/// than it, so it is not released. A set holding the anchor gives it that
/// set's height, durably, and a later set lacking it, with the scan
/// covering that set, releases it.
#[tokio::test]
async fn should_release_a_heightless_reservation_only_after_a_set_held_its_anchor() {
    let dir = temp_dir("release_heightless");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let nullifier = [0x51; 32];
    let anchor = [0x52; 32];
    let activity = [0x53; 32];
    {
        let mut store = coordinator.store.write().await;
        store.mark_pending(id, &nullifier).expect("reserved");
        store
            .set_pending_spend(id, &nullifier, anchor, activity, None)
            .expect("anchored, no height");
        store
            .arm_redrive(
                id,
                PendingRedrive {
                    activity_id: activity,
                    anchor,
                    nullifiers: vec![nullifier],
                    st_bytes: vec![0xDE, 0xAD],
                    attempts: 0,
                    identity_nonce_finalized: false,
                    identity_user_abandoned: false,
                    spend_context: None,
                    anchor_height: None,
                },
            )
            .expect("record");
    }
    let stale = |coordinator: &NetworkShieldedCoordinator| {
        let store = coordinator.store.clone();
        async move { store.read().await.stale_pending_spends(id).expect("stale") }
    };
    let release = |recorded: HashSet<[u8; 32]>, height: u64| {
        let snapshot_store = coordinator.store.clone();
        let coordinator = &coordinator;
        async move {
            let snapshot: Vec<(SubwalletId, StalePendingSpend)> = snapshot_store
                .read()
                .await
                .stale_pending_spends(id)
                .expect("stale")
                .into_iter()
                .map(|entry| (id, entry))
                .collect();
            coordinator
                .release_stranded_spends(
                    snapshot,
                    PrunedAnchorEvidence {
                        recorded: &recorded,
                        height,
                        scan_covered_height: Some(height),
                        heightless: None,
                    },
                )
                .await;
        }
    };

    // Absent from the first set seen: perhaps newer than it.
    release(HashSet::new(), 10).await;
    assert_eq!(
        stale(&coordinator).await,
        vec![(nullifier, anchor, Some(activity), None)],
        "not proven pruned"
    );
    // A set holding it gives it the set's height.
    release(HashSet::from([anchor]), 20).await;
    assert_eq!(
        stale(&coordinator).await,
        vec![(nullifier, anchor, Some(activity), Some(20))],
    );
    let reopened =
        FileBackedShieldedStore::open_file_view(dir.join("tree.sqlite"), 100).expect("reopened");
    assert_eq!(
        reopened.pending_redrives(id).expect("records")[0].anchor_height,
        Some(20),
        "kept durably"
    );
    drop(reopened);
    // A later set lacking it releases it.
    release(HashSet::new(), 30).await;
    assert!(stale(&coordinator).await.is_empty(), "proven pruned");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A note spend an earlier process saved before anchor heights were kept,
/// from a tree of `TREE` leaves. Reopened, its height stays unknown, and a
/// set lacking its anchor shows it pruned only with the pool proved, at or
/// below the set's height, to hold `TREE` leaves or more, and the scan
/// covering the set. Evidence a block behind the anchor, with every proof
/// at H - 1 and the pool short of its tree, releases nothing: the anchor
/// may postdate that set.
#[tokio::test]
async fn should_release_a_reopened_heightless_reservation_only_once_the_pool_reached_its_tree() {
    const TREE: u64 = 4;
    const H: u64 = 10;
    let dir = temp_dir("release_reopened_heightless");
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let db_path = dir.join("tree.sqlite");
    let id = SubwalletId::new([0x11; 32], 0);
    let (nullifier, anchor, activity) = ([0x61; 32], [0x62; 32], [0x63; 32]);
    {
        // An earlier process, before heights were kept.
        let mut store = FileBackedShieldedStore::open_path(&db_path, 100).expect("open");
        for leaf in 0..TREE {
            store
                .append_commitment(&[leaf as u8 + 1; 32], true)
                .expect("appended");
        }
        store.mark_pending(id, &nullifier).expect("reserved");
        store
            .arm_redrive(
                id,
                PendingRedrive {
                    activity_id: activity,
                    anchor,
                    nullifiers: vec![nullifier],
                    st_bytes: vec![0xDE, 0xAD],
                    attempts: 0,
                    identity_nonce_finalized: false,
                    identity_user_abandoned: false,
                    spend_context: None,
                    anchor_height: None,
                },
            )
            .expect("record");
    }
    let coordinator = NetworkShieldedCoordinator::new(
        Arc::new(dash_sdk::Sdk::new_mock()),
        dashcore::Network::Testnet,
        db_path.clone(),
        FileBackedShieldedStore::open_path(&db_path, 100).expect("reopened"),
    );
    let stale = || async {
        coordinator
            .store
            .read()
            .await
            .stale_pending_spends(id)
            .expect("stale")
    };
    assert_eq!(
        stale().await,
        vec![(nullifier, anchor, Some(activity), None)],
        "its height stays unknown"
    );
    let recorded = HashSet::new();
    // (set height, scan coverage, pool leaves and their height, released)
    let cases = [
        (
            H - 1,
            H - 1,
            Some((TREE - 1, H - 1)),
            false,
            "a block behind",
        ),
        (H, H, None, false, "no pool count"),
        (
            H,
            H,
            Some((TREE - 1, H)),
            false,
            "the pool short of the tree",
        ),
        (
            H,
            H,
            Some((TREE, H + 1)),
            false,
            "the pool proved above the set",
        ),
        (H, H - 1, Some((TREE, H)), false, "the scan below the set"),
        (H, H, Some((TREE, H - 1)), true, "proven"),
    ];
    for (set_height, covered, pool, released, case) in cases {
        let snapshot: Vec<(SubwalletId, StalePendingSpend)> =
            stale().await.into_iter().map(|entry| (id, entry)).collect();
        let heightless = {
            let store = coordinator.store.read().await;
            let (tree_bound, anchor_floors) =
                heightless_tree_bounds(&*store, &snapshot, &[]).expect("bounded");
            assert_eq!(tree_bound, TREE, "the tree the earlier process held");
            pool.map(|(pool_leaves, pool_height)| HeightlessAnchorEvidence {
                tree_bound,
                pool_leaves,
                pool_height,
                anchor_floors,
            })
        };
        coordinator
            .release_stranded_spends(
                snapshot,
                PrunedAnchorEvidence {
                    recorded: &recorded,
                    height: set_height,
                    scan_covered_height: Some(covered),
                    heightless: heightless.as_ref(),
                },
            )
            .await;
        assert_eq!(stale().await.is_empty(), released, "{case}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The floor of an anchor named without its height is one past the
/// highest position of the notes spent on it that the store holds, over
/// every reservation and journal record naming it, and a pool count
/// shows the anchor recorded only once it reaches both that floor and the
/// tree bound. A note the store does not hold raises no floor.
#[test]
fn should_bound_a_heightless_anchor_s_tree_by_the_notes_spent_on_it() {
    let (anchor, other, dated) = ([0x51; 32], [0x52; 32], [0x53; 32]);
    let wallet_id = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let note = |position: u64, nullifier: u8| ShieldedNote {
        position,
        cmx: [nullifier; 32],
        nullifier: [nullifier; 32],
        block_height: 1,
        is_spent: false,
        value: 1,
        note_data: vec![],
    };
    let mut store = InMemoryShieldedStore::new();
    for (position, nullifier) in [(3, 0x61), (8, 0x62), (20, 0x63)] {
        store
            .save_note(id, &note(position, nullifier))
            .expect("saved");
    }
    let stale = vec![
        (id, ([0x61; 32], anchor, None, None)),
        (id, ([0x64; 32], other, None, None)),
        // A dated reservation raises no floor.
        (id, ([0x63; 32], dated, None, Some(5))),
    ];
    let journal = vec![(
        wallet_id,
        PrivatePaymentRecord {
            account_index: 0,
            activity_id: [0x71; 32],
            anchor,
            anchor_height: None,
            commitment: [0x72; 32],
            payment: PrivateContactPayment {
                sender: [1; 32],
                recipient: [2; 32],
                account_reference: 0,
            },
            nullifiers: vec![[0x62; 32], [0x65; 32]],
            entry_hash: None,
            store_position: None,
        },
    )];
    let floors = heightless_anchor_floors(&store, &stale, &journal);
    assert_eq!(floors, BTreeMap::from([(anchor, 9)]));
    let evidence = |pool_leaves| HeightlessAnchorEvidence {
        tree_bound: 6,
        pool_leaves,
        pool_height: 10,
        anchor_floors: floors.clone(),
    };
    assert!(!evidence(8).recorded_by(&anchor, 10), "below its floor");
    assert!(evidence(9).recorded_by(&anchor, 10), "at its floor");
    assert!(!evidence(5).recorded_by(&other, 10), "below the bound");
    assert!(evidence(6).recorded_by(&other, 10), "at the bound");
    assert!(!evidence(9).recorded_by(&anchor, 9), "proved above the set");
}

/// A token cancelled before the pass starts: no network call (the
/// mock SDK would otherwise fail every wallet), no store change and
/// no caught-up cooldown stamp (dashpay/platform#5200).
#[tokio::test]
async fn should_skip_network_and_cooldown_when_cancelled_before_scan() {
    let dir = temp_dir("cancel_before_scan");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let cancel = CancellationToken::new();
    cancel.cancel();

    let summary = coordinator.sync(true, &cancel).await;

    assert!(
        summary.is_empty(),
        "a pass cancelled before it started reports nothing"
    );
    assert!(
        coordinator.last_caught_up_at.lock().unwrap().is_none(),
        "a cancelled pass must not stamp the cooldown"
    );
    assert_eq!(coordinator.store().read().await.tree_size().unwrap(), 0);

    let _ = std::fs::remove_dir_all(&dir);
}

/// A mock SDK that answers the recorded-anchor query with `anchors`.
async fn sdk_with_recorded_anchors(anchors: &[[u8; 32]]) -> dash_sdk::Sdk {
    let mut sdk = dash_sdk::Sdk::new_mock();
    sdk.mock()
        .expect_fetch(
            dash_sdk::query_types::NoParamQuery {},
            Some(dash_sdk::query_types::ShieldedAnchors(anchors.to_vec())),
        )
        .await
        .expect("set recorded-anchor expectation");
    sdk
}

/// Cancelled while inside the caught-up cooldown: the cooldown's
/// skip summary would report one caught-up wallet, which the
/// manager would stamp and announce as a completed pass. The
/// cancellation check runs first, so the pass reports nothing.
#[tokio::test]
async fn should_report_nothing_when_cancelled_inside_cooldown() {
    let dir = temp_dir("cancel_inside_cooldown");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    *coordinator.last_caught_up_at.lock().unwrap() = Some(std::time::Instant::now());
    let cancel = CancellationToken::new();
    cancel.cancel();

    let summary = coordinator.sync(false, &cancel).await;

    assert!(
        summary.is_empty(),
        "a cancelled pass must not borrow the cooldown's caught-up summary"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// The stranded-reservation release pass already fetches the recorded
/// set; that fetch also warms the spend path's cache. The release itself
/// must judge against the set it just fetched, never a cached one: a
/// fresh cached set that still lists the reservation's (since pruned)
/// anchor must not keep it alive.
#[tokio::test]
async fn should_populate_the_spend_cache_from_the_stranded_release_fetch() {
    let dir = temp_dir("release_populates_cache");
    let anchor = [0x5Bu8; 32];
    let coordinator =
        coordinator_with_one_wallet_on(&dir, sdk_with_recorded_anchors(&[anchor]).await).await;
    let id = SubwalletId::new([0x11; 32], 0);
    {
        let mut store = coordinator.store.write().await;
        store.mark_pending(id, &[0xAA; 32]).expect("mark");
        store
            .set_pending_spend(id, &[0xAA; 32], [0xAB; 32], [0xAC; 32], Some(0))
            .expect("arm");
    }
    let tree_size = coordinator.store.read().await.tree_size().unwrap();
    let subwallets = vec![(
        id,
        OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
            .expect("derive viewing keys")
            .viewing_keys(),
    )];
    // A fresh cached set from an earlier send still lists the
    // reservation's anchor; Platform's current set (the mock) does not.
    coordinator.anchor_cache().insert(
        Arc::new([[0xAB; 32]].into_iter().collect()),
        coordinator.anchor_cache().stamp(),
        tree_size,
        100,
    );

    let evidence = coordinator
        .prefetch_stranded_release(&subwallets)
        .await
        .expect("an armed reservation triggers the anchor fetch");

    let recorded = &evidence.recorded;
    assert_eq!(evidence.stale.len(), 1);
    assert!(recorded.contains(&anchor));
    assert!(
        !recorded.contains(&[0xAB; 32]),
        "the release judges against the fresh fetch, not the cache"
    );
    let cached = coordinator
        .anchor_cache()
        .get(tree_size)
        .expect("release-pass fetch populated the spend cache");
    assert!(
        *cached.0 == *recorded && cached.1 == evidence.recorded_height,
        "the fresh fetch replaced the cached set"
    );

    coordinator
        .release_stranded_spends(
            evidence.stale,
            PrunedAnchorEvidence {
                recorded,
                height: evidence.recorded_height,
                scan_covered_height: Some(evidence.recorded_height),
                heightless: evidence.heightless.as_ref(),
            },
        )
        .await;
    assert!(
        coordinator
            .store
            .read()
            .await
            .stale_pending_spends(id)
            .unwrap()
            .is_empty(),
        "the pruned-anchor reservation is released"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Clear drops the cached set along with the tree it was pinned to.
#[tokio::test]
async fn should_invalidate_the_recorded_anchor_cache_on_clear() {
    let dir = temp_dir("clear_anchor_cache");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    coordinator.anchor_cache().insert(
        Arc::new([[0x5C; 32]].into_iter().collect()),
        coordinator.anchor_cache().stamp(),
        0,
        100,
    );

    coordinator
        .clear(&WipeCountingPersistence::default())
        .await
        .expect("clear");

    assert!(coordinator.anchor_cache().get(0).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}
