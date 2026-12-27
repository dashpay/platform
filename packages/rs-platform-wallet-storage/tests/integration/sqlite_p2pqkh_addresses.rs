//! `P2pqkh` platform addresses are stored one row per derived address
//! (V025), with the proven state of each once a proof has spoken for it.

use crate::common;

use common::{ensure_wallet_meta, fresh_persister, fresh_persister_with_mode, wid, FlushMode};
use dash_sdk::platform::address_sync::AddressFunds;
use dpp::identity::KeyType;
use key_wallet::PlatformP2PKHAddress;
use platform_wallet::changeset::{
    PersistenceCapabilities, PlatformAddressBalanceEntry, PlatformAddressChangeSet,
    PlatformWalletChangeSet, PlatformWalletPersistence,
};
use platform_wallet::wallet::platform_wallet::WalletId;
use platform_wallet::wallet::{
    P2pqkhAddressBook, P2pqkhAddressBranch, P2pqkhAddressEntry, P2pqkhAddressRecord,
};
use platform_wallet_storage::sqlite::schema::platform_addrs::list_per_wallet;
use platform_wallet_storage::{
    LoadPolicy, SqlitePersister, SqlitePersisterConfig, WalletStorageError,
};

fn branch() -> P2pqkhAddressBranch {
    P2pqkhAddressBranch::new(0, KeyType::ML_DSA_65)
}

fn funds(balance: u64, nonce: u32, as_of_height: u64) -> AddressFunds {
    AddressFunds {
        balance,
        nonce,
        as_of_height,
    }
}

fn entry(
    wallet_id: WalletId,
    branch: P2pqkhAddressBranch,
    address_index: u32,
    hash_byte: u8,
    funds: Option<AddressFunds>,
) -> P2pqkhAddressEntry {
    P2pqkhAddressEntry {
        wallet_id,
        slot: branch.slot(address_index),
        hash: [hash_byte; 32],
        funds,
        used: false,
    }
}

/// `entry`, saying the address is known to have held credits.
fn used(entry: P2pqkhAddressEntry) -> P2pqkhAddressEntry {
    P2pqkhAddressEntry {
        used: true,
        ..entry
    }
}

fn store(
    persister: &SqlitePersister,
    wallet_id: WalletId,
    entries: Vec<P2pqkhAddressEntry>,
) -> Result<(), platform_wallet::changeset::PersistenceError> {
    persister.store(
        wallet_id,
        PlatformWalletChangeSet {
            platform_addresses: Some(PlatformAddressChangeSet {
                p2pqkh_addresses: entries,
                ..Default::default()
            }),
            ..Default::default()
        },
    )
}

/// The book `load()` hands back for `wallet_id`.
fn loaded_book(persister: &SqlitePersister, wallet_id: &WalletId) -> P2pqkhAddressBook {
    persister
        .load()
        .expect("load")
        .platform_addresses
        .remove(wallet_id)
        .map(|state| state.p2pqkh)
        .unwrap_or_default()
}

#[test]
fn should_load_the_addresses_a_wallet_stored_with_their_proven_states() {
    let (persister, _tmp, path) = fresh_persister();
    let w = wid(0xA1);
    ensure_wallet_meta(&persister, &w);
    let slh_dsa = P2pqkhAddressBranch::new(0, KeyType::SLH_DSA_SHA2_128S);

    store(
        &persister,
        w,
        vec![
            entry(w, branch(), 0, 0x10, None),
            used(entry(w, branch(), 1, 0x11, Some(funds(700, 2, 55)))),
            entry(w, slh_dsa, 0, 0x20, Some(funds(0, 0, 55))),
        ],
    )
    .expect("store");
    drop(persister);

    let reopened = SqlitePersister::open(SqlitePersisterConfig::new(&path)).expect("reopen");
    let book = loaded_book(&reopened, &w);
    assert_eq!(
        book.records().collect::<Vec<_>>(),
        vec![
            P2pqkhAddressRecord {
                slot: branch().slot(0),
                hash: [0x10; 32],
                funds: None,
                used: false,
            },
            P2pqkhAddressRecord {
                slot: branch().slot(1),
                hash: [0x11; 32],
                funds: Some(funds(700, 2, 55)),
                used: true,
            },
            P2pqkhAddressRecord {
                slot: slh_dsa.slot(0),
                hash: [0x20; 32],
                funds: Some(funds(0, 0, 55)),
                used: false,
            },
        ]
    );
    // An address no proof has spoken for is told from one proven to hold nothing.
    assert!(book.has_unproven());
    assert_eq!(book.balance().proven, 700);
    assert_eq!(book.balance().unproven_addresses, 1);
}

/// The used marker is only ever set: once stored it survives an entry that
/// does not carry it, also one that empties the address, so a reloaded
/// wallet does not offer the address again.
#[test]
fn should_keep_the_used_marker_once_it_is_stored() {
    let (persister, _tmp, _path) = fresh_persister();
    let w = wid(0xAC);
    ensure_wallet_meta(&persister, &w);
    let record = |persister: &SqlitePersister| {
        loaded_book(persister, &w)
            .records()
            .next()
            .expect("the address")
    };

    store(&persister, w, vec![entry(w, branch(), 0, 0x10, None)]).expect("store");
    assert!(!record(&persister).used);
    store(
        &persister,
        w,
        vec![used(entry(w, branch(), 0, 0x10, Some(funds(500, 0, 30))))],
    )
    .expect("store");
    assert!(record(&persister).used);

    // Emptied and gone from state: no balance, no nonce, and an entry that says nothing
    // of its past.
    store(
        &persister,
        w,
        vec![entry(w, branch(), 0, 0x10, Some(funds(0, 0, 31)))],
    )
    .expect("store");
    store(&persister, w, vec![entry(w, branch(), 0, 0x10, None)]).expect("store");
    let stored = record(&persister);
    assert_eq!(stored.funds, Some(funds(0, 0, 31)));
    assert!(stored.used);
}

/// A row that does not read costs its own wallet's platform state under the
/// recovery policy, and no other wallet's: the scan goes on past it.
#[test]
fn should_fail_only_the_wallet_of_a_row_that_does_not_read() {
    let (persister, _tmp, path) = fresh_persister();
    let (damaged, sound) = (wid(0xAD), wid(0xAE));
    ensure_wallet_meta(&persister, &damaged);
    ensure_wallet_meta(&persister, &sound);
    store(
        &persister,
        sound,
        vec![entry(sound, branch(), 0, 0x30, Some(funds(8, 0, 2)))],
    )
    .expect("store");
    // Text in the balance column: the nullability check passes, the read does not.
    persister
        .lock_conn_for_test()
        .execute(
            "INSERT INTO platform_p2pqkh_addresses \
                (wallet_id, account_index, key_class, key_type, address_index, address, \
                 balance, nonce, as_of_height) \
             VALUES (?1, 0, 0, 5, 0, ?2, 'not a number', 0, 0)",
            rusqlite::params![damaged.as_slice(), [1u8; 32].as_slice()],
        )
        .expect("insert");
    assert!(
        persister.load().is_err(),
        "the strict policy fails the load"
    );
    drop(persister);

    let recovery = SqlitePersister::open(
        SqlitePersisterConfig::new(&path).with_load_policy(LoadPolicy::Recovery),
    )
    .expect("open under the recovery policy");
    let state = recovery.load().expect("the recovery policy loads the rest");
    assert!(!state.platform_addresses.contains_key(&damaged));
    assert_eq!(
        state.platform_addresses[&sound]
            .p2pqkh
            .funds_of(&[0x30; 32]),
        Some(funds(8, 0, 2))
    );
}

/// A wallet whose only platform state is its `P2pqkh` addresses is still
/// handed its platform address state at load.
#[test]
fn should_surface_a_wallet_that_holds_only_p2pqkh_addresses() {
    let (persister, _tmp, _path) = fresh_persister();
    let w = wid(0xA2);
    ensure_wallet_meta(&persister, &w);
    assert!(!persister
        .load()
        .expect("load")
        .platform_addresses
        .contains_key(&w));

    store(&persister, w, vec![entry(w, branch(), 0, 0x10, None)]).expect("store");
    assert_eq!(loaded_book(&persister, &w).len(), 1);
}

/// Recording a derived address again, as every hand-in of the seed may,
/// leaves the proven state stored for it.
#[test]
fn should_keep_the_proven_state_when_an_address_is_recorded_again() {
    let (persister, _tmp, _path) = fresh_persister();
    let w = wid(0xA3);
    ensure_wallet_meta(&persister, &w);

    store(&persister, w, vec![entry(w, branch(), 0, 0x10, None)]).expect("store");
    store(
        &persister,
        w,
        vec![entry(w, branch(), 0, 0x10, Some(funds(900, 0, 40)))],
    )
    .expect("store");
    store(&persister, w, vec![entry(w, branch(), 0, 0x10, None)]).expect("store");
    assert_eq!(
        loaded_book(&persister, &w).funds_of(&[0x10; 32]),
        Some(funds(900, 0, 40))
    );

    // A later proven state replaces it, also when it holds less.
    store(
        &persister,
        w,
        vec![entry(w, branch(), 0, 0x10, Some(funds(0, 1, 41)))],
    )
    .expect("store");
    assert_eq!(
        loaded_book(&persister, &w).funds_of(&[0x10; 32]),
        Some(funds(0, 1, 41))
    );
}

/// A slot's address never changes: an entry naming another address for a
/// stored slot, or a stored address for another slot, is refused and the
/// stored row stays.
#[test]
fn should_refuse_an_entry_that_disagrees_with_a_stored_address() {
    let (persister, _tmp, _path) = fresh_persister();
    let w = wid(0xA4);
    ensure_wallet_meta(&persister, &w);
    store(
        &persister,
        w,
        vec![entry(w, branch(), 0, 0x10, Some(funds(5, 0, 9)))],
    )
    .expect("store");

    // Another address at the stored slot.
    assert!(store(&persister, w, vec![entry(w, branch(), 0, 0x99, None)]).is_err());
    // The stored address at another slot.
    assert!(store(&persister, w, vec![entry(w, branch(), 7, 0x10, None)]).is_err());

    let book = loaded_book(&persister, &w);
    assert_eq!(book.len(), 1);
    assert_eq!(book.hash_at(branch().slot(0)), Some([0x10; 32]));
    assert_eq!(book.funds_of(&[0x10; 32]), Some(funds(5, 0, 9)));
}

/// An entry of one wallet handed in for another is refused, as an entry of
/// the wallet's other platform addresses is.
#[test]
fn should_refuse_an_entry_of_another_wallet() {
    let (persister, _tmp, _path) = fresh_persister();
    let w = wid(0xA5);
    ensure_wallet_meta(&persister, &w);
    assert!(store(
        &persister,
        w,
        vec![entry(wid(0xA6), branch(), 0, 0x10, None)]
    )
    .is_err());
    assert!(loaded_book(&persister, &w).is_empty());
}

/// Two wallets may hold the same address hash only if they share a seed,
/// which they then both own: the address is unique per wallet, not overall.
#[test]
fn should_store_each_wallets_addresses_apart() {
    let (persister, _tmp, _path) = fresh_persister();
    let (first, second) = (wid(0xA7), wid(0xA8));
    ensure_wallet_meta(&persister, &first);
    ensure_wallet_meta(&persister, &second);
    store(
        &persister,
        first,
        vec![entry(first, branch(), 0, 0x10, Some(funds(1, 0, 1)))],
    )
    .expect("store");
    store(
        &persister,
        second,
        vec![entry(second, branch(), 0, 0x10, None)],
    )
    .expect("store");
    assert_eq!(
        loaded_book(&persister, &first).funds_of(&[0x10; 32]),
        Some(funds(1, 0, 1))
    );
    assert_eq!(loaded_book(&persister, &second).funds_of(&[0x10; 32]), None);
}

/// The proven state is all there or not there at all, and an address is 32
/// bytes: the table refuses a row that says otherwise.
#[test]
fn should_refuse_a_malformed_row_in_the_table() {
    let (persister, _tmp, _path) = fresh_persister();
    let w = wid(0xA9);
    ensure_wallet_meta(&persister, &w);
    let conn = persister.lock_conn_for_test();
    let insert = |address: &[u8], balance: Option<i64>, nonce: Option<i64>| {
        conn.execute(
            "INSERT INTO platform_p2pqkh_addresses \
                (wallet_id, account_index, key_class, key_type, address_index, address, \
                 balance, nonce, as_of_height) \
             VALUES (?1, 0, 0, 5, 0, ?2, ?3, ?4, NULL)",
            rusqlite::params![w.as_slice(), address, balance, nonce],
        )
    };
    assert!(insert(&[1; 20], None, None).is_err(), "a 20 byte address");
    assert!(
        insert(&[1; 32], Some(5), None).is_err(),
        "a balance without a nonce"
    );
    assert!(
        insert(&[1; 32], Some(5), Some(0)).is_err(),
        "funds without a height"
    );
    assert!(insert(&[1; 32], None, None).is_ok());
}

/// A stored key type that is no key type fails the wallet's platform state
/// under the strict policy, rather than dropping the row and its balance.
#[test]
fn should_fail_the_load_of_a_row_with_an_unknown_key_type() {
    let (persister, _tmp, _path) = fresh_persister();
    let w = wid(0xAA);
    ensure_wallet_meta(&persister, &w);
    persister
        .lock_conn_for_test()
        .execute(
            "INSERT INTO platform_p2pqkh_addresses \
                (wallet_id, account_index, key_class, key_type, address_index, address) \
             VALUES (?1, 0, 0, 200, 0, ?2)",
            rusqlite::params![w.as_slice(), [1u8; 32].as_slice()],
        )
        .expect("insert");
    assert!(persister.load().is_err());
}

/// The wallet holds `P2pqkh` addresses only on a backend that declares it
/// stores and restores them; this one does both, as the tests above show.
#[test]
fn should_declare_that_it_stores_p2pqkh_addresses() {
    let (persister, _tmp, _path) = fresh_persister();
    assert!(persister
        .persistence_capabilities()
        .contains(PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES));
}

/// Deleting the wallet deletes its addresses.
#[test]
fn should_delete_the_addresses_with_their_wallet() {
    let (persister, _tmp, _path) = fresh_persister();
    let w = wid(0xAB);
    ensure_wallet_meta(&persister, &w);
    store(&persister, w, vec![entry(w, branch(), 0, 0x10, None)]).expect("store");
    let conn = persister.lock_conn_for_test();
    conn.execute(
        "DELETE FROM wallets WHERE wallet_id = ?1",
        rusqlite::params![w.as_slice()],
    )
    .expect("delete");
    let rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM platform_p2pqkh_addresses",
            [],
            |row| row.get(0),
        )
        .expect("count");
    assert_eq!(rows, 0);
}

/// The conflict is reported by its own error, so a caller can tell it from
/// a failing disk.
#[test]
fn should_name_the_conflict_in_the_storage_error() {
    let err = WalletStorageError::P2pqkhAddressConflict {
        account_index: 2,
        address_index: 7,
    };
    assert!(!err.is_transient());
    assert_eq!(err.error_kind_str(), "p2pqkh_address_conflict");
    assert!(err.to_string().contains("index 7"));
}

fn p2pkh_entry(
    wallet_id: WalletId,
    address_index: u32,
    hash_byte: u8,
    funds: AddressFunds,
) -> PlatformAddressBalanceEntry {
    PlatformAddressBalanceEntry {
        wallet_id,
        account_index: 0,
        address_index,
        address: PlatformP2PKHAddress::new([hash_byte; 20]),
        funds,
    }
}

fn store_addresses(
    persister: &SqlitePersister,
    wallet_id: WalletId,
    changeset: PlatformAddressChangeSet,
) {
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                platform_addresses: Some(changeset),
                ..Default::default()
            },
        )
        .expect("store");
}

/// A wallet's platform address state as a sync and a proof leave it: two
/// `P2pkh` balances, a sync watermark, a `P2pqkh` address no proof has
/// spoken for and one that is funded and used.
fn synced_state(wallet_id: WalletId) -> PlatformAddressChangeSet {
    PlatformAddressChangeSet {
        addresses: vec![
            p2pkh_entry(wallet_id, 0, 0x01, funds(500, 1, 900)),
            p2pkh_entry(wallet_id, 1, 0x02, funds(40, 0, 900)),
        ],
        p2pqkh_addresses: vec![
            entry(wallet_id, branch(), 0, 0x10, None),
            used(entry(
                wallet_id,
                branch(),
                1,
                0x11,
                Some(funds(700, 2, 900)),
            )),
        ],
        sync_height: Some(900),
        sync_timestamp: Some(1_700_000_000),
        last_known_recent_block: Some(890),
    }
}

/// Everything on disk of `wallet_id`'s platform address state: the `P2pkh`
/// balances by address index, the sync watermark, and each `P2pqkh`
/// address's balance and used marker by address index.
type StoredState = (
    Vec<(u32, u64)>,
    Option<(i64, i64, i64)>,
    Vec<(u32, Option<u64>, bool)>,
);

fn stored_state(persister: &SqlitePersister, wallet_id: &WalletId) -> StoredState {
    let conn = persister.lock_conn_for_test();
    let balances = list_per_wallet(&conn, wallet_id)
        .expect("rows")
        .into_iter()
        .map(|row| (row.address_index, row.funds.balance))
        .collect();
    let watermark = conn
        .query_row(
            "SELECT sync_height, sync_timestamp, last_known_recent_block \
             FROM platform_address_sync WHERE wallet_id = ?1",
            [wallet_id.as_slice()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .ok();
    let mut statement = conn
        .prepare(
            "SELECT address_index, balance, used FROM platform_p2pqkh_addresses \
             WHERE wallet_id = ?1 ORDER BY address_index",
        )
        .expect("prepare");
    let p2pqkh = statement
        .query_map([wallet_id.as_slice()], |row| {
            let balance: Option<i64> = row.get(1)?;
            Ok((
                row.get::<_, u32>(0)?,
                balance.map(|balance| balance as u64),
                row.get::<_, bool>(2)?,
            ))
        })
        .expect("query")
        .collect::<Result<Vec<_>, _>>()
        .expect("rows");
    (balances, watermark, p2pqkh)
}

/// The state [`synced_state`] leaves on disk.
fn synced_on_disk() -> StoredState {
    (
        vec![(0, 500), (1, 40)],
        Some((900, 1_700_000_000, 890)),
        vec![(0, None, false), (1, Some(700), true)],
    )
}

/// The state a reset leaves on disk after [`synced_state`]: no `P2pkh`
/// balance, no watermark, and the `P2pqkh` rows with their used markers
/// and no proven state.
fn reset_on_disk() -> StoredState {
    (vec![], None, vec![(0, None, false), (1, None, true)])
}

/// The store-side reset drops a wallet's `P2pkh` balance rows and its sync
/// watermark, and the proven state of each of its `P2pqkh` addresses, and
/// keeps those addresses with their used markers. Another wallet's rows are
/// left alone. A wallet opened again after it does not come back with what
/// the reset dropped.
#[test]
fn should_drop_a_wallets_stored_platform_address_state_on_a_reset() {
    let (persister, _tmp, path) = fresh_persister();
    let (w, other) = (wid(0xC1), wid(0xC2));
    for wallet in [w, other] {
        ensure_wallet_meta(&persister, &wallet);
        store_addresses(&persister, wallet, synced_state(wallet));
    }

    persister
        .reset_platform_address_state(w)
        .expect("the reset commits");
    drop(persister);

    let reopened = SqlitePersister::open(SqlitePersisterConfig::new(&path)).expect("reopen");
    assert_eq!(stored_state(&reopened, &w), reset_on_disk());
    assert_eq!(stored_state(&reopened, &other), synced_on_disk());
    let state = reopened
        .load()
        .expect("load")
        .platform_addresses
        .remove(&w)
        .expect("the wallet still holds its P2pqkh addresses");
    assert_eq!(
        (
            state.sync_height,
            state.sync_timestamp,
            state.last_known_recent_block
        ),
        (0, 0, 0)
    );
    assert!(state.p2pqkh.records().all(|record| record.funds.is_none()));
    assert_eq!(loaded_book(&reopened, &other).balance().proven, 700);
}

/// What is buffered for the wallet when the reset is asked for is from
/// before it. The reset commits it first, so it is under the reset and
/// cannot be written after it by a later flush; and what the wallet stores
/// after the reset, at heights below the ones it dropped (a chain started
/// again), stays.
#[test]
fn should_put_buffered_writes_under_the_reset_and_keep_later_ones() {
    let (persister, _tmp, path) = fresh_persister_with_mode(FlushMode::Manual);
    let w = wid(0xC3);
    ensure_wallet_meta(&persister, &w);
    store_addresses(&persister, w, synced_state(w));
    assert!(
        persister.buffer_has_changeset_for_test(&w),
        "not flushed yet"
    );

    persister
        .reset_platform_address_state(w)
        .expect("the reset commits");
    assert!(!persister.buffer_has_changeset_for_test(&w));
    assert_eq!(stored_state(&persister, &w), reset_on_disk());

    store_addresses(
        &persister,
        w,
        PlatformAddressChangeSet {
            addresses: vec![p2pkh_entry(w, 1, 0x02, funds(9, 0, 20))],
            p2pqkh_addresses: vec![entry(w, branch(), 0, 0x10, Some(funds(3, 0, 25)))],
            sync_height: Some(20),
            ..Default::default()
        },
    );
    persister.flush(w).expect("flush");
    drop(persister);

    let reopened = SqlitePersister::open(SqlitePersisterConfig::new(&path)).expect("reopen");
    assert_eq!(
        stored_state(&reopened, &w),
        (
            vec![(1, 9)],
            Some((20, 0, 0)),
            vec![(0, Some(3), false), (1, None, true)]
        )
    );
}

/// First failure point: the buffered writes cannot be committed. The reset
/// is not attempted. The disk is as it was, and what stays buffered is the
/// earlier write and nothing of a reset: a later flush writes that write
/// and no reset follows it.
#[test]
fn should_change_nothing_when_the_buffered_writes_cannot_be_committed() {
    let transient = || {
        WalletStorageError::Sqlite(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error {
                code: rusqlite::ErrorCode::DatabaseBusy,
                extended_code: rusqlite::ffi::SQLITE_BUSY,
            },
            Some("database is busy".into()),
        ))
    };
    let fatal = || WalletStorageError::IntegrityCheckFailed {
        report: "simulated fatal".into(),
    };
    let later_write = |w| PlatformAddressChangeSet {
        addresses: vec![p2pkh_entry(w, 2, 0x03, funds(77, 0, 950))],
        sync_height: Some(950),
        ..Default::default()
    };

    // A failure that can pass keeps the write buffered.
    let (persister, _tmp, _path) = fresh_persister_with_mode(FlushMode::Manual);
    let w = wid(0xC4);
    ensure_wallet_meta(&persister, &w);
    store_addresses(&persister, w, synced_state(w));
    persister.flush(w).expect("flush");
    store_addresses(&persister, w, later_write(w));
    persister.force_next_flush_to_fail(transient());

    persister
        .reset_platform_address_state(w)
        .expect_err("the buffered write could not be committed");
    assert_eq!(stored_state(&persister, &w), synced_on_disk());
    assert!(persister.buffer_has_changeset_for_test(&w));
    // The buffered write lands as it would have without the attempt, and
    // no reset comes with it.
    persister.flush(w).expect("flush");
    assert_eq!(
        stored_state(&persister, &w),
        (
            vec![(0, 500), (1, 40), (2, 77)],
            Some((950, 1_700_000_000, 890)),
            vec![(0, None, false), (1, Some(700), true)]
        )
    );
    // Asked again, the reset commits.
    persister
        .reset_platform_address_state(w)
        .expect("the reset commits");
    assert_eq!(stored_state(&persister, &w), reset_on_disk());

    // A failure for good drops the buffered write, as a flush does.
    let (persister, _tmp, _path) = fresh_persister_with_mode(FlushMode::Manual);
    ensure_wallet_meta(&persister, &w);
    store_addresses(&persister, w, synced_state(w));
    persister.flush(w).expect("flush");
    store_addresses(&persister, w, later_write(w));
    persister.force_next_flush_to_fail(fatal());

    persister
        .reset_platform_address_state(w)
        .expect_err("the buffered write could not be committed");
    assert_eq!(stored_state(&persister, &w), synced_on_disk());
    assert!(!persister.buffer_has_changeset_for_test(&w));
}

/// Second failure point: the reset's own transaction fails, here on its
/// last statement, after the first two ran. The transaction is rolled back:
/// every row is as it was, and nothing is left buffered that a later flush
/// could write. Asked again once the cause is gone, the reset commits.
#[test]
fn should_change_nothing_when_the_reset_transaction_fails() {
    let (persister, _tmp, _path) = fresh_persister();
    let w = wid(0xC5);
    ensure_wallet_meta(&persister, &w);
    store_addresses(&persister, w, synced_state(w));
    persister
        .lock_conn_for_test()
        .execute_batch(
            "CREATE TRIGGER refuse_the_reset BEFORE UPDATE ON platform_p2pqkh_addresses \
             BEGIN SELECT RAISE(ABORT, 'the reset is refused'); END;",
        )
        .expect("trigger");

    persister
        .reset_platform_address_state(w)
        .expect_err("the last statement fails");
    assert_eq!(stored_state(&persister, &w), synced_on_disk());
    assert!(!persister.buffer_has_changeset_for_test(&w));
    persister.flush(w).expect("nothing to flush");
    assert_eq!(stored_state(&persister, &w), synced_on_disk());

    persister
        .lock_conn_for_test()
        .execute_batch("DROP TRIGGER refuse_the_reset;")
        .expect("drop trigger");
    persister
        .reset_platform_address_state(w)
        .expect("the reset commits");
    assert_eq!(stored_state(&persister, &w), reset_on_disk());
}
