#![allow(clippy::field_reassign_with_default)]

//! The status-filtered asset-lock reader excludes terminal `Consumed`
//! rows so a spent one-shot lock never resurrects as actionable on
//! rehydration, while the historical row stays on disk.

use crate::common;

use common::{ensure_wallet_meta, fresh_persister, fresh_recovery_persister, wid};
use dashcore::{OutPoint, Transaction, Txid};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use platform_wallet::changeset::{
    AssetLockChangeSet, AssetLockEntry, PersistenceError, PlatformWalletChangeSet,
    PlatformWalletPersistence, ShieldedRecipientRaw, SHIELDED_RECIPIENT_SIZE,
};
use platform_wallet::wallet::asset_lock::tracked::AssetLockStatus;
use platform_wallet::wallet::platform_wallet::WalletId;
use platform_wallet_storage::sqlite::error::WalletStorageError;
use platform_wallet_storage::sqlite::schema::{asset_locks, blob};
use platform_wallet_storage::{LoadCtx, LoadSite, SqlitePersister, SqlitePersisterConfig};

fn reopen(path: &std::path::Path) -> SqlitePersister {
    SqlitePersister::open(SqlitePersisterConfig::new(path)).expect("reopen")
}

fn load_startup_locks(
    persister: &SqlitePersister,
    wallet_id: &WalletId,
) -> asset_locks::AssetLocksByAccount {
    persister
        .load()
        .expect("public SQLite startup load")
        .wallets
        .remove(wallet_id)
        .expect("wallet present in startup state")
        .unused_asset_locks
}

#[track_caller]
fn typed(err: PersistenceError) -> WalletStorageError {
    let PersistenceError::Backend { source, .. } = err else {
        panic!("expected a typed backend error, got {err:?}");
    };
    *source
        .downcast::<WalletStorageError>()
        .expect("backend source must be a WalletStorageError")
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
    let legacy_feed = {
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
        let unfiltered = asset_locks::load_state(&conn, &w, &LoadCtx::strict()).unwrap();
        let all_ops: Vec<_> = unfiltered
            .values()
            .flat_map(|m| m.keys().copied())
            .collect();
        assert!(
            all_ops.contains(&op_consumed),
            "unfiltered load_state must still see Consumed (historical)"
        );

        asset_locks::load_unconsumed(&conn, &w, &LoadCtx::strict()).unwrap()
    };

    // (b)+(c) the public startup path (`load_unconsumed_with_credit_accounting`)
    // and legacy `load_unconsumed` reader both exclude Consumed and keep the rest.
    let startup_feed = load_startup_locks(&p2, &w);
    for feed in [&startup_feed, &legacy_feed] {
        let feed_ops: Vec<_> = feed.values().flat_map(|m| m.keys().copied()).collect();
        assert!(
            !feed_ops.contains(&op_consumed),
            "Consumed must NOT resurrect in the rehydration feed"
        );
        assert!(feed_ops.contains(&op_built), "Built must survive");
        assert!(feed_ops.contains(&op_cl), "ChainLocked must survive");
        assert_eq!(feed_ops.len(), 2);
    }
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
            PlatformWalletChangeSet {
                asset_locks: Some(cs),
                ..Default::default()
            },
        )
        .unwrap();
    drop(persister);
    let p2 = reopen(&path);
    let startup_feed = load_startup_locks(&p2, &w);
    assert!(
        startup_feed.is_empty(),
        "all-consumed wallet → empty startup feed"
    );
    let conn = p2.lock_conn_for_test();
    let legacy_feed = asset_locks::load_unconsumed(&conn, &w, &LoadCtx::strict()).unwrap();
    drop(conn);
    assert!(legacy_feed.is_empty(), "all-consumed wallet → empty feed");
}

/// Completed drains (`Consumed` and `DrainCompleted` with an operation ID) must
/// remain discoverable by UUID after restart through the public SQLite startup
/// path, without making legacy consumed locks actionable again.
#[test]
fn should_restore_consumed_drain_operation_tombstones() {
    let (persister, _tmp, path) = fresh_persister();
    let w = wid(0xA6);
    ensure_wallet_meta(&persister, &w);
    let consumed_outpoint = op(0x30);
    let consumed_operation_id = [0xC5; 16];
    for status in [AssetLockStatus::Built, AssetLockStatus::Consumed] {
        let mut row = entry(consumed_outpoint, status);
        row.operation_id = Some(consumed_operation_id);
        persister
            .store(
                w,
                PlatformWalletChangeSet {
                    asset_locks: Some(AssetLockChangeSet {
                        asset_locks: [(consumed_outpoint, row)].into_iter().collect(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        persister.flush(w).unwrap();
    }
    let drain_completed_outpoint = op(0x37);
    let drain_completed_operation_id = [0xC6; 16];
    let mut drain_completed = entry(drain_completed_outpoint, AssetLockStatus::DrainCompleted);
    drain_completed.operation_id = Some(drain_completed_operation_id);
    let legacy_consumed_outpoint = op(0x38);
    let legacy_consumed = entry(legacy_consumed_outpoint, AssetLockStatus::Consumed);
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                asset_locks: Some(AssetLockChangeSet {
                    asset_locks: [
                        (drain_completed_outpoint, drain_completed),
                        (legacy_consumed_outpoint, legacy_consumed),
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
    drop(persister);

    let reopened = reopen(&path);
    let startup_locks = load_startup_locks(&reopened, &w);
    assert!(!reopened.last_load_degradation().degraded);
    let legacy_locks = {
        let conn = reopened.lock_conn_for_test();
        asset_locks::load_unconsumed(&conn, &w, &LoadCtx::strict()).unwrap()
    };

    for locks in [&startup_locks, &legacy_locks] {
        let restored_consumed = &locks[&0][&consumed_outpoint];
        assert_eq!(restored_consumed.operation_id, Some(consumed_operation_id));
        assert_eq!(restored_consumed.status, AssetLockStatus::Consumed);

        let restored_drain = &locks[&0][&drain_completed_outpoint];
        assert_eq!(
            restored_drain.operation_id,
            Some(drain_completed_operation_id)
        );
        assert_eq!(restored_drain.status, AssetLockStatus::DrainCompleted);

        assert!(
            !locks[&0].contains_key(&legacy_consumed_outpoint),
            "legacy consumed lock without operation_id must stay excluded"
        );
        assert_eq!(locks[&0].len(), 2);
    }
}

/// Status drift on consumed drain-operation tombstones (`operation_id IS NOT NULL`)
/// must follow the load policy through the public SQLite startup path: Strict
/// rejects it, while Recovery records `AssetLockStatusDrift`, keeps consumption
/// sticky (preserving `DrainCompleted`), retains the UUID tombstone, and excludes
/// the drifted row from credit accounting.
#[test]
fn should_follow_the_load_policy_when_a_consumed_drain_tombstone_meets_status_drift() {
    let w = wid(0xAC);
    let consumed_col_drifted = op(0x43);
    let consumed_op_id = [0xD1; 16];
    let drain_blob_drifted = op(0x44);
    let drain_op_id = [0xD2; 16];

    let seed = |persister: &SqlitePersister| {
        plant_drifted_drain_tombstone(
            persister,
            &w,
            consumed_col_drifted,
            "consumed",
            AssetLockStatus::Built,
            consumed_op_id,
        );
        plant_drifted_drain_tombstone(
            persister,
            &w,
            drain_blob_drifted,
            "built",
            AssetLockStatus::DrainCompleted,
            drain_op_id,
        );
    };

    let (strict, _tmp, _path) = fresh_persister();
    seed(&strict);
    let err = strict
        .load()
        .expect_err("strict must reject drifted drain tombstone");
    assert!(matches!(
        typed(err),
        WalletStorageError::AssetLockStatusMismatch { .. }
    ));
    {
        let conn = strict.lock_conn_for_test();
        assert!(matches!(
            asset_locks::load_unconsumed(&conn, &w, &LoadCtx::strict()),
            Err(WalletStorageError::AssetLockStatusMismatch { .. })
        ));
    }

    let (recovery, _tmp, _path) = fresh_recovery_persister(seed);
    let state = recovery
        .load()
        .expect("recovery tolerates status drift on drain tombstones");
    let wallet_state = &state.wallets[&w];
    let startup_locks = &wallet_state.unused_asset_locks;

    let degradation = recovery.last_load_degradation();
    assert!(degradation.degraded);
    assert_eq!(
        degradation
            .by_site
            .get(&LoadSite::AssetLockStatusDrift)
            .copied(),
        Some(2),
        "{:?}",
        degradation.by_site
    );
    assert_eq!(degradation.total, 2);

    assert!(wallet_state
        .asset_lock_credit_accounting
        .excluded_restored_locks
        .contains(&consumed_col_drifted));
    assert!(wallet_state
        .asset_lock_credit_accounting
        .excluded_restored_locks
        .contains(&drain_blob_drifted));
    assert!(wallet_state
        .asset_lock_credit_accounting
        .historic_owned_credits
        .is_empty());

    let legacy_ctx = LoadCtx::recovery();
    let legacy_locks = {
        let conn = recovery.lock_conn_for_test();
        asset_locks::load_unconsumed(&conn, &w, &legacy_ctx).unwrap()
    };
    assert_eq!(
        legacy_ctx
            .degradation()
            .by_site
            .get(&LoadSite::AssetLockStatusDrift)
            .copied(),
        Some(2)
    );

    for locks in [startup_locks, &legacy_locks] {
        let sticky_consumed = &locks[&0][&consumed_col_drifted];
        assert_eq!(sticky_consumed.status, AssetLockStatus::Consumed);
        assert_eq!(sticky_consumed.operation_id, Some(consumed_op_id));

        let preserved_drain = &locks[&0][&drain_blob_drifted];
        assert_eq!(preserved_drain.status, AssetLockStatus::DrainCompleted);
        assert_eq!(preserved_drain.operation_id, Some(drain_op_id));
        assert_eq!(locks[&0].len(), 2);
    }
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
                PlatformWalletChangeSet {
                    asset_locks: Some(AssetLockChangeSet {
                        asset_locks: [(outpoint, row)].into_iter().collect(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    let startup_locks = load_startup_locks(&persister, &w);
    assert_eq!(startup_locks[&0][&outpoint].operation_id, Some([7; 16]));
    let conn = persister.lock_conn_for_test();
    let legacy_locks = asset_locks::load_unconsumed(&conn, &w, &LoadCtx::strict()).unwrap();
    assert_eq!(legacy_locks[&0][&outpoint].operation_id, Some([7; 16]));
}

#[test]
fn should_migrate_legacy_blob_without_reencoding_and_reject_invalid_operation_ids() {
    use platform_wallet_storage::sqlite::migrations;
    let tmp = common::secure_tempdir().unwrap();
    let path = tmp.path().join("legacy_v18.db");
    let w = wid(0xA8);
    let outpoint = op(0x32);
    let legacy = entry(outpoint, AssetLockStatus::Built);
    let bytes = asset_locks::encode_entry_for_test(&legacy).unwrap();
    let outpoint_bytes = blob::encode_outpoint(&outpoint).unwrap();
    {
        let mut conn = rusqlite::Connection::open(&path).unwrap();
        migrations::runner()
            .set_target(refinery::Target::Version(18))
            .run(&mut conn)
            .unwrap();
        conn.execute(
            "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, 'testnet', 0)",
            rusqlite::params![w.as_slice()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO asset_locks (wallet_id, outpoint, status, account_index, identity_index, amount_duffs, lifecycle_blob)
             VALUES (?1, ?2, 'built', 0, 0, 1000, ?3)",
            rusqlite::params![w.as_slice(), outpoint_bytes, bytes],
        )
        .unwrap();
    }
    let persister = reopen(&path);
    let startup_locks = load_startup_locks(&persister, &w);
    assert_eq!(startup_locks[&0][&outpoint].operation_id, None);

    let conn = persister.lock_conn_for_test();
    let (after, id): (Vec<u8>, Option<Vec<u8>>) = conn
        .query_row(
            "SELECT lifecycle_blob, operation_id FROM asset_locks",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(after, bytes, "published lifecycle blobs must not change");
    assert!(id.is_none());
    let locks = asset_locks::load_unconsumed(&conn, &w, &LoadCtx::strict()).unwrap();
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
    let startup_locks = load_startup_locks(&persister, &w);
    let restored = &startup_locks[&0][&outpoint];
    assert_eq!(restored.shielded_recipient, Some(recipient));
    assert_eq!(restored.status, AssetLockStatus::Broadcast);

    let conn = persister.lock_conn_for_test();
    let legacy_locks = asset_locks::load_unconsumed(&conn, &w, &LoadCtx::strict()).unwrap();
    let legacy_restored = &legacy_locks[&0][&outpoint];
    assert_eq!(legacy_restored.shielded_recipient, Some(recipient));
    assert_eq!(legacy_restored.status, AssetLockStatus::Broadcast);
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
            PlatformWalletChangeSet {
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
    {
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
        assert!(asset_locks::load_unconsumed(&conn, &w, &LoadCtx::strict()).is_err());
    }
    let err = persister
        .load()
        .expect_err("public startup load must fail closed on invalid shielded_recipient");
    assert!(matches!(typed(err), WalletStorageError::BlobDecode { .. }));
}

#[test]
fn sqlite_advertises_asset_lock_shielded_recipients() {
    let (persister, _tmp, _) = fresh_persister();
    assert!(persister.persistence_capabilities().contains(
        platform_wallet::changeset::PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS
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
    persister: &SqlitePersister,
    w: &WalletId,
    outpoint: OutPoint,
) {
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

/// Plant a drain-operation tombstone (`operation_id IS NOT NULL`) whose typed
/// `status` column disagrees with its `lifecycle_blob`.
fn plant_drifted_drain_tombstone(
    persister: &SqlitePersister,
    w: &WalletId,
    outpoint: OutPoint,
    typed_status: &str,
    blob_status: AssetLockStatus,
    operation_id: [u8; 16],
) {
    ensure_wallet_meta(persister, w);
    let conn = persister.lock_conn_for_test();
    conn.execute(
        "INSERT INTO asset_locks \
            (wallet_id, outpoint, status, account_index, identity_index, amount_duffs, \
             lifecycle_blob, operation_id) \
         VALUES (?1, ?2, ?3, 0, 0, 1000, ?4, ?5)",
        rusqlite::params![
            w.as_slice(),
            blob::encode_outpoint(&outpoint).unwrap(),
            typed_status,
            asset_locks::encode_entry_for_test(&entry(outpoint, blob_status)).unwrap(),
            operation_id.as_slice(),
        ],
    )
    .expect("plant drifted drain tombstone");
}

/// Status drift through the point read: Strict refuses it with the named
/// error; Recovery returns the sticky `Consumed` and adds one drift per
/// read to the degradation snapshot.
#[test]
fn should_follow_the_load_policy_when_a_point_read_meets_status_drift() {
    let w = wid(0xA8);
    let drifted = op(0x40);

    let (strict, _tmp, _path) = fresh_persister();
    plant_consumed_column_over_built_blob(&strict, &w, drifted);
    assert!(matches!(
        strict.asset_lock_status(&w, &drifted),
        Err(WalletStorageError::AssetLockStatusMismatch { .. })
    ));
    assert!(!strict.last_load_degradation().degraded);

    let (recovery, _tmp, _path) = fresh_recovery_persister(|strict| {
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

/// A `DrainCompleted` lock reads back as exactly that, though its typed
/// column projects it to `consumed`.
#[test]
fn should_read_a_drain_completed_lock_as_drain_completed() {
    let (persister, _tmp, _path) = fresh_persister();
    let w = wid(0xA9);
    ensure_wallet_meta(&persister, &w);
    let drained = op(0x41);
    let mut cs = AssetLockChangeSet::default();
    cs.asset_locks
        .insert(drained, entry(drained, AssetLockStatus::DrainCompleted));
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
        persister.asset_lock_status(&w, &drained).unwrap(),
        Some(AssetLockStatus::DrainCompleted)
    );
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
