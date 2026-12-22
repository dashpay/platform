//! A lock whose finality wait the manager cancelled, through SQLite in Manual mode, which keeps a
//! store in its buffer until a flush: the cancelled wait leaves the lock's buffered row as it is,
//! the host flushes the store before closing it, and a manager over the reopened file resumes the
//! lock.

use std::path::Path;
use std::sync::Arc;

use dash_sdk::dpp::prelude::AssetLockProof;
use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::{Address, InstantLock, Network, OutPoint, ScriptBuf, Transaction, TxOut};
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::transaction_record::{TransactionDirection, TransactionRecord};
use key_wallet::transaction_checking::{TransactionContext, TransactionType};
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use platform_wallet::changeset::{
    CoreChangeSet, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use platform_wallet::test_support::{
    identity_registration_address, track_new_asset_lock, wait_for_chain_lock_proof,
};
use platform_wallet::{
    AssetLockStatus, PlatformEventHandler, PlatformWalletError, PlatformWalletManager,
    TrackedAssetLock,
};

use crate::common::{fresh_persister_with_mode, FlushMode, SqlitePersister, SqlitePersisterConfig};

struct Noop;
impl platform_wallet::events::EventHandler for Noop {}
impl PlatformEventHandler for Noop {}

async fn manager(persister: Arc<SqlitePersister>) -> PlatformWalletManager<SqlitePersister> {
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .build()
        .expect("mock sdk");
    let manager = PlatformWalletManager::new(Arc::new(sdk), persister, Arc::new(Noop));
    manager.load_from_persistor().await.expect("load");
    manager
}

/// A broadcast identity-registration lock crediting `credit`, and its funding transaction's record
/// holding the InstantSend lock: what a ChainLock wait does not settle for, and a resume does.
fn broadcast_lock(credit: &Address) -> (TrackedAssetLock, TransactionRecord) {
    let transaction = Transaction {
        version: 3,
        lock_time: 0,
        input: vec![],
        output: vec![TxOut {
            value: 1_000_000,
            script_pubkey: ScriptBuf::new_op_return(&[]),
        }],
        special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(
            AssetLockPayload {
                version: 1,
                credit_outputs: vec![TxOut {
                    value: 1_000_000,
                    script_pubkey: credit.script_pubkey(),
                }],
            },
        )),
    };
    let out_point = OutPoint::new(transaction.txid(), 0);
    let record = TransactionRecord::new(
        transaction.clone(),
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
        TransactionContext::InstantSend(InstantLock::default()),
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        Vec::new(),
        Vec::new(),
        0,
    );
    let lock = TrackedAssetLock {
        operation_id: None,
        out_point,
        transaction,
        account_index: 0,
        funding_type: AssetLockFundingType::IdentityRegistration,
        identity_index: 0,
        amount: 1_000_000,
        status: AssetLockStatus::Broadcast,
        proof: None,
        shielded_recipient: None,
        identity_recipient: None,
        minimum_recipient_credits: None,
    };
    (lock, record)
}

/// Builds the lock in a wallet of a manager over `persister`, cancels the manager's waits, and
/// closes as a host does: shutdown, then a flush of the store before it is released. Returns what
/// the ChainLock wait for the lock ended with, the wallet's id and the lock's outpoint.
async fn cancel_the_wait(persister: SqlitePersister) -> (PlatformWalletError, [u8; 32], OutPoint) {
    let persister = Arc::new(persister);
    let manager = manager(Arc::clone(&persister)).await;
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &[7; 64],
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("create wallet");
    let wallet_id = wallet.wallet_id();
    let (lock, record) = broadcast_lock(&identity_registration_address(&wallet).await);
    let out_point = lock.out_point;
    persister
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    records: vec![record],
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .expect("store the record");
    persister.flush(wallet_id).expect("flush the wallet");

    track_new_asset_lock(&wallet, lock).await;
    manager.cancel_pending_asset_lock_waits();
    let error = wait_for_chain_lock_proof(&wallet, &out_point)
        .await
        .expect_err("the cancelled wait ends without a proof");

    drop(wallet);
    let _ = manager.shutdown().await;
    drop(manager);
    persister
        .flush(wallet_id)
        .expect("the host flushes before closing");
    drop(persister);
    (error, wallet_id, out_point)
}

fn reopen(path: &Path) -> SqlitePersister {
    SqlitePersister::open(SqlitePersisterConfig::new(path).with_flush_mode(FlushMode::Manual))
        .expect("reopen")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_resume_after_a_restart_a_lock_whose_wait_was_cancelled_before_the_host_flushed() {
    let (persister, _tmp, path) = fresh_persister_with_mode(FlushMode::Manual);
    let (error, wallet_id, out_point) = cancel_the_wait(persister).await;
    assert!(
        matches!(
            error,
            PlatformWalletError::FinalityCancelled { out_point: cancelled } if cancelled == out_point
        ),
        "{error:?}"
    );

    let restarted = manager(Arc::new(reopen(&path))).await;
    let wallet = restarted.get_wallet(&wallet_id).await.expect("wallet");
    let (proof, _path) = wallet
        .asset_locks()
        .resume_asset_lock(&out_point, None)
        .await
        .expect("the restarted manager resumes the lock");
    assert!(matches!(proof, AssetLockProof::Instant(_)), "{proof:?}");
    drop(wallet);
    let _ = restarted.shutdown().await;
}
