use super::*;
use crate::wallet::shielded::anchor_cache::FetchStamp;
use crate::wallet::shielded::file_store::FileBackedShieldedStore;
use crate::wallet::shielded::CachedOrchardProver;
use dash_sdk::dapi_grpc::platform::v0::get_shielded_anchors_request::{
    self, GetShieldedAnchorsRequestV0,
};
use dash_sdk::dapi_grpc::platform::v0::GetShieldedAnchorsRequest;
use dashcore::Network;
use grovedb_commitment_tree::{ExtractedNoteCommitment, Note, NoteValue, RandomSeed, Rho};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// Unique temp path for a test tree (no `tempfile` dev-dep).
pub(super) fn temp_tree_path(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("select_recorded_spends_{tag}_{nanos}.sqlite"))
}

/// A filler leaf commitment for non-owned positions. Any canonical 32-byte
/// field element works — the probe only needs the tree to grow between
/// blocks so successive checkpoint roots differ.
fn filler_cmx(b: u8) -> [u8; 32] {
    let mut c = [0u8; 32];
    c[0] = b;
    c
}

/// Build one real, spendable Orchard note owned by a fixed test seed and
/// return the wallet's `ShieldedNote` view of it.
///
/// `note_data` is the real serialized note so `deserialize_note` accepts
/// it, and `cmx` is the note's real extracted commitment so that appending
/// `cmx` as the leaf at `position` makes `witness(position, d).root(cmx)`
/// reproduce the tree's anchor at depth `d`.
pub(super) fn real_note(position: u64) -> ShieldedNote {
    real_note_worth(position, 100_000)
}

/// [`real_note`] worth `value` credits.
pub(super) fn real_note_worth(position: u64, value: u64) -> ShieldedNote {
    let keys = OrchardKeySet::from_seed(&[0x42; 32], Network::Testnet, 0)
        .expect("ZIP-32 derivation from a fixed seed");
    let recipient = keys.default_address;

    // rho and rseed must be canonical Pallas base-field elements; not every
    // 32-byte pattern is, so scan deterministically for a valid pair drawn
    // from disjoint byte regions (mirroring the sync tests' note builders).
    let rho = (1u16..=u16::MAX)
        .find_map(|n| {
            let mut b = [0u8; 32];
            b[0..2].copy_from_slice(&n.to_le_bytes());
            Rho::from_bytes(&b).into_option()
        })
        .unwrap();
    let rseed = (1u16..=u16::MAX)
        .find_map(|m| {
            let mut b = [0u8; 32];
            b[2..4].copy_from_slice(&m.to_le_bytes());
            RandomSeed::from_bytes(b, &rho).into_option()
        })
        .unwrap();

    let value = NoteValue::from_raw(value);
    let note = Note::from_parts(recipient, value, rho, rseed)
        .into_option()
        .unwrap();
    let cmx = ExtractedNoteCommitment::from(note.commitment()).to_bytes();

    // `recipient(43) || value(8 LE) || rho(32) || rseed(32)` — the exact
    // format `deserialize_note` expects.
    let mut note_data = Vec::with_capacity(115);
    note_data.extend_from_slice(&note.recipient().to_raw_address_bytes());
    note_data.extend_from_slice(&note.value().inner().to_le_bytes());
    note_data.extend_from_slice(&note.rho().to_bytes());
    note_data.extend_from_slice(note.rseed().as_bytes());

    ShieldedNote {
        position,
        cmx,
        nullifier: [0x07; 32],
        block_height: 1,
        is_spent: false,
        value: note.value().inner(),
        note_data,
    }
}

#[test]
fn mid_block_selects_prior_recorded_checkpoint_not_depth0() {
    let path = temp_tree_path("midblock");
    let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();

    // The owned note lives at position 0, present since block 1.
    let note = real_note(0);

    // Block 1 = positions 0,1,2 (leaf 0 is the owned note's cmx). drive
    // records ONE anchor per block, at block-processing-end.
    store.append_commitment(&note.cmx, true).unwrap();
    store.append_commitment(&filler_cmx(0xA1), true).unwrap();
    store.append_commitment(&filler_cmx(0xA2), true).unwrap();
    store.checkpoint_tree(3).unwrap();
    let root_block1 = store.tree_anchor().unwrap();

    // Block 2 = positions 3,4,5. Its block-end root is the second recorded
    // anchor.
    store.append_commitment(&filler_cmx(0xB1), true).unwrap();
    store.append_commitment(&filler_cmx(0xB2), true).unwrap();
    store.append_commitment(&filler_cmx(0xB3), true).unwrap();
    store.checkpoint_tree(6).unwrap();
    let root_block2 = store.tree_anchor().unwrap();

    // Mid-block: the index-chunk sync appends one more commitment (position
    // 6) and checkpoints there. The depth-0 root is now a state drive never
    // recorded.
    store.append_commitment(&filler_cmx(0xC1), true).unwrap();
    store.checkpoint_tree(7).unwrap();
    let root_depth0 = store.tree_anchor().unwrap();

    // drive's recorded set is exactly the two block-boundary roots.
    let recorded: HashSet<[u8; 32]> = [root_block1, root_block2].into_iter().collect();

    let (spends, anchor) = select_recorded_spends(&store, std::slice::from_ref(&note), &recorded)
        .expect("a prior recorded checkpoint covers the owned note");

    let _ = std::fs::remove_file(&path);

    assert_eq!(spends.len(), 1);
    assert!(recorded.contains(&anchor.to_bytes()));
    assert_eq!(anchor.to_bytes(), root_block2);
    assert_ne!(anchor.to_bytes(), root_depth0);
}

#[test]
fn fully_synced_returns_depth0_anchor() {
    let path = temp_tree_path("fastpath");
    let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();

    let note = real_note(0);

    // One block, checkpointed exactly on its boundary: depth 0 == a recorded
    // anchor.
    store.append_commitment(&note.cmx, true).unwrap();
    store.append_commitment(&filler_cmx(0xA1), true).unwrap();
    store.append_commitment(&filler_cmx(0xA2), true).unwrap();
    store.checkpoint_tree(3).unwrap();
    let root_depth0 = store.tree_anchor().unwrap();

    let recorded: HashSet<[u8; 32]> = [root_depth0].into_iter().collect();

    let (spends, anchor) =
        select_recorded_spends(&store, std::slice::from_ref(&note), &recorded).unwrap();

    let _ = std::fs::remove_file(&path);

    assert_eq!(spends.len(), 1);
    assert_eq!(anchor.to_bytes(), root_depth0);
}

#[test]
fn no_recorded_checkpoint_returns_retryable_error() {
    let path = temp_tree_path("none");
    let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();

    let note = real_note(0);

    store.append_commitment(&note.cmx, true).unwrap();
    store.append_commitment(&filler_cmx(0xA1), true).unwrap();
    store.append_commitment(&filler_cmx(0xA2), true).unwrap();
    store.checkpoint_tree(3).unwrap();

    // Platform recorded none of this wallet's checkpoint roots.
    let recorded: HashSet<[u8; 32]> = HashSet::new();

    // `SpendableNote` isn't `Debug`, so match rather than `expect_err`.
    let result = select_recorded_spends(&store, std::slice::from_ref(&note), &recorded);

    let _ = std::fs::remove_file(&path);

    match result {
        Err(PlatformWalletError::ShieldedNoRecordedAnchor(_)) => {}
        Err(other) => {
            panic!("expected ShieldedNoRecordedAnchor, got error: {other:?}")
        }
        Ok(_) => panic!("expected ShieldedNoRecordedAnchor, got Ok"),
    }
}

#[test]
fn note_newer_than_recorded_checkpoint_breaks_and_returns_retryable_error() {
    let path = temp_tree_path("toonew");
    let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();

    // Block 1 = positions 0,1,2 (fillers), checkpointed on its boundary —
    // the only root Platform recorded.
    store.append_commitment(&filler_cmx(0xA0), true).unwrap();
    store.append_commitment(&filler_cmx(0xA1), true).unwrap();
    store.append_commitment(&filler_cmx(0xA2), true).unwrap();
    store.checkpoint_tree(3).unwrap();
    let root_block1 = store.tree_anchor().unwrap();

    // The owned note is appended AFTER block 1 (position 3) and checkpointed:
    // present at depth 0, absent from the block-1 checkpoint (depth 1).
    let note = real_note(3);
    store.append_commitment(&note.cmx, true).unwrap();
    store.checkpoint_tree(4).unwrap();

    let recorded: HashSet<[u8; 32]> = [root_block1].into_iter().collect();

    let result = select_recorded_spends(&store, std::slice::from_ref(&note), &recorded);

    let _ = std::fs::remove_file(&path);

    match result {
        Err(PlatformWalletError::ShieldedNoRecordedAnchor(_)) => {}
        Err(other) => panic!("expected ShieldedNoRecordedAnchor, got error: {other:?}"),
        Ok(_) => panic!("expected ShieldedNoRecordedAnchor, got Ok"),
    }
}

#[test]
fn should_refuse_a_note_past_the_latest_checkpoint_as_witness_unavailable() {
    let path = temp_tree_path("past_checkpoint");
    let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();

    store.append_commitment(&filler_cmx(0xA0), true).unwrap();
    store.checkpoint_tree(1).unwrap();
    let note = real_note(1);
    store.append_commitment(&note.cmx, true).unwrap();

    let result = select_recorded_spends(&store, std::slice::from_ref(&note), &HashSet::new());

    let _ = std::fs::remove_file(&path);

    match result {
        Err(PlatformWalletError::ShieldedMerkleWitnessUnavailable(message)) => {
            assert!(message.contains("position 1"), "{message}");
            // Hosts show this text as is (code 88 has no prefix), so it
            // carries its own way past the refusal.
            assert!(
                message.contains("after the next shielded sync"),
                "{message}"
            );
        }
        Err(other) => panic!("expected ShieldedMerkleWitnessUnavailable, got {other:?}"),
        Ok(_) => panic!("expected ShieldedMerkleWitnessUnavailable, got Ok"),
    }
}

#[test]
fn should_refuse_a_store_failure_at_depth_0_as_a_store_error() {
    let path = temp_tree_path("store_failure");
    let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();

    let note = real_note(0);
    store.append_commitment(&note.cmx, true).unwrap();
    store.checkpoint_tree(1).unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("DROP TABLE commitment_tree_shards;")
        .unwrap();

    let result = select_recorded_spends(&store, std::slice::from_ref(&note), &HashSet::new());

    let _ = std::fs::remove_file(&path);

    match result {
        Err(PlatformWalletError::ShieldedStoreError(message)) => {
            assert!(message.contains("position 0"), "{message}");
        }
        Err(other) => panic!("expected ShieldedStoreError, got {other:?}"),
        Ok(_) => panic!("expected ShieldedStoreError, got Ok"),
    }
}

#[test]
fn should_refuse_a_note_missing_from_the_tree_as_a_store_error() {
    let path = temp_tree_path("missing_leaf");
    let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();

    store.append_commitment(&filler_cmx(0xA0), true).unwrap();
    store.checkpoint_tree(1).unwrap();
    let note = real_note(5);

    let result = select_recorded_spends(&store, std::slice::from_ref(&note), &HashSet::new());

    let _ = std::fs::remove_file(&path);

    match result {
        Err(PlatformWalletError::ShieldedStoreError(message)) => {
            assert!(message.contains("position 5"), "{message}");
            assert!(message.contains("not in the commitment tree"), "{message}");
        }
        Err(other) => panic!("expected ShieldedStoreError, got {other:?}"),
        Ok(_) => panic!("expected ShieldedStoreError, got Ok"),
    }
}

// ---------------------------------------------------------------------
// Recorded-anchor cache on the spend path (`select_spends_with_anchor_cache`)
// ---------------------------------------------------------------------

/// A wallet tree one block-boundary checkpoint deep, then left mid-block by
/// an index-chunk sync: the spend must select the depth-1 root. Returns the
/// store, the owned note, and that recorded block-boundary root.
fn mid_block_store(
    tag: &str,
) -> (
    std::path::PathBuf,
    Arc<RwLock<FileBackedShieldedStore>>,
    ShieldedNote,
    [u8; 32],
) {
    let path = temp_tree_path(tag);
    let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    let note = real_note(0);
    store.append_commitment(&note.cmx, true).unwrap();
    store.append_commitment(&filler_cmx(0xA1), true).unwrap();
    store.append_commitment(&filler_cmx(0xA2), true).unwrap();
    store.checkpoint_tree(3).unwrap();
    let recorded_root = store.tree_anchor().unwrap();
    store.append_commitment(&filler_cmx(0xC1), true).unwrap();
    store.checkpoint_tree(4).unwrap();
    (path, Arc::new(RwLock::new(store)), note, recorded_root)
}

/// A stand-in for the network fetch that counts how often it is called.
async fn counting_fetch(
    calls: &AtomicUsize,
    recorded: &HashSet<[u8; 32]>,
) -> Result<(HashSet<[u8; 32]>, u64), PlatformWalletError> {
    calls.fetch_add(1, Ordering::SeqCst);
    Ok((recorded.clone(), 100))
}

async fn spend_anchor(
    store: &Arc<RwLock<FileBackedShieldedStore>>,
    cache: &RecordedAnchorCache,
    note: &ShieldedNote,
    calls: &AtomicUsize,
    platform_set: &HashSet<[u8; 32]>,
) -> Result<[u8; 32], PlatformWalletError> {
    select_spends_with_anchor_cache(store, cache, std::slice::from_ref(note), || {
        counting_fetch(calls, platform_set)
    })
    .await
    .map(|(_, anchor, height)| {
        assert_eq!(height, 100);
        anchor.to_bytes()
    })
}

async fn tree_size(store: &Arc<RwLock<FileBackedShieldedStore>>) -> u64 {
    store.read().await.tree_size().unwrap()
}

#[tokio::test]
async fn should_fetch_the_anchor_set_once_for_back_to_back_sends() {
    let (path, store, note, recorded_root) = mid_block_store("cache_count");
    let platform_set: HashSet<[u8; 32]> = [recorded_root].into_iter().collect();

    let uncached = RecordedAnchorCache::with_ttl(Duration::ZERO);
    let uncached_calls = AtomicUsize::new(0);
    for _ in 0..3 {
        let anchor = spend_anchor(&store, &uncached, &note, &uncached_calls, &platform_set)
            .await
            .expect("recorded checkpoint covers the note");
        assert_eq!(anchor, recorded_root);
    }

    let cached = RecordedAnchorCache::new();
    let cached_calls = AtomicUsize::new(0);
    for _ in 0..3 {
        let anchor = spend_anchor(&store, &cached, &note, &cached_calls, &platform_set)
            .await
            .expect("recorded checkpoint covers the note");
        assert_eq!(anchor, recorded_root);
    }

    let _ = std::fs::remove_file(&path);
    assert_eq!(uncached_calls.load(Ordering::SeqCst), 3);
    assert_eq!(cached_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn should_not_fetch_when_a_prefetched_set_is_fresh() {
    let (path, store, note, recorded_root) = mid_block_store("cache_prefetched");
    let platform_set: HashSet<[u8; 32]> = [recorded_root].into_iter().collect();
    let cache = RecordedAnchorCache::new();
    cache.insert(
        Arc::new(platform_set.clone()),
        FetchStamp::now(),
        tree_size(&store).await,
        100,
    );

    let calls = AtomicUsize::new(0);
    let anchor = spend_anchor(&store, &cache, &note, &calls, &platform_set)
        .await
        .unwrap();

    let _ = std::fs::remove_file(&path);
    assert_eq!(anchor, recorded_root);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn should_return_the_proved_height_of_the_selected_anchor_set() {
    let (path, store, note, root) = mid_block_store("cache_proved_height");
    let recorded: HashSet<[u8; 32]> = [root].into_iter().collect();
    let cache = RecordedAnchorCache::new();
    cache.insert(
        Arc::new(recorded.clone()),
        FetchStamp::now(),
        tree_size(&store).await,
        99,
    );
    let calls = AtomicUsize::new(0);
    for expected in [99, 100] {
        let (_, anchor, height) =
            select_spends_with_anchor_cache(&store, &cache, std::slice::from_ref(&note), || {
                counting_fetch(&calls, &recorded)
            })
            .await
            .expect("recorded checkpoint covers the note");
        assert_eq!(anchor.to_bytes(), root);
        assert_eq!(height, expected);
        assert_eq!(calls.load(Ordering::SeqCst), usize::from(expected == 100));
        cache.invalidate();
    }
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn should_refetch_and_refresh_when_the_cached_set_covers_no_checkpoint() {
    let (path, store, note, recorded_root) = mid_block_store("cache_norecorded");
    let size = tree_size(&store).await;
    let cache = RecordedAnchorCache::new();
    cache.insert(
        Arc::new([[0xEE; 32]].into_iter().collect()),
        FetchStamp::now(),
        size,
        100,
    );
    let platform_set: HashSet<[u8; 32]> = [recorded_root].into_iter().collect();

    let calls = AtomicUsize::new(0);
    let anchor = spend_anchor(&store, &cache, &note, &calls, &platform_set)
        .await
        .unwrap();
    assert_eq!(anchor, recorded_root);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let refreshed = cache
        .get(size)
        .expect("the fresh set replaced the stale one");
    assert!(refreshed.0.contains(&recorded_root));
    spend_anchor(&store, &cache, &note, &calls, &platform_set)
        .await
        .unwrap();

    let _ = std::fs::remove_file(&path);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn should_refetch_once_the_cached_set_is_past_its_ttl() {
    let (path, store, note, recorded_root) = mid_block_store("cache_ttl");
    let platform_set: HashSet<[u8; 32]> = [recorded_root].into_iter().collect();
    let cache = RecordedAnchorCache::with_ttl(Duration::from_secs(30));
    let expired = FetchStamp::ago(Duration::from_secs(31));
    cache.insert(
        Arc::new(platform_set.clone()),
        expired,
        tree_size(&store).await,
        100,
    );

    let calls = AtomicUsize::new(0);
    spend_anchor(&store, &cache, &note, &calls, &platform_set)
        .await
        .unwrap();

    let _ = std::fs::remove_file(&path);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn should_refetch_when_a_sync_grew_the_tree_after_the_fetch() {
    let path = temp_tree_path("cache_grown");
    let mut inner = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    let note = real_note(0);
    inner.append_commitment(&note.cmx, true).unwrap();
    inner.append_commitment(&filler_cmx(0xA1), true).unwrap();
    inner.checkpoint_tree(2).unwrap();
    let root_block1 = inner.tree_anchor().unwrap();
    let store = Arc::new(RwLock::new(inner));

    // Prefetched while the wallet was at block 1.
    let cache = RecordedAnchorCache::new();
    cache.insert(
        Arc::new([root_block1].into_iter().collect()),
        FetchStamp::now(),
        tree_size(&store).await,
        100,
    );

    // A sync then appends block 2 and checkpoints on its boundary.
    let root_block2 = {
        let mut s = store.write().await;
        s.append_commitment(&filler_cmx(0xB1), true).unwrap();
        s.append_commitment(&filler_cmx(0xB2), true).unwrap();
        s.checkpoint_tree(4).unwrap();
        s.tree_anchor().unwrap()
    };
    let platform_set: HashSet<[u8; 32]> = [root_block1, root_block2].into_iter().collect();

    let calls = AtomicUsize::new(0);
    let anchor = spend_anchor(&store, &cache, &note, &calls, &platform_set)
        .await
        .unwrap();

    let _ = std::fs::remove_file(&path);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(anchor, root_block2);
}

#[tokio::test]
async fn should_fetch_without_waiting_while_the_store_is_write_locked() {
    let (path, store, note, recorded_root) = mid_block_store("cache_contended");
    let size = tree_size(&store).await;
    let marker = [0xEE; 32];
    let cache = RecordedAnchorCache::new();
    cache.insert(
        Arc::new([recorded_root, marker].into_iter().collect()),
        FetchStamp::now(),
        size,
        100,
    );
    let platform_set: HashSet<[u8; 32]> = [recorded_root].into_iter().collect();

    let sync_guard = store.write().await;
    let calls = AtomicUsize::new(0);
    let fetch = {
        let calls = &calls;
        let platform_set = platform_set.clone();
        move || {
            // The "sync" finishes while the fetch is in flight.
            drop(sync_guard);
            calls.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Ok((platform_set, 100)))
        }
    };
    // Bounded: waiting on the held write lock (instead of `try_read`)
    // would deadlock here, since only the fetch releases it.
    let anchor = tokio::time::timeout(
        Duration::from_secs(5),
        select_spends_with_anchor_cache(&store, &cache, std::slice::from_ref(&note), fetch),
    )
    .await
    .expect("the cache check must not wait for the store lock")
    .map(|(_, anchor, height)| {
        assert_eq!(height, 100);
        anchor.to_bytes()
    })
    .unwrap();

    let _ = std::fs::remove_file(&path);
    assert_eq!(anchor, recorded_root);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(cache.get(size).expect("entry kept").0.contains(&marker));
}

#[tokio::test]
async fn should_invalidate_the_cache_when_a_spend_fails() {
    let (path, store, _, recorded_root) = mid_block_store("cache_failed_spend");
    let keys = OrchardKeySet::from_seed(&[0x42; 32], Network::Testnet, 0)
        .expect("ZIP-32 derivation from a fixed seed");
    let wallet_id: WalletId = [0x31; 32];
    let id = SubwalletId::new(wallet_id, 0);

    // An unspent note at a position the tree doesn't hold: selectable,
    // but never witnessable. Its value covers any shielded fee.
    let mut unwitnessable = real_note(50);
    unwitnessable.value = 1_000_000_000_000_000;
    store.write().await.save_note(id, &unwitnessable).unwrap();

    let size = tree_size(&store).await;
    let sdk = Arc::new(dash_sdk::Sdk::new_mock());
    let cache = RecordedAnchorCache::new();
    let cache = cache.for_sdk(&sdk).unwrap();
    cache.insert(
        Arc::new([recorded_root].into_iter().collect()),
        cache.stamp(),
        size,
        100,
    );

    let to = PlatformAddress::P2pkh([0x22; 20]);
    let prover = CachedOrchardProver::new();
    let result = unshield(
        &sdk, &store, cache, None, wallet_id, &keys, 0, &to, 1_000, &&prover,
    )
    .await;

    let _ = std::fs::remove_file(&path);
    std::assert_matches!(
        result,
        Err(PlatformWalletError::ShieldedStoreError(_)),
        "expected the anchor-selection failure, got {result:?}"
    );
    assert!(cache.get(size).is_none());
}

#[tokio::test]
async fn should_keep_another_sdks_cached_set_when_a_spend_fails() {
    let (path, store, _, recorded_root) = mid_block_store("cache_other_sdk_failed_spend");
    let keys = OrchardKeySet::from_seed(&[0x42; 32], Network::Testnet, 0)
        .expect("ZIP-32 derivation from a fixed seed");
    let wallet_id: WalletId = [0x32; 32];
    let mut note = real_note(50);
    note.value = 1_000_000_000_000_000;
    store
        .write()
        .await
        .save_note(SubwalletId::new(wallet_id, 0), &note)
        .unwrap();

    let size = tree_size(&store).await;
    let owner = Arc::new(dash_sdk::Sdk::new_mock());
    let cache = RecordedAnchorCache::new();
    let cache = cache.for_sdk(&owner).unwrap();
    cache.insert(
        Arc::new([recorded_root].into_iter().collect()),
        cache.stamp(),
        size,
        100,
    );

    // The other mock SDK has no recorded-anchor expectation, so its
    // uncached fetch fails.
    let other = Arc::new(dash_sdk::Sdk::new_mock());
    let to = PlatformAddress::P2pkh([0x22; 20]);
    let prover = CachedOrchardProver::new();
    let result = unshield(
        &other, &store, cache, None, wallet_id, &keys, 0, &to, 1_000, &&prover,
    )
    .await;

    let _ = std::fs::remove_file(&path);
    assert!(result.is_err());
    let anchors_request = GetShieldedAnchorsRequest {
        version: Some(get_shielded_anchors_request::Version::V0(
            GetShieldedAnchorsRequestV0 {
                prove: true,
                token_id: None,
            },
        )),
    };
    // A clone shares the mock's request counts.
    let (mut owner, mut other) = ((*owner).clone(), (*other).clone());
    assert_eq!(other.mock().request_count(&anchors_request).await, 1);
    assert_eq!(owner.mock().request_count(&anchors_request).await, 0);
    assert!(cache.get(size).is_some());
}
