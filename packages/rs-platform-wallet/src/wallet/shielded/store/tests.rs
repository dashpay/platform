use super::*;
use crate::test_support::fixtures;
use std::collections::HashSet;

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
    assert!(!store.is_note_spent(id, &[1; 32]).unwrap());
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
            .unwrap();
    }
    let error = store.spendable_balance(id).unwrap_err();
    assert!(error.to_string().contains("exceeds u64"));

    store.mark_pending(id, &[2; 32]).unwrap();
    assert_eq!(store.spendable_balance(id).unwrap(), u64::MAX);
    assert_eq!(store.spendable_balance(test_id(1)).unwrap(), 0);
    assert_eq!(
        store
            .spendable_balance(SubwalletId::new([0xBB; 32], 0))
            .unwrap(),
        0
    );
    store.clear_pending(id, &[2; 32]).unwrap();
    assert!(store.spendable_balance(id).is_err());
    store.mark_spent(id, &[2; 32]).unwrap();
    assert_eq!(store.spendable_balance(id).unwrap(), u64::MAX);
    store.mark_spent(id, &[1; 32]).unwrap();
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

    let other = test_id(1);
    assert!(store.get_unspent_notes(other).unwrap().is_empty());
}

#[test]
fn test_mark_spent() {
    let mut store = InMemoryShieldedStore::new();
    let id = test_id(0);
    let nullifier = [3u8; 32];
    let note = ShieldedNote {
        block_height: 50,
        ..fixtures::note([1u8; 32], nullifier, 500, vec![0u8; 115])
    };
    store.save_note(id, &note).unwrap();

    assert!(store.mark_spent(id, &nullifier).unwrap());
    assert!(store.get_unspent_notes(id).unwrap().is_empty());
    let all = store.get_all_notes(id).unwrap();
    assert_eq!(all.len(), 1);
    assert!(all[0].is_spent);
    assert!(!store.mark_spent(id, &nullifier).unwrap());
}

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
    let twin = ShieldedNote {
        position: 11,
        block_height: 12,
        ..note.clone()
    };

    store.save_note(id, &note).unwrap();
    store.save_note(id, &twin).unwrap();

    assert_eq!(store.get_all_notes(id).unwrap().len(), 1);
    assert_eq!(store.spendable_balance(id).unwrap(), 1_000);

    assert!(store.mark_spent(id, &nullifier).unwrap());
    assert!(store.get_unspent_notes(id).unwrap().is_empty());
}

#[test]
fn resolving_a_nullifier_drops_the_redrive_record() {
    let mut store = InMemoryShieldedStore::new();
    let id = test_id(0);
    let n1 = [3u8; 32];
    let n2 = [4u8; 32];
    let note = ShieldedNote {
        block_height: 50,
        ..fixtures::note([1u8; 32], n1, 500, vec![0u8; 115])
    };
    store.save_note(id, &note).unwrap();
    let redrive = fixtures::redrive([9u8; 32], [8u8; 32], vec![n1, n2], vec![1, 2, 3]);

    store.mark_pending(id, &n1).unwrap();
    store.arm_redrive(id, redrive.clone()).unwrap();
    assert_eq!(store.pending_redrives(id).unwrap().len(), 1);
    assert!(store.mark_spent(id, &n1).unwrap());
    assert!(store.pending_redrives(id).unwrap().is_empty());

    store.mark_pending(id, &n2).unwrap();
    store.arm_redrive(id, redrive).unwrap();
    assert!(store.clear_pending(id, &n2).unwrap());
    assert!(store.pending_redrives(id).unwrap().is_empty());
}

#[test]
fn test_sync_state_per_subwallet() {
    let mut store = InMemoryShieldedStore::new();
    let a = test_id(0);
    let b = test_id(1);

    assert_eq!(store.last_synced_note_index(a).unwrap(), 0);
    store.set_last_synced_note_index(a, 100).unwrap();
    assert_eq!(store.last_synced_note_index(a).unwrap(), 100);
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
        ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus,
    };

    fn entry(id: u8, height: Option<u64>, status: ShieldedActivityStatus) -> ShieldedActivityEntry {
        ShieldedActivityEntry {
            block_height: height,
            status,
            created_at_ms: 0,
            note_cmxs: vec![[id; 32]],
            ..fixtures::outgoing([id; 32], ShieldedActivityKind::Sent, 1)
        }
    }

    let mut store = InMemoryShieldedStore::new();
    let id = test_id(0);

    store
        .save_activity(id, &entry(1, Some(10), ShieldedActivityStatus::Confirmed))
        .unwrap();
    store
        .save_activity(id, &entry(2, Some(20), ShieldedActivityStatus::Confirmed))
        .unwrap();
    store
        .save_activity(id, &entry(3, None, ShieldedActivityStatus::Pending))
        .unwrap();

    let page = store.get_activity(id, 0, 10).unwrap();
    assert_eq!(page.len(), 3);
    assert_eq!(page[0].id, [3u8; 32]);
    assert_eq!(page[1].id, [2u8; 32]);
    assert_eq!(page[2].id, [1u8; 32]);

    store
        .save_activity(id, &entry(1, None, ShieldedActivityStatus::Pending))
        .unwrap();
    let page = store.get_activity(id, 0, 10).unwrap();
    assert_eq!(page.len(), 3);
    assert_eq!(store.get_activity_ids(id).unwrap().len(), 3);

    let first_two = store.get_activity(id, 0, 2).unwrap();
    assert_eq!(first_two.len(), 2);
    let last_one = store.get_activity(id, 2, 10).unwrap();
    assert_eq!(last_one.len(), 1);
    assert!(store.get_activity(id, 0, 0).unwrap().is_empty());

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
    assert_eq!(store.tree_size().unwrap(), 0);

    store.append_commitment(&[3u8; 32], true).unwrap();
    assert_eq!(store.tree_size().unwrap(), 1);
}

fn note_with_nullifier(nullifier: [u8; 32]) -> ShieldedNote {
    fixtures::note([1u8; 32], nullifier, 1_000, vec![0u8; 115])
}

#[test]
fn pending_spend_with_recorded_anchor_is_retained() {
    let mut store = InMemoryShieldedStore::new();
    let id = test_id(0);
    let nullifier = [0x11; 32];
    let anchor = [0x22; 32];
    let activity_id = [0x33; 32];

    store
        .save_note(id, &note_with_nullifier(nullifier))
        .unwrap();
    assert!(store.mark_pending(id, &nullifier).unwrap());
    store
        .set_pending_spend(id, &nullifier, anchor, activity_id, Some(10))
        .unwrap();

    assert_eq!(
        store.stale_pending_spends(id).unwrap(),
        vec![(nullifier, anchor, Some(activity_id), Some(10))]
    );

    let recorded: HashSet<[u8; 32]> = [anchor].into_iter().collect();
    for (n, a, _, _) in store.stale_pending_spends(id).unwrap() {
        if !recorded.contains(&a) {
            store.clear_pending(id, &n).unwrap();
        }
    }
    assert_eq!(store.stale_pending_spends(id).unwrap().len(), 1);
    assert!(store.get_unspent_notes(id).unwrap().is_empty());
}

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
        let bytes = record(anchor_height).to_bytes().unwrap();
        let height_at = 1 + 4 + 32 + 32;
        assert_eq!(
            bytes[height_at..height_at + 8],
            anchor_height.unwrap_or(u64::MAX).to_le_bytes()
        );
        assert_eq!(
            PrivatePaymentRecord::from_bytes(&bytes),
            Some(record(anchor_height))
        );
    }
}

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
        let bytes = record(entry_hash, store_position).to_bytes().unwrap();
        assert_eq!(
            PrivatePaymentRecord::from_bytes(&bytes),
            Some(record(entry_hash, store_position))
        );
        let mut longer = bytes;
        longer.push(0);
        assert_eq!(PrivatePaymentRecord::from_bytes(&longer), None);
    }
    let mut format_3 = record(None, None).to_bytes().unwrap();
    format_3.truncate(format_3.len() - 2);
    format_3[0] = 3;
    assert_eq!(
        PrivatePaymentRecord::from_bytes(&format_3),
        Some(record(None, None))
    );
    format_3.push(0);
    assert_eq!(PrivatePaymentRecord::from_bytes(&format_3), None);
    let mut unknown_presence = record(None, None).to_bytes().unwrap();
    let at = unknown_presence.len() - 2;
    unknown_presence[at] = 2;
    assert_eq!(PrivatePaymentRecord::from_bytes(&unknown_presence), None);
}

#[test]
fn pending_spend_with_pruned_anchor_is_released() {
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

    let recorded: HashSet<[u8; 32]> = [[0xEE; 32]].into_iter().collect();
    for (n, a, _, _) in store.stale_pending_spends(id).unwrap() {
        if !recorded.contains(&a) {
            assert!(store.clear_pending(id, &n).unwrap());
        }
    }
    assert!(store.stale_pending_spends(id).unwrap().is_empty());
    let unspent = store.get_unspent_notes(id).unwrap();
    assert_eq!(unspent.len(), 1);
    assert_eq!(unspent[0].nullifier, nullifier);
}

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
    assert!(store.get_unspent_notes(id).unwrap().is_empty());

    assert!(store.clear_pending(id, &nullifier).unwrap());
    assert_eq!(store.get_unspent_notes(id).unwrap().len(), 1);
}

#[test]
fn unarmed_reservation_is_not_stale() {
    let mut store = InMemoryShieldedStore::new();
    let id = test_id(0);
    let nullifier = [0x66; 32];
    store
        .save_note(id, &note_with_nullifier(nullifier))
        .unwrap();
    store.mark_pending(id, &nullifier).unwrap();

    assert!(store.stale_pending_spends(id).unwrap().is_empty());
}

#[test]
fn account_purge_retains_wallet_wide_identity_guard_only() {
    let wallet_id = [0x81; 32];
    let id = SubwalletId::new(wallet_id, 4);
    let mut store = InMemoryShieldedStore::new();
    let identity_guard = PendingRedrive {
        attempts: 7,
        ..fixtures::redrive([0x11; 32], [0x22; 32], vec![], vec![0x33; 16])
    };
    let note_spend = PendingRedrive {
        attempts: 1,
        ..fixtures::redrive([0x44; 32], [0x55; 32], vec![[0x66; 32]], vec![0x77; 16])
    };
    store.arm_redrive(id, identity_guard.clone()).unwrap();
    store.arm_redrive(id, note_spend).unwrap();

    store.purge_subwallet(id).unwrap();

    assert_eq!(
        store.pending_redrives(id).unwrap(),
        vec![identity_guard.clone()]
    );
    assert_eq!(
        store.pending_redrives_for_wallet(wallet_id).unwrap(),
        vec![(id, identity_guard)]
    );
}

// ---- claim-lease renewal (#4313 review finding 161a517fce36) ----

fn claim_token(b: u8) -> AdmissionToken {
    AdmissionToken([b; 16])
}

/// THE BUG: without renewal a claim that outruns CLAIM_LEASE_MS is reaped,
/// so a purge sees zero live claims and proceeds to destroy state the
/// in-flight claim still needs. This is the negative control — it pins the
/// behaviour the renewal exists to prevent.
#[test]
fn an_unrenewed_lease_lapses_and_stops_holding_off_a_purge() {
    let mut store = InMemoryShieldedStore::new();
    let wallet = [0xAA; 32];
    let token = claim_token(0x01);
    let t0 = 1_000_000u64;

    assert!(store
        .begin_claim_admission(wallet, token, t0, CLAIM_LEASE_MS)
        .unwrap());
    // Still inside the lease: a purge must WAIT.
    let live = store
        .begin_destructive_admission(None, claim_token(0x99), t0 + 1, DESTRUCTIVE_BARRIER_MS)
        .unwrap();
    assert_eq!(live, 1, "a live claim must hold off a purge");
    store.end_destructive_admission(claim_token(0x99)).unwrap();

    // One millisecond past the lease, with no renewal, the claim is invisible.
    let live_after = store
        .begin_destructive_admission(
            None,
            claim_token(0x98),
            t0 + CLAIM_LEASE_MS + 1,
            DESTRUCTIVE_BARRIER_MS,
        )
        .unwrap();
    assert_eq!(
        live_after, 0,
        "an unrenewed lease lapses — this is exactly what the heartbeat prevents"
    );
}

/// THE FIX: renewing keeps the claim counted well past the original lease.
#[test]
fn a_renewed_lease_keeps_holding_off_a_purge_past_the_original_window() {
    let mut store = InMemoryShieldedStore::new();
    let wallet = [0xAA; 32];
    let token = claim_token(0x02);
    let t0 = 1_000_000u64;

    assert!(store
        .begin_claim_admission(wallet, token, t0, CLAIM_LEASE_MS)
        .unwrap());

    // Three ticks at the heartbeat interval, as the claim path does.
    let tick = CLAIM_LEASE_MS / 3;
    let mut now = t0;
    for _ in 0..3 {
        now += tick;
        assert!(
            store
                .renew_claim_admission(token, now, CLAIM_LEASE_MS)
                .unwrap(),
            "renewal must succeed while the lease is live"
        );
    }

    // Past the ORIGINAL expiry, the claim is still counted.
    assert!(now > t0 + CLAIM_LEASE_MS - tick);
    let live = store
        .begin_destructive_admission(None, claim_token(0x97), now + 1, DESTRUCTIVE_BARRIER_MS)
        .unwrap();
    assert_eq!(live, 1, "a renewed claim must still hold off a purge");
}

/// Renewal must not RESURRECT a lease that already lapsed — a purge may
/// already have counted it absent and acted on that.
#[test]
fn renewal_refuses_to_resurrect_a_lapsed_lease() {
    let mut store = InMemoryShieldedStore::new();
    let token = claim_token(0x03);
    let t0 = 1_000_000u64;
    assert!(store
        .begin_claim_admission([0xAA; 32], token, t0, CLAIM_LEASE_MS)
        .unwrap());
    assert!(
        !store
            .renew_claim_admission(token, t0 + CLAIM_LEASE_MS + 1, CLAIM_LEASE_MS)
            .unwrap(),
        "a lapsed lease must not come back"
    );
}

/// An unknown token renews nothing, rather than minting a lease.
#[test]
fn renewing_an_unknown_token_is_false_not_a_new_lease() {
    let mut store = InMemoryShieldedStore::new();
    assert!(!store
        .renew_claim_admission(claim_token(0x04), 1_000_000, CLAIM_LEASE_MS)
        .unwrap());
}

/// The in-memory store must give the SAME answer the file store's
/// `INSERT ... ON CONFLICT DO NOTHING` gives — the wallet layer branches on
/// this outcome and cannot tell the two backends apart (#4313
/// cr-9d0e1a44).
#[test]
fn only_one_claimant_acquires_an_invitations_claim_key() {
    let mut store = InMemoryShieldedStore::new();
    let wallet: WalletId = [0xAA; 32];
    let key = [0xC1; 32];
    let id = SubwalletId::new(wallet, u32::MAX);
    let winner = claim_token(0x11);
    let loser = claim_token(0x12);
    let t0 = 1_000_000u64;

    // Both hold a per-wallet lease — that is not, and never was, mutual
    // exclusion between two claimants of one invitation.
    assert!(store
        .begin_claim_admission(wallet, winner, t0, CLAIM_LEASE_MS)
        .unwrap());
    assert!(store
        .begin_claim_admission(wallet, loser, t0, CLAIM_LEASE_MS)
        .unwrap());

    assert_eq!(
        store
            .reserve_one_time_claim_key(id, key, winner, t0, CLAIM_LEASE_MS)
            .unwrap()
            .reservation,
        ClaimKeyReservation::Acquired
    );
    assert_eq!(
        store
            .reserve_one_time_claim_key(id, key, loser, t0, CLAIM_LEASE_MS)
            .unwrap()
            .reservation,
        ClaimKeyReservation::Held {
            holder: winner,
            expires_at: t0 + CLAIM_LEASE_MS,
        }
    );

    // The gate refuses the loser's record write, so the winner's row cannot
    // be replaced.
    let record = |b: u8| PendingRedrive {
        activity_id: key,
        anchor: [b; 32],
        nullifiers: vec![[b; 32]],
        st_bytes: vec![b; 8],
        attempts: 0,
        identity_index: None,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        anchor_height: None,
        spend_context: None,
    };
    assert!(store
        .arm_redrive_under_claim(id, record(0xAA), winner, t0, CLAIM_LEASE_MS)
        .unwrap());
    assert!(
        !store
            .arm_redrive_under_claim(id, record(0xBB), loser, t0, CLAIM_LEASE_MS)
            .unwrap(),
        "a claimant without the key must not be able to write this record"
    );
    let records = store.pending_redrives(id).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].st_bytes, vec![0xAA; 8]);

    // Release hands the invitation straight over; no lease-length wait —
    // and the winner's durable record comes back WITH the reservation, so
    // the new owner resumes it instead of arming a second transition over
    // it (#4313 review finding r3767229122).
    store.end_claim_admission(winner).unwrap();
    let handover = store
        .reserve_one_time_claim_key(id, key, loser, t0, CLAIM_LEASE_MS)
        .unwrap();
    assert_eq!(handover.reservation, ClaimKeyReservation::Acquired);
    assert_eq!(
        handover.pending.as_ref().map(|r| r.st_bytes.clone()),
        Some(vec![0xAA; 8]),
        "acquiring a released key must hand back the record already armed under it"
    );
}
