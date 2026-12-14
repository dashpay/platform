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
    TxMerkleNode, TxOut, Txid,
};
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::prelude::AssetLockProof;
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::address_pool::{AddressState, PublicKeyType};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::{
    InputDetail, OutputDetail, OutputRole, TransactionDirection, TransactionRecord,
};
use key_wallet::transaction_checking::{DerivedAddressInfo, TransactionContext, TransactionType};
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::managed_wallet_info::{ManagedAccountOperations, ManagedWalletInfo};
use key_wallet::{AddressInfo, Wallet};
use platform_wallet::changeset::{
    spawn_wallet_event_adapter, AccountAddressPoolEntry, AccountRegistrationEntry,
    AssetLockChangeSet, AssetLockEntry, ClientStartState, CoreChangeSet, PersistenceError,
    PlatformWalletChangeSet, PlatformWalletPersistence, WalletMetadataEntry,
};
use platform_wallet::events::EventHandler;
use platform_wallet::key_wallet_manager::{
    DerivedAddress, WalletEvent, WalletInterface, WalletManager,
};
use platform_wallet::test_support::core_fixtures::{foreign_address, outside, pay, spend_of};
use platform_wallet::wallet::asset_lock::tracked::AssetLockStatus;
use platform_wallet::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use platform_wallet::{PlatformEventHandler, PlatformWalletManager};
use platform_wallet_storage::sqlite::migrations;
use platform_wallet_storage::sqlite::schema::versions::{self, Domain};
use platform_wallet_storage::sqlite::schema::{asset_locks, blob, core_state};
use platform_wallet_storage::{LoadCtx, LoadPolicy, SqlitePersister, SqlitePersisterConfig};
use rusqlite::{params, Connection};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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
    assert!(
        pool_rows(&fixture.persister) > fixture.initial_pool_rows,
        "new credit-key evidence must persist with its record"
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
    assert!(!persister.last_load_degradation().degraded);
    let deep_index: u32 = persister
        .lock_conn_for_test()
        .query_row(
            "SELECT MAX(address_index) FROM core_address_pool \
             WHERE wallet_id = ?1 AND account_type = 'identity_registration' AND used = 1",
            params![wallet_id.as_slice()],
            |row| row.get(0),
        )
        .unwrap();
    assert!(deep_index >= 5, "fixture must persist a deep sparse key");
    let slice = &loaded.wallets[&wallet_id];
    let reg_pool = &slice
        .wallet_info
        .accounts
        .identity_registration
        .as_ref()
        .unwrap()
        .managed_account_type()
        .address_pools()[0];
    assert_eq!(
        reg_pool.highest_generated(),
        Some(4),
        "unconfirmed sparse credit evidence must not derive intermediate keys into the issuance pool"
    );
    assert_eq!(
        slice
            .funding_issuance_floors
            .get(&AccountType::IdentityRegistration),
        Some(&deep_index),
        "unreached sparse used key must guard issuance up through its index"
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

/// Build a wallet-funded legacy `Internal` asset-lock record with arbitrary
/// credit outputs and an optional external regular output.
fn legacy_internal_multi_credit_lock_record(
    input_seed: u8,
    credit_outputs: Vec<TxOut>,
    external_output: Option<TxOut>,
) -> TransactionRecord {
    let funding_addr = foreign_address(1);
    let change_addr = foreign_address(2);
    let total_credit: u64 = credit_outputs.iter().map(|output| output.value).sum();
    let external_value = external_output.as_ref().map_or(0, |output| output.value);
    let fee = 1_000;
    let funding_value = 100_000;
    let change_value = funding_value - total_credit - external_value - fee;

    let mut outputs = vec![
        TxOut {
            value: total_credit,
            script_pubkey: ScriptBuf::new_op_return(&[]),
        },
        pay(change_value, &change_addr),
    ];
    let mut output_details = vec![
        OutputDetail {
            index: 0,
            role: OutputRole::Unspendable,
            address: None,
            value: total_credit,
        },
        OutputDetail {
            index: 1,
            role: OutputRole::Change,
            address: Some(change_addr),
            value: change_value,
        },
    ];
    if let Some(ext) = external_output {
        let ext_addr = Address::from_script(&ext.script_pubkey, Network::Testnet).ok();
        output_details.push(OutputDetail {
            index: 2,
            role: OutputRole::Sent,
            address: ext_addr,
            value: ext.value,
        });
        outputs.push(ext);
    }
    let mut tx = spend_of(&[outside(input_seed)], outputs);
    tx.version = 3;
    tx.special_transaction_payload = Some(TransactionPayload::AssetLockPayloadType(
        AssetLockPayload::new(credit_outputs),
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
            value: funding_value,
            address: funding_addr,
        }],
        output_details,
        change_value as i64 - funding_value as i64,
    )
}

/// Build a wallet-funded single-credit legacy `Internal` asset-lock record.
fn legacy_internal_asset_lock_record(
    input_seed: u8,
    credit_address: &Address,
) -> TransactionRecord {
    legacy_internal_multi_credit_lock_record(input_seed, vec![pay(60_000, credit_address)], None)
}

fn insert_core_tx_row(conn: &Connection, wallet_id: &[u8; 32], record: &TransactionRecord) {
    let bytes = blob::encode(record).unwrap();
    conn.execute(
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
        insert_core_tx_row(&upgraded, &wallet_id, record);
    }

    migrations::run(&mut upgraded).unwrap();

    let version: i64 = upgraded
        .query_row(
            "SELECT MAX(version) FROM refinery_schema_history",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(version, 26, "upgrade from V025 must apply V026");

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

fn seed_v025_file_db(wallets: &[[u8; 32]]) -> (tempfile::TempDir, std::path::PathBuf, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wallet.db");
    let mut conn = Connection::open(&path).unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    migrations::runner()
        .set_target(refinery::Target::Version(25))
        .run(&mut conn)
        .unwrap();
    for wallet_id in wallets {
        conn.execute(
            "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, 'testnet', 0)",
            params![wallet_id.as_slice()],
        )
        .unwrap();
    }
    (dir, path, conn)
}

fn chain_proof(out_point: OutPoint) -> Option<AssetLockProof> {
    Some(AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: 200,
        out_point,
    }))
}

fn restored_asset_lock_entry(record: &TransactionRecord, credit_index: u32) -> AssetLockEntry {
    let out_point = OutPoint::new(record.txid, credit_index);
    let Some(TransactionPayload::AssetLockPayloadType(payload)) =
        &record.transaction.special_transaction_payload
    else {
        panic!("expected asset lock payload");
    };
    let credit = &payload.credit_outputs[credit_index as usize];
    AssetLockEntry {
        out_point,
        transaction: record.transaction.clone(),
        account_index: 0,
        funding_type: AssetLockFundingType::IdentityRegistration,
        identity_index: 0,
        amount_duffs: credit.value,
        status: AssetLockStatus::RecoveredFromChain,
        proof: chain_proof(out_point),
        operation_id: None,
        shielded_recipient: None,
    }
}

fn insert_asset_lock_entry(conn: &mut Connection, wallet_id: &[u8; 32], entry: &AssetLockEntry) {
    let mut cs = AssetLockChangeSet::default();
    cs.asset_locks.insert(entry.out_point, entry.clone());
    let tx = conn.transaction().unwrap();
    asset_locks::apply(&tx, wallet_id, &cs).unwrap();
    tx.commit().unwrap();
}

fn insert_raw_asset_lock_row(
    conn: &Connection,
    wallet_id: &[u8; 32],
    out_point: OutPoint,
    status: &str,
    lifecycle_blob: &[u8],
) {
    let pk_outpoint = blob::encode_outpoint(&out_point).unwrap();
    conn.execute(
        "INSERT INTO asset_locks \
             (wallet_id, outpoint, status, account_index, identity_index, amount_duffs, lifecycle_blob) \
         VALUES (?1, ?2, ?3, 0, 0, 60000, ?4)",
        params![wallet_id.as_slice(), pk_outpoint, status, lifecycle_blob],
    )
    .unwrap();
}

/// A V025 database carrying a restored own-credit asset lock whose credit key
/// is absent from `core_address_pool` keeps `Internal` across V026 when
/// validated `asset_locks` lifecycle rows vouch for every credit output; an
/// external regular output still keeps direction `Outgoing` via
/// `wallet_accounting`.
#[test]
fn should_preserve_internal_on_v025_to_v026_for_own_asset_lock_evidence_without_pool_rows() {
    let wallet_id = [0x61; 32];
    let (_dir, path, mut conn) = seed_v025_file_db(&[wallet_id]);

    let own_single = legacy_internal_asset_lock_record(31, &foreign_address(61));
    let own_multi = legacy_internal_multi_credit_lock_record(
        32,
        vec![
            pay(25_000, &foreign_address(62)),
            pay(35_000, &foreign_address(63)),
        ],
        None,
    );
    let pool_credit = foreign_address(64);
    let own_pool_and_lifecycle = legacy_internal_multi_credit_lock_record(
        33,
        vec![pay(25_000, &foreign_address(65)), pay(35_000, &pool_credit)],
        None,
    );
    let own_with_external = legacy_internal_multi_credit_lock_record(
        34,
        vec![pay(50_000, &foreign_address(66))],
        Some(pay(10_000, &foreign_address(67))),
    );

    // Only `pool_credit` is in `core_address_pool`; all other own credits exist
    // only in `asset_locks`, mirroring a pre-V026 restored wallet.
    conn.execute(
        "INSERT INTO core_address_pool \
             (wallet_id, account_type, account_index, pool_type, address_index, script) \
         VALUES (?1, 'identity_registration', 0, 2, 0, ?2)",
        params![wallet_id.as_slice(), pool_credit.script_pubkey().as_bytes()],
    )
    .unwrap();

    for record in [
        &own_single,
        &own_multi,
        &own_pool_and_lifecycle,
        &own_with_external,
    ] {
        insert_core_tx_row(&conn, &wallet_id, record);
    }
    for entry in [
        restored_asset_lock_entry(&own_single, 0),
        restored_asset_lock_entry(&own_multi, 0),
        restored_asset_lock_entry(&own_multi, 1),
        restored_asset_lock_entry(&own_pool_and_lifecycle, 0),
        restored_asset_lock_entry(&own_with_external, 0),
    ] {
        insert_asset_lock_entry(&mut conn, &wallet_id, &entry);
    }
    drop(conn);

    // Upgrade via the public `SqlitePersister::open` entrypoint.
    let persister = SqlitePersister::open(SqlitePersisterConfig::new(path)).unwrap();

    for (label, txid, expected_direction) in [
        (
            "single-credit restored own lock must stay Internal",
            own_single.txid,
            TransactionDirection::Internal,
        ),
        (
            "multi-credit restored own lock with every index tracked must stay Internal",
            own_multi.txid,
            TransactionDirection::Internal,
        ),
        (
            "lock with credits covered across pool + asset_locks must stay Internal",
            own_pool_and_lifecycle.txid,
            TransactionDirection::Internal,
        ),
        (
            "own credit plus external regular output must still be Outgoing via wallet_accounting",
            own_with_external.txid,
            TransactionDirection::Outgoing,
        ),
    ] {
        let row = persister
            .get_core_tx_record(wallet_id, &txid)
            .unwrap()
            .unwrap();
        assert_eq!(
            (row.direction, row.net_amount),
            (expected_direction, -61_000),
            "{label}"
        );
    }
}

/// On V025 -> V026 migration via the public entrypoint, mixed own/foreign
/// credits, unrelated locks, invalid `asset_locks` rows (mismatched outpoint,
/// transaction, amount, index, status, proof, or corrupt/oversized blob), and
/// another wallet's valid `asset_locks` row must never classify a lock as
/// `Internal`.
#[test]
fn should_reclassify_v025_mixed_invalid_and_wrong_wallet_asset_lock_evidence_as_outgoing() {
    let wallet_a = [0x71; 32];
    let wallet_b = [0x72; 32];
    let (_dir, path, mut conn) = seed_v025_file_db(&[wallet_a, wallet_b]);

    // 1. Mixed own/foreign: credit 0 tracked in `asset_locks`, credit 1 foreign.
    let mixed = legacy_internal_multi_credit_lock_record(
        41,
        vec![
            pay(30_000, &foreign_address(71)),
            pay(30_000, &foreign_address(72)),
        ],
        None,
    );
    insert_core_tx_row(&conn, &wallet_a, &mixed);
    insert_asset_lock_entry(&mut conn, &wallet_a, &restored_asset_lock_entry(&mixed, 0));

    // 2. Wrong wallet: wallet_b owns a valid `asset_locks` row for the same txid/vout,
    //    wallet_a does not.
    let wrong_wallet = legacy_internal_asset_lock_record(42, &foreign_address(73));
    insert_core_tx_row(&conn, &wallet_a, &wrong_wallet);
    insert_core_tx_row(&conn, &wallet_b, &wrong_wallet);
    insert_asset_lock_entry(
        &mut conn,
        &wallet_b,
        &restored_asset_lock_entry(&wrong_wallet, 0),
    );

    // 3. Invalid evidence: mismatched `out_point` in blob vs PK.
    let bad_blob_outpoint = legacy_internal_asset_lock_record(43, &foreign_address(74));
    insert_core_tx_row(&conn, &wallet_a, &bad_blob_outpoint);
    {
        let mut entry = restored_asset_lock_entry(&bad_blob_outpoint, 0);
        entry.out_point = OutPoint::new(bad_blob_outpoint.txid, 1);
        let blob_bytes = asset_locks::encode_entry_for_test(&entry).unwrap();
        insert_raw_asset_lock_row(
            &conn,
            &wallet_a,
            OutPoint::new(bad_blob_outpoint.txid, 0),
            "recovered_from_chain",
            &blob_bytes,
        );
    }

    // 4. Invalid evidence: stored transaction in `lifecycle_blob` does not match the record's tx.
    let bad_stored_tx = legacy_internal_asset_lock_record(44, &foreign_address(75));
    insert_core_tx_row(&conn, &wallet_a, &bad_stored_tx);
    {
        let mut entry = restored_asset_lock_entry(&bad_stored_tx, 0);
        entry.transaction = legacy_internal_asset_lock_record(99, &foreign_address(99)).transaction;
        insert_asset_lock_entry(&mut conn, &wallet_a, &entry);
    }

    // 5. Invalid evidence: `amount_duffs` disagrees with credit output value.
    let bad_amount = legacy_internal_asset_lock_record(45, &foreign_address(76));
    insert_core_tx_row(&conn, &wallet_a, &bad_amount);
    {
        let mut entry = restored_asset_lock_entry(&bad_amount, 0);
        entry.amount_duffs = 59_999;
        insert_asset_lock_entry(&mut conn, &wallet_a, &entry);
    }

    // 6. Invalid evidence: corrupt non-decodable `lifecycle_blob`.
    let corrupt_blob = legacy_internal_asset_lock_record(46, &foreign_address(77));
    insert_core_tx_row(&conn, &wallet_a, &corrupt_blob);
    insert_raw_asset_lock_row(
        &conn,
        &wallet_a,
        OutPoint::new(corrupt_blob.txid, 0),
        "recovered_from_chain",
        &[0xDE, 0xAD, 0xBE, 0xEF],
    );

    // 7. Invalid evidence: out-of-range payload index (`vout = 1` on a 1-credit lock).
    let wrong_index = legacy_internal_asset_lock_record(47, &foreign_address(78));
    insert_core_tx_row(&conn, &wallet_a, &wrong_index);
    {
        let mut entry = restored_asset_lock_entry(&wrong_index, 0);
        entry.out_point = OutPoint::new(wrong_index.txid, 1);
        entry.proof = chain_proof(entry.out_point);
        insert_asset_lock_entry(&mut conn, &wallet_a, &entry);
    }

    // 8. Invalid evidence: typed `status` column disagrees with `lifecycle_blob` status.
    let bad_status = legacy_internal_asset_lock_record(48, &foreign_address(79));
    insert_core_tx_row(&conn, &wallet_a, &bad_status);
    {
        let entry = restored_asset_lock_entry(&bad_status, 0);
        let blob_bytes = asset_locks::encode_entry_for_test(&entry).unwrap();
        insert_raw_asset_lock_row(&conn, &wallet_a, entry.out_point, "built", &blob_bytes);
    }

    // 9. Invalid evidence: proof outpoint disagrees with row outpoint.
    let bad_proof = legacy_internal_asset_lock_record(49, &foreign_address(80));
    insert_core_tx_row(&conn, &wallet_a, &bad_proof);
    {
        let mut entry = restored_asset_lock_entry(&bad_proof, 0);
        entry.proof = chain_proof(OutPoint::new(bad_proof.txid, 1));
        insert_asset_lock_entry(&mut conn, &wallet_a, &entry);
    }

    // 10. Invalid evidence: oversized `lifecycle_blob` past `SQLITE_LIMIT_LENGTH`.
    let oversize_blob = legacy_internal_asset_lock_record(50, &foreign_address(81));
    insert_core_tx_row(&conn, &wallet_a, &oversize_blob);
    {
        let pk_outpoint = blob::encode_outpoint(&OutPoint::new(oversize_blob.txid, 0)).unwrap();
        let huge = (platform_wallet_storage::SIZE_LIMIT_BYTES * 2 + 1) as i64;
        conn.execute(
            "INSERT INTO asset_locks \
                 (wallet_id, outpoint, status, account_index, identity_index, amount_duffs, lifecycle_blob) \
             VALUES (?1, ?2, 'recovered_from_chain', 0, 0, 60000, zeroblob(?3))",
            params![wallet_a.as_slice(), pk_outpoint, huge],
        )
        .unwrap();
    }

    // 11. Unrelated lock: wallet_a tracks `mixed` credit 0 on `foreign_address(71)`,
    //     but has no `asset_locks` row for this separate txid paying the same address.
    let unrelated_lock = legacy_internal_asset_lock_record(51, &foreign_address(71));
    insert_core_tx_row(&conn, &wallet_a, &unrelated_lock);

    drop(conn);

    // Upgrade via the public `SqlitePersister::open` entrypoint (enforces
    // `SQLITE_LIMIT_LENGTH = 2 * SIZE_LIMIT_BYTES` and runs V026 in Strict mode).
    let persister = SqlitePersister::open(SqlitePersisterConfig::new(path)).unwrap();

    for (label, txid) in [
        ("mixed own/foreign credits", mixed.txid),
        ("wrong wallet asset lock", wrong_wallet.txid),
        ("mismatched blob outpoint", bad_blob_outpoint.txid),
        ("mismatched stored transaction", bad_stored_tx.txid),
        ("mismatched amount_duffs", bad_amount.txid),
        ("corrupt lifecycle_blob", corrupt_blob.txid),
        ("out-of-range payload index", wrong_index.txid),
        ("mismatched status column", bad_status.txid),
        ("mismatched proof outpoint", bad_proof.txid),
        ("oversize lifecycle_blob", oversize_blob.txid),
        ("unrelated asset lock on same script", unrelated_lock.txid),
    ] {
        let row = persister
            .get_core_tx_record(wallet_a, &txid)
            .unwrap()
            .unwrap();
        assert_eq!(
            (row.direction, row.net_amount),
            (TransactionDirection::Outgoing, -61_000),
            "{label}: must be reclassified as Outgoing"
        );
    }

    // Wallet B's own record with its own valid `asset_locks` row stays Internal.
    let wallet_b_row = persister
        .get_core_tx_record(wallet_b, &wrong_wallet.txid)
        .unwrap()
        .unwrap();
    assert_eq!(
        (wallet_b_row.direction, wallet_b_row.net_amount),
        (TransactionDirection::Internal, -61_000),
        "owning wallet's own asset lock must remain Internal"
    );
}

/// A recovered own asset-lock lifecycle entry without a `core_address_pool`
/// row must classify the lock as `Internal` regardless of persistence order:
/// atomic same-changeset, lock-first, or history-first followed by the lock
/// and a store reopen (bumping `Domain::Core` revision while leaving foreign
/// and unrelated same-script locks `Outgoing`).
#[test]
fn should_classify_same_changeset_recovered_asset_lock_history_as_internal_without_pool_row() {
    let atomic_wallet = [0x81; 32];
    let staged_wallet = [0x82; 32];
    let history_first_wallet = [0x83; 32];
    let (persister, _dir, path) = common::fresh_persister();

    let own_credit = foreign_address(91);
    let own_record = legacy_internal_asset_lock_record(61, &own_credit);
    let own_entry = restored_asset_lock_entry(&own_record, 0);
    let foreign_record = legacy_internal_asset_lock_record(62, &foreign_address(92));
    let unrelated_record = legacy_internal_asset_lock_record(63, &own_credit);
    let records = vec![
        own_record.clone(),
        foreign_record.clone(),
        unrelated_record.clone(),
    ];
    let mut own_locks = AssetLockChangeSet::default();
    own_locks
        .asset_locks
        .insert(own_entry.out_point, own_entry.clone());
    let wallet_meta = || {
        Some(WalletMetadataEntry {
            network: Network::Testnet,
            wallet_group_id: [0; 32],
            birth_height: 0,
        })
    };

    persister
        .store(
            atomic_wallet,
            PlatformWalletChangeSet {
                wallet_metadata: wallet_meta(),
                asset_locks: Some(own_locks.clone()),
                core: Some(CoreChangeSet {
                    records: records.clone(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();

    // Baseline: identical inputs persisted across two commits (lifecycle first,
    // history second) without any `core_address_pool` row.
    persister
        .store(
            staged_wallet,
            PlatformWalletChangeSet {
                wallet_metadata: wallet_meta(),
                asset_locks: Some(own_locks.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    persister
        .store(
            staged_wallet,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    records: records.clone(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();

    // History-first: records land before lifecycle evidence, then the lock
    // arrives alone without any `core` payload.
    persister
        .store(
            history_first_wallet,
            PlatformWalletChangeSet {
                wallet_metadata: wallet_meta(),
                core: Some(CoreChangeSet {
                    records,
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let read_row = |store: &SqlitePersister, wallet_id: [u8; 32], txid: &Txid| {
        store.get_core_tx_record(wallet_id, txid).unwrap().unwrap()
    };
    let core_seq_before = versions::read_seq(
        &persister.lock_conn_for_test(),
        &history_first_wallet,
        Domain::Core,
    )
    .unwrap();
    assert_eq!(core_seq_before, 1);
    let own_before = read_row(&persister, history_first_wallet, &own_record.txid);
    assert_eq!(
        (own_before.direction, own_before.net_amount),
        (TransactionDirection::Outgoing, -61_000),
        "history-first lock starts Outgoing before lifecycle evidence arrives"
    );
    let foreign_blob_before = blob::encode(&read_row(
        &persister,
        history_first_wallet,
        &foreign_record.txid,
    ))
    .unwrap();
    let unrelated_blob_before = blob::encode(&read_row(
        &persister,
        history_first_wallet,
        &unrelated_record.txid,
    ))
    .unwrap();

    persister
        .store(
            history_first_wallet,
            PlatformWalletChangeSet {
                asset_locks: Some(own_locks),
                ..Default::default()
            },
        )
        .unwrap();

    assert_eq!(pool_rows(&persister), 0, "test must have no pool rows");
    for wallet_id in [atomic_wallet, history_first_wallet] {
        assert_eq!(
            persister
                .asset_lock_status(&wallet_id, &own_entry.out_point)
                .unwrap(),
            Some(AssetLockStatus::RecoveredFromChain)
        );
    }

    let staged_own_blob =
        blob::encode(&read_row(&persister, staged_wallet, &own_record.txid)).unwrap();
    let atomic_own = read_row(&persister, atomic_wallet, &own_record.txid);
    assert_eq!(
        (atomic_own.direction, atomic_own.net_amount),
        (TransactionDirection::Internal, -61_000),
        "same-changeset recovered own asset lock must stay Internal without pool rows"
    );
    assert_eq!(
        blob::encode(&atomic_own).unwrap(),
        staged_own_blob,
        "atomic same-changeset apply must match pre-persisted lifecycle evidence"
    );
    for (label, txid) in [
        ("atomic foreign", foreign_record.txid),
        ("atomic unrelated same-script", unrelated_record.txid),
    ] {
        let row = read_row(&persister, atomic_wallet, &txid);
        assert_eq!(
            (row.direction, row.net_amount),
            (TransactionDirection::Outgoing, -61_000),
            "{label}: must classify as Outgoing"
        );
    }

    let core_seq_after = versions::read_seq(
        &persister.lock_conn_for_test(),
        &history_first_wallet,
        Domain::Core,
    )
    .unwrap();
    assert!(
        core_seq_after > core_seq_before,
        "reclassifying history-first lock must bump Domain::Core revision ({core_seq_before} -> {core_seq_after})"
    );

    let assert_history_first = |store: &SqlitePersister, phase: &str| {
        let own = read_row(store, history_first_wallet, &own_record.txid);
        assert_eq!(
            (own.direction, own.net_amount),
            (TransactionDirection::Internal, -61_000),
            "{phase}: history-first own lock must be Internal"
        );
        assert_eq!(
            blob::encode(&own).unwrap(),
            staged_own_blob,
            "{phase}: history-first own lock must match pre-persisted lifecycle baseline"
        );
        assert_eq!(
            versions::read_seq(
                &store.lock_conn_for_test(),
                &history_first_wallet,
                Domain::Core,
            )
            .unwrap(),
            core_seq_after,
            "{phase}: Domain::Core revision must reflect the reclassification"
        );
        for (label, txid, before) in [
            ("foreign", foreign_record.txid, &foreign_blob_before),
            (
                "unrelated same-script",
                unrelated_record.txid,
                &unrelated_blob_before,
            ),
        ] {
            let row = read_row(store, history_first_wallet, &txid);
            assert_eq!(
                (row.direction, row.net_amount),
                (TransactionDirection::Outgoing, -61_000),
                "{phase} {label}: must remain Outgoing"
            );
            assert_eq!(
                blob::encode(&row).unwrap(),
                *before,
                "{phase} {label}: row must remain unaffected"
            );
        }
    };
    assert_history_first(&persister, "after lock");

    drop(persister);
    let reopened = SqlitePersister::open(SqlitePersisterConfig::new(path)).unwrap();
    reopened.load().unwrap();
    assert_history_first(&reopened, "after reopen");
}

struct NoopHandler;
impl EventHandler for NoopHandler {}
impl PlatformEventHandler for NoopHandler {}

/// Captures each live `CoreChangeSet` emitted by `spawn_wallet_event_adapter`
/// before forwarding the write to an optional backing `SqlitePersister`.
struct CapturingPersister {
    inner: Option<Arc<SqlitePersister>>,
    captured: Mutex<BTreeMap<WalletId, Vec<TransactionRecord>>>,
}

impl CapturingPersister {
    fn wrapping(inner: Option<Arc<SqlitePersister>>) -> Self {
        Self {
            inner,
            captured: Mutex::new(BTreeMap::new()),
        }
    }

    fn captured_record(&self, wallet_id: WalletId, txid: &Txid) -> TransactionRecord {
        self.captured
            .lock()
            .unwrap()
            .get(&wallet_id)
            .and_then(|rows| rows.iter().rev().find(|row| row.txid == *txid))
            .cloned()
            .expect("expected live core record for txid")
    }
}

impl PlatformWalletPersistence for CapturingPersister {
    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if let Some(core) = &changeset.core {
            self.captured
                .lock()
                .unwrap()
                .entry(wallet_id)
                .or_default()
                .extend(core.records.clone());
        }
        if let Some(inner) = &self.inner {
            inner.store(wallet_id, changeset)?;
        }
        Ok(())
    }

    fn flush(&self, wallet_id: WalletId) -> Result<(), PersistenceError> {
        if let Some(inner) = &self.inner {
            inner.flush(wallet_id)?;
        }
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        match &self.inner {
            Some(inner) => inner.load(),
            None => Ok(ClientStartState::default()),
        }
    }
}

fn register_empty_wallet(persister: &SqlitePersister, wallet: &Wallet) -> WalletId {
    let wallet_id = wallet.compute_wallet_id();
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
                ..Default::default()
            },
        )
        .unwrap();
    persister.flush(wallet_id).unwrap();
    wallet_id
}

async fn emit_block_rescan(
    manager: &Manager,
    persister: &Arc<CapturingPersister>,
    events: Vec<WalletEvent>,
) {
    let (sender, receiver) = mpsc::unbounded_channel();
    for event in events {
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

async fn hydrated_manager(
    persister: Arc<SqlitePersister>,
) -> PlatformWalletManager<SqlitePersister> {
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .unwrap(),
    );
    let manager = PlatformWalletManager::new(sdk, persister, Arc::new(NoopHandler));
    manager.load_from_persistor().await.unwrap();
    manager
}

async fn tracked_asset_lock_outpoints(
    manager: &PlatformWalletManager<SqlitePersister>,
    wallet_id: &WalletId,
) -> BTreeSet<OutPoint> {
    let wm = manager.wallet_manager_arc();
    let guard = wm.read().await;
    guard
        .get_wallet_info(wallet_id)
        .map(|info| info.tracked_asset_locks.keys().copied().collect())
        .unwrap_or_default()
}

/// Consuming a recovered own asset lock without a credit-key pool row,
/// restarting from SQLite, and rescanning a `BlockProcessed` event must keep
/// the same `(Internal, -61_000)` accounting on both the live changeset and
/// SQLite without resurrecting a spendable/recoverable lock, while preserving
/// cross-wallet, cross-index, same-script, and typed-column / recovery-drift
/// exclusions.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_preserve_consumed_credit_ownership_and_exclude_drifted_locks_across_restart_and_rescan(
) {
    let (persister, _dir, path) = common::fresh_persister();
    let wallet_a_keys =
        Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
    let wallet_b_keys =
        Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
    let wallet_a = register_empty_wallet(&persister, &wallet_a_keys);
    let wallet_b = register_empty_wallet(&persister, &wallet_b_keys);

    let own_credit = foreign_address(101);
    let consumed_own = legacy_internal_asset_lock_record(71, &own_credit);
    let mixed_consumed = legacy_internal_multi_credit_lock_record(
        72,
        vec![pay(30_000, &own_credit), pay(30_000, &foreign_address(102))],
        None,
    );
    let same_script_unrelated = legacy_internal_asset_lock_record(73, &own_credit);
    let drifted_amount = legacy_internal_asset_lock_record(74, &foreign_address(103));
    let drifted_identity = legacy_internal_asset_lock_record(75, &foreign_address(104));

    let own_entry = restored_asset_lock_entry(&consumed_own, 0);
    let mixed_entry = restored_asset_lock_entry(&mixed_consumed, 0);
    let drifted_amount_entry = restored_asset_lock_entry(&drifted_amount, 0);
    let drifted_identity_entry = restored_asset_lock_entry(&drifted_identity, 0);

    // Initial recovered state: no credit-key pool rows exist in `core_address_pool`.
    let mut initial_locks = AssetLockChangeSet::default();
    for entry in [
        &own_entry,
        &mixed_entry,
        &drifted_amount_entry,
        &drifted_identity_entry,
    ] {
        initial_locks
            .asset_locks
            .insert(entry.out_point, entry.clone());
    }
    persister
        .store(
            wallet_a,
            PlatformWalletChangeSet {
                asset_locks: Some(initial_locks),
                core: Some(CoreChangeSet {
                    records: vec![
                        consumed_own.clone(),
                        mixed_consumed.clone(),
                        same_script_unrelated.clone(),
                        drifted_amount.clone(),
                        drifted_identity.clone(),
                    ],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    persister
        .store(
            wallet_b,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    records: vec![consumed_own.clone()],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    persister.flush(wallet_a).unwrap();
    persister.flush(wallet_b).unwrap();
    assert_eq!(pool_rows(&persister), 0, "test must have no pool rows");

    let before_consume = persister
        .get_core_tx_record(wallet_a, &consumed_own.txid)
        .unwrap()
        .unwrap();
    assert_eq!(
        (before_consume.direction, before_consume.net_amount),
        (TransactionDirection::Internal, -61_000)
    );

    // Normal consumption transition: status -> Consumed, proof -> None, operation_id -> None.
    let mut consume_cs = AssetLockChangeSet::default();
    for entry in [&own_entry, &mixed_entry] {
        let mut consumed = entry.clone();
        consumed.status = AssetLockStatus::Consumed;
        consumed.proof = None;
        consumed.operation_id = None;
        consume_cs.asset_locks.insert(consumed.out_point, consumed);
    }
    persister
        .store(
            wallet_a,
            PlatformWalletChangeSet {
                asset_locks: Some(consume_cs),
                ..Default::default()
            },
        )
        .unwrap();
    persister.flush(wallet_a).unwrap();

    // Introduce local metadata drift on two unconsumed rows whose lifecycle
    // blobs still match their indexed credit outputs.
    {
        let conn = persister.lock_conn_for_test();
        let amount_pk = blob::encode_outpoint(&drifted_amount_entry.out_point).unwrap();
        conn.execute(
            "UPDATE asset_locks SET amount_duffs = 59999 WHERE wallet_id = ?1 AND outpoint = ?2",
            params![wallet_a.as_slice(), amount_pk],
        )
        .unwrap();
        let identity_pk = blob::encode_outpoint(&drifted_identity_entry.out_point).unwrap();
        conn.execute(
            "UPDATE asset_locks SET identity_index = 7 WHERE wallet_id = ?1 AND outpoint = ?2",
            params![wallet_a.as_slice(), identity_pk],
        )
        .unwrap();
    }

    // Restart: reopen SQLite and hydrate a fresh PlatformWalletManager.
    drop(persister);
    let reopened = Arc::new(SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap());
    let manager = hydrated_manager(Arc::clone(&reopened)).await;

    // Consumed locks must stay on disk as terminal history, yet NEVER resurrect
    // in the recovery feed or active tracked-lock list.
    assert_eq!(
        reopened
            .asset_lock_status(&wallet_a, &own_entry.out_point)
            .unwrap(),
        Some(AssetLockStatus::Consumed)
    );
    {
        let conn = reopened.lock_conn_for_test();
        let feed = asset_locks::load_unconsumed(&conn, &wallet_a, &LoadCtx::strict()).unwrap();
        let feed_ops: BTreeSet<OutPoint> = feed
            .values()
            .flat_map(|by_op| by_op.keys().copied())
            .collect();
        assert!(
            !feed_ops.contains(&own_entry.out_point),
            "consumed own lock must stay absent from recovery feed"
        );
        assert!(
            !feed_ops.contains(&mixed_entry.out_point),
            "consumed mixed lock must stay absent from recovery feed"
        );
        assert!(
            feed_ops.contains(&drifted_amount_entry.out_point)
                && feed_ops.contains(&drifted_identity_entry.out_point),
            "active recovery feed must still retain unconsumed locks despite typed-column drift"
        );
    }
    let active_ops = tracked_asset_lock_outpoints(&manager, &wallet_a).await;
    assert!(
        !active_ops.contains(&own_entry.out_point) && !active_ops.contains(&mixed_entry.out_point),
        "consumed locks must not resurrect into active tracked_asset_locks"
    );
    assert!(
        active_ops.contains(&drifted_amount_entry.out_point)
            && active_ops.contains(&drifted_identity_entry.out_point),
        "unconsumed drifted locks must remain available to active recovery"
    );

    // BlockProcessed rescan after restart: capture the LIVE emitted CoreChangeSet
    // before SQLite repair and assert live == SQLite across every case.
    let capture = Arc::new(CapturingPersister::wrapping(Some(Arc::clone(&reopened))));
    emit_block_rescan(
        &manager.wallet_manager_arc(),
        &capture,
        vec![
            WalletEvent::BlockProcessed {
                wallet_id: wallet_a,
                height: 201,
                chain_lock: None,
                inserted: vec![
                    consumed_own.clone(),
                    mixed_consumed.clone(),
                    same_script_unrelated.clone(),
                    drifted_amount.clone(),
                    drifted_identity.clone(),
                ],
                updated: vec![],
                matured: vec![],
                balance: Default::default(),
                account_balances: Default::default(),
                addresses_derived: vec![],
                locked_outpoints: vec![],
            },
            WalletEvent::BlockProcessed {
                wallet_id: wallet_b,
                height: 201,
                chain_lock: None,
                inserted: vec![consumed_own.clone()],
                updated: vec![],
                matured: vec![],
                balance: Default::default(),
                account_balances: Default::default(),
                addresses_derived: vec![],
                locked_outpoints: vec![],
            },
        ],
    )
    .await;

    for (label, wid, txid, expected_dir) in [
        (
            "wallet A consumed own lock keeps Internal after restart rescan",
            wallet_a,
            consumed_own.txid,
            TransactionDirection::Internal,
        ),
        (
            "wallet A mixed multi-credit (only index 0 consumed) stays Outgoing",
            wallet_a,
            mixed_consumed.txid,
            TransactionDirection::Outgoing,
        ),
        (
            "wallet A distinct txid on same credit script stays Outgoing",
            wallet_a,
            same_script_unrelated.txid,
            TransactionDirection::Outgoing,
        ),
        (
            "wallet B rescanning wallet A's consumed lock stays Outgoing",
            wallet_b,
            consumed_own.txid,
            TransactionDirection::Outgoing,
        ),
        (
            "wallet A unconsumed lock with conflicting typed amount_duffs is excluded from accounting",
            wallet_a,
            drifted_amount.txid,
            TransactionDirection::Outgoing,
        ),
        (
            "wallet A unconsumed lock with conflicting typed identity_index is excluded from accounting",
            wallet_a,
            drifted_identity.txid,
            TransactionDirection::Outgoing,
        ),
    ] {
        let live = capture.captured_record(wid, &txid);
        assert_eq!(
            (live.direction, live.net_amount),
            (expected_dir, -61_000),
            "live: {label}"
        );
        let stored = reopened.get_core_tx_record(wid, &txid).unwrap().unwrap();
        assert_eq!(
            (stored.direction, stored.net_amount),
            (expected_dir, -61_000),
            "sqlite: {label}"
        );
    }

    // Recovery mode status drift: typed `status` disagrees with `lifecycle_blob`.
    // Recovery restore keeps the lock for active recovery while excluding it
    // from live history accounting (matching SQLite's strict check).
    let status_drifted = legacy_internal_asset_lock_record(76, &foreign_address(105));
    let status_drifted_entry = restored_asset_lock_entry(&status_drifted, 0);
    {
        let conn = reopened.lock_conn_for_test();
        let blob_bytes = asset_locks::encode_entry_for_test(&status_drifted_entry).unwrap();
        insert_raw_asset_lock_row(
            &conn,
            &wallet_a,
            status_drifted_entry.out_point,
            "built",
            &blob_bytes,
        );
    }
    drop(capture);
    drop(manager);
    drop(reopened);

    let recovery = Arc::new(
        SqlitePersister::open(
            SqlitePersisterConfig::new(&path).with_load_policy(LoadPolicy::Recovery),
        )
        .unwrap(),
    );
    let recovery_manager = hydrated_manager(Arc::clone(&recovery)).await;
    let recovery_active_ops = tracked_asset_lock_outpoints(&recovery_manager, &wallet_a).await;
    assert!(
        recovery_active_ops.contains(&status_drifted_entry.out_point),
        "recovery mode must still restore the status-drifted lock for active recovery"
    );
    assert!(
        !recovery_active_ops.contains(&own_entry.out_point),
        "consumed own lock must remain absent from active tracking in recovery mode"
    );
    // Recovery persister is read-only; capture live projection directly.
    let recovery_capture = Arc::new(CapturingPersister::wrapping(None));
    emit_block_rescan(
        &recovery_manager.wallet_manager_arc(),
        &recovery_capture,
        vec![WalletEvent::BlockProcessed {
            wallet_id: wallet_a,
            height: 202,
            chain_lock: None,
            inserted: vec![consumed_own.clone(), status_drifted.clone()],
            updated: vec![],
            matured: vec![],
            balance: Default::default(),
            account_balances: Default::default(),
            addresses_derived: vec![],
            locked_outpoints: vec![],
        }],
    )
    .await;
    let live_recovery_consumed = recovery_capture.captured_record(wallet_a, &consumed_own.txid);
    assert_eq!(
        (
            live_recovery_consumed.direction,
            live_recovery_consumed.net_amount
        ),
        (TransactionDirection::Internal, -61_000),
        "valid consumed lock stays Internal under recovery load"
    );
    let live_recovery_drifted = recovery_capture.captured_record(wallet_a, &status_drifted.txid);
    assert_eq!(
        (
            live_recovery_drifted.direction,
            live_recovery_drifted.net_amount
        ),
        (TransactionDirection::Outgoing, -61_000),
        "status-drifted lock tolerated in recovery must not regain ownership on live rescan"
    );
}

/// Authoritative `Used` flips advance durable `core_address_pool` rows from
/// `Available` or `Reserved` to `Used` (clearing reservations), both when
/// derived and used in the same scan batch and in a later record-free
/// changeset, bumping `Domain::CoreAddressPool` only on real mutations. Old
/// `Available` snapshots never undo `Used`, insert-only evidence and
/// mismatched `Used` flips never overwrite existing rows or reservations, and
/// reopened wallets restore the reuse guard.
#[test]
fn should_advance_funding_keys_to_used_across_same_batch_recordless_and_restore() {
    let (persister, _dir, path) = common::fresh_persister();
    let wallet = Wallet::from_seed_bytes(
        [0x57; 64],
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .unwrap();
    let wallet_id = register_empty_wallet(&persister, &wallet);
    let account_type = AccountType::IdentityRegistration;

    let mut scratch = ManagedWalletInfo::from_wallet(&wallet, 0);
    let key_account = scratch.accounts.identity_registration.as_mut().unwrap();
    let pool_type = {
        let mut pools = key_account.managed_account_type_mut().address_pools_mut();
        let pool = &mut pools[0];
        if pool.addresses().len() < 6 {
            pool.generate_addresses(6, &wallet.key_source_for_account(account_type))
                .unwrap();
        }
        pool.pool_type()
    };
    let keys: Vec<AddressInfo> = {
        let pools = key_account.managed_account_type().address_pools();
        (0..6u32)
            .map(|idx| pools[0].addresses()[&idx].clone())
            .collect()
    };
    let [key_same_batch, key_avail, key_reserved, key_guarded, key_untyped, key_next] =
        keys.as_slice()
    else {
        panic!("expected 6 identity registration keys");
    };

    let to_derived = |info: &AddressInfo| {
        let Some(PublicKeyType::ECDSA(bytes)) = &info.public_key else {
            panic!("expected ECDSA key");
        };
        DerivedAddress {
            account_type,
            pool_type,
            derivation_index: info.index,
            address: info.address.clone(),
            public_key: PublicKey::from_slice(bytes).unwrap(),
        }
    };
    let with_state = |info: &AddressInfo, state: AddressState| {
        let mut copy = info.clone();
        copy.state = state;
        copy
    };
    let row_state = |store: &SqlitePersister,
                     index: u32|
     -> (bool, Option<i64>, Option<Vec<u8>>, Option<i64>) {
        store
            .lock_conn_for_test()
            .query_row(
                "SELECT used, reserved_at, public_key, key_type FROM core_address_pool \
                 WHERE wallet_id = ?1 AND account_type = 'identity_registration' \
                   AND address_index = ?2",
                params![wallet_id.as_slice(), i64::from(index)],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap()
    };
    let pool_seq = |store: &SqlitePersister| {
        versions::read_seq(
            &store.lock_conn_for_test(),
            &wallet_id,
            Domain::CoreAddressPool,
        )
        .unwrap()
    };

    // 1. Same-batch derivation + use: DerivedAddress carries no state while
    //    addresses_marked_used carries the authoritative Used state.
    let seq0 = pool_seq(&persister);
    let same_batch_lock = legacy_internal_asset_lock_record(81, &key_same_batch.address);
    let same_batch_used = DerivedAddressInfo {
        account_type,
        pool_type,
        info: with_state(key_same_batch, AddressState::Used),
    };
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    records: vec![same_batch_lock.clone()],
                    addresses_derived: vec![to_derived(key_same_batch)],
                    addresses_marked_used: vec![same_batch_used.clone()],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let seq1 = pool_seq(&persister);
    assert_eq!(
        seq1,
        seq0 + 1,
        "same-batch insert/use bumps CoreAddressPool"
    );
    let (used, reserved_at, _, _) = row_state(&persister, key_same_batch.index);
    assert_eq!((used, reserved_at), (true, None));

    // Repeat delivery of the same Used flip is a no-op (no spurious revision bump).
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    addresses_marked_used: vec![same_batch_used],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(pool_seq(&persister), seq1);

    // An older Available snapshot (pool snapshot or insert-only derived evidence)
    // must never undo Used.
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                account_address_pools: vec![AccountAddressPoolEntry {
                    account_type,
                    pool_type,
                    addresses: vec![with_state(key_same_batch, AddressState::Available)],
                }],
                core: Some(CoreChangeSet {
                    records: vec![same_batch_lock],
                    addresses_derived: vec![to_derived(key_same_batch)],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let (used, reserved_at, _, _) = row_state(&persister, key_same_batch.index);
    assert_eq!((used, reserved_at), (true, None));

    // 2. Seed durable Available, Reserved, guarded Reserved, and untyped Reserved rows.
    let mut untyped_reserved = with_state(key_untyped, AddressState::Reserved { at: 8888 });
    untyped_reserved.public_key = None;
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                account_address_pools: vec![AccountAddressPoolEntry {
                    account_type,
                    pool_type,
                    addresses: vec![
                        with_state(key_avail, AddressState::Available),
                        with_state(key_reserved, AddressState::Reserved { at: 4321 }),
                        with_state(key_guarded, AddressState::Reserved { at: 7777 }),
                        untyped_reserved,
                    ],
                }],
                ..Default::default()
            },
        )
        .unwrap();
    let seq_seeded = pool_seq(&persister);

    // Insert-only historical evidence must not overwrite an existing reservation
    // or bump CoreAddressPool.
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    records: vec![legacy_internal_asset_lock_record(82, &key_guarded.address)],
                    addresses_derived: vec![to_derived(key_guarded)],
                    reserved_credit_keys: vec![DerivedAddressInfo {
                        account_type,
                        pool_type,
                        info: with_state(key_guarded, AddressState::Reserved { at: 1111 }),
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(pool_seq(&persister), seq_seeded);

    // Mismatched-coordinate, wrong-script, conflicting-key, and non-Used flips
    // in a record-free changeset must neither mutate the stored row nor insert
    // a new row or bump CoreAddressPool.
    let mut wrong_script_used = with_state(key_guarded, AddressState::Used);
    wrong_script_used.address = key_next.address.clone();
    let mut wrong_key_used = with_state(key_guarded, AddressState::Used);
    wrong_key_used.public_key = key_next.public_key.clone();
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    addresses_marked_used: vec![
                        DerivedAddressInfo {
                            account_type,
                            pool_type,
                            info: wrong_script_used,
                        },
                        DerivedAddressInfo {
                            account_type,
                            pool_type,
                            info: wrong_key_used,
                        },
                        DerivedAddressInfo {
                            account_type: AccountType::IdentityTopUpNotBoundToIdentity,
                            pool_type,
                            info: with_state(key_guarded, AddressState::Used),
                        },
                        DerivedAddressInfo {
                            account_type,
                            pool_type,
                            info: with_state(key_guarded, AddressState::Available),
                        },
                    ],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(pool_seq(&persister), seq_seeded);
    assert_eq!(pool_rows(&persister), 5);
    let (used, reserved_at, _, _) = row_state(&persister, key_guarded.index);
    assert_eq!((used, reserved_at), (false, Some(7777)));

    // 3. Later record-free Used flips advance Available and Reserved rows
    //    (clearing reservations) across exact-key and compatible-key matches.
    let mut reserved_untyped_used = with_state(key_reserved, AddressState::Used);
    reserved_untyped_used.public_key = None;
    let recordless_flips = CoreChangeSet {
        addresses_marked_used: vec![
            DerivedAddressInfo {
                account_type,
                pool_type,
                info: with_state(key_avail, AddressState::Used),
            },
            DerivedAddressInfo {
                account_type,
                pool_type,
                info: reserved_untyped_used,
            },
            DerivedAddressInfo {
                account_type,
                pool_type,
                info: with_state(key_untyped, AddressState::Used),
            },
        ],
        ..Default::default()
    };
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(recordless_flips.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    let seq_flipped = pool_seq(&persister);
    assert_eq!(
        seq_flipped,
        seq_seeded + 1,
        "record-free lifecycle flip must bump CoreAddressPool"
    );
    let (avail_used, avail_res, _, _) = row_state(&persister, key_avail.index);
    assert_eq!((avail_used, avail_res), (true, None));
    let (res_used, res_res, res_pk, res_kt) = row_state(&persister, key_reserved.index);
    assert_eq!((res_used, res_res), (true, None));
    assert!(
        res_pk.is_some() && res_kt == Some(0),
        "compatible untyped Used flip must preserve stored typed key"
    );
    let (untyped_used, untyped_res, _, _) = row_state(&persister, key_untyped.index);
    assert_eq!((untyped_used, untyped_res), (true, None));
    let (guard_used, guard_res, _, _) = row_state(&persister, key_guarded.index);
    assert_eq!((guard_used, guard_res), (false, Some(7777)));

    // Repeat delivery of the record-free flips must be idempotent on revision too.
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(recordless_flips),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(pool_seq(&persister), seq_flipped);

    // 4. Reopen and restore: all flipped funding keys reload as Used and are
    //    never handed out again; the untouched reservation reloads intact.
    drop(persister);
    let reopened = SqlitePersister::open(SqlitePersisterConfig::new(path)).unwrap();
    let mut loaded = reopened.load().unwrap();
    let restored_account = loaded
        .wallets
        .get_mut(&wallet_id)
        .unwrap()
        .wallet_info
        .accounts
        .identity_registration
        .as_mut()
        .unwrap();
    {
        let pools = restored_account.managed_account_type().address_pools();
        let restored = pools[0].addresses();
        for idx in [
            key_same_batch.index,
            key_avail.index,
            key_reserved.index,
            key_untyped.index,
        ] {
            assert_eq!(
                restored[&idx].state,
                AddressState::Used,
                "index {idx} must restore as Used"
            );
        }
        assert_eq!(
            restored[&key_guarded.index].state,
            AddressState::Reserved { at: 7777 }
        );
    }
    let xpub = wallet
        .accounts
        .identity_registration
        .as_ref()
        .unwrap()
        .account_xpub;
    assert_eq!(
        restored_account.next_address(Some(&xpub)).unwrap(),
        key_next.address,
        "reopened wallet must skip every Used and Reserved funding key"
    );
}

fn credit_path_index(path: &key_wallet::bip32::DerivationPath) -> u32 {
    use key_wallet::bip32::ChildNumber;
    match path.into_iter().last().copied() {
        Some(cn @ ChildNumber::Normal(_)) => u32::from(cn),
        other => panic!("expected normal child index for credit output path, got {other:?}"),
    }
}

fn make_signed_asset_lock(
    wallet: &Wallet,
    core_wallet: &ManagedWalletInfo,
    funding: (OutPoint, u64),
    lock_amount: u64,
    change_address: &Address,
    credit_address: &Address,
) -> Transaction {
    const FEE: u64 = 1_000;
    let (funding_outpoint, funding_value) = funding;
    let change_value = funding_value - lock_amount - FEE;
    let mut tx = spend_of(
        &[funding_outpoint],
        vec![
            TxOut {
                value: lock_amount,
                script_pubkey: ScriptBuf::new_op_return(&[]),
            },
            pay(change_value, change_address),
        ],
    );
    tx.version = 3;
    tx.special_transaction_payload = Some(TransactionPayload::AssetLockPayloadType(
        AssetLockPayload::new(vec![pay(lock_amount, credit_address)]),
    ));
    authorize_funding_spend(wallet, core_wallet, change_address, &mut tx);
    tx
}

fn snapshot_initial_pools(info: &PlatformWalletInfo) -> Vec<AccountAddressPoolEntry> {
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

fn derive_probe_addresses(
    wallet: &Wallet,
    info: &PlatformWalletInfo,
    account_type: AccountType,
    count: u32,
) -> Vec<Address> {
    let mut pool = info
        .core_wallet
        .accounts
        .all_accounts()
        .into_iter()
        .find(|a| a.managed_account_type().to_account_type() == account_type)
        .expect("account present")
        .managed_account_type()
        .address_pools()[0]
        .clone();
    let existing = pool.addresses().len() as u32;
    if count > existing {
        let key_source = wallet.key_source_for_account(account_type);
        pool.generate_addresses(count - existing, &key_source)
            .unwrap();
    }
    (0..count)
        .map(|idx| pool.addresses()[&idx].address.clone())
        .collect()
}

/// Live-scanning all five initial confirmed `AssetLockAddressTopUp` funding
/// credits and restarting from SQLite must allow the public build path (which
/// uses `next_address(None)`) to select index 5, and after mining tx5 and
/// restarting again, select index 6.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_select_next_asset_lock_address_topup_key_after_confirmed_scan_and_restart() {
    use platform_wallet::test_support::funded_wallet_manager_with_outputs;

    let (persister, _dir, path) = common::fresh_persister();
    let persister = Arc::new(persister);

    let (manager, wallet_id, _generation, signer) =
        funded_wallet_manager_with_outputs(StandardAccountType::BIP44Account, &[10_000]).await;
    let mut events = manager.write().await.take_persistence_receiver().unwrap();

    let (wallet, bip44_address, expected_topup_addresses) = {
        let mut wm = manager.write().await;
        let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();
        let wallet_clone = wallet.clone();
        let bip44_xpub = wallet.accounts.standard_bip44_accounts[&ChildIndex::ZERO].account_xpub;
        let bip44_address = info
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .next_receive_address(Some(&bip44_xpub))
            .unwrap();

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
                    account_address_pools: snapshot_initial_pools(info),
                    ..Default::default()
                },
            )
            .unwrap();

        let addrs = derive_probe_addresses(wallet, info, AccountType::AssetLockAddressTopUp, 7);
        (wallet_clone, bip44_address, addrs)
    };

    // Mine a clean BIP44 funding UTXO (1_000_000 duffs) through the live scan.
    let funding = spend_of(&[outside(41)], vec![pay(1_000_000, &bip44_address)]);
    mine(&manager, wallet_id, funding.clone(), 100).await;
    persist_events(&manager, &persister, &mut events).await;

    // Live-scan five confirmed asset locks consuming all five initial AssetLockAddressTopUp keys (0..=4).
    let mut prev_outpoint = OutPoint::new(funding.txid(), 0);
    let mut prev_value = 1_000_000u64;
    let lock_amount = 60_000u64;
    let mut scanned_txids = Vec::new();
    for (idx, credit_address) in expected_topup_addresses[..5].iter().enumerate() {
        let lock_tx = {
            let wm = manager.read().await;
            make_signed_asset_lock(
                &wallet,
                &wm.get_wallet_info(&wallet_id).unwrap().core_wallet,
                (prev_outpoint, prev_value),
                lock_amount,
                &bip44_address,
                credit_address,
            )
        };
        let txid = lock_tx.txid();
        let change_value = lock_tx.output[1].value;
        mine(&manager, wallet_id, lock_tx, 101 + idx as u32).await;
        persist_events(&manager, &persister, &mut events).await;
        scanned_txids.push(txid);
        prev_outpoint = OutPoint::new(txid, 1);
        prev_value = change_value;
    }
    let expected_remaining_balance = prev_value;
    assert_eq!(expected_remaining_balance, 695_000);

    // Durable pool must have only indices 0..=4 (all Used), and all 5 locks Internal.
    {
        let conn = persister.lock_conn_for_test();
        let mut stmt = conn
            .prepare(
                "SELECT address_index, used, reserved_at FROM core_address_pool \
                 WHERE wallet_id = ?1 AND account_type = 'asset_lock_address_topup' \
                 ORDER BY address_index",
            )
            .unwrap();
        let rows: Vec<(u32, bool, Option<i64>)> = stmt
            .query_map(params![wallet_id.as_slice()], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(rows, (0..5u32).map(|i| (i, true, None)).collect::<Vec<_>>());
    }
    for txid in &scanned_txids {
        let row = persister
            .get_core_tx_record(wallet_id, txid)
            .unwrap()
            .unwrap();
        assert_eq!(
            (row.direction, row.net_amount),
            (TransactionDirection::Internal, -61_000)
        );
    }

    // Restart from SQLite through the production PlatformWalletManager load path.
    drop(events);
    drop(manager);
    drop(persister);

    let reopened = Arc::new(SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap());
    let restarted_manager = hydrated_manager(Arc::clone(&reopened)).await;
    assert!(
        !reopened.last_load_degradation().degraded,
        "restart after confirmed scan must load clean: {:?}",
        reopened.last_load_degradation().by_site
    );

    let platform_wallet = restarted_manager.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        platform_wallet.balance().confirmed(),
        expected_remaining_balance
    );
    assert_eq!(
        platform_wallet.balance().total(),
        expected_remaining_balance
    );

    // Public build selects index 5 with no key source.
    let (built_tx5, built_path5) = platform_wallet
        .asset_locks()
        .build_asset_lock_transaction(
            lock_amount,
            0,
            AssetLockFundingType::AssetLockAddressTopUp,
            0,
            &signer,
        )
        .await
        .expect("public AssetLockAddressTopUp build must select index 5 after confirmed scan and restart");
    assert_eq!(credit_path_index(&built_path5), 5);
    let Some(TransactionPayload::AssetLockPayloadType(payload5)) =
        &built_tx5.special_transaction_payload
    else {
        panic!("expected asset lock payload");
    };
    assert_eq!(
        payload5.credit_outputs[0].script_pubkey,
        expected_topup_addresses[5].script_pubkey()
    );

    // Mine tx5 through the restarted manager, restart again, and confirm index 6 is selected.
    let tx5_id = built_tx5.txid();
    let expected_after_tx5 = built_tx5.output[1].value;
    mine(
        &restarted_manager.wallet_manager_arc(),
        wallet_id,
        built_tx5,
        106,
    )
    .await;
    assert!(restarted_manager.shutdown().await.all_clean());
    drop(platform_wallet);
    drop(restarted_manager);
    drop(reopened);

    let reopened2 = Arc::new(SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap());
    let restarted_manager2 = hydrated_manager(Arc::clone(&reopened2)).await;
    assert!(!reopened2.last_load_degradation().degraded);
    assert_eq!(
        reopened2
            .get_core_tx_record(wallet_id, &tx5_id)
            .unwrap()
            .unwrap()
            .direction,
        TransactionDirection::Internal
    );
    let platform_wallet2 = restarted_manager2.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(platform_wallet2.balance().confirmed(), expected_after_tx5);
    let (built_tx6, built_path6) = platform_wallet2
        .asset_locks()
        .build_asset_lock_transaction(
            lock_amount,
            0,
            AssetLockFundingType::AssetLockAddressTopUp,
            0,
            &signer,
        )
        .await
        .expect("subsequent post-restart build must select index 6 without a key source");
    assert_eq!(credit_path_index(&built_path6), 6);
    let Some(TransactionPayload::AssetLockPayloadType(payload6)) =
        &built_tx6.special_transaction_payload
    else {
        panic!("expected asset lock payload");
    };
    assert_eq!(
        payload6.credit_outputs[0].script_pubkey,
        expected_topup_addresses[6].script_pubkey()
    );
}

/// An old DB with occupied initial keys plus sparse high `Used`/`Reserved`
/// rows must not issue any index beyond the recovery window via either the
/// public builder or direct no-key-source routes, while explicitly
/// authoritative contiguous snapshot entries are preserved and rescanning with
/// genuine confirmations repairs state without re-issuing unknown gaps or
/// sparse `Used`/`Reserved` keys.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_issue_beyond_recovery_window_from_sparse_funding_rows_and_repair_on_confirmed_scan(
) {
    use key_wallet::managed_account::address_pool::AddressPoolType;
    use platform_wallet::test_support::funded_wallet_manager_with_outputs;

    let (persister, _dir, path) = common::fresh_persister();
    let persister = Arc::new(persister);

    let (manager, wallet_id, _generation, signer) =
        funded_wallet_manager_with_outputs(StandardAccountType::BIP44Account, &[10_000]).await;
    let mut events = manager.write().await.take_persistence_receiver().unwrap();

    let derive_infos = |wallet: &Wallet,
                        info: &PlatformWalletInfo,
                        account_type: AccountType,
                        count: u32|
     -> Vec<AddressInfo> {
        let mut pool = info
            .core_wallet
            .accounts
            .all_accounts()
            .into_iter()
            .find(|a| a.managed_account_type().to_account_type() == account_type)
            .expect("account present")
            .managed_account_type()
            .address_pools()[0]
            .clone();
        let existing = pool.addresses().len() as u32;
        if count > existing {
            let key_source = wallet.key_source_for_account(account_type);
            pool.generate_addresses(count - existing, &key_source)
                .unwrap();
        }
        (0..count)
            .map(|idx| pool.addresses()[&idx].clone())
            .collect()
    };
    let with_state = |info: &AddressInfo, state: AddressState| {
        let mut copy = info.clone();
        copy.state = state;
        copy
    };

    let (bip44_address, topup_infos, reg_infos, invite_infos) = {
        let mut wm = manager.write().await;
        let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();
        let bip44_xpub = wallet.accounts.standard_bip44_accounts[&ChildIndex::ZERO].account_xpub;
        let bip44_address = info
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .next_receive_address(Some(&bip44_xpub))
            .unwrap();

        let topup_infos = derive_infos(wallet, info, AccountType::AssetLockAddressTopUp, 11);
        let reg_infos = derive_infos(wallet, info, AccountType::IdentityRegistration, 13);
        let invite_infos = derive_infos(wallet, info, AccountType::IdentityInvitation, 6);

        let mut pools: Vec<AccountAddressPoolEntry> = snapshot_initial_pools(info)
            .into_iter()
            .filter(|entry| {
                !matches!(
                    entry.account_type,
                    AccountType::AssetLockAddressTopUp
                        | AccountType::IdentityRegistration
                        | AccountType::IdentityInvitation
                )
            })
            .collect();
        // Old DB: 0..=4 occupied + sparse Used at 8 (no 5..=7, no chain evidence).
        pools.push(AccountAddressPoolEntry {
            account_type: AccountType::AssetLockAddressTopUp,
            pool_type: AddressPoolType::Absent,
            addresses: vec![
                with_state(&topup_infos[0], AddressState::Used),
                with_state(&topup_infos[1], AddressState::Used),
                with_state(&topup_infos[2], AddressState::Used),
                with_state(&topup_infos[3], AddressState::Reserved { at: 10_003 }),
                with_state(&topup_infos[4], AddressState::Reserved { at: 10_004 }),
                with_state(&topup_infos[8], AddressState::Used),
            ],
        });
        // Old DB: 0..=4 occupied + sparse Reserved at 10 (no 5..=9, no chain evidence).
        pools.push(AccountAddressPoolEntry {
            account_type: AccountType::IdentityRegistration,
            pool_type: AddressPoolType::Absent,
            addresses: vec![
                with_state(&reg_infos[0], AddressState::Used),
                with_state(&reg_infos[1], AddressState::Used),
                with_state(&reg_infos[2], AddressState::Used),
                with_state(&reg_infos[3], AddressState::Used),
                with_state(&reg_infos[4], AddressState::Used),
                with_state(&reg_infos[10], AddressState::Reserved { at: 20_000 }),
            ],
        });
        // Authoritative contiguous snapshot 0..=5 with explicit Available at index 5.
        pools.push(AccountAddressPoolEntry {
            account_type: AccountType::IdentityInvitation,
            pool_type: AddressPoolType::Absent,
            addresses: vec![
                with_state(&invite_infos[0], AddressState::Used),
                with_state(&invite_infos[1], AddressState::Used),
                with_state(&invite_infos[2], AddressState::Used),
                with_state(&invite_infos[3], AddressState::Used),
                with_state(&invite_infos[4], AddressState::Used),
                with_state(&invite_infos[5], AddressState::Available),
            ],
        });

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

        (bip44_address, topup_infos, reg_infos, invite_infos)
    };

    let funding = spend_of(
        &[outside(61)],
        vec![pay(2_000_000, &bip44_address), pay(500_000, &bip44_address)],
    );
    mine(&manager, wallet_id, funding, 200).await;
    persist_events(&manager, &persister, &mut events).await;
    drop(events);
    drop(manager);
    drop(persister);

    let external_lock = |seed: u8, credit_addr: &Address| {
        let mut tx = spend_of(
            &[outside(seed)],
            vec![TxOut {
                value: 60_000,
                script_pubkey: ScriptBuf::new_op_return(&[]),
            }],
        );
        tx.version = 3;
        tx.special_transaction_payload = Some(TransactionPayload::AssetLockPayloadType(
            AssetLockPayload::new(vec![pay(60_000, credit_addr)]),
        ));
        tx
    };

    // 1. No chain evidence: sparse Used (8) and sparse Reserved (10) must not
    //    extend issuance pools past 0..=4; authoritative snapshot (5) stays usable.
    let reopened = Arc::new(SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap());
    let restarted = hydrated_manager(Arc::clone(&reopened)).await;
    assert!(
        !reopened.last_load_degradation().degraded,
        "sparse one-time rows guarded by issuance floor must load clean: {:?}",
        reopened.last_load_degradation().by_site
    );
    {
        let wm_arc = restarted.wallet_manager_arc();
        let mut wm = wm_arc.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        let topup_acct = info
            .core_wallet
            .accounts
            .asset_lock_address_topup
            .as_mut()
            .unwrap();
        assert_eq!(
            topup_acct.managed_account_type().address_pools()[0].highest_generated(),
            Some(4)
        );
        assert!(topup_acct.next_address(None).is_err());

        let reg_acct = info
            .core_wallet
            .accounts
            .identity_registration
            .as_mut()
            .unwrap();
        assert_eq!(
            reg_acct.managed_account_type().address_pools()[0].highest_generated(),
            Some(4)
        );
        assert!(reg_acct.next_address(None).is_err());
    }
    {
        let pw = restarted.get_wallet(&wallet_id).await.unwrap();
        for (label, funding_type) in [
            (
                "sparse Used row at 8 must not unlock index 5",
                AssetLockFundingType::AssetLockAddressTopUp,
            ),
            (
                "sparse Reserved row at 10 must not unlock index 5",
                AssetLockFundingType::IdentityRegistration,
            ),
        ] {
            let err = pw
                .asset_locks()
                .build_asset_lock_transaction(60_000, 0, funding_type, 0, &signer)
                .await
                .expect_err(label);
            assert!(
                err.to_string().contains("No unused addresses available"),
                "{label}: unexpected error {err}"
            );
        }
        let (_inv_tx, inv_path) = pw
            .asset_locks()
            .build_asset_lock_transaction(
                60_000,
                0,
                AssetLockFundingType::IdentityInvitation,
                0,
                &signer,
            )
            .await
            .expect("explicit contiguous snapshot entry at index 5 must remain issuable");
        assert_eq!(credit_path_index(&inv_path), 5);
        assert_eq!(invite_infos[5].index, 5);
    }

    // 2. Rescan genuine confirmed blocks for 0..=4 on both sparse accounts.
    {
        let wm_arc = restarted.wallet_manager_arc();
        for (idx, info) in topup_infos.iter().take(5).enumerate() {
            mine(
                &wm_arc,
                wallet_id,
                external_lock(100 + idx as u8, &info.address),
                210 + idx as u32,
            )
            .await;
        }
        for (idx, info) in reg_infos.iter().take(5).enumerate() {
            mine(
                &wm_arc,
                wallet_id,
                external_lock(110 + idx as u8, &info.address),
                215 + idx as u32,
            )
            .await;
        }
    }
    // Ordinary funded operation on an unrelated family persists its production
    // pool snapshot while sparse accounts still have unproven in-memory holes.
    {
        let pw = restarted.get_wallet(&wallet_id).await.unwrap();
        let err = pw
            .asset_locks()
            .create_funded_asset_lock_proof(
                60_000,
                0,
                AssetLockFundingType::AssetLockShieldedAddressTopUp,
                0,
                &signer,
            )
            .await
            .expect_err("mock SPV broadcaster must reject after persisting funding pool snapshot");
        assert!(
            matches!(
                err,
                platform_wallet::PlatformWalletError::TransactionBroadcast(_)
            ),
            "expected broadcast rejection after pool persist, got {err:?}"
        );
    }
    assert!(restarted.shutdown().await.all_clean());
    drop(restarted);
    drop(reopened);

    let reopened2 = Arc::new(SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap());
    let restarted2 = hydrated_manager(Arc::clone(&reopened2)).await;
    assert!(!reopened2.last_load_degradation().degraded);
    {
        let pw2 = restarted2.get_wallet(&wallet_id).await.unwrap();
        // IdentityRegistration confirmed frontier is 9 < sparse Reserved 10:
        // unknown indices 5..=9 must stay blocked by the issuance floor.
        let reg_err = pw2
            .asset_locks()
            .build_asset_lock_transaction(
                60_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &signer,
            )
            .await
            .expect_err("unknown gaps 5..=9 below unreached sparse Reserved 10 must stay refused");
        assert!(
            reg_err
                .to_string()
                .contains("up to index 10 may already be handed out"),
            "unexpected floor error: {reg_err}"
        );

        // AssetLockAddressTopUp confirmed frontier reached 9 >= sparse Used 8:
        // unknown 5..=7 are closed as Used, sparse 8 stays Used, and index 9 is issued.
        let (topup_tx9, topup_path9) = pw2
            .asset_locks()
            .build_asset_lock_transaction(
                60_000,
                0,
                AssetLockFundingType::AssetLockAddressTopUp,
                0,
                &signer,
            )
            .await
            .expect("confirmed frontier 9 reaching sparse Used 8 must issue index 9");
        assert_eq!(credit_path_index(&topup_path9), 9);
        let Some(TransactionPayload::AssetLockPayloadType(payload9)) =
            &topup_tx9.special_transaction_payload
        else {
            panic!("expected asset lock payload");
        };
        assert_eq!(
            payload9.credit_outputs[0].script_pubkey,
            topup_infos[9].address.script_pubkey()
        );
    }

    // 3a. Confirm only IdentityRegistration[5] (partial scan: frontier 10 == sparse
    //     Reserved 10, generating index 10 as Available in memory) and persist an
    //     ordinary funded snapshot for another family before restart -> unproven
    //     holes 6..=9 stay closed, durable Reserved 10 is preserved, and issuance
    //     stays refused until full proof arrives.
    {
        let wm_arc = restarted2.wallet_manager_arc();
        mine(
            &wm_arc,
            wallet_id,
            external_lock(125, &reg_infos[5].address),
            220,
        )
        .await;
    }
    {
        let pw2 = restarted2.get_wallet(&wallet_id).await.unwrap();
        let err = pw2
            .asset_locks()
            .create_funded_asset_lock_proof(
                60_000,
                0,
                AssetLockFundingType::AssetLockShieldedAddressTopUp,
                0,
                &signer,
            )
            .await
            .expect_err("mock SPV broadcaster must reject after persisting funding pool snapshot");
        assert!(
            matches!(
                err,
                platform_wallet::PlatformWalletError::TransactionBroadcast(_)
            ),
            "expected broadcast rejection after pool persist, got {err:?}"
        );
    }
    assert!(restarted2.shutdown().await.all_clean());
    drop(restarted2);
    drop(reopened2);

    let reopened2b = Arc::new(SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap());
    let restarted2b = hydrated_manager(Arc::clone(&reopened2b)).await;
    assert!(!reopened2b.last_load_degradation().degraded);
    {
        let wm_arc = restarted2b.wallet_manager_arc();
        let wm = wm_arc.read().await;
        let reg_pool = &wm
            .get_wallet_info(&wallet_id)
            .unwrap()
            .core_wallet
            .accounts
            .identity_registration
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0];
        for idx in 6..=9u32 {
            assert!(
                reg_pool.addresses()[&idx].is_used(),
                "unproven hole index {idx} below sparse Reserved 10 must stay closed after another family persists its snapshot"
            );
        }
        assert_eq!(
            reg_pool.addresses()[&10].state,
            AddressState::Reserved { at: 20_000 },
            "durable sparse Reserved row 10 must not be replaced with Available by another family's snapshot"
        );
    }
    {
        let pw2b = restarted2b.get_wallet(&wallet_id).await.unwrap();
        let reg_err = pw2b
            .asset_locks()
            .build_asset_lock_transaction(
                60_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &signer,
            )
            .await
            .expect_err("partial confirmed frontier 10 must not unlock issuance before full proof");
        assert!(
            reg_err
                .to_string()
                .contains("No unused addresses available"),
            "unexpected error: {reg_err}"
        );
    }

    // 3b. Confirm IdentityRegistration[6] (full proof: frontier 11 > sparse Reserved 10) ->
    //     restart repairs state, preserves Reserved 10, closes unknown 7..=9, issues 11.
    {
        let wm_arc = restarted2b.wallet_manager_arc();
        mine(
            &wm_arc,
            wallet_id,
            external_lock(126, &reg_infos[6].address),
            221,
        )
        .await;
    }
    assert!(restarted2b.shutdown().await.all_clean());
    drop(restarted2b);
    drop(reopened2b);

    let reopened3 = Arc::new(SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap());
    let restarted3 = hydrated_manager(Arc::clone(&reopened3)).await;
    assert!(!reopened3.last_load_degradation().degraded);
    {
        let wm_arc = restarted3.wallet_manager_arc();
        let wm = wm_arc.read().await;
        let reg_pool = &wm
            .get_wallet_info(&wallet_id)
            .unwrap()
            .core_wallet
            .accounts
            .identity_registration
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0];
        for idx in 7..=9u32 {
            assert!(
                reg_pool.addresses()[&idx].is_used(),
                "unknown gap index {idx} below sparse Reserved 10 must be closed"
            );
        }
        assert_eq!(
            reg_pool.addresses()[&10].state,
            AddressState::Reserved { at: 20_000 },
            "sparse Reserved row 10 must be preserved once confirmed frontier reaches it"
        );
    }
    {
        let pw3 = restarted3.get_wallet(&wallet_id).await.unwrap();
        let (reg_tx11, reg_path11) = pw3
            .asset_locks()
            .build_asset_lock_transaction(
                60_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &signer,
            )
            .await
            .expect("confirmed frontier 11 past sparse Reserved 10 must issue index 11");
        assert_eq!(credit_path_index(&reg_path11), 11);
        let Some(TransactionPayload::AssetLockPayloadType(payload11)) =
            &reg_tx11.special_transaction_payload
        else {
            panic!("expected asset lock payload");
        };
        assert_eq!(
            payload11.credit_outputs[0].script_pubkey,
            reg_infos[11].address.script_pubkey()
        );
    }
}

/// Five local `Used`/`Reserved` funding rows without confirmed matching credit
/// evidence must fail closed across restart, and mempool, wrong-account,
/// non-asset-lock, or sparse unconnected confirmed credits must not advance the
/// gap; replaying the confirmed blocks on a normal scan heals a legacy DB even
/// when all five initial keys are already `Used`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_extend_asset_lock_funding_gap_without_confirmed_matching_credits_and_heal_on_scan(
) {
    use platform_wallet::test_support::funded_wallet_manager_with_outputs;

    let (persister, _dir, path) = common::fresh_persister();
    let persister = Arc::new(persister);

    let (manager, wallet_id, _generation, signer) =
        funded_wallet_manager_with_outputs(StandardAccountType::BIP44Account, &[10_000]).await;
    let mut events = manager.write().await.take_persistence_receiver().unwrap();

    let (wallet, bip44_address, topup_addrs, reg_addrs) = {
        let mut wm = manager.write().await;
        let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();
        let wallet_clone = wallet.clone();
        let bip44_xpub = wallet.accounts.standard_bip44_accounts[&ChildIndex::ZERO].account_xpub;
        let bip44_address = info
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .next_receive_address(Some(&bip44_xpub))
            .unwrap();

        // Persist initial pools, marking AssetLockAddressTopUp 0..=2 Used and 3..=4 Reserved
        // locally with NO on-chain credit transactions.
        let mut initial_pools = snapshot_initial_pools(info);
        for entry in &mut initial_pools {
            if entry.account_type == AccountType::AssetLockAddressTopUp {
                for addr in &mut entry.addresses {
                    addr.state = if addr.index < 3 {
                        AddressState::Used
                    } else {
                        AddressState::Reserved {
                            at: 10_000 + u64::from(addr.index),
                        }
                    };
                }
            }
        }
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
                    account_address_pools: initial_pools,
                    ..Default::default()
                },
            )
            .unwrap();

        let topup_addrs =
            derive_probe_addresses(wallet, info, AccountType::AssetLockAddressTopUp, 13);
        let reg_addrs = derive_probe_addresses(wallet, info, AccountType::IdentityRegistration, 6);
        (wallet_clone, bip44_address, topup_addrs, reg_addrs)
    };

    // Fund the wallet with a clean confirmed UTXO so build failures come strictly from
    // exhausted funding keys, not insufficient balance.
    let funding = spend_of(&[outside(51)], vec![pay(2_000_000, &bip44_address)]);
    mine(&manager, wallet_id, funding.clone(), 200).await;
    persist_events(&manager, &persister, &mut events).await;

    // 1. Local Used (0..=2) + Reserved (3..=4) alone must fail closed on restart.
    drop(events);
    drop(manager);
    drop(persister);

    let reopen_and_check_topup_fails = |case: &'static str| {
        let path = path.clone();
        let signer = signer.clone();
        async move {
            let reopened =
                Arc::new(SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap());
            let restarted = hydrated_manager(Arc::clone(&reopened)).await;
            assert!(!reopened.last_load_degradation().degraded, "{case}");
            let pw = restarted.get_wallet(&wallet_id).await.unwrap();
            let err = pw
                .asset_locks()
                .build_asset_lock_transaction(
                    60_000,
                    0,
                    AssetLockFundingType::AssetLockAddressTopUp,
                    0,
                    &signer,
                )
                .await
                .expect_err(case);
            assert!(
                err.to_string().contains("No unused addresses available"),
                "{case}: unexpected error {err}"
            );
            (reopened, restarted)
        }
    };

    let (reopened, restarted) =
        reopen_and_check_topup_fails("local Used/Reserved alone must never unlock index 5").await;

    // 2. Unconfirmed mempool asset locks paying AssetLockAddressTopUp[0..=4] must not unlock index 5.
    {
        let wm_arc = restarted.wallet_manager_arc();
        let mut prev_outpoint = OutPoint::new(funding.txid(), 0);
        let mut prev_value = 2_000_000u64;
        for credit_addr in &topup_addrs[..5] {
            let mempool_lock = {
                let wm = wm_arc.read().await;
                make_signed_asset_lock(
                    &wallet,
                    &wm.get_wallet_info(&wallet_id).unwrap().core_wallet,
                    (prev_outpoint, prev_value),
                    60_000,
                    &bip44_address,
                    credit_addr,
                )
            };
            prev_outpoint = OutPoint::new(mempool_lock.txid(), 1);
            prev_value = mempool_lock.output[1].value;
            assert!(
                wm_arc
                    .write()
                    .await
                    .process_mempool_transaction(&mempool_lock, None)
                    .await
                    .is_relevant
            );
        }
    }
    assert!(restarted.shutdown().await.all_clean());
    drop(restarted);
    drop(reopened);

    let (reopened, restarted) = reopen_and_check_topup_fails(
        "mempool asset locks paying 0..=4 must not unlock index 5 after restart",
    )
    .await;

    // 3. Wrong-provenance confirmed transactions must not advance AssetLockAddressTopUp:
    //    - 5 confirmed asset locks paying IdentityRegistration[0..=4] (wrong account),
    //    - 1 confirmed non-asset-lock tx paying AssetLockAddressTopUp[0] as a normal vout,
    //    - 1 confirmed asset lock paying sparse unconnected AssetLockAddressTopUp[12].
    //    Also mark AssetLockAddressTopUp 0..=4 all Used (legacy DB with no confirmed proof).
    {
        let wm_arc = restarted.wallet_manager_arc();
        let mut prev_outpoint = OutPoint::new(funding.txid(), 0);
        let mut prev_value = 2_000_000u64;
        for (idx, reg_addr) in reg_addrs[..5].iter().enumerate() {
            let reg_lock = {
                let wm = wm_arc.read().await;
                make_signed_asset_lock(
                    &wallet,
                    &wm.get_wallet_info(&wallet_id).unwrap().core_wallet,
                    (prev_outpoint, prev_value),
                    60_000,
                    &bip44_address,
                    reg_addr,
                )
            };
            prev_outpoint = OutPoint::new(reg_lock.txid(), 1);
            prev_value = reg_lock.output[1].value;
            mine(&wm_arc, wallet_id, reg_lock, 201 + idx as u32).await;
        }
        // Regular confirmed payment (not an AssetLockPayload) to AssetLockAddressTopUp[0].
        let regular_pay = {
            let wm = wm_arc.read().await;
            let mut tx = spend_of(
                &[prev_outpoint],
                vec![
                    pay(10_000, &topup_addrs[0]),
                    pay(prev_value - 11_000, &bip44_address),
                ],
            );
            authorize_funding_spend(
                &wallet,
                &wm.get_wallet_info(&wallet_id).unwrap().core_wallet,
                &bip44_address,
                &mut tx,
            );
            tx
        };
        prev_outpoint = OutPoint::new(regular_pay.txid(), 1);
        prev_value = regular_pay.output[1].value;
        mine(&wm_arc, wallet_id, regular_pay, 206).await;

        // Confirmed asset lock paying sparse unconnected index 12 of AssetLockAddressTopUp.
        let sparse_lock = {
            let wm = wm_arc.read().await;
            make_signed_asset_lock(
                &wallet,
                &wm.get_wallet_info(&wallet_id).unwrap().core_wallet,
                (prev_outpoint, prev_value),
                60_000,
                &bip44_address,
                &topup_addrs[12],
            )
        };
        mine(&wm_arc, wallet_id, sparse_lock, 207).await;
    }
    assert!(restarted.shutdown().await.all_clean());
    // Ensure all 5 initial AssetLockAddressTopUp rows are Used (simulating legacy DB).
    {
        let conn = reopened.lock_conn_for_test();
        conn.execute(
            "UPDATE core_address_pool SET used = 1, reserved_at = NULL \
             WHERE wallet_id = ?1 AND account_type = 'asset_lock_address_topup' \
               AND address_index < 5",
            params![wallet_id.as_slice()],
        )
        .unwrap();
    }
    drop(restarted);
    drop(reopened);

    let (reopened, restarted) = reopen_and_check_topup_fails(
        "wrong-account, non-asset-lock, and sparse unconnected confirmed credits must not unlock AssetLockAddressTopUp[5]",
    )
    .await;

    // Confirm strict per-account provenance: IdentityRegistration (whose own 0..=4 confirmed)
    // DOES select index 5, while AssetLockAddressTopUp stayed closed above.
    {
        let pw = restarted.get_wallet(&wallet_id).await.unwrap();
        let (_tx, reg_path) = pw
            .asset_locks()
            .build_asset_lock_transaction(
                60_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &signer,
            )
            .await
            .expect("IdentityRegistration with 5 confirmed credits must advance to index 5");
        assert_eq!(credit_path_index(&reg_path), 5);
    }

    // 4. Legacy DB healing: normal scan replays confirmed blocks paying already-Used
    //    AssetLockAddressTopUp[0..=4] (funded externally so only the funding account
    //    matches) -> restart -> public build now selects index 5.
    {
        let wm_arc = restarted.wallet_manager_arc();
        for (idx, credit_addr) in topup_addrs[..5].iter().enumerate() {
            let mut external_lock = spend_of(
                &[outside(80 + idx as u8)],
                vec![TxOut {
                    value: 60_000,
                    script_pubkey: ScriptBuf::new_op_return(&[]),
                }],
            );
            external_lock.version = 3;
            external_lock.special_transaction_payload =
                Some(TransactionPayload::AssetLockPayloadType(
                    AssetLockPayload::new(vec![pay(60_000, credit_addr)]),
                ));
            mine(&wm_arc, wallet_id, external_lock, 210 + idx as u32).await;
        }
    }
    assert!(restarted.shutdown().await.all_clean());
    drop(restarted);
    drop(reopened);

    let reopened_healed =
        Arc::new(SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap());
    let restarted_healed = hydrated_manager(Arc::clone(&reopened_healed)).await;
    assert!(!reopened_healed.last_load_degradation().degraded);
    let pw_healed = restarted_healed.get_wallet(&wallet_id).await.unwrap();
    let (healed_tx5, healed_path5) = pw_healed
        .asset_locks()
        .build_asset_lock_transaction(
            60_000,
            0,
            AssetLockFundingType::AssetLockAddressTopUp,
            0,
            &signer,
        )
        .await
        .expect("normal confirmed scan over already-Used keys must heal legacy DB after restart");
    assert_eq!(credit_path_index(&healed_path5), 5);
    let Some(TransactionPayload::AssetLockPayloadType(payload5)) =
        &healed_tx5.special_transaction_payload
    else {
        panic!("expected asset lock payload");
    };
    assert_eq!(
        payload5.credit_outputs[0].script_pubkey,
        topup_addrs[5].script_pubkey()
    );
}

/// Chronology, same-block persisted positions, and independent duplicate
/// protection hold end-to-end across SQLite restarts and the public
/// `build_asset_lock_transaction` path.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_enforce_chronology_same_height_and_duplicate_protection_across_restart() {
    use platform_wallet::test_support::funded_wallet_manager_with_outputs;

    let (persister, _dir, path) = common::fresh_persister();
    let persister = Arc::new(persister);

    let (manager, wallet_id, _generation, signer) =
        funded_wallet_manager_with_outputs(StandardAccountType::BIP44Account, &[10_000]).await;
    let mut events = manager.write().await.take_persistence_receiver().unwrap();

    let (wallet, bip44_address, topup_addrs, reg_addrs) = {
        let mut wm = manager.write().await;
        let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();
        let wallet_clone = wallet.clone();
        let bip44_xpub = wallet.accounts.standard_bip44_accounts[&ChildIndex::ZERO].account_xpub;
        let bip44_address = info
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .next_receive_address(Some(&bip44_xpub))
            .unwrap();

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
                    account_address_pools: snapshot_initial_pools(info),
                    ..Default::default()
                },
            )
            .unwrap();

        let topup_addrs =
            derive_probe_addresses(wallet, info, AccountType::AssetLockAddressTopUp, 11);
        let reg_addrs = derive_probe_addresses(wallet, info, AccountType::IdentityRegistration, 11);
        (wallet_clone, bip44_address, topup_addrs, reg_addrs)
    };

    let funding = spend_of(
        &[outside(91)],
        vec![pay(2_000_000, &bip44_address), pay(500_000, &bip44_address)],
    );
    mine(&manager, wallet_id, funding.clone(), 99).await;
    persist_events(&manager, &persister, &mut events).await;

    // 1. Height 100 (older) pays out-of-window AssetLockAddressTopUp[5]; height 101 (later)
    //    pays in-window AssetLockAddressTopUp[0]. Both are funded by the wallet so both
    //    records persist in SQLite.
    let mut prev_outpoint = OutPoint::new(funding.txid(), 0);
    let mut prev_value = 2_000_000u64;
    let lock_old_idx5 = {
        let wm = manager.read().await;
        make_signed_asset_lock(
            &wallet,
            &wm.get_wallet_info(&wallet_id).unwrap().core_wallet,
            (prev_outpoint, prev_value),
            60_000,
            &bip44_address,
            &topup_addrs[5],
        )
    };
    prev_outpoint = OutPoint::new(lock_old_idx5.txid(), 1);
    prev_value = lock_old_idx5.output[1].value;
    mine(&manager, wallet_id, lock_old_idx5, 100).await;
    persist_events(&manager, &persister, &mut events).await;

    let lock_new_idx0 = {
        let wm = manager.read().await;
        make_signed_asset_lock(
            &wallet,
            &wm.get_wallet_info(&wallet_id).unwrap().core_wallet,
            (prev_outpoint, prev_value),
            60_000,
            &bip44_address,
            &topup_addrs[0],
        )
    };
    prev_outpoint = OutPoint::new(lock_new_idx0.txid(), 1);
    prev_value = lock_new_idx0.output[1].value;
    mine(&manager, wallet_id, lock_new_idx0, 101).await;
    persist_events(&manager, &persister, &mut events).await;

    // Mark local rows 1..=4 Used on disk so only index 5 (if wrongly left Available)
    // or indices >= 6 (if wrongly unlocked via height 100) could be issued.
    {
        let conn = persister.lock_conn_for_test();
        conn.execute(
            "UPDATE core_address_pool SET used = 1, reserved_at = NULL \
             WHERE wallet_id = ?1 AND account_type = 'asset_lock_address_topup' \
               AND address_index BETWEEN 1 AND 4",
            params![wallet_id.as_slice()],
        )
        .unwrap();
    }
    drop(events);
    drop(manager);
    drop(persister);

    let reopened = Arc::new(SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap());
    let restarted = hydrated_manager(Arc::clone(&reopened)).await;
    assert!(!reopened.last_load_degradation().degraded);
    {
        let pw = restarted.get_wallet(&wallet_id).await.unwrap();
        let err = pw
            .asset_locks()
            .build_asset_lock_transaction(
                60_000,
                0,
                AssetLockFundingType::AssetLockAddressTopUp,
                0,
                &signer,
            )
            .await
            .expect_err("older out-of-window index 5 must neither be reissued nor unlock 6..=10");
        assert!(
            err.to_string().contains("No unused addresses available"),
            "unexpected error: {err}"
        );
    }

    // 2. Confirm AssetLockAddressTopUp[1] at height 102 (advancing frontier to 6) AND
    //    confirm a single multi-tx block at height 103 with true persisted positions
    //    (pos 0 -> IdentityRegistration[0], pos 1 -> IdentityRegistration[5]).
    {
        let wm_arc = restarted.wallet_manager_arc();
        let lock_idx1 = {
            let wm = wm_arc.read().await;
            make_signed_asset_lock(
                &wallet,
                &wm.get_wallet_info(&wallet_id).unwrap().core_wallet,
                (prev_outpoint, prev_value),
                60_000,
                &bip44_address,
                &topup_addrs[1],
            )
        };
        prev_outpoint = OutPoint::new(lock_idx1.txid(), 1);
        prev_value = lock_idx1.output[1].value;
        mine(&wm_arc, wallet_id, lock_idx1, 102).await;

        let reg_tx0 = {
            let wm = wm_arc.read().await;
            make_signed_asset_lock(
                &wallet,
                &wm.get_wallet_info(&wallet_id).unwrap().core_wallet,
                (prev_outpoint, prev_value),
                60_000,
                &bip44_address,
                &reg_addrs[0],
            )
        };
        let reg_tx5 = {
            let wm = wm_arc.read().await;
            make_signed_asset_lock(
                &wallet,
                &wm.get_wallet_info(&wallet_id).unwrap().core_wallet,
                (OutPoint::new(reg_tx0.txid(), 1), reg_tx0.output[1].value),
                60_000,
                &bip44_address,
                &reg_addrs[5],
            )
        };
        let block = Block {
            header: Header {
                version: Version::default(),
                prev_blockhash: BlockHash::from_byte_array([103; 32]),
                merkle_root: TxMerkleNode::all_zeros(),
                time: 103,
                bits: CompactTarget::from_consensus(0x1d00ffff),
                nonce: 0,
            },
            txdata: vec![reg_tx0, reg_tx5],
        };
        wm_arc
            .write()
            .await
            .process_block_for_wallets(
                &block,
                block.block_hash(),
                103,
                &BTreeSet::from([wallet_id]),
            )
            .await;
    }
    assert!(restarted.shutdown().await.all_clean());
    {
        let conn = reopened.lock_conn_for_test();
        conn.execute(
            "UPDATE core_address_pool SET used = 1, reserved_at = NULL \
             WHERE wallet_id = ?1 AND account_type = 'identity_registration' \
               AND address_index BETWEEN 1 AND 4",
            params![wallet_id.as_slice()],
        )
        .unwrap();
    }
    drop(restarted);
    drop(reopened);

    let reopened2 = Arc::new(SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap());
    let restarted2 = hydrated_manager(Arc::clone(&reopened2)).await;
    assert!(!reopened2.last_load_degradation().degraded);
    let pw2 = restarted2.get_wallet(&wallet_id).await.unwrap();

    // AssetLockAddressTopUp frontier reached 6, with index 5 protected as Used -> selects index 6.
    let (_topup_tx6, topup_path6) = pw2
        .asset_locks()
        .build_asset_lock_transaction(
            60_000,
            0,
            AssetLockFundingType::AssetLockAddressTopUp,
            0,
            &signer,
        )
        .await
        .expect("frontier 6 with protected index 5 must select index 6");
    assert_eq!(credit_path_index(&topup_path6), 6);

    // IdentityRegistration chained pos 0 (index 0) -> pos 1 (index 5) -> frontier 10 -> selects index 6.
    let (_reg_tx6, reg_path6) = pw2
        .asset_locks()
        .build_asset_lock_transaction(
            60_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await
        .expect("true persisted forward block positions must chain 0 -> 5 -> 10 across restart");
    assert_eq!(credit_path_index(&reg_path6), 6);
}
