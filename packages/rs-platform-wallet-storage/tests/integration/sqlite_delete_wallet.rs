#![allow(clippy::field_reassign_with_default)]

//! `delete_wallet` cascade + concurrency regressions.

use crate::common;

use std::sync::Arc;

use common::{ensure_wallet_meta, fresh_persister, wid, SqlitePersister, SqlitePersisterConfig};
use platform_wallet::changeset::{
    CoreChangeSet, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use platform_wallet_storage::WalletStorageError;

/// A concurrent `store()` racing against `delete_wallet` must not leave
/// persisted rows behind. We spawn a worker hammering
/// `store(wallet_id, cs)` while the main thread calls `delete_wallet`,
/// then assert every
/// per-wallet table holds zero rows for that wallet_id.
#[test]
fn concurrent_store_does_not_resurrect_deleted_wallet() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;

    let (persister, _tmp, _path) = fresh_persister();
    let persister = Arc::new(persister);
    let w = wid(0xCC);
    ensure_wallet_meta(&persister, &w);

    // Seed at least one persisted child row.
    let mut cs = PlatformWalletChangeSet::default();
    cs.core = Some(CoreChangeSet {
        synced_height: Some(1),
        last_processed_height: Some(1),
        ..Default::default()
    });
    persister.store(w, cs).expect("seed store");

    let stop = Arc::new(AtomicBool::new(false));
    let worker = {
        let persister = Arc::clone(&persister);
        let stop = Arc::clone(&stop);
        thread::spawn(move || {
            let mut i = 2u32;
            while !stop.load(Ordering::Relaxed) {
                let mut cs = PlatformWalletChangeSet::default();
                cs.core = Some(CoreChangeSet {
                    synced_height: Some(i),
                    last_processed_height: Some(i),
                    ..Default::default()
                });
                // Race against delete — either succeeds or hits a
                // wallet-gone state. Both are acceptable: we only care
                // that no row survives the delete commit.
                let _ = persister.store(w, cs);
                i = i.wrapping_add(1);
                std::thread::yield_now();
            }
        })
    };

    // Give the worker a moment to land some racing stores.
    std::thread::sleep(std::time::Duration::from_millis(20));
    persister
        .delete_wallet(w)
        .expect("delete_wallet should succeed in concurrent-store regression");
    stop.store(true, Ordering::Relaxed);
    worker.join().unwrap();

    // The wallet's parent row and the seeded child must both be gone —
    // exhaustive per-table coverage lives in the cascade-completeness
    // test; here we only guard against a racing store resurrecting the
    // wallet after the delete commit.
    let conn = persister.lock_conn_for_test();
    for table in ["wallets", "core_sync_state"] {
        let n: i64 = conn
            .query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE wallet_id = ?1"),
                rusqlite::params![w.as_slice()],
                |row| row.get(0),
            )
            .unwrap_or_else(|e| panic!("COUNT(*) query failed for table `{table}`: {e}"));
        assert_eq!(
            n, 0,
            "table `{table}` still has rows for deleted wallet — concurrent-store race regression"
        );
    }
}

#[test]
fn delete_unknown_wallet_is_not_found() {
    let (persister, _tmp, _path) = fresh_persister();
    let refused = persister.delete_wallet_skip_backup(wid(0xB3));
    assert!(
        matches!(refused, Err(WalletStorageError::WalletNotFound { .. })),
        "expected WalletNotFound, got {refused:?}"
    );
}

/// A peer process holding the database refuses the delete whole, and the same
/// delete succeeds once the peer is gone.
#[test]
fn should_delete_a_wallet_retried_after_a_peer_held_the_database() {
    let tmp = common::secure_tempdir().unwrap();
    let path = tmp.path().join("wallet.db");
    let mut config = SqlitePersisterConfig::new(&path);
    config.busy_timeout = std::time::Duration::from_millis(50);
    let persister = SqlitePersister::open(config).unwrap();
    let w = wid(0xD2);
    ensure_wallet_meta(&persister, &w);
    let wallets = || -> i64 {
        persister
            .lock_conn_for_test()
            .query_row("SELECT COUNT(*) FROM wallets", [], |row| row.get(0))
            .unwrap()
    };

    let mut peer = rusqlite::Connection::open(&path).unwrap();
    let held = peer
        .transaction_with_behavior(rusqlite::TransactionBehavior::Exclusive)
        .unwrap();
    let refused = persister.delete_wallet_skip_backup(w).unwrap_err();
    assert!(refused.is_transient(), "{refused:?}");
    drop(held);
    assert_eq!(wallets(), 1);

    persister.delete_wallet_skip_backup(w).unwrap();
    assert_eq!(wallets(), 0);
}
