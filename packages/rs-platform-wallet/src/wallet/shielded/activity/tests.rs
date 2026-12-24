use super::*;
use crate::test_support::fixtures;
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

#[test]
fn id_is_order_independent_and_dedupes_duplicates() {
    let a = [1u8; 32];
    let b = [2u8; 32];
    let c = [3u8; 32];
    assert_eq!(
        compute_activity_id(&[a, b, c]),
        compute_activity_id(&[c, a, b])
    );
    assert_eq!(
        compute_activity_id(&[a, b]),
        compute_activity_id(&[a, b, a])
    );
    assert_ne!(compute_activity_id(&[a, b]), compute_activity_id(&[a, c]));
}

#[test]
fn live_entry_then_scan_of_same_cluster_yields_one_entry() {
    let cmx = [7u8; 32];
    let live_id = compute_activity_id(&[cmx]);
    let mut existing = BTreeMap::new();
    existing.insert(cmx, live_id);

    let input = ScanDeriveInput {
        notes: vec![],
        outgoing: vec![outgoing(7, addr(0xEE), 100, 500, vec![])],
        own_addresses: vec![addr(0x01)],
        ..Default::default()
    };
    let derived = derive_activity_from_scan_data(&input, &existing);
    assert!(derived.new_entries.is_empty());
    assert_eq!(derived.confirmations, vec![(live_id, 100)]);

    let derived2 = derive_activity_from_scan_data(&input, &BTreeMap::new());
    assert_eq!(derived2.new_entries.len(), 1);
    assert_eq!(derived2.new_entries[0].id, live_id);
    assert!(derived2.confirmations.is_empty());
}

#[test]
fn same_block_merge_of_two_live_ops_confirms_both_without_new_entries() {
    let a = [0xA1u8; 32];
    let b = [0xB2u8; 32];
    let id_a = compute_activity_id(&[a]);
    let id_b = compute_activity_id(&[b]);
    let mut existing = BTreeMap::new();
    existing.insert(a, id_a);
    existing.insert(b, id_b);

    let height = 500u64;
    let input = ScanDeriveInput {
        notes: vec![
            own_note(0xA1, 0x10, height, 1_000, false),
            own_note(0xB2, 0x11, height, 2_000, false),
        ],
        outgoing: vec![],
        own_addresses: vec![addr(0x01)],
        ..Default::default()
    };
    let derived = derive_activity_from_scan_data(&input, &existing);
    assert!(derived.new_entries.is_empty());
    assert_eq!(derived.confirmations.len(), 2);
    assert!(derived.confirmations.contains(&(id_a, height)));
    assert!(derived.confirmations.contains(&(id_b, height)));
}

#[test]
fn classifies_received_when_only_own_notes() {
    let input = ScanDeriveInput {
        notes: vec![own_note(0x10, 0x20, 50, 1_000, false)],
        outgoing: vec![],
        own_addresses: vec![addr(0x01)],
        ..Default::default()
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].kind, ShieldedActivityKind::Received);
    assert_eq!(d[0].direction, ShieldedDirection::In);
    assert_eq!(d[0].amount, 1_000);
    assert_eq!(d[0].block_height, None);
    assert_eq!(d[0].created_at_ms, 0);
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
        ..Default::default()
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
        received_memos: BTreeMap::new(),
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
    assert_eq!(both.confirmations, [(first, 100), (first, 100)]);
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
        ..Default::default()
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].kind, ShieldedActivityKind::Sent);
    assert_eq!(d[0].amount, 600);
}

#[test]
fn self_change_only_cluster_is_shielded_spend() {
    let own = addr(0x01);
    let spent_elsewhere = own_note(9, 0x99, 5, 7_000, true);
    let input = ScanDeriveInput {
        notes: vec![spent_elsewhere],
        outgoing: vec![outgoing(0x50, own.clone(), 400, 0, vec![])],
        own_addresses: vec![own],
        ..Default::default()
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    let e = d
        .iter()
        .find(|e| e.kind == ShieldedActivityKind::ShieldedSpend)
        .unwrap();
    assert_eq!(e.direction, ShieldedDirection::SelfTransfer);
    assert!(e.fee.is_none());
}

#[test]
fn zero_memo_is_not_attached() {
    let input = ScanDeriveInput {
        notes: vec![],
        outgoing: vec![outgoing(0x60, addr(0xEE), 100, 500, vec![0u8; 36])],
        own_addresses: vec![addr(0x01)],
        ..Default::default()
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(d.len(), 1);
    assert!(d[0].memo.is_none());
}

#[test]
fn empty_cluster_visible_set_is_skipped() {
    let input = ScanDeriveInput::default();
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert!(d.is_empty());
}

#[test]
fn backfill_over_existing_notes_produces_one_entry_per_cluster() {
    let input = ScanDeriveInput {
        notes: vec![own_note(0x70, 0x71, 10, 2_000, false)],
        outgoing: vec![outgoing(0x72, addr(0xEE), 20, 800, vec![])],
        own_addresses: vec![addr(0x01)],
        ..Default::default()
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(d.len(), 2);
    let sent = d
        .iter()
        .find(|e| e.kind == ShieldedActivityKind::Sent)
        .unwrap();
    let received = d
        .iter()
        .find(|e| e.kind == ShieldedActivityKind::Received)
        .unwrap();
    assert_eq!(sent.block_height, None);
    assert_eq!(received.block_height, None);
    assert_eq!(sent.created_at_ms, 0);
    assert_eq!(received.created_at_ms, 0);
}

#[test]
fn backfill_skips_clusters_already_recorded() {
    let input = ScanDeriveInput {
        notes: vec![own_note(0x70, 0x71, 10, 2_000, false)],
        outgoing: vec![outgoing(0x72, addr(0xEE), 20, 800, vec![])],
        own_addresses: vec![addr(0x01)],
        ..Default::default()
    };
    let live_id = compute_activity_id(&[[0x70u8; 32]]);
    let mut existing = BTreeMap::new();
    existing.insert([0x70u8; 32], live_id);
    let d = derive_activity_from_scan_data(&input, &existing);
    assert_eq!(d.new_entries.len(), 1);
    assert_eq!(d.new_entries[0].kind, ShieldedActivityKind::Sent);
    assert_eq!(d.confirmations, vec![(live_id, 10)]);
}

#[test]
fn display_sort_floats_pendings_then_height_desc() {
    let mk = |height: Option<u64>, created: u64, id: u8| ShieldedActivityEntry {
        block_height: height,
        status: if height.is_none() {
            ShieldedActivityStatus::Pending
        } else {
            ShieldedActivityStatus::Confirmed
        },
        created_at_ms: created,
        note_cmxs: vec![[id; 32]],
        ..fixtures::outgoing([id; 32], ShieldedActivityKind::Sent, 1)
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
    assert_eq!(v[0].block_height, None);
    assert_eq!(
        (v[1].status, v[1].block_height),
        (ShieldedActivityStatus::Confirmed, None)
    );
    assert_eq!(v[2].block_height, Some(300));
    assert_eq!(v[3].block_height, Some(200));
    assert_eq!(v[4].block_height, Some(100));
}

#[test]
fn display_sort_sinks_unknown_age_scan_derived_rows_in_chain_order() {
    let mk =
        |height: Option<u64>, created: u64, position: Option<u64>, id: u8| ShieldedActivityEntry {
            block_height: height,
            status: ShieldedActivityStatus::Confirmed,
            created_at_ms: created,
            min_note_position: position,
            note_cmxs: vec![[id; 32]],
            ..fixtures::outgoing([id; 32], ShieldedActivityKind::Sent, 1)
        };
    let mut v = vec![
        mk(None, 0, Some(7), 9),
        mk(Some(100), 1, None, 1), // settled
        mk(None, 0, Some(41), 2),  // scan-derived, later in chain
        mk(None, 0, None, 6),      // scan-derived, position-less (send-only cluster)
        mk(None, 5, None, 3),      // fresh live success, height not yet backfilled
    ];
    sort_activity_for_display(&mut v);
    assert_eq!((v[0].block_height, v[0].created_at_ms), (None, 5));
    assert_eq!(v[1].block_height, Some(100));
    assert_eq!((v[2].id[0], v[3].id[0], v[4].id[0]), (2, 9, 6));
}

#[test]
fn scan_derivation_is_deterministic_across_devices() {
    let input = ScanDeriveInput {
        notes: vec![own_note(0x70, 0x71, 10, 2_000, false)],
        outgoing: vec![outgoing(0x72, addr(0xEE), 20, 800, vec![])],
        own_addresses: vec![addr(0x01)],
        ..Default::default()
    };
    let device_a = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    let device_b = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(device_a, device_b);
    for e in &device_a {
        assert_eq!(e.block_height, None);
        assert_eq!(e.created_at_ms, 0);
    }
}

const FIXTURE_IDENTITY: [u8; 32] = [0x5A; 32];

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

#[test]
fn should_write_the_stored_tag_of_every_kind() {
    for (stored_tag, kind) in stored_kinds() {
        assert_eq!(kind.tag(), stored_tag);
    }
}

#[test]
fn should_read_every_stored_tag_as_the_kind_it_was_written_for() {
    let stored = stored_kinds();
    for (stored_tag, kind) in &stored {
        let (identity_id, has_identity) = stored_identity(kind);
        assert_eq!(
            &ShieldedActivityKind::from_tag(*stored_tag, identity_id, has_identity),
            kind
        );
    }
    for tag in 0..=u8::MAX {
        if stored.iter().any(|(stored_tag, _)| *stored_tag == tag) {
            continue;
        }
        for has_identity in [false, true] {
            assert_eq!(
                ShieldedActivityKind::from_tag(tag, FIXTURE_IDENTITY, has_identity),
                ShieldedActivityKind::ShieldedSpend
            );
        }
    }
}

#[test]
fn should_read_a_token_unshield_without_an_identity_as_recipient_unknown() {
    assert_eq!(
        ShieldedActivityKind::from_tag(12, [9u8; 32], false),
        ShieldedActivityKind::TokenUnshield { identity_id: None }
    );
}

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
        block_height: height,
        ..fixtures::note([cmx; 32], [nullifier; 32], value, data)
    }
}

#[test]
fn rho_linked_change_classifies_as_spend_with_exact_amount() {
    let own = addr(0xAA);
    let spent = own_note(1, 7, 13, 49_787_148_800, true);
    let change = own_note_with_rho(2, 8, 113, 39_787_148_800, [7u8; 32]);
    let input = ScanDeriveInput {
        notes: vec![spent, change],
        outgoing: vec![outgoing(2, own.clone(), 113, 39_787_148_800, vec![0u8; 36])],
        own_addresses: vec![own],
        ..Default::default()
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    let spend = d
        .iter()
        .find(|e| e.kind == ShieldedActivityKind::ShieldedSpend)
        .unwrap();
    assert_eq!(spend.direction, ShieldedDirection::Out);
    assert_eq!(spend.amount, 10_000_000_000);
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
        received_memos: BTreeMap::new(),
    };
    let rows = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    let sent = rows
        .iter()
        .find(|row| row.kind == ShieldedActivityKind::Sent)
        .unwrap();
    assert_eq!(sent.amount, 5_000);
    assert_eq!(sent.fee, None);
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
        ..Default::default()
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    let sent = d
        .iter()
        .find(|e| e.kind == ShieldedActivityKind::Sent)
        .unwrap();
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
        ..Default::default()
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    let e = d
        .iter()
        .find(|e| e.kind == ShieldedActivityKind::ShieldedSpend)
        .unwrap();
    assert_eq!(e.direction, ShieldedDirection::SelfTransfer);
    assert_eq!(e.amount, 1_000_000);
}

#[test]
fn self_pay_in_never_spent_wallet_is_received() {
    let own = addr(0xAA);
    let note = own_note(1, 7, 30, 1_000_000, false);
    let input = ScanDeriveInput {
        notes: vec![note],
        outgoing: vec![outgoing(1, own.clone(), 30, 1_000_000, vec![0u8; 36])],
        own_addresses: vec![own],
        ..Default::default()
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].kind, ShieldedActivityKind::Received);
    assert_eq!(d[0].direction, ShieldedDirection::In);
    assert_eq!(d[0].amount, 1_000_000);
}

#[test]
fn third_party_receive_stays_received() {
    let own = addr(0xAA);
    let note = own_note(1, 7, 40, 5_000_000_000, false);
    let input = ScanDeriveInput {
        notes: vec![note],
        outgoing: vec![],
        own_addresses: vec![own],
        ..Default::default()
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].kind, ShieldedActivityKind::Received);
    assert_eq!(d[0].direction, ShieldedDirection::In);
    assert_eq!(d[0].amount, 5_000_000_000);
}

// ── first seen after a completed scan ──────────────────────────

const SEEN_AT: u64 = 1_765_000_000_000;

fn note_at(cmx: u8, position: u64, height: u64, value: u64) -> ShieldedNote {
    ShieldedNote {
        position,
        ..own_note(cmx, cmx.wrapping_add(0x80), height, value, false)
    }
}

fn seen_from(from_position: u64) -> Vec<FirstSeen> {
    vec![FirstSeen {
        from_position,
        at_ms: SEEN_AT,
    }]
}

#[test]
fn should_give_each_receive_seen_after_a_completed_scan_its_own_dated_row() {
    let input = ScanDeriveInput {
        notes: vec![note_at(0x10, 5, 900, 200), note_at(0x11, 6, 900, 300)],
        outgoing: vec![],
        own_addresses: vec![addr(0x01)],
        ..Default::default()
    };
    let mut d = derive_activity_with_sightings(&input, &BTreeMap::new(), &seen_from(5)).new_entries;
    d.sort_by_key(|e| e.amount);
    assert_eq!(d.len(), 2, "one row per payment, not one per batch");
    for (entry, (cmx, position, value)) in d.iter().zip([(0x10, 5, 200), (0x11, 6, 300)]) {
        assert_eq!(entry.kind, ShieldedActivityKind::Received);
        assert_eq!(entry.amount, value);
        assert_eq!(entry.created_at_ms, SEEN_AT);
        assert_eq!(entry.block_height, Some(900));
        assert_eq!(entry.min_note_position, Some(position));
        assert_eq!(entry.note_cmxs, vec![[cmx; 32]]);
        assert_eq!(entry.id, compute_activity_id(&[[cmx; 32]]));
    }
}

#[test]
fn should_keep_notes_below_the_watermark_undated() {
    // Notes an earlier completed pass found but no row was derived for
    // (a derivation that failed then): restored-history treatment, each
    // note still its own row.
    let input = ScanDeriveInput {
        notes: vec![note_at(0x10, 3, 800, 200), note_at(0x11, 4, 800, 300)],
        outgoing: vec![],
        own_addresses: vec![addr(0x01)],
        ..Default::default()
    };
    let d = derive_activity_with_sightings(&input, &BTreeMap::new(), &seen_from(5)).new_entries;
    assert_eq!(d.len(), 2);
    assert!(d.iter().all(|e| e.created_at_ms == 0));
}

#[test]
fn should_keep_an_outgoing_only_cluster_undated() {
    // No received note, so no position tells when it was found.
    let input = ScanDeriveInput {
        notes: vec![],
        outgoing: vec![outgoing(0x30, addr(0xEE), 900, 750, vec![])],
        own_addresses: vec![addr(0x01)],
        ..Default::default()
    };
    let d = derive_activity_with_sightings(&input, &BTreeMap::new(), &seen_from(5)).new_entries;
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].created_at_ms, 0);
}

#[test]
fn should_not_add_rows_for_receives_already_given_their_own() {
    // The next pass sees the batch again: its cmxs overlap the per-note
    // rows, so it only reports sightings of them.
    let notes = vec![note_at(0x10, 5, 900, 200), note_at(0x11, 6, 900, 300)];
    let existing: BTreeMap<[u8; 32], [u8; 32]> = notes
        .iter()
        .map(|n| (n.cmx, compute_activity_id(&[n.cmx])))
        .collect();
    let input = ScanDeriveInput {
        notes,
        outgoing: vec![],
        own_addresses: vec![addr(0x01)],
        ..Default::default()
    };
    let d = derive_activity_with_sightings(&input, &existing, &seen_from(7));
    assert!(d.new_entries.is_empty());
    assert_eq!(d.confirmations.len(), 2);
}

#[test]
fn should_date_each_note_by_the_pass_that_first_saw_it() {
    // Pass N committed position 5 but derived no row (a failed
    // derivation); pass N+1, starting at 7, found position 7. Both keep
    // their own sighting.
    let input = ScanDeriveInput {
        notes: vec![note_at(0x10, 5, 900, 200), note_at(0x11, 7, 900, 300)],
        outgoing: vec![],
        own_addresses: vec![addr(0x01)],
        ..Default::default()
    };
    let mut d = derive_activity_with_sightings(
        &input,
        &BTreeMap::new(),
        &[
            FirstSeen {
                from_position: 5,
                at_ms: SEEN_AT,
            },
            FirstSeen {
                from_position: 7,
                at_ms: SEEN_AT + 60_000,
            },
        ],
    )
    .new_entries;
    d.sort_by_key(|e| e.amount);
    assert_eq!(d.len(), 2);
    assert_eq!(d[0].created_at_ms, SEEN_AT);
    assert_eq!(d[1].created_at_ms, SEEN_AT + 60_000);
}

fn noted(cmx: u8, position: u64, height: u64) -> ShieldedNote {
    ShieldedNote {
        position,
        ..own_note(cmx, cmx, height, 1_000, false)
    }
}

fn text_memo(text: &str) -> Vec<u8> {
    dpp::shielded::ShieldedMemo::text(text)
        .unwrap()
        .to_bytes()
        .to_vec()
}

#[test]
fn should_give_a_receipt_the_memo_its_note_carries() {
    let memo = text_memo("qa-ios-a");
    let input = ScanDeriveInput {
        notes: vec![noted(0x61, 5, 70)],
        received_memos: BTreeMap::from([([0x61; 32], memo.clone())]),
        ..Default::default()
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].kind, ShieldedActivityKind::Received);
    assert_eq!(d[0].memo, Some(memo));
}

#[test]
fn should_give_a_receipt_of_several_notes_the_memo_of_the_first_in_tree_order() {
    let own = addr(1);
    let first = text_memo("first");
    let input = ScanDeriveInput {
        notes: vec![noted(0x71, 9, 80), noted(0x72, 3, 80), noted(0x73, 1, 80)],
        outgoing: [0x71, 0x72, 0x73]
            .into_iter()
            .map(|cmx| outgoing(cmx, own.clone(), 80, 1_000, vec![]))
            .collect(),
        own_addresses: vec![own],
        received_memos: BTreeMap::from([
            ([0x71; 32], text_memo("later")),
            ([0x72; 32], first.clone()),
        ]),
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].kind, ShieldedActivityKind::Received);
    assert_eq!(d[0].memo, Some(first));
}

#[test]
fn should_give_each_receipt_at_one_height_the_memo_of_its_own_note() {
    let input = ScanDeriveInput {
        notes: vec![noted(0x71, 9, 80), noted(0x72, 3, 80), noted(0x73, 1, 80)],
        received_memos: BTreeMap::from([
            ([0x71; 32], text_memo("later")),
            ([0x72; 32], text_memo("first")),
        ]),
        ..Default::default()
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    let memos: BTreeMap<_, _> = d
        .iter()
        .map(|row| (row.note_cmxs[0][0], row.memo.clone()))
        .collect();
    assert_eq!(d.len(), 3);
    assert_eq!(
        memos,
        BTreeMap::from([
            (0x71, Some(text_memo("later"))),
            (0x72, Some(text_memo("first"))),
            (0x73, None),
        ])
    );
}

#[test]
fn should_leave_a_receipt_without_a_known_memo_without_one() {
    let input = ScanDeriveInput {
        notes: vec![noted(0x81, 2, 90)],
        received_memos: BTreeMap::from([([0x82; 32], text_memo("another note"))]),
        ..Default::default()
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].memo, None);
}

#[test]
fn should_read_a_memo_as_text_only_when_it_holds_text() {
    use dpp::shielded::{ShieldedMemo, MEMO_PAYLOAD_SIZE};

    assert_eq!(
        shielded_memo_text(&text_memo("qa-ios-a")).as_deref(),
        Some("qa-ios-a")
    );
    assert_eq!(
        shielded_memo_text(&text_memo("thanks 🍕")).as_deref(),
        Some("thanks 🍕")
    );
    let reference = ShieldedMemo::payment_ref(b"INV-2026-0042").unwrap();
    assert_eq!(
        shielded_memo_text(&reference.to_bytes()).as_deref(),
        Some("INV-2026-0042")
    );

    // No text to show: a host shows these memos' bytes.
    assert_eq!(shielded_memo_text(&[0; 36]), None);
    assert_eq!(shielded_memo_text(&text_memo("")), None);
    let hash = ShieldedMemo::payment_ref(&[0xF5; MEMO_PAYLOAD_SIZE]).unwrap();
    assert_eq!(shielded_memo_text(&hash.to_bytes()), None);
    let unknown = ShieldedMemo::Other {
        kind: 42,
        payload: *b"some text of a kind not yet read",
    };
    assert_eq!(shielded_memo_text(&unknown.to_bytes()), None);
    assert_eq!(shielded_memo_text(&text_memo("a\0b")), None);
    let mut not_utf8 = text_memo("ab");
    not_utf8[4] = 0xFF;
    assert_eq!(shielded_memo_text(&not_utf8), None);
    assert_eq!(shielded_memo_text(&text_memo("qa")[..35]), None);
    assert_eq!(shielded_memo_text(&[]), None);
}
