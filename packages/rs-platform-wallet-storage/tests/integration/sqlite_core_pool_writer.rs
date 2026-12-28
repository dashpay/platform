#![allow(clippy::field_reassign_with_default)]

//! `core_address_pool` writer and read-time UTXO attribution.
//!
//! Covers pool rows with their `used` flags, the pool-resolved account index,
//! idempotent per-changeset pool state, and `key_class` survival.

use crate::common;

use common::{ensure_wallet_meta, fresh_persister, wid};
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::bip32::{ChildIndex, ChildNumber};
use key_wallet::managed_account::address_pool::{AddressPoolType, AddressState, PublicKeyType};
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;
use key_wallet::Seed;
use key_wallet::{AddressInfo, Network, Utxo};
use platform_wallet::changeset::{
    AccountAddressPoolEntry, AccountRegistrationEntry, CoreChangeSet, PersistenceError,
    PlatformWalletChangeSet, PlatformWalletPersistence, ProviderKeyAccountEntry,
    ProviderKeyExtendedPubKey, WalletMetadataEntry,
};
use platform_wallet::wallet::platform_wallet::WalletId;
use platform_wallet::wallet::provider_key_at_index::{
    derive_platform_node_public_keys, populate_platform_node_pool,
};
use platform_wallet_storage::sqlite::schema::{core_pool, core_state};
use platform_wallet_storage::sqlite::util::safe_cast::SafeCastTarget;
use platform_wallet_storage::{
    LoadPolicy, LoadSite, SqlitePersister, SqlitePersisterConfig, WalletStorageError,
    SIZE_LIMIT_BYTES,
};
use rusqlite::limits::Limit;

/// Real external-pool `AddressInfo`s for a wallet's Standard BIP44 account 0,
/// sorted by derivation index — genuine scripts that round-trip.
fn external_infos(seed_byte: u8) -> Vec<AddressInfo> {
    let wallet = Wallet::from_seed(
        Seed::new([seed_byte; 64]),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .unwrap();
    let info = ManagedWalletInfo::from_wallet(&wallet, 0);
    for managed in info.all_managed_accounts() {
        if !matches!(
            managed.managed_account_type().to_account_type(),
            AccountType::Standard {
                index: ChildIndex::ZERO,
                ..
            }
        ) {
            continue;
        }
        for pool in managed.managed_account_type().address_pools() {
            if pool.pool_type() != AddressPoolType::External || pool.addresses().is_empty() {
                continue;
            }
            let mut infos: Vec<AddressInfo> = pool.addresses().values().cloned().collect();
            infos.sort_by_key(|a| a.index);
            return infos;
        }
    }
    panic!("wallet must expose a non-empty Standard BIP44 external pool");
}

fn utxo_on(info: &AddressInfo, value: u64) -> Utxo {
    Utxo {
        outpoint: dashcore::OutPoint {
            txid: dashcore::Txid::from_byte_array([info.index as u8 ^ 0x5A; 32]),
            vout: 0,
        },
        txout: dashcore::TxOut {
            value,
            script_pubkey: info.address.script_pubkey(),
        },
        address: info.address.clone(),
        height: 10,
        is_coinbase: false,
        is_confirmed: true,
        is_instantlocked: false,
        is_locked: false,
        is_trusted: false,
    }
}

fn pool_entry(
    account_type: AccountType,
    pool_type: AddressPoolType,
    addresses: Vec<AddressInfo>,
) -> AccountAddressPoolEntry {
    AccountAddressPoolEntry {
        account_type,
        pool_type,
        addresses,
    }
}

fn wallet_storage_error(err: PersistenceError) -> Box<WalletStorageError> {
    let source = match err {
        PersistenceError::Backend { source, .. } => source,
        other => panic!("expected Backend {{ .. }}, got {other:?}"),
    };
    source
        .downcast::<WalletStorageError>()
        .unwrap_or_else(|source| panic!("expected WalletStorageError, got {source}"))
}

fn provider_platform_registration(wallet: &Wallet) -> ProviderKeyAccountEntry {
    ProviderKeyAccountEntry {
        account_type: AccountType::ProviderPlatformKeys,
        extended_public_key: ProviderKeyExtendedPubKey::EdDSA(
            wallet
                .accounts
                .eddsa_account_of_type(AccountType::ProviderPlatformKeys)
                .expect("EdDSA platform account")
                .ed25519_public_key
                .clone(),
        ),
    }
}

fn typed_platform_node_info(seed_byte: u8, index: u32, key_byte: u8) -> AddressInfo {
    let mut info = external_infos(seed_byte)
        .into_iter()
        .nth(index as usize)
        .expect("derived address at requested index");
    info.public_key = Some(PublicKeyType::EdDSA(vec![key_byte; 32]));
    info
}

fn provider_platform_pool_entry(addresses: Vec<AddressInfo>) -> AccountAddressPoolEntry {
    pool_entry(
        AccountType::ProviderPlatformKeys,
        AddressPoolType::AbsentHardened,
        addresses,
    )
}

fn loaded_provider_platform_infos(
    persister: &SqlitePersister,
    wallet_id: &WalletId,
) -> Vec<AddressInfo> {
    let state = persister.load().expect("load wallet state");
    let wallet_info = &state
        .wallets
        .get(wallet_id)
        .expect("wallet rehydrated")
        .wallet_info;
    let account = wallet_info
        .all_managed_accounts()
        .into_iter()
        .find(|managed| {
            managed.managed_account_type().to_account_type() == AccountType::ProviderPlatformKeys
        })
        .expect("restored platform-node managed account");
    account
        .managed_account_type()
        .address_pools()
        .into_iter()
        .find(|pool| pool.pool_type() == AddressPoolType::AbsentHardened)
        .expect("restored platform-node hardened pool")
        .addresses()
        .values()
        .cloned()
        .collect()
}

/// Six pool rows with `used` set on indices {0,2,4}; the pool
/// table is a first-class row store, not a `core_utxos` derivation.
#[test]
fn pool_rows_with_used_flags() {
    let (persister, _tmp, _path) = fresh_persister();
    let w: WalletId = wid(0xA0);
    ensure_wallet_meta(&persister, &w);

    let mut infos = external_infos(0x11);
    infos.truncate(6);
    assert_eq!(infos.len(), 6, "need at least six derived addresses");
    for info in infos.iter_mut() {
        info.state = if matches!(info.index, 0 | 2 | 4) {
            AddressState::Used
        } else {
            AddressState::Available
        };
    }
    let entry = pool_entry(
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
        AddressPoolType::External,
        infos.clone(),
    );
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                account_address_pools: vec![entry],
                ..Default::default()
            },
        )
        .unwrap();

    let conn = persister.lock_conn_for_test();
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM core_address_pool \
             WHERE wallet_id = ?1 AND account_index = 0 AND key_class = 0 AND pool_type = 0",
            rusqlite::params![w.as_slice()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 6, "exactly six scoped rows");

    for info in &infos {
        let used: i64 = conn
            .query_row(
                "SELECT used FROM core_address_pool \
                 WHERE wallet_id = ?1 AND account_index = 0 AND key_class = 0 \
                   AND pool_type = 0 AND address_index = ?2",
                rusqlite::params![w.as_slice(), i64::from(info.index)],
                |r| r.get(0),
            )
            .unwrap();
        let expect = i64::from(matches!(info.index, 0 | 2 | 4));
        assert_eq!(used, expect, "used flag for index {}", info.index);
    }
}

#[test]
fn reserved_address_persists_reservation_timestamp() {
    let (persister, _tmp, _path) = fresh_persister();
    let w: WalletId = wid(0xB0);
    ensure_wallet_meta(&persister, &w);

    let mut info = external_infos(0xB0).remove(0);
    let reserved_at = 1_752_528_623;
    info.state = AddressState::Reserved { at: reserved_at };
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                account_address_pools: vec![pool_entry(
                    AccountType::Standard {
                        index: ChildIndex::ZERO,
                        standard_account_type: StandardAccountType::BIP44Account,
                    },
                    AddressPoolType::External,
                    vec![info],
                )],
                ..Default::default()
            },
        )
        .unwrap();

    let conn = persister.lock_conn_for_test();
    let (used, stored_reserved_at): (i64, Option<i64>) = conn
        .query_row(
            "SELECT used, reserved_at FROM core_address_pool WHERE wallet_id = ?1",
            rusqlite::params![w.as_slice()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(used, 0);
    assert_eq!(stored_reserved_at, Some(reserved_at as i64));
}

#[test]
fn available_and_used_addresses_persist_without_reservation_timestamp() {
    let (persister, _tmp, _path) = fresh_persister();
    let w: WalletId = wid(0xB1);
    ensure_wallet_meta(&persister, &w);

    let mut infos = external_infos(0xB1);
    infos.truncate(2);
    infos[0].state = AddressState::Available;
    infos[1].state = AddressState::Used;
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                account_address_pools: vec![pool_entry(
                    AccountType::Standard {
                        index: ChildIndex::ZERO,
                        standard_account_type: StandardAccountType::BIP44Account,
                    },
                    AddressPoolType::External,
                    infos,
                )],
                ..Default::default()
            },
        )
        .unwrap();

    let conn = persister.lock_conn_for_test();
    let mut stmt = conn
        .prepare(
            "SELECT used, reserved_at FROM core_address_pool \
             WHERE wallet_id = ?1 ORDER BY address_index",
        )
        .unwrap();
    let rows = stmt
        .query_map(rusqlite::params![w.as_slice()], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(rows, vec![(0, None), (1, None)]);
}

#[test]
fn used_address_cannot_regain_reservation_from_stale_snapshot() {
    let (persister, _tmp, _path) = fresh_persister();
    let w: WalletId = wid(0xB2);
    ensure_wallet_meta(&persister, &w);

    let mut info = external_infos(0xB2).remove(0);
    let account_type = AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP44Account,
    };
    info.state = AddressState::Used;
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                account_address_pools: vec![pool_entry(
                    account_type,
                    AddressPoolType::External,
                    vec![info.clone()],
                )],
                ..Default::default()
            },
        )
        .unwrap();

    info.state = AddressState::Reserved { at: 1_752_528_624 };
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                account_address_pools: vec![pool_entry(
                    account_type,
                    AddressPoolType::External,
                    vec![info],
                )],
                ..Default::default()
            },
        )
        .unwrap();

    let conn = persister.lock_conn_for_test();
    let state: (i64, Option<i64>) = conn
        .query_row(
            "SELECT used, reserved_at FROM core_address_pool WHERE wallet_id = ?1",
            rusqlite::params![w.as_slice()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, (1, None));
}

/// A reservation is a claim the backend can take back: storing the address
/// available again clears it, while storing it used makes it final. This is
/// what a two-step contact payment relies on to release the address of a
/// send that never reached the network, which a `used` flag (monotonic, MAX)
/// could not express.
#[test]
fn should_release_a_reservation_or_promote_it_to_used() {
    let (persister, _tmp, _path) = fresh_persister();
    let w: WalletId = wid(0xB3);
    ensure_wallet_meta(&persister, &w);
    let account_type = AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP44Account,
    };
    let mut infos = external_infos(0xB3);
    infos.truncate(2);
    let store = |infos: Vec<AddressInfo>| {
        persister
            .store(
                w,
                PlatformWalletChangeSet {
                    account_address_pools: vec![pool_entry(
                        account_type,
                        AddressPoolType::External,
                        infos,
                    )],
                    ..Default::default()
                },
            )
            .unwrap();
    };

    // Both reserved, as a send stores them before its broadcast.
    for info in &mut infos {
        info.state = AddressState::Reserved { at: 1_752_528_625 };
    }
    store(infos.clone());
    // Index 0: rejected — released. Index 1: sent — used.
    infos[0].state = AddressState::Available;
    infos[1].state = AddressState::Used;
    let (released, sent) = (infos[0].address.clone(), infos[1].address.clone());
    store(infos);

    // What a reload restores as used — the loader `load()` rehydrates the
    // pool from: the sent address, never the released one.
    {
        let conn = persister.lock_conn_for_test();
        let reloaded: Vec<_> = core_pool::load_used_addresses(&conn, &w, Network::Testnet)
            .unwrap()
            .into_iter()
            .map(|(address, _)| address)
            .collect();
        assert_eq!(
            reloaded,
            vec![sent],
            "released {released} must reload available"
        );
    }

    let conn = persister.lock_conn_for_test();
    let mut stmt = conn
        .prepare(
            "SELECT used, reserved_at FROM core_address_pool \
             WHERE wallet_id = ?1 ORDER BY address_index",
        )
        .unwrap();
    let rows = stmt
        .query_map(rusqlite::params![w.as_slice()], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        rows,
        vec![(0, None), (1, None)],
        "the released address is available on disk, the sent one used"
    );
}

/// UTXOs resolve to their pool-declared account during reads.
#[test]
fn account_index_is_resolved_from_pool() {
    let (persister, _tmp, _path) = fresh_persister();
    let w: WalletId = wid(0xA2);
    ensure_wallet_meta(&persister, &w);

    let infos = external_infos(0x22);
    let addr0 = infos[0].clone();
    let addr1 = infos[1].clone();

    // Pools declaring the address' owning account: addr0 -> account 0,
    // addr1 -> account 1 (non-default).
    let pools = vec![
        pool_entry(
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            AddressPoolType::External,
            vec![addr0.clone()],
        ),
        pool_entry(
            AccountType::Standard {
                index: ChildIndex::new_const(1),
                standard_account_type: StandardAccountType::BIP44Account,
            },
            AddressPoolType::External,
            vec![addr1.clone()],
        ),
    ];
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                account_address_pools: pools,
                core: Some(CoreChangeSet {
                    new_utxos: vec![utxo_on(&addr0, 111), utxo_on(&addr1, 222)],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();

    let conn = persister.lock_conn_for_test();
    let by_account = core_state::list_unspent_utxos(&conn, &w).unwrap();
    assert_eq!(
        by_account.get(&1).map(|rows| rows[0].value),
        Some(222),
        "UTXO on account 1's address must resolve to account 1"
    );
    assert_eq!(
        by_account.get(&0).map(|rows| rows[0].value),
        Some(111),
        "UTXO on account 0's address must resolve to account 0"
    );
}

/// A UTXO whose script matches no pool row resolves to the fallback account.
#[test]
fn utxo_without_pool_row_resolves_to_account_zero() {
    let (persister, _tmp, _path) = fresh_persister();
    let w: WalletId = wid(0xA3);
    ensure_wallet_meta(&persister, &w);

    let infos = external_infos(0x33);
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    new_utxos: vec![utxo_on(&infos[0], 500)],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();

    let conn = persister.lock_conn_for_test();
    let by_account = core_state::list_unspent_utxos(&conn, &w).unwrap();
    assert_eq!(by_account.get(&0).map(|rows| rows[0].value), Some(500));
}

/// A used-flag flip persists and a second no-op flush leaves the
/// pool rows unchanged; `used` is monotonic and never reverts.
#[test]
fn pool_state_idempotent_and_monotonic() {
    let (persister, _tmp, _path) = fresh_persister();
    let w: WalletId = wid(0xA4);
    ensure_wallet_meta(&persister, &w);

    let mut infos = external_infos(0x44);
    infos.truncate(3);
    let mk = |infos: &[AddressInfo]| {
        pool_entry(
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            AddressPoolType::External,
            infos.to_vec(),
        )
    };
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                account_address_pools: vec![mk(&infos)],
                ..Default::default()
            },
        )
        .unwrap();

    // Flip index 1 to used.
    let mut flipped = infos.clone();
    flipped[1].state = AddressState::Used;
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                account_address_pools: vec![mk(&flipped)],
                ..Default::default()
            },
        )
        .unwrap();

    let used_of = |conn: &rusqlite::Connection, idx: u32| -> i64 {
        conn.query_row(
            "SELECT used FROM core_address_pool \
             WHERE wallet_id = ?1 AND account_index = 0 AND pool_type = 0 AND address_index = ?2",
            rusqlite::params![w.as_slice(), i64::from(idx)],
            |r| r.get(0),
        )
        .unwrap()
    };
    {
        let conn = persister.lock_conn_for_test();
        assert_eq!(used_of(&conn, 1), 1, "flip must persist");
        assert_eq!(used_of(&conn, 0), 0, "unrelated row unchanged");
    }

    // A stale snapshot with used=false for index 1 must NOT un-use it.
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                account_address_pools: vec![mk(&infos)],
                ..Default::default()
            },
        )
        .unwrap();
    let conn = persister.lock_conn_for_test();
    assert_eq!(
        used_of(&conn, 1),
        1,
        "used is monotonic — a stale snapshot never reverts it"
    );
}

/// A non-default `key_class` round-trips into the pool row's PK.
#[test]
fn key_class_survives() {
    let (persister, _tmp, _path) = fresh_persister();
    let w: WalletId = wid(0xA5);
    ensure_wallet_meta(&persister, &w);

    let infos = external_infos(0x55);
    let entry = pool_entry(
        AccountType::PlatformPayment {
            account: ChildIndex::new_const(2),
            key_class: ChildIndex::new_const(1),
        },
        AddressPoolType::External,
        vec![infos[0].clone()],
    );
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                account_address_pools: vec![entry],
                ..Default::default()
            },
        )
        .unwrap();

    let conn = persister.lock_conn_for_test();
    let (account_index, key_class): (i64, i64) = conn
        .query_row(
            "SELECT account_index, key_class FROM core_address_pool WHERE wallet_id = ?1",
            rusqlite::params![w.as_slice()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(account_index, 2, "PlatformPayment account index");
    assert_eq!(key_class, 1, "non-default key_class must survive");
}

/// A single external `AddressInfo` at derivation index 0 for a seed, with a
/// chosen `used` flag. Two seeds yield distinct scripts so a cross-account
/// overwrite is observable.
fn index_zero_info(seed_byte: u8, used: bool) -> Vec<AddressInfo> {
    let mut infos = external_infos(seed_byte);
    infos.truncate(1);
    infos[0].state = if used {
        AddressState::Used
    } else {
        AddressState::Available
    };
    infos
}

/// Assert the pool rows for `(wallet, account_type)` are exactly `(script,
/// used)`, and that `total` rows exist for the wallet overall.
fn assert_pool_row(
    persister: &platform_wallet_storage::SqlitePersister,
    w: &WalletId,
    label: &str,
    want_script: &[u8],
    want_used: i64,
) {
    let conn = persister.lock_conn_for_test();
    let (script, used): (Vec<u8>, i64) = conn
        .query_row(
            "SELECT script, used FROM core_address_pool \
             WHERE wallet_id = ?1 AND account_type = ?2",
            rusqlite::params![w.as_slice(), label],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap_or_else(|e| panic!("expected exactly one row for {label}: {e}"));
    assert_eq!(script, want_script, "{label} script must survive verbatim");
    assert_eq!(used, want_used, "{label} used flag must survive");
}

/// Two account types that both collapse to the `(account_index=0,
/// key_class=0)` sentinel — `IdentityRegistration` and `ProviderVotingKeys` —
/// must not overwrite each other's pool rows. Before the PK was widened with
/// `account_type` they upserted onto one PK tuple, silently losing one
/// account's `script` and merging `used`.
#[test]
fn distinct_account_types_sharing_index_zero_do_not_collide() {
    let (persister, _tmp, _path) = fresh_persister();
    let w: WalletId = wid(0xA6);
    ensure_wallet_meta(&persister, &w);

    let id_reg = index_zero_info(0x61, true);
    let prov = index_zero_info(0x62, false);
    assert_ne!(
        id_reg[0].address.script_pubkey(),
        prov[0].address.script_pubkey(),
        "the two account types must carry distinct scripts to prove no overwrite"
    );

    persister
        .store(
            w,
            PlatformWalletChangeSet {
                account_address_pools: vec![
                    pool_entry(
                        AccountType::IdentityRegistration,
                        AddressPoolType::External,
                        id_reg.clone(),
                    ),
                    pool_entry(
                        AccountType::ProviderVotingKeys,
                        AddressPoolType::External,
                        prov.clone(),
                    ),
                ],
                ..Default::default()
            },
        )
        .unwrap();

    assert_pool_row(
        &persister,
        &w,
        "identity_registration",
        id_reg[0].address.script_pubkey().as_bytes(),
        1,
    );
    assert_pool_row(
        &persister,
        &w,
        "provider_voting",
        prov[0].address.script_pubkey().as_bytes(),
        0,
    );
    let conn = persister.lock_conn_for_test();
    let total: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM core_address_pool WHERE wallet_id = ?1",
            rusqlite::params![w.as_slice()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(total, 2, "both account types must persist as separate rows");
}

/// `Standard { index: 0 }` and `CoinJoin { index: 0 }` also both map to
/// `(account_index=0, key_class=0)` yet are distinct accounts; the
/// `account_type` discriminator (`standard_bip44` vs `coinjoin`) must keep
/// their pool rows separate.
#[test]
fn standard_and_coinjoin_index_zero_do_not_collide() {
    let (persister, _tmp, _path) = fresh_persister();
    let w: WalletId = wid(0xA7);
    ensure_wallet_meta(&persister, &w);

    let std0 = index_zero_info(0x71, true);
    let cj0 = index_zero_info(0x72, false);
    assert_ne!(
        std0[0].address.script_pubkey(),
        cj0[0].address.script_pubkey(),
        "the two account types must carry distinct scripts to prove no overwrite"
    );

    persister
        .store(
            w,
            PlatformWalletChangeSet {
                account_address_pools: vec![
                    pool_entry(
                        AccountType::Standard {
                            index: ChildIndex::ZERO,
                            standard_account_type: StandardAccountType::BIP44Account,
                        },
                        AddressPoolType::External,
                        std0.clone(),
                    ),
                    pool_entry(
                        AccountType::CoinJoin {
                            index: ChildIndex::ZERO,
                        },
                        AddressPoolType::External,
                        cj0.clone(),
                    ),
                ],
                ..Default::default()
            },
        )
        .unwrap();

    assert_pool_row(
        &persister,
        &w,
        "standard_bip44",
        std0[0].address.script_pubkey().as_bytes(),
        1,
    );
    assert_pool_row(
        &persister,
        &w,
        "coinjoin",
        cj0[0].address.script_pubkey().as_bytes(),
        0,
    );
}

/// Two DashPay contacts on one wallet both collapse to
/// `(account_type='dashpay_receiving', account_index=0, key_class=0)` — the
/// same `user_identity_id`, distinct `friend_identity_id`. Before the PK
/// carried the DashPay identity pair, the second contact's pool row would
/// silently overwrite the first's via `ON CONFLICT DO UPDATE`.
#[test]
fn distinct_dashpay_friends_do_not_collide_in_pool() {
    let (persister, _tmp, _path) = fresh_persister();
    let w: WalletId = wid(0xA8);
    ensure_wallet_meta(&persister, &w);

    let user_identity_id = [0xABu8; 32];
    let friend_a = index_zero_info(0x81, true);
    let friend_b = index_zero_info(0x82, false);
    assert_ne!(
        friend_a[0].address.script_pubkey(),
        friend_b[0].address.script_pubkey(),
        "the two contacts must carry distinct scripts to prove no overwrite"
    );

    let dashpay_account = |friend_identity_id: [u8; 32]| AccountType::DashpayReceivingFunds {
        index: ChildIndex::ZERO,
        user_identity_id,
        friend_identity_id,
    };

    persister
        .store(
            w,
            PlatformWalletChangeSet {
                account_address_pools: vec![
                    pool_entry(
                        dashpay_account([0x01; 32]),
                        AddressPoolType::External,
                        friend_a.clone(),
                    ),
                    pool_entry(
                        dashpay_account([0x02; 32]),
                        AddressPoolType::External,
                        friend_b.clone(),
                    ),
                ],
                ..Default::default()
            },
        )
        .unwrap();

    let conn = persister.lock_conn_for_test();
    let assert_friend_row = |friend_identity_id: [u8; 32], want_script: &[u8], want_used: i64| {
        let (script, used): (Vec<u8>, i64) = conn
            .query_row(
                "SELECT script, used FROM core_address_pool \
                 WHERE wallet_id = ?1 AND account_type = 'dashpay_receiving' \
                 AND user_identity_id = ?2 AND friend_identity_id = ?3",
                rusqlite::params![w.as_slice(), &user_identity_id[..], &friend_identity_id[..]],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap_or_else(|e| {
                panic!("expected exactly one row for friend {friend_identity_id:?}: {e}")
            });
        assert_eq!(
            script, want_script,
            "contact's script must survive verbatim"
        );
        assert_eq!(used, want_used, "contact's used flag must survive");
    };
    assert_friend_row(
        [0x01; 32],
        friend_a[0].address.script_pubkey().as_bytes(),
        1,
    );
    assert_friend_row(
        [0x02; 32],
        friend_b[0].address.script_pubkey().as_bytes(),
        0,
    );

    let total: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM core_address_pool WHERE wallet_id = ?1",
            rusqlite::params![w.as_slice()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(total, 2, "both contacts must persist as separate rows");
}

/// Repro for a real gap found while merging PR #4117 with upstream PR #4127.
/// PR #4127 replaced the removed `derived_platform_node_keys` persistence with
/// generic `account_address_pools` snapshots, but SQLite's `core_pool.rs` and
/// `persister.rs` do not carry or restore the raw platform-node public key.
/// Reference: dashpay/platform#4113.
#[test]
fn platform_node_key_public_keys_survive_sqlite_store_and_load() {
    let wallet = Wallet::from_seed(
        Seed::new([0x33u8; 64]),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .unwrap();
    let keys = platform_wallet::wallet::provider_key_at_index::derive_platform_node_public_keys(
        &wallet,
        Network::Testnet,
        3,
    )
    .expect("derive");
    let mut wallet_info = ManagedWalletInfo::from_wallet(&wallet, 0);
    platform_wallet::wallet::provider_key_at_index::populate_platform_node_pool(
        &mut wallet_info,
        &keys,
        Network::Testnet,
    )
    .expect("populate");

    let platform_node_account = wallet_info
        .all_managed_accounts()
        .into_iter()
        .find(|managed| {
            managed.managed_account_type().to_account_type() == AccountType::ProviderPlatformKeys
        })
        .expect("platform-node managed account");
    let platform_node_pool = platform_node_account
        .managed_account_type()
        .address_pools()
        .into_iter()
        .find(|pool| pool.pool_type() == AddressPoolType::AbsentHardened)
        .expect("platform-node hardened pool");
    let addresses = platform_node_pool
        .addresses()
        .values()
        .cloned()
        .collect::<Vec<AddressInfo>>();
    assert_eq!(
        addresses.len(),
        3,
        "the in-memory platform-node pool must contain all three derived keys"
    );
    assert!(
        addresses.iter().all(|info| info.public_key.is_some()),
        "the in-memory platform-node pool must carry every derived public key"
    );
    let pool_entry = AccountAddressPoolEntry {
        account_type: AccountType::ProviderPlatformKeys,
        pool_type: AddressPoolType::AbsentHardened,
        addresses,
    };
    let provider_registration = ProviderKeyAccountEntry {
        account_type: AccountType::ProviderPlatformKeys,
        extended_public_key: ProviderKeyExtendedPubKey::EdDSA(
            wallet
                .accounts
                .eddsa_account_of_type(AccountType::ProviderPlatformKeys)
                .expect("eddsa account")
                .ed25519_public_key
                .clone(),
        ),
    };

    let (persister, _tmp, path) = fresh_persister();
    let w: WalletId = wid(0x99);
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                wallet_metadata: Some(WalletMetadataEntry {
                    network: Network::Testnet,
                    wallet_group_id: [0; 32],
                    birth_height: 1,
                }),
                provider_key_account_registrations: vec![provider_registration],
                account_address_pools: vec![pool_entry],
                ..Default::default()
            },
        )
        .expect("store");
    drop(persister);

    let persister =
        SqlitePersister::open(SqlitePersisterConfig::new(&path)).expect("reopen persister");
    let state = persister.load().expect("load");
    let restored = &state
        .wallets
        .get(&w)
        .expect("wallet rehydrated")
        .wallet_info;
    let restored_platform_node_account = restored
        .all_managed_accounts()
        .into_iter()
        .find(|managed| {
            managed.managed_account_type().to_account_type() == AccountType::ProviderPlatformKeys
        })
        .expect("restored platform-node managed account");
    let restored_platform_node_pool = restored_platform_node_account
        .managed_account_type()
        .address_pools()
        .into_iter()
        .find(|pool| pool.pool_type() == AddressPoolType::AbsentHardened)
        .expect("restored platform-node hardened pool");

    assert_eq!(
        restored_platform_node_pool.addresses().len(),
        3,
        "all three platform-node indices must survive SQLite store()->load()"
    );
    for key in &keys {
        let restored_info = restored_platform_node_pool
            .addresses()
            .get(&key.index)
            .unwrap_or_else(|| panic!("platform-node index {} did not survive SQLite", key.index));
        let expected = Some(PublicKeyType::EdDSA(key.public_key.to_vec()));
        assert_eq!(
            restored_info.public_key, expected,
            "platform-node public key at index {} did not survive SQLite store()->load() \
             — see doc comment: core_pool.rs never persists AddressInfo.public_key",
            key.index
        );
    }
}

#[test]
fn conflicting_typed_pool_key_is_rejected_and_original_survives_load() {
    let wallet = Wallet::from_seed(
        Seed::new([0xA1; 64]),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("seed wallet");
    let (persister, _tmp, _path) = fresh_persister();
    let w: WalletId = wid(0x9A);
    let first = typed_platform_node_info(0xA2, 0, 0x11);
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                wallet_metadata: Some(WalletMetadataEntry {
                    network: Network::Testnet,
                    wallet_group_id: [0; 32],
                    birth_height: 1,
                }),
                provider_key_account_registrations: vec![provider_platform_registration(&wallet)],
                account_address_pools: vec![provider_platform_pool_entry(vec![first.clone()])],
                ..Default::default()
            },
        )
        .expect("store original typed pool key");

    let fresh_sibling = typed_platform_node_info(0xA2, 1, 0x22);
    let mut conflicting = first.clone();
    conflicting.public_key = Some(PublicKeyType::EdDSA(vec![0x33; 32]));
    let err = persister
        .store(
            w,
            PlatformWalletChangeSet {
                account_address_pools: vec![provider_platform_pool_entry(vec![
                    fresh_sibling,
                    conflicting,
                ])],
                ..Default::default()
            },
        )
        .expect_err("a different typed key at the same pool index must be rejected");
    let storage_error = wallet_storage_error(err);
    assert_eq!(storage_error.error_kind_str(), "typed_pool_key_conflict");

    let restored = loaded_provider_platform_infos(&persister, &w);
    assert_eq!(restored.len(), 1, "the rejected flush must be atomic");
    assert_eq!(
        restored[0].public_key, first.public_key,
        "the original typed key must remain intact"
    );
}

#[test]
fn untyped_pool_key_cannot_overwrite_persisted_typed_key() {
    let wallet = Wallet::from_seed(
        Seed::new([0xA3; 64]),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("seed wallet");
    let (persister, _tmp, path) = fresh_persister();
    let w: WalletId = wid(0x9D);
    let original = typed_platform_node_info(0xA4, 0, 0x71);
    let mut untyped = original.clone();
    untyped.public_key = None;
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                wallet_metadata: Some(WalletMetadataEntry {
                    network: Network::Testnet,
                    wallet_group_id: [0; 32],
                    birth_height: 1,
                }),
                provider_key_account_registrations: vec![provider_platform_registration(&wallet)],
                account_address_pools: vec![provider_platform_pool_entry(vec![untyped.clone()])],
                ..Default::default()
            },
        )
        .expect("store initial untyped pool row");
    drop(persister);

    let persister =
        SqlitePersister::open(SqlitePersisterConfig::new(&path)).expect("reopen persister");
    let restored_untyped = loaded_provider_platform_infos(&persister, &w);
    let mut expected_path = AccountType::ProviderPlatformKeys.derivation_path(Network::Testnet);
    expected_path.push(ChildNumber::Hardened(ChildIndex::ZERO));
    assert_eq!(restored_untyped.len(), 1);
    assert_eq!(restored_untyped[0].public_key, None);
    assert_eq!(restored_untyped[0].address, original.address);
    assert_eq!(restored_untyped[0].path, expected_path);
    assert_eq!(restored_untyped[0].state, AddressState::Available);

    persister
        .store(
            w,
            PlatformWalletChangeSet {
                account_address_pools: vec![provider_platform_pool_entry(vec![original.clone()])],
                ..Default::default()
            },
        )
        .expect("upgrade untyped pool row with typed key material");

    let err = persister
        .store(
            w,
            PlatformWalletChangeSet {
                account_address_pools: vec![provider_platform_pool_entry(vec![untyped])],
                ..Default::default()
            },
        )
        .expect_err("an untyped row must not erase a persisted typed key");
    assert_eq!(
        wallet_storage_error(err).error_kind_str(),
        "typed_pool_key_conflict"
    );

    let restored = loaded_provider_platform_infos(&persister, &w);
    assert_eq!(restored.len(), 1, "the rejected flush must be atomic");
    assert_eq!(restored[0].public_key, original.public_key);
}

#[test]
fn malformed_typed_pool_key_widths_are_rejected_before_insert() {
    let malformed_keys = [
        PublicKeyType::ECDSA(vec![0x11; 32]),
        PublicKeyType::EdDSA(vec![0x22; 31]),
        PublicKeyType::BLS(vec![0x33; 47]),
    ];

    for (case, malformed_key) in malformed_keys.into_iter().enumerate() {
        let (persister, _tmp, _path) = fresh_persister();
        let w: WalletId = wid(0xA0 + case as u8);
        ensure_wallet_meta(&persister, &w);
        let mut info = external_infos(0xA5 + case as u8)
            .into_iter()
            .next()
            .expect("derived address");
        info.public_key = Some(malformed_key);

        let err = persister
            .store(
                w,
                PlatformWalletChangeSet {
                    account_address_pools: vec![pool_entry(
                        AccountType::Standard {
                            index: ChildIndex::ZERO,
                            standard_account_type: StandardAccountType::BIP44Account,
                        },
                        AddressPoolType::External,
                        vec![info],
                    )],
                    ..Default::default()
                },
            )
            .expect_err("a malformed typed key must be rejected before commit");
        assert_eq!(wallet_storage_error(err).error_kind_str(), "blob_decode");

        let conn = persister.lock_conn_for_test();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM core_address_pool WHERE wallet_id = ?1",
                rusqlite::params![w.as_slice()],
                |row| row.get(0),
            )
            .expect("count pool rows");
        assert_eq!(count, 0, "malformed key case {case} reached the database");
    }
}

#[test]
fn should_reject_mismatched_pool_key_nullability_on_load() {
    for (case, clear_column) in ["key_type", "public_key"].into_iter().enumerate() {
        let seed = 0xB5 + case as u8;
        let wallet = Wallet::from_seed(
            Seed::new([seed; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("seed wallet");
        let (persister, _tmp, _path) = fresh_persister();
        let w: WalletId = wid(0xB0 + case as u8);
        let account_type = AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        };
        let account_xpub = wallet
            .accounts
            .account_of_type(account_type)
            .expect("standard BIP44 account")
            .account_xpub;
        let mut info = external_infos(seed)
            .into_iter()
            .next()
            .expect("derived address");
        info.public_key = Some(PublicKeyType::ECDSA(vec![0x44; 33]));
        persister
            .store(
                w,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    account_registrations: vec![AccountRegistrationEntry {
                        account_type,
                        account_xpub,
                    }],
                    account_address_pools: vec![pool_entry(
                        account_type,
                        AddressPoolType::External,
                        vec![info],
                    )],
                    ..Default::default()
                },
            )
            .expect("store valid typed pool row");

        {
            let conn = persister.lock_conn_for_test();
            conn.execute(
                &format!("UPDATE core_address_pool SET {clear_column} = NULL WHERE wallet_id = ?1"),
                rusqlite::params![w.as_slice()],
            )
            .expect("corrupt paired nullable columns");
        }
        let err = wallet_storage_error(
            persister
                .load()
                .expect_err("mismatched typed-key nullability must fail hard"),
        );
        assert_eq!(err.error_kind_str(), "blob_decode", "case {clear_column}");
        assert!(
            matches!(
                *err,
                WalletStorageError::BlobDecode {
                    reason: "core_address_pool.public_key and key_type nullability differ"
                }
            ),
            "case {clear_column}: unexpected error {err:?}"
        );
    }
}

#[test]
fn identical_typed_pool_key_is_idempotent() {
    let wallet = Wallet::from_seed(
        Seed::new([0xB1; 64]),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("seed wallet");
    let (persister, _tmp, _path) = fresh_persister();
    let w: WalletId = wid(0x9B);
    let info = typed_platform_node_info(0xB2, 0, 0x44);
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                wallet_metadata: Some(WalletMetadataEntry {
                    network: Network::Testnet,
                    wallet_group_id: [0; 32],
                    birth_height: 1,
                }),
                provider_key_account_registrations: vec![provider_platform_registration(&wallet)],
                account_address_pools: vec![provider_platform_pool_entry(vec![info.clone()])],
                ..Default::default()
            },
        )
        .expect("store original typed pool key");
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                account_address_pools: vec![provider_platform_pool_entry(vec![info.clone()])],
                ..Default::default()
            },
        )
        .expect("re-store identical typed pool key");

    let restored = loaded_provider_platform_infos(&persister, &w);
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].public_key, info.public_key);
}

#[test]
fn typed_pool_key_at_fresh_index_succeeds() {
    let wallet = Wallet::from_seed(
        Seed::new([0xC1; 64]),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("seed wallet");
    let (persister, _tmp, _path) = fresh_persister();
    let w: WalletId = wid(0x9C);
    let first = typed_platform_node_info(0xC2, 0, 0x55);
    let fresh = typed_platform_node_info(0xC2, 1, 0x66);
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                wallet_metadata: Some(WalletMetadataEntry {
                    network: Network::Testnet,
                    wallet_group_id: [0; 32],
                    birth_height: 1,
                }),
                provider_key_account_registrations: vec![provider_platform_registration(&wallet)],
                account_address_pools: vec![provider_platform_pool_entry(vec![first])],
                ..Default::default()
            },
        )
        .expect("store initial typed pool key");
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                account_address_pools: vec![provider_platform_pool_entry(vec![fresh.clone()])],
                ..Default::default()
            },
        )
        .expect("store typed pool key at a fresh index");

    let restored = loaded_provider_platform_infos(&persister, &w);
    assert_eq!(restored.len(), 2);
    assert_eq!(
        restored
            .iter()
            .find(|info| info.index == fresh.index)
            .expect("fresh index restored")
            .public_key,
        fresh.public_key
    );
}

#[test]
fn should_restore_platform_node_entry_identical_to_registration() {
    let wallet = Wallet::from_seed(
        Seed::new([0xD1; 64]),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("seed wallet");
    let keys = derive_platform_node_public_keys(&wallet, Network::Testnet, 3).expect("derive");
    let mut wallet_info = ManagedWalletInfo::from_wallet(&wallet, 0);
    populate_platform_node_pool(&mut wallet_info, &keys, Network::Testnet).expect("populate");

    let registered: Vec<AddressInfo> = wallet_info
        .all_managed_accounts()
        .into_iter()
        .find(|managed| {
            managed.managed_account_type().to_account_type() == AccountType::ProviderPlatformKeys
        })
        .expect("platform-node managed account")
        .managed_account_type()
        .address_pools()
        .into_iter()
        .find(|pool| pool.pool_type() == AddressPoolType::AbsentHardened)
        .expect("platform-node hardened pool")
        .addresses()
        .values()
        .cloned()
        .collect();

    let (persister, _tmp, path) = fresh_persister();
    let w: WalletId = wid(0xD1);
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                wallet_metadata: Some(WalletMetadataEntry {
                    network: Network::Testnet,
                    wallet_group_id: [0; 32],
                    birth_height: 1,
                }),
                provider_key_account_registrations: vec![provider_platform_registration(&wallet)],
                account_address_pools: vec![provider_platform_pool_entry(registered.clone())],
                ..Default::default()
            },
        )
        .expect("store");
    drop(persister);

    let persister =
        SqlitePersister::open(SqlitePersisterConfig::new(&path)).expect("reopen persister");
    let restored = loaded_provider_platform_infos(&persister, &w);
    assert_eq!(restored.len(), registered.len());
    for expected in &registered {
        let actual = restored
            .iter()
            .find(|info| info.index == expected.index)
            .unwrap_or_else(|| panic!("missing restored entry at index {}", expected.index));
        assert_eq!(actual.address, expected.address);
        assert_eq!(actual.path, expected.path);
        assert_eq!(actual.public_key, expected.public_key);
        assert_eq!(actual.state, expected.state);
    }
}

#[test]
fn should_reject_platform_node_row_with_ecdsa_key_type_on_load() {
    let wallet = Wallet::from_seed(
        Seed::new([0xD2; 64]),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("seed wallet");
    let (persister, _tmp, _path) = fresh_persister();
    let w: WalletId = wid(0xD2);
    let info = typed_platform_node_info(0xD2, 0, 0x11);
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                wallet_metadata: Some(WalletMetadataEntry {
                    network: Network::Testnet,
                    wallet_group_id: [0; 32],
                    birth_height: 1,
                }),
                provider_key_account_registrations: vec![provider_platform_registration(&wallet)],
                account_address_pools: vec![provider_platform_pool_entry(vec![info])],
                ..Default::default()
            },
        )
        .expect("store valid platform-node row");

    {
        let conn = persister.lock_conn_for_test();
        conn.execute(
            "UPDATE core_address_pool SET key_type = 0, public_key = ?1 WHERE wallet_id = ?2",
            rusqlite::params![vec![0x02u8; 33], w.as_slice()],
        )
        .expect("corrupt platform-node row to ECDSA key_type");
    }

    let err = wallet_storage_error(
        persister
            .load()
            .expect_err("platform-node row with ECDSA key_type must fail load"),
    );
    assert_eq!(err.error_kind_str(), "blob_decode");
    assert!(
        matches!(
            *err,
            WalletStorageError::BlobDecode {
                reason: "provider platform pool row does not carry an EdDSA public key"
            }
        ),
        "unexpected error: {err:?}"
    );
}

#[test]
fn should_reject_platform_node_row_with_short_eddsa_key_on_load() {
    let wallet = Wallet::from_seed(
        Seed::new([0xD3; 64]),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("seed wallet");
    let (persister, _tmp, _path) = fresh_persister();
    let w: WalletId = wid(0xD3);
    let info = typed_platform_node_info(0xD3, 0, 0x22);
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                wallet_metadata: Some(WalletMetadataEntry {
                    network: Network::Testnet,
                    wallet_group_id: [0; 32],
                    birth_height: 1,
                }),
                provider_key_account_registrations: vec![provider_platform_registration(&wallet)],
                account_address_pools: vec![provider_platform_pool_entry(vec![info])],
                ..Default::default()
            },
        )
        .expect("store valid platform-node row");

    {
        let conn = persister.lock_conn_for_test();
        conn.execute(
            "UPDATE core_address_pool SET public_key = ?1 WHERE wallet_id = ?2",
            rusqlite::params![vec![0x22u8; 31], w.as_slice()],
        )
        .expect("corrupt platform-node row to 31-byte EdDSA key");
    }

    let err = wallet_storage_error(
        persister
            .load()
            .expect_err("platform-node row with 31-byte EdDSA key must fail load"),
    );
    assert_eq!(err.error_kind_str(), "blob_decode");
    assert!(
        matches!(
            *err,
            WalletStorageError::BlobDecode {
                reason: "core_address_pool.public_key has the wrong length for key_type"
            }
        ),
        "unexpected error: {err:?}"
    );
}

#[test]
fn should_restore_keyless_platform_node_row_address_only_on_load() {
    let wallet = Wallet::from_seed(
        Seed::new([0xD4; 64]),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("seed wallet");
    let (persister, _tmp, path) = fresh_persister();
    let w: WalletId = wid(0xD4);
    let mut info = typed_platform_node_info(0xD4, 0, 0x33);
    info.state = AddressState::Used;
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                wallet_metadata: Some(WalletMetadataEntry {
                    network: Network::Testnet,
                    wallet_group_id: [0; 32],
                    birth_height: 1,
                }),
                provider_key_account_registrations: vec![provider_platform_registration(&wallet)],
                account_address_pools: vec![provider_platform_pool_entry(vec![info.clone()])],
                ..Default::default()
            },
        )
        .expect("store valid platform-node row");

    {
        let conn = persister.lock_conn_for_test();
        conn.execute(
            "UPDATE core_address_pool SET public_key = NULL, key_type = NULL WHERE wallet_id = ?1",
            rusqlite::params![w.as_slice()],
        )
        .expect("clear key columns on platform-node row");
    }
    drop(persister);

    let mut expected_path = AccountType::ProviderPlatformKeys.derivation_path(Network::Testnet);
    expected_path.push(ChildNumber::Hardened(ChildIndex::ZERO));

    for policy in [LoadPolicy::Strict, LoadPolicy::Recovery] {
        let persister =
            SqlitePersister::open(SqlitePersisterConfig::new(&path).with_load_policy(policy))
                .expect("reopen persister");
        let state = persister
            .load()
            .unwrap_or_else(|e| panic!("{policy:?}: keyless platform-node row must load: {e:?}"));
        assert!(
            !persister.last_load_degradation().degraded,
            "{policy:?}: keyless platform-node row must not record degradation"
        );
        let wallet_info = &state
            .wallets
            .get(&w)
            .expect("wallet rehydrated")
            .wallet_info;
        let account = wallet_info
            .all_managed_accounts()
            .into_iter()
            .find(|managed| {
                managed.managed_account_type().to_account_type()
                    == AccountType::ProviderPlatformKeys
            })
            .expect("restored platform-node managed account");
        let pool = account
            .managed_account_type()
            .address_pools()
            .into_iter()
            .find(|pool| pool.pool_type() == AddressPoolType::AbsentHardened)
            .expect("restored platform-node hardened pool");
        assert_eq!(pool.highest_used(), Some(0), "{policy:?}");
        let restored = pool.addresses().get(&0).expect("restored keyless entry");
        assert_eq!(restored.public_key, None, "{policy:?}");
        assert_eq!(restored.address, info.address, "{policy:?}");
        assert_eq!(restored.path, expected_path, "{policy:?}");
        assert_eq!(restored.state, AddressState::Used, "{policy:?}");
    }
}

#[test]
fn should_reject_half_null_platform_node_row_on_load() {
    for (case, clear_column) in ["key_type", "public_key"].into_iter().enumerate() {
        let wallet = Wallet::from_seed(
            Seed::new([0xD5 + case as u8; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("seed wallet");
        let (persister, _tmp, _path) = fresh_persister();
        let w: WalletId = wid(0xD5 + case as u8);
        let info = typed_platform_node_info(0xD5 + case as u8, 0, 0x44);
        persister
            .store(
                w,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    provider_key_account_registrations: vec![provider_platform_registration(
                        &wallet,
                    )],
                    account_address_pools: vec![provider_platform_pool_entry(vec![info])],
                    ..Default::default()
                },
            )
            .expect("store valid platform-node row");

        {
            let conn = persister.lock_conn_for_test();
            conn.execute(
                &format!("UPDATE core_address_pool SET {clear_column} = NULL WHERE wallet_id = ?1"),
                rusqlite::params![w.as_slice()],
            )
            .expect("corrupt half-null key pair");
        }

        let err = wallet_storage_error(
            persister
                .load()
                .expect_err("half-null platform-node row must fail load"),
        );
        assert_eq!(err.error_kind_str(), "blob_decode", "case {clear_column}");
        assert!(
            matches!(
                *err,
                WalletStorageError::BlobDecode {
                    reason: "core_address_pool.public_key and key_type nullability differ"
                }
            ),
            "case {clear_column}: unexpected error {err:?}"
        );
    }
}

#[test]
fn should_tolerate_undecodable_typed_platform_node_script_once() {
    for (case, used) in [false, true].into_iter().enumerate() {
        let wallet = Wallet::from_seed(
            Seed::new([0xD8 + case as u8; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("seed wallet");
        let (persister, _tmp, path) = fresh_persister();
        let w: WalletId = wid(0xD8 + case as u8);
        let healthy = typed_platform_node_info(0xD8 + case as u8, 0, 0x51);
        let mut damaged = typed_platform_node_info(0xD8 + case as u8, 1, 0x52);
        if used {
            damaged.state = AddressState::Used;
        }
        persister
            .store(
                w,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    provider_key_account_registrations: vec![provider_platform_registration(
                        &wallet,
                    )],
                    account_address_pools: vec![provider_platform_pool_entry(vec![
                        healthy.clone(),
                        damaged,
                    ])],
                    ..Default::default()
                },
            )
            .expect("store platform-node rows");

        {
            let conn = persister.lock_conn_for_test();
            // Bare OP_RETURN bytes cannot decode to an address.
            conn.execute(
                "UPDATE core_address_pool SET script = X'6A' \
                 WHERE wallet_id = ?1 AND address_index = 1",
                rusqlite::params![w.as_slice()],
            )
            .expect("corrupt script on typed platform-node row");
        }
        drop(persister);

        let strict = SqlitePersister::open(SqlitePersisterConfig::new(&path)).expect("open strict");
        let err = strict
            .load()
            .expect_err("strict load must fail on undecodable typed platform-node script");
        assert_eq!(
            wallet_storage_error(err).error_kind_str(),
            "address_decode",
            "used={used}"
        );
        drop(strict);

        let recovery = SqlitePersister::open(
            SqlitePersisterConfig::new(&path).with_load_policy(LoadPolicy::Recovery),
        )
        .expect("open recovery");
        let restored = loaded_provider_platform_infos(&recovery, &w);
        assert_eq!(restored.len(), 1, "used={used}: healthy row must survive");
        assert_eq!(restored[0].index, 0, "used={used}");
        assert_eq!(restored[0].public_key, healthy.public_key, "used={used}");
        assert_eq!(
            recovery
                .last_load_degradation()
                .by_site
                .get(&LoadSite::UndecodableAddressScript),
            Some(&1),
            "used={used}: undecodable script must be counted exactly once"
        );
    }
}

#[test]
fn should_restore_reserved_and_used_typed_platform_node_rows() {
    let wallet = Wallet::from_seed(
        Seed::new([0xDC; 64]),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("seed wallet");
    let (persister, _tmp, path) = fresh_persister();
    let w: WalletId = wid(0xDC);
    let mut used_info = typed_platform_node_info(0xDC, 0, 0x61);
    used_info.state = AddressState::Used;
    let mut reserved_info = typed_platform_node_info(0xDC, 1, 0x62);
    reserved_info.state = AddressState::Reserved { at: 12_345 };
    let available_info = typed_platform_node_info(0xDC, 2, 0x63);

    persister
        .store(
            w,
            PlatformWalletChangeSet {
                wallet_metadata: Some(WalletMetadataEntry {
                    network: Network::Testnet,
                    wallet_group_id: [0; 32],
                    birth_height: 1,
                }),
                provider_key_account_registrations: vec![provider_platform_registration(&wallet)],
                account_address_pools: vec![provider_platform_pool_entry(vec![
                    used_info.clone(),
                    reserved_info.clone(),
                    available_info.clone(),
                ])],
                ..Default::default()
            },
        )
        .expect("store typed platform-node rows");
    drop(persister);

    for policy in [LoadPolicy::Strict, LoadPolicy::Recovery] {
        let persister =
            SqlitePersister::open(SqlitePersisterConfig::new(&path).with_load_policy(policy))
                .expect("reopen persister");
        let state = persister
            .load()
            .unwrap_or_else(|e| panic!("{policy:?}: load must succeed: {e:?}"));
        assert!(
            !persister.last_load_degradation().degraded,
            "{policy:?}: clean store must not degrade"
        );
        let wallet_info = &state
            .wallets
            .get(&w)
            .expect("wallet rehydrated")
            .wallet_info;
        let account = wallet_info
            .all_managed_accounts()
            .into_iter()
            .find(|managed| {
                managed.managed_account_type().to_account_type()
                    == AccountType::ProviderPlatformKeys
            })
            .expect("restored platform-node managed account");
        let pool = account
            .managed_account_type()
            .address_pools()
            .into_iter()
            .find(|pool| pool.pool_type() == AddressPoolType::AbsentHardened)
            .expect("restored platform-node hardened pool");
        assert_eq!(pool.highest_used(), Some(0), "{policy:?}");
        assert_eq!(pool.addresses()[&0].state, AddressState::Used, "{policy:?}");
        assert_eq!(
            pool.addresses()[&0].public_key,
            used_info.public_key,
            "{policy:?}"
        );
        assert_eq!(
            pool.addresses()[&1].state,
            AddressState::Reserved { at: 12_345 },
            "{policy:?}"
        );
        assert_eq!(
            pool.addresses()[&1].public_key,
            reserved_info.public_key,
            "{policy:?}"
        );
        assert_eq!(
            pool.addresses()[&2].state,
            AddressState::Available,
            "{policy:?}"
        );
        assert_eq!(
            pool.addresses()[&2].public_key,
            available_info.public_key,
            "{policy:?}"
        );
    }
}

#[test]
fn should_reject_platform_node_key_corruption_before_undecodable_script_tolerance() {
    let cases: [(&str, &str, &str); 4] = [
        (
            "half_null_key_type",
            "UPDATE core_address_pool SET script = X'6A', key_type = NULL WHERE wallet_id = ?1",
            "core_address_pool.public_key and key_type nullability differ",
        ),
        (
            "half_null_public_key",
            "UPDATE core_address_pool SET script = X'6A', public_key = NULL WHERE wallet_id = ?1",
            "core_address_pool.public_key and key_type nullability differ",
        ),
        (
            "wrong_curve_ecdsa",
            "UPDATE core_address_pool SET script = X'6A', key_type = 0, public_key = zeroblob(33) \
             WHERE wallet_id = ?1",
            "provider platform pool row does not carry an EdDSA public key",
        ),
        (
            "wrong_length_eddsa",
            "UPDATE core_address_pool SET script = X'6A', key_type = 1, public_key = zeroblob(31) \
             WHERE wallet_id = ?1",
            "core_address_pool.public_key has the wrong length for key_type",
        ),
    ];

    for (case_idx, (label, sql, expected_reason)) in cases.into_iter().enumerate() {
        let seed = 0xE0 + case_idx as u8;
        let sick_wallet = Wallet::from_seed(
            Seed::new([seed; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("sick wallet");
        let healthy_wallet = Wallet::from_seed(
            Seed::new([seed.wrapping_add(0x40); 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("healthy wallet");
        let (persister, _tmp, path) = fresh_persister();
        let sick_id = sick_wallet.wallet_id;
        let healthy_id = healthy_wallet.wallet_id;
        let info = typed_platform_node_info(seed, 0, 0x71);
        persister
            .store(
                sick_id,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    provider_key_account_registrations: vec![provider_platform_registration(
                        &sick_wallet,
                    )],
                    account_address_pools: vec![provider_platform_pool_entry(vec![info])],
                    ..Default::default()
                },
            )
            .expect("store sick wallet");
        persister
            .store(
                healthy_id,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    provider_key_account_registrations: vec![provider_platform_registration(
                        &healthy_wallet,
                    )],
                    ..Default::default()
                },
            )
            .expect("store healthy sibling wallet");

        {
            let conn = persister.lock_conn_for_test();
            let updated = conn
                .execute(sql, rusqlite::params![sick_id.as_slice()])
                .expect("corrupt script and key columns");
            assert_eq!(updated, 1, "{label}");
        }
        drop(persister);

        let strict = SqlitePersister::open(SqlitePersisterConfig::new(&path)).expect("open strict");
        let err = wallet_storage_error(
            strict
                .load()
                .expect_err("Strict must reject combined script + key corruption"),
        );
        assert_eq!(err.error_kind_str(), "blob_decode", "{label}");
        assert!(
            matches!(*err, WalletStorageError::BlobDecode { reason } if reason == expected_reason),
            "{label}: expected `{expected_reason}`, got {err:?}"
        );
        drop(strict);

        let recovery = SqlitePersister::open(
            SqlitePersisterConfig::new(&path).with_load_policy(LoadPolicy::Recovery),
        )
        .expect("open recovery");
        let state = recovery.load().expect("Recovery isolates sick wallet");
        assert!(
            !state.wallets.contains_key(&sick_id),
            "{label}: Recovery must isolate the corrupt wallet"
        );
        assert!(
            state.wallets.contains_key(&healthy_id),
            "{label}: Recovery must keep the healthy sibling"
        );
        assert_eq!(
            recovery
                .last_load_degradation()
                .wallets_degraded
                .get(&sick_id)
                .copied(),
            Some("blob_decode"),
            "{label}"
        );
    }

    // A used row with both corruptions is tolerated at the used-script pass
    // under Recovery, then still isolated by platform-node key validation.
    let used_wallet = Wallet::from_seed(
        Seed::new([0xE5; 64]),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("used wallet");
    let (persister, _tmp, path) = fresh_persister();
    let used_id = used_wallet.wallet_id;
    let mut info = typed_platform_node_info(0xE5, 0, 0x72);
    info.state = AddressState::Used;
    persister
        .store(
            used_id,
            PlatformWalletChangeSet {
                wallet_metadata: Some(WalletMetadataEntry {
                    network: Network::Testnet,
                    wallet_group_id: [0; 32],
                    birth_height: 1,
                }),
                provider_key_account_registrations: vec![provider_platform_registration(
                    &used_wallet,
                )],
                account_address_pools: vec![provider_platform_pool_entry(vec![info])],
                ..Default::default()
            },
        )
        .expect("store used platform-node row");
    {
        let conn = persister.lock_conn_for_test();
        conn.execute(
            "UPDATE core_address_pool SET script = X'6A', key_type = NULL WHERE wallet_id = ?1",
            rusqlite::params![used_id.as_slice()],
        )
        .expect("corrupt used row script and key_type");
    }
    drop(persister);

    let recovery = SqlitePersister::open(
        SqlitePersisterConfig::new(&path).with_load_policy(LoadPolicy::Recovery),
    )
    .expect("open recovery");
    let state = recovery
        .load()
        .expect("Recovery isolates used corrupt wallet");
    assert!(!state.wallets.contains_key(&used_id));
    assert_eq!(
        recovery
            .last_load_degradation()
            .wallets_degraded
            .get(&used_id)
            .copied(),
        Some("blob_decode")
    );
}

#[test]
fn should_count_each_used_row_with_identical_undecodable_script() {
    let wallet = Wallet::from_seed(
        Seed::new([0xE6; 64]),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("seed wallet");
    let (persister, _tmp, path) = fresh_persister();
    let w = wallet.wallet_id;
    let healthy = typed_platform_node_info(0xE6, 0, 0x81);
    let mut damaged_one = typed_platform_node_info(0xE6, 1, 0x82);
    damaged_one.state = AddressState::Used;
    let mut damaged_two = typed_platform_node_info(0xE6, 2, 0x83);
    damaged_two.state = AddressState::Used;

    persister
        .store(
            w,
            PlatformWalletChangeSet {
                wallet_metadata: Some(WalletMetadataEntry {
                    network: Network::Testnet,
                    wallet_group_id: [0; 32],
                    birth_height: 1,
                }),
                provider_key_account_registrations: vec![provider_platform_registration(&wallet)],
                account_address_pools: vec![provider_platform_pool_entry(vec![
                    healthy.clone(),
                    damaged_one,
                    damaged_two,
                ])],
                ..Default::default()
            },
        )
        .expect("store platform-node rows");

    {
        let conn = persister.lock_conn_for_test();
        let updated = conn
            .execute(
                "UPDATE core_address_pool SET script = X'6A' \
                 WHERE wallet_id = ?1 AND address_index IN (1, 2)",
                rusqlite::params![w.as_slice()],
            )
            .expect("corrupt both used rows with identical unreadable script");
        assert_eq!(updated, 2);
    }
    drop(persister);

    let strict = SqlitePersister::open(SqlitePersisterConfig::new(&path)).expect("open strict");
    let err = wallet_storage_error(
        strict
            .load()
            .expect_err("Strict must fail on undecodable used scripts"),
    );
    assert_eq!(err.error_kind_str(), "address_decode");
    drop(strict);

    let recovery = SqlitePersister::open(
        SqlitePersisterConfig::new(&path).with_load_policy(LoadPolicy::Recovery),
    )
    .expect("open recovery");
    let restored = loaded_provider_platform_infos(&recovery, &w);
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].index, 0);
    assert_eq!(restored[0].public_key, healthy.public_key);
    assert_eq!(
        recovery
            .last_load_degradation()
            .by_site
            .get(&LoadSite::UndecodableAddressScript),
        Some(&2),
        "each used row with an unreadable script must be counted"
    );
}

#[test]
fn should_preserve_key_validation_order_and_errors_per_account_type() {
    // 1. Platform-node row tagged ECDSA with 32 bytes: width check runs before curve check.
    {
        let wallet = Wallet::from_seed(
            Seed::new([0xE7; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("seed wallet");
        let (persister, _tmp, _path) = fresh_persister();
        let w = wallet.wallet_id;
        let info = typed_platform_node_info(0xE7, 0, 0x91);
        persister
            .store(
                w,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    provider_key_account_registrations: vec![provider_platform_registration(
                        &wallet,
                    )],
                    account_address_pools: vec![provider_platform_pool_entry(vec![info])],
                    ..Default::default()
                },
            )
            .expect("store platform-node row");
        {
            let conn = persister.lock_conn_for_test();
            conn.execute(
                "UPDATE core_address_pool SET key_type = 0, public_key = zeroblob(32) \
                 WHERE wallet_id = ?1",
                rusqlite::params![w.as_slice()],
            )
            .expect("set ECDSA tag with 32-byte key");
        }
        let err = wallet_storage_error(persister.load().expect_err("must reject"));
        assert_eq!(err.error_kind_str(), "blob_decode");
        assert!(
            matches!(
                *err,
                WalletStorageError::BlobDecode {
                    reason: "core_address_pool.public_key has the wrong length for key_type"
                }
            ),
            "width must be checked before curve on platform-node rows, got {err:?}"
        );
    }

    // 2. Platform-node row tagged ECDSA with an oversized key (above the crate
    //    cap and above the SQLite connection limit): BlobTooLarge is preserved.
    for (case_idx, oversized_len) in [SIZE_LIMIT_BYTES + 1, SIZE_LIMIT_BYTES * 2 + 1]
        .into_iter()
        .enumerate()
    {
        let seed = 0xE8 + case_idx as u8;
        let wallet = Wallet::from_seed(
            Seed::new([seed; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("seed wallet");
        let w = wallet.wallet_id;
        let info = typed_platform_node_info(seed, 0, 0x92 + case_idx as u8);
        for policy in [LoadPolicy::Strict, LoadPolicy::Recovery] {
            let (_tmp, path) = {
                let (persister, tmp, path) = fresh_persister();
                persister
                    .store(
                        w,
                        PlatformWalletChangeSet {
                            wallet_metadata: Some(WalletMetadataEntry {
                                network: Network::Testnet,
                                wallet_group_id: [0; 32],
                                birth_height: 1,
                            }),
                            provider_key_account_registrations: vec![
                                provider_platform_registration(&wallet),
                            ],
                            account_address_pools: vec![provider_platform_pool_entry(vec![
                                info.clone()
                            ])],
                            ..Default::default()
                        },
                    )
                    .expect("store platform-node row");
                (tmp, path)
            };
            let persister =
                SqlitePersister::open(SqlitePersisterConfig::new(&path).with_load_policy(policy))
                    .expect("open persister");
            {
                let conn = persister.lock_conn_for_test();
                let prev_limit = conn
                    .limit(Limit::SQLITE_LIMIT_LENGTH)
                    .expect("read SQLITE_LIMIT_LENGTH");
                if oversized_len as i32 > prev_limit {
                    conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, oversized_len as i32 + 1024)
                        .expect("temporarily raise SQLITE_LIMIT_LENGTH for fixture");
                }
                conn.execute(
                    "UPDATE core_address_pool SET key_type = 0, public_key = zeroblob(?1) \
                     WHERE wallet_id = ?2",
                    rusqlite::params![oversized_len as i64, w.as_slice()],
                )
                .expect("set ECDSA tag with oversized key");
                if oversized_len as i32 > prev_limit {
                    conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, prev_limit)
                        .expect("restore SQLITE_LIMIT_LENGTH");
                }
            }
            match policy {
                LoadPolicy::Strict => {
                    let err = wallet_storage_error(persister.load().expect_err("must reject"));
                    assert_eq!(
                        err.error_kind_str(),
                        "blob_too_large",
                        "len={oversized_len}"
                    );
                    assert!(
                        matches!(
                            *err,
                            WalletStorageError::BlobTooLarge {
                                len_bytes,
                                limit_bytes,
                            } if len_bytes == oversized_len && limit_bytes == SIZE_LIMIT_BYTES
                        ),
                        "len={oversized_len}: oversized key must remain BlobTooLarge, got {err:?}"
                    );
                }
                LoadPolicy::Recovery => {
                    let state = persister.load().expect("Recovery isolates wallet");
                    assert!(!state.wallets.contains_key(&w), "len={oversized_len}");
                    assert_eq!(
                        persister
                            .last_load_degradation()
                            .wallets_degraded
                            .get(&w)
                            .copied(),
                        Some("blob_too_large"),
                        "len={oversized_len}: Recovery must record blob_too_large"
                    );
                }
            }
        }
    }

    // 3. Platform-node row with out-of-range key_type tag reports outside 0..=2.
    {
        let wallet = Wallet::from_seed(
            Seed::new([0xE9; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("seed wallet");
        let (persister, _tmp, _path) = fresh_persister();
        let w = wallet.wallet_id;
        let info = typed_platform_node_info(0xE9, 0, 0x93);
        persister
            .store(
                w,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    provider_key_account_registrations: vec![provider_platform_registration(
                        &wallet,
                    )],
                    account_address_pools: vec![provider_platform_pool_entry(vec![info])],
                    ..Default::default()
                },
            )
            .expect("store platform-node row");
        {
            let conn = persister.lock_conn_for_test();
            conn.execute_batch("PRAGMA ignore_check_constraints = ON;")
                .expect("disable check constraints for corruption fixture");
            conn.execute(
                "UPDATE core_address_pool SET key_type = 99 WHERE wallet_id = ?1",
                rusqlite::params![w.as_slice()],
            )
            .expect("set out-of-range key_type");
            conn.execute_batch("PRAGMA ignore_check_constraints = OFF;")
                .expect("re-enable check constraints");
        }
        let err = wallet_storage_error(persister.load().expect_err("must reject"));
        assert_eq!(err.error_kind_str(), "blob_decode");
        assert!(
            matches!(
                *err,
                WalletStorageError::BlobDecode {
                    reason: "core_address_pool.key_type is outside 0..=2"
                }
            ),
            "platform-node out-of-range tag must report outside 0..=2, got {err:?}"
        );
    }

    // 4. Non-platform account with out-of-range key_type reports account/type mismatch.
    {
        let wallet = Wallet::from_seed(
            Seed::new([0xEA; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("seed wallet");
        let (persister, _tmp, _path) = fresh_persister();
        let w = wallet.wallet_id;
        let account_type = AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        };
        let account_xpub = wallet
            .accounts
            .account_of_type(account_type)
            .expect("standard BIP44 account")
            .account_xpub;
        let mut info = external_infos(0xEA)
            .into_iter()
            .next()
            .expect("derived address");
        info.public_key = Some(PublicKeyType::ECDSA(vec![0x44; 33]));
        persister
            .store(
                w,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    account_registrations: vec![AccountRegistrationEntry {
                        account_type,
                        account_xpub,
                    }],
                    account_address_pools: vec![pool_entry(
                        account_type,
                        AddressPoolType::External,
                        vec![info],
                    )],
                    ..Default::default()
                },
            )
            .expect("store standard pool row");
        {
            let conn = persister.lock_conn_for_test();
            conn.execute_batch("PRAGMA ignore_check_constraints = ON;")
                .expect("disable check constraints for corruption fixture");
            conn.execute(
                "UPDATE core_address_pool SET key_type = 99 WHERE wallet_id = ?1",
                rusqlite::params![w.as_slice()],
            )
            .expect("set out-of-range key_type on standard account");
            conn.execute_batch("PRAGMA ignore_check_constraints = OFF;")
                .expect("re-enable check constraints");
        }
        let err = wallet_storage_error(persister.load().expect_err("must reject"));
        assert_eq!(err.error_kind_str(), "blob_decode");
        assert!(
            matches!(
                *err,
                WalletStorageError::BlobDecode {
                    reason: "core pool key type does not match its account"
                }
            ),
            "non-platform out-of-range tag must report account/type mismatch, got {err:?}"
        );
    }
}

#[test]
fn should_report_invalid_column_type_for_text_platform_node_key() {
    let wallet = Wallet::from_seed(
        Seed::new([0xEB; 64]),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("seed wallet");
    let (persister, _tmp, _path) = fresh_persister();
    let w = wallet.wallet_id;
    let info = typed_platform_node_info(0xEB, 0, 0x94);
    persister
        .store(
            w,
            PlatformWalletChangeSet {
                wallet_metadata: Some(WalletMetadataEntry {
                    network: Network::Testnet,
                    wallet_group_id: [0; 32],
                    birth_height: 1,
                }),
                provider_key_account_registrations: vec![provider_platform_registration(&wallet)],
                account_address_pools: vec![provider_platform_pool_entry(vec![info])],
                ..Default::default()
            },
        )
        .expect("store platform-node row");
    {
        let conn = persister.lock_conn_for_test();
        conn.execute(
            "UPDATE core_address_pool SET key_type = 0, public_key = ?1 \
             WHERE wallet_id = ?2",
            rusqlite::params!["a".repeat(33), w.as_slice()],
        )
        .expect("set ECDSA tag with 33-char TEXT key");
    }
    let err = wallet_storage_error(persister.load().expect_err("must reject"));
    assert!(
        matches!(
            &*err,
            WalletStorageError::Sqlite(rusqlite::Error::InvalidColumnType(
                _,
                column,
                rusqlite::types::Type::Text,
            )) if column == "public_key"
        ),
        "33-char TEXT key must fail with Sqlite(InvalidColumnType) naming `public_key`, got {err:?}"
    );
}

#[test]
fn should_not_skip_unreadable_platform_node_script_when_used_is_two() {
    let wallet = Wallet::from_seed(
        Seed::new([0xEC; 64]),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("seed wallet");
    let w = wallet.wallet_id;
    let healthy = typed_platform_node_info(0xEC, 0, 0x95);
    let damaged = typed_platform_node_info(0xEC, 1, 0x96);

    for (case, update_sql) in [
        (
            "typed used=2",
            "UPDATE core_address_pool SET used = 2, script = X'6A' \
             WHERE wallet_id = ?1 AND address_index = 1",
        ),
        (
            "keyless used=2",
            "UPDATE core_address_pool \
             SET used = 2, script = X'6A', public_key = NULL, key_type = NULL \
             WHERE wallet_id = ?1 AND address_index = 1",
        ),
        (
            "keyless used=1",
            "UPDATE core_address_pool \
             SET used = 1, script = X'6A', public_key = NULL, key_type = NULL \
             WHERE wallet_id = ?1 AND address_index = 1",
        ),
    ] {
        for policy in [LoadPolicy::Strict, LoadPolicy::Recovery] {
            let (_tmp, path) = {
                let (persister, tmp, path) = fresh_persister();
                persister
                    .store(
                        w,
                        PlatformWalletChangeSet {
                            wallet_metadata: Some(WalletMetadataEntry {
                                network: Network::Testnet,
                                wallet_group_id: [0; 32],
                                birth_height: 1,
                            }),
                            provider_key_account_registrations: vec![
                                provider_platform_registration(&wallet),
                            ],
                            account_address_pools: vec![provider_platform_pool_entry(vec![
                                healthy.clone(),
                                damaged.clone(),
                            ])],
                            ..Default::default()
                        },
                    )
                    .expect("store platform-node rows");
                (tmp, path)
            };

            let persister =
                SqlitePersister::open(SqlitePersisterConfig::new(&path).with_load_policy(policy))
                    .expect("open persister");
            {
                let conn = persister.lock_conn_for_test();
                conn.execute_batch("PRAGMA ignore_check_constraints = ON;")
                    .expect("disable check constraints for corruption fixture");
                let updated = conn
                    .execute(update_sql, rusqlite::params![w.as_slice()])
                    .expect("corrupt row with unreadable script");
                assert_eq!(updated, 1, "{case}");
                conn.execute_batch("PRAGMA ignore_check_constraints = OFF;")
                    .expect("re-enable check constraints");
            }

            match policy {
                LoadPolicy::Strict => {
                    let err = wallet_storage_error(
                        persister
                            .load()
                            .expect_err("Strict must reject unreadable platform-node script"),
                    );
                    assert_eq!(err.error_kind_str(), "address_decode", "{case}");
                    assert!(
                        matches!(*err, WalletStorageError::AddressDecode { .. }),
                        "{case}: expected AddressDecode, got {err:?}"
                    );
                }
                LoadPolicy::Recovery => {
                    let restored = loaded_provider_platform_infos(&persister, &w);
                    assert_eq!(restored.len(), 1, "{case}: healthy row must survive");
                    assert_eq!(restored[0].index, 0, "{case}");
                    assert_eq!(restored[0].public_key, healthy.public_key, "{case}");
                    assert_eq!(
                        persister
                            .last_load_degradation()
                            .by_site
                            .get(&LoadSite::UndecodableAddressScript),
                        Some(&1),
                        "{case}: Recovery must count the unreadable script exactly once"
                    );
                }
            }
        }
    }

    // A standard BIP44 row with used = 2, an unreadable script, and no
    // reservation keeps the base `bool` skip: Strict loads cleanly and
    // Recovery records no extra degradation incident.
    let std_wallet = Wallet::from_seed(
        Seed::new([0xEF; 64]),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("standard seed wallet");
    let std_w = std_wallet.wallet_id;
    let std_account = AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP44Account,
    };
    let std_xpub = std_wallet
        .accounts
        .account_of_type(std_account)
        .expect("standard BIP44 account")
        .account_xpub;
    let std_infos = external_infos(0xEF);
    let std_row0 = std_infos[0].clone();
    let std_row1 = std_infos[1].clone();

    for policy in [LoadPolicy::Strict, LoadPolicy::Recovery] {
        let (_tmp, path) = {
            let (persister, tmp, path) = fresh_persister();
            persister
                .store(
                    std_w,
                    PlatformWalletChangeSet {
                        wallet_metadata: Some(WalletMetadataEntry {
                            network: Network::Testnet,
                            wallet_group_id: [0; 32],
                            birth_height: 1,
                        }),
                        account_registrations: vec![AccountRegistrationEntry {
                            account_type: std_account,
                            account_xpub: std_xpub,
                        }],
                        account_address_pools: vec![pool_entry(
                            std_account,
                            AddressPoolType::External,
                            vec![std_row0.clone(), std_row1.clone()],
                        )],
                        ..Default::default()
                    },
                )
                .expect("store standard rows");
            (tmp, path)
        };

        let persister =
            SqlitePersister::open(SqlitePersisterConfig::new(&path).with_load_policy(policy))
                .expect("open persister");
        {
            let conn = persister.lock_conn_for_test();
            conn.execute_batch("PRAGMA ignore_check_constraints = ON;")
                .expect("disable check constraints for corruption fixture");
            let updated = conn
                .execute(
                    "UPDATE core_address_pool SET used = 2, script = X'6A', reserved_at = NULL \
                     WHERE wallet_id = ?1 AND address_index = 1",
                    rusqlite::params![std_w.as_slice()],
                )
                .expect("corrupt standard row with used = 2 and unreadable script");
            assert_eq!(updated, 1);
            conn.execute_batch("PRAGMA ignore_check_constraints = OFF;")
                .expect("re-enable check constraints");
        }

        let state = persister.load().unwrap_or_else(|e| {
            panic!("{policy:?}: standard used=2 row must skip like base: {e:?}")
        });
        assert!(
            state.wallets.contains_key(&std_w),
            "{policy:?}: standard wallet must load"
        );
        assert_eq!(
            persister
                .last_load_degradation()
                .by_site
                .get(&LoadSite::UndecodableAddressScript),
            None,
            "{policy:?}: standard used=2 row must not add an UndecodableAddressScript incident"
        );
    }
}

#[test]
fn should_isolate_standard_wallet_with_oversized_key_and_unreadable_script_under_recovery() {
    let sick_wallet = Wallet::from_seed(
        Seed::new([0xF0; 64]),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("sick wallet");
    let healthy_wallet = Wallet::from_seed(
        Seed::new([0xF1; 64]),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("healthy wallet");
    let sick_id = sick_wallet.wallet_id;
    let healthy_id = healthy_wallet.wallet_id;
    let std_account = AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP44Account,
    };
    let sick_xpub = sick_wallet
        .accounts
        .account_of_type(std_account)
        .expect("sick standard account")
        .account_xpub;
    let healthy_xpub = healthy_wallet
        .accounts
        .account_of_type(std_account)
        .expect("healthy standard account")
        .account_xpub;
    let mut info = external_infos(0xF0)
        .into_iter()
        .next()
        .expect("derived standard address");
    info.public_key = Some(PublicKeyType::ECDSA(vec![0x44; 33]));

    let (_tmp, path) = {
        let (persister, tmp, path) = fresh_persister();
        persister
            .store(
                sick_id,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    account_registrations: vec![AccountRegistrationEntry {
                        account_type: std_account,
                        account_xpub: sick_xpub,
                    }],
                    account_address_pools: vec![pool_entry(
                        std_account,
                        AddressPoolType::External,
                        vec![info],
                    )],
                    ..Default::default()
                },
            )
            .expect("store sick standard wallet");
        persister
            .store(
                healthy_id,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    account_registrations: vec![AccountRegistrationEntry {
                        account_type: std_account,
                        account_xpub: healthy_xpub,
                    }],
                    ..Default::default()
                },
            )
            .expect("store healthy sibling wallet");
        let oversized_len = SIZE_LIMIT_BYTES * 2 + 1;
        {
            let conn = persister.lock_conn_for_test();
            let prev_limit = conn
                .limit(Limit::SQLITE_LIMIT_LENGTH)
                .expect("read SQLITE_LIMIT_LENGTH");
            conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, oversized_len as i32 + 1024)
                .expect("raise SQLITE_LIMIT_LENGTH for fixture");
            let updated = conn
                .execute(
                    "UPDATE core_address_pool \
                     SET script = X'6A', public_key = zeroblob(?1), key_type = 0 \
                     WHERE wallet_id = ?2 AND address_index = 0",
                    rusqlite::params![oversized_len as i64, sick_id.as_slice()],
                )
                .expect("corrupt standard row with oversized key and unreadable script");
            assert_eq!(updated, 1);
            conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, prev_limit)
                .expect("restore SQLITE_LIMIT_LENGTH");
        }
        (tmp, path)
    };

    let strict = SqlitePersister::open(SqlitePersisterConfig::new(&path)).expect("open strict");
    let err = wallet_storage_error(strict.load().expect_err("Strict must reject SQLITE_TOOBIG"));
    assert_eq!(err.error_kind_str(), "sqlite_other");
    assert!(
        matches!(
            &*err,
            WalletStorageError::Sqlite(rusqlite::Error::SqliteFailure(failure, _))
                if failure.code == rusqlite::ErrorCode::TooBig
        ),
        "expected SQLITE_TOOBIG, got {err:?}"
    );
    drop(strict);

    let recovery = SqlitePersister::open(
        SqlitePersisterConfig::new(&path).with_load_policy(LoadPolicy::Recovery),
    )
    .expect("open recovery");
    let state = recovery
        .load()
        .expect("Recovery must isolate standard wallet with SQLITE_TOOBIG");
    assert!(
        !state.wallets.contains_key(&sick_id),
        "standard row exceeding SQLite connection limit must isolate under Recovery"
    );
    assert!(state.wallets.contains_key(&healthy_id));
    assert_eq!(
        recovery
            .last_load_degradation()
            .wallets_degraded
            .get(&sick_id)
            .copied(),
        Some("sqlite_other")
    );
}

#[test]
fn should_preserve_platform_node_validation_priority_across_rows() {
    // 1. Index 0 has a correctly sized ECDSA key (wrong curve) and index 1 has
    //    a short EdDSA key: every typed row's structure/width is checked before
    //    any curve check, so the width error at index 1 must win.
    {
        let sick_wallet = Wallet::from_seed(
            Seed::new([0xF2; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("sick wallet");
        let healthy_wallet = Wallet::from_seed(
            Seed::new([0xF3; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("healthy wallet");
        let sick_id = sick_wallet.wallet_id;
        let healthy_id = healthy_wallet.wallet_id;
        let row0 = typed_platform_node_info(0xF2, 0, 0xA1);
        let row1 = typed_platform_node_info(0xF2, 1, 0xA2);
        let (persister, _tmp, path) = fresh_persister();
        persister
            .store(
                sick_id,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    provider_key_account_registrations: vec![provider_platform_registration(
                        &sick_wallet,
                    )],
                    account_address_pools: vec![provider_platform_pool_entry(vec![row0, row1])],
                    ..Default::default()
                },
            )
            .expect("store sick wallet");
        persister
            .store(
                healthy_id,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    provider_key_account_registrations: vec![provider_platform_registration(
                        &healthy_wallet,
                    )],
                    ..Default::default()
                },
            )
            .expect("store healthy sibling");
        {
            let conn = persister.lock_conn_for_test();
            assert_eq!(
                conn.execute(
                    "UPDATE core_address_pool SET key_type = 0, public_key = zeroblob(33) \
                     WHERE wallet_id = ?1 AND address_index = 0",
                    rusqlite::params![sick_id.as_slice()],
                )
                .expect("corrupt row 0 to correctly sized ECDSA"),
                1
            );
            assert_eq!(
                conn.execute(
                    "UPDATE core_address_pool SET key_type = 1, public_key = zeroblob(31) \
                     WHERE wallet_id = ?1 AND address_index = 1",
                    rusqlite::params![sick_id.as_slice()],
                )
                .expect("corrupt row 1 to short EdDSA"),
                1
            );
        }
        drop(persister);

        let strict = SqlitePersister::open(SqlitePersisterConfig::new(&path)).expect("open strict");
        let err = wallet_storage_error(strict.load().expect_err("Strict must reject"));
        assert!(
            matches!(
                *err,
                WalletStorageError::BlobDecode {
                    reason: "core_address_pool.public_key has the wrong length for key_type"
                }
            ),
            "width error at index 1 must beat wrong-curve error at index 0, got {err:?}"
        );
        drop(strict);

        let recovery = SqlitePersister::open(
            SqlitePersisterConfig::new(&path).with_load_policy(LoadPolicy::Recovery),
        )
        .expect("open recovery");
        let state = recovery.load().expect("Recovery isolates sick wallet");
        assert!(!state.wallets.contains_key(&sick_id));
        assert!(state.wallets.contains_key(&healthy_id));
        assert_eq!(
            recovery
                .last_load_degradation()
                .wallets_degraded
                .get(&sick_id)
                .copied(),
            Some("blob_decode")
        );
    }

    // 2. Index 0 is an unreadable keyless row and index 1 has a correctly sized
    //    ECDSA key: deferring the keyless script error must not disable the
    //    curve check on later typed rows, so the wrong-curve error must win.
    {
        let sick_wallet = Wallet::from_seed(
            Seed::new([0xF4; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("sick wallet");
        let healthy_wallet = Wallet::from_seed(
            Seed::new([0xF5; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("healthy wallet");
        let sick_id = sick_wallet.wallet_id;
        let healthy_id = healthy_wallet.wallet_id;
        let row0 = typed_platform_node_info(0xF4, 0, 0xA3);
        let row1 = typed_platform_node_info(0xF4, 1, 0xA4);
        let (persister, _tmp, path) = fresh_persister();
        persister
            .store(
                sick_id,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    provider_key_account_registrations: vec![provider_platform_registration(
                        &sick_wallet,
                    )],
                    account_address_pools: vec![provider_platform_pool_entry(vec![row0, row1])],
                    ..Default::default()
                },
            )
            .expect("store sick wallet");
        persister
            .store(
                healthy_id,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    provider_key_account_registrations: vec![provider_platform_registration(
                        &healthy_wallet,
                    )],
                    ..Default::default()
                },
            )
            .expect("store healthy sibling");
        {
            let conn = persister.lock_conn_for_test();
            assert_eq!(
                conn.execute(
                    "UPDATE core_address_pool \
                     SET script = X'6A', public_key = NULL, key_type = NULL \
                     WHERE wallet_id = ?1 AND address_index = 0",
                    rusqlite::params![sick_id.as_slice()],
                )
                .expect("corrupt row 0 to unreadable keyless row"),
                1
            );
            assert_eq!(
                conn.execute(
                    "UPDATE core_address_pool SET key_type = 0, public_key = zeroblob(33) \
                     WHERE wallet_id = ?1 AND address_index = 1",
                    rusqlite::params![sick_id.as_slice()],
                )
                .expect("corrupt row 1 to correctly sized ECDSA"),
                1
            );
        }
        drop(persister);

        let strict = SqlitePersister::open(SqlitePersisterConfig::new(&path)).expect("open strict");
        let err = wallet_storage_error(strict.load().expect_err("Strict must reject"));
        assert!(
            matches!(
                *err,
                WalletStorageError::BlobDecode {
                    reason: "provider platform pool row does not carry an EdDSA public key"
                }
            ),
            "wrong-curve error at index 1 must beat earlier keyless unreadable script, got {err:?}"
        );
        drop(strict);

        let recovery = SqlitePersister::open(
            SqlitePersisterConfig::new(&path).with_load_policy(LoadPolicy::Recovery),
        )
        .expect("open recovery");
        let state = recovery.load().expect("Recovery isolates sick wallet");
        assert!(!state.wallets.contains_key(&sick_id));
        assert!(state.wallets.contains_key(&healthy_id));
        assert_eq!(
            recovery
                .last_load_degradation()
                .wallets_degraded
                .get(&sick_id)
                .copied(),
            Some("blob_decode")
        );
    }

    // 3. Index 0 has an oversized typed key and another row has an out-of-range
    //    `address_index > u32::MAX`: routing hardened platform-node pools before
    //    the ordinary max-index `u32` cast keeps Phase 1a `BlobTooLarge` ahead
    //    of `IntegerRange`.
    {
        let sick_wallet = Wallet::from_seed(
            Seed::new([0xFA; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("sick wallet");
        let healthy_wallet = Wallet::from_seed(
            Seed::new([0xFB; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("healthy wallet");
        let sick_id = sick_wallet.wallet_id;
        let healthy_id = healthy_wallet.wallet_id;
        let row0 = typed_platform_node_info(0xFA, 0, 0xA5);
        let row1 = typed_platform_node_info(0xFA, 1, 0xA6);
        let oversized_len = SIZE_LIMIT_BYTES + 1;
        let out_of_range_index = i64::from(u32::MAX) + 1;
        let (persister, _tmp, path) = fresh_persister();
        persister
            .store(
                sick_id,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    provider_key_account_registrations: vec![provider_platform_registration(
                        &sick_wallet,
                    )],
                    account_address_pools: vec![provider_platform_pool_entry(vec![row0, row1])],
                    ..Default::default()
                },
            )
            .expect("store sick wallet");
        persister
            .store(
                healthy_id,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    provider_key_account_registrations: vec![provider_platform_registration(
                        &healthy_wallet,
                    )],
                    ..Default::default()
                },
            )
            .expect("store healthy sibling");
        {
            let conn = persister.lock_conn_for_test();
            assert_eq!(
                conn.execute(
                    "UPDATE core_address_pool SET public_key = zeroblob(?1) \
                     WHERE wallet_id = ?2 AND address_index = 0",
                    rusqlite::params![oversized_len as i64, sick_id.as_slice()],
                )
                .expect("corrupt row 0 with oversized public_key"),
                1
            );
            assert_eq!(
                conn.execute(
                    "UPDATE core_address_pool SET address_index = ?1 \
                     WHERE wallet_id = ?2 AND address_index = 1",
                    rusqlite::params![out_of_range_index, sick_id.as_slice()],
                )
                .expect("corrupt row 1 with out-of-range address_index"),
                1
            );
        }
        drop(persister);

        let strict = SqlitePersister::open(SqlitePersisterConfig::new(&path)).expect("open strict");
        let err = wallet_storage_error(strict.load().expect_err("Strict must reject"));
        assert_eq!(err.error_kind_str(), "blob_too_large");
        assert!(
            matches!(
                *err,
                WalletStorageError::BlobTooLarge {
                    len_bytes,
                    limit_bytes,
                } if len_bytes == oversized_len && limit_bytes == SIZE_LIMIT_BYTES
            ),
            "typed oversized key at index 0 must beat out-of-range address_index, got {err:?}"
        );
        drop(strict);

        let recovery = SqlitePersister::open(
            SqlitePersisterConfig::new(&path).with_load_policy(LoadPolicy::Recovery),
        )
        .expect("open recovery");
        let state = recovery.load().expect("Recovery isolates sick wallet");
        assert!(!state.wallets.contains_key(&sick_id));
        assert!(state.wallets.contains_key(&healthy_id));
        assert_eq!(
            recovery
                .last_load_degradation()
                .wallets_degraded
                .get(&sick_id)
                .copied(),
            Some("blob_too_large")
        );
    }

    // 4. Index 0 has a wrong-curve typed key and a keyless row sits above
    //    `u32::MAX`: typed validation must still run before the keyless row's
    //    index cast, so the wrong-curve error beats `IntegerRange`.
    {
        let sick_wallet = Wallet::from_seed(
            Seed::new([0xFC; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("sick wallet");
        let healthy_wallet = Wallet::from_seed(
            Seed::new([0xFD; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("healthy wallet");
        let sick_id = sick_wallet.wallet_id;
        let healthy_id = healthy_wallet.wallet_id;
        let row0 = typed_platform_node_info(0xFC, 0, 0xA7);
        let row1 = typed_platform_node_info(0xFC, 1, 0xA8);
        let out_of_range_index = i64::from(u32::MAX) + 1;
        let (persister, _tmp, path) = fresh_persister();
        persister
            .store(
                sick_id,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    provider_key_account_registrations: vec![provider_platform_registration(
                        &sick_wallet,
                    )],
                    account_address_pools: vec![provider_platform_pool_entry(vec![row0, row1])],
                    ..Default::default()
                },
            )
            .expect("store sick wallet");
        persister
            .store(
                healthy_id,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    provider_key_account_registrations: vec![provider_platform_registration(
                        &healthy_wallet,
                    )],
                    ..Default::default()
                },
            )
            .expect("store healthy sibling");
        {
            let conn = persister.lock_conn_for_test();
            assert_eq!(
                conn.execute(
                    "UPDATE core_address_pool SET key_type = 0, public_key = zeroblob(33) \
                     WHERE wallet_id = ?1 AND address_index = 0",
                    rusqlite::params![sick_id.as_slice()],
                )
                .expect("corrupt row 0 to correctly sized ECDSA"),
                1
            );
            assert_eq!(
                conn.execute(
                    "UPDATE core_address_pool \
                     SET address_index = ?1, public_key = NULL, key_type = NULL \
                     WHERE wallet_id = ?2 AND address_index = 1",
                    rusqlite::params![out_of_range_index, sick_id.as_slice()],
                )
                .expect("corrupt row 1 to keyless row above u32::MAX"),
                1
            );
        }
        drop(persister);

        let strict = SqlitePersister::open(SqlitePersisterConfig::new(&path)).expect("open strict");
        let err = wallet_storage_error(strict.load().expect_err("Strict must reject"));
        assert_eq!(err.error_kind_str(), "blob_decode");
        assert!(
            matches!(
                *err,
                WalletStorageError::BlobDecode {
                    reason: "provider platform pool row does not carry an EdDSA public key"
                }
            ),
            "typed wrong-curve error at index 0 must beat keyless out-of-range index, got {err:?}"
        );
        drop(strict);

        let recovery = SqlitePersister::open(
            SqlitePersisterConfig::new(&path).with_load_policy(LoadPolicy::Recovery),
        )
        .expect("open recovery");
        let state = recovery.load().expect("Recovery isolates sick wallet");
        assert!(!state.wallets.contains_key(&sick_id));
        assert!(state.wallets.contains_key(&healthy_id));
        assert_eq!(
            recovery
                .last_load_degradation()
                .wallets_degraded
                .get(&sick_id)
                .copied(),
            Some("blob_decode")
        );
    }
}

#[test]
fn should_validate_later_platform_node_key_before_earlier_undecodable_script() {
    let cases: [(&str, &str, &str, Option<u32>); 2] = [
        (
            "wrong_length_eddsa",
            "UPDATE core_address_pool SET public_key = zeroblob(31) \
             WHERE wallet_id = ?1 AND address_index = 1",
            "core_address_pool.public_key has the wrong length for key_type",
            None,
        ),
        (
            "wrong_curve_ecdsa",
            "UPDATE core_address_pool SET key_type = 0, public_key = zeroblob(33) \
             WHERE wallet_id = ?1 AND address_index = 1",
            "provider platform pool row does not carry an EdDSA public key",
            Some(1),
        ),
    ];

    for (label, row1_sql, expected_reason, expected_script_incidents) in cases {
        let sick_wallet = Wallet::from_seed(
            Seed::new([0xED; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("sick wallet");
        let healthy_wallet = Wallet::from_seed(
            Seed::new([0xEE; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("healthy wallet");
        let (persister, _tmp, path) = fresh_persister();
        let sick_id = sick_wallet.wallet_id;
        let healthy_id = healthy_wallet.wallet_id;
        let row0 = typed_platform_node_info(0xED, 0, 0x97);
        let row1 = typed_platform_node_info(0xED, 1, 0x98);
        persister
            .store(
                sick_id,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    provider_key_account_registrations: vec![provider_platform_registration(
                        &sick_wallet,
                    )],
                    account_address_pools: vec![provider_platform_pool_entry(vec![row0, row1])],
                    ..Default::default()
                },
            )
            .expect("store sick wallet");
        persister
            .store(
                healthy_id,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    provider_key_account_registrations: vec![provider_platform_registration(
                        &healthy_wallet,
                    )],
                    ..Default::default()
                },
            )
            .expect("store healthy sibling wallet");

        {
            let conn = persister.lock_conn_for_test();
            let updated_script = conn
                .execute(
                    "UPDATE core_address_pool SET script = X'6A' \
                     WHERE wallet_id = ?1 AND address_index = 0",
                    rusqlite::params![sick_id.as_slice()],
                )
                .expect("corrupt row 0 script");
            assert_eq!(updated_script, 1, "{label}");
            let updated_key = conn
                .execute(row1_sql, rusqlite::params![sick_id.as_slice()])
                .expect("corrupt row 1 key");
            assert_eq!(updated_key, 1, "{label}");
        }
        drop(persister);

        let strict = SqlitePersister::open(SqlitePersisterConfig::new(&path)).expect("open strict");
        let err = wallet_storage_error(strict.load().expect_err("Strict must fail"));
        assert_eq!(err.error_kind_str(), "blob_decode", "{label}");
        assert!(
            matches!(*err, WalletStorageError::BlobDecode { reason } if reason == expected_reason),
            "{label}: later key corruption must beat earlier unreadable script under Strict, got {err:?}"
        );
        drop(strict);

        let recovery = SqlitePersister::open(
            SqlitePersisterConfig::new(&path).with_load_policy(LoadPolicy::Recovery),
        )
        .expect("open recovery");
        let state = recovery.load().expect("Recovery isolates sick wallet");
        assert!(!state.wallets.contains_key(&sick_id), "{label}");
        assert!(state.wallets.contains_key(&healthy_id), "{label}");
        let deg = recovery.last_load_degradation();
        assert_eq!(
            deg.wallets_degraded.get(&sick_id).copied(),
            Some("blob_decode"),
            "{label}"
        );
        assert_eq!(
            deg.by_site
                .get(&LoadSite::UndecodableAddressScript)
                .copied(),
            expected_script_incidents,
            "{label}: unexpected Recovery script incident count"
        );
    }
}

#[test]
fn should_recover_large_unreadable_keyless_platform_node_scripts_and_preserve_order() {
    let large_bad_script = vec![0x6au8; 256 * 1024];

    // 1. Recovery restores healthy keyless + typed rows and counts each large
    //    unreadable keyless script without disrupting a healthy sibling wallet.
    {
        let damaged_wallet = Wallet::from_seed(
            Seed::new([0xF6; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("damaged wallet");
        let healthy_wallet = Wallet::from_seed(
            Seed::new([0xF7; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("healthy wallet");
        let damaged_id = damaged_wallet.wallet_id;
        let healthy_id = healthy_wallet.wallet_id;
        let rows: Vec<_> = (0u32..6)
            .map(|idx| typed_platform_node_info(0xF6, idx, 0xB0 + idx as u8))
            .collect();
        let healthy_keyless_addr = rows[4].address.clone();
        let healthy_typed_key = rows[5].public_key.clone();
        let (persister, _tmp, path) = fresh_persister();
        persister
            .store(
                damaged_id,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    provider_key_account_registrations: vec![provider_platform_registration(
                        &damaged_wallet,
                    )],
                    account_address_pools: vec![provider_platform_pool_entry(rows)],
                    ..Default::default()
                },
            )
            .expect("store damaged wallet");
        persister
            .store(
                healthy_id,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    provider_key_account_registrations: vec![provider_platform_registration(
                        &healthy_wallet,
                    )],
                    ..Default::default()
                },
            )
            .expect("store healthy sibling wallet");
        {
            let conn = persister.lock_conn_for_test();
            assert_eq!(
                conn.execute(
                    "UPDATE core_address_pool \
                     SET script = ?1, public_key = NULL, key_type = NULL \
                     WHERE wallet_id = ?2 AND address_index IN (0, 1, 2, 3)",
                    rusqlite::params![&large_bad_script[..], damaged_id.as_slice()],
                )
                .expect("corrupt four keyless rows with large unreadable scripts"),
                4
            );
            assert_eq!(
                conn.execute(
                    "UPDATE core_address_pool SET public_key = NULL, key_type = NULL \
                     WHERE wallet_id = ?1 AND address_index = 4",
                    rusqlite::params![damaged_id.as_slice()],
                )
                .expect("make row 4 a valid keyless row"),
                1
            );
        }
        drop(persister);

        let recovery = SqlitePersister::open(
            SqlitePersisterConfig::new(&path).with_load_policy(LoadPolicy::Recovery),
        )
        .expect("open recovery");
        let state = recovery.load().expect("Recovery must succeed");
        assert!(state.wallets.contains_key(&healthy_id));
        let restored = loaded_provider_platform_infos(&recovery, &damaged_id);
        assert_eq!(restored.len(), 2, "both healthy rows must survive");
        assert_eq!(restored[0].index, 4);
        assert_eq!(restored[0].address, healthy_keyless_addr);
        assert!(restored[0].public_key.is_none());
        assert_eq!(restored[1].index, 5);
        assert_eq!(restored[1].public_key, healthy_typed_key);
        assert_eq!(
            recovery
                .last_load_degradation()
                .by_site
                .get(&LoadSite::UndecodableAddressScript),
            Some(&4),
            "Recovery must count all four large unreadable keyless scripts"
        );
    }

    // 2. Large unreadable keyless scripts at indices 0..2 followed by a typed
    //    wrong-curve row at index 2 still report the typed wrong-curve error.
    {
        let sick_wallet = Wallet::from_seed(
            Seed::new([0xF8; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("sick wallet");
        let healthy_wallet = Wallet::from_seed(
            Seed::new([0xF9; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("healthy wallet");
        let sick_id = sick_wallet.wallet_id;
        let healthy_id = healthy_wallet.wallet_id;
        let rows: Vec<_> = (0u32..3)
            .map(|idx| typed_platform_node_info(0xF8, idx, 0xC0 + idx as u8))
            .collect();
        let (persister, _tmp, path) = fresh_persister();
        persister
            .store(
                sick_id,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    provider_key_account_registrations: vec![provider_platform_registration(
                        &sick_wallet,
                    )],
                    account_address_pools: vec![provider_platform_pool_entry(rows)],
                    ..Default::default()
                },
            )
            .expect("store sick wallet");
        persister
            .store(
                healthy_id,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 1,
                    }),
                    provider_key_account_registrations: vec![provider_platform_registration(
                        &healthy_wallet,
                    )],
                    ..Default::default()
                },
            )
            .expect("store healthy sibling");
        {
            let conn = persister.lock_conn_for_test();
            assert_eq!(
                conn.execute(
                    "UPDATE core_address_pool \
                     SET script = ?1, public_key = NULL, key_type = NULL \
                     WHERE wallet_id = ?2 AND address_index IN (0, 1)",
                    rusqlite::params![&large_bad_script[..], sick_id.as_slice()],
                )
                .expect("corrupt rows 0..2 with large unreadable keyless scripts"),
                2
            );
            assert_eq!(
                conn.execute(
                    "UPDATE core_address_pool SET key_type = 0, public_key = zeroblob(33) \
                     WHERE wallet_id = ?1 AND address_index = 2",
                    rusqlite::params![sick_id.as_slice()],
                )
                .expect("corrupt row 2 with wrong curve"),
                1
            );
        }
        drop(persister);

        let strict = SqlitePersister::open(SqlitePersisterConfig::new(&path)).expect("open strict");
        let err = wallet_storage_error(strict.load().expect_err("Strict must reject"));
        assert!(
            matches!(
                *err,
                WalletStorageError::BlobDecode {
                    reason: "provider platform pool row does not carry an EdDSA public key"
                }
            ),
            "typed wrong-curve error must still beat earlier large unreadable keyless scripts, got {err:?}"
        );
        drop(strict);

        let recovery = SqlitePersister::open(
            SqlitePersisterConfig::new(&path).with_load_policy(LoadPolicy::Recovery),
        )
        .expect("open recovery");
        let state = recovery.load().expect("Recovery isolates sick wallet");
        assert!(!state.wallets.contains_key(&sick_id));
        assert!(state.wallets.contains_key(&healthy_id));
        assert_eq!(
            recovery
                .last_load_degradation()
                .wallets_degraded
                .get(&sick_id)
                .copied(),
            Some("blob_decode")
        );
    }
}

#[test]
fn should_preserve_platform_node_max_index_and_pool_type_priority() {
    fn run_case(
        seed: u8,
        corrupt: impl FnOnce(&rusqlite::Connection, &WalletId),
        expected_kind: &'static str,
        check_err: impl FnOnce(&WalletStorageError),
    ) {
        let sick_wallet = Wallet::from_seed(
            Seed::new([seed; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("sick wallet");
        let healthy_wallet = Wallet::from_seed(
            Seed::new([seed.wrapping_add(1); 64]),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("healthy wallet");
        let sick_id = sick_wallet.wallet_id;
        let healthy_id = healthy_wallet.wallet_id;
        let row0 = typed_platform_node_info(seed, 0, seed.wrapping_add(0x10));
        let row1 = typed_platform_node_info(seed, 1, seed.wrapping_add(0x11));
        let (persister, _tmp, path) = fresh_persister();
        for (id, wallet, pools) in [
            (
                sick_id,
                &sick_wallet,
                vec![provider_platform_pool_entry(vec![row0, row1])],
            ),
            (healthy_id, &healthy_wallet, Vec::new()),
        ] {
            persister
                .store(
                    id,
                    PlatformWalletChangeSet {
                        wallet_metadata: Some(WalletMetadataEntry {
                            network: Network::Testnet,
                            wallet_group_id: [0; 32],
                            birth_height: 1,
                        }),
                        provider_key_account_registrations: vec![provider_platform_registration(
                            wallet,
                        )],
                        account_address_pools: pools,
                        ..Default::default()
                    },
                )
                .expect("store wallet");
        }
        {
            let conn = persister.lock_conn_for_test();
            corrupt(&conn, &sick_id);
        }
        drop(persister);

        let strict = SqlitePersister::open(SqlitePersisterConfig::new(&path)).expect("open strict");
        let err = wallet_storage_error(strict.load().expect_err("Strict must reject"));
        assert_eq!(err.error_kind_str(), expected_kind);
        check_err(&err);
        drop(strict);

        let recovery = SqlitePersister::open(
            SqlitePersisterConfig::new(&path).with_load_policy(LoadPolicy::Recovery),
        )
        .expect("open recovery");
        let state = recovery.load().expect("Recovery isolates sick wallet");
        assert!(!state.wallets.contains_key(&sick_id));
        assert!(state.wallets.contains_key(&healthy_id));
        let deg = recovery.last_load_degradation();
        assert_eq!(
            deg.wallets_degraded.get(&sick_id).copied(),
            Some(expected_kind)
        );
        assert_eq!(deg.by_site.get(&LoadSite::UndecodableAddressScript), None);
    }

    let out_of_range = i64::from(u32::MAX) + 1;

    // 1. Simultaneous keyless errors: MAX(address_index) beats keyless unreadable script.
    run_case(
        0xD0,
        |conn, sick_id| {
            assert_eq!(
                conn.execute(
                    "UPDATE core_address_pool \
                     SET script = X'6A', public_key = NULL, key_type = NULL \
                     WHERE wallet_id = ?1 AND address_index = 0",
                    rusqlite::params![sick_id.as_slice()],
                )
                .expect("corrupt row 0 to unreadable keyless script"),
                1
            );
            assert_eq!(
                conn.execute(
                    "UPDATE core_address_pool \
                     SET address_index = ?1, public_key = NULL, key_type = NULL \
                     WHERE wallet_id = ?2 AND address_index = 1",
                    rusqlite::params![out_of_range, sick_id.as_slice()],
                )
                .expect("corrupt row 1 to keyless row above u32::MAX"),
                1
            );
        },
        "integer_overflow",
        |err| {
            assert!(
                matches!(
                    err,
                    WalletStorageError::IntegerOverflow {
                        field: "core_address_pool.address_index",
                        value,
                        target: SafeCastTarget::U32,
                    } if *value == out_of_range as u64
                ),
                "expected address_index overflow before keyless script error, got {err:?}"
            );
        },
    );

    // 2. Typed wrong-curve error beats invalid provider pool_type.
    run_case(
        0xD2,
        |conn, sick_id| {
            assert_eq!(
                conn.execute(
                    "UPDATE core_address_pool SET key_type = 0, public_key = zeroblob(33) \
                     WHERE wallet_id = ?1 AND address_index = 0",
                    rusqlite::params![sick_id.as_slice()],
                )
                .expect("corrupt row 0 to ECDSA"),
                1
            );
            assert_eq!(
                conn.execute(
                    "UPDATE core_address_pool \
                     SET pool_type = 0, public_key = NULL, key_type = NULL \
                     WHERE wallet_id = ?1 AND address_index = 1",
                    rusqlite::params![sick_id.as_slice()],
                )
                .expect("corrupt row 1 to invalid pool_type 0"),
                1
            );
        },
        "blob_decode",
        |err| {
            assert!(
                matches!(
                    err,
                    WalletStorageError::BlobDecode {
                        reason: "provider platform pool row does not carry an EdDSA public key"
                    }
                ),
                "expected typed wrong-curve error before invalid pool_type, got {err:?}"
            );
        },
    );

    // 3. Valid typed row + keyless MAX(address_index) overflow + invalid provider pool_type:
    //    invalid pool_type beats MAX(address_index) once typed validation passes.
    run_case(
        0xD4,
        |conn, sick_id| {
            assert_eq!(
                conn.execute(
                    "UPDATE core_address_pool \
                     SET address_index = ?1, public_key = NULL, key_type = NULL \
                     WHERE wallet_id = ?2 AND address_index = 1",
                    rusqlite::params![out_of_range, sick_id.as_slice()],
                )
                .expect("corrupt row 1 to keyless row above u32::MAX"),
                1
            );
            assert_eq!(
                conn.execute(
                    "INSERT INTO core_address_pool \
                        (wallet_id, account_type, account_index, key_class, pool_type, \
                         address_index, script, public_key, key_type, used) \
                     SELECT wallet_id, account_type, account_index, key_class, 0, \
                            0, script, NULL, NULL, 0 \
                     FROM core_address_pool \
                     WHERE wallet_id = ?1 AND address_index = 0",
                    rusqlite::params![sick_id.as_slice()],
                )
                .expect("insert invalid pool_type 0 row"),
                1
            );
        },
        "blob_decode",
        |err| {
            assert!(
                matches!(
                    err,
                    WalletStorageError::BlobDecode {
                        reason: "core pool row names a pool its account does not have"
                    }
                ),
                "expected invalid pool_type before MAX(address_index), got {err:?}"
            );
        },
    );
}
