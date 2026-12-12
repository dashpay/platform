use super::*;
use crate::wallet::shielded::file_store::FileBackedShieldedStore;
use dashcore::Network;
use grovedb_commitment_tree::{ExtractedNoteCommitment, Note, NoteValue, RandomSeed, Rho};

/// Unique temp path for a test tree (no `tempfile` dev-dep).
fn temp_tree_path(tag: &str) -> std::path::PathBuf {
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
fn real_note(position: u64) -> ShieldedNote {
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
        .expect("a canonical rho exists");
    let rseed = (1u16..=u16::MAX)
        .find_map(|m| {
            let mut b = [0u8; 32];
            b[2..4].copy_from_slice(&m.to_le_bytes());
            RandomSeed::from_bytes(b, &rho).into_option()
        })
        .expect("a canonical rseed exists");

    let value = NoteValue::from_raw(100_000);
    let note = Note::from_parts(recipient, value, rho, rseed)
        .into_option()
        .expect("valid note parts");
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
        value: 100_000,
        note_data,
    }
}

/// Mid-block: the wallet's depth-0 root is not recorded, but a prior
/// block-boundary checkpoint is — the probe must select that older recorded
/// anchor (the shallowest one), never the mid-block depth-0 root Platform
/// never recorded.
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

    assert_eq!(spends.len(), 1, "the single owned note is spendable");
    assert!(
        recorded.contains(&anchor.to_bytes()),
        "the selected anchor must be a Platform-recorded root"
    );
    assert_eq!(
        anchor.to_bytes(),
        root_block2,
        "must pick the shallowest recorded checkpoint (block 2 / depth 1), not a deeper one"
    );
    assert_ne!(
        anchor.to_bytes(),
        root_depth0,
        "must NOT use the mid-block depth-0 root drive never recorded"
    );
}

/// Fully synced: the wallet's depth-0 root IS recorded, so the probe takes
/// the fast path and returns the depth-0 anchor without walking deeper.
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

    let (spends, anchor) = select_recorded_spends(&store, std::slice::from_ref(&note), &recorded)
        .expect("depth-0 root is recorded");

    let _ = std::fs::remove_file(&path);

    assert_eq!(spends.len(), 1);
    assert_eq!(
        anchor.to_bytes(),
        root_depth0,
        "the fully-synced fast path returns the depth-0 anchor"
    );
}

/// No checkpoint root is recorded: the probe exhausts every depth and
/// returns the retryable `ShieldedNoRecordedAnchor` — nothing is broadcast.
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

/// A selected note that post-dates the only recorded checkpoint. Depth 0
/// (which contains the note) isn't recorded; at depth 1 the note is not yet
/// in the tree, so the probe's early-termination fires (a deeper checkpoint
/// is older still and can't contain it) and the retryable error is returned
/// — even though a recorded anchor exists, it doesn't cover this note. This
/// pins the walk's break arm and the value-selection trade-off (a mid-block
/// wallet whose selected note is newer than every recorded checkpoint waits
/// for the next sync rather than spending).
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
