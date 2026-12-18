//! A cancelled scan pass publishes nothing (dashpay/platform#5200 review).

use crate::test_support::prelude::*;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};

use dash_sdk::Sdk;
use drive_proof_verifier::types::{
    ShieldedEncryptedNote, ShieldedEncryptedNotes, ShieldedEncryptedNotesQuery,
};
use grovedb_commitment_tree::{
    DashMemo, Domain, ExtractedNoteCommitment, Note, NoteValue, Nullifier, OrchardDomain,
    OrchardNoteEncryption, RandomSeed, Rho, ValueCommitTrapdoor, ValueCommitment,
};
use rand::{rngs::OsRng, RngCore};
use tokio_util::sync::CancellationToken;

use super::operations::mark_notes_spent;
use super::{
    activity::ShieldedActivityEntry,
    balance::{ShieldedBalanceSource, ShieldedLocalBalanceState},
    keys::AccountViewingKeys,
    NetworkShieldedCoordinator, OrchardKeySet, ShieldedStore, SubwalletId,
};
use crate::changeset::{ShieldedChangeSet, ShieldedSubwalletStartState, ShieldedSyncStartState};
use crate::error::PlatformWalletError;
use crate::manager::shielded_sync::WalletShieldedOutcome;

pub(super) const WALLET: [u8; 32] = [7; 32];
const FIRST_VALUE: u64 = 100;
const SECOND_VALUE: u64 = 200;

/// A host persister that keeps every shielded changeset it was handed,
/// and can hand them back as the start state a cold bind would restore.
#[derive(Default)]
pub(super) struct RecordingPersistence {
    changesets: Mutex<Vec<ShieldedChangeSet>>,
}

impl PlatformWalletPersistence for RecordingPersistence {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if let Some(shielded) = changeset.shielded {
            self.changesets.lock().unwrap().push(shielded);
        }
        Ok(())
    }

    noop_persistence!(flush, load);
}

impl RecordingPersistence {
    fn recorded(&self) -> Vec<ShieldedChangeSet> {
        self.changesets.lock().unwrap().clone()
    }

    fn start_state(&self) -> ShieldedSyncStartState {
        let mut per_subwallet: BTreeMap<SubwalletId, ShieldedSubwalletStartState> = BTreeMap::new();
        for changeset in self.recorded() {
            for (id, notes) in changeset.notes_saved {
                per_subwallet.entry(id).or_default().notes.extend(notes);
            }
            for (id, nullifiers) in changeset.nullifiers_spent {
                for note in &mut per_subwallet.entry(id).or_default().notes {
                    if nullifiers.contains(&note.nullifier) {
                        note.is_spent = true;
                    }
                }
            }
            for (id, index) in changeset.synced_indices {
                let sub = per_subwallet.entry(id).or_default();
                sub.has_sync_state = true;
                sub.last_synced_index = sub.last_synced_index.max(index);
            }
            for (id, entries) in changeset.activity_entries {
                per_subwallet
                    .entry(id)
                    .or_default()
                    .activity
                    .extend(entries);
            }
        }
        ShieldedSyncStartState {
            per_subwallet,
            ..Default::default()
        }
    }
}

fn tree_path() -> PathBuf {
    static NEXT_PATH: AtomicU64 = AtomicU64::new(0);
    let sequence = NEXT_PATH.fetch_add(1, Ordering::Relaxed);
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "shielded_cancelled_scan_{}_{nonce}_{sequence}.sqlite",
        std::process::id()
    ))
}

fn viewing_keys() -> AccountViewingKeys {
    fixtures::orchard_keys(&[42; 64], 0).viewing_keys()
}

fn owned_note(keys: &AccountViewingKeys, value: u64) -> ShieldedEncryptedNote {
    owned_note_with_nullifier(keys, value).0
}

fn owned_note_with_nullifier(
    keys: &AccountViewingKeys,
    value: u64,
) -> (ShieldedEncryptedNote, [u8; 32]) {
    let (wire, note) = note_parts_to(keys.default_address, value);
    (wire, note.nullifier(&keys.full_viewing_key).to_bytes())
}

pub(super) fn note_to(
    recipient: grovedb_commitment_tree::PaymentAddress,
    value: u64,
) -> ShieldedEncryptedNote {
    note_parts_to(recipient, value).0
}

fn note_parts_to(
    recipient: grovedb_commitment_tree::PaymentAddress,
    value: u64,
) -> (ShieldedEncryptedNote, Note) {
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
    let value = NoteValue::from_raw(value);
    let note = Note::from_parts(recipient, value, rho, rseed)
        .into_option()
        .unwrap();
    let cmx = ExtractedNoteCommitment::from(note.commitment());
    let rcv = loop {
        let mut b = [0u8; 32];
        rng.fill_bytes(&mut b);
        if let Some(rcv) = ValueCommitTrapdoor::from_bytes(b).into_option() {
            break rcv;
        }
    };
    let cv = ValueCommitment::derive(value - NoteValue::from_raw(0), rcv);
    let ne = OrchardNoteEncryption::<DashMemo>::new(None, note, [0; 36]);
    let epk = OrchardDomain::<DashMemo>::epk_bytes(ne.epk());
    let enc = ne.encrypt_note_plaintext();
    let out = ne.encrypt_outgoing_plaintext(&cv, &cmx, &mut rng);
    let mut encrypted_note = Vec::with_capacity(216);
    encrypted_note.extend_from_slice(&epk.0);
    encrypted_note.extend_from_slice(enc.as_ref());
    encrypted_note.extend_from_slice(&out);
    (
        ShieldedEncryptedNote {
            cmx: cmx.to_bytes().to_vec(),
            nullifier: nf.to_bytes().to_vec(),
            cv_net: cv.to_bytes().to_vec(),
            encrypted_note,
        },
        note,
    )
}

pub(super) fn opaque_note(pos: u64) -> ShieldedEncryptedNote {
    let mut cmx = [0u8; 32];
    cmx[0] = pos as u8;
    cmx[1] = (pos >> 8) as u8;
    cmx[2] = 1;
    ShieldedEncryptedNote {
        cmx: cmx.to_vec(),
        nullifier: vec![0xAA; 32],
        cv_net: vec![],
        encrypted_note: vec![],
    }
}

async fn two_chunk_pool(
    first: &ShieldedEncryptedNote,
    second: &ShieldedEncryptedNote,
) -> (Arc<Sdk>, u64) {
    chunked_pool(&[vec![first.clone()], vec![second.clone()]]).await
}

pub(super) async fn chunked_pool(leading: &[Vec<ShieldedEncryptedNote>]) -> (Arc<Sdk>, u64) {
    let mut sdk = Sdk::new_mock();
    let count = 2048
        * u64::from(
            sdk.version()
                .drive_abci
                .query
                .shielded_queries
                .max_query_chunks,
        );
    let last = leading.len() as u64 - 1;
    let total_count = count * last + leading[last as usize].len() as u64;
    for chunk in 0..(48 + 16 * last) {
        let notes: Vec<ShieldedEncryptedNote> = match leading.get(chunk as usize) {
            Some(notes) if chunk == last => notes.clone(),
            Some(notes) => notes
                .iter()
                .cloned()
                .chain((notes.len() as u64..count).map(|i| opaque_note(count * chunk + i)))
                .collect(),
            None => Vec::new(),
        };
        sdk.mock()
            .expect_fetch(
                ShieldedEncryptedNotesQuery {
                    start_index: count * chunk,
                    count: count as u32,
                },
                Some(ShieldedEncryptedNotes { notes, total_count }),
            )
            .await
            .unwrap();
    }
    (Arc::new(sdk), count)
}

async fn coordinator_at(
    sdk: Arc<Sdk>,
    path: &std::path::Path,
    keys: &AccountViewingKeys,
    host: Arc<RecordingPersistence>,
) -> NetworkShieldedCoordinator {
    let coordinator = NetworkShieldedCoordinator::new(
        sdk,
        Network::Testnet,
        path.to_path_buf(),
        fixtures::open_store(path),
    );
    coordinator
        .register_wallet(
            WALLET,
            [(0, keys.clone())].into_iter().collect(),
            WalletPersister::new(WALLET, host),
        )
        .await
        .unwrap();
    coordinator
}

pub(super) async fn coordinator_over(
    sdk: Arc<Sdk>,
    keys: &AccountViewingKeys,
) -> (NetworkShieldedCoordinator, Arc<RecordingPersistence>) {
    let host = Arc::new(RecordingPersistence::default());
    let coordinator = coordinator_at(sdk, &tree_path(), keys, Arc::clone(&host)).await;
    (coordinator, host)
}

fn cancel_after(cancel: &CancellationToken, after: u64) -> Arc<dyn Fn(u64, u64) + Send + Sync> {
    let stop = cancel.clone();
    let committed = Arc::new(AtomicU64::new(0));
    Arc::new(move |_, _| {
        if committed.fetch_add(1, Ordering::SeqCst) + 1 >= after {
            stop.cancel();
        }
    })
}

async fn cancelled_pass(
    coordinator: &NetworkShieldedCoordinator,
    after: u64,
) -> crate::manager::shielded_sync::ShieldedSyncPassSummary {
    let cancel = CancellationToken::new();
    coordinator.install_tree_progress_handler(Some(cancel_after(&cancel, after)));
    let summary = tokio::time::timeout(Duration::from_secs(60), coordinator.sync(true, &cancel))
        .await
        .unwrap();
    coordinator.install_tree_progress_handler(None);
    summary
}

fn host_synced_index(host: &RecordingPersistence, sub: SubwalletId) -> Option<u64> {
    host.recorded()
        .iter()
        .filter_map(|changeset| changeset.synced_indices.get(&sub).copied())
        .max()
}

pub(super) fn host_note_values(host: &RecordingPersistence, sub: SubwalletId) -> Vec<u64> {
    let mut values: Vec<u64> = host
        .recorded()
        .iter()
        .flat_map(|changeset| changeset.notes_saved.get(&sub).cloned().unwrap_or_default())
        .map(|note| note.value)
        .collect();
    values.sort_unstable();
    values
}

async fn activity(coordinator: &NetworkShieldedCoordinator) -> Vec<ShieldedActivityEntry> {
    let mut entries = coordinator
        .store()
        .read()
        .await
        .get_activity(SubwalletId::new(WALLET, 0), 0, usize::MAX)
        .unwrap();
    for entry in &mut entries {
        entry.note_cmxs.sort();
    }
    entries.sort_by_key(|entry| entry.id);
    entries
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_publish_nothing_when_cancelled_and_match_an_uninterrupted_scan_after() {
    let keys = viewing_keys();
    let sub = SubwalletId::new(WALLET, 0);
    let first = owned_note(&keys, FIRST_VALUE);
    let second = owned_note(&keys, SECOND_VALUE);

    let (baseline_sdk, _) = two_chunk_pool(&first, &second).await;
    let (baseline, _) = coordinator_over(baseline_sdk, &keys).await;
    let summary = baseline.sync(true, &CancellationToken::new()).await;
    assert_eq!(
        baseline
            .store()
            .read()
            .await
            .get_all_notes(sub)
            .unwrap()
            .len(),
        2,
        "the uninterrupted scan finds both receipts: {summary:?}"
    );
    let expected = activity(&baseline).await;
    assert_eq!(expected.len(), 1);
    assert_eq!(expected[0].amount, FIRST_VALUE + SECOND_VALUE);
    assert_eq!(expected[0].note_cmxs.len(), 2);

    let (sdk, count) = two_chunk_pool(&first, &second).await;
    let (coordinator, host) = coordinator_over(sdk, &keys).await;
    let summary = cancelled_pass(&coordinator, 1).await;
    assert!(
        summary.wallet_results.is_empty(),
        "a cut-short pass reports no completion: {summary:?}"
    );
    {
        let store = coordinator.store().read().await;
        assert_eq!(store.tree_size().unwrap(), count);
        assert!(store.get_all_notes(sub).unwrap().is_empty());
        assert_eq!(store.last_synced_note_index(sub).unwrap(), 0);
        let balance = store.local_account_balance(sub).unwrap();
        assert_eq!(balance.source, ShieldedBalanceSource::NoHistory);
        assert_eq!(balance.last_scanned_index, None);
    }
    assert!(activity(&coordinator).await.is_empty());
    assert!(host.recorded().is_empty());
    assert_eq!(
        coordinator.local_balance_snapshot(WALLET).await.unwrap(),
        ShieldedLocalBalanceState::RestoreIncomplete
    );

    let summary = coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(summary.success_count(), 1);
    {
        let store = coordinator.store().read().await;
        assert_eq!(store.tree_size().unwrap(), count + 1);
        assert_eq!(store.get_all_notes(sub).unwrap().len(), 2);
        let balance = store.local_account_balance(sub).unwrap();
        assert_eq!(balance.source, ShieldedBalanceSource::ScannedThisSession);
        assert_eq!(balance.last_scanned_index, Some(count + 1));
        assert_eq!(balance.spendable_credits, FIRST_VALUE + SECOND_VALUE);
    }
    assert_eq!(activity(&coordinator).await, expected);
    assert_eq!(
        host_note_values(&host, sub),
        vec![FIRST_VALUE, SECOND_VALUE]
    );
    assert_eq!(host_synced_index(&host, sub), Some(count + 1));
    match coordinator.local_balance_snapshot(WALLET).await.unwrap() {
        ShieldedLocalBalanceState::Ready(snapshot) => {
            assert_eq!(
                snapshot.accounts[&0].spendable_credits,
                FIRST_VALUE + SECOND_VALUE
            );
        }
        other => panic!("expected a ready ledger, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_restore_scan_coverage_from_a_cancelled_prefix() {
    let keys = viewing_keys();
    let sub = SubwalletId::new(WALLET, 0);
    let foreign = fixtures::orchard_keys(&[43; 64], 0).viewing_keys();
    let first = owned_note(&foreign, FIRST_VALUE);
    let second = owned_note(&keys, SECOND_VALUE);
    let path = tree_path();

    let host = Arc::new(RecordingPersistence::default());
    {
        let (sdk, count) = two_chunk_pool(&first, &second).await;
        let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
        cancelled_pass(&coordinator, 1).await;
        let store = coordinator.store().read().await;
        assert_eq!(store.tree_size().unwrap(), count);
        assert_eq!(store.last_synced_note_index(sub).unwrap(), 0);
        assert!(store.get_all_notes(sub).unwrap().is_empty());
    }
    assert!(host.recorded().is_empty());

    let (sdk, count) = two_chunk_pool(&first, &second).await;
    let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
    coordinator
        .restore_for_wallet(WALLET, &host.start_state())
        .await
        .unwrap();
    coordinator.mark_hydrated(WALLET, true).await;
    match coordinator.local_balance_snapshot(WALLET).await.unwrap() {
        ShieldedLocalBalanceState::Ready(snapshot) => {
            let account = snapshot.accounts[&0];
            assert_eq!(account.spendable_credits, 0);
            assert_eq!(account.last_scanned_index, None);
            assert_eq!(account.source, ShieldedBalanceSource::NoHistory);
        }
        other => panic!("expected the hydrated ledger, got {other:?}"),
    }
    {
        let store = coordinator.store().read().await;
        assert_eq!(store.tree_size().unwrap(), count);
        assert_eq!(store.last_synced_note_index(sub).unwrap(), 0);
    }

    let summary = coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(summary.success_count(), 1);
    let store = coordinator.store().read().await;
    let balance = store.local_account_balance(sub).unwrap();
    assert_eq!(balance.spendable_credits, SECOND_VALUE);
    assert_eq!(balance.last_scanned_index, Some(count + 1));
    assert_eq!(balance.source, ShieldedBalanceSource::ScannedThisSession);
    drop(store);
    assert_eq!(host_note_values(&host, sub), vec![SECOND_VALUE]);
    assert_eq!(host_synced_index(&host, sub), Some(count + 1));
    let _ = std::fs::remove_file(&path);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_recover_a_missing_receipt_after_an_interrupted_rebuild() {
    assert_rebuild_after_restart(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_keep_a_complete_ledger_without_duplicates_after_an_interrupted_rebuild() {
    assert_rebuild_after_restart(false).await;
}

#[tokio::test]
async fn should_exclude_recorded_spends_from_a_stale_host_snapshot_after_restart() {
    assert_recorded_spend_excluded_after_restart(false).await;
}

#[tokio::test]
async fn should_keep_a_rediscovered_receipt_spent_when_the_host_saved_no_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let keys = viewing_keys();
    let sub = SubwalletId::new(WALLET, 0);
    let (receipt, spent) = owned_note_with_nullifier(&keys, FIRST_VALUE);
    let mut spend = opaque_note(1);
    spend.nullifier = spent.to_vec();
    let (sdk, _) = chunked_pool(&[vec![receipt.clone(), spend]]).await;
    let host = Arc::new(RecordingPersistence::default());
    let coordinator = coordinator_at(sdk, &path, &keys, host.clone()).await;
    coordinator.rebuild_shielded_tree().await.unwrap();
    assert_eq!(
        coordinator
            .sync(true, &CancellationToken::new())
            .await
            .success_count(),
        1
    );
    assert!(host.start_state().per_subwallet[&sub].notes[0].is_spent);
    // The restarted wallet's source is behind the persisted tree height.
    coordinator
        .store()
        .write()
        .await
        .set_tree_sync_height(u64::from(u32::MAX))
        .unwrap();
    drop(coordinator);

    let (lagging_sdk, _) = chunked_pool(&[vec![receipt]]).await;
    let host = Arc::new(RecordingPersistence::default());
    let coordinator = coordinator_at(lagging_sdk, &path, &keys, host.clone()).await;
    coordinator
        .restore_for_wallet(WALLET, &host.start_state())
        .await
        .unwrap();
    let pass = coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(pass.success_count(), 1, "{pass:?}");
    let store = coordinator.store().read().await;
    let note = store.get_note(sub, &spent).unwrap().unwrap();
    let snapshot = host.start_state();
    let emitted = &snapshot.per_subwallet[&sub].notes;
    assert_eq!(emitted.len(), 1);
    assert_eq!(emitted[0].nullifier, spent);
    assert_eq!(
        (
            note.is_spent,
            emitted[0].is_spent,
            store.spendable_balance(sub).unwrap()
        ),
        (true, true, 0)
    );
}

#[tokio::test]
async fn should_keep_recorded_spends_when_coverage_is_unreadable() {
    assert_recorded_spend_excluded_after_restart(true).await;
}

async fn assert_recorded_spend_excluded_after_restart(damage_coverage: bool) {
    let keys = viewing_keys();
    let sub = SubwalletId::new(WALLET, 0);
    let (receipt, spent) = owned_note_with_nullifier(&keys, FIRST_VALUE);
    let mut spend = opaque_note(1);
    spend.nullifier = spent.to_vec();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let host = Arc::new(RecordingPersistence::default());
    let (sdk, _) = chunked_pool(&[vec![receipt, spend]]).await;
    let coordinator = coordinator_at(sdk.clone(), &path, &keys, host.clone()).await;
    coordinator.rebuild_shielded_tree().await.unwrap();
    assert_eq!(
        coordinator
            .sync(true, &CancellationToken::new())
            .await
            .success_count(),
        1
    );
    assert!(host.start_state().per_subwallet[&sub].notes[0].is_spent);
    // Model a host that saved the receipt and cursor but missed its spend.
    for changeset in host.changesets.lock().unwrap().iter_mut() {
        changeset.nullifiers_spent.remove(&sub);
        if let Some(notes) = changeset.notes_saved.get_mut(&sub) {
            for note in notes {
                note.is_spent = false;
            }
        }
    }
    let snapshot = host.start_state();
    let state = &snapshot.per_subwallet[&sub];
    assert!(!state.notes[0].is_spent);
    let end_index = state.last_synced_index;
    drop(coordinator);
    if damage_coverage {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA ignore_check_constraints = ON")
            .unwrap();
        assert_eq!(
            conn.execute("UPDATE shielded_scan_coverage SET digest = x'ff'", [])
                .unwrap(),
            1
        );
    }

    let coordinator = coordinator_at(sdk.clone(), &path, &keys, host.clone()).await;
    coordinator
        .restore_for_wallet(WALLET, &snapshot)
        .await
        .unwrap();
    let store = coordinator.store().read().await;
    assert_eq!(store.spendable_balance(sub).unwrap(), 0);
    assert!(store.get_note(sub, &spent).unwrap().unwrap().is_spent);
    assert_eq!(
        store.last_synced_note_index(sub).unwrap(),
        if damage_coverage { 0 } else { end_index }
    );
    drop(store);
    let repaired = host.start_state();
    assert!(repaired.per_subwallet[&sub].notes[0].is_spent);
    let rounds = host.recorded().len();
    coordinator
        .restore_for_wallet(WALLET, &repaired)
        .await
        .unwrap();
    assert_eq!(host.recorded().len(), rounds);
    if damage_coverage {
        assert_eq!(
            coordinator
                .sync(true, &CancellationToken::new())
                .await
                .success_count(),
            1
        );
        drop(coordinator);
        let reopened = coordinator_at(sdk, &path, &keys, host).await;
        reopened
            .restore_for_wallet(WALLET, &snapshot)
            .await
            .unwrap();
        let store = reopened.store().read().await;
        assert_eq!(store.last_synced_note_index(sub).unwrap(), end_index);
        assert!(store.is_note_spent(sub, &spent).unwrap());
    }
}

#[tokio::test]
async fn should_keep_recorded_spends_and_pending_guard_after_failed_clear() {
    let keys = viewing_keys();
    let sub = SubwalletId::new(WALLET, 0);
    let (receipt, spent) = owned_note_with_nullifier(&keys, FIRST_VALUE);
    let mut spend = opaque_note(1);
    spend.nullifier = spent.to_vec();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let host = Arc::new(RecordingPersistence::default());
    let (sdk, _) = chunked_pool(&[vec![receipt, spend]]).await;
    let coordinator = coordinator_at(sdk.clone(), &path, &keys, host.clone()).await;
    coordinator.rebuild_shielded_tree().await.unwrap();
    assert_eq!(
        coordinator
            .sync(true, &CancellationToken::new())
            .await
            .success_count(),
        1
    );
    let mut snapshot = host.start_state();
    let receipt = &mut snapshot.per_subwallet.get_mut(&sub).unwrap().notes[0];
    assert!(receipt.is_spent);
    receipt.is_spent = false;
    let (mut guard, _) = super::coordinator::tests::identity_guard(&keys);
    guard.identity_nonce_finalized = false;
    coordinator
        .store()
        .write()
        .await
        .arm_redrive(sub, guard.clone())
        .unwrap();
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute(
            "INSERT INTO shielded_token_pool_watermarks VALUES (?1, 0, zeroblob(32), 1)",
            [WALLET.as_slice()],
        )
        .unwrap();
        conn.execute_batch(
            "CREATE TRIGGER reject_delete BEFORE DELETE ON shielded_token_pool_watermarks
                            BEGIN SELECT RAISE(ABORT, 'injected token pool purge failure'); END;",
        )
        .unwrap();
    }
    let error = coordinator.clear().await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("injected token pool purge failure"),
        "{error}"
    );
    drop(coordinator);
    let coordinator = coordinator_at(sdk, &path, &keys, host).await;
    coordinator
        .restore_for_wallet(WALLET, &snapshot)
        .await
        .unwrap();
    let store = coordinator.store().read().await;
    assert_eq!(
        (
            store.get_note(sub, &spent).unwrap().unwrap().is_spent,
            store.pending_redrives(sub).unwrap()
        ),
        (true, vec![guard])
    );
}

#[tokio::test]
async fn should_reject_a_recorded_spend_that_does_not_match_the_registered_key() {
    let keys = viewing_keys();
    let sub = SubwalletId::new(WALLET, 0);
    let (earlier_receipt, earlier_nullifier) = owned_note_with_nullifier(&keys, SECOND_VALUE);
    let (receipt, spent) = owned_note_with_nullifier(&keys, FIRST_VALUE);
    let mut spend = opaque_note(u64::MAX);
    spend.nullifier = spent.to_vec();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let host = Arc::new(RecordingPersistence::default());
    let (sdk, _) = chunked_pool(&[vec![earlier_receipt, receipt], vec![spend]]).await;
    let coordinator = coordinator_at(sdk.clone(), &path, &keys, host.clone()).await;
    coordinator.rebuild_shielded_tree().await.unwrap();
    let pass = coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(pass.success_count(), 1);
    let mut snapshot = host.start_state();
    let notes = &mut snapshot.per_subwallet.get_mut(&sub).unwrap().notes;
    notes.sort_by_key(|note| note.position);
    assert_eq!(notes.len(), 2);
    assert_eq!(notes[0].nullifier, earlier_nullifier);
    assert!(!notes[0].is_spent);
    assert_eq!(notes[1].nullifier, spent);
    assert!(notes[1].is_spent);
    assert!(!snapshot.viewing_keys.contains_key(&sub));
    drop(coordinator);

    let other_keys = OrchardKeySet::from_seed(&[43; 64], dashcore::Network::Testnet, 0)
        .unwrap()
        .viewing_keys();
    let coordinator = coordinator_at(sdk, &path, &other_keys, host).await;
    let error = coordinator
        .restore_for_wallet(WALLET, &snapshot)
        .await
        .unwrap_err();
    assert!(
        matches!(
            error,
            PlatformWalletError::ShieldedStoreError(ref message)
                if message == "restored note does not match the registered key for a recorded spend"
        ),
        "{error:?}"
    );
    let store = coordinator.store().read().await;
    assert!(
        store.get_all_notes(sub).unwrap().is_empty(),
        "a rejected snapshot must leave no earlier receipts in the store"
    );
    assert_eq!(store.last_synced_note_index(sub).unwrap(), 0);
}

async fn assert_rebuild_after_restart(missing_receipt: bool) {
    let keys = viewing_keys();
    let sub = SubwalletId::new(WALLET, 0);
    let first = owned_note(&keys, FIRST_VALUE);
    let second = owned_note(&keys, SECOND_VALUE);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let original_host = Arc::new(RecordingPersistence::default());
    let (sdk, count) = two_chunk_pool(&first, &second).await;
    let coordinator = coordinator_at(sdk.clone(), &path, &keys, original_host.clone()).await;
    let pass = coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(pass.success_count(), 1);
    let mut snapshot = original_host.start_state();
    let state = snapshot.per_subwallet.get_mut(&sub).expect("host ledger");
    assert_eq!(state.last_synced_index, count + 1);
    if missing_receipt {
        state.notes.retain(|note| note.value != FIRST_VALUE);
    }

    coordinator
        .rebuild_shielded_tree()
        .await
        .expect("reset tree");
    assert_eq!(cancelled_pass(&coordinator, 1).await.success_count(), 0);
    {
        let store = coordinator.store().read().await;
        assert_eq!(store.tree_size().unwrap(), count);
        assert!(store.witness(0).expect("prefix checkpoint").is_some());
    }
    drop(coordinator);

    let host = Arc::new(RecordingPersistence::default());
    let coordinator = coordinator_at(sdk.clone(), &path, &keys, host.clone()).await;
    coordinator
        .restore_for_wallet(WALLET, &snapshot)
        .await
        .expect("restore old cursor");
    let pass = coordinator.sync(true, &CancellationToken::new()).await;
    let WalletShieldedOutcome::Ok(summary) = &pass.wallet_results[&WALLET] else {
        panic!("rescan failed: {pass:?}");
    };
    let store = coordinator.store().read().await;
    let notes = store.get_all_notes(sub).expect("notes");
    assert_eq!(notes.len(), 2, "both receipts must be in the ledger");
    let receipt = notes
        .iter()
        .find(|note| note.value == FIRST_VALUE)
        .expect("prefix receipt");
    assert!(store
        .witness(receipt.position)
        .expect("witness lookup")
        .is_some());
    assert_eq!(store.tree_size().unwrap(), count + 1);
    assert_eq!(
        summary.notes_result.total_new_notes(),
        usize::from(missing_receipt)
    );
    drop(store);
    drop(coordinator);

    let coordinator = coordinator_at(sdk, &path, &keys, host.clone()).await;
    coordinator
        .restore_for_wallet(WALLET, &snapshot)
        .await
        .expect("restore after completion");
    let store = coordinator.store();
    let index = store.read().await.last_synced_note_index(sub).unwrap();
    assert_eq!(index, if missing_receipt { 0 } else { count + 1 });
    let updated = host.start_state();
    coordinator
        .restore_for_wallet(WALLET, &updated)
        .await
        .expect("restore committed ledger");
    assert_eq!(
        store.read().await.last_synced_note_index(sub).unwrap(),
        count + 1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_restore_completed_rebuild_cursor_after_local_spend() {
    assert_completed_rebuild_cursor_on_restart(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_restore_completed_rebuild_cursor_without_local_spend() {
    assert_completed_rebuild_cursor_on_restart(false).await;
}

async fn assert_completed_rebuild_cursor_on_restart(spend: bool) {
    let keys = viewing_keys();
    let sub = SubwalletId::new(WALLET, 0);
    let first = owned_note(&keys, FIRST_VALUE);
    let second = owned_note(&keys, SECOND_VALUE);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let host = Arc::new(RecordingPersistence::default());
    let (sdk, count) = two_chunk_pool(&first, &second).await;
    let coordinator = coordinator_at(sdk.clone(), &path, &keys, host.clone()).await;
    coordinator
        .rebuild_shielded_tree()
        .await
        .expect("reset tree");
    let pass = coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(pass.success_count(), 1);
    if spend {
        let notes = coordinator.store().read().await.get_all_notes(sub).unwrap();
        let note = notes
            .into_iter()
            .find(|note| note.value == FIRST_VALUE)
            .unwrap();
        let persister = WalletPersister::new(WALLET, host.clone());
        mark_notes_spent(coordinator.store(), Some(&persister), WALLET, sub, &[note])
            .await
            .expect("mark spent");
    }
    let snapshot = host.start_state();
    let state = &snapshot.per_subwallet[&sub];
    assert_eq!(state.last_synced_index, count + 1);
    let receipt = state
        .notes
        .iter()
        .find(|note| note.value == FIRST_VALUE)
        .unwrap();
    assert_eq!(receipt.is_spent, spend);
    drop(coordinator);

    let coordinator = coordinator_at(sdk, &path, &keys, host).await;
    coordinator
        .restore_for_wallet(WALLET, &snapshot)
        .await
        .expect("restore");
    let store = coordinator.store().read().await;
    assert_eq!(store.last_synced_note_index(sub).unwrap(), count + 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_never_show_a_spent_receipt_as_spendable_across_cancelled_restarts() {
    let keys = viewing_keys();
    let sub = SubwalletId::new(WALLET, 0);
    let (receipt, own_nullifier) = owned_note_with_nullifier(&keys, FIRST_VALUE);
    let mut spend = opaque_note(u64::MAX);
    spend.nullifier = own_nullifier.to_vec();
    let tail = owned_note(&keys, SECOND_VALUE);
    let layout = [vec![receipt], vec![spend], vec![tail]];
    let path = tree_path();

    let host = Arc::new(RecordingPersistence::default());
    {
        let (sdk, count) = chunked_pool(&layout).await;
        let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
        coordinator
            .rebuild_shielded_tree()
            .await
            .expect("reset tree");
        cancelled_pass(&coordinator, 2).await;
        let store = coordinator.store().read().await;
        assert_eq!(store.tree_size().unwrap(), 2 * count);
        assert!(store.get_all_notes(sub).unwrap().is_empty());
        assert_eq!(store.spendable_balance(sub).unwrap(), 0);
    }
    assert!(host.recorded().is_empty());

    let (sdk, count) = chunked_pool(&layout).await;
    let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
    coordinator
        .restore_for_wallet(WALLET, &host.start_state())
        .await
        .unwrap();
    coordinator.mark_hydrated(WALLET, true).await;
    cancelled_pass(&coordinator, 1).await;
    {
        let store = coordinator.store().read().await;
        assert!(store.get_all_notes(sub).unwrap().is_empty());
        assert_eq!(store.spendable_balance(sub).unwrap(), 0);
        assert_eq!(store.last_synced_note_index(sub).unwrap(), 0);
        assert_eq!(store.tree_size().unwrap(), 2 * count);
    }
    assert!(host.recorded().is_empty());
    match coordinator.local_balance_snapshot(WALLET).await.unwrap() {
        ShieldedLocalBalanceState::Ready(snapshot) => {
            assert_eq!(snapshot.accounts[&0].spendable_credits, 0);
        }
        other => panic!("expected the hydrated ledger, got {other:?}"),
    }

    coordinator.sync(true, &CancellationToken::new()).await;
    let store = coordinator.store().read().await;
    let mut values: Vec<(u64, bool)> = store
        .get_all_notes(sub)
        .unwrap()
        .iter()
        .map(|note| (note.value, note.is_spent))
        .collect();
    values.sort_unstable();
    assert_eq!(values, vec![(FIRST_VALUE, true), (SECOND_VALUE, false)]);
    assert_eq!(store.spendable_balance(sub).unwrap(), SECOND_VALUE);
    drop(store);
    assert_eq!(
        host_note_values(&host, sub),
        vec![FIRST_VALUE, SECOND_VALUE]
    );
    assert!(host.recorded().iter().any(|changeset| changeset
        .nullifiers_spent
        .get(&sub)
        .is_some_and(|nfs| nfs.contains(&own_nullifier))));
    let mut snapshot = host.start_state();
    let state = snapshot.per_subwallet.get_mut(&sub).expect("host ledger");
    let fvk = keys.to_fvk_bytes();
    let store = coordinator.store().read().await;
    assert_eq!(
        store.verified_restore_index(sub, &fvk, state).unwrap(),
        Some(state.last_synced_index)
    );
    for note in &mut state.notes {
        note.is_spent = false;
    }
    assert_eq!(
        store.verified_restore_index(sub, &fvk, state).unwrap(),
        Some(state.last_synced_index)
    );
    drop(store);
    let _ = std::fs::remove_file(&path);
}
