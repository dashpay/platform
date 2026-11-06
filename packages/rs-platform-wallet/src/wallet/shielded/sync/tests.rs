use super::{apply_scanned_nullifier_spends, balances_across, ShieldedSyncSummary};
use crate::{
    changeset::ShieldedChangeSet,
    test_support::prelude::*,
    wallet::shielded::{
        shielded_identity_account_index,
        store::{InMemoryShieldedStore, ShieldedNote, ShieldedStore, SubwalletId},
    },
};
use tokio::sync::RwLock;

#[test]
fn should_check_wallet_wide_balance_overflow() {
    let mut summary = ShieldedSyncSummary::default();
    assert_eq!(summary.balance_total().unwrap(), 0);
    summary.balances = BTreeMap::from([(0, u64::MAX - 1), (1, 1)]);
    assert_eq!(summary.balance_total().unwrap(), u64::MAX);
    summary.balances.insert(2, 1);
    assert_matches!(summary.balance_total(),
        Err(PlatformWalletError::ShieldedStoreError(message))
            if message.contains("wallet-wide shielded balance exceeds u64"));
}

#[test]
fn should_leave_identity_accounts_out_of_the_ordinary_balance() {
    let identity_account = shielded_identity_account_index(0).unwrap();
    let summary = ShieldedSyncSummary {
        balances: BTreeMap::from([(0, 100), (1, 50), (identity_account, 900)]),
        ..ShieldedSyncSummary::default()
    };
    assert_eq!(summary.ordinary_balance_total().unwrap(), 150);
    assert_eq!(summary.balance_total().unwrap(), 1_050);
}

#[test]
fn should_report_zero_ordinary_balance_for_an_empty_summary() {
    let summary = ShieldedSyncSummary::default();
    assert_eq!(summary.ordinary_balance_total().unwrap(), 0);
}

#[test]
fn should_check_ordinary_balance_overflow() {
    let identity_account = shielded_identity_account_index(0).unwrap();
    let mut summary = ShieldedSyncSummary {
        balances: BTreeMap::from([(0, u64::MAX - 1), (identity_account, u64::MAX)]),
        ..ShieldedSyncSummary::default()
    };
    assert_eq!(summary.ordinary_balance_total().unwrap(), u64::MAX - 1);
    summary.balances.insert(1, 2);
    assert_matches!(summary.ordinary_balance_total(),
        Err(PlatformWalletError::ShieldedStoreError(message))
            if message.contains("wallet-wide shielded balance exceeds u64"));
}

#[tokio::test]
async fn should_propagate_account_balance_overflow_from_sync_read() {
    let mut store = InMemoryShieldedStore::new();
    let mut note = received_note([1; 32], 0);
    note.value = u64::MAX;
    store.save_note(sub(0), &note).unwrap();
    note.nullifier = [2; 32];
    note.position = 1;
    note.value = 1;
    store.save_note(sub(0), &note).unwrap();
    let store = Arc::new(RwLock::new(store));
    let keys = fixtures::orchard_keys(&[0x42; 64], 0).viewing_keys();
    assert_matches!(balances_across(&store, &[(sub(0), keys)]).await,
        Err(PlatformWalletError::ShieldedStoreError(message))
            if message.contains("exceeds u64"));
}

fn sub(account: u32) -> SubwalletId {
    SubwalletId::new([0xCC; 32], account)
}

fn received_note(nullifier: [u8; 32], position: u64) -> ShieldedNote {
    ShieldedNote {
        position,
        cmx: [0x11; 32],
        nullifier,
        block_height: 10,
        is_spent: false,
        value: 1_000,
        note_data: vec![0u8; 115],
    }
}

#[test]
fn received_then_later_spent_note_is_marked_spent_via_scan() {
    let mut store = InMemoryShieldedStore::new();
    let id = sub(0);
    let owned_nf = [0xAB; 32];

    store.save_note(id, &received_note(owned_nf, 5)).unwrap();
    assert_eq!(store.get_unspent_notes(id).unwrap().len(), 1);

    let scanned_nullifiers = [[0x01; 32], owned_nf, [0x02; 32]];
    let mut changeset = ShieldedChangeSet::default();

    let newly_spent = apply_scanned_nullifier_spends(
        &mut store,
        &[id],
        scanned_nullifiers.iter(),
        &mut changeset,
    )
    .unwrap();

    assert_eq!(newly_spent.get(&id).copied(), Some(1));
    assert!(store.get_unspent_notes(id).unwrap().is_empty());
    let all = store.get_all_notes(id).unwrap();
    assert_eq!(all.len(), 1);
    assert!(all[0].is_spent);

    let recorded = changeset.nullifiers_spent.get(&id).unwrap();
    assert_eq!(recorded.as_slice(), &[owned_nf]);

    let mut changeset2 = ShieldedChangeSet::default();
    let again = apply_scanned_nullifier_spends(
        &mut store,
        &[id],
        scanned_nullifiers.iter(),
        &mut changeset2,
    )
    .unwrap();
    assert!(again.is_empty());
    assert!(changeset2.nullifiers_spent.is_empty());
}

#[test]
fn note_received_and_spent_in_same_scan_is_marked_spent() {
    let mut store = InMemoryShieldedStore::new();
    let id = sub(0);
    let owned_nf = [0xCD; 32];

    store.save_note(id, &received_note(owned_nf, 0)).unwrap();

    let scanned = [owned_nf];
    let mut changeset = ShieldedChangeSet::default();
    let newly_spent =
        apply_scanned_nullifier_spends(&mut store, &[id], scanned.iter(), &mut changeset).unwrap();

    assert_eq!(newly_spent.get(&id).copied(), Some(1));
    assert!(store.get_unspent_notes(id).unwrap().is_empty());
}

#[test]
fn unowned_scanned_nullifiers_are_noops() {
    let mut store = InMemoryShieldedStore::new();
    let id = sub(0);
    store.save_note(id, &received_note([0x55; 32], 0)).unwrap();

    let scanned = [[0x01; 32], [0x02; 32], [0x03; 32]];
    let mut changeset = ShieldedChangeSet::default();
    let newly_spent =
        apply_scanned_nullifier_spends(&mut store, &[id], scanned.iter(), &mut changeset).unwrap();

    assert!(newly_spent.is_empty());
    assert_eq!(store.get_unspent_notes(id).unwrap().len(), 1);
    assert!(changeset.nullifiers_spent.is_empty());
}

#[test]
fn scan_spend_detection_is_per_subwallet() {
    let mut store = InMemoryShieldedStore::new();
    let a = sub(0);
    let b = sub(1);
    let nf_a = [0xA0; 32];
    let nf_b = [0xB0; 32];
    store.save_note(a, &received_note(nf_a, 0)).unwrap();
    store.save_note(b, &received_note(nf_b, 1)).unwrap();

    let scanned = [nf_a];
    let mut changeset = ShieldedChangeSet::default();
    let newly_spent =
        apply_scanned_nullifier_spends(&mut store, &[a, b], scanned.iter(), &mut changeset)
            .unwrap();

    assert_eq!(newly_spent.get(&a).copied(), Some(1));
    assert!(!newly_spent.contains_key(&b));
    assert!(store.get_unspent_notes(a).unwrap().is_empty());
    assert_eq!(store.get_unspent_notes(b).unwrap().len(), 1);
}

/// Note at `position` worth `value` (checkpoint tests don't care about
/// nullifiers).
fn note_at(position: u64, value: u64) -> ShieldedNote {
    ShieldedNote {
        position,
        cmx: [0x22; 32],
        nullifier: [0x33; 32],
        block_height: 10,
        is_spent: false,
        value,
        note_data: vec![0u8; 115],
    }
}

/// The checkpoint carries only notes on immutable, fully-consumed chunks
/// (position strictly below the resume point); buffer-chunk notes are
/// dropped so the rescan of that chunk cannot duplicate them. Carried
/// notes (inherited from the loaded checkpoint, always below the pass's
/// start) pass through ahead of this pass's finds.
#[test]
fn foreign_scan_checkpoint_below_drops_buffer_chunk_notes() {
    let carried: std::sync::Arc<[super::ShieldedNote]> = vec![note_at(5, 100)].into();
    let new_found = vec![note_at(2047, 200), note_at(2048, 300)];

    let cp = super::foreign_scan_checkpoint_below(2048, &carried, &new_found);

    assert_eq!(cp.resume_position, 2048);
    let positions: Vec<u64> = cp.notes.iter().map(|n| n.position).collect();
    assert_eq!(
        positions,
        vec![5, 2047],
        "the note AT the resume position sits in the still-mutable buffer \
         chunk and must be re-derived next pass, not carried"
    );
}

/// When a pass finds nothing new below the resume point, the built
/// checkpoint reuses the carried allocation instead of copying it — the
/// repeated no-hit rescans of an unfunded key allocate nothing per save.
#[test]
fn foreign_scan_checkpoint_below_reuses_the_carried_allocation_when_nothing_is_new() {
    let carried: std::sync::Arc<[super::ShieldedNote]> =
        vec![note_at(5, 100), note_at(7, 200)].into();
    // The only new note sits AT the resume position (buffer chunk) and is
    // dropped, so nothing new survives the filter.
    let new_found = vec![note_at(4096, 300)];

    let cp = super::foreign_scan_checkpoint_below(4096, &carried, &new_found);

    assert_eq!(cp.resume_position, 4096);
    assert!(
        std::sync::Arc::ptr_eq(&cp.notes, &carried),
        "no new below-resume note: the checkpoint must share the carried \
         allocation, not deep-copy it"
    );
}

/// Checkpoint cache semantics: load clones without removing, save
/// replaces monotonically, and the least-recently-used entry is evicted
/// beyond the cap.
#[test]
fn foreign_scan_checkpoint_cache_load_save_and_evict() {
    let cache = super::ForeignScanCheckpointCache::default();
    let key = |i: u8| -> [u8; 32] { [0xE0 + i; 32] };
    let cp = |resume: u64| super::ForeignScanCheckpoint {
        resume_position: resume,
        notes: vec![note_at(1, 42)].into(),
    };

    // Missing key: nothing to load.
    assert!(cache.load(&key(0)).is_none());

    // Round-trip: save then load returns the entry WITHOUT removing it —
    // a caller cancelled after a load must leave the checkpoint intact
    // for the next attempt (review finding cr-4808dde4).
    cache.save(key(0), cp(2048));
    let got = cache.load(&key(0)).expect("saved checkpoint");
    assert_eq!(got.resume_position, 2048);
    assert_eq!(got.notes.len(), 1);
    assert!(
        cache.load(&key(0)).is_some(),
        "load must NOT remove the entry (cancellation between load and \
         save would otherwise destroy the resume progress)"
    );

    // Save for an existing key replaces rather than duplicates…
    cache.save(key(0), cp(4096));
    let got = cache.load(&key(0)).expect("replaced checkpoint");
    assert_eq!(got.resume_position, 4096, "farther save must win");
    // …but only monotonically: a stale writer cannot rewind progress.
    cache.save(key(0), cp(2048));
    let got = cache.load(&key(0)).expect("checkpoint after stale save");
    assert_eq!(
        got.resume_position, 4096,
        "an older resume position must never replace a newer one"
    );

    // Fill one past the cap with fresh keys: the oldest entry is evicted,
    // the rest live.
    let n = super::FOREIGN_SCAN_CHECKPOINT_CAP as u8 + 1;
    let cache = super::ForeignScanCheckpointCache::default();
    for i in 0..n {
        cache.save(key(i), cp(u64::from(i) * 2048));
    }
    assert!(
        cache.load(&key(0)).is_none(),
        "least-recently-used entry must be evicted beyond the cap"
    );
    for i in 1..n {
        assert!(
            cache.load(&key(i)).is_some(),
            "entry {i} must survive the eviction"
        );
    }
}

/// The retained-note budget (#4313 review findings d6b7be21f4a4 +
/// df7d9c0f41ab): an untrusted inviter controls how many notes decrypt
/// under a published invitation key, so a checkpoint whose note set
/// exceeds [`super::FOREIGN_SCAN_CHECKPOINT_NOTE_BUDGET`] is bounded to
/// the BUDGET HIGHEST-VALUE notes — while its resume position advances
/// normally. (The earlier refuse-whole behavior capped memory but froze
/// the resume position: with an over-budget note set below the resume
/// point, every save was refused and budget-exhausted retries rescanned
/// the same window forever.) Dropping only the LOWEST-value notes is
/// claim-lossless: selection is largest-value-first and one claim bundle
/// can spend at most `max_shielded_transition_actions` (≤ the budget)
/// notes, so the retained set dominates every selectable subset.
#[test]
fn an_over_budget_save_retains_the_highest_value_notes_and_advances() {
    let budget = super::FOREIGN_SCAN_CHECKPOINT_NOTE_BUDGET;
    let cache = super::ForeignScanCheckpointCache::default();
    let key = [0xAA; 32];

    // AT the budget: retained in full, untouched.
    let at_budget: std::sync::Arc<[super::ShieldedNote]> =
        (0..budget as u64).map(|i| note_at(i, i + 1)).collect();
    cache.save(
        key,
        super::ForeignScanCheckpoint {
            resume_position: 2048,
            notes: at_budget,
        },
    );
    let bounded = cache.load(&key).expect("a within-budget save is retained");
    assert_eq!(bounded.notes.len(), budget);

    // OVER the budget (distinct values 1..=budget+4): the save keeps the
    // budget highest-value notes, drops the dust, and ADVANCES the entry.
    let over: std::sync::Arc<[super::ShieldedNote]> =
        (0..budget as u64 + 4).map(|i| note_at(i, i + 1)).collect();
    cache.save(
        key,
        super::ForeignScanCheckpoint {
            resume_position: 4096,
            notes: over,
        },
    );
    let after = cache.load(&key).expect("the bounded save must be stored");
    assert_eq!(
        after.resume_position, 4096,
        "a bounded save must advance the resume position"
    );
    assert_eq!(
        after.notes.len(),
        budget,
        "no cached entry may ever exceed the retained-note budget"
    );
    assert!(
        after.notes.iter().all(|n| n.value >= 5),
        "the retained notes must be the highest-value ones (values 1..=4 dropped)"
    );
    let positions: Vec<u64> = after.notes.iter().map(|n| n.position).collect();
    let mut sorted = positions.clone();
    sorted.sort_unstable();
    assert_eq!(
        positions, sorted,
        "the bounded set stays in position order for the resume-chain filter"
    );

    // EQUAL values: the tie breaks deterministically toward the LOWER
    // position, so re-bounding a bounded set plus new finds equals
    // bounding the full set once (iterative top-k is merge-exact under
    // a total order).
    let ties = [0xBB; 32];
    let tied: std::sync::Arc<[super::ShieldedNote]> =
        (0..budget as u64 + 1).map(|i| note_at(i, 7)).collect();
    cache.save(
        ties,
        super::ForeignScanCheckpoint {
            resume_position: 2048,
            notes: tied,
        },
    );
    let tied_after = cache.load(&ties).expect("bounded tie save is stored");
    assert_eq!(tied_after.notes.len(), budget);
    assert!(
        tied_after.notes.iter().all(|n| n.position < budget as u64),
        "on equal value the lower position wins deterministically"
    );

    // Monotonicity is unchanged: a stale over-budget writer cannot
    // rewind an advanced entry.
    let stale: std::sync::Arc<[super::ShieldedNote]> =
        (0..budget as u64 + 4).map(|i| note_at(i, i + 1)).collect();
    cache.save(
        key,
        super::ForeignScanCheckpoint {
            resume_position: 2048,
            notes: stale,
        },
    );
    assert_eq!(
        cache.load(&key).expect("entry survives").resume_position,
        4096,
        "an older resume position must never replace a newer one"
    );
}

/// The dominance argument behind bounded retention requires the budget
/// to cover every note one claim bundle could spend: a single
/// transition holds at most `max_shielded_transition_actions` actions,
/// and each action spends at most one note. If a version bump ever
/// raises that cap past the budget, retention could drop a note a
/// wider bundle could have spent — this pin forces the budget to be
/// revisited together with the cap.
#[test]
fn checkpoint_note_budget_covers_a_full_claim_bundle() {
    let latest = dpp::version::PlatformVersion::latest();
    assert!(
        super::FOREIGN_SCAN_CHECKPOINT_NOTE_BUDGET
            >= latest.system_limits.max_shielded_transition_actions as usize,
        "FOREIGN_SCAN_CHECKPOINT_NOTE_BUDGET ({}) must cover the structural \
         action cap ({}) or bounded retention could forget a spendable note",
        super::FOREIGN_SCAN_CHECKPOINT_NOTE_BUDGET,
        latest.system_limits.max_shielded_transition_actions
    );
}

/// `load` must hand back a handle onto the CACHED allocation, not a deep
/// copy of it — the old `Vec` clone transiently doubled an entry's
/// memory while the cached original stayed live (#4313 review finding
/// d6b7be21f4a4). Two loads sharing one allocation pins the
/// representation.
#[test]
fn load_shares_the_cached_notes_allocation() {
    let cache = super::ForeignScanCheckpointCache::default();
    let key = [0xCC; 32];
    cache.save(
        key,
        super::ForeignScanCheckpoint {
            resume_position: 2048,
            notes: vec![note_at(1, 42), note_at(2, 43)].into(),
        },
    );

    let first = cache.load(&key).expect("saved checkpoint");
    let second = cache.load(&key).expect("entry survives loads");
    assert!(
        std::sync::Arc::ptr_eq(&first.notes, &second.notes),
        "load must share the cached note allocation, not deep-copy it"
    );
}

/// Chain isolation: the cache is an instance owned by ONE coordinator
/// (one network, one tree store), so the same foreign key checkpointed
/// through one coordinator must be invisible to another — a resume
/// position computed against one chain's tree can never skip a funded
/// note at an earlier position on a different chain (review findings
/// 6118148e4547 / cr-4d2aa8ce; covers two devnets that share
/// `Network::Devnet`).
#[test]
fn foreign_scan_checkpoints_do_not_cross_cache_instances() {
    let mainnet_like = super::ForeignScanCheckpointCache::default();
    let devnet_like = super::ForeignScanCheckpointCache::default();
    let key = [0xAB; 32];

    mainnet_like.save(
        key,
        super::ForeignScanCheckpoint {
            resume_position: 4096,
            notes: vec![note_at(1, 42)].into(),
        },
    );

    assert!(
        devnet_like.load(&key).is_none(),
        "a checkpoint saved through one coordinator's cache must not be \
         visible through another's"
    );
    assert_eq!(
        mainnet_like
            .load(&key)
            .expect("own checkpoint stays visible")
            .resume_position,
        4096
    );
}
