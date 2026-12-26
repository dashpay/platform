//! A poisoned connection lock is permanent: every call reports it until the persister is dropped.

use crate::common;

use common::{ensure_wallet_meta, fresh_persister, wid};
use platform_wallet::changeset::{
    CoreChangeSet, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use platform_wallet_storage::{SqlitePersister, SqlitePersisterConfig, WalletStorageError};

fn changeset(synced: u32) -> PlatformWalletChangeSet {
    PlatformWalletChangeSet {
        core: Some(CoreChangeSet {
            synced_height: Some(synced),
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn should_report_a_poisoned_connection_until_it_is_reopened() {
    let (persister, _tmp, path) = fresh_persister();
    let persister = std::sync::Arc::new(persister);
    let wallet_id = wid(0xD0);
    ensure_wallet_meta(&persister, &wallet_id);
    persister.store(wallet_id, changeset(42)).unwrap();

    let poisoner = std::sync::Arc::clone(&persister);
    let panic_result = std::thread::spawn(move || {
        let _connection = poisoner.lock_conn_for_test();
        panic!("poison the SQLite connection mutex");
    })
    .join();
    assert!(panic_result.is_err(), "poisoning thread must panic");

    for _ in 0..2 {
        std::assert_matches!(
            persister.store(wallet_id, changeset(43)),
            Err(PersistenceError::LockPoisoned)
        );
        std::assert_matches!(persister.load().err(), Some(PersistenceError::LockPoisoned));
    }
    std::assert_matches!(
        persister.delete_wallet(wallet_id),
        Err(WalletStorageError::LockPoisoned)
    );

    drop(persister);
    let reopened = SqlitePersister::open(SqlitePersisterConfig::new(&path))
        .expect("dropping the poisoned instance must release the same-path guard");
    let height: i64 = reopened
        .lock_conn_for_test()
        .query_row(
            "SELECT synced_height FROM core_sync_state WHERE wallet_id = ?1",
            rusqlite::params![wallet_id.as_slice()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(height, 42, "the refused store is on no disk");
}
