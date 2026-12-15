//! The key exchange book of an identity (V026): its cursor per bucket and the
//! exchanges it opened, stored, restored by `load()` onto the identity, and
//! gone with the identity.

use crate::common;

use std::collections::BTreeMap;
use std::path::Path;

use common::{ensure_wallet_meta, fresh_persister, store_and_flush, wid};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::prelude::Identifier;
use platform_wallet::changeset::{
    IdentityChangeSet, IdentityEntry, KeyExchangeChangeSet, KeyExchangeCursorEntry,
    KeyExchangeRecord, KeyExchangeRewrap, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use platform_wallet::wallet::identity::{
    IdentityStatus, KeyExchangeBook, StoredKeyExchange, WrappedKeyExchangeSecret,
};
use platform_wallet::wallet::platform_wallet::WalletId;
use platform_wallet_storage::{SqlitePersister, SqlitePersisterConfig};
use rusqlite::params;

fn identity(id: Identifier, wallet_id: WalletId, index: u32) -> IdentityEntry {
    IdentityEntry {
        id,
        balance: 1_000,
        revision: 1,
        identity_index: Some(index),
        last_updated_balance_block_time: None,
        last_synced_keys_block_time: None,
        dpns_names: Vec::new(),
        contested_dpns_names: Vec::new(),
        status: IdentityStatus::Active,
        wallet_id: Some(wallet_id),
        dashpay_profile: None,
        dashpay_payments: Default::default(),
        contact_profiles: Default::default(),
        ignored_senders: Default::default(),
    }
}

fn store_identity(persister: &SqlitePersister, wallet_id: WalletId, entry: IdentityEntry) {
    let mut identities = IdentityChangeSet::default();
    identities.identities.insert(entry.id, entry);
    store_and_flush(
        persister,
        wallet_id,
        PlatformWalletChangeSet {
            identities: Some(identities),
            ..Default::default()
        },
    );
}

fn exchange(initiator: Identifier, recipient: Identifier, id_byte: u8) -> StoredKeyExchange {
    StoredKeyExchange {
        exchange_id: [id_byte; 32],
        initiator_id: initiator,
        recipient_id: recipient,
        initiator_key_id: 4,
        recipient_key_id: 5,
        bucket: 0x6C,
        position: 3,
        block_height: 900,
        block_time_ms: 1_700_000_000_000,
        wrapped_secret: WrappedKeyExchangeSecret::from_bytes([id_byte; 61]),
    }
}

fn store_book(
    persister: &SqlitePersister,
    wallet_id: WalletId,
    owner: Identifier,
    cursors: &[(u8, u64)],
    exchanges: Vec<StoredKeyExchange>,
) {
    store_and_flush(
        persister,
        wallet_id,
        PlatformWalletChangeSet {
            key_exchanges: Some(KeyExchangeChangeSet {
                cursors: cursors
                    .iter()
                    .map(|(bucket, next_position)| KeyExchangeCursorEntry {
                        identity_id: owner,
                        bucket: *bucket,
                        next_position: *next_position,
                    })
                    .collect(),
                exchanges: exchanges
                    .into_iter()
                    .map(|exchange| KeyExchangeRecord {
                        owner_id: owner,
                        exchange,
                    })
                    .collect(),
                ..Default::default()
            }),
            ..Default::default()
        },
    );
}

/// The books `load()` restores onto `wallet_id`'s identities.
fn reload(path: &Path, wallet_id: &WalletId) -> BTreeMap<Identifier, KeyExchangeBook> {
    let persister =
        SqlitePersister::open(SqlitePersisterConfig::new(path)).expect("reopen persister");
    let mut state = persister.load().expect("load");
    let wallet_state = state.wallets.remove(wallet_id).expect("the seeded wallet");
    wallet_state
        .identity_manager
        .wallet_identities
        .into_values()
        .flat_map(|by_index| by_index.into_values())
        .map(|managed| (managed.identity.id(), managed.key_exchanges().clone()))
        .collect()
}

#[test]
fn should_restore_an_identitys_cursors_and_exchanges_across_a_reopen() {
    let (persister, _tmp, path) = fresh_persister();
    let w = wid(0x61);
    ensure_wallet_meta(&persister, &w);
    let owner = Identifier::from([0x01; 32]);
    let other = Identifier::from([0x02; 32]);
    store_identity(&persister, w, identity(owner, w, 0));
    let written_to_owner = exchange(other, owner, 0xA1);
    let written_by_owner = exchange(owner, other, 0xA2);
    store_book(
        &persister,
        w,
        owner,
        &[(0x6C, 4), (0x0C, 9)],
        vec![written_to_owner.clone(), written_by_owner.clone()],
    );
    drop(persister);

    let books = reload(&path, &w);
    let book = books.get(&owner).expect("the identity comes back");
    assert_eq!(book.next_position(0x6C), 4);
    assert_eq!(book.next_position(0x0C), 9);
    assert_eq!(
        book.next_position(0x00),
        0,
        "a bucket with no cursor is read from 0"
    );
    assert_eq!(book.exchange(&other, &[0xA1; 32]), Some(&written_to_owner));
    assert_eq!(book.exchange(&owner, &[0xA2; 32]), Some(&written_by_owner));
}

#[test]
fn should_never_move_a_stored_cursor_back_nor_replace_a_stored_exchange() {
    let (persister, _tmp, path) = fresh_persister();
    let w = wid(0x62);
    ensure_wallet_meta(&persister, &w);
    let owner = Identifier::from([0x03; 32]);
    let other = Identifier::from([0x04; 32]);
    store_identity(&persister, w, identity(owner, w, 0));
    let first = exchange(other, owner, 0xB1);
    store_book(&persister, w, owner, &[(0x6C, 10)], vec![first.clone()]);
    // A staler peer: an earlier cursor, and the same exchange from another entry.
    let mut reuse = first.clone();
    reuse.position = 11;
    reuse.wrapped_secret = WrappedKeyExchangeSecret::from_bytes([0xEE; 61]);
    store_book(&persister, w, owner, &[(0x6C, 2)], vec![reuse]);
    drop(persister);

    let books = reload(&path, &w);
    let book = books.get(&owner).expect("the identity comes back");
    assert_eq!(book.next_position(0x6C), 10);
    assert_eq!(book.exchange(&other, &[0xB1; 32]), Some(&first));
}

/// A rewrap replaces only the stored exchange's wrapped secret, the last one winning; a
/// rewrap of an exchange not stored writes nothing.
#[test]
fn should_replace_only_the_wrapped_secret_on_a_rewrap() {
    let (persister, _tmp, path) = fresh_persister();
    let w = wid(0x66);
    ensure_wallet_meta(&persister, &w);
    let owner = Identifier::from([0x08; 32]);
    let other = Identifier::from([0x09; 32]);
    store_identity(&persister, w, identity(owner, w, 0));
    let first = exchange(other, owner, 0xC1);
    store_book(&persister, w, owner, &[(0x6C, 4)], vec![first.clone()]);
    let rewrap = |exchange_id: [u8; 32], byte: u8| KeyExchangeRewrap {
        owner_id: owner,
        initiator_id: other,
        exchange_id,
        wrapped_secret: WrappedKeyExchangeSecret::from_bytes([byte; 61]),
    };
    store_and_flush(
        &persister,
        w,
        PlatformWalletChangeSet {
            key_exchanges: Some(KeyExchangeChangeSet {
                rewrapped: vec![rewrap([0xC1; 32], 0xD1), rewrap([0xC9; 32], 0xD9)],
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    drop(persister);

    let books = reload(&path, &w);
    let book = books.get(&owner).expect("the identity comes back");
    let mut expected = first;
    expected.wrapped_secret = WrappedKeyExchangeSecret::from_bytes([0xD1; 61]);
    assert_eq!(book.exchange(&other, &[0xC1; 32]), Some(&expected));
    assert_eq!(book.exchanges().len(), 1);
    assert_eq!(book.next_position(0x6C), 4);
}

#[test]
fn should_remove_the_book_with_its_identity() {
    let (persister, _tmp, path) = fresh_persister();
    let w = wid(0x63);
    ensure_wallet_meta(&persister, &w);
    let owner = Identifier::from([0x05; 32]);
    let other = Identifier::from([0x06; 32]);
    store_identity(&persister, w, identity(owner, w, 0));
    store_book(
        &persister,
        w,
        owner,
        &[(0x6C, 1)],
        vec![exchange(other, owner, 0xC1)],
    );
    let mut removal = IdentityChangeSet::default();
    removal.removed.insert(owner);
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                identities: Some(removal),
                ..Default::default()
            },
        )
        .expect("remove the identity");
    persister.flush(w).expect("flush");
    drop(persister);

    let persister =
        SqlitePersister::open(SqlitePersisterConfig::new(&path)).expect("reopen persister");
    let conn = persister.lock_conn_for_test();
    for table in ["key_exchange_cursors", "key_exchanges"] {
        let column = if table == "key_exchanges" {
            "owner_id"
        } else {
            "identity_id"
        };
        let rows: i64 = conn
            .query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE {column} = ?1"),
                params![owner.as_slice()],
                |row| row.get(0),
            )
            .expect("count");
        assert_eq!(rows, 0, "{table} keeps no row of a removed identity");
    }
}

#[test]
fn should_refuse_a_book_for_an_identity_of_another_wallet() {
    let (persister, _tmp, _path) = fresh_persister();
    let w = wid(0x64);
    let other_wallet = wid(0x65);
    ensure_wallet_meta(&persister, &w);
    ensure_wallet_meta(&persister, &other_wallet);
    let owner = Identifier::from([0x07; 32]);
    store_identity(&persister, other_wallet, identity(owner, other_wallet, 0));
    let stored = persister.store(
        w,
        PlatformWalletChangeSet {
            key_exchanges: Some(KeyExchangeChangeSet {
                cursors: vec![KeyExchangeCursorEntry {
                    identity_id: owner,
                    bucket: 1,
                    next_position: 1,
                }],
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    assert!(
        stored.is_err() || persister.flush(w).is_err(),
        "a cursor of another wallet's identity must not be written"
    );
}
