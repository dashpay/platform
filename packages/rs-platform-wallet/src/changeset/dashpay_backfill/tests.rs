use super::*;

fn id(byte: u8) -> Identifier {
    Identifier::from([byte; 32])
}

#[test]
fn a_first_pass_sets_the_extent_and_a_later_one_only_widens_it() {
    let mut record = DashPayBackfillRecord::default();
    assert!(record.is_empty());
    assert!(!record.is_pending(0));
    assert!(!record.is_complete(u32::MAX));

    assert!(record.record_pass(1_000, Some(100), [(id(1), id(2), 0, 100)]));
    assert_eq!((record.floor, record.rewound_from), (100, 1_000));
    assert!(record.is_pending(999));
    assert!(record.is_complete(1_000));

    // A shallower rewind while climbing neither raises the floor nor
    // lowers the climb target.
    assert!(record.record_pass(400, Some(300), [(id(1), id(3), 0, 300)]));
    assert_eq!((record.floor, record.rewound_from), (100, 1_000));

    // A deeper rewind after completion lowers the floor and raises the
    // climb target to the cursor it rewound from.
    assert!(record.record_pass(2_000, Some(50), [(id(1), id(4), 0, 50)]));
    assert_eq!((record.floor, record.rewound_from), (50, 2_000));

    // A forward-covered pass (no rewind) records the contact without
    // touching the extent it cannot widen.
    assert!(record.record_pass(1_500, None, [(id(1), id(5), 0, 1_700)]));
    assert_eq!((record.floor, record.rewound_from), (50, 2_000));
    assert_eq!(record.covered_from(&id(1), &id(5), 0), Some(1_700));

    // An unchanged replay is reported as such.
    assert!(!record.record_pass(1_500, None, [(id(1), id(5), 0, 1_700)]));
}

/// A pass that rewound nothing must not invent an extent from the cursor
/// it ran at: on the device that produced `floor == rewound_from ==
/// 1251329` — the cursor of a later pass — which read complete at any
/// later cursor. The first real rewind then sets the extent.
#[test]
fn a_forward_only_pass_on_an_empty_record_leaves_no_extent() {
    let mut record = DashPayBackfillRecord::default();
    assert!(record.record_pass(1_251_329, None, [(id(1), id(2), 0, 1_300_000)]));
    assert!(!record.has_extent());
    assert!(!record.is_pending(1_000));
    assert!(!record.is_complete(2_000_000));
    assert!(record.covers(&id(1), &id(2), 0, 1_300_000));

    assert!(record.record_pass(1_560_731, Some(1_226_329), [(id(1), id(3), 0, 1_226_329)]));
    assert!(record.has_extent());
    assert_eq!((record.floor, record.rewound_from), (1_226_329, 1_560_731));
    assert!(record.is_pending(1_251_329));
    assert!(record.is_complete(1_560_731));
}

#[test]
fn coverage_is_per_contact_and_keyed_on_the_recorded_checkpoint() {
    let mut record = DashPayBackfillRecord::default();
    record.record_pass(
        1_000,
        Some(100),
        [(id(1), id(2), 0, 100), (id(1), id(3), 0, 300)],
    );

    assert!(record.covers(&id(1), &id(2), 0, 100));
    assert!(record.covers(&id(1), &id(2), 0, 250));
    assert!(
        !record.covers(&id(1), &id(2), 0, 99),
        "a checkpoint below the covered height re-arms"
    );
    assert!(
        !record.covers(&id(1), &id(9), 0, 500),
        "an unlisted contact is never covered"
    );
    assert!(
        !record.covers(&id(7), &id(2), 0, 500),
        "coverage is per owner, too"
    );

    // Re-recording a pair replaces its entry.
    assert!(record.record_pass(500, Some(40), [(id(1), id(2), 0, 40)]));
    assert_eq!(record.covered_from(&id(1), &id(2), 0), Some(40));
    assert_eq!(record.covered.len(), 2);
}

#[test]
fn the_flat_encoding_round_trips_and_refuses_a_torn_blob() {
    let mut record = DashPayBackfillRecord::default();
    record.record_pass(
        1_000,
        Some(100),
        [(id(9), id(2), 0, 100), (id(1), id(3), 0, 300)],
    );
    let bytes = record.covered_bytes();
    assert_eq!(bytes.len(), 2 * DashPayBackfillRecord::COVERED_ENTRY_LEN);

    let restored = DashPayBackfillRecord::from_parts(record.floor, record.rewound_from, &bytes)
        .expect("a whole blob decodes");
    assert_eq!(restored, record);

    assert!(
        DashPayBackfillRecord::from_parts(100, 1_000, &bytes[..bytes.len() - 1]).is_none(),
        "a torn blob must read as no record, never as a shorter cover set"
    );
    let empty = DashPayBackfillRecord::from_parts(0, 0, &[]).expect("empty decodes");
    assert!(empty.is_empty());
}

#[test]
fn a_host_stored_blob_is_canonicalised_on_the_way_in() {
    let entry = |owner: u8, contact: u8, from: u32| {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&[owner; 32]);
        bytes.extend_from_slice(&[contact; 32]);
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&from.to_le_bytes());
        bytes
    };
    let mut bytes = entry(5, 6, 700);
    bytes.extend(entry(1, 2, 100));
    bytes.extend(entry(5, 6, 900)); // duplicate pair
    let record = DashPayBackfillRecord::from_parts(100, 1_000, &bytes).expect("decodes");
    assert_eq!(record.covered.len(), 2);
    assert_eq!(record.covered[0].owner, id(1));
    assert_eq!(
        record.covered_from(&id(5), &id(6), 0),
        Some(900),
        "a duplicated account keeps its highest height, re-arming more"
    );
    assert!(!record.covers(&id(5), &id(6), 0, 800));
}

/// Serde is a restore path too: a record serialized with its cover set
/// out of order and holding a conflicting duplicate must come back in
/// canonical form, the duplicate at its highest height — not left for
/// the binary search to land on the lower one and suppress a rewind.
#[cfg(feature = "serde")]
#[test]
fn a_serde_restored_record_is_canonicalised_on_the_way_in() {
    let entry = |owner: u8, contact: u8, covered_from: u32| DashPayBackfillCoveredContact {
        owner: id(owner),
        contact: id(contact),
        account_index: 0,
        covered_from,
    };
    let stored = DashPayBackfillRecord {
        floor: 100,
        rewound_from: 1_000,
        covered: vec![entry(5, 6, 700), entry(1, 2, 100), entry(5, 6, 900)],
        ..Default::default()
    };
    let json = serde_json::to_string(&stored).expect("serializes");
    let restored: DashPayBackfillRecord = serde_json::from_str(&json).expect("deserializes");
    assert_eq!(
        restored,
        DashPayBackfillRecord::from_entries(100, 1_000, vec![entry(1, 2, 100), entry(5, 6, 900)])
    );
    assert_eq!(
        restored.covered,
        vec![entry(1, 2, 100), entry(5, 6, 900)],
        "sorted by account, one entry each"
    );
    assert!(
        !restored.covers(&id(5), &id(6), 0, 800),
        "the duplicate keeps its highest height, re-arming a checkpoint below it"
    );
}

#[test]
fn retain_forgets_contacts_and_reports_whether_anything_went() {
    let mut record = DashPayBackfillRecord::default();
    record.record_pass(
        1_000,
        Some(100),
        [(id(1), id(2), 0, 100), (id(1), id(3), 0, 300)],
    );
    assert!(!record.retain(|_, _, _| true));
    assert!(record.retain(|_, contact, _| *contact != id(3)));
    assert_eq!(record.covered_from(&id(1), &id(3), 0), None);
    assert_eq!(record.covered_from(&id(1), &id(2), 0), Some(100));
}

/// A debt folds to the lower cursor and the later epoch, and is settled
/// only by a host advance from that epoch or later.
#[test]
fn an_owed_cursor_is_settled_only_by_a_host_advance_from_its_epoch_or_later() {
    let mut record = DashPayBackfillRecord::default();
    assert!(!record.settle_owed_cursor(Some(9)), "nothing owed");
    record.owe_cursor(500, 2);
    record.owe_cursor(300, 1);
    assert_eq!(record.unpersisted_cursor, Some(300));
    assert_eq!(record.unpersisted_cursor_epoch, Some(2));

    assert!(
        !record.settle_owed_cursor(None),
        "a seeded host cursor proves nothing"
    );
    assert!(
        !record.settle_owed_cursor(Some(1)),
        "an advance from before the latest lowering"
    );
    assert_eq!(record.unpersisted_cursor, Some(300));
    assert!(record.settle_owed_cursor(Some(2)));
    assert_eq!(record.unpersisted_cursor, None);
    assert_eq!(record.unpersisted_cursor_epoch, None);
}

/// `retain` can empty the cover set while the backfill those entries rode
/// is still climbing. The next rewind must widen that extent, not replace
/// it: replacing `(100, 1000)` with `(200, 500)` would read complete at 500
/// with `[500, 1000]` never re-matched.
#[test]
fn pruning_the_last_covered_contact_keeps_the_extent_the_next_rewind_widens() {
    let mut record = DashPayBackfillRecord::default();
    record.record_pass(1_000, Some(100), [(id(1), id(2), 0, 100)]);
    assert!(record.retain(|_, _, _| false));
    assert!(record.is_empty());
    assert_eq!((record.floor, record.rewound_from), (100, 1_000));

    assert!(record.record_pass(500, Some(200), [(id(1), id(3), 0, 200)]));
    assert_eq!((record.floor, record.rewound_from), (100, 1_000));
    assert!(record.is_pending(500));
    assert!(!record.is_complete(999));
}

/// A second receiving account for the same relationship derives its own
/// xpub, so a scan that watched the first never tested the second's
/// scripts: coverage is per receival account, not per pair.
#[test]
fn coverage_is_per_receival_account_not_per_relationship() {
    let mut record = DashPayBackfillRecord::default();
    record.record_pass(1_000, Some(100), [(id(1), id(2), 0, 100)]);
    assert!(record.covers(&id(1), &id(2), 0, 100));
    assert!(
        !record.covers(&id(1), &id(2), 1, 100),
        "account 1 never inherits account 0's coverage"
    );

    record.record_pass(1_000, Some(100), [(id(1), id(2), 1, 100)]);
    assert_eq!(record.covered.len(), 2);
    let restored = DashPayBackfillRecord::from_parts(
        record.floor,
        record.rewound_from,
        &record.covered_bytes(),
    )
    .expect("decodes");
    assert_eq!(restored, record);
    assert!(record.retain(|_, _, account_index| account_index == 0));
    assert!(!record.covers(&id(1), &id(2), 1, 100));
    assert!(record.covers(&id(1), &id(2), 0, 100));
}
