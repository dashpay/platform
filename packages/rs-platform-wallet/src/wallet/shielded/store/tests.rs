use super::*;

fn test_id(account: u32) -> SubwalletId {
    SubwalletId::new([0xAA; 32], account)
}

#[test]
fn should_borrow_spendable_notes_and_preserve_the_selection_filter() {
    let mut state = SubwalletState::default();
    for tag in 1..=4 {
        let mut note = note_with_nullifier([tag; 32]);
        note.value = u64::from(tag) * 100;
        state.save_note(&note);
    }
    state.mark_pending(&[2; 32]);
    state.mark_spent(&[3; 32]);

    let borrowed: Vec<_> = state.unspent_notes_iter().collect();
    assert_eq!(borrowed.len(), 2);
    assert!(std::ptr::eq(borrowed[0], &state.notes[0]));
    assert!(std::ptr::eq(borrowed[1], &state.notes[3]));
    assert_eq!(state.spendable_balance(), Some(500));
    assert_eq!(
        state
            .unspent_notes()
            .iter()
            .map(|note| note.value)
            .collect::<Vec<_>>(),
        vec![100, 400]
    );
    state.clear_pending(&[2; 32]);
    assert_eq!(state.spendable_balance(), Some(700));
}

#[test]
fn should_report_spent_state_by_nullifier() {
    let mut store = InMemoryShieldedStore::new();
    let id = test_id(0);
    store.save_note(id, &note_with_nullifier([1; 32])).unwrap();
    assert!(!store.is_note_spent(id, &[1; 32]).unwrap());
    store.mark_pending(id, &[1; 32]).unwrap();
    assert!(
        !store.is_note_spent(id, &[1; 32]).unwrap(),
        "a reservation is not a spend"
    );
    store.mark_spent(id, &[1; 32]).unwrap();
    assert!(store.is_note_spent(id, &[1; 32]).unwrap());
    assert!(!store.is_note_spent(id, &[2; 32]).unwrap());
    assert!(!store.is_note_spent(test_id(1), &[1; 32]).unwrap());
}

#[test]
fn should_keep_a_note_spent_when_a_stale_copy_is_re_saved() {
    let mut store = InMemoryShieldedStore::new();
    let id = test_id(0);
    let stale = note_with_nullifier([1; 32]);
    store.save_note(id, &stale).unwrap();
    store.mark_spent(id, &[1; 32]).unwrap();
    store.save_note(id, &stale).unwrap();
    assert!(store.is_note_spent(id, &[1; 32]).unwrap());
    assert!(store.get_unspent_notes(id).unwrap().is_empty());
}

#[test]
fn should_reject_overflowing_in_memory_spendable_balance() {
    let mut store = InMemoryShieldedStore::new();
    let id = test_id(0);
    for (tag, value) in [(1, u64::MAX), (2, 1)] {
        store
            .save_note(
                id,
                &ShieldedNote {
                    position: tag as u64,
                    cmx: [tag; 32],
                    nullifier: [tag; 32],
                    block_height: 100,
                    is_spent: false,
                    value,
                    note_data: vec![],
                },
            )
            .expect("save test note");
    }
    let error = store
        .spendable_balance(id)
        .expect_err("overflow must not wrap or panic");
    assert!(error.to_string().contains("exceeds u64"));

    // Reservations and spent notes are excluded before checked addition.
    store
        .mark_pending(id, &[2; 32])
        .expect("reserve small note");
    assert_eq!(store.spendable_balance(id).unwrap(), u64::MAX);
    assert_eq!(store.spendable_balance(test_id(1)).unwrap(), 0);
    assert_eq!(
        store
            .spendable_balance(SubwalletId::new([0xBB; 32], 0))
            .unwrap(),
        0
    );
    store
        .clear_pending(id, &[2; 32])
        .expect("release reservation");
    assert!(store.spendable_balance(id).is_err());
    store.mark_spent(id, &[2; 32]).expect("spend small note");
    assert_eq!(store.spendable_balance(id).unwrap(), u64::MAX);
    store
        .mark_spent(id, &[1; 32])
        .expect("spend remaining note");
    assert_eq!(store.spendable_balance(id).unwrap(), 0);
}

#[test]
fn test_save_and_retrieve_notes() {
    let mut store = InMemoryShieldedStore::new();
    let id = test_id(0);
    let note = ShieldedNote {
        position: 42,
        cmx: [1u8; 32],
        nullifier: [2u8; 32],
        block_height: 100,
        is_spent: false,
        value: 1000,
        note_data: vec![0u8; 115],
    };
    store.save_note(id, &note).unwrap();

    let unspent = store.get_unspent_notes(id).unwrap();
    assert_eq!(unspent.len(), 1);
    assert_eq!(unspent[0].value, 1000);
    assert_eq!(unspent[0].position, 42);

    // A different subwallet sees no notes.
    let other = test_id(1);
    assert!(store.get_unspent_notes(other).unwrap().is_empty());
}

#[test]
fn test_mark_spent() {
    let mut store = InMemoryShieldedStore::new();
    let id = test_id(0);
    let nullifier = [3u8; 32];
    let note = ShieldedNote {
        position: 0,
        cmx: [1u8; 32],
        nullifier,
        block_height: 50,
        is_spent: false,
        value: 500,
        note_data: vec![0u8; 115],
    };
    store.save_note(id, &note).unwrap();

    assert!(store.mark_spent(id, &nullifier).unwrap());
    assert!(store.get_unspent_notes(id).unwrap().is_empty());
    let all = store.get_all_notes(id).unwrap();
    assert_eq!(all.len(), 1);
    assert!(all[0].is_spent);
    // Marking again returns false (already spent).
    assert!(!store.mark_spent(id, &nullifier).unwrap());
}

/// Two notes carrying one nullifier must count once.
///
/// A nullifier is what makes a note spendable exactly once, so if two notes in a pool
/// share one, only one of them can ever be spent and the other's value is unreachable.
/// A wallet that added both to its balance would show funds it cannot move and would
/// build transitions that fail against the chain.
///
/// `save_note` keys on the nullifier and overwrites, which gives the right answer. That
/// behaviour was written to make rescanning idempotent, and its reasoning — that
/// nullifiers are unique — is exactly what does not hold here. This pins the outcome
/// rather than the reasoning, so the guarantee survives a future rescan mechanism that
/// makes the original justification obsolete.
#[test]
fn should_count_two_notes_sharing_a_nullifier_once() {
    let mut store = InMemoryShieldedStore::new();
    let id = test_id(0);
    let nullifier = [7u8; 32];
    let note = ShieldedNote {
        position: 3,
        cmx: [9u8; 32],
        nullifier,
        block_height: 10,
        is_spent: false,
        value: 1_000,
        note_data: vec![0u8; 115],
    };
    // The same note observed again at a later tree position: same commitment, same
    // nullifier, different provenance.
    let twin = ShieldedNote {
        position: 11,
        block_height: 12,
        ..note.clone()
    };

    store.save_note(id, &note).unwrap();
    store.save_note(id, &twin).unwrap();

    assert_eq!(
        store.get_all_notes(id).unwrap().len(),
        1,
        "a second note sharing a nullifier must replace the first, not join it"
    );
    assert_eq!(
        store.spendable_balance(id).unwrap(),
        1_000,
        "BALANCE INFLATION: the wallet counted both notes, but only one is spendable, \
             so it would offer the holder funds no transition can move"
    );

    // And the single entry really is the one note: spending it leaves nothing behind.
    assert!(store.mark_spent(id, &nullifier).unwrap());
    assert!(
        store.get_unspent_notes(id).unwrap().is_empty(),
        "spending the shared nullifier must leave no second note live"
    );
}

/// Resolving any of a redrive's nullifiers — landing (`mark_spent`)
/// or release (`clear_pending`) — drops the whole record: a
/// transition lands or dies atomically for all its nullifiers.
#[test]
fn resolving_a_nullifier_drops_the_redrive_record() {
    let mut store = InMemoryShieldedStore::new();
    let id = test_id(0);
    let n1 = [3u8; 32];
    let n2 = [4u8; 32];
    let note = ShieldedNote {
        position: 0,
        cmx: [1u8; 32],
        nullifier: n1,
        block_height: 50,
        is_spent: false,
        value: 500,
        note_data: vec![0u8; 115],
    };
    store.save_note(id, &note).unwrap();
    let redrive = PendingRedrive {
        activity_id: [9u8; 32],
        anchor: [8u8; 32],
        nullifiers: vec![n1, n2],
        st_bytes: vec![1, 2, 3],
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context: None,
        anchor_height: None,
    };

    // Landing path: mark_spent on one nullifier drops the record.
    store.mark_pending(id, &n1).unwrap();
    store.arm_redrive(id, redrive.clone()).unwrap();
    assert_eq!(store.pending_redrives(id).unwrap().len(), 1);
    assert!(store.mark_spent(id, &n1).unwrap());
    assert!(
        store.pending_redrives(id).unwrap().is_empty(),
        "landed spend drops its redrive record"
    );

    // Release path: clear_pending on a nullifier drops the record.
    store.mark_pending(id, &n2).unwrap();
    store.arm_redrive(id, redrive).unwrap();
    assert!(store.clear_pending(id, &n2).unwrap());
    assert!(
        store.pending_redrives(id).unwrap().is_empty(),
        "released reservation drops its redrive record"
    );
}

#[test]
fn test_sync_state_per_subwallet() {
    let mut store = InMemoryShieldedStore::new();
    let a = test_id(0);
    let b = test_id(1);

    assert_eq!(store.last_synced_note_index(a).unwrap(), 0);
    store.set_last_synced_note_index(a, 100).unwrap();
    assert_eq!(store.last_synced_note_index(a).unwrap(), 100);
    // Different subwallet still at 0.
    assert_eq!(store.last_synced_note_index(b).unwrap(), 0);
}

#[test]
fn test_commitment_tree_operations() {
    let mut store = InMemoryShieldedStore::new();
    store.append_commitment(&[1u8; 32], true).unwrap();
    store.append_commitment(&[2u8; 32], false).unwrap();
    store.checkpoint_tree(1).unwrap();
    assert_eq!(store.tree_anchor().unwrap(), [0u8; 32]);
}

#[test]
fn test_save_activity_upserts_and_paginates() {
    use super::super::activity::{
        ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection,
    };

    fn entry(id: u8, height: Option<u64>, status: ShieldedActivityStatus) -> ShieldedActivityEntry {
        ShieldedActivityEntry {
            id: [id; 32],
            kind: ShieldedActivityKind::Sent,
            direction: ShieldedDirection::Out,
            amount: 1,
            fee: None,
            counterparty: None,
            memo: None,
            block_height: height,
            status,
            created_at_ms: 0,
            min_note_position: None,
            note_cmxs: vec![[id; 32]],
            spent_nullifiers: vec![],
        }
    }

    let mut store = InMemoryShieldedStore::new();
    let id = test_id(0);

    // Two confirmed at different heights + one pending.
    store
        .save_activity(id, &entry(1, Some(10), ShieldedActivityStatus::Confirmed))
        .unwrap();
    store
        .save_activity(id, &entry(2, Some(20), ShieldedActivityStatus::Confirmed))
        .unwrap();
    store
        .save_activity(id, &entry(3, None, ShieldedActivityStatus::Pending))
        .unwrap();

    // Display order: pending first, then height desc.
    let page = store.get_activity(id, 0, 10).unwrap();
    assert_eq!(page.len(), 3);
    assert_eq!(page[0].id, [3u8; 32], "pending floats to top");
    assert_eq!(page[1].id, [2u8; 32], "height 20 before 10");
    assert_eq!(page[2].id, [1u8; 32]);

    // Upsert by id: re-saving entry 1 as Pending replaces it in place
    // (still 3 entries, but now 1 is pending and floats up).
    store
        .save_activity(id, &entry(1, None, ShieldedActivityStatus::Pending))
        .unwrap();
    let page = store.get_activity(id, 0, 10).unwrap();
    assert_eq!(page.len(), 3, "upsert by id, not append");
    assert_eq!(
        store.get_activity_ids(id).unwrap().len(),
        3,
        "still exactly three distinct ids"
    );

    // Pagination: offset/limit slice the display-sorted list.
    let first_two = store.get_activity(id, 0, 2).unwrap();
    assert_eq!(first_two.len(), 2);
    let last_one = store.get_activity(id, 2, 10).unwrap();
    assert_eq!(last_one.len(), 1);
    // limit 0 => empty page.
    assert!(store.get_activity(id, 0, 0).unwrap().is_empty());

    // Lookup by entry id.
    assert!(store
        .get_activity_by_entry_id(id, &[2u8; 32])
        .unwrap()
        .is_some());
    assert!(store
        .get_activity_by_entry_id(id, &[9u8; 32])
        .unwrap()
        .is_none());
}

#[test]
fn test_reset_commitment_tree_empties_and_reappends_from_zero() {
    let mut store = InMemoryShieldedStore::new();
    store.append_commitment(&[1u8; 32], true).unwrap();
    store.append_commitment(&[2u8; 32], true).unwrap();
    store.checkpoint_tree(2).unwrap();
    assert_eq!(store.tree_size().unwrap(), 2);

    store.reset_commitment_tree().unwrap();
    assert_eq!(
        store.tree_size().unwrap(),
        0,
        "tree_size must be 0 after reset"
    );

    // Re-append starts from position 0 again.
    store.append_commitment(&[3u8; 32], true).unwrap();
    assert_eq!(store.tree_size().unwrap(), 1);
}

/// Build a minimal unspent note carrying `nullifier`.
fn note_with_nullifier(nullifier: [u8; 32]) -> ShieldedNote {
    ShieldedNote {
        position: 0,
        cmx: [1u8; 32],
        nullifier,
        block_height: 1,
        is_spent: false,
        value: 1_000,
        note_data: vec![0u8; 115],
    }
}

/// A reservation carrying a recorded anchor surfaces via
/// `stale_pending_spends`, and the sync reconcile's release decision
/// (release iff the anchor is absent from the recorded set) must RETAIN
/// it while the anchor is still recorded — a slow-but-landing spend is
/// never freed, so its note stays out of the unspent set.
#[test]
fn pending_spend_with_recorded_anchor_is_retained() {
    use std::collections::HashSet;

    let mut store = InMemoryShieldedStore::new();
    let id = test_id(0);
    let nullifier = [0x11; 32];
    let anchor = [0x22; 32];
    let activity_id = [0x33; 32];

    store
        .save_note(id, &note_with_nullifier(nullifier))
        .unwrap();
    assert!(
        store.mark_pending(id, &nullifier).unwrap(),
        "newly reserved"
    );
    store
        .set_pending_spend(id, &nullifier, anchor, activity_id, Some(10))
        .unwrap();

    assert_eq!(
        store.stale_pending_spends(id).unwrap(),
        vec![(nullifier, anchor, Some(activity_id), Some(10))],
        "an armed reservation surfaces as an anchored (stale-checkable) spend"
    );

    // Anchor IS still recorded → retain.
    let recorded: HashSet<[u8; 32]> = [anchor].into_iter().collect();
    for (n, a, _, _) in store.stale_pending_spends(id).unwrap() {
        if !recorded.contains(&a) {
            store.clear_pending(id, &n).unwrap();
        }
    }
    assert_eq!(
        store.stale_pending_spends(id).unwrap().len(),
        1,
        "a still-recorded anchor must not be released"
    );
    assert!(
        store.get_unspent_notes(id).unwrap().is_empty(),
        "the retained note stays excluded from selection candidates"
    );
}

/// A journal record's unknown anchor height is `None` in memory and
/// `u64::MAX` only in its bytes, as format 3 keeps it; a known one reads
/// back as it was.
#[test]
fn should_keep_an_unknown_journal_anchor_height_as_none_across_its_bytes() {
    let record = |anchor_height| PrivatePaymentRecord {
        account_index: 2,
        activity_id: [0x61; 32],
        anchor: [0x62; 32],
        anchor_height,
        commitment: [0x63; 32],
        payment: PrivateContactPayment {
            sender: [0x64; 32],
            recipient: [0x65; 32],
            account_reference: 3,
        },
        nullifiers: vec![[0x66; 32]],
        entry_hash: None,
        store_position: None,
    };
    for anchor_height in [None, Some(0), Some(41)] {
        let bytes = record(anchor_height).to_bytes().expect("encodes");
        let height_at = 1 + 4 + 32 + 32;
        assert_eq!(
            bytes[height_at..height_at + 8],
            anchor_height.unwrap_or(u64::MAX).to_le_bytes(),
            "{anchor_height:?}"
        );
        assert_eq!(
            PrivatePaymentRecord::from_bytes(&bytes),
            Some(record(anchor_height)),
            "{anchor_height:?}"
        );
    }
}

/// A format 4 journal record keeps its entry's hash and its store
/// position across its bytes, each present or not; a format 3 record,
/// which kept neither, reads back with neither. A presence byte other than
/// 0 or 1, or bytes past the last field, do not read.
#[test]
fn should_keep_a_journal_record_s_entry_hash_and_position_across_its_bytes() {
    let record = |entry_hash, store_position| PrivatePaymentRecord {
        account_index: 2,
        activity_id: [0x61; 32],
        anchor: [0x62; 32],
        anchor_height: Some(41),
        commitment: [0x63; 32],
        payment: PrivateContactPayment {
            sender: [0x64; 32],
            recipient: [0x65; 32],
            account_reference: 3,
        },
        nullifiers: vec![[0x66; 32], [0x68; 32]],
        entry_hash,
        store_position,
    };
    for (entry_hash, store_position) in [
        (None, None),
        (Some([0x67; 32]), None),
        (None, Some(9)),
        (Some([0x67; 32]), Some(u64::MAX - 1)),
    ] {
        let bytes = record(entry_hash, store_position)
            .to_bytes()
            .expect("encodes");
        assert_eq!(
            PrivatePaymentRecord::from_bytes(&bytes),
            Some(record(entry_hash, store_position)),
            "{entry_hash:?} {store_position:?}"
        );
        let mut longer = bytes;
        longer.push(0);
        assert_eq!(PrivatePaymentRecord::from_bytes(&longer), None);
    }
    // Format 3: the fields up to the nullifiers.
    let mut format_3 = record(None, None).to_bytes().expect("encodes");
    format_3.truncate(format_3.len() - 2);
    format_3[0] = 3;
    assert_eq!(
        PrivatePaymentRecord::from_bytes(&format_3),
        Some(record(None, None))
    );
    format_3.push(0);
    assert_eq!(PrivatePaymentRecord::from_bytes(&format_3), None);
    let mut unknown_presence = record(None, None).to_bytes().expect("encodes");
    let at = unknown_presence.len() - 2;
    unknown_presence[at] = 2;
    assert_eq!(PrivatePaymentRecord::from_bytes(&unknown_presence), None);
}

/// The fund-safe release: once the anchor is pruned (absent from the
/// recorded set) the spend can never execute, so the reservation is
/// released and the freed note becomes spendable again.
#[test]
fn pending_spend_with_pruned_anchor_is_released() {
    use std::collections::HashSet;

    let mut store = InMemoryShieldedStore::new();
    let id = test_id(0);
    let nullifier = [0x11; 32];
    let anchor = [0x22; 32];
    let activity_id = [0x33; 32];

    store
        .save_note(id, &note_with_nullifier(nullifier))
        .unwrap();
    store.mark_pending(id, &nullifier).unwrap();
    store
        .set_pending_spend(id, &nullifier, anchor, activity_id, Some(10))
        .unwrap();
    assert!(store.get_unspent_notes(id).unwrap().is_empty());

    // Anchor is ABSENT from the recorded set (pruned) → release.
    let recorded: HashSet<[u8; 32]> = [[0xEE; 32]].into_iter().collect();
    for (n, a, _, _) in store.stale_pending_spends(id).unwrap() {
        if !recorded.contains(&a) {
            assert!(store.clear_pending(id, &n).unwrap());
        }
    }
    assert!(
        store.stale_pending_spends(id).unwrap().is_empty(),
        "a pruned-anchor reservation must be released"
    );
    let unspent = store.get_unspent_notes(id).unwrap();
    assert_eq!(unspent.len(), 1, "the freed note is spendable again");
    assert_eq!(unspent[0].nullifier, nullifier);
}

/// A reserved note is excluded from `unspent_notes` (so a concurrent
/// spend can't re-select it) and re-included once the reservation is
/// cleared.
#[test]
fn unspent_notes_excludes_pending_and_reincludes_after_clear() {
    let mut store = InMemoryShieldedStore::new();
    let id = test_id(0);
    let nullifier = [0x55; 32];
    store
        .save_note(id, &note_with_nullifier(nullifier))
        .unwrap();
    assert_eq!(store.get_unspent_notes(id).unwrap().len(), 1);

    store.mark_pending(id, &nullifier).unwrap();
    assert!(
        store.get_unspent_notes(id).unwrap().is_empty(),
        "a reserved note is excluded from selection candidates"
    );

    assert!(store.clear_pending(id, &nullifier).unwrap());
    assert_eq!(
        store.get_unspent_notes(id).unwrap().len(),
        1,
        "releasing the reservation re-includes the note"
    );
}

/// `stale_pending_spends` ignores a reservation that was `mark_pending`ed
/// but never armed with an anchor (a just-reserved, not-yet-built spend):
/// the reconcile must never release such a transient entry.
#[test]
fn unarmed_reservation_is_not_stale() {
    let mut store = InMemoryShieldedStore::new();
    let id = test_id(0);
    let nullifier = [0x66; 32];
    store
        .save_note(id, &note_with_nullifier(nullifier))
        .unwrap();
    store.mark_pending(id, &nullifier).unwrap();

    assert!(
        store.stale_pending_spends(id).unwrap().is_empty(),
        "a reservation with no recorded anchor must not surface as stale"
    );
}

#[test]
fn account_purge_retains_wallet_wide_identity_guard_only() {
    let wallet_id = [0x81; 32];
    let id = SubwalletId::new(wallet_id, 4);
    let mut store = InMemoryShieldedStore::new();
    let identity_guard = PendingRedrive {
        activity_id: [0x11; 32],
        anchor: [0x22; 32],
        nullifiers: vec![],
        st_bytes: vec![0x33; 16],
        attempts: 7,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context: None,
        anchor_height: None,
    };
    let note_spend = PendingRedrive {
        activity_id: [0x44; 32],
        anchor: [0x55; 32],
        nullifiers: vec![[0x66; 32]],
        st_bytes: vec![0x77; 16],
        attempts: 1,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context: None,
        anchor_height: None,
    };
    store.arm_redrive(id, identity_guard.clone()).unwrap();
    store.arm_redrive(id, note_spend).unwrap();

    store.purge_subwallet(id).unwrap();

    assert_eq!(
        store.pending_redrives(id).unwrap(),
        vec![identity_guard.clone()],
        "account removal must keep the unresolved identity debit but discard account spends"
    );
    assert_eq!(
        store.pending_redrives_for_wallet(wallet_id).unwrap(),
        vec![(id, identity_guard)],
        "the retained guard must remain visible to wallet-wide admission and redrive"
    );
}
