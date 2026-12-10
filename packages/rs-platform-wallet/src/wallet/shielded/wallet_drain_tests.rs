//! Wallet-level drain lifecycle tests: registration, resume, completion and
//! status over a recording persistence backend. The Type18 network path is
//! covered at the manager level in `fund_from_asset_lock.rs`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::{Network, OutPoint, ScriptBuf, Transaction, TxOut};
use dpp::address_funds::PlatformAddress;
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::prelude::AssetLockProof;
use dpp::version::PlatformVersion;
use key_wallet::account::StandardAccountType;
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::{
    AssetLockFundingAccount, AssetLockFundingType,
};
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet::Wallet;
use tokio::sync::Notify;

use crate::broadcast_outcome::test_sdks::cold_sdk_refusing_connections;
use crate::broadcaster::SpvBroadcaster;
use crate::changeset::{
    AssetLockEntry, ClientStartState, ClientWalletStartState, PersistenceCapabilities,
    PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::error::{PaymentDelivery, PlatformWalletError};
use crate::events::PlatformEventManager;
use crate::spv::SpvRuntime;
use crate::test_support::{
    cold_mock_sdk_on_network_at, funded_wallet_manager, pinned_mock_sdk_on_network_at, WalletSigner,
};
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::asset_lock::{
    AssetLockFunding, AssetLockOperationContext, AssetLockOperationState,
};
use crate::wallet::persister::WalletPersister;
use crate::wallet::PlatformWallet;

use super::keys::AccountViewingKeys;
use super::{FileBackedShieldedStore, NetworkShieldedCoordinator, OrchardKeySet};

const OPERATION_ID: [u8; 16] = [0x33; 16];

/// A pending drain lock (Core finality proven, Platform side unresolved)
/// tagged with [`OPERATION_ID`], plus the viewing keys of its recipient.
fn drain_lock_fixture() -> (TrackedAssetLock, BTreeMap<u32, AccountViewingKeys>) {
    let keys = OrchardKeySet::from_seed(&[0x42; 32], Network::Testnet, 0)
        .unwrap()
        .viewing_keys();
    let secret = dpp::dashcore::crypto::ecdsa::EcdsaSecretKey::from_bytes(&[0x11; 32]).unwrap();
    let public = dashcore::PublicKey::new(secret.public_key());
    let transaction = Transaction {
        version: 3,
        lock_time: 0,
        input: vec![],
        output: vec![],
        special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(
            AssetLockPayload {
                version: 1,
                credit_outputs: vec![TxOut {
                    value: 10_000,
                    script_pubkey: ScriptBuf::new_p2pkh(&public.pubkey_hash()),
                }],
            },
        )),
    };
    let out_point = OutPoint::new(transaction.txid(), 0);
    let proof = AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: 42,
        out_point,
    });
    (
        TrackedAssetLock {
            operation_id: Some(OPERATION_ID),
            out_point,
            transaction,
            account_index: 0,
            funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
            identity_index: 0,
            amount: 10_000,
            status: AssetLockStatus::RecoveredFromChain,
            proof: Some(proof),
            shielded_recipient: None,
        },
        BTreeMap::from([(0, keys)]),
    )
}

/// Buffered backend with inline-commit and failure switches. `committed`
/// is what a restart restores; `staged` is what a flush commits.
struct RecoveryPersistence {
    wallet: Wallet,
    info: ManagedWalletInfo,
    committed: Mutex<BTreeMap<OutPoint, AssetLockEntry>>,
    staged: Mutex<BTreeMap<OutPoint, AssetLockEntry>>,
    fail_store: AtomicBool,
    fail_flush: AtomicBool,
    /// Fails the next store that carries an asset-lock row, and only it.
    fail_next_lock_store: AtomicBool,
    /// Fails the next flush only.
    fail_next_flush: AtomicBool,
    commits_inline: AtomicBool,
    fail_load: AtomicBool,
    records_recipients: AtomicBool,
    /// Transactions [`InstantSendingSpv`] accepted, with the InstantLock it
    /// recorded for each: their Core record reads as locked by it, so a
    /// fresh lock's proof resolves at once.
    instant_locked: Mutex<
        BTreeMap<
            dashcore::Txid,
            (
                Transaction,
                dashcore::ephemerealdata::instant_lock::InstantLock,
            ),
        >,
    >,
}

impl PlatformWalletPersistence for RecoveryPersistence {
    fn store_commits_inline(&self) -> bool {
        self.commits_inline.load(Ordering::SeqCst)
    }
    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        if self.records_recipients.load(Ordering::SeqCst) {
            PersistenceCapabilities::WALLET_DRAIN
                .union(PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS)
        } else {
            PersistenceCapabilities::WALLET_DRAIN
        }
    }
    fn store(
        &self,
        _wallet_id: [u8; 32],
        cs: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if self.fail_store.load(Ordering::SeqCst)
            || (cs
                .asset_locks
                .as_ref()
                .is_some_and(|locks| !locks.asset_locks.is_empty())
                && self.fail_next_lock_store.swap(false, Ordering::SeqCst))
        {
            return Err(PersistenceError::backend("store failed"));
        }
        if let Some(cs) = cs.asset_locks {
            let mut staged = self.staged.lock().unwrap();
            staged.extend(cs.asset_locks);
            // A removal cancels a row that is still only staged; committed
            // rows are kept so tests can read what a broadcast saw.
            for out_point in &cs.removed {
                staged.remove(out_point);
            }
        }
        if self.store_commits_inline() {
            self.commit_staged();
        }
        Ok(())
    }
    fn flush(&self, _wallet_id: [u8; 32]) -> Result<(), PersistenceError> {
        if self.fail_flush.load(Ordering::SeqCst)
            || self.fail_next_flush.swap(false, Ordering::SeqCst)
        {
            return Err(PersistenceError::backend("flush failed"));
        }
        self.commit_staged();
        Ok(())
    }
    fn get_core_tx_record(
        &self,
        _wallet_id: [u8; 32],
        txid: &dashcore::Txid,
    ) -> Result<
        Option<key_wallet::managed_account::transaction_record::TransactionRecord>,
        PersistenceError,
    > {
        use key_wallet::managed_account::transaction_record::{
            TransactionDirection, TransactionRecord,
        };
        use key_wallet::transaction_checking::{TransactionContext, TransactionType};
        Ok(self
            .instant_locked
            .lock()
            .unwrap()
            .get(txid)
            .map(|(tx, lock)| {
                TransactionRecord::new(
                    tx.clone(),
                    key_wallet::account::AccountType::Standard {
                        index: ChildIndex::ZERO,
                        standard_account_type: StandardAccountType::BIP44Account,
                    },
                    TransactionContext::InstantSend(lock.clone()),
                    TransactionType::Standard,
                    TransactionDirection::Outgoing,
                    Vec::new(),
                    Vec::new(),
                    0,
                )
            }))
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        if self.fail_load.load(Ordering::SeqCst) {
            return Err(PersistenceError::backend("load failed"));
        }
        let locks = self
            .committed
            .lock()
            .unwrap()
            .iter()
            .map(|(out_point, row)| {
                (
                    *out_point,
                    TrackedAssetLock {
                        operation_id: row.operation_id,
                        out_point: *out_point,
                        transaction: row.transaction.clone(),
                        account_index: row.account_index,
                        funding_type: row.funding_type,
                        identity_index: row.identity_index,
                        amount: row.amount_duffs,
                        status: row.status.clone(),
                        proof: row.proof.clone(),
                        shielded_recipient: row.shielded_recipient,
                    },
                )
            })
            .collect();
        Ok(ClientStartState {
            wallets: BTreeMap::from([(
                self.wallet.compute_wallet_id(),
                ClientWalletStartState {
                    dashpay_backfill: Default::default(),
                    funding_issuance_floors: Default::default(),
                    wallet: self.wallet.clone(),
                    wallet_info: self.info.clone(),
                    identity_manager: Default::default(),
                    unused_asset_locks: BTreeMap::from([(0, locks)]),
                    unconfirmed_outgoing_txs: vec![],
                },
            )]),
            ..Default::default()
        })
    }
}

impl RecoveryPersistence {
    fn commit_staged(&self) {
        self.committed
            .lock()
            .unwrap()
            .extend(self.staged.lock().unwrap().clone());
    }

    fn committed_status(&self, out_point: &OutPoint) -> AssetLockStatus {
        self.committed.lock().unwrap()[out_point].status.clone()
    }
}

struct TestDirectory(std::path::PathBuf);
impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn wallet_fixture(
    lock: &TrackedAssetLock,
    keys: BTreeMap<u32, AccountViewingKeys>,
) -> (
    PlatformWallet,
    Arc<RecoveryPersistence>,
    Arc<NetworkShieldedCoordinator>,
    TestDirectory,
) {
    let (wallet, persistence, coordinator, dir, _) = signed_wallet_fixture(lock, keys).await;
    (wallet, persistence, coordinator, dir)
}

/// [`wallet_fixture`] plus a signer over the fixture wallet's own seed, for
/// tests whose funding has to build and sign a fresh Core lock.
async fn signed_wallet_fixture(
    lock: &TrackedAssetLock,
    keys: BTreeMap<u32, AccountViewingKeys>,
) -> (
    PlatformWallet,
    Arc<RecoveryPersistence>,
    Arc<NetworkShieldedCoordinator>,
    TestDirectory,
    WalletSigner,
) {
    signed_wallet_fixture_with(lock, keys, false).await
}

/// An SPV channel that accepts every broadcast and records the transaction
/// as InstantSend-locked in the persistence backend, so a fresh lock is
/// broadcast and gets its proof without a network.
struct InstantSendingSpv {
    persistence: Arc<RecoveryPersistence>,
}

#[async_trait::async_trait]
impl crate::broadcaster::SpvChannel for InstantSendingSpv {
    async fn broadcast_and_wait(
        &self,
        transaction: &Transaction,
        _timeout: Option<std::time::Duration>,
    ) -> Result<dash_spv::BroadcastResult, crate::broadcaster::BroadcastError> {
        // A lock of this transaction: its txid and the outpoints Dash Core
        // locks for it. The quorum fields keep their defaults (no signature
        // is checked).
        let lock = dashcore::ephemerealdata::instant_lock::InstantLock {
            txid: transaction.txid(),
            inputs: dashcore::ephemerealdata::instant_lock::InstantLock::lock_inputs(transaction),
            ..Default::default()
        };
        self.persistence
            .instant_locked
            .lock()
            .unwrap()
            .insert(transaction.txid(), (transaction.clone(), lock));
        Ok(dash_spv::BroadcastResult::Accepted { relayed_by: 1 })
    }

    async fn wait_until_ready(&self, _timeout: std::time::Duration) -> bool {
        true
    }
}

/// [`signed_wallet_fixture`]; with `instant_send`, Core broadcasts go
/// through [`InstantSendingSpv`] instead of a never-started SPV client.
async fn signed_wallet_fixture_with(
    lock: &TrackedAssetLock,
    keys: BTreeMap<u32, AccountViewingKeys>,
    instant_send: bool,
) -> (
    PlatformWallet,
    Arc<RecoveryPersistence>,
    Arc<NetworkShieldedCoordinator>,
    TestDirectory,
    WalletSigner,
) {
    signed_wallet_fixture_on(lock, keys, instant_send, latest_mock_sdk()).await
}

/// A mock SDK on testnet pinned to the latest protocol version.
fn latest_mock_sdk() -> Arc<dash_sdk::Sdk> {
    Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap(),
    )
}

/// [`signed_wallet_fixture_with`], on `sdk`.
async fn signed_wallet_fixture_on(
    lock: &TrackedAssetLock,
    keys: BTreeMap<u32, AccountViewingKeys>,
    instant_send: bool,
    sdk: Arc<dash_sdk::Sdk>,
) -> (
    PlatformWallet,
    Arc<RecoveryPersistence>,
    Arc<NetworkShieldedCoordinator>,
    TestDirectory,
    WalletSigner,
) {
    let (wallet, persistence, signer) =
        unconfigured_wallet_fixture_on(lock, keys.clone(), instant_send, sdk).await;
    let dir =
        TestDirectory(std::env::temp_dir().join(format!("wallet_drain_{}", rand::random::<u64>())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("shielded.sqlite");
    let store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    let coordinator = Arc::new(NetworkShieldedCoordinator::new(
        wallet.sdk.clone(),
        Network::Testnet,
        path,
        store,
    ));
    wallet
        .attach_shielded_coordinator_for_test(&coordinator)
        .await;
    if !keys.is_empty() {
        coordinator
            .register_wallet(
                wallet.wallet_id(),
                keys,
                WalletPersister::new(wallet.wallet_id(), persistence.clone()),
            )
            .await
            .unwrap();
    }
    (wallet, persistence, coordinator, dir, signer)
}

/// [`signed_wallet_fixture`] before any `configure_shielded`: the wallet has
/// no shielded coordinator.
async fn unconfigured_wallet_fixture(
    lock: &TrackedAssetLock,
    keys: BTreeMap<u32, AccountViewingKeys>,
) -> (PlatformWallet, Arc<RecoveryPersistence>, WalletSigner) {
    unconfigured_wallet_fixture_with(lock, keys, false).await
}

/// [`unconfigured_wallet_fixture`]; with `instant_send`, Core broadcasts go
/// through [`InstantSendingSpv`] instead of a never-started SPV client.
async fn unconfigured_wallet_fixture_with(
    lock: &TrackedAssetLock,
    keys: BTreeMap<u32, AccountViewingKeys>,
    instant_send: bool,
) -> (PlatformWallet, Arc<RecoveryPersistence>, WalletSigner) {
    unconfigured_wallet_fixture_on(lock, keys, instant_send, latest_mock_sdk()).await
}

/// [`unconfigured_wallet_fixture_with`], on `sdk`.
async fn unconfigured_wallet_fixture_on(
    lock: &TrackedAssetLock,
    keys: BTreeMap<u32, AccountViewingKeys>,
    instant_send: bool,
    sdk: Arc<dash_sdk::Sdk>,
) -> (PlatformWallet, Arc<RecoveryPersistence>, WalletSigner) {
    let (manager, id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let (stored_wallet, info) = {
        let manager = manager.read().await;
        let (wallet, info) = manager.get_wallet_and_info(&id).unwrap();
        (wallet.clone(), info.core_wallet.clone())
    };
    let persistence = Arc::new(RecoveryPersistence {
        wallet: stored_wallet,
        info,
        committed: Mutex::new(BTreeMap::from([(lock.out_point, lock.into())])),
        staged: Mutex::new(BTreeMap::new()),
        fail_store: AtomicBool::new(false),
        fail_flush: AtomicBool::new(false),
        fail_next_lock_store: AtomicBool::new(false),
        fail_next_flush: AtomicBool::new(false),
        // Drains admit inline-committing backends only; the buffered mode
        // exists for `should_refuse_drain_on_a_buffered_persistence_backend`.
        commits_inline: AtomicBool::new(true),
        fail_load: AtomicBool::new(false),
        records_recipients: AtomicBool::new(true),
        instant_locked: Mutex::new(BTreeMap::new()),
    });
    let broadcaster = if instant_send {
        SpvBroadcaster::from_channel(Arc::new(InstantSendingSpv {
            persistence: persistence.clone(),
        }))
    } else {
        SpvBroadcaster::new(Arc::new(SpvRuntime::new(
            manager.clone(),
            Arc::new(PlatformEventManager::new(vec![])),
        )))
    };
    let wallet = PlatformWallet::new(
        sdk,
        id,
        manager.clone(),
        generation,
        Arc::new(Notify::new()),
        persistence.clone(),
        Arc::new(broadcaster),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        crate::changeset::DurableCursors::default(),
        Default::default(),
    );
    manager
        .write()
        .await
        .get_wallet_info_mut(&id)
        .unwrap()
        .tracked_asset_locks
        .insert(lock.out_point, lock.clone());
    *wallet.shielded_keys.write().await = Some(keys);
    (wallet, persistence, signer)
}

/// A fresh wallet handle whose live tracked locks come from `persistence`'s
/// committed rows, as after a process restart.
async fn restart_wallet(
    old: PlatformWallet,
    persistence: Arc<RecoveryPersistence>,
) -> PlatformWallet {
    let restored = persistence
        .load()
        .unwrap()
        .wallets
        .remove(&old.wallet_id())
        .unwrap();
    old.wallet_manager
        .write()
        .await
        .get_wallet_info_mut(&old.wallet_id())
        .unwrap()
        .tracked_asset_locks = restored
        .unused_asset_locks
        .into_values()
        .flatten()
        .collect();
    let spv = Arc::new(SpvRuntime::new(
        old.wallet_manager.clone(),
        Arc::new(PlatformEventManager::new(vec![])),
    ));
    let wallet = PlatformWallet::new(
        old.sdk.clone(),
        old.wallet_id(),
        old.wallet_manager.clone(),
        old.generation.clone(),
        Arc::new(Notify::new()),
        persistence,
        Arc::new(SpvBroadcaster::new(spv)),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        crate::changeset::DurableCursors::default(),
        Default::default(),
    );
    *wallet.shielded_keys.write().await = old.shielded_keys.read().await.clone();
    if let Ok(coordinator) = old.shielded_coordinator().await {
        wallet
            .attach_shielded_coordinator_for_test(&coordinator)
            .await;
    }
    wallet
}

async fn live_status(wallet: &PlatformWallet, out_point: &OutPoint) -> AssetLockStatus {
    wallet
        .asset_locks
        .list_tracked_locks()
        .await
        .into_iter()
        .find(|lock| lock.out_point == *out_point)
        .map(|lock| lock.status)
        .unwrap()
}

#[tokio::test]
async fn should_release_registration_after_returned_prebuild_load_failure() {
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    let (wallet, persistence, _, _dir) = wallet_fixture(&lock, keys).await;
    let (_, _, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    let operation = Arc::new(AssetLockOperationContext::new([0x78; 16]));
    for failed_load in [true, false] {
        persistence.fail_load.store(failed_load, Ordering::SeqCst);
        let result = wallet
            .shielded_fund_from_asset_lock(
                AssetLockFunding::DrainWalletBalance {
                    account_index: 0,
                    minimum_lock_duffs: None,
                    operation: operation.clone(),
                },
                vec![],
                &signer,
                prover,
                None,
                0,
                None,
                None,
                None,
            )
            .await;
        if failed_load {
            assert!(matches!(result, Err(PlatformWalletError::Persistence(_))));
            assert_eq!(operation.snapshot().state, AssetLockOperationState::Pending);
        } else {
            // Reaching ordinary recipient validation proves the abandoned
            // registration no longer blocks this same-context UUID retry.
            // The refusal comes before any lock, so it is `NotSent`.
            let error = result.unwrap_err();
            assert!(matches!(
                error.dispatched_source(),
                PlatformWalletError::AddressOperation(_)
            ));
            assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        }
    }
    assert_eq!(
        wallet
            .shielded_wallet_drain_operation_status(operation.operation_id)
            .await
            .unwrap()
            .state,
        AssetLockOperationState::NotSent
    );
    assert!(operation.snapshot().out_point.is_none());
}

#[tokio::test]
async fn should_release_cancelled_drain_waiting_for_the_shield_guard() {
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    let (wallet, _, _, _dir) = wallet_fixture(&lock, keys).await;
    let (_, _, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    let operation = Arc::new(AssetLockOperationContext::new([0x77; 16]));
    let blocker = wallet.shield_guard.lock().await;
    let mut future = Box::pin(wallet.shielded_fund_from_asset_lock(
        AssetLockFunding::DrainWalletBalance {
            account_index: 0,
            minimum_lock_duffs: None,
            operation: operation.clone(),
        },
        vec![],
        &signer,
        prover,
        None,
        0,
        None,
        None,
        None,
    ));
    assert!(futures::poll!(&mut future).is_pending());
    assert_eq!(
        wallet
            .shielded_wallet_drain_operation_status(operation.operation_id)
            .await
            .unwrap()
            .state,
        AssetLockOperationState::Pending
    );
    drop(future);
    drop(blocker);
    assert_eq!(operation.snapshot().state, AssetLockOperationState::Pending);
    assert_eq!(
        wallet
            .shielded_wallet_drain_operation_status(operation.operation_id)
            .await
            .unwrap()
            .state,
        AssetLockOperationState::NotSent
    );
    let _registration = wallet.register_wallet_drain_operation(operation.clone());
    assert_eq!(
        wallet
            .asset_locks
            .begin_wallet_drain(&operation)
            .await
            .unwrap(),
        None
    );
    assert!(operation.snapshot().out_point.is_none());
}

#[tokio::test]
async fn should_refuse_drain_without_viewing_keys_before_core_funding() {
    for empty_binding in [false, true] {
        let (mut lock, keys) = drain_lock_fixture();
        lock.operation_id = None;
        let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
        let (wallet, persistence, _, _dir) = wallet_fixture(&lock, keys.clone()).await;
        *wallet.shielded_keys.write().await = empty_binding.then(BTreeMap::new);
        let (_, _, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let prover: &'static super::prover::CachedOrchardProver =
            &super::prover::CachedOrchardProver;
        let operation = Arc::new(AssetLockOperationContext::new([0x97; 16]));
        let error = wallet
            .shielded_fund_from_asset_lock(
                AssetLockFunding::DrainWalletBalance {
                    account_index: 0,
                    minimum_lock_duffs: None,
                    operation: operation.clone(),
                },
                vec![(recipient, None)],
                &signer,
                prover,
                None,
                0,
                None,
                None,
                None,
            )
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("requires bound shielded viewing keys"),
            "{error}"
        );
        assert_eq!(operation.snapshot().state, AssetLockOperationState::NotSent);
        // The error the host gets says what the operation records.
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert!(operation.snapshot().out_point.is_none());
        assert_eq!(persistence.committed.lock().unwrap().len(), 1);
        assert!(persistence.staged.lock().unwrap().is_empty());
        assert_eq!(wallet.asset_locks.list_tracked_locks().await.len(), 1);
        // Binding keys leaves the same UUID available for a fresh attempt.
        *wallet.shielded_keys.write().await = Some(keys);
        let _registration = wallet.register_wallet_drain_operation(operation.clone());
        assert_eq!(
            wallet
                .asset_locks
                .begin_wallet_drain(&operation)
                .await
                .unwrap(),
            None
        );
    }
}

#[tokio::test]
async fn should_keep_a_consumed_legacy_drain_row_pending_and_refuse_generic_consumption() {
    let (mut lock, keys) = drain_lock_fixture();
    lock.status = AssetLockStatus::Consumed;
    let (wallet, persistence, _, _dir) = wallet_fixture(&lock, keys).await;
    // Generic consumption never manufactures a drain completion, and nothing
    // short of `complete_wallet_drain` can write the receipt.
    assert!(wallet
        .asset_locks
        .consume_asset_lock(&lock.out_point)
        .await
        .is_err());
    assert!(wallet
        .asset_locks
        .advance_asset_lock_status(&lock.out_point, AssetLockStatus::DrainCompleted, None)
        .await
        .is_err());
    assert_eq!(
        persistence.committed_status(&lock.out_point),
        AssetLockStatus::Consumed
    );
    let wallet = restart_wallet(wallet, persistence).await;
    let status = wallet
        .shielded_wallet_drain_operation_status(OPERATION_ID)
        .await
        .unwrap();
    assert_eq!(status.state, AssetLockOperationState::Pending);
    assert_eq!(status.out_point, Some(lock.out_point));
}

#[tokio::test]
async fn should_evict_completed_context_after_last_lease_and_keep_pending_context() {
    for complete_while_registered in [false, true] {
        let (lock, keys) = drain_lock_fixture();
        let (wallet, _, _, _dir) = wallet_fixture(&lock, keys).await;
        let operation = Arc::new(AssetLockOperationContext::new(OPERATION_ID));
        operation.set(AssetLockOperationState::Pending, Some(lock.out_point));
        let weak = Arc::downgrade(&operation);
        let owner = wallet.register_wallet_drain_operation(operation.clone());
        let contender = wallet.register_wallet_drain_operation(Arc::new(
            AssetLockOperationContext::new(OPERATION_ID),
        ));
        drop(operation);
        let leases = if complete_while_registered {
            Some((owner, contender))
        } else {
            drop((owner, contender));
            assert!(
                weak.upgrade().is_some(),
                "pending checkpoint must remain retained"
            );
            None
        };
        wallet
            .asset_locks
            .complete_wallet_drain(lock.out_point, OPERATION_ID)
            .await
            .unwrap();
        if let Some((owner, contender)) = leases {
            assert_eq!(
                weak.upgrade().unwrap().snapshot().state,
                AssetLockOperationState::Completed
            );
            drop(owner);
            assert!(weak.upgrade().is_some(), "queued caller still owns a lease");
            drop(contender);
        }
        assert!(
            weak.upgrade().is_none(),
            "completed context must be evicted"
        );
        // A later status read of the durable receipt also releases a newly
        // registered context once that caller's final lease leaves.
        let restored = Arc::new(AssetLockOperationContext::new(OPERATION_ID));
        let weak = Arc::downgrade(&restored);
        let lease = wallet.register_wallet_drain_operation(restored.clone());
        drop(restored);
        assert_eq!(
            wallet
                .shielded_wallet_drain_operation_status(OPERATION_ID)
                .await
                .unwrap()
                .state,
            AssetLockOperationState::Completed
        );
        drop(lease);
        assert!(weak.upgrade().is_none());
    }
}

#[tokio::test]
async fn should_complete_drain_when_an_inline_commit_flush_notification_fails() {
    let (lock, keys) = drain_lock_fixture();
    let (wallet, persistence, _, _dir) = wallet_fixture(&lock, keys).await;
    persistence.commits_inline.store(true, Ordering::SeqCst);
    persistence.fail_flush.store(true, Ordering::SeqCst);
    wallet
        .asset_locks
        .complete_wallet_drain(lock.out_point, OPERATION_ID)
        .await
        .unwrap();
    assert_eq!(
        persistence.committed_status(&lock.out_point),
        AssetLockStatus::DrainCompleted
    );
    assert_eq!(
        live_status(&wallet, &lock.out_point).await,
        AssetLockStatus::DrainCompleted
    );
    let status = wallet
        .shielded_wallet_drain_operation_status(OPERATION_ID)
        .await
        .unwrap();
    assert_eq!(status.state, AssetLockOperationState::Completed);
    assert_eq!(status.out_point, Some(lock.out_point));
}

#[tokio::test]
async fn should_keep_drain_pending_when_completion_persistence_fails() {
    let (lock, keys) = drain_lock_fixture();
    let (wallet, persistence, _, _dir) = wallet_fixture(&lock, keys).await;
    {
        persistence.fail_store.store(true, Ordering::SeqCst);
        assert!(matches!(
            wallet
                .asset_locks
                .complete_wallet_drain(lock.out_point, OPERATION_ID)
                .await,
            Err(PlatformWalletError::Persistence(_))
        ));
        assert_ne!(
            persistence.committed_status(&lock.out_point),
            AssetLockStatus::DrainCompleted
        );
        assert_ne!(
            live_status(&wallet, &lock.out_point).await,
            AssetLockStatus::DrainCompleted
        );
        let status = wallet
            .shielded_wallet_drain_operation_status(OPERATION_ID)
            .await
            .unwrap();
        assert_eq!(status.state, AssetLockOperationState::Pending);
        assert_eq!(status.out_point, Some(lock.out_point));
    }
    persistence.fail_store.store(false, Ordering::SeqCst);
    wallet
        .asset_locks
        .complete_wallet_drain(lock.out_point, OPERATION_ID)
        .await
        .unwrap();
    let wallet = restart_wallet(wallet, persistence).await;
    assert_eq!(
        wallet
            .shielded_wallet_drain_operation_status(OPERATION_ID)
            .await
            .unwrap()
            .state,
        AssetLockOperationState::Completed
    );
}

/// A buffered backend could commit a retained changeset through a later,
/// unrelated flush, so every drain entry point refuses it before any Core
/// funds move or any row is written; the stored state is left untouched.
#[tokio::test]
async fn should_refuse_drain_on_a_buffered_persistence_backend() {
    let (lock, keys) = drain_lock_fixture();
    let (wallet, persistence, _, _dir) = wallet_fixture(&lock, keys).await;
    persistence.commits_inline.store(false, Ordering::SeqCst);

    fn refused<T: std::fmt::Debug>(result: Result<T, PlatformWalletError>) {
        match result {
            Err(PlatformWalletError::Persistence(message)) => {
                assert!(message.contains("commits each store inline"), "{message}");
            }
            other => panic!("buffered backend must be refused, got {other:?}"),
        }
    }
    refused(
        wallet
            .shielded_wallet_drain_operation_status(OPERATION_ID)
            .await
            .map(|snapshot| snapshot.state),
    );
    refused(
        wallet
            .asset_locks
            .complete_wallet_drain(lock.out_point, OPERATION_ID)
            .await,
    );
    let fresh = Arc::new(AssetLockOperationContext::new([0x77; 16]));
    let _registration = wallet
        .asset_locks
        .register_wallet_drain_operation(fresh.clone());
    refused(wallet.asset_locks.begin_wallet_drain(&fresh).await);
    assert!(fresh.snapshot().out_point.is_none());
    // The generic exact-outpoint resume of a drain's lock applies the same
    // admission policy before anything is built or submitted.
    let (_, _, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
    refused(
        wallet
            .asset_locks
            .resolve_funding_with_is_timeout_fallback(
                AssetLockFunding::FromExistingAssetLock {
                    out_point: lock.out_point,
                    consume_invitation_voucher: false,
                },
                lock.funding_type,
                0,
                None,
                &signer,
                None,
            )
            .await
            .map(|_| ()),
    );
    refused(
        wallet
            .asset_locks
            .resume_asset_lock(&lock.out_point, None)
            .await
            .map(|_| ()),
    );

    assert_ne!(
        persistence.committed_status(&lock.out_point),
        AssetLockStatus::DrainCompleted
    );
    assert!(persistence.staged.lock().unwrap().is_empty());
    assert_eq!(wallet.asset_locks.list_tracked_locks().await.len(), 1);

    // The same backend in inline-commit mode is admitted unchanged.
    persistence.commits_inline.store(true, Ordering::SeqCst);
    assert_eq!(
        wallet
            .shielded_wallet_drain_operation_status(OPERATION_ID)
            .await
            .unwrap()
            .state,
        AssetLockOperationState::Pending
    );
}

#[tokio::test]
async fn should_resume_the_same_lock_for_a_reused_uuid_without_a_second_core_lock() {
    let (lock, keys) = drain_lock_fixture();
    let (wallet, persistence, _, _dir) = wallet_fixture(&lock, keys).await;
    let operation = Arc::new(AssetLockOperationContext::new(OPERATION_ID));
    let registration = wallet.register_wallet_drain_operation(operation.clone());
    assert_eq!(
        wallet
            .asset_locks
            .begin_wallet_drain(&operation)
            .await
            .unwrap(),
        Some(lock.out_point)
    );
    assert_eq!(
        persistence.committed.lock().unwrap().len(),
        1,
        "a reused UUID must never create a second Core lock"
    );
    assert_eq!(operation.snapshot().state, AssetLockOperationState::Pending);
    assert_eq!(operation.snapshot().out_point, Some(lock.out_point));

    wallet
        .asset_locks
        .complete_wallet_drain(lock.out_point, OPERATION_ID)
        .await
        .unwrap();
    assert_eq!(
        operation.snapshot().state,
        AssetLockOperationState::Completed
    );

    // A retry under the completed UUID is refused with the typed error and
    // reports completion; a new UUID is free to start.
    let retry = Arc::new(AssetLockOperationContext::new(OPERATION_ID));
    let _retry_registration = wallet.register_wallet_drain_operation(retry.clone());
    assert!(matches!(
        wallet.asset_locks.begin_wallet_drain(&retry).await,
        Err(PlatformWalletError::AssetLockAlreadyConsumed(out_point)) if out_point == lock.out_point
    ));
    assert_eq!(retry.snapshot().state, AssetLockOperationState::Completed);
    drop(registration);
    let fresh = Arc::new(AssetLockOperationContext::new([0x44; 16]));
    let _fresh_registration = wallet.register_wallet_drain_operation(fresh.clone());
    assert_eq!(
        wallet.asset_locks.begin_wallet_drain(&fresh).await.unwrap(),
        None
    );
}

#[tokio::test]
async fn status_reads_durable_state_without_network_or_guards() {
    let (lock, keys) = drain_lock_fixture();
    let (wallet, _, coordinator, _dir) = wallet_fixture(&lock, keys).await;
    let guard = wallet.shield_guard.lock().await;
    let scan = coordinator.store().write().await;
    let mut future = Box::pin(wallet.shielded_wallet_drain_operation_status(OPERATION_ID));
    let result = futures::poll!(&mut future);
    drop(future);
    assert!(matches!(
        result,
        std::task::Poll::Ready(Ok(snapshot))
            if snapshot.state == AssetLockOperationState::Pending
                && snapshot.out_point == Some(lock.out_point)
    ));
    drop(scan);
    drop(guard);
    wallet
        .asset_locks
        .complete_wallet_drain(lock.out_point, OPERATION_ID)
        .await
        .unwrap();
    assert_eq!(
        wallet
            .shielded_wallet_drain_operation_status(OPERATION_ID)
            .await
            .unwrap()
            .state,
        AssetLockOperationState::Completed
    );
}

/// A resume whose bundle proof fails, through the production prove step:
/// the lock may already have been submitted by the earlier call that left it
/// `ChainLocked`, so the failure is `MaybeSent`, names no lock to resume, and
/// leaves the row as it was.
#[tokio::test]
async fn should_name_no_held_lock_when_a_resumed_shield_fails_to_prove() {
    let (fixture_lock, keys) = drain_lock_fixture();
    let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
    let (wallet, persistence, _, _dir, signer) = signed_wallet_fixture(&fixture_lock, keys).await;
    // A lock large enough to pay the pool fee, so the call reaches proving,
    // paying a credit output of the wallet's own shielded funding account, so
    // the resume can re-derive its key.
    let lock = {
        let mut manager = wallet.wallet_manager.write().await;
        let info = manager.get_wallet_info_mut(&wallet.wallet_id()).unwrap();
        let credit_address = info
            .core_wallet
            .accounts
            .asset_lock_shielded_address_topup
            .as_mut()
            .expect("shielded funding account")
            .next_address(None)
            .expect("an unused funding address");
        let mut lock = fixture_lock.clone();
        lock.transaction.special_transaction_payload =
            Some(TransactionPayload::AssetLockPayloadType(AssetLockPayload {
                version: 1,
                credit_outputs: vec![TxOut {
                    value: 50_000_000,
                    script_pubkey: credit_address.script_pubkey(),
                }],
            }));
        lock.out_point = OutPoint::new(lock.transaction.txid(), 0);
        lock.proof = Some(AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 42,
            out_point: lock.out_point,
        }));
        lock.amount = 50_000_000;
        lock.operation_id = None;
        lock.status = AssetLockStatus::ChainLocked;
        lock.shielded_recipient = Some(recipient.to_raw_bytes());
        info.tracked_asset_locks
            .insert(lock.out_point, lock.clone());
        lock
    };
    persistence
        .committed
        .lock()
        .unwrap()
        .insert(lock.out_point, (&lock).into());
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    // Scoped to this test's wallet: no other test's wallet sees the fault.
    wallet
        .fail_shield_from_asset_lock_proof
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let result = wallet
        .shielded_fund_from_asset_lock(
            AssetLockFunding::FromExistingAssetLock {
                out_point: lock.out_point,
                consume_invitation_voucher: false,
            },
            vec![(recipient, None)],
            &signer,
            prover,
            None,
            0,
            None,
            None,
            None,
        )
        .await;

    let error = result.expect_err("the proof failed");
    assert!(
        error
            .to_string()
            .contains("simulated Orchard proving failure"),
        "the call failed at proving: {error}"
    );
    assert_eq!(error.held_asset_lock(), None, "{error}");
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(
        persistence.committed_status(&lock.out_point),
        AssetLockStatus::ChainLocked
    );
}

/// `shielded_fund_from_asset_lock` hands its `on_asset_lock_built` to the
/// lock builder: the caller hears the outpoint of a fresh lock from the
/// wallet balance, here one the never-started SPV client refuses to send, so
/// the lock is untracked again when the call fails.
#[tokio::test]
async fn should_report_a_fresh_shield_lock_to_the_caller() {
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
    let (wallet, _persistence, _, _dir, signer) = signed_wallet_fixture(&lock, keys).await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

    wallet
        .shielded_fund_from_asset_lock(
            AssetLockFunding::FromWalletBalance {
                amount_duffs: 5_000_000,
                account_index: 0,
                max_fee_duffs: None,
            },
            vec![(recipient, None)],
            &signer,
            prover,
            None,
            0,
            None,
            None,
            Some(&observer),
        )
        .await
        .expect_err("a lock the SPV client refuses to send must fail the call");

    let seen = seen.into_inner().unwrap();
    assert_eq!(seen.len(), 1);
    assert!(!wallet
        .asset_locks
        .list_tracked_locks()
        .await
        .iter()
        .any(|tracked| tracked.out_point == seen[0]));
}

/// The P2PKH surplus address of [`shield_with_surplus_output_on`]'s tests.
const P2PKH_SURPLUS_OUTPUT: PlatformAddress = PlatformAddress::P2pkh([0x44; 20]);

/// Shields a fresh lock of the wallet balance to the fixture's own Orchard
/// address, its surplus paid to `surplus_output`, on `sdk`. Returns the call's
/// error, the outpoints the lock builder reported, and the outpoints tracked
/// before and after the call.
async fn shield_with_surplus_output_on(
    sdk: dash_sdk::Sdk,
    surplus_output: PlatformAddress,
) -> (
    PlatformWalletError,
    Vec<OutPoint>,
    Vec<OutPoint>,
    Vec<OutPoint>,
) {
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
    let (wallet, _persistence, _coordinator, _dir, signer) =
        signed_wallet_fixture_on(&lock, keys, false, Arc::new(sdk)).await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    let tracked = |locks: Vec<TrackedAssetLock>| {
        locks
            .iter()
            .map(|tracked| tracked.out_point)
            .collect::<Vec<_>>()
    };
    let tracked_before = tracked(wallet.asset_locks.list_tracked_locks().await);
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

    let error = wallet
        .shielded_fund_from_asset_lock(
            AssetLockFunding::FromWalletBalance {
                amount_duffs: 5_000_000,
                account_index: 0,
                max_fee_duffs: None,
            },
            vec![(recipient, None)],
            &signer,
            prover,
            Some(surplus_output),
            0,
            None,
            None,
            Some(&observer),
        )
        .await
        .expect_err("the call cannot complete without Core or Platform");

    let tracked_after = tracked(wallet.asset_locks.list_tracked_locks().await);
    (
        error,
        seen.into_inner().unwrap(),
        tracked_before,
        tracked_after,
    )
}

/// `error` is the consensus refusal of [`P2PKH_SURPLUS_OUTPUT`] the SDK's
/// structure check gives, and it came before any lock was built, tracked or
/// sent.
fn assert_surplus_refused_as_deprecated_before_any_lock(
    error: &PlatformWalletError,
    seen: &[OutPoint],
    tracked_before: &[OutPoint],
    tracked_after: &[OutPoint],
) {
    assert!(seen.is_empty(), "no lock may be built: {seen:?}");
    assert_eq!(tracked_after, tracked_before, "no lock may be tracked");
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    let PlatformWalletError::Sdk(source) = error.dispatched_source() else {
        panic!("expected the SDK's consensus refusal, got {error:?}");
    };
    assert!(
        matches!(
            source.consensus_error(),
            Some(ConsensusError::BasicError(
                BasicError::DeprecatedPlatformAddressTypeError(refused)
            )) if refused.address() == &P2PKH_SURPLUS_OUTPUT
        ),
        "{error:?}"
    );
}

/// `error` ended a call that built a lock: the lock builder reported one, the
/// never-started SPV client refused to send it so it is untracked again, and no
/// consensus rule refused the request.
fn assert_shield_lock_built(
    error: &PlatformWalletError,
    seen: &[OutPoint],
    tracked_after: &[OutPoint],
) {
    assert_eq!(seen.len(), 1, "one lock is built: {error:?}");
    assert!(
        !tracked_after.contains(&seen[0]),
        "a lock that was never sent is untracked again"
    );
    assert!(
        !matches!(
            error.dispatched_source(),
            PlatformWalletError::Sdk(source) if source.consensus_error().is_some()
        ),
        "the request is not refused by a consensus rule: {error:?}"
    );
}

/// At the latest protocol version a P2PKH address may not be credited, so a
/// shield whose surplus would be paid to one is refused before any lock is
/// built or broadcast. The refusal is the consensus error the SDK's structure
/// check gives, and nothing was sent.
#[tokio::test]
async fn should_refuse_a_p2pkh_surplus_output_before_building_a_shield_lock() {
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    let (error, seen, tracked_before, tracked_after) =
        shield_with_surplus_output_on(sdk, P2PKH_SURPLUS_OUTPUT).await;

    assert_surplus_refused_as_deprecated_before_any_lock(
        &error,
        &seen,
        &tracked_before,
        &tracked_after,
    );
}

/// A recipient list the funding cannot carry (here, an explicit amount) is
/// refused before any lock is built, ahead of the surplus address's own
/// refusal, and a fresh funding's refusal says nothing was sent.
#[tokio::test]
async fn should_refuse_an_invalid_recipient_list_as_not_sent_before_building_a_shield_lock() {
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
    let (wallet, _persistence, _coordinator, _dir, signer) =
        signed_wallet_fixture(&lock, keys).await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    let tracked_before = wallet.asset_locks.list_tracked_locks().await.len();
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

    let error = wallet
        .shielded_fund_from_asset_lock(
            AssetLockFunding::FromWalletBalance {
                amount_duffs: 5_000_000,
                account_index: 0,
                max_fee_duffs: None,
            },
            vec![(recipient, Some(1_000))],
            &signer,
            prover,
            Some(P2PKH_SURPLUS_OUTPUT),
            0,
            None,
            None,
            Some(&observer),
        )
        .await
        .unwrap_err();

    assert!(
        seen.into_inner().unwrap().is_empty(),
        "no lock may be built"
    );
    assert_eq!(
        wallet.asset_locks.list_tracked_locks().await.len(),
        tracked_before
    );
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::AddressOperation(_)
        ),
        "{error:?}"
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

/// A cold SDK, unpinned and still at its starting protocol version (14),
/// admits a P2PKH surplus address by its own version. A verified answer showing
/// the network at protocol version 16 refuses it all the same, before any lock
/// is built.
#[tokio::test]
async fn should_refuse_a_p2pkh_surplus_output_before_building_a_shield_lock_on_a_network_proven_at_protocol_version_16(
) {
    let (error, seen, tracked_before, tracked_after) =
        shield_with_surplus_output_on(cold_mock_sdk_on_network_at(16), P2PKH_SURPLUS_OUTPUT).await;

    assert_surplus_refused_as_deprecated_before_any_lock(
        &error,
        &seen,
        &tracked_before,
        &tracked_after,
    );
}

/// On a network a verified answer shows at protocol version 15 the same shield
/// from a cold SDK is admitted as before: the lock is built, and the call fails
/// only when the never-started SPV client refuses to send it.
#[tokio::test]
async fn should_build_the_shield_lock_for_a_p2pkh_surplus_output_on_a_network_proven_at_protocol_version_15(
) {
    let (error, seen, _tracked_before, tracked_after) =
        shield_with_surplus_output_on(cold_mock_sdk_on_network_at(15), P2PKH_SURPLUS_OUTPUT).await;

    assert_shield_lock_built(&error, &seen, &tracked_after);
}

/// A cold SDK whose query for the network's protocol version fails (its only
/// node refuses the connection) has no evidence the network still credits a
/// P2PKH surplus address, so the shield is refused before any lock is built,
/// and nothing was sent. The caller gets the SDK's own error, typed.
#[tokio::test]
async fn should_refuse_a_p2pkh_surplus_output_before_building_a_shield_lock_when_the_network_version_cannot_be_verified(
) {
    let (sdk, _port) = cold_sdk_refusing_connections();
    let (error, seen, tracked_before, tracked_after) =
        shield_with_surplus_output_on(sdk, P2PKH_SURPLUS_OUTPUT).await;

    assert!(seen.is_empty(), "no lock may be built: {seen:?}");
    assert_eq!(tracked_after, tracked_before, "no lock may be tracked");
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::Sdk(
                dash_sdk::Error::DapiClientError(_)
                    | dash_sdk::Error::NoAvailableAddressesToRetry(_)
            )
        ),
        "the probe's transport failure: {error:?}"
    );
}

/// The post-quantum surplus address of the tests below.
const POST_QUANTUM_SURPLUS_OUTPUT: PlatformAddress = PlatformAddress::P2pqkh([0x45; 32]);

/// A post-quantum address exists from protocol version 16: a node at 15 cannot
/// decode a transition naming one. A cold SDK, unpinned and still at 14, on a
/// network a verified answer shows at 15 refuses a shield whose surplus is
/// paid to one before any lock is built, with the consensus error Platform
/// gives, and nothing was sent.
#[tokio::test]
async fn should_refuse_a_post_quantum_surplus_output_before_building_a_shield_lock_on_a_network_proven_at_protocol_version_15(
) {
    let (error, seen, tracked_before, tracked_after) =
        shield_with_surplus_output_on(cold_mock_sdk_on_network_at(15), POST_QUANTUM_SURPLUS_OUTPUT)
            .await;

    assert!(seen.is_empty(), "no lock may be built: {seen:?}");
    assert_eq!(tracked_after, tracked_before, "no lock may be tracked");
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    let PlatformWalletError::Sdk(source) = error.dispatched_source() else {
        panic!("expected the consensus refusal, got {error:?}");
    };
    match source.consensus_error() {
        Some(ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(refused))) => {
            assert_eq!(refused.state_transition_type(), "ShieldFromAssetLock");
            assert_eq!(refused.current_protocol_version(), 15);
            assert_eq!(
                refused.required_protocol_version(),
                POST_QUANTUM_SURPLUS_OUTPUT.initial_protocol_version()
            );
        }
        other => panic!("expected the not-active refusal, got {other:?}"),
    }
}

/// On a network a verified answer shows at protocol version 16 the same shield
/// from a cold SDK builds its lock: the call fails only when the never-started
/// SPV client refuses to send it.
#[tokio::test]
async fn should_build_the_shield_lock_for_a_post_quantum_surplus_output_on_a_network_proven_at_protocol_version_16(
) {
    let (error, seen, _tracked_before, tracked_after) =
        shield_with_surplus_output_on(cold_mock_sdk_on_network_at(16), POST_QUANTUM_SURPLUS_OUTPUT)
            .await;

    assert_shield_lock_built(&error, &seen, &tracked_after);
}

/// An SDK pinned at the latest protocol version admits a post-quantum surplus
/// address by its own version, but the network it faces is what decodes the
/// transition. On one a verified answer shows at protocol version 15 the shield
/// is refused before the lock builder runs, with the consensus error Platform
/// gives, and nothing was sent.
#[tokio::test]
async fn should_refuse_a_post_quantum_surplus_output_from_an_sdk_pinned_at_the_latest_version_on_a_network_proven_at_protocol_version_15(
) {
    let (error, seen, tracked_before, tracked_after) = shield_with_surplus_output_on(
        pinned_mock_sdk_on_network_at(15),
        POST_QUANTUM_SURPLUS_OUTPUT,
    )
    .await;

    assert!(seen.is_empty(), "no lock may be built: {seen:?}");
    assert_eq!(tracked_after, tracked_before, "no lock may be tracked");
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    let PlatformWalletError::Sdk(source) = error.dispatched_source() else {
        panic!("expected the consensus refusal, got {error:?}");
    };
    match source.consensus_error() {
        Some(ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(refused))) => {
            assert_eq!(refused.state_transition_type(), "ShieldFromAssetLock");
            assert_eq!(refused.current_protocol_version(), 15);
            assert_eq!(
                refused.required_protocol_version(),
                POST_QUANTUM_SURPLUS_OUTPUT.initial_protocol_version()
            );
        }
        other => panic!("expected the not-active refusal, got {other:?}"),
    }
}

/// On a network a verified answer shows at protocol version 16 the same shield
/// from the pinned SDK builds its lock: the call fails only when the
/// never-started SPV client refuses to send it.
#[tokio::test]
async fn should_build_the_shield_lock_for_a_post_quantum_surplus_output_from_an_sdk_pinned_at_the_latest_version_on_a_network_proven_at_protocol_version_16(
) {
    let (error, seen, _tracked_before, tracked_after) = shield_with_surplus_output_on(
        pinned_mock_sdk_on_network_at(16),
        POST_QUANTUM_SURPLUS_OUTPUT,
    )
    .await;

    assert_shield_lock_built(&error, &seen, &tracked_after);
}

/// A `Built` lock with no proof whose Core transaction an earlier attempt may
/// never have sent, its surplus paid to [`P2PKH_SURPLUS_OUTPUT`], resumed through
/// a wallet whose broadcasts are accepted at once, on a cold SDK on a network a
/// verified answer shows at `network`. Returns the call's result, whether the
/// lock's Core transaction was broadcast, and the row's status afterwards, live
/// and stored.
async fn resume_built_shield_lock_on_a_network_at(
    network: u32,
) -> (
    Result<(), PlatformWalletError>,
    bool,
    AssetLockStatus,
    AssetLockStatus,
) {
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    lock.status = AssetLockStatus::Built;
    lock.proof = None;
    let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
    let (wallet, persistence, _coordinator, _dir, signer) = signed_wallet_fixture_on(
        &lock,
        keys,
        true,
        Arc::new(cold_mock_sdk_on_network_at(network)),
    )
    .await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    // A resume that gets past the lock's broadcast ends at proving, before Platform.
    wallet
        .fail_shield_from_asset_lock_proof
        .store(true, Ordering::SeqCst);

    // Boxed: the resume's future is too large for the test thread's stack.
    let result = Box::pin(wallet.shielded_fund_from_asset_lock(
        AssetLockFunding::FromExistingAssetLock {
            out_point: lock.out_point,
            consume_invitation_voucher: false,
        },
        vec![(recipient, None)],
        &signer,
        prover,
        Some(P2PKH_SURPLUS_OUTPUT),
        0,
        None,
        None,
        None,
    ))
    .await;

    let broadcast = persistence
        .instant_locked
        .lock()
        .unwrap()
        .contains_key(&lock.transaction.txid());
    (
        result,
        broadcast,
        live_status(&wallet, &lock.out_point).await,
        persistence.committed_status(&lock.out_point),
    )
}

/// The resume of a `Built` lock with no proof would broadcast its Core
/// transaction, perhaps for the first time, so a P2PKH surplus address on a
/// network a verified answer shows at protocol version 16 is refused before
/// that: nothing is broadcast and the row stays `Built`. The refusal is never
/// `NotSent` and names no lock, as an earlier attempt may have sent the lock.
#[tokio::test]
async fn should_refuse_resuming_a_built_shield_lock_for_a_p2pkh_surplus_output_on_a_network_proven_at_protocol_version_16(
) {
    let (result, broadcast, live, stored) = resume_built_shield_lock_on_a_network_at(16).await;

    let error = result.expect_err("the surplus address is refused");
    assert!(!broadcast, "the lock's Core transaction was not broadcast");
    assert_eq!(live, AssetLockStatus::Built);
    assert_eq!(stored, AssetLockStatus::Built);
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(error.held_asset_lock(), None);
    let PlatformWalletError::Sdk(source) = error.dispatched_source() else {
        panic!("expected the consensus refusal, got {error:?}");
    };
    assert!(
        matches!(
            source.consensus_error(),
            Some(ConsensusError::BasicError(
                BasicError::DeprecatedPlatformAddressTypeError(refused)
            )) if refused.address() == &P2PKH_SURPLUS_OUTPUT
        ),
        "{error:?}"
    );
}

/// On a network a verified answer shows at protocol version 15 the same resume
/// goes on: the lock's Core transaction is broadcast, and the call ends only
/// later, at the proving this test fails.
#[tokio::test]
async fn should_resume_a_built_shield_lock_for_a_p2pkh_surplus_output_on_a_network_proven_at_protocol_version_15(
) {
    let (result, broadcast, live, _stored) = resume_built_shield_lock_on_a_network_at(15).await;

    assert!(broadcast, "the lock's Core transaction was broadcast");
    assert_ne!(live, AssetLockStatus::Built, "the resume moved the row on");
    let error = result.expect_err("the proving fails");
    assert!(
        !matches!(
            error.dispatched_source(),
            PlatformWalletError::Sdk(source) if source.consensus_error().is_some()
        ),
        "the request is not refused by a consensus rule: {error:?}"
    );
}

/// Funding a manager whose `configure_shielded` never ran fails before any
/// Core funding: no lock is built, tracked, persisted or broadcast, so no
/// transparent funds move without a shielded store behind them.
#[tokio::test]
async fn should_refuse_funding_before_any_lock_without_a_shielded_coordinator() {
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
    let (wallet, persistence, signer) = unconfigured_wallet_fixture(&lock, keys).await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

    let error = wallet
        .shielded_fund_from_asset_lock(
            AssetLockFunding::FromWalletBalance {
                amount_duffs: 5_000_000,
                account_index: 0,
                max_fee_duffs: None,
            },
            vec![(recipient, None)],
            &signer,
            prover,
            None,
            0,
            None,
            None,
            Some(&observer),
        )
        .await
        .unwrap_err();

    assert!(
        matches!(error.dispatched_source(), PlatformWalletError::ShieldedStoreError(message)
            if message.contains("not configured")),
        "{error}"
    );
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::NotSent,
        "{error}"
    );
    assert!(seen.into_inner().unwrap().is_empty());
    assert_eq!(wallet.asset_locks.list_tracked_locks().await.len(), 1);
    assert!(persistence.staged.lock().unwrap().is_empty());
}

/// A host whose shielded wipe always fails, leaving a Clear's host wipe
/// pending.
#[derive(Default)]
struct FailingWipePersistence;

impl PlatformWalletPersistence for FailingWipePersistence {
    fn store(
        &self,
        _wallet_id: [u8; 32],
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn flush(&self, _wallet_id: [u8; 32]) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }

    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        PersistenceCapabilities::SHIELDED_STATE_WIPE
    }

    fn wipe_shielded_state(&self, _network: Network) -> Result<(), PersistenceError> {
        Err(PersistenceError::backend("simulated host wipe failure"))
    }
}

/// Resuming a tracked, resumable lock refused at the shielded admission
/// (here, a Clear whose host wipe is pending) names the lock as held and
/// keeps the refusal's own diagnostic: the refusal proves this call
/// submitted nothing, not that the lock was never broadcast.
#[tokio::test]
async fn should_hold_a_resumed_lock_refused_while_a_host_wipe_is_pending() {
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    lock.status = AssetLockStatus::ChainLocked;
    let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
    let (wallet, _persistence, coordinator, _dir, signer) =
        signed_wallet_fixture(&lock, keys).await;
    coordinator
        .clear(&FailingWipePersistence)
        .await
        .expect_err("the host wipe fails");
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;

    let error = wallet
        .shielded_fund_from_asset_lock(
            AssetLockFunding::FromExistingAssetLock {
                out_point: lock.out_point,
                consume_invitation_voucher: false,
            },
            vec![(recipient, None)],
            &signer,
            prover,
            None,
            0,
            None,
            None,
            None,
        )
        .await
        .unwrap_err();

    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::ShieldedClearIncomplete
        ),
        "{error}"
    );
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::LockHeld(lock.out_point),
        "{error}"
    );
}

/// The pending host wipe is found before the network is asked whether a
/// surplus address may be credited. Offline, a resume of a `Built` lock with
/// a P2PKH surplus address still gets the Clear's refusal and the held lock,
/// not the probe's transport failure.
#[tokio::test]
async fn should_hold_a_resumed_lock_refused_while_a_host_wipe_is_pending_before_any_network_probe()
{
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    lock.status = AssetLockStatus::Built;
    lock.proof = None;
    let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
    let (sdk, _port) = cold_sdk_refusing_connections();
    let (wallet, _persistence, coordinator, _dir, signer) =
        signed_wallet_fixture_on(&lock, keys, false, Arc::new(sdk)).await;
    coordinator
        .clear(&FailingWipePersistence)
        .await
        .expect_err("the host wipe fails");
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;

    let error = wallet
        .shielded_fund_from_asset_lock(
            AssetLockFunding::FromExistingAssetLock {
                out_point: lock.out_point,
                consume_invitation_voucher: false,
            },
            vec![(recipient, None)],
            &signer,
            prover,
            Some(P2PKH_SURPLUS_OUTPUT),
            0,
            None,
            None,
            None,
        )
        .await
        .unwrap_err();

    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::ShieldedClearIncomplete
        ),
        "{error}"
    );
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::LockHeld(lock.out_point),
        "{error}"
    );
}

/// A resume of a chain-recovered lock refused there names no lock but is
/// `MaybeSent`: its earlier payment may have landed on Platform.
#[tokio::test]
async fn should_class_a_refused_resume_of_a_recovered_lock_as_maybe_sent() {
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
    let (wallet, _persistence, coordinator, _dir, signer) =
        signed_wallet_fixture(&lock, keys).await;
    coordinator
        .clear(&FailingWipePersistence)
        .await
        .expect_err("the host wipe fails");
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;

    let error = wallet
        .shielded_fund_from_asset_lock(
            AssetLockFunding::FromExistingAssetLock {
                out_point: lock.out_point,
                consume_invitation_voucher: false,
            },
            vec![(recipient, None)],
            &signer,
            prover,
            None,
            0,
            None,
            None,
            None,
        )
        .await
        .unwrap_err();

    assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::ShieldedClearIncomplete
        ),
        "{error}"
    );
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::MaybeSent,
        "{error}"
    );
}

/// A drain retried under a UUID whose lock is tracked, before any shielded
/// coordinator is configured, names that lock as held, and the operation
/// stays `Pending` on it.
#[tokio::test]
async fn should_hold_a_retried_drain_lock_refused_without_a_shielded_coordinator() {
    let (mut lock, keys) = drain_lock_fixture();
    lock.status = AssetLockStatus::ChainLocked;
    let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
    let (wallet, _persistence, signer) = unconfigured_wallet_fixture(&lock, keys).await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    let operation = Arc::new(AssetLockOperationContext::new(OPERATION_ID));

    let error = wallet
        .shielded_fund_from_asset_lock(
            AssetLockFunding::DrainWalletBalance {
                account_index: 0,
                minimum_lock_duffs: None,
                operation: operation.clone(),
            },
            vec![(recipient, None)],
            &signer,
            prover,
            None,
            0,
            None,
            None,
            None,
        )
        .await
        .unwrap_err();

    assert!(
        matches!(error.dispatched_source(), PlatformWalletError::ShieldedStoreError(message)
            if message.contains("not configured")),
        "{error}"
    );
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::LockHeld(lock.out_point),
        "{error}"
    );
    assert_eq!(operation.snapshot().state, AssetLockOperationState::Pending);
    assert_eq!(operation.snapshot().out_point, Some(lock.out_point));
}

/// The same resume before any shielded coordinator is configured names the
/// lock as held too.
#[tokio::test]
async fn should_hold_a_resumed_lock_refused_without_a_shielded_coordinator() {
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    lock.status = AssetLockStatus::ChainLocked;
    let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
    let (wallet, _persistence, signer) = unconfigured_wallet_fixture(&lock, keys).await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;

    let error = wallet
        .shielded_fund_from_asset_lock(
            AssetLockFunding::FromExistingAssetLock {
                out_point: lock.out_point,
                consume_invitation_voucher: false,
            },
            vec![(recipient, None)],
            &signer,
            prover,
            None,
            0,
            None,
            None,
            None,
        )
        .await
        .unwrap_err();

    assert!(
        matches!(error.dispatched_source(), PlatformWalletError::ShieldedStoreError(message)
            if message.contains("not configured")),
        "{error}"
    );
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::LockHeld(lock.out_point),
        "{error}"
    );
}

/// A fresh lock whose first Orchard proof fails is held: the call built
/// it, nothing was ever submitted for it, and it is still resumable, so the
/// error names its exact outpoint for the host to resume. The proof failure
/// is the error, so nothing reached Platform.
#[tokio::test]
async fn should_hold_a_fresh_shield_lock_whose_first_proof_fails() {
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
    let (wallet, persistence, _, _dir, signer) =
        signed_wallet_fixture_with(&lock, keys, true).await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);
    wallet
        .fail_shield_from_asset_lock_proof
        .store(true, Ordering::SeqCst);

    let error = wallet
        .shielded_fund_from_asset_lock(
            AssetLockFunding::FromWalletBalance {
                amount_duffs: 5_000_000,
                account_index: 0,
                max_fee_duffs: None,
            },
            vec![(recipient, None)],
            &signer,
            prover,
            None,
            0,
            None,
            None,
            Some(&observer),
        )
        .await
        .expect_err("the first proof fails");

    assert!(
        error
            .to_string()
            .contains("simulated Orchard proving failure"),
        "the call failed at proving, before any submit: {error}"
    );
    let seen = seen.into_inner().unwrap();
    assert_eq!(seen.len(), 1, "one fresh lock was built");
    // The lock the proof rests on is the funding transaction's own.
    {
        let locked = persistence.instant_locked.lock().unwrap();
        let (tx, instant_lock) = locked.get(&seen[0].txid).expect("the broadcast was locked");
        assert_eq!(instant_lock.txid, tx.txid());
        assert_eq!(
            instant_lock.inputs,
            tx.input
                .iter()
                .map(|input| input.previous_output)
                .collect::<Vec<_>>()
        );
        assert!(!instant_lock.inputs.is_empty());
    }
    assert_eq!(error.payment_delivery(), PaymentDelivery::LockHeld(seen[0]));
    assert_eq!(error.held_asset_lock(), Some(seen[0]));
    let tracked = wallet
        .asset_locks
        .list_tracked_locks()
        .await
        .into_iter()
        .find(|tracked| tracked.out_point == seen[0])
        .expect("the held lock stays tracked for the resume");
    assert!(
        !matches!(tracked.status, AssetLockStatus::Consumed),
        "{:?}",
        tracked.status
    );
    // The row the resume reads carries the InstantSend proof of its own
    // funding transaction: the lock names that txid and its inputs.
    let Some(AssetLockProof::Instant(proof)) = &tracked.proof else {
        panic!(
            "the held row keeps its InstantSend proof: {:?}",
            tracked.proof
        );
    };
    assert_eq!(proof.instant_lock().txid, tracked.transaction.txid());
    assert_eq!(proof.instant_lock().txid, seen[0].txid);
    let funding_inputs = tracked
        .transaction
        .input
        .iter()
        .map(|input| input.previous_output)
        .collect::<Vec<_>>();
    assert!(!proof.instant_lock().inputs.is_empty());
    assert_eq!(proof.instant_lock().inputs, funding_inputs);
}

/// The pooled wallet drain reaches the observer through
/// `create_wallet_drain_asset_lock_proof`, before its row is stored: the
/// caller hears the drained lock's outpoint even when the broadcast is then
/// refused.
#[tokio::test]
async fn should_report_a_wallet_drain_lock_to_the_caller() {
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
    let (wallet, _persistence, _, _dir, signer) = signed_wallet_fixture(&lock, keys).await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    let operation = Arc::new(AssetLockOperationContext::new([0x5a; 16]));
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

    wallet
        .shielded_fund_from_asset_lock(
            AssetLockFunding::DrainWalletBalance {
                account_index: 0,
                minimum_lock_duffs: None,
                operation: operation.clone(),
            },
            vec![(recipient, None)],
            &signer,
            prover,
            None,
            0,
            None,
            None,
            Some(&observer),
        )
        .await
        .expect_err("a lock the SPV client refuses to send must fail the call");

    // A definite rejection removed the lock again, so the operation records
    // that nothing was sent.
    assert_eq!(seen.into_inner().unwrap().len(), 1);
    let snapshot = operation.snapshot();
    assert_eq!(snapshot.state, AssetLockOperationState::NotSent);
    assert!(snapshot.out_point.is_none());
}

/// A Clear drops the wallet's registration but leaves the handle its keys: a
/// fresh drain afterwards is refused before any Core funding, as no sync pass
/// would scan the account it pays into.
#[tokio::test]
async fn should_refuse_a_fresh_wallet_drain_after_a_clear_dropped_the_registration() {
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
    let (wallet, _persistence, coordinator, _dir, signer) =
        signed_wallet_fixture(&lock, keys).await;
    coordinator
        .clear(&crate::test_support::WipeCountingPersistence::default())
        .await
        .expect("clear");
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    let tracked_before = wallet.asset_locks.list_tracked_locks().await.len();
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

    let result = wallet
        .shielded_fund_from_asset_lock(
            AssetLockFunding::DrainWalletBalance {
                account_index: 0,
                minimum_lock_duffs: None,
                operation: Arc::new(AssetLockOperationContext::new([0x5c; 16])),
            },
            vec![(recipient, None)],
            &signer,
            prover,
            None,
            0,
            None,
            None,
            Some(&observer),
        )
        .await;

    assert!(
        matches!(result, Err(PlatformWalletError::ShieldedNotBound)),
        "{result:?}"
    );
    assert!(seen.into_inner().unwrap().is_empty(), "no lock built");
    assert_eq!(
        wallet.asset_locks.list_tracked_locks().await.len(),
        tracked_before
    );
}

/// A generic outpoint resume that names a different recipient than the row
/// recorded is refused before any funding resolution: no send, no staged
/// write, the row unchanged.
#[tokio::test]
async fn should_refuse_a_generic_resume_to_a_recipient_other_than_the_recorded_one() {
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    let recorded = crate::test_support::orchard_address_fixture(0x51);
    let other = crate::test_support::orchard_address_fixture(0x52);
    lock.shielded_recipient = Some(recorded.to_raw_bytes());
    let (wallet, persistence, _, _dir) = wallet_fixture(&lock, keys).await;
    let (_, _, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;

    let error = wallet
        .shielded_fund_from_asset_lock(
            AssetLockFunding::FromExistingAssetLock {
                out_point: lock.out_point,
                consume_invitation_voucher: false,
            },
            vec![(other, None)],
            &signer,
            prover,
            None,
            0,
            None,
            None,
            None,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::AssetLockRecipientMismatch {
                out_point,
                recorded: r,
                requested: q,
            } if *out_point == lock.out_point && *r == recorded.to_raw_bytes() && *q == other.to_raw_bytes()
        ),
        "{error}"
    );
    // The row is consumption-unknown (`RecoveredFromChain`): the mismatch
    // names no lock to resume.
    assert_eq!(error.held_asset_lock(), None);
    assert!(persistence.staged.lock().unwrap().is_empty());
    assert_eq!(
        persistence.committed_status(&lock.out_point),
        AssetLockStatus::RecoveredFromChain
    );
    assert_eq!(
        live_status(&wallet, &lock.out_point).await,
        AssetLockStatus::RecoveredFromChain
    );
}

/// A repeated-UUID drain that names a different recipient is refused the
/// same way, and the operation stays Pending with its outpoint: the lock
/// exists and nothing was sent, so a later resume with the recorded
/// recipient can still complete it.
#[tokio::test]
async fn should_refuse_a_repeated_uuid_drain_to_a_recipient_other_than_the_recorded_one() {
    let (mut lock, keys) = drain_lock_fixture();
    let recorded = crate::test_support::orchard_address_fixture(0x53);
    let other = crate::test_support::orchard_address_fixture(0x54);
    lock.shielded_recipient = Some(recorded.to_raw_bytes());
    let (wallet, persistence, _, _dir) = wallet_fixture(&lock, keys).await;
    let (_, _, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    let operation = Arc::new(AssetLockOperationContext::new(OPERATION_ID));

    let error = wallet
        .shielded_fund_from_asset_lock(
            AssetLockFunding::DrainWalletBalance {
                account_index: 0,
                minimum_lock_duffs: None,
                operation: operation.clone(),
            },
            vec![(other, None)],
            &signer,
            prover,
            None,
            0,
            None,
            None,
            None,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::AssetLockRecipientMismatch { .. }
        ),
        "{error}"
    );
    assert_eq!(error.held_asset_lock(), None);
    let snapshot = operation.snapshot();
    assert_eq!(snapshot.state, AssetLockOperationState::Pending);
    assert_eq!(snapshot.out_point, Some(lock.out_point));
    assert!(persistence.staged.lock().unwrap().is_empty());
    assert_ne!(
        persistence.committed_status(&lock.out_point),
        AssetLockStatus::DrainCompleted
    );
    assert_eq!(
        wallet
            .shielded_wallet_drain_operation_status(OPERATION_ID)
            .await
            .unwrap()
            .state,
        AssetLockOperationState::Pending
    );
}

/// A row tracked before recipients were recorded carries none and accepts
/// the resuming caller's recipient: the resume gets past the recipient check
/// (and fails later, at the network, in this fixture).
#[tokio::test]
async fn should_accept_the_callers_recipient_for_a_legacy_row_without_one() {
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    assert_eq!(lock.shielded_recipient, None);
    let recipient = crate::test_support::orchard_address_fixture(0x55);
    let (wallet, _persistence, _, _dir) = wallet_fixture(&lock, keys).await;
    let (_, _, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;

    let error = wallet
        .shielded_fund_from_asset_lock(
            AssetLockFunding::FromExistingAssetLock {
                out_point: lock.out_point,
                consume_invitation_voucher: false,
            },
            vec![(recipient, None)],
            &signer,
            prover,
            None,
            0,
            None,
            Some(std::time::Duration::from_millis(10)),
            None,
        )
        .await
        .unwrap_err();
    // The recipient check passed and funding resolution ran: this fixture's
    // lock address is not in the funding account, which is where it fails.
    assert!(
        matches!(error, PlatformWalletError::AssetLockTransaction(_)),
        "a legacy row must not refuse the caller's recipient: {error}"
    );
}

/// A fresh shielded funding records its recipient on the row before the
/// lock is dispatched: the drain's durable checkpoint and the typed-amount
/// path's flushed row both carry it, even when the broadcast is then refused.
/// The typed-amount run is on a buffered backend, where only a flush commits.
#[tokio::test]
async fn should_record_the_recipient_with_the_lock_before_dispatch() {
    for drain in [false, true] {
        let (mut lock, keys) = drain_lock_fixture();
        lock.operation_id = None;
        let recipient = crate::test_support::orchard_address_fixture(0x56);
        let (wallet, persistence, _, _dir, signer) = signed_wallet_fixture(&lock, keys).await;
        persistence.commits_inline.store(drain, Ordering::SeqCst);
        let prover: &'static super::prover::CachedOrchardProver =
            &super::prover::CachedOrchardProver;
        let operation = Arc::new(AssetLockOperationContext::new([0x57; 16]));
        let seen = Mutex::new(Vec::new());
        let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);
        let funding = if drain {
            AssetLockFunding::DrainWalletBalance {
                account_index: 0,
                minimum_lock_duffs: None,
                operation: operation.clone(),
            }
        } else {
            AssetLockFunding::FromWalletBalance {
                amount_duffs: 5_000_000,
                account_index: 0,
                max_fee_duffs: None,
            }
        };
        wallet
            .shielded_fund_from_asset_lock(
                funding,
                vec![(recipient, None)],
                &signer,
                prover,
                None,
                0,
                None,
                None,
                Some(&observer),
            )
            .await
            .expect_err("a lock the SPV client refuses to send must fail the call");
        let seen = seen.into_inner().unwrap();
        assert_eq!(seen.len(), 1);
        let stored = persistence
            .committed
            .lock()
            .unwrap()
            .get(&seen[0])
            .cloned()
            .expect("the built lock's row was committed before the broadcast");
        assert_eq!(
            stored.shielded_recipient,
            Some(recipient.to_raw_bytes()),
            "drain={drain}"
        );
        assert_eq!(stored.operation_id, drain.then_some([0x57; 16]));
    }
}

/// One typed-amount shielded funding against the fixture, returning the call's
/// error and the outpoints the caller was told about.
async fn fund_typed_amount(
    wallet: &PlatformWallet,
    signer: &WalletSigner,
    recipient: dpp::address_funds::OrchardAddress,
) -> (PlatformWalletError, Vec<OutPoint>) {
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);
    // Boxed: the funding future is too large for a test thread's stack.
    let error = Box::pin(wallet.shielded_fund_from_asset_lock(
        AssetLockFunding::FromWalletBalance {
            amount_duffs: 5_000_000,
            account_index: 0,
            max_fee_duffs: None,
        },
        vec![(recipient, None)],
        signer,
        prover,
        None,
        0,
        None,
        None,
        Some(&observer),
    ))
    .await
    .expect_err("the fixture's SPV client never sends");
    (error, seen.into_inner().unwrap())
}

/// A typed-amount funding whose recipient cannot be made durable stops before
/// the broadcaster: a rejected store and a rejected flush of a buffered store
/// both fail the call with a persistence error, leave the lock untracked and
/// uncommitted, and, once the abandoned row's removal is on disk, hand the
/// inputs back so the next attempt builds again. The abandoned row of a
/// failed flush is withdrawn from the buffer, so the flush that writes its
/// removal does not commit it.
#[tokio::test]
async fn should_abort_typed_amount_funding_when_the_recipient_cannot_be_made_durable() {
    for fail_flush in [false, true] {
        let (mut lock, keys) = drain_lock_fixture();
        lock.operation_id = None;
        let recipient = crate::test_support::orchard_address_fixture(0x58);
        let (wallet, persistence, _, _dir, signer) = signed_wallet_fixture(&lock, keys).await;
        persistence.commits_inline.store(false, Ordering::SeqCst);
        // The row's own store or flush fails; its removal's goes through.
        let switch = if fail_flush {
            &persistence.fail_next_flush
        } else {
            &persistence.fail_next_lock_store
        };

        switch.store(true, Ordering::SeqCst);
        let (error, seen) = fund_typed_amount(&wallet, &signer, recipient).await;
        assert!(
            matches!(&error, PlatformWalletError::Persistence(message)
                if message.contains("shielded recipient was not made durable")),
            "fail_flush={fail_flush}: {error}"
        );
        assert_eq!(seen.len(), 1, "fail_flush={fail_flush}");
        assert!(!wallet
            .asset_locks
            .list_tracked_locks()
            .await
            .iter()
            .any(|tracked| tracked.out_point == seen[0]));
        assert!(!persistence.committed.lock().unwrap().contains_key(&seen[0]));

        // The inputs were handed back: the retry builds a lock again and gets
        // as far as the broadcaster.
        switch.store(false, Ordering::SeqCst);
        let (error, retried) = fund_typed_amount(&wallet, &signer, recipient).await;
        assert!(
            !matches!(error, PlatformWalletError::Persistence(_)),
            "fail_flush={fail_flush}: {error}"
        );
        assert_eq!(retried.len(), 1, "fail_flush={fail_flush}");
        assert_ne!(retried[0], seen[0]);
        assert!(
            !persistence.committed.lock().unwrap().contains_key(&seen[0]),
            "fail_flush={fail_flush}: the abandoned row was committed by a later flush"
        );
        assert_eq!(
            persistence.committed.lock().unwrap()[&retried[0]].shielded_recipient,
            Some(recipient.to_raw_bytes())
        );
    }
}

/// Where the backend keeps failing, so the abandoned row's removal cannot be
/// confirmed either, the funding is not reported as failed: a store or flush
/// that failed is no proof the row is on no disk, and a restart that finds
/// it resumes and sends it. The outcome is unknown, for a rejected store and
/// for a rejected flush alike, and nothing is sent or tracked.
#[tokio::test]
async fn should_report_a_typed_amount_funding_as_unconfirmed_when_its_row_removal_fails_too() {
    for fail_flush in [false, true] {
        let (mut lock, keys) = drain_lock_fixture();
        lock.operation_id = None;
        let recipient = crate::test_support::orchard_address_fixture(0x5a);
        let (wallet, persistence, _, _dir, signer) = signed_wallet_fixture(&lock, keys).await;
        persistence.commits_inline.store(false, Ordering::SeqCst);
        let switch = if fail_flush {
            &persistence.fail_flush
        } else {
            &persistence.fail_store
        };

        switch.store(true, Ordering::SeqCst);
        let (error, seen) = fund_typed_amount(&wallet, &signer, recipient).await;
        assert!(
            matches!(&error, PlatformWalletError::TransactionBroadcastUnconfirmed(message)
                if message.contains("a restart may still resume it")),
            "fail_flush={fail_flush}: {error}"
        );
        assert_eq!(seen.len(), 1, "fail_flush={fail_flush}");
        assert!(!wallet
            .asset_locks
            .list_tracked_locks()
            .await
            .iter()
            .any(|tracked| tracked.out_point == seen[0]));
        assert!(!persistence.committed.lock().unwrap().contains_key(&seen[0]));
    }
}

/// A backend that cannot record a recipient keeps the best-effort row every
/// other funding has: a rejected store does not stop the dispatch.
#[tokio::test]
async fn should_keep_best_effort_dispatch_on_a_backend_without_recipient_support() {
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    let recipient = crate::test_support::orchard_address_fixture(0x59);
    let (wallet, persistence, _, _dir, signer) = signed_wallet_fixture(&lock, keys).await;
    persistence
        .records_recipients
        .store(false, Ordering::SeqCst);
    persistence.fail_store.store(true, Ordering::SeqCst);

    let (error, seen) = fund_typed_amount(&wallet, &signer, recipient).await;

    assert!(
        !matches!(error, PlatformWalletError::Persistence(_)),
        "{error}"
    );
    assert_eq!(seen.len(), 1);
}

/// A retained handle retrying a pending drain after its wallet's removal is
/// refused before the retry restores the drain's lock into the live map or
/// writes a row, so a re-imported wallet with the same id gains nothing, and
/// its outcome stays unknown.
#[tokio::test]
async fn should_refuse_a_pending_drain_retry_on_a_handle_kept_past_its_removal() {
    let (lock, keys) = drain_lock_fixture();
    let (wallet, persistence, _, _dir) = wallet_fixture(&lock, keys).await;
    wallet
        .wallet_manager
        .write()
        .await
        .get_wallet_info_mut(&wallet.wallet_id())
        .unwrap()
        .tracked_asset_locks
        .clear();
    wallet.mark_shielded_detached();
    let (_, _, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    let operation = Arc::new(AssetLockOperationContext::new(OPERATION_ID));

    let result = wallet
        .shielded_fund_from_asset_lock(
            AssetLockFunding::DrainWalletBalance {
                account_index: 0,
                minimum_lock_duffs: None,
                operation: operation.clone(),
            },
            vec![],
            &signer,
            prover,
            None,
            0,
            None,
            None,
            None,
        )
        .await;

    assert!(
        matches!(result, Err(PlatformWalletError::WalletNotFound(_))),
        "{result:?}"
    );
    assert_eq!(
        operation.snapshot().state,
        AssetLockOperationState::Pending,
        "the refused retry does not report its earlier lock as not sent"
    );
    assert!(wallet.asset_locks.list_tracked_locks().await.is_empty());
    assert!(persistence.staged.lock().unwrap().is_empty());
}

/// A batch no proof can carry (one output and sixteen fillers: seventeen actions, above the
/// sixteen one shielded transition carries from protocol version 16) is refused before anything
/// is funded on every funding path: no lock reaches the observer or the Core broadcaster, a
/// drain records that nothing was sent, a resumed lock stays as it was, and the drain preview
/// quotes no fee for it.
#[tokio::test]
async fn should_refuse_a_batch_no_proof_can_carry_before_any_core_funding() {
    let dummy_outputs = 16;
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
    let (wallet, _persistence, _coordinator, _dir, signer) =
        signed_wallet_fixture(&lock, keys).await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    let tracked_before = wallet.asset_locks.list_tracked_locks().await.len();
    let operation = Arc::new(AssetLockOperationContext::new([0x6b; 16]));
    let fundings = [
        AssetLockFunding::FromWalletBalance {
            amount_duffs: 5_000_000,
            account_index: 0,
            max_fee_duffs: None,
        },
        AssetLockFunding::DrainWalletBalance {
            account_index: 0,
            minimum_lock_duffs: None,
            operation: operation.clone(),
        },
        // The sizing refusal runs before the account is resolved, so the
        // account needs no funds.
        AssetLockFunding::DrainAccountBalance {
            account: AssetLockFundingAccount::CoinJoin {
                account_index: ChildIndex::ZERO,
            },
            minimum_lock_duffs: None,
        },
        AssetLockFunding::FromExistingAssetLock {
            out_point: lock.out_point,
            consume_invitation_voucher: false,
        },
    ];

    for funding in fundings {
        let label = format!("{funding:?}");
        // A fresh lock proves nothing was sent; a resumed one may have been used before.
        let expected_delivery = match &funding {
            AssetLockFunding::FromExistingAssetLock { .. } => PaymentDelivery::MaybeSent,
            AssetLockFunding::FromWalletBalance { .. }
            | AssetLockFunding::DrainWalletBalance { .. }
            | AssetLockFunding::DrainAccountBalance { .. } => PaymentDelivery::NotSent,
        };
        let seen = Mutex::new(Vec::new());
        let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);
        let error = wallet
            .shielded_fund_from_asset_lock(
                funding,
                vec![(recipient, None)],
                &signer,
                prover,
                None,
                dummy_outputs,
                None,
                None,
                Some(&observer),
            )
            .await
            .expect_err("a batch no proof can carry is refused");
        assert!(
            matches!(error.dispatched_source(), PlatformWalletError::ShieldedBuildError(m) if m.contains("17 actions")),
            "{label}: got {error:?}"
        );
        assert_eq!(error.payment_delivery(), expected_delivery, "{label}");
        assert!(!error.is_retryable(), "{label}");
        assert!(
            seen.into_inner().unwrap().is_empty(),
            "{label}: no lock built"
        );
        assert_eq!(
            wallet.asset_locks.list_tracked_locks().await.len(),
            tracked_before,
            "{label}: no lock tracked or removed"
        );
    }
    let snapshot = operation.snapshot();
    assert_eq!(snapshot.state, AssetLockOperationState::NotSent);
    assert!(snapshot.out_point.is_none());

    let preview = wallet
        .shielded_wallet_drain_preview(0, dummy_outputs)
        .await
        .map(|_| ());
    assert!(
        matches!(preview, Err(PlatformWalletError::ShieldedBuildError(_))),
        "the preview quotes no fee for it: {preview:?}"
    );
    // Fifteen fillers (sixteen actions) still fit.
    wallet
        .shielded_wallet_drain_preview(0, dummy_outputs - 1)
        .await
        .expect("sixteen actions fit one transition");
}

/// A spend plan only reads the notes, so a failed plan (a zero amount, an
/// account with no bound keys) is `NotSent` and keeps its diagnostic: the
/// caller is never told to reconcile a payment no plan could have sent.
#[tokio::test]
async fn should_class_a_failed_spend_plan_as_never_sent() {
    let (lock, keys) = drain_lock_fixture();
    let (wallet, _persistence, _, _dir, _signer) = signed_wallet_fixture(&lock, keys).await;
    let kind = super::note_selection::ShieldedSpendKind::Transfer;

    let zero = wallet
        .shielded_plan_spend(
            0,
            kind,
            super::note_selection::ShieldedSpendAmount::Exact(0),
        )
        .await
        .expect_err("a zero amount is refused");
    assert!(
        matches!(
            zero.dispatched_source(),
            PlatformWalletError::ShieldedBuildError(_)
        ),
        "{zero:?}"
    );
    assert_eq!(zero.payment_delivery(), PaymentDelivery::NotSent);

    let unbound = wallet
        .shielded_plan_spend(
            9,
            kind,
            super::note_selection::ShieldedSpendAmount::Exact(1),
        )
        .await
        .expect_err("an unbound account is refused");
    assert!(
        matches!(
            unbound.dispatched_source(),
            PlatformWalletError::ShieldedKeyDerivation(_)
        ),
        "{unbound:?}"
    );
    assert_eq!(unbound.payment_delivery(), PaymentDelivery::NotSent);
}
