use super::*;
use std::collections::BTreeMap;

fn own_note(cmx: u8, nullifier: u8, height: u64, value: u64, spent: bool) -> ShieldedNote {
    ShieldedNote {
        position: 0,
        cmx: [cmx; 32],
        nullifier: [nullifier; 32],
        block_height: height,
        is_spent: spent,
        value,
        note_data: vec![0u8; 115],
    }
}

fn outgoing(
    cmx: u8,
    recipient: Vec<u8>,
    height: u64,
    value: u64,
    memo: Vec<u8>,
) -> ShieldedOutgoingNote {
    ShieldedOutgoingNote {
        cmx: [cmx; 32],
        recipient,
        value,
        memo,
        block_height: height,
    }
}

fn addr(b: u8) -> Vec<u8> {
    vec![b; 43]
}

// ── id / dedupe ────────────────────────────────────────────────

#[test]
fn id_is_order_independent_and_dedupes_duplicates() {
    let a = [1u8; 32];
    let b = [2u8; 32];
    let c = [3u8; 32];
    // Same set, different order → same id.
    assert_eq!(
        compute_activity_id(&[a, b, c]),
        compute_activity_id(&[c, a, b])
    );
    // A duplicated cmx doesn't change the id.
    assert_eq!(
        compute_activity_id(&[a, b]),
        compute_activity_id(&[a, b, a])
    );
    // A different set → different id.
    assert_ne!(compute_activity_id(&[a, b]), compute_activity_id(&[a, c]));
}

#[test]
fn live_entry_then_scan_of_same_cluster_yields_one_entry() {
    // Live recorder recorded a Sent for a bundle whose single visible
    // output cmx is `7`. The scan later sees the same cluster (one
    // outgoing note with cmx `7`). Because the cluster's cmx overlaps
    // the stored entry's cmx (mapped to `live_id` in `existing_cmxs`),
    // the scan produces NOTHING for it.
    let cmx = [7u8; 32];
    let live_id = compute_activity_id(&[cmx]);
    let mut existing = BTreeMap::new();
    existing.insert(cmx, live_id);

    let input = ScanDeriveInput {
        notes: vec![],
        outgoing: vec![outgoing(7, addr(0xEE), 100, 500, vec![])],
        own_addresses: vec![addr(0x01)],
    };
    let derived = derive_activity_from_scan_data(&input, &existing);
    assert!(
        derived.new_entries.is_empty(),
        "scan must not re-emit a cluster a live entry already owns"
    );
    assert_eq!(
        derived.confirmations,
        vec![(live_id, 100)],
        "...but it must report the on-chain sighting so a Pending \
             live row can be confirmed at the observed height"
    );

    // With no live entry on file, the same scan DOES produce one entry,
    // and its id equals the live id (the dedupe contract).
    let derived2 = derive_activity_from_scan_data(&input, &BTreeMap::new());
    assert_eq!(derived2.new_entries.len(), 1);
    assert_eq!(derived2.new_entries[0].id, live_id);
    assert!(derived2.confirmations.is_empty());
}

#[test]
fn same_block_merge_of_two_live_ops_confirms_both_without_new_entries() {
    // Two existing live entries own cmxs {A} and {B} respectively. A
    // later scan sees a single same-block cluster whose visible cmxs
    // are {A, B} (the documented same-block merge). The merged
    // cluster's own id `H(A∪B)` matches NEITHER live id, but overlap
    // dedupe catches both: no new (spuriously aggregate) entry, and a
    // confirmation for each overlapped id at the observed height.
    let a = [0xA1u8; 32];
    let b = [0xB2u8; 32];
    let id_a = compute_activity_id(&[a]);
    let id_b = compute_activity_id(&[b]);
    let mut existing = BTreeMap::new();
    existing.insert(a, id_a);
    existing.insert(b, id_b);

    // Cluster at height H carrying both cmxs as own received notes.
    let height = 500u64;
    let input = ScanDeriveInput {
        notes: vec![
            own_note(0xA1, 0x10, height, 1_000, false),
            own_note(0xB2, 0x11, height, 2_000, false),
        ],
        outgoing: vec![],
        own_addresses: vec![addr(0x01)],
    };
    let derived = derive_activity_from_scan_data(&input, &existing);
    assert!(
        derived.new_entries.is_empty(),
        "a same-block merge of two owned ops must not synthesize an aggregate row"
    );
    // `confirmations` carries both overlapped ids at H (BTreeSet order:
    // id_a sorts before id_b since 0xA1.. < 0xB2.. when hashed? — assert
    // membership rather than order to stay robust).
    assert_eq!(derived.confirmations.len(), 2);
    assert!(derived.confirmations.contains(&(id_a, height)));
    assert!(derived.confirmations.contains(&(id_b, height)));
}

// ── classification table (scan path) ───────────────────────────

#[test]
fn classifies_received_when_only_own_notes() {
    let input = ScanDeriveInput {
        notes: vec![own_note(0x10, 0x20, 50, 1_000, false)],
        outgoing: vec![],
        own_addresses: vec![addr(0x01)],
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].kind, ShieldedActivityKind::Received);
    assert_eq!(d[0].direction, ShieldedDirection::In);
    assert_eq!(d[0].amount, 1_000);
    // Scan-derived entries carry NO height and NO record time — the
    // note's stored height is the discovering batch's proof-anchor
    // (scan-tip) height, not an inclusion height, and there is no
    // wall-clock provenance for restored history. Both sentinels
    // are device-independent (restored-history acceptance criteria).
    assert_eq!(d[0].block_height, None);
    assert_eq!(d[0].created_at_ms, 0);
    // What they DO carry is the exact chain-order key: the received
    // note's tree position.
    assert_eq!(d[0].min_note_position, Some(0));
}

#[test]
fn classifies_sent_when_outgoing_to_external_address() {
    let memo = {
        let mut m = vec![0u8; 36];
        m[0] = 1; // kind tag
        m[4] = b'h';
        m
    };
    let input = ScanDeriveInput {
        notes: vec![],
        outgoing: vec![outgoing(0x30, addr(0xEE), 200, 750, memo.clone())],
        own_addresses: vec![addr(0x01)],
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].kind, ShieldedActivityKind::Sent);
    assert_eq!(d[0].direction, ShieldedDirection::Out);
    assert_eq!(d[0].amount, 750);
    assert_eq!(d[0].counterparty.as_deref(), Some(addr(0xEE).as_slice()));
    assert_eq!(d[0].memo, Some(memo));
}

#[test]
fn should_preserve_receipts_beside_recorded_and_reconstructed_sends() {
    let own = addr(1);
    let input = ScanDeriveInput {
        notes: vec![
            own_note(1, 11, 100, 7000, true),
            own_note(2, 12, 100, 3000, false),
            own_note_with_rho(3, 13, 100, 1900, [11; 32]),
        ],
        outgoing: vec![
            outgoing(4, addr(2), 100, 5000, vec![]),
            outgoing(3, own.clone(), 100, 1900, vec![]),
        ],
        own_addresses: vec![own],
    };
    let send_id = compute_activity_id(&[[3; 32], [4; 32]]);
    let rows = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(rows.len(), 3);
    let send = rows.iter().find(|row| row.id == send_id).unwrap();
    assert_eq!(send.kind, ShieldedActivityKind::Sent);
    assert_eq!((send.amount, send.fee), (5000, None));

    let mut existing = BTreeMap::from([([3; 32], send_id), ([4; 32], send_id)]);
    let derived = derive_activity_from_scan_data(&input, &existing);
    assert_eq!(derived.confirmations, [(send_id, 100)]);
    assert_eq!(derived.new_entries.len(), 2);
    for receipt in &derived.new_entries {
        let note = input
            .notes
            .iter()
            .find(|note| receipt.note_cmxs == [note.cmx])
            .expect("receipt note");
        assert_eq!(receipt.kind, ShieldedActivityKind::Received);
        assert_eq!(receipt.id, compute_activity_id(&[note.cmx]));
        assert_eq!(receipt.amount, note.value);
        assert!(rows.contains(receipt));
        existing.insert(note.cmx, receipt.id);
    }
    assert!(derive_activity_from_scan_data(&input, &existing)
        .new_entries
        .is_empty());
}

#[test]
fn should_exclude_padding_and_rho_linked_change_even_without_ovk_recovery() {
    let input = ScanDeriveInput {
        notes: vec![
            own_note(1, 11, 100, 7000, true),
            own_note(2, 12, 100, 0, false),
            own_note_with_rho(3, 13, 100, 1900, [11; 32]),
        ],
        ..Default::default()
    };
    let rows = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .any(|row| row.kind == ShieldedActivityKind::ShieldedSpend && row.amount == 5100));
    assert!(rows
        .iter()
        .any(|row| row.kind == ShieldedActivityKind::Received && row.amount == 7000));
}

#[test]
fn should_split_a_cached_receipt_total_only_when_all_notes_are_available() {
    let first = own_note(1, 11, 100, 7000, false);
    let second = own_note(2, 12, 100, 3000, false);
    let cmxs = vec![first.cmx, second.cmx];
    let aggregate = ShieldedActivityEntry {
        id: compute_activity_id(&cmxs),
        kind: ShieldedActivityKind::Received,
        direction: ShieldedDirection::In,
        amount: first.value + second.value,
        fee: None,
        counterparty: None,
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Confirmed,
        created_at_ms: 0,
        min_note_position: Some(0),
        note_cmxs: cmxs,
        spent_nullifiers: vec![],
    };
    let mut state = SubwalletState::default();
    state.save_note(&first);
    let snapshot = std::slice::from_ref(&aggregate);
    let partial = restore_activity(&mut state, snapshot, |_| false);
    assert!(partial.removed.is_empty() && partial.upserts.is_empty() && partial.deferred);
    assert_eq!(state.activity[&aggregate.id], aggregate);
    state.save_note(&second);
    let complete = restore_activity(&mut state, snapshot, |_| false);
    assert!(!complete.deferred);
    let retry = restore_activity(&mut state, snapshot, |_| false);
    assert_eq!(retry.removed, complete.removed);
    assert_eq!(retry.upserts, complete.upserts);
    let rows = complete.upserts;
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows.iter().map(|row| row.amount).sum::<u64>(),
        aggregate.amount
    );
    for note in &state.notes {
        assert!(rows
            .iter()
            .any(|row| row.note_cmxs == [note.cmx] && row.amount == note.value));
    }
}

#[test]
fn should_wait_for_outgoing_recovery_before_splitting_a_change_commitment_seen_twice() {
    let receipt = own_note(1, 11, 100, 7000, false);
    let change = own_note(2, 12, 100, 3000, false);
    let cmxs = vec![receipt.cmx, change.cmx, change.cmx];
    let aggregate = ShieldedActivityEntry {
        id: compute_activity_id(&cmxs),
        kind: ShieldedActivityKind::ShieldedSpend,
        direction: ShieldedDirection::SelfTransfer,
        amount: receipt.value + change.value,
        fee: None,
        counterparty: None,
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Confirmed,
        created_at_ms: 0,
        min_note_position: Some(0),
        note_cmxs: cmxs,
        spent_nullifiers: vec![],
    };
    let mut state = SubwalletState::default();
    state.save_note(&own_note(3, 13, 99, 5000, true));
    state.save_note(&receipt);
    state.save_note(&change);
    let snapshot = std::slice::from_ref(&aggregate);
    let partial = restore_activity(&mut state, snapshot, |_| true);
    assert!(partial.removed.is_empty() && partial.upserts.is_empty() && partial.deferred);
    assert_eq!(state.activity[&aggregate.id], aggregate);

    state.record_outgoing_note(&outgoing(2, addr(1), 100, change.value, vec![]));
    let complete = restore_activity(&mut state, snapshot, |_| true);
    assert!(!complete.deferred);
    assert_eq!(complete.removed, BTreeSet::from([aggregate.id]));
    assert_eq!(complete.upserts.len(), 2);
    let received: Vec<_> = complete
        .upserts
        .iter()
        .filter(|row| row.kind == ShieldedActivityKind::Received)
        .map(|row| row.amount)
        .collect();
    assert_eq!(received, [receipt.value]);
}

#[test]
fn should_keep_an_aggregate_until_its_spent_parent_is_restored() {
    let parent = own_note(3, 13, 99, 5000, true);
    let receipt = own_note(1, 11, 100, 7000, false);
    let change = own_note_with_rho(2, 12, 100, 3000, parent.nullifier);
    let cmxs = vec![receipt.cmx, change.cmx, change.cmx];
    let aggregate = ShieldedActivityEntry {
        id: compute_activity_id(&cmxs),
        kind: ShieldedActivityKind::ShieldedSpend,
        direction: ShieldedDirection::Out,
        amount: 0,
        fee: None,
        counterparty: None,
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Confirmed,
        created_at_ms: 0,
        min_note_position: Some(0),
        note_cmxs: cmxs,
        spent_nullifiers: vec![parent.nullifier],
    };
    let mut state = SubwalletState::default();
    state.save_note(&receipt);
    state.save_note(&change);
    state.record_outgoing_note(&outgoing(2, addr(1), 100, change.value, vec![]));
    let snapshot = std::slice::from_ref(&aggregate);
    let partial = restore_activity(&mut state, snapshot, |_| true);
    assert!(partial.removed.is_empty() && partial.upserts.is_empty() && partial.deferred);
    assert_eq!(state.activity.len(), 1);
    assert_eq!(state.activity[&aggregate.id], aggregate);

    state.save_note(&parent);
    let complete = restore_activity(&mut state, snapshot, |_| true);
    assert!(!complete.deferred);
    assert_eq!(complete.removed, BTreeSet::from([aggregate.id]));
    assert_eq!(complete.upserts.len(), 2);
    let received: Vec<_> = state
        .activity
        .values()
        .filter(|row| row.kind == ShieldedActivityKind::Received)
        .map(|row| row.note_cmxs.clone())
        .collect();
    assert_eq!(received, [vec![receipt.cmx]]);
    let spend = state
        .activity
        .values()
        .find(|row| row.note_cmxs.contains(&change.cmx))
        .expect("change row");
    assert_eq!(spend.kind, ShieldedActivityKind::ShieldedSpend);
    assert_eq!(spend.spent_nullifiers, [parent.nullifier]);
}

#[test]
fn should_not_split_own_change_into_a_receipt_without_spend_evidence() {
    let receipt = own_note(1, 11, 100, 7000, false);
    let change = own_note(2, 12, 100, 3000, false);
    let cmxs = vec![receipt.cmx, change.cmx, change.cmx];
    let aggregate = ShieldedActivityEntry {
        id: compute_activity_id(&cmxs),
        kind: ShieldedActivityKind::ShieldedSpend,
        direction: ShieldedDirection::SelfTransfer,
        amount: receipt.value + change.value,
        fee: None,
        counterparty: None,
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Confirmed,
        created_at_ms: 0,
        min_note_position: Some(0),
        note_cmxs: cmxs,
        spent_nullifiers: vec![],
    };
    let mut state = SubwalletState::default();
    state.save_note(&receipt);
    state.save_note(&change);
    state.record_outgoing_note(&outgoing(2, addr(1), 100, change.value, vec![]));
    let changes = restore_activity(&mut state, std::slice::from_ref(&aggregate), |_| true);
    assert_eq!(changes.removed, BTreeSet::from([aggregate.id]));
    let received: Vec<_> = state
        .activity
        .values()
        .filter(|row| row.direction == ShieldedDirection::In)
        .map(|row| (row.note_cmxs.clone(), row.amount))
        .collect();
    assert_eq!(received, [(vec![receipt.cmx], receipt.value)]);
    let own = state
        .activity
        .values()
        .find(|row| row.note_cmxs.contains(&change.cmx))
        .expect("change row");
    assert_eq!(own.kind, ShieldedActivityKind::ShieldedSpend);
    assert_eq!(own.direction, ShieldedDirection::SelfTransfer);
}

#[test]
fn should_keep_a_self_shield_as_income_when_the_legacy_row_read_it_so() {
    let receipt = own_note(1, 11, 100, 7000, false);
    let shield = own_note(2, 12, 100, 3000, false);
    let cmxs = vec![receipt.cmx, shield.cmx, shield.cmx];
    let aggregate = ShieldedActivityEntry {
        id: compute_activity_id(&cmxs),
        kind: ShieldedActivityKind::Received,
        direction: ShieldedDirection::In,
        amount: receipt.value + shield.value,
        fee: None,
        counterparty: None,
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Confirmed,
        created_at_ms: 0,
        min_note_position: Some(0),
        note_cmxs: cmxs,
        spent_nullifiers: vec![],
    };
    let mut state = SubwalletState::default();
    state.save_note(&receipt);
    state.save_note(&shield);
    state.save_note(&own_note(3, 13, 101, 500, true));
    state.record_outgoing_note(&outgoing(2, addr(1), 100, shield.value, vec![]));
    let changes = restore_activity(&mut state, std::slice::from_ref(&aggregate), |_| true);
    assert_eq!(changes.removed, BTreeSet::from([aggregate.id]));
    let mut received: Vec<_> = state
        .activity
        .values()
        .filter(|row| row.kind == ShieldedActivityKind::Received)
        .map(|row| row.amount)
        .collect();
    received.sort_unstable();
    assert_eq!(received, [shield.value, receipt.value]);
}

#[test]
fn should_defer_an_aggregate_when_a_recovered_send_has_no_row() {
    let receipt = own_note(1, 11, 100, 7000, false);
    let first = outgoing(2, addr(1), 100, 500, vec![]);
    let cmxs = vec![receipt.cmx, first.cmx];
    let aggregate = ShieldedActivityEntry {
        id: compute_activity_id(&cmxs),
        kind: ShieldedActivityKind::Sent,
        direction: ShieldedDirection::Out,
        amount: first.value,
        fee: None,
        counterparty: Some(addr(1)),
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Confirmed,
        created_at_ms: 0,
        min_note_position: Some(0),
        note_cmxs: cmxs,
        spent_nullifiers: vec![],
    };
    let mut state = SubwalletState::default();
    state.save_note(&receipt);
    state.record_outgoing_note(&first);
    state.record_outgoing_note(&outgoing(3, addr(2), 100, 600, vec![]));
    let changes = restore_activity(&mut state, std::slice::from_ref(&aggregate), |_| false);
    assert!(changes.removed.is_empty() && changes.upserts.is_empty() && changes.deferred);
    assert_eq!(state.activity[&aggregate.id], aggregate);
}

#[test]
fn should_keep_a_confirmed_aggregate_while_its_send_row_is_unconfirmed() {
    let receipt = own_note(1, 11, 100, 7000, false);
    let send = outgoing(2, addr(1), 100, 500, vec![]);
    let cmxs = vec![receipt.cmx, send.cmx];
    let aggregate = ShieldedActivityEntry {
        id: compute_activity_id(&cmxs),
        kind: ShieldedActivityKind::Sent,
        direction: ShieldedDirection::Out,
        amount: send.value,
        fee: None,
        counterparty: Some(addr(1)),
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Confirmed,
        created_at_ms: 0,
        min_note_position: Some(0),
        note_cmxs: cmxs,
        spent_nullifiers: vec![],
    };
    let live = ShieldedActivityEntry {
        id: compute_activity_id(&[send.cmx]),
        note_cmxs: vec![send.cmx],
        created_at_ms: 123,
        status: ShieldedActivityStatus::Failed,
        ..aggregate.clone()
    };
    for (status, splits) in [
        (ShieldedActivityStatus::Failed, false),
        (ShieldedActivityStatus::Pending, false),
        (ShieldedActivityStatus::Confirmed, true),
    ] {
        let owned = ShieldedActivityEntry {
            status,
            ..live.clone()
        };
        let mut state = SubwalletState::default();
        state.save_note(&receipt);
        state.record_outgoing_note(&send);
        let snapshot = [aggregate.clone(), owned.clone()];
        let changes = restore_activity(&mut state, &snapshot, |_| false);
        assert_eq!(changes.removed.contains(&aggregate.id), splits);
        assert_eq!(changes.deferred, !splits);
        assert_eq!(state.activity[&owned.id], owned);
    }
}

#[test]
fn should_defer_an_aggregate_whose_later_cluster_has_an_unconfirmed_owner() {
    let receipt = own_note(1, 11, 100, 7000, false);
    let first = outgoing(2, addr(1), 100, 500, vec![]);
    let second = outgoing(3, addr(2), 100, 600, vec![]);
    let cmxs = vec![receipt.cmx, first.cmx, second.cmx];
    let aggregate = ShieldedActivityEntry {
        id: compute_activity_id(&cmxs),
        kind: ShieldedActivityKind::Sent,
        direction: ShieldedDirection::Out,
        amount: 1100,
        fee: None,
        counterparty: Some(addr(1)),
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Confirmed,
        created_at_ms: 0,
        min_note_position: Some(0),
        note_cmxs: cmxs,
        spent_nullifiers: vec![],
    };
    let live = |cmx: [u8; 32], status| ShieldedActivityEntry {
        id: compute_activity_id(&[cmx]),
        note_cmxs: vec![cmx],
        created_at_ms: 123,
        status,
        ..aggregate.clone()
    };
    let mut state = SubwalletState::default();
    state.save_note(&receipt);
    state.record_outgoing_note(&first);
    state.record_outgoing_note(&second);
    let snapshot = [
        aggregate.clone(),
        live(first.cmx, ShieldedActivityStatus::Confirmed),
        live(receipt.cmx, ShieldedActivityStatus::Pending),
    ];
    let changes = restore_activity(&mut state, &snapshot, |_| false);
    assert!(changes.removed.is_empty() && changes.upserts.is_empty());
    assert!(changes.deferred);
    assert_eq!(state.activity[&aggregate.id], aggregate);
}

#[test]
fn should_keep_an_aggregate_while_another_row_owns_part_of_a_send() {
    let receipt = own_note(1, 11, 100, 7000, false);
    let first = outgoing(2, addr(1), 100, 500, vec![]);
    let second = outgoing(3, addr(2), 100, 600, vec![]);
    let cmxs = vec![receipt.cmx, first.cmx, second.cmx];
    let aggregate = ShieldedActivityEntry {
        id: compute_activity_id(&cmxs),
        kind: ShieldedActivityKind::Sent,
        direction: ShieldedDirection::Out,
        amount: 1100,
        fee: None,
        counterparty: Some(addr(1)),
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Confirmed,
        created_at_ms: 0,
        min_note_position: Some(0),
        note_cmxs: cmxs,
        spent_nullifiers: vec![],
    };
    let live = |sends: &[&ShieldedOutgoingNote]| {
        let cmxs: Vec<_> = sends.iter().map(|send| send.cmx).collect();
        ShieldedActivityEntry {
            id: compute_activity_id(&cmxs),
            note_cmxs: cmxs,
            created_at_ms: 123,
            block_height: Some(99),
            ..aggregate.clone()
        }
    };
    for (owned, splits) in [(live(&[&first]), false), (live(&[&first, &second]), true)] {
        let mut state = SubwalletState::default();
        state.save_note(&receipt);
        state.record_outgoing_note(&first);
        state.record_outgoing_note(&second);
        let snapshot = [aggregate.clone(), owned.clone()];
        let changes = restore_activity(&mut state, &snapshot, |_| false);
        assert_eq!(changes.removed.contains(&aggregate.id), splits);
        assert_eq!(state.activity.contains_key(&aggregate.id), !splits);
        assert_eq!(state.activity[&owned.id], owned);
        if splits {
            assert_eq!(changes.upserts.len(), 1);
            assert_eq!(changes.upserts[0].note_cmxs, [receipt.cmx]);
        } else {
            assert!(changes.upserts.is_empty());
        }
    }
}

#[test]
fn should_preserve_a_new_receipt_at_an_already_seen_height() {
    let input = ScanDeriveInput {
        notes: vec![
            own_note(1, 11, 100, 7000, false),
            own_note(2, 12, 100, 3000, false),
        ],
        ..Default::default()
    };
    let first = compute_activity_id(&[[1; 32]]);
    let derived = derive_activity_from_scan_data(&input, &BTreeMap::from([([1; 32], first)]));
    assert_eq!(derived.confirmations, [(first, 100)]);
    assert_eq!(derived.new_entries.len(), 1);
    assert_eq!(derived.new_entries[0].amount, 3000);
    assert_eq!(derived.new_entries[0].id, compute_activity_id(&[[2; 32]]));
    let existing = BTreeMap::from([([1; 32], first), ([2; 32], first)]);
    let both = derive_activity_from_scan_data(&input, &existing);
    assert!(both.new_entries.is_empty());
    assert_eq!(both.confirmations, [(first, 100)]);
}

#[test]
fn sent_with_own_change_in_same_cluster_excludes_change_from_amount() {
    // A send that also produced an own change note at the same height:
    // the change receipt must NOT inflate the amount, and the cluster
    // classifies as Sent (not Received).
    let input = ScanDeriveInput {
        notes: vec![own_note(0x40, 0x41, 300, 9_999, false)], // change
        outgoing: vec![
            outgoing(0x42, addr(0xEE), 300, 600, vec![]),
            outgoing(0x40, addr(0x01), 300, 9_999, vec![]),
        ],
        own_addresses: vec![addr(0x01)],
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].kind, ShieldedActivityKind::Sent);
    assert_eq!(d[0].amount, 600, "amount is the payment, not the change");
}

#[test]
fn self_change_only_cluster_is_shielded_spend() {
    // An outgoing note paying one of our OWN addresses, nothing else,
    // in a wallet that HAS spent notes: a spend whose output is all
    // self-change → residual ShieldedSpend. (In a never-spent wallet
    // the same shape collapses to Received — see
    // `self_pay_in_never_spent_wallet_is_received`.)
    let own = addr(0x01);
    let spent_elsewhere = own_note(9, 0x99, 5, 7_000, true);
    let input = ScanDeriveInput {
        notes: vec![spent_elsewhere],
        outgoing: vec![outgoing(0x50, own.clone(), 400, 0, vec![])],
        own_addresses: vec![own],
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    let e = d
        .iter()
        .find(|e| e.kind == ShieldedActivityKind::ShieldedSpend)
        .expect("self-change cluster entry");
    assert_eq!(e.direction, ShieldedDirection::SelfTransfer);
    assert!(e.fee.is_none());
}

// ── zero-value filler / memo exclusion ─────────────────────────

#[test]
fn zero_memo_is_not_attached() {
    let input = ScanDeriveInput {
        notes: vec![],
        outgoing: vec![outgoing(0x60, addr(0xEE), 100, 500, vec![0u8; 36])],
        own_addresses: vec![addr(0x01)],
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(d.len(), 1);
    assert!(d[0].memo.is_none(), "an all-zero memo must surface as None");
}

#[test]
fn empty_cluster_visible_set_is_skipped() {
    // No notes, no outgoing → no clusters → no entries.
    let input = ScanDeriveInput::default();
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert!(d.is_empty());
}

// ── backfill over existing store (multiple heights) ────────────

#[test]
fn backfill_over_existing_notes_produces_one_entry_per_cluster() {
    // A wallet that upgraded with existing state: receives at h=10,
    // a send at h=20. Backfill (existing_ids empty) yields exactly two
    // entries, one per height cluster.
    let input = ScanDeriveInput {
        notes: vec![own_note(0x70, 0x71, 10, 2_000, false)],
        outgoing: vec![outgoing(0x72, addr(0xEE), 20, 800, vec![])],
        own_addresses: vec![addr(0x01)],
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(d.len(), 2);
    // One entry per batch cluster; both carry the honest unknown
    // sentinels (no inclusion height / record time is recoverable).
    let sent = d
        .iter()
        .find(|e| e.kind == ShieldedActivityKind::Sent)
        .expect("send cluster entry");
    let received = d
        .iter()
        .find(|e| e.kind == ShieldedActivityKind::Received)
        .expect("receive cluster entry");
    assert_eq!(sent.block_height, None);
    assert_eq!(received.block_height, None);
    assert_eq!(sent.created_at_ms, 0);
    assert_eq!(received.created_at_ms, 0);
}

#[test]
fn backfill_skips_clusters_already_recorded() {
    // h=10 already has a live entry; only h=20 should be derived.
    let input = ScanDeriveInput {
        notes: vec![own_note(0x70, 0x71, 10, 2_000, false)],
        outgoing: vec![outgoing(0x72, addr(0xEE), 20, 800, vec![])],
        own_addresses: vec![addr(0x01)],
    };
    let live_id = compute_activity_id(&[[0x70u8; 32]]);
    let mut existing = BTreeMap::new();
    existing.insert([0x70u8; 32], live_id);
    let d = derive_activity_from_scan_data(&input, &existing);
    assert_eq!(d.new_entries.len(), 1);
    assert_eq!(d.new_entries[0].kind, ShieldedActivityKind::Sent);
    assert_eq!(
        d.confirmations,
        vec![(live_id, 10)],
        "clusters overlapping an existing entry's cmxs must be reported \
             as on-chain sightings with their observed height (the \
             Pending->Confirmed promise the ambiguous post-broadcast paths \
             rely on)"
    );
}

// ── ordering ───────────────────────────────────────────────────

#[test]
fn display_sort_floats_pendings_then_height_desc() {
    let mk = |height: Option<u64>, created: u64, id: u8| ShieldedActivityEntry {
        id: [id; 32],
        kind: ShieldedActivityKind::Sent,
        direction: ShieldedDirection::Out,
        amount: 1,
        fee: None,
        counterparty: None,
        memo: None,
        block_height: height,
        status: if height.is_none() {
            ShieldedActivityStatus::Pending
        } else {
            ShieldedActivityStatus::Confirmed
        },
        created_at_ms: created,
        min_note_position: None,
        note_cmxs: vec![[id; 32]],
        spent_nullifiers: vec![],
    };
    // A live success: Confirmed but the scan hasn't backfilled the
    // height yet. Must NOT land in the pending band (status is the
    // discriminator), but sorts above heighted settled rows.
    let mut confirmed_no_height = mk(None, 4, 5);
    confirmed_no_height.status = ShieldedActivityStatus::Confirmed;

    let mut v = vec![
        mk(Some(100), 1, 1),
        mk(None, 5, 2), // pending — must float to top
        mk(Some(300), 2, 3),
        mk(Some(200), 3, 4),
        confirmed_no_height,
    ];
    sort_activity_for_display(&mut v);
    assert_eq!(v[0].status, ShieldedActivityStatus::Pending);
    assert_eq!(v[0].block_height, None, "pending floats to top");
    assert_eq!(
        (v[1].status, v[1].block_height),
        (ShieldedActivityStatus::Confirmed, None),
        "confirmed-without-height sorts at the top of the settled band, not as pending"
    );
    assert_eq!(v[2].block_height, Some(300));
    assert_eq!(v[3].block_height, Some(200));
    assert_eq!(v[4].block_height, Some(100));
}

/// Scan-derived restored rows (no height AND no record time) must
/// sink below every dated/heighted row: unknown age must never read
/// as "newest". Within the band they order by `min_note_position`
/// descending — tree positions are exact chain order — so restored
/// history reads newest-first like the rest of the list, and
/// identically on every device restoring the same wallet.
#[test]
fn display_sort_sinks_unknown_age_scan_derived_rows_in_chain_order() {
    let mk =
        |height: Option<u64>, created: u64, position: Option<u64>, id: u8| ShieldedActivityEntry {
            id: [id; 32],
            kind: ShieldedActivityKind::Sent,
            direction: ShieldedDirection::Out,
            amount: 1,
            fee: None,
            counterparty: None,
            memo: None,
            block_height: height,
            status: ShieldedActivityStatus::Confirmed,
            created_at_ms: created,
            min_note_position: position,
            note_cmxs: vec![[id; 32]],
            spent_nullifiers: vec![],
        };
    let mut v = vec![
        // Scan-derived rows with positions deliberately out of id
        // order: id 9 holds the EARLIER position, so chain order
        // (position desc) must place id 2 first — proving the sort
        // keys on position, not id.
        mk(None, 0, Some(7), 9),
        mk(Some(100), 1, None, 1), // settled
        mk(None, 0, Some(41), 2),  // scan-derived, later in chain
        mk(None, 0, None, 6),      // scan-derived, position-less (send-only cluster)
        mk(None, 5, None, 3),      // fresh live success, height not yet backfilled
    ];
    sort_activity_for_display(&mut v);
    assert_eq!(
        (v[0].block_height, v[0].created_at_ms),
        (None, 5),
        "fresh live success stays on top of the settled bands"
    );
    assert_eq!(v[1].block_height, Some(100));
    assert_eq!(
        (v[2].id[0], v[3].id[0], v[4].id[0]),
        (2, 9, 6),
        "unknown-age rows sink to the bottom in chain order (position \
             desc), position-less rows last"
    );
}

/// The restored-history determinism criterion: deriving the same
/// wallet data twice (two devices restoring the same seed) must
/// produce byte-identical entries — same ids, same (absent) heights,
/// same (unknown) timestamps — with no scan-moment dependence.
#[test]
fn scan_derivation_is_deterministic_across_devices() {
    let input = ScanDeriveInput {
        notes: vec![own_note(0x70, 0x71, 10, 2_000, false)],
        outgoing: vec![outgoing(0x72, addr(0xEE), 20, 800, vec![])],
        own_addresses: vec![addr(0x01)],
    };
    let device_a = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    // "Second device": same persisted chain data, different scan
    // moment — nothing in the derivation may read a clock.
    let device_b = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(device_a, device_b);
    for e in &device_a {
        assert_eq!(e.block_height, None);
        assert_eq!(e.created_at_ms, 0);
    }
}

/// The identity the identity-bearing fixtures carry.
const FIXTURE_IDENTITY: [u8; 32] = [0x5A; 32];

/// Every kind with the tag hosts have stored for it, written out as
/// literals: the tags are persisted, so the table is the record of what
/// each stored byte means, not something to derive from `tag()`. A token
/// unshield is listed with and without its identity; both store tag 12.
///
/// The `match` below has no wildcard arm, so adding a kind to the enum
/// stops this compiling: it is a reminder to add the kind's row here,
/// not a guarantee that the row was added. What does enforce it is
/// `should_read_every_stored_tag_as_the_kind_it_was_written_for`, which
/// fails for a tag the decoder knows and this table does not list.
fn stored_kinds() -> Vec<(u8, ShieldedActivityKind)> {
    let identity_id = FIXTURE_IDENTITY;
    let kinds = vec![
        (0, ShieldedActivityKind::Shield),
        (1, ShieldedActivityKind::ShieldFromAssetLock),
        (2, ShieldedActivityKind::Received),
        (3, ShieldedActivityKind::Sent),
        (4, ShieldedActivityKind::Unshield),
        (5, ShieldedActivityKind::Withdrawal),
        (6, ShieldedActivityKind::IdentityCreate { identity_id }),
        (7, ShieldedActivityKind::ShieldedSpend),
        (8, ShieldedActivityKind::ShieldFromIdentity { identity_id }),
        (9, ShieldedActivityKind::IdentityTopUp { identity_id }),
        (10, ShieldedActivityKind::TokenPurchase),
        (11, ShieldedActivityKind::TokenShieldedTransfer),
        (
            12,
            ShieldedActivityKind::TokenUnshield {
                identity_id: Some(identity_id),
            },
        ),
        (
            12,
            ShieldedActivityKind::TokenUnshield { identity_id: None },
        ),
        (13, ShieldedActivityKind::PrivateDocumentCreate),
        (14, ShieldedActivityKind::PrivateContactRequest),
    ];
    for (_, kind) in &kinds {
        match kind {
            ShieldedActivityKind::Shield
            | ShieldedActivityKind::ShieldFromAssetLock
            | ShieldedActivityKind::Received
            | ShieldedActivityKind::Sent
            | ShieldedActivityKind::Unshield
            | ShieldedActivityKind::Withdrawal
            | ShieldedActivityKind::IdentityCreate { .. }
            | ShieldedActivityKind::ShieldFromIdentity { .. }
            | ShieldedActivityKind::IdentityTopUp { .. }
            | ShieldedActivityKind::ShieldedSpend
            | ShieldedActivityKind::TokenPurchase
            | ShieldedActivityKind::TokenShieldedTransfer
            | ShieldedActivityKind::TokenUnshield { .. }
            | ShieldedActivityKind::PrivateDocumentCreate
            | ShieldedActivityKind::PrivateContactRequest => {}
        }
    }
    kinds
}

/// The identity a kind carries and whether it carries one, as a host
/// stores them beside the tag.
fn stored_identity(kind: &ShieldedActivityKind) -> ([u8; 32], bool) {
    match kind {
        ShieldedActivityKind::IdentityCreate { identity_id }
        | ShieldedActivityKind::ShieldFromIdentity { identity_id }
        | ShieldedActivityKind::IdentityTopUp { identity_id }
        | ShieldedActivityKind::TokenUnshield {
            identity_id: Some(identity_id),
        } => (*identity_id, true),
        _ => ([0u8; 32], false),
    }
}

/// Each kind writes the tag hosts already store for it: a kind that
/// changed its tag, or two that swapped theirs, would hand existing rows
/// back as another operation.
#[test]
fn should_write_the_stored_tag_of_every_kind() {
    for (stored_tag, kind) in stored_kinds() {
        assert_eq!(kind.tag(), stored_tag, "{kind:?}");
    }
}

/// Every one of the 256 possible stored bytes reads as the kind it was
/// written for. A tag the table lists reads as that kind, so a row a host
/// hands back keeps its kind and a status change does not store the
/// residual kind over it. A tag the table does not list reads as the
/// residual kind instead of being dropped; a decoder that knows a tag the
/// table does not list fails here until the table lists it.
#[test]
fn should_read_every_stored_tag_as_the_kind_it_was_written_for() {
    let stored = stored_kinds();
    for (stored_tag, kind) in &stored {
        let (identity_id, has_identity) = stored_identity(kind);
        assert_eq!(
            &ShieldedActivityKind::from_tag(*stored_tag, identity_id, has_identity),
            kind,
            "tag {stored_tag}"
        );
    }
    for tag in 0..=u8::MAX {
        if stored.iter().any(|(stored_tag, _)| *stored_tag == tag) {
            continue;
        }
        for has_identity in [false, true] {
            assert_eq!(
                ShieldedActivityKind::from_tag(tag, FIXTURE_IDENTITY, has_identity),
                ShieldedActivityKind::ShieldedSpend,
                "tag {tag} has no row in the table"
            );
        }
    }
}

/// A token unshield stored without its identity does not take the bytes
/// in the identity field, which a host leaves all-zero.
#[test]
fn should_read_a_token_unshield_without_an_identity_as_recipient_unknown() {
    assert_eq!(
        ShieldedActivityKind::from_tag(12, [9u8; 32], false),
        ShieldedActivityKind::TokenUnshield { identity_id: None }
    );
}

// ── rho linkage (restore-path spend identification) ───────────

/// Build a note whose `note_data` carries `rho` at the documented
/// offset (recipient(43) || value(8) || rho(32) || rseed(32)).
fn own_note_with_rho(
    cmx: u8,
    nullifier: u8,
    height: u64,
    value: u64,
    rho: [u8; 32],
) -> ShieldedNote {
    let mut data = vec![0u8; 115];
    data[51..83].copy_from_slice(&rho);
    ShieldedNote {
        position: 0,
        cmx: [cmx; 32],
        nullifier: [nullifier; 32],
        block_height: height,
        is_spent: false,
        value,
        note_data: data,
    }
}

#[test]
fn rho_linked_change_classifies_as_spend_with_exact_amount() {
    // Spent note (0.4979) at h13; its spender's change (0.3979) lands
    // at h113 with rho == the spent note's nullifier. The change also
    // appears as a self-pay OVK note (same cmx) — the exact shape a
    // restored wallet sees after an unshield / identity-create.
    let own = addr(0xAA);
    let spent = own_note(1, 7, 13, 49_787_148_800, true);
    let change = own_note_with_rho(2, 8, 113, 39_787_148_800, [7u8; 32]);
    let input = ScanDeriveInput {
        notes: vec![spent, change],
        outgoing: vec![outgoing(2, own.clone(), 113, 39_787_148_800, vec![0u8; 36])],
        own_addresses: vec![own],
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    let spend = d
        .iter()
        .find(|e| e.kind == ShieldedActivityKind::ShieldedSpend)
        .expect("spend cluster entry");
    assert_eq!(spend.direction, ShieldedDirection::Out);
    assert_eq!(
        spend.amount, 10_000_000_000,
        "amount must be spent − change (value that left the pool)"
    );
    assert_eq!(spend.spent_nullifiers, vec![[7u8; 32]]);
}

#[test]
fn should_not_count_an_unshield_in_the_same_batch_as_a_send_fee() {
    let own = addr(1);
    let input = ScanDeriveInput {
        notes: vec![
            own_note(1, 11, 10, 7_000, true),
            own_note(2, 12, 10, 20_000, true),
            own_note_with_rho(3, 13, 20, 1_900, [11; 32]),
            own_note_with_rho(4, 14, 20, 4_900, [12; 32]),
        ],
        outgoing: vec![
            outgoing(5, addr(2), 20, 5_000, vec![]),
            outgoing(3, own.clone(), 20, 1_900, vec![]),
            outgoing(4, own.clone(), 20, 4_900, vec![]),
        ],
        own_addresses: vec![own],
    };
    let rows = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    let sent = rows
        .iter()
        .find(|row| row.kind == ShieldedActivityKind::Sent)
        .unwrap();
    assert_eq!(sent.amount, 5_000);
    assert_eq!(sent.fee, None);

    let mut cached = sent.clone();
    cached.fee = Some(15_200);
    let mut state = SubwalletState {
        notes: input.notes,
        outgoing_notes: input.outgoing,
        ..Default::default()
    };
    let changes = restore_activity(&mut state, &[cached], |recipient| {
        is_own_recipient(recipient, &input.own_addresses)
    });
    assert_eq!(state.activity.get(&sent.id), Some(sent));
    assert_eq!(changes.upserts.as_slice(), std::slice::from_ref(sent));
}

#[test]
fn should_recover_the_spent_note_but_not_assume_a_payment_fee_from_rho() {
    let own = addr(0xAA);
    let foreign = addr(0xBB);
    let spent = own_note(1, 7, 10, 50_000_000_000, true);
    let change = own_note_with_rho(2, 8, 20, 39_900_000_000, [7u8; 32]);
    let input = ScanDeriveInput {
        notes: vec![spent, change],
        outgoing: vec![
            outgoing(3, foreign.clone(), 20, 10_000_000_000, vec![0u8; 36]),
            outgoing(2, own.clone(), 20, 39_900_000_000, vec![0u8; 36]),
        ],
        own_addresses: vec![own],
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    let sent = d
        .iter()
        .find(|e| e.kind == ShieldedActivityKind::Sent)
        .expect("send cluster entry");
    assert_eq!(sent.amount, 10_000_000_000);
    assert_eq!(sent.spent_nullifiers, [[7; 32]]);
    assert_eq!(sent.fee, None);
    assert_eq!(sent.counterparty.as_deref(), Some(foreign.as_slice()));
}

#[test]
fn unlinked_self_pay_is_self_transfer_when_wallet_has_spends() {
    // Self-pay cluster with no rho link in a wallet that HAS spent
    // notes: either a shield-to-self or change whose output landed in
    // a different action than the real spend (the ~50% shuffle miss).
    // Must NOT surface as `Received` — that would show a spend as
    // money arriving.
    let own = addr(0xAA);
    let spent_elsewhere = own_note(9, 0x99, 5, 7_000, true);
    let note = own_note(1, 7, 30, 1_000_000, false);
    let input = ScanDeriveInput {
        notes: vec![spent_elsewhere, note],
        outgoing: vec![outgoing(1, own.clone(), 30, 1_000_000, vec![0u8; 36])],
        own_addresses: vec![own],
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    let e = d
        .iter()
        .find(|e| e.kind == ShieldedActivityKind::ShieldedSpend)
        .expect("self-pay cluster entry");
    assert_eq!(e.direction, ShieldedDirection::SelfTransfer);
    assert_eq!(e.amount, 1_000_000);
}

#[test]
fn self_pay_in_never_spent_wallet_is_received() {
    // The same self-pay shape in a subwallet with ZERO spent notes:
    // change-from-spend is impossible, so it is necessarily a shield
    // to self and must read as inbound value, not a self-transfer.
    let own = addr(0xAA);
    let note = own_note(1, 7, 30, 1_000_000, false);
    let input = ScanDeriveInput {
        notes: vec![note],
        outgoing: vec![outgoing(1, own.clone(), 30, 1_000_000, vec![0u8; 36])],
        own_addresses: vec![own],
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].kind, ShieldedActivityKind::Received);
    assert_eq!(d[0].direction, ShieldedDirection::In);
    assert_eq!(d[0].amount, 1_000_000);
}

#[test]
fn third_party_receive_stays_received() {
    // A true receive: own new note with NO OVK pairing at all (we
    // never hold the sender's OVK). `Received` is reliable here.
    let own = addr(0xAA);
    let note = own_note(1, 7, 40, 5_000_000_000, false);
    let input = ScanDeriveInput {
        notes: vec![note],
        outgoing: vec![],
        own_addresses: vec![own],
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].kind, ShieldedActivityKind::Received);
    assert_eq!(d[0].direction, ShieldedDirection::In);
    assert_eq!(d[0].amount, 5_000_000_000);
}
