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
use key_wallet::account::derivation::AccountDerivation;
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::bip32::{ChildIndex, ChildNumber, DerivationPath};
use key_wallet::managed_account::address_pool::{AddressPoolType, AddressState, PublicKeyType};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::{
    InputDetail, OutputDetail, OutputRole, TransactionDirection, TransactionRecord,
};
use key_wallet::transaction_checking::{
    BlockInfo, DerivedAddressInfo, TransactionContext, TransactionType,
};
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::managed_wallet_info::{ManagedAccountOperations, ManagedWalletInfo};
use key_wallet::{AddressInfo, Wallet};
use platform_wallet::changeset::{
    spawn_wallet_event_adapter, AccountAddressPoolEntry, AccountRegistrationEntry,
    AssetLockChangeSet, AssetLockEntry, ClientStartState, CoreChangeSet, Merge, PersistenceError,
    PlatformWalletChangeSet, PlatformWalletPersistence, WalletMetadataEntry,
};
use platform_wallet::events::EventHandler;
use platform_wallet::key_wallet_manager::{
    DerivedAddress, WalletEvent, WalletInterface, WalletManager,
};
use platform_wallet::test_support::core_fixtures::{foreign_address, outside, pay, spend_of};
use platform_wallet::test_support::funded_wallet_manager_with_outputs;
use platform_wallet::wallet::asset_lock::tracked::AssetLockStatus;
use platform_wallet::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use platform_wallet::{PlatformEventHandler, PlatformWalletError, PlatformWalletManager};
use platform_wallet_storage::sqlite::migrations;
use platform_wallet_storage::sqlite::schema::versions::{self, Domain};
use platform_wallet_storage::sqlite::schema::{asset_locks, blob, core_state};
use platform_wallet_storage::{
    FlushMode, LoadCtx, LoadPolicy, SqlitePersister, SqlitePersisterConfig,
};
use rusqlite::{params, Connection, OptionalExtension};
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
    assert!(!persister.last_load_degradation().degraded);
    let deep_index: u32 = persister
        .lock_conn_for_test()
        .query_row(
            "SELECT MAX(address_index) FROM core_credit_key_evidence \
             WHERE wallet_id = ?1 AND account_type = 'identity_registration' AND state = 2",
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

fn seed_v025_file_db(wallets: &[[u8; 32]]) -> (tempfile::TempDir, std::path::PathBuf, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wallet.db");
    let mut conn = Connection::open(&path).unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    migrations::runner()
        .set_target(refinery::Target::Version(25))
        .run(&mut conn)
        .unwrap();
    let version: i64 = conn
        .query_row(
            "SELECT MAX(version) FROM refinery_schema_history",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(version, 25, "legacy fixture must begin at V025");
    let has_evidence_table: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master \
             WHERE type = 'table' AND name = 'core_credit_key_evidence')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        !has_evidence_table,
        "V025 fixture must not contain V027 core_credit_key_evidence yet"
    );
    for wallet_id in wallets {
        conn.execute(
            "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, 'testnet', 0)",
            params![wallet_id.as_slice()],
        )
        .unwrap();
    }
    (dir, path, conn)
}

fn assert_opened_snapshot_at_latest_v027(persister: &SqlitePersister) {
    let version: i64 = persister
        .lock_conn_for_test()
        .query_row(
            "SELECT MAX(version) FROM refinery_schema_history",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        version,
        migrations::max_supported_version(),
        "opening a V025 DB must migrate through V026 and V027"
    );
    assert!(
        version >= 27,
        "fully opened snapshot must reach at least V027, got V{version:03}"
    );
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
/// is absent from `core_address_pool` keeps `Internal` across V026 -> V027 when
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

    // Upgrade via the public `SqlitePersister::open` entrypoint (runs V026 then V027).
    let persister = SqlitePersister::open(SqlitePersisterConfig::new(path)).unwrap();
    assert_opened_snapshot_at_latest_v027(&persister);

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

/// On V025 -> V026 -> V027 migration via the public entrypoint, mixed own/foreign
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
    // `SQLITE_LIMIT_LENGTH = 2 * SIZE_LIMIT_BYTES` and runs V026 in Strict mode, then V027).
    let persister = SqlitePersister::open(SqlitePersisterConfig::new(path)).unwrap();
    assert_opened_snapshot_at_latest_v027(&persister);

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
    let slice = &loaded.wallets[&wallet_id];
    let restored = &slice
        .wallet_info
        .accounts
        .identity_registration
        .as_ref()
        .unwrap()
        .managed_account_type()
        .address_pools()[0];
    assert_eq!(
        restored.highest_generated(),
        Some(4),
        "unconfirmed sparse V027 rows at 25..=26 must not materialize unseen keys 5..=24"
    );
    assert_eq!(
        slice
            .funding_issuance_floors
            .get(&AccountType::IdentityRegistration),
        Some(&26),
        "unreached sparse V027 Used/Reserved rows must guard issuance through index 26"
    );

    // Once confirmed on-chain credits reach frontier 26 (0->5->10->15->20->21->26),
    // the deferred V027 Used/Reserved states overlay onto the live pool.
    let reach_26_tx = {
        let mut rec = legacy_internal_multi_credit_lock_record(
            43,
            [0u32, 5, 10, 15, 20, 21]
                .into_iter()
                .map(|idx| pay(10_000, &reg_pool.addresses()[&idx].address))
                .collect(),
            None,
        );
        rec.context = TransactionContext::InBlock(BlockInfo::new(100, BlockHash::all_zeros(), 100));
        rec
    };
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    records: vec![reach_26_tx],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let loaded = persister.load().unwrap();
    let slice = &loaded.wallets[&wallet_id];
    assert!(slice.funding_issuance_floors.is_empty());
    let restored = &slice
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
        let slice = &loaded.wallets[&wallet_id];
        let restored = &slice
            .wallet_info
            .accounts
            .identity_registration
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0];
        assert_eq!(
            restored.highest_generated(),
            Some(4),
            "{label}: unconfirmed sparse V027 rows must stay off the live issuance pool"
        );
        assert_eq!(
            slice
                .funding_issuance_floors
                .get(&AccountType::IdentityRegistration),
            Some(&26),
            "{label}: unreached sparse V027 rows must propagate floor 26"
        );

        let reach_26_tx = {
            let mut rec = legacy_internal_multi_credit_lock_record(
                44,
                [0u32, 5, 10, 15, 20, 21]
                    .into_iter()
                    .map(|idx| pay(10_000, &reg_pool.addresses()[&idx].address))
                    .collect(),
                None,
            );
            rec.context =
                TransactionContext::InBlock(BlockInfo::new(100, BlockHash::all_zeros(), 100));
            rec
        };
        reopened
            .store(
                wallet_id,
                PlatformWalletChangeSet {
                    core: Some(CoreChangeSet {
                        records: vec![reach_26_tx],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        let loaded = reopened.load().unwrap();
        let slice = &loaded.wallets[&wallet_id];
        assert!(slice.funding_issuance_floors.is_empty(), "{label}");
        let restored = &slice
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

/// A recovered own asset-lock lifecycle entry without a `core_address_pool`
/// or `core_credit_key_evidence` row must classify the lock as `Internal`
/// regardless of persistence order: atomic same-changeset, lock-first, or
/// history-first followed by the lock and a store reopen (bumping
/// `Domain::Core` revision while leaving foreign and unrelated same-script
/// locks `Outgoing`).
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
    // history second) without any `core_address_pool` or V027 evidence row.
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
    assert_eq!(
        evidence_rows(&persister),
        0,
        "test must have no credit-key evidence rows"
    );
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

/// A genuine `Used` or `Reserved` one-time funding key omitted beyond the
/// restore derivation ceiling in `core_credit_key_evidence` must still guard
/// future issuance after SQLite reopen + manager hydration: normal invitation
/// issuance succeeds without beyond-ceiling evidence, while an omitted
/// beyond-ceiling `Used` or `Reserved` authentic derived invitation key
/// propagates a `funding_issuance_floors` guard so a second spend attempt via
/// the public wallet funding path cannot select or reissue keys at or below
/// the protected index.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_refuse_second_invitation_spend_when_beyond_ceiling_credit_key_evidence_is_omitted()
{
    let (source_wm, wallet_id, _generation, signer) =
        funded_wallet_manager_with_outputs(StandardAccountType::BIP44Account, &[500_000, 500_000])
            .await;

    let (
        wallet,
        base_pools,
        funding_utxos,
        pool_type,
        first_invitation_address,
        first_invitation_path,
        far_index,
        far_key,
    ) = {
        let wm = source_wm.read().await;
        let wallet = wm.get_wallet(&wallet_id).unwrap().clone();
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        let base_pools = snapshot_pools(info);
        let funding_utxos: Vec<_> = info
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get(&ChildIndex::ZERO)
            .unwrap()
            .utxos
            .values()
            .cloned()
            .collect();
        assert_eq!(
            funding_utxos.len(),
            2,
            "funded fixture must provide two confirmed spendable UTXOs"
        );

        let invitation_account = wallet
            .accounts
            .account_of_type(AccountType::IdentityInvitation)
            .expect("wallet must have an IdentityInvitation account");
        let invitation_pool = &info
            .core_wallet
            .accounts
            .identity_invitation
            .as_ref()
            .expect("managed IdentityInvitation account")
            .managed_account_type()
            .address_pools()[0];
        let pool_type = invitation_pool.pool_type();
        let first_entry = &invitation_pool.addresses()[&0];
        let first_invitation_address = first_entry.address.clone();
        let first_invitation_path = first_entry.path.clone();
        let initial_derived = invitation_pool
            .highest_generated()
            .map_or(0, |highest| highest + 1);
        let stored_rows = u32::try_from(invitation_pool.addresses().len()).unwrap();
        // First index strictly past `pool_derivation_ceiling` (`derived + stored_rows + 10_000 - 1`).
        let far_index = initial_derived + stored_rows + 10_000;
        let far_address = invitation_account
            .derive_address_at(pool_type, far_index, None)
            .expect("derive authentic deterministic invitation address beyond restore ceiling");
        let mut far_path = invitation_pool.base_path().clone();
        far_path.push(ChildNumber::Normal(ChildIndex::new(far_index).unwrap()));
        let far_privkey = wallet
            .derive_private_key(&far_path)
            .expect("derive authentic invitation key at far_index");
        let far_pubkey_bytes = far_privkey.public_key().to_compressed().to_vec();
        let far_pubkey = PublicKey::from_slice(&far_pubkey_bytes).unwrap();
        assert_eq!(
            Address::p2pkh(&far_pubkey, Network::Testnet),
            far_address,
            "derived invitation key path must match account derivation at far_index"
        );
        let far_key = key_wallet::AddressInfo {
            address: far_address,
            public_key: Some(PublicKeyType::ECDSA(far_pubkey_bytes)),
            index: far_index,
            path: far_path,
            state: AddressState::Available,
        };
        (
            wallet,
            base_pools,
            funding_utxos,
            pool_type,
            first_invitation_address,
            first_invitation_path,
            far_index,
            far_key,
        )
    };
    drop(source_wm);

    // Control: without beyond-ceiling evidence, restore carries no issuance
    // floor and normal invitation funding succeeds through the public path.
    {
        let (persister, _dir, path) = common::fresh_persister();
        register_wallet(&persister, wallet_id, &wallet, base_pools.clone());
        persister
            .store(
                wallet_id,
                PlatformWalletChangeSet {
                    core: Some(CoreChangeSet {
                        new_utxos: funding_utxos.clone(),
                        last_processed_height: Some(100),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        drop(persister);

        let reopened = Arc::new(SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap());
        let loaded = reopened
            .load()
            .expect("control wallet must restore cleanly");
        assert!(
            loaded.wallets[&wallet_id]
                .funding_issuance_floors
                .is_empty(),
            "control restore without beyond-ceiling evidence must not set an issuance floor"
        );
        let manager = hydrated_manager(Arc::clone(&reopened)).await;
        let restored_wallet = manager
            .get_wallet(&wallet_id)
            .await
            .expect("restored control wallet must be registered");
        let (tx, path_used) = restored_wallet
            .asset_locks()
            .build_asset_lock_transaction(
                60_000,
                0,
                AssetLockFundingType::IdentityInvitation,
                0,
                &signer,
            )
            .await
            .expect("normal invitation issuance must succeed without beyond-ceiling evidence");
        assert_eq!(
            path_used, first_invitation_path,
            "control build must select the first available invitation key"
        );
        let Some(TransactionPayload::AssetLockPayloadType(payload)) =
            &tx.special_transaction_payload
        else {
            panic!("control build must produce a real asset-lock transaction");
        };
        assert_eq!(
            payload.credit_outputs[0].script_pubkey,
            first_invitation_address.script_pubkey(),
            "control build must pay the selected invitation key"
        );
    }

    // Both `Used` and `Reserved` beyond-ceiling authentic invitation keys must
    // independently guard subsequent invitation funding after reopen/restore.
    for (label, input_seed, state, is_used) in [
        ("used", 81u8, AddressState::Used, true),
        (
            "reserved",
            82u8,
            AddressState::Reserved { at: 9_999 },
            false,
        ),
    ] {
        let (persister, _dir, path) = common::fresh_persister();
        register_wallet(&persister, wallet_id, &wallet, base_pools.clone());
        let initial_pool_count = pool_rows(&persister);

        let mut protected_key = far_key.clone();
        protected_key.state = state;
        let evidence_entry = DerivedAddressInfo {
            account_type: AccountType::IdentityInvitation,
            pool_type,
            info: protected_key.clone(),
        };
        let lock_record = legacy_internal_asset_lock_record(input_seed, &protected_key.address);
        let (addresses_marked_used, reserved_credit_keys) = if is_used {
            (vec![evidence_entry], Vec::new())
        } else {
            (Vec::new(), vec![evidence_entry])
        };
        persister
            .store(
                wallet_id,
                PlatformWalletChangeSet {
                    core: Some(CoreChangeSet {
                        new_utxos: funding_utxos.clone(),
                        records: vec![lock_record.clone()],
                        last_processed_height: Some(100),
                        addresses_marked_used,
                        reserved_credit_keys,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            pool_rows(&persister),
            initial_pool_count,
            "{label}: beyond-ceiling evidence must not mutate core_address_pool"
        );
        assert_eq!(
            evidence_rows(&persister),
            1,
            "{label}: authentic far invitation key must persist in core_credit_key_evidence"
        );
        drop(persister);

        let reopened = Arc::new(SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap());
        let loaded = reopened
            .load()
            .expect("beyond-ceiling credit-key evidence must not fail wallet load");
        let restored_pool = &loaded.wallets[&wallet_id]
            .wallet_info
            .accounts
            .identity_invitation
            .as_ref()
            .expect("restored IdentityInvitation account")
            .managed_account_type()
            .address_pools()[0];
        assert!(
            !restored_pool.addresses().contains_key(&far_index),
            "{label}: far index {far_index} must be omitted beyond the restore ceiling"
        );
        let row = reopened
            .get_core_tx_record(wallet_id, &lock_record.txid)
            .unwrap()
            .unwrap();
        assert_eq!(
            row.direction,
            TransactionDirection::Internal,
            "{label}: beyond-ceiling evidence must still classify the original lock as Internal"
        );

        let manager = hydrated_manager(Arc::clone(&reopened)).await;
        let restored_wallet = manager
            .get_wallet(&wallet_id)
            .await
            .expect("restored wallet must be registered");

        let second_attempt = restored_wallet
            .asset_locks()
            .build_asset_lock_transaction(
                60_000,
                0,
                AssetLockFundingType::IdentityInvitation,
                0,
                &signer,
            )
            .await;
        assert!(
            matches!(
                second_attempt,
                Err(PlatformWalletError::AssetLockTransaction(_))
            ),
            "{label}: second invitation funding attempt must be refused rather than selecting \
             keys at or below the omitted beyond-ceiling {label} key (index {far_index}), \
             got {second_attempt:?}"
        );
        assert!(
            loaded.wallets[&wallet_id]
                .funding_issuance_floors
                .get(&AccountType::IdentityInvitation)
                .is_some_and(|&floor| floor >= far_index),
            "{label}: restore must propagate a funding_issuance_floors guard >= {far_index} \
             for IdentityInvitation, got {:?}",
            loaded.wallets[&wallet_id].funding_issuance_floors
        );

        // An unaffected one-time funding account on the same restored wallet
        // still issues normally, confirming the floor is scoped to the
        // affected account and the wallet has spendable confirmed funds.
        let (reg_tx, _) = restored_wallet
            .asset_locks()
            .build_asset_lock_transaction(
                60_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &signer,
            )
            .await
            .expect("unaffected IdentityRegistration account must still issue normally");
        assert!(
            matches!(
                reg_tx.special_transaction_payload,
                Some(TransactionPayload::AssetLockPayloadType(_))
            ),
            "{label}: unaffected funding account must produce a real asset-lock transaction"
        );
    }
}

/// Authoritative `Used` flips advance durable `core_address_pool` rows from
/// `Available` or `Reserved` to `Used` (clearing reservations) in later
/// record-free changesets without an evidence row, while historical credit-key
/// evidence stays in `core_credit_key_evidence` without inserting into
/// `core_address_pool`. Stale evidence and mismatched/non-`Used` flips never
/// overwrite existing rows or bump `Domain::CoreAddressPool`, repeat flips are
/// idempotent on revision, and reopened wallets restore the reuse guard.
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

    // 1. Same-batch derivation + use lands in `core_credit_key_evidence`
    //    without inserting into `core_address_pool`.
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
                    addresses_derived: vec![derived_from_info(
                        account_type,
                        pool_type,
                        key_same_batch,
                    )],
                    addresses_marked_used: vec![same_batch_used.clone()],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let seq1 = pool_seq(&persister);
    assert_eq!(seq1, seq0 + 1, "same-batch evidence bumps CoreAddressPool");
    assert_eq!(
        pool_rows(&persister),
        0,
        "historical credit evidence must not insert into core_address_pool"
    );
    assert_eq!(evidence_rows(&persister), 1);

    // Repeat delivery of the same Used flip is a no-op on revision too.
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

    // An older Available snapshot (pool snapshot or derived evidence) must
    // never undo the stored Used state on restore.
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
                    addresses_derived: vec![derived_from_info(
                        account_type,
                        pool_type,
                        key_same_batch,
                    )],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();

    // 2. Seed durable Available, Reserved, guarded Reserved, and untyped Reserved
    //    rows in `core_address_pool` with no evidence rows for them.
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

    // Stale evidence and mismatched/non-Used flips must not overwrite an
    // existing reservation or bump CoreAddressPool.
    let mut wrong_script_used = with_state(key_guarded, AddressState::Used);
    wrong_script_used.address = key_next.address.clone();
    let mut wrong_key_used = with_state(key_guarded, AddressState::Used);
    wrong_key_used.public_key = key_next.public_key.clone();
    let mismatched_flips = vec![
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
    ];
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    records: vec![legacy_internal_asset_lock_record(82, &key_guarded.address)],
                    addresses_derived: vec![derived_from_info(
                        account_type,
                        pool_type,
                        key_guarded,
                    )],
                    reserved_credit_keys: vec![DerivedAddressInfo {
                        account_type,
                        pool_type,
                        info: with_state(key_guarded, AddressState::Reserved { at: 1111 }),
                    }],
                    addresses_marked_used: mismatched_flips.clone(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(pool_seq(&persister), seq_seeded);
    let (used, reserved_at, _, _) = row_state(&persister, key_guarded.index);
    assert_eq!((used, reserved_at), (false, Some(7777)));

    // Record-free mismatched/non-Used flips against both the pool row and the
    // now-present evidence row must also be no-ops.
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    addresses_marked_used: mismatched_flips,
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(pool_seq(&persister), seq_seeded);
    let (used, reserved_at, _, _) = row_state(&persister, key_guarded.index);
    assert_eq!((used, reserved_at), (false, Some(7777)));

    // 3. Later record-free Used flips without evidence rows advance Available
    //    and Reserved pool rows (clearing reservations) across exact-key and
    //    compatible-key matches.
    assert_eq!(
        evidence_rows(&persister),
        2,
        "only key_same_batch and key_guarded carry evidence rows"
    );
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
    let (untyped_used, untyped_res, untyped_pk, untyped_kt) =
        row_state(&persister, key_untyped.index);
    assert_eq!((untyped_used, untyped_res), (true, None));
    assert!(
        untyped_pk.is_none() && untyped_kt.is_none(),
        "typed Used flip onto an untyped pool row must preserve untyped key columns"
    );
    let (guard_used, guard_res, _, _) = row_state(&persister, key_guarded.index);
    assert_eq!((guard_used, guard_res), (false, Some(7777)));
    assert_eq!(
        evidence_rows(&persister),
        2,
        "record-free pool flips must not fabricate evidence rows"
    );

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

/// Buffered `PendingWrites` merges (`FlushMode::Manual`) must match separate
/// `FlushMode::Immediate` stores when divergent scripts, contradictory typed
/// keys, or mixed untyped/typed observations arrive at the same pool
/// coordinates, in either order, preserving validated matching public key
/// material on the durable row; an earlier contradictory
/// `addresses_marked_used` entry must also never discard a later authoritative
/// `Used` flip.
#[test]
fn should_match_separate_stores_when_buffered_merge_sees_contradictory_evidence() {
    type CreditKeyEvidenceRow = (i64, Option<i64>, Option<Vec<u8>>, Option<i64>);

    let wallet = Wallet::from_seed_bytes(
        [0x61; 64],
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .unwrap();
    let account_type = AccountType::IdentityRegistration;

    let mut scratch = ManagedWalletInfo::from_wallet(&wallet, 0);
    let key_account = scratch.accounts.identity_registration.as_mut().unwrap();
    let (pool_type, key_a, key_b) = {
        let mut pools = key_account.managed_account_type_mut().address_pools_mut();
        let pool = &mut pools[0];
        if pool.addresses().len() < 2 {
            pool.generate_addresses(2, &wallet.key_source_for_account(account_type))
                .unwrap();
        }
        (
            pool.pool_type(),
            pool.addresses()[&0].clone(),
            pool.addresses()[&1].clone(),
        )
    };
    let Some(PublicKeyType::ECDSA(key_a_bytes)) = key_a.public_key.clone() else {
        panic!("identity_registration address must carry an ECDSA public key");
    };

    let with_state = |info: &AddressInfo, state: AddressState| {
        let mut copy = info.clone();
        copy.state = state;
        copy
    };
    let make_entry = |info: AddressInfo| DerivedAddressInfo {
        account_type,
        pool_type,
        info,
    };

    let run =
        |mode: FlushMode, seed: Option<&PlatformWalletChangeSet>, batches: &[CoreChangeSet]| {
            let (persister, _dir, path) = common::fresh_persister_with_mode(mode);
            let wallet_id = register_empty_wallet(&persister, &wallet);
            if let Some(seed) = seed {
                persister.store(wallet_id, seed.clone()).unwrap();
                persister.flush(wallet_id).unwrap();
            }

            for core in batches {
                persister
                    .store(
                        wallet_id,
                        PlatformWalletChangeSet {
                            core: Some(core.clone()),
                            ..Default::default()
                        },
                    )
                    .unwrap();
            }
            persister.flush(wallet_id).unwrap();

            let evidence: Option<CreditKeyEvidenceRow> = persister
            .lock_conn_for_test()
            .query_row(
                "SELECT state, reserved_at, public_key, key_type FROM core_credit_key_evidence \
                 WHERE wallet_id = ?1 AND script_pubkey = ?2",
                params![
                    wallet_id.as_slice(),
                    key_a.address.script_pubkey().as_bytes()
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .unwrap();
            let pool_used: Option<bool> = persister
                .lock_conn_for_test()
                .query_row(
                    "SELECT used FROM core_address_pool \
                 WHERE wallet_id = ?1 AND account_type = 'identity_registration' \
                   AND address_index = 0",
                    params![wallet_id.as_slice()],
                    |row| row.get(0),
                )
                .optional()
                .unwrap();
            drop(persister);

            let reopened = SqlitePersister::open(SqlitePersisterConfig::new(path)).unwrap();
            let loaded = reopened.load().unwrap();
            let restored_state = loaded.wallets[&wallet_id]
                .wallet_info
                .accounts
                .identity_registration
                .as_ref()
                .unwrap()
                .managed_account_type()
                .address_pools()[0]
                .addresses()[&0]
                .state;
            (evidence, pool_used, restored_state)
        };

    let pool_seed = PlatformWalletChangeSet {
        account_address_pools: vec![AccountAddressPoolEntry {
            account_type,
            pool_type,
            addresses: vec![with_state(&key_a, AddressState::Available)],
        }],
        ..Default::default()
    };

    let a_avail = make_entry(with_state(&key_a, AddressState::Available));
    let evidence_seed = PlatformWalletChangeSet {
        core: Some(CoreChangeSet {
            credit_key_evidence: vec![a_avail.clone()],
            ..Default::default()
        }),
        ..Default::default()
    };

    let mut wrong_script_used = with_state(&key_a, AddressState::Used);
    wrong_script_used.address = key_b.address.clone();
    wrong_script_used.public_key = key_b.public_key.clone();
    let wrong_script_used = make_entry(wrong_script_used);

    let mut wrong_key_used = with_state(&key_a, AddressState::Used);
    wrong_key_used.public_key = key_b.public_key.clone();
    let wrong_key_used = make_entry(wrong_key_used);

    let a_reserved_10 = make_entry(with_state(&key_a, AddressState::Reserved { at: 10 }));
    let mut wrong_script_reserved = with_state(&key_a, AddressState::Reserved { at: 999 });
    wrong_script_reserved.address = key_b.address.clone();
    wrong_script_reserved.public_key = key_b.public_key.clone();
    let wrong_script_reserved = make_entry(wrong_script_reserved);

    let mut a_untyped_reserved_500 = with_state(&key_a, AddressState::Reserved { at: 500 });
    a_untyped_reserved_500.public_key = None;
    let a_untyped_reserved_500 = make_entry(a_untyped_reserved_500);

    let mut wrong_key_reserved_100 = with_state(&key_a, AddressState::Reserved { at: 100 });
    wrong_key_reserved_100.public_key = key_b.public_key.clone();
    let wrong_key_reserved_100 = make_entry(wrong_key_reserved_100);

    // 1. Divergent scripts, contradictory typed keys, and mixed untyped/typed
    //    observations at the same index must produce identical durable +
    //    restored state under buffered merge vs separate stores in both orders,
    //    while preserving validated matching public key material.
    let divergence_cases = [
        (
            "different_script_used",
            Some(&pool_seed),
            CoreChangeSet {
                credit_key_evidence: vec![a_avail.clone()],
                ..Default::default()
            },
            CoreChangeSet {
                credit_key_evidence: vec![wrong_script_used.clone()],
                ..Default::default()
            },
            (
                Some((0, None, Some(key_a_bytes.clone()), Some(0))),
                Some(false),
                AddressState::Available,
            ),
        ),
        (
            "contradictory_typed_key_used",
            Some(&pool_seed),
            CoreChangeSet {
                credit_key_evidence: vec![a_avail.clone()],
                ..Default::default()
            },
            CoreChangeSet {
                credit_key_evidence: vec![wrong_key_used.clone()],
                ..Default::default()
            },
            (
                Some((0, None, Some(key_a_bytes.clone()), Some(0))),
                Some(false),
                AddressState::Available,
            ),
        ),
        (
            "different_script_reserved",
            Some(&pool_seed),
            CoreChangeSet {
                credit_key_evidence: vec![a_avail.clone()],
                reserved_credit_keys: vec![a_reserved_10],
                ..Default::default()
            },
            CoreChangeSet {
                reserved_credit_keys: vec![wrong_script_reserved],
                ..Default::default()
            },
            (
                Some((1, Some(10), Some(key_a_bytes.clone()), Some(0))),
                Some(false),
                AddressState::Reserved { at: 10 },
            ),
        ),
        (
            "evidence_only_untyped_vs_conflicting_key_reserved",
            Some(&evidence_seed),
            CoreChangeSet {
                reserved_credit_keys: vec![a_untyped_reserved_500.clone()],
                ..Default::default()
            },
            CoreChangeSet {
                reserved_credit_keys: vec![wrong_key_reserved_100.clone()],
                ..Default::default()
            },
            (
                Some((1, Some(500), Some(key_a_bytes.clone()), Some(0))),
                None,
                AddressState::Reserved { at: 500 },
            ),
        ),
        (
            "evidence_only_untyped_vs_conflicting_key_explicit",
            Some(&evidence_seed),
            CoreChangeSet {
                credit_key_evidence: vec![a_untyped_reserved_500.clone()],
                ..Default::default()
            },
            CoreChangeSet {
                credit_key_evidence: vec![wrong_key_reserved_100],
                ..Default::default()
            },
            (
                Some((1, Some(500), Some(key_a_bytes.clone()), Some(0))),
                None,
                AddressState::Reserved { at: 500 },
            ),
        ),
        (
            "untyped_and_matching_typed_explicit_enrichment",
            None,
            CoreChangeSet {
                credit_key_evidence: vec![a_untyped_reserved_500],
                ..Default::default()
            },
            CoreChangeSet {
                credit_key_evidence: vec![a_avail],
                ..Default::default()
            },
            (
                Some((1, Some(500), Some(key_a_bytes), Some(0))),
                None,
                AddressState::Reserved { at: 500 },
            ),
        ),
    ];
    for (label, seed, first, second, expected) in divergence_cases {
        for (order, batches) in [
            ("valid_then_other", [first.clone(), second.clone()]),
            ("other_then_valid", [second, first]),
        ] {
            let separate = run(FlushMode::Immediate, seed, &batches);
            let buffered = run(FlushMode::Manual, seed, &batches);
            assert_eq!(
                buffered, separate,
                "{label}/{order}: buffered merge must match separate stores"
            );
            assert_eq!(
                buffered, expected,
                "{label}/{order}: valid key A must keep its lifecycle state and key material"
            );
        }
    }

    // 2. A contradictory addresses_marked_used entry must not discard a later
    //    authoritative Used flip for the same coordinates during buffered merge.
    let authoritative_used = make_entry(with_state(&key_a, AddressState::Used));
    for (label, contradictory) in [
        ("wrong_script", wrong_script_used),
        ("wrong_key", wrong_key_used),
        (
            "non_used_state",
            make_entry(with_state(&key_a, AddressState::Available)),
        ),
    ] {
        let batches = [
            CoreChangeSet {
                addresses_marked_used: vec![contradictory],
                ..Default::default()
            },
            CoreChangeSet {
                addresses_marked_used: vec![authoritative_used.clone()],
                ..Default::default()
            },
        ];
        let separate = run(FlushMode::Immediate, Some(&pool_seed), &batches);
        let buffered = run(FlushMode::Manual, Some(&pool_seed), &batches);
        assert_eq!(
            buffered, separate,
            "addresses_marked_used/{label}: buffered merge must match separate stores"
        );
        assert_eq!(
            buffered,
            (None, Some(true), AddressState::Used),
            "addresses_marked_used/{label}: authoritative Used flip must apply"
        );
    }
}

/// An evidence-only `Available` row (no `core_address_pool` row) must still
/// receive matching `Reserved` and `Used` lifecycle updates even when the same
/// batch also stages a conflicting `credit_key_evidence` candidate for the same
/// script at a different index, while keeping revisions idempotent on repeat.
#[test]
fn should_apply_matching_lifecycle_flip_when_conflicting_candidate_is_staged_for_same_script() {
    let (persister, _dir, path) = common::fresh_persister();
    let wallet = Wallet::from_seed_bytes(
        [0x62; 64],
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .unwrap();
    let wallet_id = register_empty_wallet(&persister, &wallet);
    let account_type = AccountType::IdentityRegistration;

    let mut scratch = ManagedWalletInfo::from_wallet(&wallet, 0);
    let key_account = scratch.accounts.identity_registration.as_mut().unwrap();
    let (pool_type, key_2, key_7) = {
        let mut pools = key_account.managed_account_type_mut().address_pools_mut();
        let pool = &mut pools[0];
        if pool.addresses().len() < 9 {
            pool.generate_addresses(9, &wallet.key_source_for_account(account_type))
                .unwrap();
        }
        (
            pool.pool_type(),
            pool.addresses()[&2].clone(),
            pool.addresses()[&7].clone(),
        )
    };
    let with_state = |info: &AddressInfo, state: AddressState| {
        let mut copy = info.clone();
        copy.state = state;
        copy
    };
    let pool_seq = |store: &SqlitePersister| {
        versions::read_seq(
            &store.lock_conn_for_test(),
            &wallet_id,
            Domain::CoreAddressPool,
        )
        .unwrap()
    };
    let read_evidence = |store: &SqlitePersister| -> (i64, i64, Option<i64>) {
        store
            .lock_conn_for_test()
            .query_row(
                "SELECT address_index, state, reserved_at FROM core_credit_key_evidence \
                 WHERE wallet_id = ?1 AND script_pubkey = ?2",
                params![
                    wallet_id.as_slice(),
                    key_7.address.script_pubkey().as_bytes()
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap()
    };

    // Seed an evidence-only Available row at index 7 without a pool row.
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    credit_key_evidence: vec![DerivedAddressInfo {
                        account_type,
                        pool_type,
                        info: with_state(&key_7, AddressState::Available),
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(pool_rows(&persister), 0);
    assert_eq!(read_evidence(&persister), (7, 0, None));
    let seq_seeded = pool_seq(&persister);

    let mut wrong_slot_8 = with_state(&key_7, AddressState::Available);
    wrong_slot_8.index = 8;
    let conflicting_candidate = DerivedAddressInfo {
        account_type,
        pool_type,
        info: wrong_slot_8,
    };

    // Conflicting staged index 8 + valid Reserved flip at index 7.
    let reserve_batch = CoreChangeSet {
        credit_key_evidence: vec![conflicting_candidate.clone()],
        reserved_credit_keys: vec![DerivedAddressInfo {
            account_type,
            pool_type,
            info: with_state(&key_7, AddressState::Reserved { at: 500 }),
        }],
        ..Default::default()
    };
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(reserve_batch.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(read_evidence(&persister), (7, 1, Some(500)));
    let seq_reserved = pool_seq(&persister);
    assert_eq!(
        seq_reserved,
        seq_seeded + 1,
        "matching Reserved flip behind conflicting staged candidate must bump CoreAddressPool"
    );

    // Repeating the same batch must be idempotent on revision.
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(reserve_batch),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(pool_seq(&persister), seq_reserved);

    // Conflicting staged index 8 + valid Used flip at index 7.
    let used_batch = CoreChangeSet {
        credit_key_evidence: vec![conflicting_candidate],
        addresses_marked_used: vec![DerivedAddressInfo {
            account_type,
            pool_type,
            info: with_state(&key_7, AddressState::Used),
        }],
        ..Default::default()
    };
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(used_batch.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(read_evidence(&persister), (7, 2, None));
    let seq_used = pool_seq(&persister);
    assert_eq!(
        seq_used,
        seq_reserved + 1,
        "matching Used flip behind conflicting staged candidate must bump CoreAddressPool"
    );

    // Repeating the Used batch must also be idempotent on revision.
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(used_batch),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(pool_seq(&persister), seq_used);

    // Reopen: without confirmed credits reaching index 7, the sparse V027 Used
    // row guards issuance with floor 7 without deriving unseen keys 5..=6; once
    // a confirmed credit at index 2 extends the frontier to 7, index 7 restores
    // as Used in the live pool.
    drop(persister);
    let reopened = SqlitePersister::open(SqlitePersisterConfig::new(path)).unwrap();
    let loaded = reopened.load().unwrap();
    let slice = &loaded.wallets[&wallet_id];
    assert_eq!(
        slice
            .wallet_info
            .accounts
            .identity_registration
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0]
            .highest_generated(),
        Some(4)
    );
    assert_eq!(
        slice
            .funding_issuance_floors
            .get(&AccountType::IdentityRegistration),
        Some(&7)
    );
    let mut reach_7 = legacy_internal_asset_lock_record(83, &key_2.address);
    reach_7.context = TransactionContext::InBlock(BlockInfo::new(100, BlockHash::all_zeros(), 100));
    reopened
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    records: vec![reach_7],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let loaded = reopened.load().unwrap();
    assert!(loaded.wallets[&wallet_id]
        .funding_issuance_floors
        .is_empty());
    let restored = &loaded.wallets[&wallet_id]
        .wallet_info
        .accounts
        .identity_registration
        .as_ref()
        .unwrap()
        .managed_account_type()
        .address_pools()[0]
        .addresses()[&7];
    assert_eq!(restored.state, AddressState::Used);
}

/// Public `SqlitePersister::load` for a wallet with an empty account manifest
/// must preserve legacy empty-floor behavior when no `Used`/`Reserved`
/// one-time funding evidence exists, and propagate per-account issuance floors
/// for persisted `Used` or `Reserved` `IdentityTopUp` evidence so a lazily
/// registered account cannot reissue those keys.
#[test]
fn should_propagate_topup_issuance_floor_on_load_with_empty_account_manifest() {
    let (persister, _dir, path) = common::fresh_persister();
    let wallet_id = [0x63u8; 32];
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                wallet_metadata: Some(WalletMetadataEntry {
                    network: Network::Testnet,
                    wallet_group_id: [0; 32],
                    birth_height: 0,
                }),
                ..Default::default()
            },
        )
        .unwrap();

    let topup_used_acct = AccountType::IdentityTopUp {
        registration_index: ChildIndex::new_const(3),
    };
    let topup_reserved_acct = AccountType::IdentityTopUp {
        registration_index: ChildIndex::new_const(5),
    };
    let make_evidence =
        |account_type: AccountType, pool_type: AddressPoolType, tag: u8, index: u32, state| {
            DerivedAddressInfo {
                account_type,
                pool_type,
                info: AddressInfo {
                    address: foreign_address(tag),
                    public_key: None,
                    index,
                    path: DerivationPath::master(),
                    state,
                },
            }
        };

    // Control: empty manifest with only Available one-time evidence and Used
    // non-funding evidence preserves empty floors.
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    credit_key_evidence: vec![
                        make_evidence(
                            topup_used_acct,
                            AddressPoolType::Absent,
                            10,
                            9,
                            AddressState::Available,
                        ),
                        make_evidence(
                            AccountType::Standard {
                                index: ChildIndex::ZERO,
                                standard_account_type: StandardAccountType::BIP44Account,
                            },
                            AddressPoolType::External,
                            11,
                            14,
                            AddressState::Used,
                        ),
                    ],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let control = persister.load().unwrap();
    let control_wallet = &control.wallets[&wallet_id];
    assert!(control_wallet.wallet.accounts.all_accounts().is_empty());
    assert!(
        control_wallet.funding_issuance_floors.is_empty(),
        "Available one-time evidence and non-funding evidence must not set an issuance floor"
    );

    // Persisted Used and Reserved IdentityTopUp evidence must propagate
    // account-specific max floors across reopen + public load.
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    credit_key_evidence: vec![
                        make_evidence(
                            topup_used_acct,
                            AddressPoolType::Absent,
                            12,
                            11,
                            AddressState::Used,
                        ),
                        make_evidence(
                            topup_reserved_acct,
                            AddressPoolType::Absent,
                            13,
                            4,
                            AddressState::Used,
                        ),
                        make_evidence(
                            topup_reserved_acct,
                            AddressPoolType::Absent,
                            14,
                            19,
                            AddressState::Reserved { at: 4242 },
                        ),
                    ],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    drop(persister);

    let reopened = SqlitePersister::open(SqlitePersisterConfig::new(path)).unwrap();
    let loaded = reopened.load().unwrap();
    let slice = &loaded.wallets[&wallet_id];
    assert!(
        slice.wallet.accounts.all_accounts().is_empty(),
        "empty account manifest must still load as an empty placeholder wallet"
    );
    assert_eq!(
        slice.funding_issuance_floors,
        BTreeMap::from([(topup_used_acct, 11), (topup_reserved_acct, 19)]),
        "empty-manifest load must preserve per-account floors from Used and Reserved top-up evidence"
    );
}

fn credit_path_index(path: &DerivationPath) -> u32 {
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

        register_wallet(&persister, wallet_id, wallet, snapshot_pools(info));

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

        let mut pools: Vec<AccountAddressPoolEntry> = snapshot_pools(info)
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
        let mut initial_pools = snapshot_pools(info);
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
        register_wallet(&persister, wallet_id, wallet, initial_pools);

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

/// V027 `core_credit_key_evidence` rows on `AssetLockAddressTopUp` must be
/// preserved across restart without advancing the funding gap window on their
/// own; only confirmed on-chain scans advance the connected window while
/// keeping the durable `core_address_pool` at the 5 initial rows and sparse
/// V027 evidence separate, preserving an unconfirmed V027 reservation on index
/// 5 so the public no-key-source build selects index 6 until index 5 itself
/// confirms.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_preserve_v027_topup_evidence_without_advancing_window_until_confirmed_scan_and_restart(
) {
    let (persister, _dir, path) = common::fresh_persister();
    let persister = Arc::new(persister);

    let (manager, wallet_id, _generation, signer) =
        funded_wallet_manager_with_outputs(StandardAccountType::BIP44Account, &[10_000]).await;
    let mut events = manager.write().await.take_persistence_receiver().unwrap();

    let (
        bip44_address,
        topup_pool_type,
        topup_infos,
        lazy_topup_reserved_key4,
        lazy_topup_used_key4,
    ) = {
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

        register_wallet(&persister, wallet_id, wallet, snapshot_pools(info));

        let mut probe = info
            .core_wallet
            .accounts
            .asset_lock_address_topup
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0]
            .clone();
        let pool_type = probe.pool_type();
        let existing = u32::try_from(probe.addresses().len()).unwrap();
        if 11 > existing {
            let key_source = wallet.key_source_for_account(AccountType::AssetLockAddressTopUp);
            probe
                .generate_addresses(11 - existing, &key_source)
                .unwrap();
        }
        let infos: Vec<AddressInfo> = (0..11u32)
            .map(|idx| probe.addresses()[&idx].clone())
            .collect();
        let derive_lazy_topup_key4 = |registration_index: ChildIndex, state: AddressState| {
            let account_type = AccountType::IdentityTopUp { registration_index };
            let mut probe_wallet = wallet.clone();
            probe_wallet.add_account(account_type, None).unwrap();
            let probe_info = ManagedWalletInfo::from_wallet(&probe_wallet, 0);
            let pool = &probe_info
                .accounts
                .identity_topup
                .get(&registration_index)
                .unwrap()
                .managed_account_type()
                .address_pools()[0];
            let mut key4 = pool.addresses()[&4].clone();
            key4.state = state;
            DerivedAddressInfo {
                account_type,
                pool_type: pool.pool_type(),
                info: key4,
            }
        };
        let lazy_reserved = derive_lazy_topup_key4(
            ChildIndex::new_const(2),
            AddressState::Reserved { at: 9_104 },
        );
        let lazy_used = derive_lazy_topup_key4(ChildIndex::new_const(3), AddressState::Used);
        (bip44_address, pool_type, infos, lazy_reserved, lazy_used)
    };

    let funding = spend_of(&[outside(71)], vec![pay(2_000_000, &bip44_address)]);
    mine(&manager, wallet_id, funding, 300).await;
    persist_events(&manager, &persister, &mut events).await;

    let topup_pool_rows = |store: &SqlitePersister| -> Vec<(u32, bool, Option<i64>)> {
        let conn = store.lock_conn_for_test();
        let mut stmt = conn
            .prepare(
                "SELECT address_index, used, reserved_at FROM core_address_pool \
                 WHERE wallet_id = ?1 AND account_type = 'asset_lock_address_topup' \
                 ORDER BY address_index",
            )
            .unwrap();
        stmt.query_map(params![wallet_id.as_slice()], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
    };
    let topup_evidence_rows = |store: &SqlitePersister| -> Vec<(u32, i64, Option<i64>)> {
        let conn = store.lock_conn_for_test();
        let mut stmt = conn
            .prepare(
                "SELECT address_index, state, reserved_at FROM core_credit_key_evidence \
                 WHERE wallet_id = ?1 AND account_type = 'asset_lock_address_topup' \
                 ORDER BY address_index",
            )
            .unwrap();
        stmt.query_map(params![wallet_id.as_slice()], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
    };
    let make_topup_evidence = |idx: usize, state: AddressState| {
        let mut info = topup_infos[idx].clone();
        info.state = state;
        DerivedAddressInfo {
            account_type: AccountType::AssetLockAddressTopUp,
            pool_type: topup_pool_type,
            info,
        }
    };
    let external_asset_lock = |seed: u8, credit_addr: &Address| {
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

    // 1. Persist V027 credit-key evidence for AssetLockAddressTopUp[0..=4]
    //    (0..=2 Used, 3..=4 Reserved) plus V027-only Reserved/Used at index 4
    //    for missing lazy IdentityTopUp[2] and IdentityTopUp[3] accounts, with
    //    NO confirmed asset-lock transactions. Durable core_address_pool stays
    //    at the 5 initial Available rows while V027 evidence lives separately
    //    in core_credit_key_evidence.
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    credit_key_evidence: vec![
                        make_topup_evidence(0, AddressState::Used),
                        make_topup_evidence(1, AddressState::Used),
                        make_topup_evidence(2, AddressState::Used),
                        make_topup_evidence(3, AddressState::Reserved { at: 9_003 }),
                        make_topup_evidence(4, AddressState::Reserved { at: 9_004 }),
                        lazy_topup_reserved_key4,
                        lazy_topup_used_key4,
                    ],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        topup_pool_rows(&persister),
        (0..5u32).map(|i| (i, false, None)).collect::<Vec<_>>(),
        "V027 credit-key evidence must leave the 5 initial core_address_pool rows untouched"
    );
    assert_eq!(
        topup_evidence_rows(&persister),
        vec![
            (0, 2, None),
            (1, 2, None),
            (2, 2, None),
            (3, 1, Some(9_003)),
            (4, 1, Some(9_004)),
        ]
    );

    drop(events);
    drop(manager);
    drop(persister);

    // Restart: V027 overlays 0..=4 (Used/Reserved) and must NOT unlock index 5.
    // Missing lazy IdentityTopUp[2] (Reserved at 4) and IdentityTopUp[3] (Used
    // at 4) persist xpub on first attempt while skipping unknown initial rows
    // 0..=4 and refusing issuance.
    let reopened1 = Arc::new(SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap());
    let restarted1 = hydrated_manager(Arc::clone(&reopened1)).await;
    assert!(!reopened1.last_load_degradation().degraded);
    {
        let pw = restarted1.get_wallet(&wallet_id).await.unwrap();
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
            .expect_err("V027 Used/Reserved rows alone must never unlock index 5");
        assert!(
            err.to_string().contains("No unused addresses available"),
            "unexpected error when V027 rows exhaust 0..=4: {err}"
        );
        for (label, id_idx) in [("Reserved", 2u32), ("Used", 3u32)] {
            let err = pw
                .asset_locks()
                .build_asset_lock_transaction(
                    60_000,
                    0,
                    AssetLockFundingType::IdentityTopUp,
                    id_idx,
                    &signer,
                )
                .await
                .expect_err("attempt 1 on floored lazy IdentityTopUp must refuse");
            assert!(
                err.to_string()
                    .contains("up to index 4 may already be handed out"),
                "{label} lazy IdentityTopUp[{id_idx}] attempt 1 unexpected error: {err}"
            );
        }
    }
    {
        let conn = reopened1.lock_conn_for_test();
        let lazy_pool_rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM core_address_pool \
                 WHERE wallet_id = ?1 AND account_type = 'identity_topup'",
                params![wallet_id.as_slice()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            lazy_pool_rows, 0,
            "lazy IdentityTopUp init under floor 4 must skip persisting unknown rows 0..=4"
        );
    }

    // 2. Add a sparse V027 Reserved row at index 5 (separate from core_address_pool),
    //    then replay confirmed blocks paying AssetLockAddressTopUp[0..=4] via normal scan.
    reopened1
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    credit_key_evidence: vec![make_topup_evidence(
                        5,
                        AddressState::Reserved { at: 12_345 },
                    )],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    {
        let wm_arc = restarted1.wallet_manager_arc();
        for (idx, info) in topup_infos[..5].iter().enumerate() {
            let idx_u8 = u8::try_from(idx).unwrap();
            let lock = external_asset_lock(80 + idx_u8, &info.address);
            mine(&wm_arc, wallet_id, lock, 310 + u32::from(idx_u8)).await;
        }
    }
    assert!(restarted1.shutdown().await.all_clean());
    assert_eq!(
        topup_pool_rows(&reopened1),
        (0..5u32).map(|i| (i, true, None)).collect::<Vec<_>>(),
        "confirmed scan must keep only the 5 initial core_address_pool rows (all Used)"
    );
    assert_eq!(
        topup_evidence_rows(&reopened1),
        vec![
            (0, 2, None),
            (1, 2, None),
            (2, 2, None),
            (3, 2, None),
            (4, 2, None),
            (5, 1, Some(12_345)),
        ],
        "sparse V027 reservation at index 5 must remain separate in core_credit_key_evidence"
    );
    drop(restarted1);
    drop(reopened1);

    // Restart: V027 preserves index 5 as Reserved first, then confirmed 0..=4 extend
    // the frontier to 4 + 5 = 9 (NOT 10), so the public no-key-source build selects index 6.
    let reopened2 = Arc::new(SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap());
    {
        let loaded2 = reopened2.load().unwrap();
        let pool2 = &loaded2.wallets[&wallet_id]
            .wallet_info
            .accounts
            .asset_lock_address_topup
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0];
        for idx in 0..5u32 {
            assert!(pool2.addresses()[&idx].is_used());
        }
        assert_eq!(
            pool2.addresses()[&5].state,
            AddressState::Reserved { at: 12_345 },
            "V027 Reserved state on index 5 must be preserved ahead of confirmed-credit extension"
        );
        assert_eq!(
            pool2.highest_generated(),
            Some(9),
            "confirmed 0..=4 unlock up to index 9; unconfirmed V027 index 5 must not unlock 10"
        );
        for (id_idx, expected_state) in [
            (2u32, AddressState::Reserved { at: 9_104 }),
            (3u32, AddressState::Used),
        ] {
            let lazy_pool = &loaded2.wallets[&wallet_id]
                .wallet_info
                .accounts
                .identity_topup
                .get(&ChildIndex::new(id_idx).unwrap())
                .expect("persisted lazy IdentityTopUp account must reopen")
                .managed_account_type()
                .address_pools()[0];
            assert_eq!(
                lazy_pool.highest_generated(),
                Some(4),
                "V027-only IdentityTopUp[{id_idx}] must not extend frontier without confirmation"
            );
            for idx in 0..4u32 {
                assert!(
                    lazy_pool.addresses()[&idx].is_used(),
                    "unstored index {idx} below V027 occupied index 4 on IdentityTopUp[{id_idx}] must stay closed across reopen"
                );
            }
            assert_eq!(lazy_pool.addresses()[&4].state, expected_state);
        }
    }
    let restarted2 = hydrated_manager(Arc::clone(&reopened2)).await;
    assert!(!reopened2.last_load_degradation().degraded);
    {
        let pw2 = restarted2.get_wallet(&wallet_id).await.unwrap();
        // Attempt 2 after reopen without new confirmation: lazy IdentityTopUp[2]
        // and IdentityTopUp[3] must still refuse rather than issuing keys 0..3.
        for (label, id_idx) in [("Reserved", 2u32), ("Used", 3u32)] {
            let err = pw2
                .asset_locks()
                .build_asset_lock_transaction(
                    60_000,
                    0,
                    AssetLockFundingType::IdentityTopUp,
                    id_idx,
                    &signer,
                )
                .await
                .expect_err("attempt 2 after reopen without confirmation must still refuse");
            assert!(
                err.to_string().contains("No unused addresses available"),
                "{label} lazy IdentityTopUp[{id_idx}] attempt 2 unexpected error: {err}"
            );
        }
        let (tx6, path6) = pw2
            .asset_locks()
            .build_asset_lock_transaction(
                60_000,
                0,
                AssetLockFundingType::AssetLockAddressTopUp,
                0,
                &signer,
            )
            .await
            .expect("confirmed 0..=4 must unlock index 6 while skipping V027 Reserved index 5");
        assert_eq!(credit_path_index(&path6), 6);
        let Some(TransactionPayload::AssetLockPayloadType(payload6)) =
            &tx6.special_transaction_payload
        else {
            panic!("expected asset lock payload");
        };
        assert_eq!(
            payload6.credit_outputs[0].script_pubkey,
            topup_infos[6].address.script_pubkey()
        );
    }

    // 3. Confirming index 5 on chain upgrades V027 Reserved -> Used and unlocks index 10.
    {
        let wm_arc = restarted2.wallet_manager_arc();
        let lock5 = external_asset_lock(95, &topup_infos[5].address);
        mine(&wm_arc, wallet_id, lock5, 315).await;
    }
    assert!(restarted2.shutdown().await.all_clean());
    assert_eq!(
        topup_pool_rows(&reopened2),
        (0..5u32).map(|i| (i, true, None)).collect::<Vec<_>>(),
        "core_address_pool must still retain only the 5 initial rows after confirming index 5"
    );
    assert_eq!(
        topup_evidence_rows(&reopened2),
        (0..6u32).map(|i| (i, 2, None)).collect::<Vec<_>>(),
        "confirming index 5 must monotonically upgrade its V027 row from Reserved to Used"
    );
    drop(restarted2);
    drop(reopened2);

    let reopened3 = Arc::new(SqlitePersister::open(SqlitePersisterConfig::new(&path)).unwrap());
    let loaded3 = reopened3.load().unwrap();
    assert!(!reopened3.last_load_degradation().degraded);
    let pool3 = &loaded3.wallets[&wallet_id]
        .wallet_info
        .accounts
        .asset_lock_address_topup
        .as_ref()
        .unwrap()
        .managed_account_type()
        .address_pools()[0];
    assert!(pool3.addresses()[&5].is_used());
    assert_eq!(pool3.addresses()[&5].reserved_at(), None);
    assert_eq!(
        pool3.highest_generated(),
        Some(10),
        "confirmed index 5 must advance the frontier to 5 + 5 = 10"
    );
    assert!(pool3.addresses()[&10].is_available());
}

/// Chronology, same-block persisted positions, and independent duplicate
/// protection hold end-to-end across SQLite restarts and the public
/// `build_asset_lock_transaction` path.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_enforce_chronology_same_height_and_duplicate_protection_across_restart() {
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

        register_wallet(&persister, wallet_id, wallet, snapshot_pools(info));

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
