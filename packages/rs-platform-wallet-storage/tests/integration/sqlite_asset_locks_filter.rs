#![allow(clippy::field_reassign_with_default)]

//! The status-filtered asset-lock reader excludes terminal `Consumed`
//! rows so a spent one-shot lock never resurrects as actionable on
//! rehydration, while the historical row stays on disk.

use crate::common;

use common::{ensure_wallet_meta, fresh_persister, wid};
use dashcore::{OutPoint, Transaction, Txid};
use dpp::prelude::Identifier;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use platform_wallet::changeset::{
    AssetLockChangeSet, AssetLockEntry, PlatformWalletPersistence, ShieldedRecipientRaw,
    SHIELDED_RECIPIENT_SIZE,
};
use platform_wallet::wallet::asset_lock::tracked::AssetLockStatus;
use platform_wallet_storage::sqlite::error::WalletStorageError;
use platform_wallet_storage::sqlite::schema::asset_locks;

fn reopen(path: &std::path::Path) -> platform_wallet_storage::SqlitePersister {
    platform_wallet_storage::SqlitePersister::open(
        platform_wallet_storage::SqlitePersisterConfig::new(path),
    )
    .expect("reopen")
}

fn entry(op: OutPoint, status: AssetLockStatus) -> AssetLockEntry {
    AssetLockEntry {
        out_point: op,
        transaction: Transaction {
            version: 3,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: None,
        },
        account_index: 0,
        funding_type: AssetLockFundingType::IdentityTopUp,
        identity_index: 0,
        operation_id: None,
        shielded_recipient: None,
        identity_recipient: None,
        minimum_recipient_credits: None,
        platform_address_recipients: None,
        amount_duffs: 1000,
        status,
        proof: None,
    }
}

fn op(b: u8) -> OutPoint {
    OutPoint {
        txid: Txid::from_byte_array([b; 32]),
        vout: 0,
    }
}

/// Store a mix including one terminal `Consumed`. After reopen: the
/// `Consumed` row is still on disk, is absent from the filtered
/// rehydration feed, and non-terminal rows survive.
#[test]
fn rt4_consumed_excluded_from_rehydration_feed() {
    let (persister, _tmp, path) = fresh_persister();
    let w = wid(0xA4);
    ensure_wallet_meta(&persister, &w);

    let op_built = op(0x10);
    let op_cl = op(0x11);
    let op_consumed = op(0x12);
    let mut cs = AssetLockChangeSet::default();
    cs.asset_locks
        .insert(op_built, entry(op_built, AssetLockStatus::Built));
    cs.asset_locks
        .insert(op_cl, entry(op_cl, AssetLockStatus::ChainLocked));
    cs.asset_locks
        .insert(op_consumed, entry(op_consumed, AssetLockStatus::Consumed));
    persister
        .store(
            w,
            platform_wallet::changeset::PlatformWalletChangeSet {
                asset_locks: Some(cs),
                ..Default::default()
            },
        )
        .unwrap();
    drop(persister);

    let p2 = reopen(&path);
    let conn = p2.lock_conn_for_test();

    // (a) the Consumed row is still physically on disk.
    let consumed_rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM asset_locks WHERE wallet_id = ?1 AND status = 'consumed'",
            rusqlite::params![w.as_slice()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(consumed_rows, 1, "Consumed row must persist on disk");

    // Unfiltered reader still returns the Consumed entry...
    let unfiltered =
        asset_locks::load_state(&conn, &w, &platform_wallet_storage::LoadCtx::strict()).unwrap();
    let all_ops: Vec<_> = unfiltered
        .values()
        .flat_map(|m| m.keys().copied())
        .collect();
    assert!(
        all_ops.contains(&op_consumed),
        "unfiltered load_state must still see Consumed (historical)"
    );

    // (b)+(c) the filtered rehydration feed excludes Consumed, keeps
    // the rest.
    let feed = asset_locks::load_unconsumed(&conn, &w, &platform_wallet_storage::LoadCtx::strict())
        .unwrap();
    drop(conn);
    let feed_ops: Vec<_> = feed.values().flat_map(|m| m.keys().copied()).collect();
    assert!(
        !feed_ops.contains(&op_consumed),
        "Consumed must NOT resurrect in the rehydration feed"
    );
    assert!(feed_ops.contains(&op_built), "Built must survive");
    assert!(feed_ops.contains(&op_cl), "ChainLocked must survive");
    assert_eq!(feed_ops.len(), 2);
}

/// An all-consumed wallet yields an empty rehydration feed, no error.
#[test]
fn a2_all_consumed_yields_empty_feed() {
    let (persister, _tmp, path) = fresh_persister();
    let w = wid(0xA5);
    ensure_wallet_meta(&persister, &w);
    let o = op(0x20);
    let mut cs = AssetLockChangeSet::default();
    cs.asset_locks
        .insert(o, entry(o, AssetLockStatus::Consumed));
    persister
        .store(
            w,
            platform_wallet::changeset::PlatformWalletChangeSet {
                asset_locks: Some(cs),
                ..Default::default()
            },
        )
        .unwrap();
    drop(persister);
    let p2 = reopen(&path);
    let conn = p2.lock_conn_for_test();
    let feed = asset_locks::load_unconsumed(&conn, &w, &platform_wallet_storage::LoadCtx::strict())
        .unwrap();
    drop(conn);
    assert!(feed.is_empty(), "all-consumed wallet → empty feed");
}

/// A completed drain must remain discoverable by UUID after restart, without
/// making legacy consumed locks actionable again.
#[test]
fn should_restore_consumed_drain_operation_tombstones() {
    let (persister, _tmp, path) = fresh_persister();
    let w = wid(0xA6);
    ensure_wallet_meta(&persister, &w);
    let outpoint = op(0x30);
    let operation_id = [0xC5; 16];
    for status in [AssetLockStatus::Built, AssetLockStatus::Consumed] {
        let mut row = entry(outpoint, status);
        row.operation_id = Some(operation_id);
        persister
            .store(
                w,
                platform_wallet::changeset::PlatformWalletChangeSet {
                    asset_locks: Some(AssetLockChangeSet {
                        asset_locks: [(outpoint, row)].into_iter().collect(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        persister.flush(w).unwrap();
    }
    drop(persister);
    let reopened = reopen(&path);
    let conn = reopened.lock_conn_for_test();
    let locks =
        asset_locks::load_unconsumed(&conn, &w, &platform_wallet_storage::LoadCtx::strict())
            .unwrap();
    let restored = &locks[&0][&outpoint];
    assert_eq!(restored.operation_id, Some(operation_id));
    assert_eq!(restored.status, AssetLockStatus::Consumed);
}

#[test]
fn should_preserve_operation_id_when_legacy_snapshot_lacks_it() {
    let (persister, _tmp, _) = fresh_persister();
    let w = wid(0xA7);
    ensure_wallet_meta(&persister, &w);
    let outpoint = op(0x31);
    for id in [Some([7; 16]), None] {
        let mut row = entry(outpoint, AssetLockStatus::Broadcast);
        row.operation_id = id;
        persister
            .store(
                w,
                platform_wallet::changeset::PlatformWalletChangeSet {
                    asset_locks: Some(AssetLockChangeSet {
                        asset_locks: [(outpoint, row)].into_iter().collect(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    let conn = persister.lock_conn_for_test();
    let locks =
        asset_locks::load_unconsumed(&conn, &w, &platform_wallet_storage::LoadCtx::strict())
            .unwrap();
    assert_eq!(locks[&0][&outpoint].operation_id, Some([7; 16]));
}

#[test]
fn should_migrate_legacy_blob_without_reencoding_and_reject_invalid_operation_ids() {
    use platform_wallet_storage::sqlite::migrations;
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    migrations::runner()
        .set_target(refinery::Target::Version(18))
        .run(&mut conn)
        .unwrap();
    let w = wid(0xA8);
    conn.execute(
        "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, 'testnet', 0)",
        rusqlite::params![w.as_slice()],
    )
    .unwrap();
    let outpoint = op(0x32);
    let legacy = entry(outpoint, AssetLockStatus::Built);
    let bytes = asset_locks::encode_entry_for_test(&legacy).unwrap();
    let outpoint_bytes =
        platform_wallet_storage::sqlite::schema::blob::encode_outpoint(&outpoint).unwrap();
    conn.execute("INSERT INTO asset_locks (wallet_id, outpoint, status, account_index, identity_index, amount_duffs, lifecycle_blob)
                  VALUES (?1, ?2, 'built', 0, 0, 1000, ?3)",
                 rusqlite::params![w.as_slice(), outpoint_bytes, bytes]).unwrap();
    migrations::run(&mut conn).unwrap();
    let (after, id): (Vec<u8>, Option<Vec<u8>>) = conn
        .query_row(
            "SELECT lifecycle_blob, operation_id FROM asset_locks",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(after, bytes, "published lifecycle blobs must not change");
    assert!(id.is_none());
    let locks =
        asset_locks::load_unconsumed(&conn, &w, &platform_wallet_storage::LoadCtx::strict())
            .unwrap();
    assert_eq!(locks[&0][&outpoint].operation_id, None);
    assert!(conn
        .execute("UPDATE asset_locks SET operation_id = ?1", [vec![1_u8; 15]])
        .is_err());
    assert!(conn
        .execute(
            "UPDATE asset_locks SET operation_id = 'abcdefghijklmnop'",
            []
        )
        .is_err());
    conn.execute("UPDATE asset_locks SET operation_id = ?1", [vec![1_u8; 16]])
        .unwrap();
    assert!(conn
        .execute("UPDATE asset_locks SET operation_id = ?1", [vec![2_u8; 16]])
        .is_err());
    assert!(conn
        .execute("UPDATE asset_locks SET operation_id = NULL", [])
        .is_err());
}

#[test]
fn should_reject_conflicting_operation_id_before_mutating_any_stored_columns() {
    fn stored_row(
        conn: &rusqlite::Connection,
        wallet_id: &[u8; 32],
    ) -> Vec<rusqlite::types::Value> {
        conn.query_row(
            "SELECT * FROM asset_locks WHERE wallet_id = ?1",
            [wallet_id.as_slice()],
            |row| {
                (0..row.as_ref().column_count())
                    .map(|index| row.get(index))
                    .collect()
            },
        )
        .unwrap()
    }

    // Exercise both the regular upsert and the consumed-row terminal guard:
    // the conflict check runs before either path touches the row.
    for status in [AssetLockStatus::Broadcast, AssetLockStatus::Consumed] {
        let (persister, _tmp, path) = fresh_persister();
        let wallet_id = wid(0xAA);
        ensure_wallet_meta(&persister, &wallet_id);
        let outpoint = op(0x34);
        let mut original = entry(outpoint, status);
        original.operation_id = Some([8; 16]);
        persister
            .store(
                wallet_id,
                platform_wallet::changeset::PlatformWalletChangeSet {
                    asset_locks: Some(AssetLockChangeSet {
                        asset_locks: [(outpoint, original)].into_iter().collect(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();

        let mut incoming = entry(outpoint, AssetLockStatus::ChainLocked);
        incoming.operation_id = Some([9; 16]);
        incoming.account_index = 7;
        incoming.identity_index = 11;
        incoming.amount_duffs = 2_000;
        incoming.transaction.lock_time = 123;
        let changeset = AssetLockChangeSet {
            asset_locks: [(outpoint, incoming)].into_iter().collect(),
            ..Default::default()
        };
        let mut conn = persister.lock_conn_for_test();
        let before = stored_row(&conn, &wallet_id);
        let tx = conn.transaction().unwrap();
        assert!(matches!(
            asset_locks::apply(&tx, &wallet_id, &changeset),
            Err(WalletStorageError::BlobDecode {
                reason: "asset lock operation ID cannot change"
            })
        ));
        // The Rust validation must reject before SQL, rather than relying on
        // the immutable-UUID trigger or transaction rollback to preserve data.
        tx.commit().unwrap();
        assert_eq!(stored_row(&conn, &wallet_id), before);
        drop(conn);
        drop(persister);
        let reopened = reopen(&path);
        assert_eq!(
            stored_row(&reopened.lock_conn_for_test(), &wallet_id),
            before
        );
    }
}

#[test]
fn should_preserve_shielded_recipient_when_later_snapshot_lacks_it_and_reject_a_change() {
    let (persister, _tmp, path) = fresh_persister();
    let w = wid(0xA9);
    ensure_wallet_meta(&persister, &w);
    let outpoint = op(0x35);
    let recipient = recipient_bytes(0x11);
    let store = |persister: &platform_wallet_storage::SqlitePersister, row: AssetLockEntry| {
        persister.store(
            w,
            platform_wallet::changeset::PlatformWalletChangeSet {
                asset_locks: Some(AssetLockChangeSet {
                    asset_locks: [(outpoint, row)].into_iter().collect(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
    };
    let mut recorded = entry(outpoint, AssetLockStatus::Built);
    recorded.shielded_recipient = Some(recipient);
    store(&persister, recorded).unwrap();
    // A later snapshot without the recipient (a status advance) keeps it.
    store(&persister, entry(outpoint, AssetLockStatus::Broadcast)).unwrap();
    // A snapshot naming another recipient is refused before any write.
    let mut redirected = entry(outpoint, AssetLockStatus::ChainLocked);
    redirected.shielded_recipient = Some(recipient_bytes(0x12));
    assert!(store(&persister, redirected).is_err());
    drop(persister);

    let persister = reopen(&path);
    let conn = persister.lock_conn_for_test();
    let locks =
        asset_locks::load_unconsumed(&conn, &w, &platform_wallet_storage::LoadCtx::strict())
            .unwrap();
    let restored = &locks[&0][&outpoint];
    assert_eq!(restored.shielded_recipient, Some(recipient));
    assert_eq!(restored.status, AssetLockStatus::Broadcast);
    // The column refuses any length but 43 and never changes once set.
    assert!(conn
        .execute(
            "UPDATE asset_locks SET shielded_recipient = ?1",
            [vec![1_u8; 42]]
        )
        .is_err());
    assert!(conn
        .execute(
            "UPDATE asset_locks SET shielded_recipient = ?1",
            [recipient_bytes(0x13).to_vec()]
        )
        .is_err());
}

#[test]
fn should_fail_the_load_when_a_stored_shielded_recipient_has_the_wrong_length() {
    let (persister, _tmp, _) = fresh_persister();
    let w = wid(0xAB);
    ensure_wallet_meta(&persister, &w);
    let outpoint = op(0x36);
    persister
        .store(
            w,
            platform_wallet::changeset::PlatformWalletChangeSet {
                asset_locks: Some(AssetLockChangeSet {
                    asset_locks: [(outpoint, entry(outpoint, AssetLockStatus::Built))]
                        .into_iter()
                        .collect(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let conn = persister.lock_conn_for_test();
    // The CHECK constraint stops this at the SQL layer; bypass it to prove
    // the reader fails closed on its own rather than yielding a row with
    // no recipient (which a resume would pay to whatever the caller names).
    conn.execute_batch("PRAGMA ignore_check_constraints = ON")
        .unwrap();
    conn.execute(
        "UPDATE asset_locks SET shielded_recipient = ?1",
        [vec![0xff_u8; SHIELDED_RECIPIENT_SIZE - 1]],
    )
    .unwrap();
    conn.execute_batch("PRAGMA ignore_check_constraints = OFF")
        .unwrap();
    assert!(
        asset_locks::load_unconsumed(&conn, &w, &platform_wallet_storage::LoadCtx::strict())
            .is_err()
    );
}

#[test]
fn sqlite_advertises_asset_lock_shielded_recipients() {
    let (persister, _tmp, _) = fresh_persister();
    assert!(persister.persistence_capabilities().contains(
        platform_wallet::changeset::PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS
    ));
}

#[test]
fn should_preserve_identity_recipient_when_later_snapshot_lacks_it_and_reject_a_change() {
    let (persister, _tmp, path) = fresh_persister();
    let w = wid(0xAC);
    ensure_wallet_meta(&persister, &w);
    let outpoint = op(0x37);
    let recipient = Identifier::from([0x21; 32]);
    let store = |persister: &platform_wallet_storage::SqlitePersister, row: AssetLockEntry| {
        persister.store(
            w,
            platform_wallet::changeset::PlatformWalletChangeSet {
                asset_locks: Some(AssetLockChangeSet {
                    asset_locks: [(outpoint, row)].into_iter().collect(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
    };
    let unbound = |status| AssetLockEntry {
        funding_type: AssetLockFundingType::IdentityTopUpNotBound,
        ..entry(outpoint, status)
    };
    let mut recorded = unbound(AssetLockStatus::Built);
    recorded.identity_recipient = Some(recipient);
    store(&persister, recorded).unwrap();
    // A later snapshot without the recipient (a status advance) keeps it.
    store(&persister, unbound(AssetLockStatus::Broadcast)).unwrap();
    // A snapshot naming another identity is refused before any write.
    let mut redirected = unbound(AssetLockStatus::ChainLocked);
    redirected.identity_recipient = Some(Identifier::from([0x22; 32]));
    assert!(store(&persister, redirected).is_err());
    drop(persister);

    let persister = reopen(&path);
    let conn = persister.lock_conn_for_test();
    let locks =
        asset_locks::load_unconsumed(&conn, &w, &platform_wallet_storage::LoadCtx::strict())
            .unwrap();
    let restored = &locks[&0][&outpoint];
    assert_eq!(restored.identity_recipient, Some(recipient));
    assert_eq!(restored.status, AssetLockStatus::Broadcast);
    // The column refuses any length but 32 and never changes once set.
    assert!(conn
        .execute(
            "UPDATE asset_locks SET identity_recipient = ?1",
            [vec![1_u8; 31]]
        )
        .is_err());
    assert!(conn
        .execute(
            "UPDATE asset_locks SET identity_recipient = ?1",
            [vec![0x23_u8; 32]]
        )
        .is_err());
}

/// A completed external top-up stays a consumed tombstone across a restart,
/// with its recipient: otherwise a later sighting of its funding transaction
/// (completed on the InstantSend proof, mined after the restart) would be
/// rebuilt from the chain with no recipient and listed as an unassigned,
/// recoverable lock. A legacy consumed row with no recipient stays excluded.
#[test]
fn should_restore_consumed_identity_top_ups_that_record_their_recipient() {
    let (persister, _tmp, path) = fresh_persister();
    let w = wid(0xAE);
    ensure_wallet_meta(&persister, &w);
    let paid = op(0x39);
    let legacy = op(0x3A);
    let recipient = Identifier::from([0x24; 32]);
    let unbound = |outpoint, status| AssetLockEntry {
        funding_type: AssetLockFundingType::IdentityTopUpNotBound,
        ..entry(outpoint, status)
    };
    for status in [AssetLockStatus::Built, AssetLockStatus::Consumed] {
        let mut recorded = unbound(paid, status.clone());
        recorded.identity_recipient = Some(recipient);
        persister
            .store(
                w,
                platform_wallet::changeset::PlatformWalletChangeSet {
                    asset_locks: Some(AssetLockChangeSet {
                        asset_locks: [(paid, recorded), (legacy, unbound(legacy, status))]
                            .into_iter()
                            .collect(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        persister.flush(w).unwrap();
    }
    drop(persister);

    let persister = reopen(&path);
    let conn = persister.lock_conn_for_test();
    let locks =
        asset_locks::load_unconsumed(&conn, &w, &platform_wallet_storage::LoadCtx::strict())
            .unwrap();
    let restored = &locks[&0][&paid];
    assert_eq!(restored.status, AssetLockStatus::Consumed);
    assert_eq!(restored.identity_recipient, Some(recipient));
    assert!(
        !locks[&0].contains_key(&legacy),
        "a consumed row without a recipient stays out of the feed"
    );
}

/// A consumed row is terminal, so a snapshot naming another identity for it
/// is stale rather than a redirect: it is skipped without failing the
/// changeset, the row keeps its recipient, and the changeset's other rows
/// are still written.
#[test]
fn should_skip_a_conflicting_recipient_for_a_consumed_row_without_failing_the_store() {
    let (persister, _tmp, _) = fresh_persister();
    let w = wid(0xAF);
    ensure_wallet_meta(&persister, &w);
    let paid = op(0x3B);
    let other = op(0x3C);
    let recipient = Identifier::from([0x25; 32]);
    let unbound = |outpoint, status| AssetLockEntry {
        funding_type: AssetLockFundingType::IdentityTopUpNotBound,
        ..entry(outpoint, status)
    };
    let store = |rows: Vec<(OutPoint, AssetLockEntry)>| {
        persister
            .store(
                w,
                platform_wallet::changeset::PlatformWalletChangeSet {
                    asset_locks: Some(AssetLockChangeSet {
                        asset_locks: rows.into_iter().collect(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .and_then(|()| persister.flush(w))
    };
    let mut consumed = unbound(paid, AssetLockStatus::Consumed);
    consumed.identity_recipient = Some(recipient);
    store(vec![(paid, consumed)]).unwrap();

    for status in [
        AssetLockStatus::RecoveredFromChain,
        AssetLockStatus::Consumed,
    ] {
        let mut conflicting = unbound(paid, status);
        conflicting.identity_recipient = Some(Identifier::from([0x26; 32]));
        store(vec![
            (paid, conflicting),
            (other, unbound(other, AssetLockStatus::Broadcast)),
        ])
        .expect("a stale snapshot of a consumed row does not fail the store");
    }

    let conn = persister.lock_conn_for_test();
    let locks =
        asset_locks::load_unconsumed(&conn, &w, &platform_wallet_storage::LoadCtx::strict())
            .unwrap();
    let restored = &locks[&0][&paid];
    assert_eq!(restored.identity_recipient, Some(recipient));
    assert_eq!(restored.status, AssetLockStatus::Consumed);
    assert_eq!(locks[&0][&other].status, AssetLockStatus::Broadcast);
}

#[test]
fn should_fail_the_load_when_a_stored_identity_recipient_has_the_wrong_length() {
    let (persister, _tmp, _) = fresh_persister();
    let w = wid(0xAD);
    ensure_wallet_meta(&persister, &w);
    let outpoint = op(0x38);
    persister
        .store(
            w,
            platform_wallet::changeset::PlatformWalletChangeSet {
                asset_locks: Some(AssetLockChangeSet {
                    asset_locks: [(outpoint, entry(outpoint, AssetLockStatus::Built))]
                        .into_iter()
                        .collect(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let conn = persister.lock_conn_for_test();
    // The CHECK constraint stops this at the SQL layer; bypass it to prove
    // the reader fails closed on its own rather than yielding a row with no
    // recipient (which would read as an unassigned lock).
    conn.execute_batch("PRAGMA ignore_check_constraints = ON")
        .unwrap();
    conn.execute(
        "UPDATE asset_locks SET identity_recipient = ?1",
        [vec![0xff_u8; 31]],
    )
    .unwrap();
    conn.execute_batch("PRAGMA ignore_check_constraints = OFF")
        .unwrap();
    assert!(
        asset_locks::load_unconsumed(&conn, &w, &platform_wallet_storage::LoadCtx::strict())
            .is_err()
    );
}

#[test]
fn should_advertise_asset_lock_identity_recipients() {
    let (persister, _tmp, _) = fresh_persister();
    assert!(persister.persistence_capabilities().contains(
        platform_wallet::changeset::PersistenceCapabilities::ASSET_LOCK_IDENTITY_RECIPIENTS
    ));
}

fn recipient_bytes(seed_byte: u8) -> ShieldedRecipientRaw {
    [seed_byte; SHIELDED_RECIPIENT_SIZE]
}

/// The point read sees a `Consumed` row the rehydration feed drops, keeps
/// it across a reopen, returns a live row's status, and `None` for an
/// outpoint the wallet never stored or another wallet's row.
#[test]
fn should_read_an_asset_locks_status_by_outpoint_including_consumed_after_reopen() {
    let (persister, _tmp, path) = fresh_persister();
    let w = wid(0xA6);
    let other = wid(0xA7);
    ensure_wallet_meta(&persister, &w);
    ensure_wallet_meta(&persister, &other);
    let consumed = op(0x30);
    let live = op(0x31);
    let mut cs = AssetLockChangeSet::default();
    cs.asset_locks
        .insert(consumed, entry(consumed, AssetLockStatus::Consumed));
    cs.asset_locks
        .insert(live, entry(live, AssetLockStatus::InstantSendLocked));
    persister
        .store(
            w,
            platform_wallet::changeset::PlatformWalletChangeSet {
                asset_locks: Some(cs),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        persister.asset_lock_status(&w, &consumed).unwrap(),
        Some(AssetLockStatus::Consumed)
    );
    drop(persister);

    let p2 = reopen(&path);
    assert_eq!(
        p2.asset_lock_status(&w, &consumed).unwrap(),
        Some(AssetLockStatus::Consumed),
        "a consumed row reads back after a reopen"
    );
    assert_eq!(
        p2.asset_lock_status(&w, &live).unwrap(),
        Some(AssetLockStatus::InstantSendLocked)
    );
    assert_eq!(p2.asset_lock_status(&w, &op(0x32)).unwrap(), None);
    assert_eq!(
        p2.asset_lock_status(&other, &consumed).unwrap(),
        None,
        "another wallet's row is not this wallet's"
    );
}

/// Plant a row whose typed status says `consumed` while its lifecycle blob
/// says `Built`.
fn plant_consumed_column_over_built_blob(
    persister: &platform_wallet_storage::SqlitePersister,
    w: &platform_wallet::wallet::platform_wallet::WalletId,
    outpoint: OutPoint,
) {
    use platform_wallet_storage::sqlite::schema::blob;
    ensure_wallet_meta(persister, w);
    let conn = persister.lock_conn_for_test();
    conn.execute(
        "INSERT INTO asset_locks \
            (wallet_id, outpoint, status, account_index, identity_index, amount_duffs, lifecycle_blob) \
         VALUES (?1, ?2, 'consumed', 0, 0, 1000, ?3)",
        rusqlite::params![
            w.as_slice(),
            blob::encode_outpoint(&outpoint).unwrap(),
            asset_locks::encode_entry_for_test(&entry(outpoint, AssetLockStatus::Built)).unwrap()
        ],
    )
    .expect("plant asset-lock status drift");
}

/// Status drift through the point read: Strict refuses it with the named
/// error; Recovery returns the sticky `Consumed` and adds one drift per
/// read to the degradation snapshot.
#[test]
fn should_follow_the_load_policy_when_a_point_read_meets_status_drift() {
    use platform_wallet_storage::LoadSite;
    let w = wid(0xA8);
    let drifted = op(0x40);

    let (strict, _tmp, _path) = fresh_persister();
    plant_consumed_column_over_built_blob(&strict, &w, drifted);
    assert!(matches!(
        strict.asset_lock_status(&w, &drifted),
        Err(WalletStorageError::AssetLockStatusMismatch { .. })
    ));
    assert!(!strict.last_load_degradation().degraded);

    let (recovery, _tmp, _path) = common::fresh_recovery_persister(|strict| {
        plant_consumed_column_over_built_blob(strict, &w, drifted);
    });
    for reads in 1..=2 {
        assert_eq!(
            recovery.asset_lock_status(&w, &drifted).unwrap(),
            Some(AssetLockStatus::Consumed),
            "consumption is sticky"
        );
        let degradation = recovery.last_load_degradation();
        assert!(degradation.degraded);
        assert_eq!(
            degradation
                .by_site
                .get(&LoadSite::AssetLockStatusDrift)
                .copied(),
            Some(reads),
            "{:?}",
            degradation.by_site
        );
        assert_eq!(degradation.total, reads);
    }
}

/// A lock that ended with a completion receipt (`DrainCompleted`, `Refunded`)
/// reads back as exactly that, though its typed column projects it to
/// `consumed`.
#[test]
fn should_read_a_completion_receipt_back_as_itself() {
    let (persister, _tmp, _path) = fresh_persister();
    let w = wid(0xA9);
    ensure_wallet_meta(&persister, &w);
    let receipts = [
        (op(0x41), AssetLockStatus::DrainCompleted),
        (op(0x43), AssetLockStatus::Refunded),
    ];
    let mut cs = AssetLockChangeSet::default();
    for (out_point, status) in &receipts {
        cs.asset_locks
            .insert(*out_point, entry(*out_point, status.clone()));
    }
    persister
        .store(
            w,
            platform_wallet::changeset::PlatformWalletChangeSet {
                asset_locks: Some(cs),
                ..Default::default()
            },
        )
        .unwrap();
    for (out_point, status) in receipts {
        assert_eq!(
            persister.asset_lock_status(&w, &out_point).unwrap(),
            Some(status)
        );
    }
    assert!(!persister.last_load_degradation().degraded);
}

/// Under `FlushMode::Manual` a stored lock is in the write buffer, not the
/// committed table: the point read sees none until the flush.
#[test]
fn should_not_see_a_buffered_lock_until_its_flush() {
    let (persister, _tmp, _path) = common::fresh_persister_with_mode(common::FlushMode::Manual);
    let w = wid(0xAA);
    ensure_wallet_meta(&persister, &w);
    let buffered = op(0x42);
    let mut cs = AssetLockChangeSet::default();
    cs.asset_locks.insert(
        buffered,
        entry(buffered, AssetLockStatus::InstantSendLocked),
    );
    persister
        .store(
            w,
            platform_wallet::changeset::PlatformWalletChangeSet {
                asset_locks: Some(cs),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(persister.asset_lock_status(&w, &buffered).unwrap(), None);
    persister.flush(w).unwrap();
    assert_eq!(
        persister.asset_lock_status(&w, &buffered).unwrap(),
        Some(AssetLockStatus::InstantSendLocked)
    );
}

fn store_locks(
    persister: &platform_wallet_storage::SqlitePersister,
    w: platform_wallet::wallet::platform_wallet::WalletId,
    locks: AssetLockChangeSet,
) {
    persister
        .store(
            w,
            platform_wallet::changeset::PlatformWalletChangeSet {
                asset_locks: Some(locks),
                ..Default::default()
            },
        )
        .unwrap();
}

fn unbound_entry(op: OutPoint, status: AssetLockStatus) -> AssetLockEntry {
    AssetLockEntry {
        funding_type: AssetLockFundingType::IdentityTopUpNotBound,
        ..entry(op, status)
    }
}

/// An assignment sets the recipient column alone: a status the row reached
/// after the wallet read it (a ChainLock sync recorded) stays, and the
/// recipient survives a reopen. Assigning the recorded identity again is
/// accepted; another identity, a consumed row and an outpoint with no row are
/// refused as constraints, and nothing changes.
#[test]
fn should_assign_only_the_identity_recipient_of_a_stored_row() {
    use platform_wallet::changeset::PersistenceErrorKind;

    let (persister, _tmp, path) = fresh_persister();
    let w = wid(0xB1);
    ensure_wallet_meta(&persister, &w);
    let unassigned = op(0x51);
    let consumed = op(0x52);
    let mut cs = AssetLockChangeSet::default();
    cs.asset_locks.insert(
        unassigned,
        unbound_entry(unassigned, AssetLockStatus::ChainLocked),
    );
    cs.asset_locks
        .insert(consumed, unbound_entry(consumed, AssetLockStatus::Consumed));
    store_locks(&persister, w, cs);
    let identity = Identifier::from([0x31; 32]);

    persister
        .assign_asset_lock_identity_recipient(w, unassigned, identity)
        .expect("an unassigned row takes the recipient");
    persister
        .assign_asset_lock_identity_recipient(w, unassigned, identity)
        .expect("assigning the recorded identity again is accepted");
    for (outpoint, requested) in [
        (unassigned, Identifier::from([0x32; 32])),
        (consumed, identity),
        (op(0x53), identity),
    ] {
        let refused = persister
            .assign_asset_lock_identity_recipient(w, outpoint, requested)
            .expect_err("refused");
        assert_eq!(
            refused.kind(),
            Some(PersistenceErrorKind::Constraint),
            "{refused:?}"
        );
        assert!(
            refused.left_buffer_committed(),
            "a refusal after the buffer's commit dropped nothing: {refused:?}"
        );
    }
    drop(persister);

    let persister = reopen(&path);
    let conn = persister.lock_conn_for_test();
    let locks =
        asset_locks::load_state(&conn, &w, &platform_wallet_storage::LoadCtx::strict()).unwrap();
    let restored = &locks[&0][&unassigned];
    assert_eq!(restored.identity_recipient, Some(identity));
    assert_eq!(
        restored.status,
        AssetLockStatus::ChainLocked,
        "the row's status is the one stored, not a snapshot's"
    );
    assert_eq!(locks[&0][&consumed].identity_recipient, None);
    assert!(!locks[&0].contains_key(&op(0x53)), "no row was inserted");
}

/// Under `FlushMode::Manual` an assignment first writes what was buffered
/// before it, so a removal stored earlier (a sweep) lands first and the
/// assignment finds no row, rather than the removal deleting a recipient
/// reported as assigned. Nothing of a refused assignment stays buffered.
#[test]
fn should_write_buffered_changes_before_an_assignment() {
    let (persister, _tmp, _path) = common::fresh_persister_with_mode(common::FlushMode::Manual);
    let w = wid(0xB2);
    ensure_wallet_meta(&persister, &w);
    let swept = op(0x54);
    let mut cs = AssetLockChangeSet::default();
    cs.asset_locks
        .insert(swept, unbound_entry(swept, AssetLockStatus::Broadcast));
    store_locks(&persister, w, cs);
    persister.flush(w).unwrap();
    store_locks(
        &persister,
        w,
        AssetLockChangeSet {
            removed: [swept].into(),
            ..Default::default()
        },
    );

    let refused = persister
        .assign_asset_lock_identity_recipient(w, swept, Identifier::from([0x33; 32]))
        .expect_err("the swept row is gone");
    assert!(
        refused.left_buffer_committed(),
        "the sweep before it was written, not dropped: {refused:?}"
    );
    assert!(!persister.buffer_has_changeset_for_test(&w));
    assert_eq!(persister.asset_lock_status(&w, &swept).unwrap(), None);
}

fn platform_address_recipients(payee: u8) -> platform_wallet::changeset::PlatformAddressRecipients {
    use dpp::address_funds::PlatformAddress;
    platform_wallet::changeset::PlatformAddressRecipients::new(
        [
            (PlatformAddress::P2pkh([payee; 20]), Some(1_000_000)),
            (PlatformAddress::P2pkh([0x01; 20]), None),
        ]
        .into(),
    )
    .expect("one remainder")
}

/// An external Platform-address funding with `recipients` recorded.
fn external_funding(
    outpoint: OutPoint,
    status: AssetLockStatus,
    recipients: Option<u8>,
) -> AssetLockEntry {
    AssetLockEntry {
        funding_type: AssetLockFundingType::AssetLockAddressTopUp,
        platform_address_recipients: recipients.map(platform_address_recipients),
        ..entry(outpoint, status)
    }
}

/// The recipients of an external funding survive a reopen with the row, a
/// later snapshot without them keeps them, a snapshot naming others is
/// refused, and a row stored before the column existed loads with none.
#[test]
fn should_preserve_platform_address_recipients_and_reject_a_change() {
    let (persister, _tmp, path) = fresh_persister();
    let w = wid(0xB0);
    ensure_wallet_meta(&persister, &w);
    let outpoint = op(0x3D);
    let legacy = op(0x3E);
    let store = |persister: &platform_wallet_storage::SqlitePersister, row: AssetLockEntry| {
        persister.store(
            w,
            platform_wallet::changeset::PlatformWalletChangeSet {
                asset_locks: Some(AssetLockChangeSet {
                    asset_locks: [(row.out_point, row)].into_iter().collect(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
    };
    store(
        &persister,
        external_funding(outpoint, AssetLockStatus::Built, Some(0x21)),
    )
    .unwrap();
    store(
        &persister,
        external_funding(outpoint, AssetLockStatus::Broadcast, None),
    )
    .unwrap();
    assert!(store(
        &persister,
        external_funding(outpoint, AssetLockStatus::ChainLocked, Some(0x22)),
    )
    .is_err());
    store(
        &persister,
        external_funding(legacy, AssetLockStatus::Broadcast, None),
    )
    .unwrap();
    drop(persister);

    let persister = reopen(&path);
    let conn = persister.lock_conn_for_test();
    let locks =
        asset_locks::load_unconsumed(&conn, &w, &platform_wallet_storage::LoadCtx::strict())
            .unwrap();
    let restored = &locks[&0][&outpoint];
    assert_eq!(
        restored.platform_address_recipients,
        Some(platform_address_recipients(0x21))
    );
    assert_eq!(restored.status, AssetLockStatus::Broadcast);
    assert_eq!(locks[&0][&legacy].platform_address_recipients, None);
    // The column refuses an empty or over-long value and never changes once
    // set.
    for refused in [vec![], vec![1_u8; 8193]] {
        assert!(conn
            .execute(
                "UPDATE asset_locks SET platform_address_recipients = ?1 \
                 WHERE platform_address_recipients IS NULL",
                [refused]
            )
            .is_err());
    }
    assert!(conn
        .execute(
            "UPDATE asset_locks SET platform_address_recipients = ?1 \
             WHERE platform_address_recipients IS NOT NULL",
            [platform_address_recipients(0x23).to_bytes()]
        )
        .is_err());
}

/// Recipients at every address width survive a commit and a reopen under
/// the strict load: a post-quantum (33-byte) payee beside 21-byte ones, and
/// the widest map consensus admits (127 post-quantum payees and a
/// post-quantum remainder).
#[test]
fn should_restore_platform_address_recipients_of_every_address_width() {
    use dpp::address_funds::PlatformAddress;
    use platform_wallet::changeset::PlatformAddressRecipients;

    let (persister, _tmp, path) = fresh_persister();
    let w = wid(0xB1);
    ensure_wallet_meta(&persister, &w);
    let mixed = PlatformAddressRecipients::new(
        [
            (PlatformAddress::P2pkh([0x21; 20]), Some(1_000_000)),
            (PlatformAddress::P2pqkh([0x22; 32]), Some(2_000_000)),
            (PlatformAddress::P2pkh([0x01; 20]), None),
        ]
        .into(),
    )
    .expect("one remainder");
    let widest = PlatformAddressRecipients::new(
        (0..127u16)
            .map(|i| {
                let mut hash = [0u8; 32];
                hash[..2].copy_from_slice(&i.to_be_bytes());
                (PlatformAddress::P2pqkh(hash), Some(1))
            })
            .chain([(PlatformAddress::P2pqsh([0xff; 32]), None)])
            .collect(),
    )
    .expect("fits");
    let rows = [(op(0x4D), mixed.clone()), (op(0x4E), widest.clone())];
    for (outpoint, recipients) in &rows {
        persister
            .store(
                w,
                platform_wallet::changeset::PlatformWalletChangeSet {
                    asset_locks: Some(AssetLockChangeSet {
                        asset_locks: [(
                            *outpoint,
                            AssetLockEntry {
                                funding_type: AssetLockFundingType::AssetLockAddressTopUp,
                                platform_address_recipients: Some(recipients.clone()),
                                ..entry(*outpoint, AssetLockStatus::Broadcast)
                            },
                        )]
                        .into_iter()
                        .collect(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    drop(persister);

    let persister = reopen(&path);
    let conn = persister.lock_conn_for_test();
    let locks =
        asset_locks::load_unconsumed(&conn, &w, &platform_wallet_storage::LoadCtx::strict())
            .unwrap();
    for (outpoint, recipients) in &rows {
        assert_eq!(
            locks[&0][outpoint].platform_address_recipients.as_ref(),
            Some(recipients)
        );
    }
}

/// A stored record that cannot be read fails the load rather than yielding a
/// row with none, which a resume would consume as an owned funding.
#[test]
fn should_fail_the_load_when_stored_platform_address_recipients_are_malformed() {
    let (persister, _tmp, _) = fresh_persister();
    let w = wid(0xB1);
    ensure_wallet_meta(&persister, &w);
    let outpoint = op(0x3F);
    persister
        .store(
            w,
            platform_wallet::changeset::PlatformWalletChangeSet {
                asset_locks: Some(AssetLockChangeSet {
                    asset_locks: [(
                        outpoint,
                        external_funding(outpoint, AssetLockStatus::Built, None),
                    )]
                    .into_iter()
                    .collect(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let conn = persister.lock_conn_for_test();
    conn.execute(
        "UPDATE asset_locks SET platform_address_recipients = ?1",
        [vec![0x09_u8, 0, 1]],
    )
    .unwrap();
    let err = asset_locks::load_unconsumed(&conn, &w, &platform_wallet_storage::LoadCtx::strict())
        .expect_err("a malformed record fails the load");
    // The decoder's reason survives as the error's source.
    assert!(
        matches!(
            err,
            platform_wallet_storage::WalletStorageError::PlatformAddressRecipientsDecode { .. }
        ),
        "{err:?}"
    );
    assert!(std::error::Error::source(&err).is_some());
}

/// Recipients are restored as stored, whatever the lock's funding type: the
/// pairing is checked where a lock is built and consumed, and refusing it
/// here could leave a wallet that no longer loads (the funding type is
/// last-write-wins, the recipients immutable).
#[test]
fn should_restore_platform_address_recipients_on_any_funding_type_as_stored() {
    let (persister, _tmp, _) = fresh_persister();
    let w = wid(0xB3);
    ensure_wallet_meta(&persister, &w);
    let outpoint = op(0x40);
    persister
        .store(
            w,
            platform_wallet::changeset::PlatformWalletChangeSet {
                asset_locks: Some(AssetLockChangeSet {
                    asset_locks: [(
                        outpoint,
                        AssetLockEntry {
                            funding_type: AssetLockFundingType::IdentityTopUp,
                            ..entry(outpoint, AssetLockStatus::Built)
                        },
                    )]
                    .into_iter()
                    .collect(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let conn = persister.lock_conn_for_test();
    conn.execute(
        "UPDATE asset_locks SET platform_address_recipients = ?1",
        [platform_address_recipients(0x44).to_bytes()],
    )
    .unwrap();
    let locks =
        asset_locks::load_unconsumed(&conn, &w, &platform_wallet_storage::LoadCtx::strict())
            .expect("restored as stored");
    assert_eq!(
        locks[&0][&outpoint].platform_address_recipients,
        Some(platform_address_recipients(0x44))
    );
}

/// A completed external funding stays a consumed tombstone across a restart,
/// with its recipients: rebuilt from the chain without them, it would be
/// offered as the wallet's own lock. A consumed row without recipients stays
/// excluded.
#[test]
fn should_restore_consumed_external_fundings_that_record_their_recipients() {
    let (persister, _tmp, path) = fresh_persister();
    let w = wid(0xB2);
    ensure_wallet_meta(&persister, &w);
    let paid = op(0x40);
    let owned = op(0x41);
    for status in [AssetLockStatus::Built, AssetLockStatus::Consumed] {
        persister
            .store(
                w,
                platform_wallet::changeset::PlatformWalletChangeSet {
                    asset_locks: Some(AssetLockChangeSet {
                        asset_locks: [
                            (paid, external_funding(paid, status.clone(), Some(0x24))),
                            (owned, external_funding(owned, status, None)),
                        ]
                        .into_iter()
                        .collect(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        persister.flush(w).unwrap();
    }
    drop(persister);

    let persister = reopen(&path);
    let conn = persister.lock_conn_for_test();
    let locks =
        asset_locks::load_unconsumed(&conn, &w, &platform_wallet_storage::LoadCtx::strict())
            .unwrap();
    let restored = &locks[&0][&paid];
    assert_eq!(restored.status, AssetLockStatus::Consumed);
    assert_eq!(
        restored.platform_address_recipients,
        Some(platform_address_recipients(0x24))
    );
    assert!(
        !locks[&0].contains_key(&owned),
        "a consumed row without recipients stays out of the feed"
    );
}

/// A late live snapshot carrying the recipients, flushed after the
/// recipient-less `Consumed` one, leaves the row a folded write leaves: still
/// consumed, with the recipients filled in and the higher minimum payout
/// kept, so the tombstone is restored.
#[test]
fn should_fill_late_recipients_on_a_consumed_row() {
    let (persister, _tmp, path) = fresh_persister();
    let w = wid(0xB3);
    ensure_wallet_meta(&persister, &w);
    let paid = op(0x42);
    let mut consumed = external_funding(paid, AssetLockStatus::Consumed, None);
    consumed.minimum_recipient_credits = Some(5_000);
    let mut late = external_funding(paid, AssetLockStatus::Broadcast, Some(0x25));
    late.minimum_recipient_credits = Some(9_000);
    for row in [consumed, late] {
        persister
            .store(
                w,
                platform_wallet::changeset::PlatformWalletChangeSet {
                    asset_locks: Some(AssetLockChangeSet {
                        asset_locks: [(paid, row)].into_iter().collect(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        persister.flush(w).unwrap();
    }
    drop(persister);

    let persister = reopen(&path);
    let conn = persister.lock_conn_for_test();
    let locks =
        asset_locks::load_unconsumed(&conn, &w, &platform_wallet_storage::LoadCtx::strict())
            .unwrap();
    let restored = &locks[&0][&paid];
    assert_eq!(restored.status, AssetLockStatus::Consumed);
    assert_eq!(
        restored.platform_address_recipients,
        Some(platform_address_recipients(0x25))
    );
    assert_eq!(restored.minimum_recipient_credits, Some(9_000));
}

#[test]
fn should_advertise_asset_lock_platform_address_recipients() {
    let (persister, _tmp, _) = fresh_persister();
    assert!(persister.persistence_capabilities().contains(
        platform_wallet::changeset::PersistenceCapabilities::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS
    ));
}
