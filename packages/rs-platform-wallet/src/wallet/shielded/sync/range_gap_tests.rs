//! A note scan stops at a gap between fetched ranges
//! (dashpay/platform#6109).

use crate::test_support::fixtures;
use std::sync::Arc;

use dash_sdk::platform::shielded::{
    notes_sync::types::{DecryptedNote, ShieldedChunkBatch},
    try_decrypt_note,
};
use drive_proof_verifier::types::ShieldedEncryptedNote;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use super::{sync_notes_from_stream, NoteSyncOutcome, StoreEpoch};
use crate::error::PlatformWalletError;
use crate::wallet::shielded::{
    cancelled_scan_tests::{note_to, opaque_note},
    file_store::FileBackedShieldedStore,
    keys::AccountViewingKeys,
    store::{ShieldedStore, SubwalletId},
};

const RANGE: u64 = 4;
const EARLIER: u64 = 1_000;
const LATER: u64 = 1_001;
const KEPT_VALUE: u64 = 100;
const SKIPPED_VALUE: u64 = 500;

type Store = Arc<RwLock<FileBackedShieldedStore>>;

fn temp_tree_path(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("shielded_sync_range_gap_{tag}_{nanos}.sqlite"))
}

fn open(tag: &str) -> (Store, std::path::PathBuf) {
    let path = temp_tree_path(tag);
    let store = fixtures::open_store(&path);
    (Arc::new(RwLock::new(store)), path)
}

fn subwallet_of(account: u32) -> (SubwalletId, AccountViewingKeys) {
    let views = fixtures::orchard_keys(&[0x42u8; 64], account).viewing_keys();
    (SubwalletId::new([0x11; 32], account), views)
}

fn subwallet() -> (SubwalletId, AccountViewingKeys) {
    subwallet_of(0)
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
    sync_notes_from_stream(
        store,
        &StoreEpoch::default().watch(),
        subwallets,
        None,
        &CancellationToken::new(),
        move |_, _| futures::stream::iter(batches.into_iter().map(Ok)),
    )
    .await
    .unwrap()
}

async fn unspent_values(store: &Store, id: SubwalletId) -> Vec<u64> {
    let mut values: Vec<u64> = store
        .read()
        .await
        .get_unspent_notes(id)
        .unwrap()
        .iter()
        .map(|note| note.value)
        .collect();
    values.sort_unstable();
    values
}

fn pool(views: &AccountViewingKeys) -> Vec<ShieldedEncryptedNote> {
    let kept = note_to(views.default_address, KEPT_VALUE);
    let (kept_note, _) = try_decrypt_note(&views.prepared_ivk, &kept).unwrap();
    let spends_kept = ShieldedEncryptedNote {
        nullifier: kept_note
            .nullifier(&views.full_viewing_key)
            .to_bytes()
            .to_vec(),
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
    views: &AccountViewingKeys,
    pool: &[ShieldedEncryptedNote],
    count_seen_first: u64,
) -> Vec<ShieldedChunkBatch> {
    vec![
        range(views, 0, &pool[..2], count_seen_first, EARLIER),
        range(views, RANGE, &pool[4..], 6, LATER),
    ]
}

fn whole(views: &AccountViewingKeys, pool: &[ShieldedEncryptedNote]) -> Vec<ShieldedChunkBatch> {
    vec![
        range(views, 0, &pool[..4], 6, LATER),
        range(views, RANGE, &pool[4..], 6, LATER),
    ]
}

fn assert_stopped_at_gap(scan: &NoteSyncOutcome, case: &str) {
    std::assert_matches!(scan, NoteSyncOutcome::StoppedAtGap, "{case}: {scan:?}");
}

#[tokio::test]
async fn should_report_an_inconsistent_tree_proved_by_the_range_after_a_gap() {
    let subwallets = [subwallet()];
    let pool = pool(&subwallets[0].1);
    let (store, path) = open("gap_inconsistent");
    {
        let mut store = store.write().await;
        store.set_tree_sync_height(LATER).unwrap();
        for raw in pool.iter().chain([&opaque_note(6)]) {
            let cmx: [u8; 32] = raw.cmx.as_slice().try_into().unwrap();
            store.append_commitment(&cmx, true).unwrap();
        }
    }
    let batches = gapped(&subwallets[0].1, &pool, 2);

    let result = sync_notes_from_stream(
        &store,
        &StoreEpoch::default().watch(),
        &subwallets,
        None,
        &CancellationToken::new(),
        move |_, _| futures::stream::iter(batches.into_iter().map(Ok)),
    )
    .await;

    std::assert_matches!(
        result,
        Err(PlatformWalletError::ShieldedTreeInconsistent {
            local_leaf_count: 7,
            chain_leaf_count: 6,
        })
    );
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn should_publish_nothing_at_a_gap_between_ranges_and_find_every_note_next_pass() {
    for (case, count_seen_first) in [
        ("the earlier answer was handed over first", 2),
        ("the later answer had already arrived", 6),
    ] {
        let subwallets = [subwallet()];
        let (id, views) = &subwallets[0];
        let pool = pool(views);
        let (store, path) = open("gap");

        let first = scan(&store, &subwallets, gapped(views, &pool, count_seen_first)).await;

        assert_stopped_at_gap(&first, case);
        {
            let store = store.read().await;
            assert_eq!(
                store.tree_size().unwrap(),
                2,
                "{case}: no commitment past the gap is appended"
            );
            assert_eq!(
                store.last_synced_note_index(*id).unwrap(),
                0,
                "{case}: the watermark does not move"
            );
            assert!(
                store.get_all_notes(*id).unwrap().is_empty(),
                "{case}: a receipt read before the gap does not enter the ledger"
            );
        }

        let second = scan(&store, &subwallets, whole(views, &pool))
            .await
            .finished();

        assert_eq!(
            second.per_subwallet_new_notes.get(id),
            Some(&2),
            "{case}: the note at a position the first pass skipped is found too"
        );
        assert_eq!(second.per_subwallet_newly_spent.get(id), Some(&1), "{case}");
        assert_eq!(second.covered_height, Some(LATER), "{case}");
        assert_eq!(
            unspent_values(&store, *id).await,
            vec![SKIPPED_VALUE],
            "{case}"
        );

        let (reference, reference_path) = open("reference");
        scan(&reference, &subwallets, whole(views, &pool)).await;
        {
            let (store, reference) = (store.read().await, reference.read().await);
            assert_eq!(store.tree_size().unwrap(), 6, "{case}");
            assert_eq!(store.last_synced_note_index(*id).unwrap(), 6, "{case}");
            assert_eq!(
                store.tree_anchor().unwrap(),
                reference.tree_anchor().unwrap(),
                "{case}: every commitment sits at its own position"
            );
            let skipped = store
                .get_unspent_notes(*id)
                .unwrap()
                .into_iter()
                .next()
                .unwrap();
            assert_eq!(skipped.position, 2, "{case}");
            assert!(
                store.witness(skipped.position).unwrap().is_some(),
                "{case}: the recovered note can be spent"
            );
        }

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&reference_path);
    }
}

#[tokio::test]
async fn should_show_a_late_bound_account_nothing_from_a_pass_that_stops_at_a_gap() {
    let first_bound = subwallet_of(0);
    let late_bound = subwallet_of(1);
    let (late_id, late_views) = (late_bound.0, late_bound.1.clone());
    let pool = pool(&late_views);
    let (store, path) = open("late_bound");

    let caught_up = [first_bound.clone()];
    scan(&store, &caught_up, whole(&caught_up[0].1, &pool)).await;
    assert_eq!(store.read().await.tree_size().unwrap(), 6);

    let both = [first_bound.clone(), late_bound];
    let stopped = scan(&store, &both, gapped(&both[0].1, &pool, 6)).await;

    assert_stopped_at_gap(&stopped, "late bound");
    {
        let store = store.read().await;
        assert!(store.get_all_notes(late_id).unwrap().is_empty());
        assert_eq!(store.last_synced_note_index(late_id).unwrap(), 0);
        assert_eq!(store.last_synced_note_index(first_bound.0).unwrap(), 6);
        assert_eq!(store.tree_size().unwrap(), 6);
    }

    let completed = scan(&store, &both, whole(&both[0].1, &pool))
        .await
        .finished();

    assert_eq!(completed.per_subwallet_new_notes.get(&late_id), Some(&2));
    assert_eq!(completed.per_subwallet_newly_spent.get(&late_id), Some(&1));
    assert_eq!(unspent_values(&store, late_id).await, vec![SKIPPED_VALUE]);
    assert_eq!(
        store.read().await.last_synced_note_index(late_id).unwrap(),
        6
    );

    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn should_use_nothing_past_an_empty_range_a_later_range_follows() {
    let subwallets = [subwallet()];
    let (id, views) = &subwallets[0];
    let pool = pool(views);
    let (store, path) = open("empty");

    let result = scan(
        &store,
        &subwallets,
        vec![
            range(views, 0, &[], 0, EARLIER),
            range(views, RANGE, &pool[4..], 6, LATER),
        ],
    )
    .await;

    assert_stopped_at_gap(&result, "empty range");
    let store = store.read().await;
    assert_eq!(store.tree_size().unwrap(), 0);
    assert_eq!(store.last_synced_note_index(*id).unwrap(), 0);

    let _ = std::fs::remove_file(&path);
}
