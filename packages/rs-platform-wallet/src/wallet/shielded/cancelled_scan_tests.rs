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

use super::{
    activity::{ShieldedActivityEntry, ShieldedActivityKind},
    balance::{ShieldedBalanceSource, ShieldedLocalBalanceState},
    keys::AccountViewingKeys,
    NetworkShieldedCoordinator, ShieldedStore, SubwalletId,
};
use crate::changeset::{ShieldedChangeSet, ShieldedSubwalletStartState, ShieldedSyncStartState};

pub(super) const WALLET: [u8; 32] = [7; 32];
const FIRST_VALUE: u64 = 100;
const SECOND_VALUE: u64 = 200;

/// The part of a refused changeset a host wrote before it refused it.
pub(super) type PartlyWritten = fn(ShieldedChangeSet) -> ShieldedChangeSet;

/// A host persister that keeps every shielded changeset it was handed,
/// and can hand them back as the start state a cold bind would restore.
#[derive(Default)]
pub(super) struct RecordingPersistence {
    changesets: Mutex<Vec<ShieldedChangeSet>>,
    refusal: Mutex<Option<PartlyWritten>>,
}

impl PlatformWalletPersistence for RecordingPersistence {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        let refusal = *self.refusal.lock().unwrap();
        if let Some(shielded) = changeset.shielded {
            let written = match refusal {
                Some(written) => written(shielded),
                None => shielded,
            };
            self.changesets.lock().unwrap().push(written);
        }
        match refusal {
            Some(_) => Err(PersistenceError::backend("the store was refused")),
            None => Ok(()),
        }
    }

    noop_persistence!(load);
}

impl RecordingPersistence {
    /// Refuse every store from now on, keeping what `written` leaves of it, or take them again
    /// when given `None`.
    pub(super) fn refuse(&self, written: Option<PartlyWritten>) {
        *self.refusal.lock().unwrap() = written;
    }

    fn recorded(&self) -> Vec<ShieldedChangeSet> {
        self.changesets.lock().unwrap().clone()
    }

    pub(super) fn start_state(&self) -> ShieldedSyncStartState {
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
                sub.last_synced_index = index;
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

pub(super) fn tree_path() -> PathBuf {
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

pub(super) fn viewing_keys() -> AccountViewingKeys {
    fixtures::orchard_keys(&[42; 64], 0).viewing_keys()
}

pub(super) fn owned_note(keys: &AccountViewingKeys, value: u64) -> ShieldedEncryptedNote {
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
    let nullifier = loop {
        let mut b = [0u8; 32];
        rng.fill_bytes(&mut b);
        if Nullifier::from_bytes(&b).into_option().is_some() {
            break b;
        }
    };
    note_parts_spending(nullifier, recipient, value)
}

/// The action that spends the note with `nullifier` and pays `value` to `recipient`.
pub(super) fn note_parts_spending(
    nullifier: [u8; 32],
    recipient: grovedb_commitment_tree::PaymentAddress,
    value: u64,
) -> (ShieldedEncryptedNote, Note) {
    let mut rng = OsRng;
    let nf = Nullifier::from_bytes(&nullifier).into_option().unwrap();
    let rho = Rho::from_bytes(&nullifier).into_option().unwrap();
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
    chunked_pool_at(leading, 0).await
}

/// [`chunked_pool`] whose every chunk is proven at block `height`.
pub(super) async fn chunked_pool_at(
    leading: &[Vec<ShieldedEncryptedNote>],
    height: u64,
) -> (Arc<Sdk>, u64) {
    chunked_pool_on(Sdk::new_mock(), leading, height).await
}

/// [`chunked_pool_at`] answered by the mock `sdk`.
pub(super) async fn chunked_pool_on(
    mut sdk: Sdk,
    leading: &[Vec<ShieldedEncryptedNote>],
    height: u64,
) -> (Arc<Sdk>, u64) {
    sdk.mock().set_response_height(height);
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

pub(super) async fn coordinator_at(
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

pub(super) async fn cancelled_pass(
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

pub(super) async fn activity(
    coordinator: &NetworkShieldedCoordinator,
) -> Vec<ShieldedActivityEntry> {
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
    assert_eq!(expected.len(), 2);
    for (note, amount) in [(&first, FIRST_VALUE), (&second, SECOND_VALUE)] {
        assert!(expected.iter().any(|row| {
            row.kind == ShieldedActivityKind::Received
                && row.amount == amount
                && row.note_cmxs.len() == 1
                && row.note_cmxs[0].as_slice() == note.cmx.as_slice()
        }));
    }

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
    let _ = std::fs::remove_file(&path);
}
