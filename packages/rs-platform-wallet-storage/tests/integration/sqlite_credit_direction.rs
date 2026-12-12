//! Asset-lock direction from credit ownership, end to end: a wallet-signed
//! lock through the live event adapter, the SQLite store and its repair, and
//! a reload.

use dashcore::block::{Header, Version};
use dashcore::script::{Builder, PushBytesBuf};
use dashcore::sighash::SighashCache;
use dashcore::transaction::special_transaction::asset_lock::AssetLockPayload;
use dashcore::transaction::TransactionPayload;
use dashcore::{
    Address, Block, BlockHash, CompactTarget, Network, OutPoint, PublicKey, ScriptBuf, Transaction,
    TxMerkleNode, TxOut,
};
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::address_pool::{AddressPoolType, AddressState, PublicKeyType};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::{
    InputDetail, OutputDetail, OutputRole, TransactionDirection, TransactionRecord,
};
use key_wallet::transaction_checking::{DerivedAddressInfo, TransactionContext, TransactionType};
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::managed_wallet_info::{ManagedAccountOperations, ManagedWalletInfo};
use key_wallet::Wallet;
use platform_wallet::changeset::{
    spawn_wallet_event_adapter, AccountAddressPoolEntry, AccountRegistrationEntry, CoreChangeSet,
    Merge, PlatformWalletChangeSet, PlatformWalletPersistence, WalletMetadataEntry,
};
use platform_wallet::key_wallet_manager::{
    DerivedAddress, WalletEvent, WalletInterface, WalletManager,
};
use platform_wallet::test_support::core_fixtures::{foreign_address, outside, pay, spend_of};
use platform_wallet::wallet::platform_wallet::PlatformWalletInfo;
use platform_wallet_storage::sqlite::migrations;
use platform_wallet_storage::sqlite::schema::{blob, core_state};
use platform_wallet_storage::{LoadCtx, SqlitePersister, SqlitePersisterConfig};
use rusqlite::{params, Connection};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::{mpsc, RwLock};
use tokio_util::sync::CancellationToken;

use crate::common;

type Manager = Arc<RwLock<WalletManager<PlatformWalletInfo>>>;

async fn mine(manager: &Manager, wallet_id: [u8; 32], tx: Transaction, height: u32) {
    let block = Block {
        header: Header {
            version: Version::default(),
            prev_blockhash: BlockHash::from_byte_array([height as u8; 32]),
            merkle_root: TxMerkleNode::all_zeros(),
            time: height,
            bits: CompactTarget::from_consensus(0x1d00ffff),
            nonce: 0,
        },
        txdata: vec![tx],
    };
    manager
        .write()
        .await
        .process_block_for_wallets(
            &block,
            block.block_hash(),
            height,
            &BTreeSet::from([wallet_id]),
        )
        .await;
}

async fn persist_events(
    manager: &Manager,
    persister: &Arc<SqlitePersister>,
    events: &mut mpsc::UnboundedReceiver<WalletEvent>,
) {
    let (sender, receiver) = mpsc::unbounded_channel();
    while let Ok(event) = events.try_recv() {
        sender.send(event).unwrap();
    }
    drop(sender);
    let fault = Arc::new(AtomicBool::new(false));
    spawn_wallet_event_adapter(
        Arc::clone(manager),
        Arc::downgrade(persister),
        receiver,
        Arc::clone(&fault),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(!fault.load(Ordering::Relaxed));
}

fn authorize_funding_spend(
    wallet: &Wallet,
    info: &ManagedWalletInfo,
    address: &Address,
    transaction: &mut Transaction,
) {
    assert_eq!(transaction.input.len(), 1);
    let path = info
        .accounts
        .all_funding_accounts()
        .into_iter()
        .find_map(|account| account.address_derivation_path(address))
        .expect("wallet owns the funding address");
    let key = wallet.derive_private_key(&path).unwrap();
    let sighash_all = 1;
    let digest = SighashCache::new(&*transaction)
        .legacy_signature_hash(0, &address.script_pubkey(), u32::from(sighash_all))
        .unwrap();
    let mut signature = key
        .sign(&digest.to_byte_array())
        .with_der(|der| der.to_vec());
    signature.push(sighash_all);
    transaction.input[0].script_sig = Builder::new()
        .push_slice(PushBytesBuf::try_from(signature).unwrap())
        .push_slice(PushBytesBuf::try_from(key.public_key().to_compressed().to_vec()).unwrap())
        .into_script();
}

struct Fixture {
    persister: Arc<SqlitePersister>,
    manager: Manager,
    wallet_id: [u8; 32],
    transaction: Transaction,
    initial_pool_rows: i64,
    _directory: tempfile::TempDir,
    path: std::path::PathBuf,
}

/// A wallet registered with its initial pools and a mined coin, then an
/// asset lock it signs, observed in the mempool and persisted, whose credits
/// pay `case`'s keys. `deep` first derives 80 more registration keys in
/// memory only, so the credit key is missing from the persisted pool.
async fn observed_lock(case: &str, deep: bool) -> Fixture {
    let (persister, directory, path) = common::fresh_persister();
    let persister = Arc::new(persister);
    let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let mut events = wm.take_persistence_receiver().unwrap();
    let wallet_id = wm.create_wallet_from_mnemonic(
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
        0, WalletAccountCreationOptions::Default,
    ).unwrap();
    let contact_type = AccountType::DashpayExternalAccount {
        index: ChildIndex::ZERO,
        user_identity_id: [3; 32],
        friend_identity_id: [4; 32],
    };
    if case == "contact" {
        wm.create_account(&wallet_id, contact_type, None).unwrap();
        let wallet = wm.get_wallet(&wallet_id).unwrap().clone();
        wm.get_wallet_info_mut(&wallet_id)
            .unwrap()
            .core_wallet
            .add_managed_account(&wallet, contact_type)
            .unwrap();
    }
    let wallet = wm.get_wallet(&wallet_id).unwrap().clone();
    let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
    let address = info
        .core_wallet
        .accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .unwrap()
        .next_receive_address(Some(
            &wallet.accounts.standard_bip44_accounts[&ChildIndex::ZERO].account_xpub,
        ))
        .unwrap();
    let initial_pools: Vec<_> = info
        .core_wallet
        .accounts
        .all_accounts()
        .into_iter()
        .flat_map(|account| {
            let account_type = account.managed_account_type().to_account_type();
            account
                .managed_account_type()
                .address_pools()
                .into_iter()
                .map(move |pool| AccountAddressPoolEntry {
                    account_type,
                    pool_type: pool.pool_type(),
                    addresses: pool.addresses().values().cloned().collect(),
                })
                .collect::<Vec<_>>()
        })
        .collect();
    let key_account = info
        .core_wallet
        .accounts
        .identity_registration
        .as_mut()
        .unwrap();
    if deep {
        let xpub = wallet
            .accounts
            .identity_registration
            .as_ref()
            .unwrap()
            .account_xpub;
        for _ in 0..80 {
            let used = key_account.next_address(Some(&xpub)).unwrap();
            key_account.mark_address_used(&used);
        }
    }
    let pools = key_account.managed_account_type().address_pools();
    let last = pools[0]
        .addresses()
        .iter()
        .max_by_key(|(index, _)| *index)
        .unwrap()
        .1
        .address
        .clone();
    let first = pools[0].addresses()[&0].address.clone();
    let watched = info
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .values()
        .next()
        .map(|account| {
            account.managed_account_type().address_pools()[0]
                .address_at_index(0)
                .unwrap()
        });
    let credits = match case {
        "own" => vec![last.clone()],
        "contact" => vec![watched.unwrap()],
        "two owned" => vec![first, last.clone()],
        "mixed" => vec![last.clone(), foreign_address(92)],
        _ => vec![foreign_address(92)],
    };
    let registered = PlatformWalletChangeSet {
        wallet_metadata: Some(WalletMetadataEntry {
            network: Network::Testnet,
            wallet_group_id: [0; 32],
            birth_height: 0,
        }),
        account_registrations: wallet
            .accounts
            .all_accounts()
            .into_iter()
            .map(|account| AccountRegistrationEntry {
                account_type: account.account_type,
                account_xpub: account.account_xpub,
            })
            .collect(),
        account_address_pools: initial_pools,
        ..Default::default()
    };
    persister.store(wallet_id, registered).unwrap();
    let initial_pool_rows = pool_rows(&persister);
    let funding = spend_of(&[outside(31)], vec![pay(100_000, &address)]);
    let manager = Arc::new(RwLock::new(wm));
    mine(&manager, wallet_id, funding.clone(), 100).await;
    persist_events(&manager, &persister, &mut events).await;
    let mut transaction = spend_of(
        &[OutPoint::new(funding.txid(), 0)],
        vec![
            dashcore::TxOut {
                value: 60_000,
                script_pubkey: ScriptBuf::new_op_return(&[]),
            },
            pay(39_000, &address),
        ],
    );
    transaction.version = 3;
    transaction.special_transaction_payload = Some(TransactionPayload::AssetLockPayloadType(
        AssetLockPayload::new(
            credits
                .iter()
                .map(|address| pay(60_000 / credits.len() as u64, address))
                .collect(),
        ),
    ));
    {
        let wm = manager.read().await;
        authorize_funding_spend(
            wm.get_wallet(&wallet_id).unwrap(),
            &wm.get_wallet_info(&wallet_id).unwrap().core_wallet,
            &address,
            &mut transaction,
        );
    }
    assert!(
        manager
            .write()
            .await
            .process_mempool_transaction(&transaction, None)
            .await
            .is_relevant
    );
    persist_events(&manager, &persister, &mut events).await;
    Fixture {
        persister,
        manager,
        wallet_id,
        transaction,
        initial_pool_rows,
        _directory: directory,
        path,
    }
}

fn pool_rows(persister: &SqlitePersister) -> i64 {
    persister
        .lock_conn_for_test()
        .query_row("SELECT COUNT(*) FROM core_address_pool", [], |row| {
            row.get(0)
        })
        .unwrap()
}

fn evidence_rows(persister: &SqlitePersister) -> i64 {
    persister
        .lock_conn_for_test()
        .query_row("SELECT COUNT(*) FROM core_credit_key_evidence", [], |row| {
            row.get(0)
        })
        .unwrap()
}

/// Live projection, repair and reload agree: `Internal` only when every
/// credit pays a key of the wallet's own (non-contact) accounts.
#[tokio::test]
async fn should_persist_and_restore_asset_lock_credit_direction() {
    for case in ["own", "foreign", "mixed", "two owned", "contact"] {
        let fixture = observed_lock(case, false).await;
        let expected = if matches!(case, "own" | "two owned") {
            TransactionDirection::Internal
        } else {
            TransactionDirection::Outgoing
        };
        let row = fixture
            .persister
            .get_core_tx_record(fixture.wallet_id, &fixture.transaction.txid())
            .unwrap()
            .unwrap();
        assert_eq!(
            (row.direction, row.net_amount),
            (expected, -61_000),
            "{case}"
        );
        fixture.persister.load().unwrap();
        let restored = fixture
            .persister
            .get_core_tx_record(fixture.wallet_id, &fixture.transaction.txid())
            .unwrap()
            .unwrap();
        assert_eq!(
            (restored.direction, restored.net_amount),
            (expected, -61_000),
            "{case} reload"
        );
    }
}

/// A credit key the wallet derived past its persisted pool snapshot is
/// stored with the lock, so the repair and a reopened store still read the
/// wallet's own lock as `Internal`.
#[tokio::test]
async fn should_keep_a_lock_internal_when_its_credit_key_is_past_the_persisted_pool() {
    let fixture = observed_lock("own", true).await;
    assert_eq!(
        pool_rows(&fixture.persister),
        fixture.initial_pool_rows,
        "credit-key evidence must not mutate core_address_pool"
    );
    assert!(
        evidence_rows(&fixture.persister) > 0,
        "new credit-key evidence must persist in core_credit_key_evidence"
    );
    let Fixture {
        persister,
        manager,
        wallet_id,
        transaction,
        _directory,
        path,
        ..
    } = fixture;
    drop(manager);
    drop(persister);
    let persister = SqlitePersister::open(SqlitePersisterConfig::new(path)).unwrap();
    let loaded = persister.load().unwrap();
    let Some(TransactionPayload::AssetLockPayloadType(payload)) =
        &transaction.special_transaction_payload
    else {
        panic!("asset lock fixture")
    };
    assert!(
        loaded.wallets[&wallet_id]
            .wallet_info
            .accounts
            .all_accounts()
            .iter()
            .any(|account| account
                .managed_account_type()
                .contains_script_pub_key(&payload.credit_outputs[0].script_pubkey)),
        "the deep credit key is restored into the real managed wallet"
    );
    let row = persister
        .get_core_tx_record(wallet_id, &transaction.txid())
        .unwrap()
        .unwrap();
    assert_eq!(
        (row.direction, row.net_amount),
        (TransactionDirection::Internal, -61_000)
    );
}

/// Build a wallet-funded asset-lock record carrying the pre-credit-aware
/// `Internal` direction label, as stored by an older V022 backfill.
fn legacy_internal_asset_lock_record(
    input_seed: u8,
    credit_address: &Address,
) -> TransactionRecord {
    let funding_addr = foreign_address(1);
    let change_addr = foreign_address(2);
    let mut tx = spend_of(
        &[outside(input_seed)],
        vec![
            TxOut {
                value: 60_000,
                script_pubkey: ScriptBuf::new_op_return(&[]),
            },
            pay(39_000, &change_addr),
        ],
    );
    tx.version = 3;
    tx.special_transaction_payload = Some(TransactionPayload::AssetLockPayloadType(
        AssetLockPayload::new(vec![pay(60_000, credit_address)]),
    ));
    TransactionRecord::new(
        tx,
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
        TransactionContext::Mempool,
        TransactionType::AssetLock,
        TransactionDirection::Internal,
        vec![InputDetail {
            index: 0,
            value: 100_000,
            address: funding_addr,
        }],
        vec![
            OutputDetail {
                index: 0,
                role: OutputRole::Unspendable,
                address: None,
                value: 60_000,
            },
            OutputDetail {
                index: 1,
                role: OutputRole::Change,
                address: Some(change_addr),
                value: 39_000,
            },
        ],
        -61_000,
    )
}

/// A database already at V025 with a row labeled `Internal` by the old V022
/// rule is reclassified by V026 to `Outgoing` for foreign credits while
/// preserving `Internal` for owned credits, ending identical to a fresh DB.
#[test]
fn should_reclassify_v025_foreign_credit_asset_lock_on_v026_upgrade_and_match_fresh_db() {
    let wallet_id = [0x46; 32];
    let own_credit = foreign_address(51);
    let foreign_credit = foreign_address(52);
    let foreign_record = legacy_internal_asset_lock_record(11, &foreign_credit);
    let own_record = legacy_internal_asset_lock_record(12, &own_credit);

    let seed_wallet_and_pool = |conn: &Connection| {
        conn.execute(
            "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, 'testnet', 0)",
            params![wallet_id.as_slice()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO core_address_pool \
                 (wallet_id, account_type, account_index, pool_type, address_index, script) \
             VALUES (?1, 'identity_registration', 0, 2, 0, ?2)",
            params![wallet_id.as_slice(), own_credit.script_pubkey().as_bytes()],
        )
        .unwrap();
    };

    // (a) Database migrated only through V025, holding rows with the old V022 label.
    let mut upgraded = Connection::open_in_memory().unwrap();
    upgraded.pragma_update(None, "foreign_keys", true).unwrap();
    migrations::runner()
        .set_target(refinery::Target::Version(25))
        .run(&mut upgraded)
        .unwrap();
    seed_wallet_and_pool(&upgraded);
    for record in [&foreign_record, &own_record] {
        let bytes = blob::encode(record).unwrap();
        upgraded
            .execute(
                "INSERT INTO core_transactions (wallet_id, txid, finalized, record_blob) \
                 VALUES (?1, ?2, 0, ?3)",
                params![
                    wallet_id.as_slice(),
                    record.txid.as_byte_array().as_slice(),
                    bytes,
                ],
            )
            .unwrap();
    }

    migrations::run(&mut upgraded).unwrap();

    let version: i64 = upgraded
        .query_row(
            "SELECT MAX(version) FROM refinery_schema_history",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        version,
        migrations::max_supported_version(),
        "upgrade from V025 must apply V026 through latest"
    );

    let upgraded_foreign = core_state::get_tx_record(
        &upgraded,
        &wallet_id,
        &foreign_record.txid,
        &LoadCtx::strict(),
    )
    .unwrap()
    .unwrap();
    let upgraded_own =
        core_state::get_tx_record(&upgraded, &wallet_id, &own_record.txid, &LoadCtx::strict())
            .unwrap()
            .unwrap();
    assert_eq!(
        (upgraded_foreign.direction, upgraded_foreign.net_amount),
        (TransactionDirection::Outgoing, -61_000),
        "V026 must reclassify foreign-credit asset lock as Outgoing"
    );
    assert_eq!(
        (upgraded_own.direction, upgraded_own.net_amount),
        (TransactionDirection::Internal, -61_000),
        "V026 must keep own-credit asset lock as Internal"
    );

    // (b) Fresh database migrated through V026, applying the same records.
    let mut fresh = Connection::open_in_memory().unwrap();
    fresh.pragma_update(None, "foreign_keys", true).unwrap();
    migrations::run(&mut fresh).unwrap();
    seed_wallet_and_pool(&fresh);
    {
        let tx = fresh.transaction().unwrap();
        core_state::apply(
            &tx,
            &wallet_id,
            &CoreChangeSet {
                records: vec![foreign_record.clone(), own_record.clone()],
                ..Default::default()
            },
        )
        .unwrap();
        tx.commit().unwrap();
    }

    let fresh_foreign =
        core_state::get_tx_record(&fresh, &wallet_id, &foreign_record.txid, &LoadCtx::strict())
            .unwrap()
            .unwrap();
    let fresh_own =
        core_state::get_tx_record(&fresh, &wallet_id, &own_record.txid, &LoadCtx::strict())
            .unwrap()
            .unwrap();
    assert_eq!(
        blob::encode(&upgraded_foreign).unwrap(),
        blob::encode(&fresh_foreign).unwrap(),
        "upgraded V025->V026 DB must match fresh DB for foreign-credit asset lock"
    );
    assert_eq!(
        blob::encode(&upgraded_own).unwrap(),
        blob::encode(&fresh_own).unwrap(),
        "upgraded V025->V026 DB must match fresh DB for own-credit asset lock"
    );
}

const TEST_MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

fn snapshot_pools(info: &PlatformWalletInfo) -> Vec<AccountAddressPoolEntry> {
    info.core_wallet
        .accounts
        .all_accounts()
        .into_iter()
        .flat_map(|account| {
            let account_type = account.managed_account_type().to_account_type();
            account
                .managed_account_type()
                .address_pools()
                .into_iter()
                .map(move |pool| AccountAddressPoolEntry {
                    account_type,
                    pool_type: pool.pool_type(),
                    addresses: pool.addresses().values().cloned().collect(),
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

fn register_wallet(
    persister: &SqlitePersister,
    wallet_id: [u8; 32],
    wallet: &Wallet,
    pools: Vec<AccountAddressPoolEntry>,
) {
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                wallet_metadata: Some(WalletMetadataEntry {
                    network: Network::Testnet,
                    wallet_group_id: [0; 32],
                    birth_height: 0,
                }),
                account_registrations: wallet
                    .accounts
                    .all_accounts()
                    .into_iter()
                    .map(|account| AccountRegistrationEntry {
                        account_type: account.account_type,
                        account_xpub: account.account_xpub,
                    })
                    .collect(),
                account_address_pools: pools,
                ..Default::default()
            },
        )
        .unwrap();
}

fn derived_from_info(
    account_type: AccountType,
    pool_type: AddressPoolType,
    info: &key_wallet::AddressInfo,
) -> DerivedAddress {
    let Some(PublicKeyType::ECDSA(bytes)) = &info.public_key else {
        panic!("expected ECDSA public key")
    };
    DerivedAddress {
        account_type,
        pool_type,
        derivation_index: info.index,
        address: info.address.clone(),
        public_key: dashcore::PublicKey::from_slice(bytes).unwrap(),
    }
}

/// Same-batch derived+used/reserved precedence, later used flip, and no-downgrade
/// persistence across close/reopen without mutating `core_address_pool`.
#[test]
fn should_preserve_used_and_reserved_credit_key_state_across_reopen() {
    let (persister, _dir, path) = common::fresh_persister();
    let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = wm
        .create_wallet_from_mnemonic(TEST_MNEMONIC, 0, WalletAccountCreationOptions::Default)
        .unwrap();
    let wallet = wm.get_wallet(&wallet_id).unwrap().clone();
    let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
    register_wallet(&persister, wallet_id, &wallet, snapshot_pools(info));
    let initial_pool_count = pool_rows(&persister);

    let reg = info
        .core_wallet
        .accounts
        .identity_registration
        .as_mut()
        .unwrap();
    let reg_xpub = wallet
        .accounts
        .identity_registration
        .as_ref()
        .unwrap()
        .account_xpub;
    for _ in 0..30 {
        let addr = reg.next_address(Some(&reg_xpub)).unwrap();
        reg.mark_address_used(&addr);
    }
    let reg_pool = &reg.managed_account_type().address_pools()[0];
    let pool_type = reg_pool.pool_type();
    let key_used = reg_pool.addresses()[&25].clone();
    let key_reserved = reg_pool.addresses()[&26].clone();
    let mut used_info = key_used.clone();
    used_info.state = AddressState::Used;
    let mut reserved_info = key_reserved.clone();
    reserved_info.state = AddressState::Reserved { at: 4321 };

    let lock_used = legacy_internal_asset_lock_record(41, &key_used.address);
    let lock_reserved = legacy_internal_asset_lock_record(42, &key_reserved.address);
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    records: vec![lock_used, lock_reserved.clone()],
                    addresses_derived: vec![
                        derived_from_info(AccountType::IdentityRegistration, pool_type, &key_used),
                        derived_from_info(
                            AccountType::IdentityRegistration,
                            pool_type,
                            &key_reserved,
                        ),
                    ],
                    addresses_marked_used: vec![DerivedAddressInfo {
                        account_type: AccountType::IdentityRegistration,
                        pool_type,
                        info: used_info,
                    }],
                    reserved_credit_keys: vec![DerivedAddressInfo {
                        account_type: AccountType::IdentityRegistration,
                        pool_type,
                        info: reserved_info,
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(pool_rows(&persister), initial_pool_count);
    drop(persister);

    let persister = SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap();
    let loaded = persister.load().unwrap();
    let restored = &loaded.wallets[&wallet_id]
        .wallet_info
        .accounts
        .identity_registration
        .as_ref()
        .unwrap()
        .managed_account_type()
        .address_pools()[0];
    assert!(restored.addresses()[&25].is_used());
    assert_eq!(restored.addresses()[&26].reserved_at(), Some(4321));

    // Later used flip upgrades the reserved key; stale Available never downgrades.
    let mut flipped_used = key_reserved.clone();
    flipped_used.state = AddressState::Used;
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    addresses_marked_used: vec![DerivedAddressInfo {
                        account_type: AccountType::IdentityRegistration,
                        pool_type,
                        info: flipped_used,
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    records: vec![lock_reserved],
                    addresses_derived: vec![derived_from_info(
                        AccountType::IdentityRegistration,
                        pool_type,
                        &key_reserved,
                    )],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    drop(persister);

    let persister = SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap();
    let loaded = persister.load().unwrap();
    let restored = &loaded.wallets[&wallet_id]
        .wallet_info
        .accounts
        .identity_registration
        .as_ref()
        .unwrap()
        .managed_account_type()
        .address_pools()[0];
    assert!(restored.addresses()[&26].is_used());
    assert_eq!(restored.addresses()[&26].reserved_at(), None);
}

/// Used/reserved one-time credit keys beyond the pool derivation budget must
/// not fail wallet loading while still counting as owned for direction.
#[test]
fn should_load_wallet_with_used_and_reserved_credit_keys_beyond_derivation_budget() {
    let (persister, _dir, path) = common::fresh_persister();
    let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = wm
        .create_wallet_from_mnemonic(TEST_MNEMONIC, 0, WalletAccountCreationOptions::Default)
        .unwrap();
    let wallet = wm.get_wallet(&wallet_id).unwrap().clone();
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    register_wallet(&persister, wallet_id, &wallet, snapshot_pools(info));

    let mut far_used = info
        .core_wallet
        .accounts
        .identity_registration
        .as_ref()
        .unwrap()
        .managed_account_type()
        .address_pools()[0]
        .addresses()[&0]
        .clone();
    far_used.index = 50_000;
    far_used.address = foreign_address(201);
    far_used.public_key = None;
    far_used.state = AddressState::Used;

    let mut far_reserved = far_used.clone();
    far_reserved.index = 50_001;
    far_reserved.address = foreign_address(202);
    far_reserved.state = AddressState::Reserved { at: 9999 };

    let lock_used = legacy_internal_asset_lock_record(61, &far_used.address);
    let lock_reserved = legacy_internal_asset_lock_record(62, &far_reserved.address);
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    records: vec![lock_used.clone(), lock_reserved.clone()],
                    addresses_marked_used: vec![DerivedAddressInfo {
                        account_type: AccountType::IdentityRegistration,
                        pool_type: AddressPoolType::Absent,
                        info: far_used,
                    }],
                    reserved_credit_keys: vec![DerivedAddressInfo {
                        account_type: AccountType::IdentityRegistration,
                        pool_type: AddressPoolType::Absent,
                        info: far_reserved,
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    drop(persister);

    let persister = SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap();
    persister
        .load()
        .expect("beyond-budget credit keys must not fail load");
    for txid in [lock_used.txid, lock_reserved.txid] {
        let row = persister
            .get_core_tx_record(wallet_id, &txid)
            .unwrap()
            .unwrap();
        assert_eq!(row.direction, TransactionDirection::Internal);
    }
}

/// Script-only owned address (`Available`, `public_key = None`) must be
/// classified `Internal` identically live and after SQLite repair.
#[tokio::test]
async fn should_classify_script_only_owned_credit_key_internal_live_and_after_repair() {
    let (persister, _dir, path) = common::fresh_persister();
    let persister = Arc::new(persister);
    let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let mut events = wm.take_persistence_receiver().unwrap();
    let wallet_id = wm
        .create_wallet_from_mnemonic(TEST_MNEMONIC, 0, WalletAccountCreationOptions::Default)
        .unwrap();
    let wallet = wm.get_wallet(&wallet_id).unwrap().clone();
    let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
    let funding_address = info
        .core_wallet
        .accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .unwrap()
        .next_receive_address(Some(
            &wallet.accounts.standard_bip44_accounts[&ChildIndex::ZERO].account_xpub,
        ))
        .unwrap();
    let mut funds_pools = info
        .core_wallet
        .accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .unwrap()
        .managed_account_type_mut()
        .address_pools_mut();
    let mut keyless = funds_pools[0].addresses()[&12].clone();
    keyless.public_key = None;
    let keyless_address = keyless.address.clone();
    funds_pools[0].insert(keyless).unwrap();
    drop(funds_pools);
    register_wallet(&persister, wallet_id, &wallet, snapshot_pools(info));

    let funding = spend_of(&[outside(71)], vec![pay(100_000, &funding_address)]);
    let manager = Arc::new(RwLock::new(wm));
    mine(&manager, wallet_id, funding.clone(), 100).await;
    persist_events(&manager, &persister, &mut events).await;

    let mut lock_tx = spend_of(
        &[OutPoint::new(funding.txid(), 0)],
        vec![
            TxOut {
                value: 60_000,
                script_pubkey: ScriptBuf::new_op_return(&[]),
            },
            pay(39_000, &funding_address),
        ],
    );
    lock_tx.version = 3;
    lock_tx.special_transaction_payload = Some(TransactionPayload::AssetLockPayloadType(
        AssetLockPayload::new(vec![pay(60_000, &keyless_address)]),
    ));
    {
        let wm = manager.read().await;
        authorize_funding_spend(
            wm.get_wallet(&wallet_id).unwrap(),
            &wm.get_wallet_info(&wallet_id).unwrap().core_wallet,
            &funding_address,
            &mut lock_tx,
        );
    }
    assert!(
        manager
            .write()
            .await
            .process_mempool_transaction(&lock_tx, None)
            .await
            .is_relevant
    );

    let mut captured_events = Vec::new();
    while let Ok(ev) = events.try_recv() {
        captured_events.push(ev);
    }
    let live_records = Arc::new(std::sync::Mutex::new(Vec::new()));
    struct CapturePersister(Arc<std::sync::Mutex<Vec<TransactionRecord>>>);
    impl PlatformWalletPersistence for CapturePersister {
        fn store(
            &self,
            _wallet_id: [u8; 32],
            cs: PlatformWalletChangeSet,
        ) -> Result<(), platform_wallet::changeset::PersistenceError> {
            if let Some(core) = cs.core {
                self.0.lock().unwrap().extend(core.records);
            }
            Ok(())
        }
        fn flush(
            &self,
            _wallet_id: [u8; 32],
        ) -> Result<(), platform_wallet::changeset::PersistenceError> {
            Ok(())
        }
        fn load(
            &self,
        ) -> Result<
            platform_wallet::changeset::ClientStartState,
            platform_wallet::changeset::PersistenceError,
        > {
            unreachable!()
        }
    }
    let capture = Arc::new(CapturePersister(Arc::clone(&live_records)));
    let (tx_ev, rx_ev) = mpsc::unbounded_channel();
    for ev in &captured_events {
        tx_ev.send(ev.clone()).unwrap();
    }
    drop(tx_ev);
    spawn_wallet_event_adapter(
        Arc::clone(&manager),
        Arc::downgrade(&capture),
        rx_ev,
        Arc::new(AtomicBool::new(false)),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    let live = live_records
        .lock()
        .unwrap()
        .iter()
        .find(|r| r.txid == lock_tx.txid())
        .cloned()
        .expect("live projection must emit the asset-lock record");
    assert_eq!(
        (live.direction, live.net_amount),
        (TransactionDirection::Internal, -61_000)
    );

    let (tx_ev, mut rx_ev) = mpsc::unbounded_channel();
    for ev in captured_events {
        tx_ev.send(ev).unwrap();
    }
    drop(tx_ev);
    persist_events(&manager, &persister, &mut rx_ev).await;
    let stored = persister
        .get_core_tx_record(wallet_id, &lock_tx.txid())
        .unwrap()
        .unwrap();
    assert_eq!(
        (stored.direction, stored.net_amount),
        (TransactionDirection::Internal, -61_000)
    );
    let (ev_count, has_pk): (i64, i64) = persister
        .lock_conn_for_test()
        .query_row(
            "SELECT COUNT(*), COUNT(public_key) FROM core_credit_key_evidence \
             WHERE wallet_id = ?1 AND script_pubkey = ?2",
            params![
                wallet_id.as_slice(),
                keyless_address.script_pubkey().as_bytes()
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((ev_count, has_pk), (1, 0));
    drop(manager);
    drop(persister);
    let reopened = SqlitePersister::open(SqlitePersisterConfig::new(path)).unwrap();
    reopened.load().unwrap();
    let after_reload = reopened
        .get_core_tx_record(wallet_id, &lock_tx.txid())
        .unwrap()
        .unwrap();
    assert_eq!(
        (after_reload.direction, after_reload.net_amount),
        (TransactionDirection::Internal, -61_000)
    );
}

/// Merging an explicit `Available` evidence changeset with a recordless
/// `Used` or `Reserved` delta in either order must persist and restore the
/// same state as storing those changesets separately.
#[test]
fn should_produce_same_credit_key_state_for_merged_and_separate_changesets() {
    let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = wm
        .create_wallet_from_mnemonic(TEST_MNEMONIC, 0, WalletAccountCreationOptions::Default)
        .unwrap();
    let wallet = wm.get_wallet(&wallet_id).unwrap().clone();
    let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
    let base_pools = snapshot_pools(info);

    let reg = info
        .core_wallet
        .accounts
        .identity_registration
        .as_mut()
        .unwrap();
    let reg_xpub = wallet
        .accounts
        .identity_registration
        .as_ref()
        .unwrap()
        .account_xpub;
    for _ in 0..30 {
        let addr = reg.next_address(Some(&reg_xpub)).unwrap();
        reg.mark_address_used(&addr);
    }
    let reg_pool = &reg.managed_account_type().address_pools()[0];
    let pool_type = reg_pool.pool_type();
    let mut avail_used = reg_pool.addresses()[&25].clone();
    avail_used.state = AddressState::Available;
    let mut avail_reserved = reg_pool.addresses()[&26].clone();
    avail_reserved.state = AddressState::Available;

    let mut used_info = avail_used.clone();
    used_info.state = AddressState::Used;
    let mut reserved_info = avail_reserved.clone();
    reserved_info.state = AddressState::Reserved { at: 4321 };

    let cs_available = CoreChangeSet {
        credit_key_evidence: vec![
            DerivedAddressInfo {
                account_type: AccountType::IdentityRegistration,
                pool_type,
                info: avail_used,
            },
            DerivedAddressInfo {
                account_type: AccountType::IdentityRegistration,
                pool_type,
                info: avail_reserved,
            },
        ],
        ..Default::default()
    };
    let cs_delta = CoreChangeSet {
        addresses_marked_used: vec![DerivedAddressInfo {
            account_type: AccountType::IdentityRegistration,
            pool_type,
            info: used_info,
        }],
        reserved_credit_keys: vec![DerivedAddressInfo {
            account_type: AccountType::IdentityRegistration,
            pool_type,
            info: reserved_info,
        }],
        ..Default::default()
    };

    let mut merged_forward = cs_available.clone();
    merged_forward.merge(cs_delta.clone());
    let mut merged_reverse = cs_delta.clone();
    merged_reverse.merge(cs_available.clone());

    let cases: [(&str, Vec<CoreChangeSet>); 3] = [
        ("separate", vec![cs_available, cs_delta]),
        ("merged_forward", vec![merged_forward]),
        ("merged_reverse", vec![merged_reverse]),
    ];

    for (label, batches) in cases {
        let (persister, _dir, path) = common::fresh_persister();
        register_wallet(&persister, wallet_id, &wallet, base_pools.clone());
        for core in batches {
            persister
                .store(
                    wallet_id,
                    PlatformWalletChangeSet {
                        core: Some(core),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        drop(persister);

        let reopened = SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap();
        let loaded = reopened.load().unwrap();
        let restored = &loaded.wallets[&wallet_id]
            .wallet_info
            .accounts
            .identity_registration
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0];
        assert_eq!(
            restored.addresses()[&25].state,
            AddressState::Used,
            "{label}: index 25 must restore as Used"
        );
        assert_eq!(
            restored.addresses()[&26].state,
            AddressState::Reserved { at: 4321 },
            "{label}: index 26 must restore as Reserved(4321)"
        );
    }
}

/// Excluded accounts (`dashpay_external` and `platform_payment`) must never
/// occupy a script's evidence row or mutate an owned row's state regardless
/// of write path or order, when ownership is supplied solely through
/// `core_credit_key_evidence`.
#[test]
fn should_ignore_excluded_accounts_in_credit_key_evidence_in_both_orders() {
    let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = wm
        .create_wallet_from_mnemonic(TEST_MNEMONIC, 0, WalletAccountCreationOptions::Default)
        .unwrap();
    let wallet = wm.get_wallet(&wallet_id).unwrap().clone();
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    let base_pools = snapshot_pools(info);

    let owned_account = AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP44Account,
    };
    let excluded_accounts = [
        (
            "dashpay_external",
            AccountType::DashpayExternalAccount {
                index: ChildIndex::ZERO,
                user_identity_id: [0x11; 32],
                friend_identity_id: [0x22; 32],
            },
        ),
        (
            "platform_payment",
            AccountType::PlatformPayment {
                account: ChildIndex::ZERO,
                key_class: ChildIndex::ZERO,
            },
        ),
    ];

    // Pick a script NOT present in `base_pools` so ownership comes strictly
    // from `core_credit_key_evidence`.
    let mut shared_info = info.core_wallet.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
        .managed_account_type()
        .address_pools()[0]
        .addresses()[&0]
        .clone();
    let sample_pubkey = match &shared_info.public_key {
        Some(PublicKeyType::ECDSA(bytes)) => PublicKey::from_slice(bytes).unwrap(),
        other => panic!("expected ECDSA public key, got {other:?}"),
    };
    shared_info.index = 500;
    shared_info.address = foreign_address(244);
    shared_info.public_key = None;
    shared_info.state = AddressState::Used;

    let mut available_info = shared_info.clone();
    available_info.state = AddressState::Available;
    let mut reserved_info = shared_info.clone();
    reserved_info.state = AddressState::Reserved { at: 4321 };

    let read_evidence = |persister: &SqlitePersister| -> (String, i64, Option<i64>) {
        persister
            .lock_conn_for_test()
            .query_row(
                "SELECT account_type, state, reserved_at FROM core_credit_key_evidence \
                 WHERE wallet_id = ?1 AND script_pubkey = ?2",
                params![
                    wallet_id.as_slice(),
                    shared_info.address.script_pubkey().as_bytes()
                ],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
    };

    let lock = legacy_internal_asset_lock_record(91, &shared_info.address);
    let make_cs = |account_type: AccountType, include_record: bool| CoreChangeSet {
        records: if include_record {
            vec![lock.clone()]
        } else {
            Vec::new()
        },
        addresses_marked_used: vec![DerivedAddressInfo {
            account_type,
            pool_type: AddressPoolType::External,
            info: shared_info.clone(),
        }],
        credit_key_evidence: vec![DerivedAddressInfo {
            account_type,
            pool_type: AddressPoolType::External,
            info: shared_info.clone(),
        }],
        ..Default::default()
    };

    for (name, excluded) in excluded_accounts {
        // Excluded alone writes no evidence row and keeps the lock Outgoing.
        let (persister, _dir, _path) = common::fresh_persister();
        register_wallet(&persister, wallet_id, &wallet, base_pools.clone());
        persister
            .store(
                wallet_id,
                PlatformWalletChangeSet {
                    core: Some(make_cs(excluded, true)),
                    ..Default::default()
                },
            )
            .unwrap();
        let ev_rows: i64 = persister
            .lock_conn_for_test()
            .query_row("SELECT COUNT(*) FROM core_credit_key_evidence", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            ev_rows, 0,
            "{name}: excluded account must not write evidence"
        );
        assert_eq!(
            persister
                .get_core_tx_record(wallet_id, &lock.txid)
                .unwrap()
                .unwrap()
                .direction,
            TransactionDirection::Outgoing,
            "{name}: excluded account alone must not confer ownership"
        );

        // Excluded derived-only candidate alongside the paying record writes no
        // evidence row and keeps the lock Outgoing.
        let (persister, _dir, _path) = common::fresh_persister();
        register_wallet(&persister, wallet_id, &wallet, base_pools.clone());
        persister
            .store(
                wallet_id,
                PlatformWalletChangeSet {
                    core: Some(CoreChangeSet {
                        records: vec![lock.clone()],
                        addresses_derived: vec![DerivedAddress {
                            account_type: excluded,
                            pool_type: AddressPoolType::External,
                            derivation_index: shared_info.index,
                            address: shared_info.address.clone(),
                            public_key: sample_pubkey,
                        }],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        let derived_ev_rows: i64 = persister
            .lock_conn_for_test()
            .query_row("SELECT COUNT(*) FROM core_credit_key_evidence", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            derived_ev_rows, 0,
            "{name}: excluded derived-only candidate must not write evidence"
        );
        assert_eq!(
            persister
                .get_core_tx_record(wallet_id, &lock.txid)
                .unwrap()
                .unwrap()
                .direction,
            TransactionDirection::Outgoing,
            "{name}: excluded derived-only candidate must not confer ownership"
        );

        // Excluded recordless Reserved and Used deltas against an owned
        // Available row must leave the row Available (separate and same batch).
        let (persister, _dir, _path) = common::fresh_persister();
        register_wallet(&persister, wallet_id, &wallet, base_pools.clone());
        persister
            .store(
                wallet_id,
                PlatformWalletChangeSet {
                    core: Some(CoreChangeSet {
                        credit_key_evidence: vec![DerivedAddressInfo {
                            account_type: owned_account,
                            pool_type: AddressPoolType::External,
                            info: available_info.clone(),
                        }],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        persister
            .store(
                wallet_id,
                PlatformWalletChangeSet {
                    core: Some(CoreChangeSet {
                        reserved_credit_keys: vec![DerivedAddressInfo {
                            account_type: excluded,
                            pool_type: AddressPoolType::External,
                            info: reserved_info.clone(),
                        }],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            read_evidence(&persister),
            ("standard_bip44".to_string(), 0, None),
            "{name}: excluded recordless Reserved delta must leave owned row Available"
        );
        persister
            .store(
                wallet_id,
                PlatformWalletChangeSet {
                    core: Some(CoreChangeSet {
                        addresses_marked_used: vec![DerivedAddressInfo {
                            account_type: excluded,
                            pool_type: AddressPoolType::External,
                            info: shared_info.clone(),
                        }],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            read_evidence(&persister),
            ("standard_bip44".to_string(), 0, None),
            "{name}: excluded recordless Used delta must leave owned row Available"
        );

        let (persister, _dir, _path) = common::fresh_persister();
        register_wallet(&persister, wallet_id, &wallet, base_pools.clone());
        persister
            .store(
                wallet_id,
                PlatformWalletChangeSet {
                    core: Some(CoreChangeSet {
                        credit_key_evidence: vec![DerivedAddressInfo {
                            account_type: owned_account,
                            pool_type: AddressPoolType::External,
                            info: available_info.clone(),
                        }],
                        reserved_credit_keys: vec![DerivedAddressInfo {
                            account_type: excluded,
                            pool_type: AddressPoolType::External,
                            info: reserved_info.clone(),
                        }],
                        addresses_marked_used: vec![DerivedAddressInfo {
                            account_type: excluded,
                            pool_type: AddressPoolType::External,
                            info: shared_info.clone(),
                        }],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            read_evidence(&persister),
            ("standard_bip44".to_string(), 0, None),
            "{name}: same-batch excluded recordless deltas must leave owned row Available"
        );

        // Both write orders and same-batch (excluded first, then owned).
        let orders: [(&str, Vec<CoreChangeSet>); 3] = [
            (
                "excluded_then_owned",
                vec![make_cs(excluded, true), make_cs(owned_account, true)],
            ),
            (
                "owned_then_excluded",
                vec![make_cs(owned_account, true), make_cs(excluded, true)],
            ),
            (
                "same_batch_excluded_first",
                vec![CoreChangeSet {
                    records: vec![lock.clone()],
                    addresses_marked_used: vec![
                        DerivedAddressInfo {
                            account_type: excluded,
                            pool_type: AddressPoolType::External,
                            info: shared_info.clone(),
                        },
                        DerivedAddressInfo {
                            account_type: owned_account,
                            pool_type: AddressPoolType::External,
                            info: shared_info.clone(),
                        },
                    ],
                    ..Default::default()
                }],
            ),
        ];
        for (order, batches) in orders {
            let (persister, _dir, _path) = common::fresh_persister();
            register_wallet(&persister, wallet_id, &wallet, base_pools.clone());
            for core in batches {
                persister
                    .store(
                        wallet_id,
                        PlatformWalletChangeSet {
                            core: Some(core),
                            ..Default::default()
                        },
                    )
                    .unwrap();
            }
            let stored_account: String = persister
                .lock_conn_for_test()
                .query_row(
                    "SELECT account_type FROM core_credit_key_evidence \
                     WHERE wallet_id = ?1 AND script_pubkey = ?2",
                    params![
                        wallet_id.as_slice(),
                        shared_info.address.script_pubkey().as_bytes()
                    ],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(
                stored_account, "standard_bip44",
                "{name}/{order}: evidence row must belong to wallet-owned account"
            );
            assert_eq!(
                persister
                    .get_core_tx_record(wallet_id, &lock.txid)
                    .unwrap()
                    .unwrap()
                    .direction,
                TransactionDirection::Internal,
                "{name}/{order}: wallet-owned evidence must classify lock Internal"
            );
        }
    }
}

/// Across batch folding, SQL upsert, recordless upgrades, and pool restore,
/// two `Reserved` observations must always keep the later `reserved_at`
/// regardless of arrival order, and clockless `at = 0` must never beat a
/// non-zero timestamp.
#[test]
fn should_keep_later_reservation_timestamp_across_fold_upsert_upgrade_and_restore() {
    let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = wm
        .create_wallet_from_mnemonic(TEST_MNEMONIC, 0, WalletAccountCreationOptions::Default)
        .unwrap();
    let wallet = wm.get_wallet(&wallet_id).unwrap().clone();
    let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
    let base_pools = snapshot_pools(info);

    let reg = info
        .core_wallet
        .accounts
        .identity_registration
        .as_mut()
        .unwrap();
    let reg_xpub = wallet
        .accounts
        .identity_registration
        .as_ref()
        .unwrap()
        .account_xpub;
    for _ in 0..5 {
        let addr = reg.next_address(Some(&reg_xpub)).unwrap();
        reg.mark_address_used(&addr);
    }
    let reg_pool = &reg.managed_account_type().address_pools()[0];
    let pool_type = reg_pool.pool_type();
    let base_key = reg_pool.addresses()[&2].clone();

    let key_at = |at: u64| {
        let mut k = base_key.clone();
        k.state = AddressState::Reserved { at };
        DerivedAddressInfo {
            account_type: AccountType::IdentityRegistration,
            pool_type,
            info: k,
        }
    };

    let read_reserved_at = |persister: &SqlitePersister| -> Option<i64> {
        persister
            .lock_conn_for_test()
            .query_row(
                "SELECT reserved_at FROM core_credit_key_evidence \
                 WHERE wallet_id = ?1 AND script_pubkey = ?2",
                params![
                    wallet_id.as_slice(),
                    base_key.address.script_pubkey().as_bytes()
                ],
                |r| r.get(0),
            )
            .unwrap()
    };

    for (first, second, expected) in [
        (10u64, 20u64, 20u64),
        (20, 10, 20),
        (0, 20, 20),
        (20, 0, 20),
    ] {
        // 1. Batch folding within one changeset.
        let (persister, _dir, _path) = common::fresh_persister();
        register_wallet(&persister, wallet_id, &wallet, base_pools.clone());
        persister
            .store(
                wallet_id,
                PlatformWalletChangeSet {
                    core: Some(CoreChangeSet {
                        credit_key_evidence: vec![key_at(first), key_at(second)],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            read_reserved_at(&persister),
            Some(expected as i64),
            "batch fold ({first}, {second})"
        );

        // 2. SQL upsert across two separate changesets.
        let (persister, _dir, _path) = common::fresh_persister();
        register_wallet(&persister, wallet_id, &wallet, base_pools.clone());
        for at in [first, second] {
            persister
                .store(
                    wallet_id,
                    PlatformWalletChangeSet {
                        core: Some(CoreChangeSet {
                            credit_key_evidence: vec![key_at(at)],
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        assert_eq!(
            read_reserved_at(&persister),
            Some(expected as i64),
            "SQL upsert ({first}, {second})"
        );

        // 3. Recordless reserved upgrade onto an existing reserved row.
        let (persister, _dir, _path) = common::fresh_persister();
        register_wallet(&persister, wallet_id, &wallet, base_pools.clone());
        persister
            .store(
                wallet_id,
                PlatformWalletChangeSet {
                    core: Some(CoreChangeSet {
                        credit_key_evidence: vec![key_at(first)],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        persister
            .store(
                wallet_id,
                PlatformWalletChangeSet {
                    core: Some(CoreChangeSet {
                        reserved_credit_keys: vec![key_at(second)],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            read_reserved_at(&persister),
            Some(expected as i64),
            "recordless upgrade ({first}, {second})"
        );

        // 4. Restore overlay when core_address_pool and core_credit_key_evidence
        //    both hold Reserved timestamps for the same key.
        let (persister, _dir, path) = common::fresh_persister();
        register_wallet(&persister, wallet_id, &wallet, base_pools.clone());
        let mut pool_key = base_key.clone();
        pool_key.state = AddressState::Reserved { at: first };
        persister
            .store(
                wallet_id,
                PlatformWalletChangeSet {
                    account_address_pools: vec![AccountAddressPoolEntry {
                        account_type: AccountType::IdentityRegistration,
                        pool_type,
                        addresses: vec![pool_key],
                    }],
                    core: Some(CoreChangeSet {
                        credit_key_evidence: vec![key_at(second)],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        drop(persister);

        let reopened = SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap();
        let loaded = reopened.load().unwrap();
        let restored = &loaded.wallets[&wallet_id]
            .wallet_info
            .accounts
            .identity_registration
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0];
        assert_eq!(
            restored.addresses()[&2].state,
            AddressState::Reserved { at: expected },
            "restore overlay (pool={first}, evidence={second})"
        );
    }
}
