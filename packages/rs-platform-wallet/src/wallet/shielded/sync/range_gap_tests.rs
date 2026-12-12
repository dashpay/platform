//! Range-gap handling: a scan stopping at a gap keeps commitments before the gap, publishes
//! nothing, leaves watermarks unchanged, and the next pass recovers every note.

use std::slice;
use std::sync::Arc;

use dash_sdk::platform::shielded::notes_sync::types::{DecryptedNote, ShieldedChunkBatch};
use dash_sdk::platform::shielded::try_decrypt_note;
use drive_proof_verifier::types::ShieldedEncryptedNote;
use tempfile::TempDir;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use super::super::cancelled_scan_tests::{note_to, opaque_note};
use super::super::file_store::FileBackedShieldedStore;
use super::super::keys::AccountViewingKeys;
use super::super::store::{ShieldedStore, SubwalletId};
use super::super::test_kit::{open_file_store, test_keys};
use super::{sync_notes_from_stream, NoteSyncOutcome, StoreEpoch};

const RANGE: u64 = 4;
const EARLIER: u64 = 1_000;
const LATER: u64 = 1_001;
const KEPT_VALUE: u64 = 100;
const SKIPPED_VALUE: u64 = 500;

type Store = Arc<RwLock<FileBackedShieldedStore>>;

fn open() -> (Store, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    (Arc::new(RwLock::new(open_file_store(dir.path()))), dir)
}

fn subwallet_of(account: u32) -> (SubwalletId, AccountViewingKeys) {
    (
        SubwalletId::new([0x11; 32], account),
        test_keys(0x42, account).viewing_keys(),
    )
}

fn range(
    views: &AccountViewingKeys,
    start_index: u64,
    notes: &[ShieldedEncryptedNote],
    total_count: u64,
    block_height: u64,
) -> ShieldedChunkBatch {
    let decrypted = notes
        .iter()
        .enumerate()
        .filter_map(|(offset, raw)| {
            let (note, address) = try_decrypt_note(&views.prepared_ivk, raw)?;
            Some(DecryptedNote {
                position: start_index + offset as u64,
                note,
                address,
                nullifier: raw.nullifier.as_slice().try_into().unwrap(),
                cmx: raw.cmx.as_slice().try_into().unwrap(),
            })
        })
        .collect();
    ShieldedChunkBatch {
        start_index,
        notes: notes.to_vec(),
        decrypted,
        block_height,
        is_partial: (notes.len() as u64) < RANGE,
        total_count,
    }
}

async fn scan(
    store: &Store,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    batches: Vec<ShieldedChunkBatch>,
) -> NoteSyncOutcome {
    let ep = StoreEpoch::default();
    let stream = futures::stream::iter(batches.into_iter().map(Ok));
    sync_notes_from_stream(
        store,
        &ep.watch(),
        subwallets,
        None,
        &CancellationToken::new(),
        move |_, _| stream,
    )
    .await
    .unwrap()
}

async fn unspent_values(store: &Store, id: SubwalletId) -> Vec<u64> {
    let notes = store.read().await.get_unspent_notes(id).unwrap();
    let mut vals: Vec<u64> = notes.iter().map(|n| n.value).collect();
    vals.sort_unstable();
    vals
}

/// 6-note pool: 0 = wallet receipt (KEPT_VALUE), 2 = wallet receipt (SKIPPED_VALUE), 5 = spends 0.
fn pool(views: &AccountViewingKeys) -> Vec<ShieldedEncryptedNote> {
    let kept = note_to(views.default_address, KEPT_VALUE);
    let (kept_note, _) = try_decrypt_note(&views.prepared_ivk, &kept).unwrap();
    let nf = kept_note
        .nullifier(&views.full_viewing_key)
        .to_bytes()
        .to_vec();
    let spends_kept = ShieldedEncryptedNote {
        nullifier: nf,
        ..opaque_note(5)
    };
    vec![
        kept,
        opaque_note(1),
        note_to(views.default_address, SKIPPED_VALUE),
        opaque_note(3),
        opaque_note(4),
        spends_kept,
    ]
}

fn gapped(
    v: &AccountViewingKeys,
    p: &[ShieldedEncryptedNote],
    first: u64,
) -> Vec<ShieldedChunkBatch> {
    vec![
        range(v, 0, &p[..2], first, EARLIER),
        range(v, RANGE, &p[4..], 6, LATER),
    ]
}

fn whole(v: &AccountViewingKeys, p: &[ShieldedEncryptedNote]) -> Vec<ShieldedChunkBatch> {
    vec![
        range(v, 0, &p[..4], 6, LATER),
        range(v, RANGE, &p[4..], 6, LATER),
    ]
}

#[tokio::test]
async fn should_stop_at_range_gaps_and_recover_everything_on_next_pass() {
    for first_count in [2u64, 6] {
        let subs = [subwallet_of(0)];
        let (id, views) = &subs[0];
        let p = pool(views);
        let (store, _d) = open();

        let first = scan(&store, &subs, gapped(views, &p, first_count)).await;
        assert!(matches!(first, NoteSyncOutcome::StoppedAtGap));
        {
            let g = store.read().await;
            assert_eq!(g.tree_size().unwrap(), 2);
            assert_eq!(g.last_synced_note_index(*id).unwrap(), 0);
            assert!(g.get_all_notes(*id).unwrap().is_empty());
        }

        let second = scan(&store, &subs, whole(views, &p)).await.finished();
        assert_eq!(second.per_subwallet_new_notes.get(id), Some(&2));
        assert_eq!(second.per_subwallet_newly_spent.get(id), Some(&1));
        assert_eq!(second.covered_height, Some(LATER));
        assert_eq!(unspent_values(&store, *id).await, vec![SKIPPED_VALUE]);

        let (ref_store, _rd) = open();
        scan(&ref_store, &subs, whole(views, &p)).await;
        let (g, rg) = (store.read().await, ref_store.read().await);
        assert_eq!(g.tree_size().unwrap(), 6);
        assert_eq!(g.last_synced_note_index(*id).unwrap(), 6);
        assert_eq!(g.tree_anchor().unwrap(), rg.tree_anchor().unwrap());
        let skipped = g
            .get_unspent_notes(*id)
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        assert!(skipped.position == 2 && g.witness(skipped.position).unwrap().is_some());
    }

    let (first, late) = (subwallet_of(0), subwallet_of(1));
    let (late_id, late_views) = (late.0, late.1.clone());
    let p = pool(&late_views);
    let (store, _d) = open();
    scan(&store, slice::from_ref(&first), whole(&first.1, &p)).await;
    assert_eq!(store.read().await.tree_size().unwrap(), 6);

    let both = [first.clone(), late];
    let gap = scan(&store, &both, gapped(&both[0].1, &p, 6)).await;
    assert!(matches!(gap, NoteSyncOutcome::StoppedAtGap));
    {
        let g = store.read().await;
        assert!(g.get_all_notes(late_id).unwrap().is_empty());
        assert_eq!(g.last_synced_note_index(late_id).unwrap(), 0);
        assert_eq!(g.last_synced_note_index(first.0).unwrap(), 6);
        assert_eq!(g.tree_size().unwrap(), 6);
    }
    let done = scan(&store, &both, whole(&both[0].1, &p)).await.finished();
    assert_eq!(done.per_subwallet_new_notes.get(&late_id), Some(&2));
    assert_eq!(done.per_subwallet_newly_spent.get(&late_id), Some(&1));
    assert_eq!(unspent_values(&store, late_id).await, vec![SKIPPED_VALUE]);
    assert_eq!(
        store.read().await.last_synced_note_index(late_id).unwrap(),
        6
    );

    let subs = [subwallet_of(0)];
    let (id, views) = &subs[0];
    let p = pool(views);
    let (store, _d) = open();
    let batches = vec![
        range(views, 0, &[], 0, EARLIER),
        range(views, RANGE, &p[4..], 6, LATER),
    ];
    assert!(matches!(
        scan(&store, &subs, batches).await,
        NoteSyncOutcome::StoppedAtGap
    ));
    let g = store.read().await;
    assert_eq!(
        (
            g.tree_size().unwrap(),
            g.last_synced_note_index(*id).unwrap()
        ),
        (0, 0)
    );
}
