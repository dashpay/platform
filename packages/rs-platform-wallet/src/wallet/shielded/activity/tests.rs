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
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].kind, ShieldedActivityKind::Sent);
    assert_eq!(d[0].direction, ShieldedDirection::Out);
    assert_eq!(d[0].amount, 750);
    assert_eq!(d[0].counterparty.as_deref(), Some(addr(0xEE).as_slice()));
    assert_eq!(d[0].memo, Some(memo));
}

// ── multi-output transfers on the restore path ─────────────────

/// The live `transfer_multi` counterparty rule, evaluated exactly as
/// `operations::transfer_multi` evaluates it: the raw 43-byte
/// encoding of each `(address, amount)` output, in call order,
/// through the shared [`unanimous_bytes`] helper. The restore path
/// must agree with this for the same transition.
fn live_counterparty(recipients: &[Vec<u8>]) -> Option<Vec<u8>> {
    unanimous_bytes(recipients.iter().map(|r| r.as_slice()))
}

/// Real Orchard key material for the live/restored parity tests. The
/// live row's ownership predicate is the account IVK itself
/// (`IncomingViewingKey::diversifier_index`, inside
/// [`live_transfer_multi_row`]), so exercising the production
/// classifier needs addresses a real IVK does and does not recognize.
fn parity_keys(seed_byte: u8) -> crate::wallet::shielded::keys::OrchardKeySet {
    crate::wallet::shielded::keys::OrchardKeySet::from_seed(
        &[seed_byte; 64],
        dashcore::Network::Testnet,
        0,
    )
    .expect("a 64-byte seed satisfies the ZIP-32 bounds")
}

/// Canonical 43-byte raw encoding of `addr` — the form outgoing notes
/// store recipients in and the deriver matches own-addresses against.
fn raw(addr: &PaymentAddress) -> Vec<u8> {
    addr.to_raw_address_bytes().to_vec()
}

#[test]
fn live_and_restored_agree_on_a_mixed_external_and_own_output_set() {
    // The reviewer's mixed case: ONE Type-16 transition paying 10
    // credits to an EXTERNAL address and 20 to one of the account's
    // OWN diversified addresses (the public API accepts both).
    //
    // The live side of this check is the PRODUCTION classifier —
    // [`live_transfer_multi_row`], the function
    // `operations::transfer_multi` records its row through — run with
    // real Orchard key material, so the ownership predicate under test
    // is the real IVK one.
    //
    // Restoration removes the own output before aggregating, so it
    // records a 10-credit send to the external address. The live
    // recorder must reach the same verdict — before the fix it summed
    // every requested output and recorded a 30-credit send with no
    // counterparty (#4312 review finding 379da4cc0ad0).
    let ours = parity_keys(7);
    let theirs = parity_keys(9);
    let external = theirs.default_address;
    // A non-default diversified address: only the IVK predicate can
    // recognize it as ours — a fixed-address comparison against the
    // default address could not (`coordinator::is_own_orchard_recipient`
    // builds the deriver's own-address set from the same predicate).
    let own = ours.address_at(5);
    let fee = 7u64;

    let input = ScanDeriveInput {
        notes: vec![],
        outgoing: vec![
            outgoing(0x70, raw(&external), 800, 10, vec![0u8; 36]),
            outgoing(0x71, raw(&own), 800, 20, vec![0u8; 36]),
        ],
        own_addresses: vec![raw(&own)],
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(d.len(), 1, "one transition restores as one activity row");

    let (kind, amount, counterparty) = live_transfer_multi_row(
        &ours.incoming_viewing_key,
        &[(external, 10), (own, 20)],
        fee,
    );

    assert_eq!(d[0].kind, kind, "kind must agree");
    assert_eq!(kind, ShieldedActivityKind::Sent);
    assert_eq!(
        d[0].amount, amount,
        "amount must agree, and must count only the external payment"
    );
    assert_eq!(amount, 10, "the own output is change, not a payment");
    assert_eq!(d[0].counterparty, counterparty, "counterparty must agree");
    assert_eq!(
        counterparty,
        Some(raw(&external)),
        "one external recipient names itself"
    );

    // Pin the regression itself: the pre-fix live row was the SUM over
    // every output with no counterparty, which restoration never
    // produces for this transition.
    assert_ne!(amount, 30, "the own output must not inflate the amount");
}

#[test]
fn live_and_restored_agree_that_an_all_own_output_set_is_not_a_send() {
    // Every output lands on an address this account's IVK recognizes,
    // so nothing was paid to anyone. Restoration cannot classify this
    // as `Sent` (it has no external recipient to aggregate); the live
    // classifier — the production [`live_transfer_multi_row`] that
    // `operations::transfer_multi` records through — must not either.
    let ours = parity_keys(7);
    let own_a = ours.default_address;
    let own_b = ours.address_at(3);
    let fee = 7u64;

    let (kind, amount, counterparty) =
        live_transfer_multi_row(&ours.incoming_viewing_key, &[(own_a, 10), (own_b, 20)], fee);
    assert_eq!(
        kind,
        ShieldedActivityKind::ShieldedSpend,
        "an all-own output set is a shielded spend, not a send"
    );
    assert_eq!(amount, fee, "only the fee left the pool");
    assert_eq!(counterparty, None, "there is no counterparty to name");

    // The restore side agrees on the kind: with both outgoing notes
    // recognized as own, the cluster has no external recipient, so the
    // `Sent` arm cannot fire.
    let input = ScanDeriveInput {
        notes: vec![own_note(0x80, 0x81, 900, 1_000, true)],
        outgoing: vec![
            outgoing(0x82, raw(&own_a), 900, 10, vec![0u8; 36]),
            outgoing(0x83, raw(&own_b), 900, 20, vec![0u8; 36]),
        ],
        own_addresses: vec![raw(&own_a), raw(&own_b)],
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(d.len(), 1);
    assert_ne!(
        d[0].kind,
        ShieldedActivityKind::Sent,
        "restoration must not call an all-own output set a send"
    );
    assert_eq!(d[0].kind, kind, "kind must agree with the live row");
}

#[test]
fn multi_recipient_restore_aggregates_without_attributing_to_one_recipient() {
    // The reviewer's case: ONE Type-16 transition paying 10 credits to
    // A and 20 to B. Both outgoing notes are OVK-recovered into the
    // same height cluster, so restoration must produce ONE aggregate
    // row of 30 — and must NOT pin that 30 on either recipient.
    let a = addr(0xAA);
    let b = addr(0xBB);
    let input = ScanDeriveInput {
        notes: vec![],
        outgoing: vec![
            outgoing(0x60, a.clone(), 700, 10, vec![0u8; 36]),
            outgoing(0x61, b.clone(), 700, 20, vec![0u8; 36]),
        ],
        own_addresses: vec![addr(0x01)],
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;

    assert_eq!(d.len(), 1, "one transition restores as one activity row");
    assert_eq!(d[0].kind, ShieldedActivityKind::Sent);
    assert_eq!(d[0].direction, ShieldedDirection::Out);
    assert_eq!(d[0].amount, 30, "amount is the sum over both outputs");
    assert_eq!(
        d[0].counterparty, None,
        "a 30-credit row covering two distinct recipients must name \
         neither of them"
    );
    // Live-path parity: the same rule, over the same raw encodings,
    // is what `transfer_multi` records for this transition.
    assert_eq!(
        d[0].counterparty,
        live_counterparty(&[a, b]),
        "restored attribution must match what the live recorder writes"
    );
}

#[test]
fn multi_recipient_restore_is_independent_of_output_order() {
    // Orchard's builder shuffles outputs before pairing them into
    // actions, so "the first external output" is not a stable choice.
    // Feeding the same two outputs in the opposite order must derive
    // a byte-identical row (id included).
    let a = addr(0xAA);
    let b = addr(0xBB);
    let forward = outgoing(0x60, a.clone(), 700, 10, vec![0u8; 36]);
    let reverse = outgoing(0x61, b.clone(), 700, 20, vec![0u8; 36]);

    let mut d1 = derive_activity_from_scan_data(
        &ScanDeriveInput {
            notes: vec![],
            outgoing: vec![forward.clone(), reverse.clone()],
            own_addresses: vec![addr(0x01)],
        },
        &BTreeMap::new(),
    )
    .new_entries;
    let mut d2 = derive_activity_from_scan_data(
        &ScanDeriveInput {
            notes: vec![],
            outgoing: vec![reverse, forward],
            own_addresses: vec![addr(0x01)],
        },
        &BTreeMap::new(),
    )
    .new_entries;

    assert_eq!(d1.len(), 1);
    assert_eq!(d2.len(), 1);
    // `created_at_ms` is wall-clock; everything that describes the
    // transition must match. `note_cmxs` is stored in encounter
    // order (only `compute_activity_id` sorts), so it is compared as
    // the SET it represents — which is what the id contract keys on.
    let (e1, e2) = (d1.remove(0), d2.remove(0));
    assert_eq!(e1.id, e2.id, "cluster id is order-independent");
    assert_eq!(e1.amount, e2.amount);
    assert_eq!(
        e1.counterparty, e2.counterparty,
        "attribution must not depend on which output the scan saw first"
    );
    assert_eq!(e1.memo, e2.memo);
    let (mut c1, mut c2) = (e1.note_cmxs.clone(), e2.note_cmxs.clone());
    c1.sort_unstable();
    c2.sort_unstable();
    assert_eq!(c1, c2, "same cluster covers the same cmx set");
}

#[test]
fn multi_note_restore_to_a_single_address_keeps_the_counterparty() {
    // The fund-one-address-with-N-notes shape (how a two-note invite
    // is funded): every output names the SAME address, so the row
    // still has one honest counterparty and must keep it — the fix
    // must not over-correct into always dropping attribution.
    let target = addr(0xCC);
    let memo = {
        let mut m = vec![0u8; 36];
        m[0] = 1;
        m
    };
    let input = ScanDeriveInput {
        notes: vec![],
        outgoing: vec![
            outgoing(0x70, target.clone(), 800, 100, memo.clone()),
            outgoing(0x71, target.clone(), 800, 250, memo.clone()),
        ],
        own_addresses: vec![addr(0x01)],
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;

    assert_eq!(d.len(), 1);
    assert_eq!(d[0].kind, ShieldedActivityKind::Sent);
    assert_eq!(d[0].amount, 350);
    assert_eq!(
        d[0].counterparty.as_deref(),
        Some(target.as_slice()),
        "all outputs agree on the address, so the row keeps it"
    );
    assert_eq!(
        d[0].memo,
        Some(memo),
        "transfer_multi attaches one memo to every recipient note, so \
         the unanimous memo survives"
    );
    assert_eq!(
        d[0].counterparty,
        live_counterparty(&[target.clone(), target]),
        "restored attribution must match what the live recorder writes"
    );
}

#[test]
fn multi_recipient_restore_drops_a_memo_the_outputs_disagree_on() {
    // Same misattribution class as the counterparty: a memo that only
    // one output carried must not be presented as the whole
    // transfer's memo.
    let mut memo_a = vec![0u8; 36];
    memo_a[0] = 1;
    let input = ScanDeriveInput {
        notes: vec![],
        outgoing: vec![
            outgoing(0x80, addr(0xAA), 900, 10, memo_a),
            outgoing(0x81, addr(0xBB), 900, 20, vec![0u8; 36]),
        ],
        own_addresses: vec![addr(0x01)],
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;

    assert_eq!(d.len(), 1);
    assert_eq!(d[0].amount, 30);
    assert_eq!(d[0].counterparty, None);
    assert_eq!(d[0].memo, None, "outputs disagree, so no memo is claimed");
}

#[test]
fn unanimous_bytes_rule() {
    assert_eq!(unanimous_bytes(std::iter::empty()), None, "no outputs");
    assert_eq!(
        unanimous_bytes([b"abc".as_slice()]),
        Some(b"abc".to_vec()),
        "a single output always names itself"
    );
    assert_eq!(
        unanimous_bytes([b"abc".as_slice(), b"abc".as_slice()]),
        Some(b"abc".to_vec())
    );
    assert_eq!(
        unanimous_bytes([b"abc".as_slice(), b"abd".as_slice()]),
        None
    );
    // Disagreement anywhere in the list counts, not just against the
    // second element.
    assert_eq!(
        unanimous_bytes([b"abc".as_slice(), b"abc".as_slice(), b"zzz".as_slice()]),
        None
    );
}

#[test]
fn sent_with_own_change_in_same_cluster_excludes_change_from_amount() {
    // A send that also produced an own change note at the same height:
    // the change receipt must NOT inflate the amount, and the cluster
    // classifies as Sent (not Received).
    let input = ScanDeriveInput {
        notes: vec![own_note(0x40, 0x41, 300, 9_999, false)], // change
        outgoing: vec![outgoing(0x42, addr(0xEE), 300, 600, vec![])], // payment
        own_addresses: vec![addr(0x01)],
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
fn rho_linked_external_send_recovers_exact_fee() {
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
        .unwrap();
    assert_eq!(sent.amount, 10_000_000_000);
    assert_eq!(sent.fee, Some(100_000_000));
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
    };
    let d = derive_activity_from_scan_data(&input, &BTreeMap::new()).new_entries;
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].kind, ShieldedActivityKind::Received);
    assert_eq!(d[0].direction, ShieldedDirection::In);
    assert_eq!(d[0].amount, 5_000_000_000);
}
