//! Wallet-level drain lifecycle tests: registration, resume, completion and
//! status over a recording persistence backend. The Type18 network path is
//! covered at the manager level in `fund_from_asset_lock.rs`.

use crate::test_support::prelude::*;
use dash_sdk::platform::fetch_current_no_parameters::FetchCurrent;
use dash_sdk::query_types::{NoParamQuery, ShieldedAnchors};
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::shield_from_asset_lock_transition::accessors::ShieldFromAssetLockTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::tests::fixtures::{
    instant_asset_lock_is_lock_fixture, instant_asset_lock_proof_transaction_fixture,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};

use dashcore::{
    blockdata::transaction::special_transaction::{
        asset_lock::AssetLockPayload, TransactionPayload,
    },
    OutPoint, ScriptBuf, Transaction, TxOut,
};

use dpp::{
    consensus::{basic::BasicError, ConsensusError},
    identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof,
    prelude::AssetLockProof,
};

use key_wallet::{
    wallet::{
        managed_wallet_info::asset_lock_builder::{AssetLockFundingAccount, AssetLockFundingType},
        ManagedWalletInfo,
    },
    Wallet,
};

use tokio::sync::Notify;

use crate::{
    broadcast_outcome::test_sdks::cold_sdk_refusing_connections,
    broadcaster::{BroadcastError, SpvBroadcaster, SpvChannel},
    changeset::{AssetLockEntry, AssetLockRecipient, ClientWalletStartState},
    error::PaymentDelivery,
    events::PlatformEventManager,
    spv::SpvRuntime,
    test_support::{
        cold_mock_sdk_on_network_at, pinned_mock_sdk_on_network_at, RecordingPersister,
        WalletSigner,
    },
    wallet::asset_lock::{
        orchestration::FundingResolution,
        tracked::{AssetLockStatus, TrackedAssetLock},
        AssetLockFunding, AssetLockOperationContext, AssetLockOperationState,
    },
};

use super::{
    fund_from_asset_lock::MOCK_SHIELD_BROADCAST, keys::AccountViewingKeys,
    NetworkShieldedCoordinator,
};

const OPERATION_ID: [u8; 16] = [0x33; 16];

fn drain_lock_fixture() -> (TrackedAssetLock, BTreeMap<u32, AccountViewingKeys>) {
    drain_lock_worth(10_000)
}

fn drain_lock_worth(amount: u64) -> (TrackedAssetLock, BTreeMap<u32, AccountViewingKeys>) {
    let keys = fixtures::orchard_keys(&[0x42; 32], 0).viewing_keys();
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
                    value: amount,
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
            amount,
            status: AssetLockStatus::RecoveredFromChain,
            proof: Some(proof),
            shielded_recipient: None,
            identity_recipient: None,
            minimum_recipient_credits: None,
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
    fail_next_lock_store: AtomicBool,
    fail_next_flush: AtomicBool,
    commits_inline: AtomicBool,
    fail_load: AtomicBool,
    records_recipients: AtomicBool,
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
                    AccountType::Standard {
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
                        identity_recipient: row.identity_recipient,
                        minimum_recipient_credits: row.minimum_recipient_credits,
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

struct AcceptingSpv {
    instant_send: Option<Arc<RecoveryPersistence>>,
}

#[async_trait::async_trait]
impl SpvChannel for AcceptingSpv {
    async fn broadcast_and_wait(
        &self,
        transaction: &Transaction,
        _timeout: Option<Duration>,
    ) -> Result<dash_spv::BroadcastResult, BroadcastError> {
        if let Some(persistence) = &self.instant_send {
            let lock = dashcore::InstantLock {
                txid: transaction.txid(),
                inputs: dashcore::InstantLock::lock_inputs(transaction),
                ..Default::default()
            };
            persistence
                .instant_locked
                .lock()
                .unwrap()
                .insert(transaction.txid(), (transaction.clone(), lock));
        }
        Ok(dash_spv::BroadcastResult::Accepted { relayed_by: 1 })
    }

    async fn wait_until_ready(&self, _timeout: Duration) -> bool {
        true
    }
}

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
    mock_sdk_at(PlatformVersion::latest())
}

/// A mock SDK on testnet pinned to `platform_version`, which the network
/// also verifiably reports.
fn mock_sdk_at(platform_version: &'static PlatformVersion) -> Arc<dash_sdk::Sdk> {
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(platform_version)
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(platform_version.protocol_version)
        .unwrap();
    Arc::new(sdk)
}

async fn signed_wallet_fixture_at(
    lock: &TrackedAssetLock,
    keys: BTreeMap<u32, AccountViewingKeys>,
    instant_send: bool,
    platform_version: &'static PlatformVersion,
) -> (
    PlatformWallet,
    Arc<RecoveryPersistence>,
    Arc<NetworkShieldedCoordinator>,
    TestDirectory,
    WalletSigner,
) {
    signed_wallet_fixture_on(lock, keys, instant_send, mock_sdk_at(platform_version)).await
}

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
    let store = fixtures::open_store(&path);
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
    let (manager, id, generation, signer) = fixtures::funded_bip44().await;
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
        commits_inline: AtomicBool::new(true),
        fail_load: AtomicBool::new(false),
        records_recipients: AtomicBool::new(true),
        instant_locked: Mutex::new(BTreeMap::new()),
    });
    let broadcaster = if instant_send {
        SpvBroadcaster::from_channel(Arc::new(AcceptingSpv {
            instant_send: Some(persistence.clone()),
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
        .info_mut(&id)
        .tracked_asset_locks
        .insert(lock.out_point, lock.clone());
    *wallet.shielded_keys.write().await = Some(keys);
    (wallet, persistence, signer)
}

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
    old.wallet_manager()
        .write()
        .await
        .info_mut(&old.wallet_id())
        .tracked_asset_locks = restored
        .unused_asset_locks
        .into_values()
        .flatten()
        .collect();
    let wallet = PlatformWallet::new(
        old.sdk_arc(),
        old.wallet_id(),
        old.wallet_manager().clone(),
        old.generation().clone(),
        Arc::new(Notify::new()),
        persistence,
        Arc::clone(&old.identity().broadcaster),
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
        .asset_locks()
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
    let (_, _, _, signer) = fixtures::funded_bip44().await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    let operation = Arc::new(AssetLockOperationContext::new([0x78; 16]));
    for failed_load in [true, false] {
        persistence.fail_load.store(failed_load, Ordering::SeqCst);
        let result = wallet
            .shielded_fund_from_asset_lock(
                AssetLockFunding::DrainWalletBalance {
                    minimum_recipient_credits: None,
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
            assert_matches!(result, Err(PlatformWalletError::Persistence(_)));
            assert_eq!(operation.snapshot().state, AssetLockOperationState::Pending);
        } else {
            let error = result.unwrap_err();
            assert_matches!(
                error.dispatched_source(),
                PlatformWalletError::AddressOperation(_)
            );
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
    let (_, _, _, signer) = fixtures::funded_bip44().await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    let operation = Arc::new(AssetLockOperationContext::new([0x77; 16]));
    let blocker = wallet.shield_guard.lock().await;
    let mut future = Box::pin(wallet.shielded_fund_from_asset_lock(
        AssetLockFunding::DrainWalletBalance {
            minimum_recipient_credits: None,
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
            .asset_locks()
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
        let (_, _, _, signer) = fixtures::funded_bip44().await;
        let prover: &'static super::prover::CachedOrchardProver =
            &super::prover::CachedOrchardProver;
        let operation = Arc::new(AssetLockOperationContext::new([0x97; 16]));
        let error = wallet
            .shielded_fund_from_asset_lock(
                AssetLockFunding::DrainWalletBalance {
                    minimum_recipient_credits: None,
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
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert!(operation.snapshot().out_point.is_none());
        assert_eq!(persistence.committed.lock().unwrap().len(), 1);
        assert!(persistence.staged.lock().unwrap().is_empty());
        assert_eq!(wallet.asset_locks().list_tracked_locks().await.len(), 1);
        *wallet.shielded_keys.write().await = Some(keys);
        let _registration = wallet.register_wallet_drain_operation(operation.clone());
        assert_eq!(
            wallet
                .asset_locks()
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
    assert!(wallet
        .asset_locks()
        .consume_asset_lock(&lock.out_point)
        .await
        .is_err());
    assert!(wallet
        .asset_locks()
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
            assert!(weak.upgrade().is_some());
            None
        };
        wallet
            .asset_locks()
            .complete_wallet_drain(lock.out_point, OPERATION_ID)
            .await
            .unwrap();
        if let Some((owner, contender)) = leases {
            assert_eq!(
                weak.upgrade().unwrap().snapshot().state,
                AssetLockOperationState::Completed
            );
            drop(owner);
            assert!(weak.upgrade().is_some());
            drop(contender);
        }
        assert!(weak.upgrade().is_none());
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
        .asset_locks()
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
        assert_matches!(
            wallet
                .asset_locks()
                .complete_wallet_drain(lock.out_point, OPERATION_ID)
                .await,
            Err(PlatformWalletError::Persistence(_))
        );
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
        .asset_locks()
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

#[tokio::test]
async fn should_refuse_drain_on_a_buffered_persistence_backend() {
    let (lock, keys) = drain_lock_fixture();
    let (wallet, persistence, _, _dir) = wallet_fixture(&lock, keys).await;
    persistence.commits_inline.store(false, Ordering::SeqCst);

    fn refused<T: std::fmt::Debug>(result: WalletResult<T>) {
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
            .asset_locks()
            .complete_wallet_drain(lock.out_point, OPERATION_ID)
            .await,
    );
    let fresh = Arc::new(AssetLockOperationContext::new([0x77; 16]));
    let _registration = wallet
        .asset_locks()
        .register_wallet_drain_operation(fresh.clone());
    refused(wallet.asset_locks().begin_wallet_drain(&fresh).await);
    assert!(fresh.snapshot().out_point.is_none());
    let (_, _, _, signer) = fixtures::funded_bip44().await;
    refused(
        wallet
            .asset_locks()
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
            .asset_locks()
            .resume_asset_lock(&lock.out_point, None)
            .await
            .map(|_| ()),
    );

    assert_ne!(
        persistence.committed_status(&lock.out_point),
        AssetLockStatus::DrainCompleted
    );
    assert!(persistence.staged.lock().unwrap().is_empty());
    assert_eq!(wallet.asset_locks().list_tracked_locks().await.len(), 1);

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
            .asset_locks()
            .begin_wallet_drain(&operation)
            .await
            .unwrap(),
        Some(lock.out_point)
    );
    assert_eq!(persistence.committed.lock().unwrap().len(), 1);
    assert_eq!(operation.snapshot().state, AssetLockOperationState::Pending);
    assert_eq!(operation.snapshot().out_point, Some(lock.out_point));

    wallet
        .asset_locks()
        .complete_wallet_drain(lock.out_point, OPERATION_ID)
        .await
        .unwrap();
    assert_eq!(
        operation.snapshot().state,
        AssetLockOperationState::Completed
    );

    let retry = Arc::new(AssetLockOperationContext::new(OPERATION_ID));
    let _retry_registration = wallet.register_wallet_drain_operation(retry.clone());
    assert_matches!(
        wallet.asset_locks().begin_wallet_drain(&retry).await,
        Err(PlatformWalletError::AssetLockAlreadyConsumed(out_point)) if out_point == lock.out_point);
    assert_eq!(retry.snapshot().state, AssetLockOperationState::Completed);
    drop(registration);
    let fresh = Arc::new(AssetLockOperationContext::new([0x44; 16]));
    let _fresh_registration = wallet.register_wallet_drain_operation(fresh.clone());
    assert_eq!(
        wallet
            .asset_locks()
            .begin_wallet_drain(&fresh)
            .await
            .unwrap(),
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
    assert_matches!(
        result,
        std::task::Poll::Ready(Ok(snapshot))
            if snapshot.state == AssetLockOperationState::Pending
                && snapshot.out_point == Some(lock.out_point));
    drop(scan);
    drop(guard);
    wallet
        .asset_locks()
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

#[tokio::test]
async fn should_name_no_held_lock_when_a_resumed_shield_fails_to_prove() {
    let (fixture_lock, keys) = drain_lock_fixture();
    let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
    let (wallet, persistence, _, _dir, signer) = signed_wallet_fixture(&fixture_lock, keys).await;
    let lock = track_shield(
        &wallet,
        &persistence,
        &fixture_lock,
        recipient,
        50_000_000,
        AssetLockStatus::ChainLocked,
        None,
    )
    .await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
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

    let error = result.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("simulated Orchard proving failure"),
        "the call failed at proving: {error}"
    );
    assert_eq!(error.held_asset_lock(), None);
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(
        persistence.committed_status(&lock.out_point),
        AssetLockStatus::ChainLocked
    );
}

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
        .unwrap_err();

    let seen = seen.into_inner().unwrap();
    assert_eq!(seen.len(), 1);
    assert!(!wallet
        .asset_locks()
        .list_tracked_locks()
        .await
        .iter()
        .any(|tracked| tracked.out_point == seen[0]));
}

const P2PKH_SURPLUS_OUTPUT: PlatformAddress = PlatformAddress::P2pkh([0x44; 20]);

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
    let tracked_before = tracked(wallet.asset_locks().list_tracked_locks().await);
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

    let tracked_after = tracked(wallet.asset_locks().list_tracked_locks().await);
    (
        error,
        seen.into_inner().unwrap(),
        tracked_before,
        tracked_after,
    )
}

fn assert_surplus_refused_as_deprecated_before_any_lock(
    error: &PlatformWalletError,
    seen: &[OutPoint],
    tracked_before: &[OutPoint],
    tracked_after: &[OutPoint],
) {
    assert!(seen.is_empty(), "no lock may be built: {seen:?}");
    assert_eq!(tracked_after, tracked_before);
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    let PlatformWalletError::Sdk(source) = error.dispatched_source() else {
        panic!("expected the SDK's consensus refusal, got {error:?}");
    };
    assert_matches!(
            source.consensus_error(),
            Some(ConsensusError::BasicError(
                BasicError::DeprecatedPlatformAddressTypeError(refused)
            )) if refused.address() == &P2PKH_SURPLUS_OUTPUT);
}

fn assert_shield_lock_built(
    error: &PlatformWalletError,
    seen: &[OutPoint],
    tracked_after: &[OutPoint],
) {
    assert_eq!(seen.len(), 1, "one lock is built: {error:?}");
    assert!(!tracked_after.contains(&seen[0]));
    assert!(
        !matches!(
            error.dispatched_source(),
            PlatformWalletError::Sdk(source) if source.consensus_error().is_some()
        ),
        "the request is not refused by a consensus rule: {error:?}"
    );
}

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

#[tokio::test]
async fn should_build_the_shield_lock_for_a_p2pkh_surplus_output_on_a_network_proven_at_protocol_version_15(
) {
    let (error, seen, _tracked_before, tracked_after) =
        shield_with_surplus_output_on(cold_mock_sdk_on_network_at(15), P2PKH_SURPLUS_OUTPUT).await;

    assert_shield_lock_built(&error, &seen, &tracked_after);
}

#[tokio::test]
async fn should_refuse_a_p2pkh_surplus_output_before_building_a_shield_lock_when_the_network_version_cannot_be_verified(
) {
    let (sdk, _port) = cold_sdk_refusing_connections();
    let (error, seen, tracked_before, tracked_after) =
        shield_with_surplus_output_on(sdk, P2PKH_SURPLUS_OUTPUT).await;

    assert!(seen.is_empty(), "no lock may be built: {seen:?}");
    assert_eq!(tracked_after, tracked_before);
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::Sdk(
            dash_sdk::Error::DapiClientError(_) | dash_sdk::Error::NoAvailableAddressesToRetry(_)
        )
    );
}

const POST_QUANTUM_SURPLUS_OUTPUT: PlatformAddress = PlatformAddress::P2pqkh([0x45; 32]);

#[tokio::test]
async fn should_refuse_a_post_quantum_surplus_output_before_building_a_shield_lock_on_a_network_proven_at_protocol_version_15(
) {
    let (error, seen, tracked_before, tracked_after) =
        shield_with_surplus_output_on(cold_mock_sdk_on_network_at(15), POST_QUANTUM_SURPLUS_OUTPUT)
            .await;

    assert!(seen.is_empty(), "no lock may be built: {seen:?}");
    assert_eq!(tracked_after, tracked_before);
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

#[tokio::test]
async fn should_refuse_a_post_quantum_surplus_lock_when_the_cold_sdk_still_prices_the_previous_schedule(
) {
    let (error, seen, tracked_before, tracked_after) =
        shield_with_surplus_output_on(cold_mock_sdk_on_network_at(16), POST_QUANTUM_SURPLUS_OUTPUT)
            .await;

    assert!(seen.is_empty());
    assert_eq!(tracked_before, tracked_after);
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::ShieldedProtocolVersionMismatch {
            sdk_version: 14,
            network_version: 16
        }
    );
}

#[tokio::test]
async fn should_refuse_a_post_quantum_surplus_output_from_an_sdk_pinned_at_the_latest_version_on_a_network_proven_at_protocol_version_15(
) {
    let (error, seen, tracked_before, tracked_after) = shield_with_surplus_output_on(
        pinned_mock_sdk_on_network_at(15),
        POST_QUANTUM_SURPLUS_OUTPUT,
    )
    .await;

    assert!(seen.is_empty(), "no lock may be built: {seen:?}");
    assert_eq!(tracked_after, tracked_before);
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

async fn resume_built_shield_lock_on_a_network_at(
    network: u32,
) -> (WalletResult<()>, bool, AssetLockStatus, AssetLockStatus) {
    resume_shield_lock(
        network,
        AssetLockStatus::Built,
        200_000,
        Some(P2PKH_SURPLUS_OUTPUT),
    )
    .await
}

async fn resume_shield_lock(
    network: u32,
    status: AssetLockStatus,
    amount: u64,
    surplus: Option<PlatformAddress>,
) -> (WalletResult<()>, bool, AssetLockStatus, AssetLockStatus) {
    let (mut lock, keys) = drain_lock_worth(amount);
    lock.operation_id = None;
    lock.status = status;
    if matches!(
        lock.status,
        AssetLockStatus::Built | AssetLockStatus::Broadcast
    ) {
        lock.proof = None;
    }
    let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
    let (wallet, persistence, _coordinator, _dir, signer) = signed_wallet_fixture_on(
        &lock,
        keys,
        true,
        Arc::new(cold_mock_sdk_on_network_at(network)),
    )
    .await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    wallet
        .fail_shield_from_asset_lock_proof
        .store(true, Ordering::SeqCst);

    let result = Box::pin(wallet.shielded_fund_from_asset_lock(
        AssetLockFunding::FromExistingAssetLock {
            out_point: lock.out_point,
            consume_invitation_voucher: false,
        },
        vec![(recipient, None)],
        &signer,
        prover,
        surplus,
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

#[tokio::test]
async fn should_refuse_resuming_a_built_shield_lock_for_a_p2pkh_surplus_output_on_a_network_proven_at_protocol_version_16(
) {
    let (result, broadcast, live, stored) = resume_built_shield_lock_on_a_network_at(16).await;

    let error = result.unwrap_err();
    assert!(!broadcast);
    assert_eq!(live, AssetLockStatus::Built);
    assert_eq!(stored, AssetLockStatus::Built);
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(error.held_asset_lock(), None);
    let PlatformWalletError::Sdk(source) = error.dispatched_source() else {
        panic!("expected the consensus refusal, got {error:?}");
    };
    assert_matches!(
            source.consensus_error(),
            Some(ConsensusError::BasicError(
                BasicError::DeprecatedPlatformAddressTypeError(refused)
            )) if refused.address() == &P2PKH_SURPLUS_OUTPUT);
}

#[tokio::test]
async fn should_resume_a_built_shield_lock_for_a_p2pkh_surplus_output_on_a_network_proven_at_protocol_version_15(
) {
    let (result, broadcast, live, _stored) = resume_built_shield_lock_on_a_network_at(15).await;

    assert!(broadcast);
    assert_ne!(live, AssetLockStatus::Built);
    let error = result.unwrap_err();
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
fn failing_wipe_host() -> RecordingPersister {
    let host = RecordingPersister::new().attesting(PersistenceCapabilities::SHIELDED_STATE_WIPE);
    host.refuse_wipes(Some(PersistenceErrorKind::Fatal));
    host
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
        .clear(&failing_wipe_host())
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
        .clear(&failing_wipe_host())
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
        .clear(&failing_wipe_host())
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
                minimum_recipient_credits: None,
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
        .unwrap_err();

    assert!(
        error
            .to_string()
            .contains("simulated Orchard proving failure"),
        "the call failed at proving, before any submit: {error}"
    );
    let seen = seen.into_inner().unwrap();
    assert_eq!(seen.len(), 1);
    {
        let locked = persistence.instant_locked.lock().unwrap();
        let (tx, instant_lock) = locked.get(&seen[0].txid).unwrap();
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
        .asset_locks()
        .list_tracked_locks()
        .await
        .into_iter()
        .find(|tracked| tracked.out_point == seen[0])
        .unwrap();
    assert!(
        !matches!(tracked.status, AssetLockStatus::Consumed),
        "{:?}",
        tracked.status
    );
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
                minimum_recipient_credits: None,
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
        .unwrap_err();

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
                minimum_recipient_credits: None,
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

#[tokio::test]
async fn should_refuse_a_generic_resume_to_a_recipient_other_than_the_recorded_one() {
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    let recorded = crate::test_support::orchard_address_fixture(0x51);
    let other = crate::test_support::orchard_address_fixture(0x52);
    lock.shielded_recipient = Some(recorded.to_raw_bytes());
    let (wallet, persistence, _, _dir) = wallet_fixture(&lock, keys).await;
    let (_, _, _, signer) = fixtures::funded_bip44().await;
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
    assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::AssetLockRecipientMismatch {
                out_point,
                recorded: r,
                requested: q,
            } if *out_point == lock.out_point && *r == recorded.to_raw_bytes() && *q == other.to_raw_bytes());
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

#[tokio::test]
async fn should_refuse_a_repeated_uuid_drain_to_a_recipient_other_than_the_recorded_one() {
    let (mut lock, keys) = drain_lock_fixture();
    let recorded = crate::test_support::orchard_address_fixture(0x53);
    let other = crate::test_support::orchard_address_fixture(0x54);
    lock.shielded_recipient = Some(recorded.to_raw_bytes());
    let (wallet, persistence, _, _dir) = wallet_fixture(&lock, keys).await;
    let (_, _, _, signer) = fixtures::funded_bip44().await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    let operation = Arc::new(AssetLockOperationContext::new(OPERATION_ID));

    let error = wallet
        .shielded_fund_from_asset_lock(
            AssetLockFunding::DrainWalletBalance {
                minimum_recipient_credits: None,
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
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::AssetLockRecipientMismatch { .. }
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

#[tokio::test]
async fn should_accept_the_callers_recipient_for_a_legacy_row_without_one() {
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    assert_eq!(lock.shielded_recipient, None);
    let recipient = crate::test_support::orchard_address_fixture(0x55);
    let (wallet, _persistence, _, _dir) = wallet_fixture(&lock, keys).await;
    let (_, _, _, signer) = fixtures::funded_bip44().await;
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
            Some(Duration::from_millis(10)),
            None,
        )
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::AssetLockTransaction(_));
}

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
                minimum_recipient_credits: Some(55_972_000),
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
            .unwrap_err();
        let seen = seen.into_inner().unwrap();
        assert_eq!(seen.len(), 1);
        let stored = persistence
            .committed
            .lock()
            .unwrap()
            .get(&seen[0])
            .cloned()
            .unwrap();
        assert_eq!(
            stored.shielded_recipient,
            Some(recipient.to_raw_bytes()),
            "drain={drain}"
        );
        assert_eq!(stored.operation_id, drain.then_some([0x57; 16]));
        assert_eq!(
            stored.minimum_recipient_credits,
            drain.then_some(55_972_000)
        );
    }
}

async fn fund_typed_amount(
    wallet: &PlatformWallet,
    signer: &WalletSigner,
    recipient: dpp::address_funds::OrchardAddress,
) -> (PlatformWalletError, Vec<OutPoint>) {
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);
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
/// inputs and the funding index back so the next attempt builds the same
/// lock again.
#[tokio::test]
async fn should_abort_typed_amount_funding_when_the_recipient_cannot_be_made_durable() {
    for fail_flush in [false, true] {
        let (mut lock, keys) = drain_lock_fixture();
        lock.operation_id = None;
        let recipient = crate::test_support::orchard_address_fixture(0x58);
        let (wallet, persistence, _, _dir, signer) = signed_wallet_fixture(&lock, keys).await;
        persistence.commits_inline.store(false, Ordering::SeqCst);
        let switch = if fail_flush {
            &persistence.fail_next_flush
        } else {
            &persistence.fail_next_lock_store
        };

        switch.store(true, Ordering::SeqCst);
        let (error, seen) = fund_typed_amount(&wallet, &signer, recipient).await;
        assert_matches!(&error, PlatformWalletError::AssetLockAbandonedBeforeSend { reason: message, .. }
                if message.contains("shielded recipient was not made durable"),
            "fail_flush={fail_flush}: {error}");
        assert_eq!(seen.len(), 1, "fail_flush={fail_flush}");
        assert!(!wallet
            .asset_locks()
            .list_tracked_locks()
            .await
            .iter()
            .any(|tracked| tracked.out_point == seen[0]));
        assert!(!persistence.committed.lock().unwrap().contains_key(&seen[0]));

        // The inputs and the funding index were handed back: the retry builds
        // the same lock again, from the same inputs to the same key, and gets
        // as far as the broadcaster with its row stored this time.
        let (error, retried) = fund_typed_amount(&wallet, &signer, recipient).await;
        assert!(
            !matches!(error, PlatformWalletError::Persistence(_)),
            "fail_flush={fail_flush}: {error}"
        );
        assert_eq!(retried, seen, "fail_flush={fail_flush}");
        assert_eq!(
            persistence.committed.lock().unwrap()[&retried[0]].shielded_recipient,
            Some(recipient.to_raw_bytes())
        );
    }
}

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
        assert_matches!(&error, PlatformWalletError::TransactionBroadcastUnconfirmed(message)
                if message.contains("a restart may still resume it"),
            "fail_flush={fail_flush}: {error}");
        assert_eq!(seen.len(), 1, "fail_flush={fail_flush}");
        assert!(!wallet
            .asset_locks()
            .list_tracked_locks()
            .await
            .iter()
            .any(|tracked| tracked.out_point == seen[0]));
        assert!(!persistence.committed.lock().unwrap().contains_key(&seen[0]));
    }
}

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
    let (_, _, _, signer) = fixtures::funded_bip44().await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    let operation = Arc::new(AssetLockOperationContext::new(OPERATION_ID));

    let result = wallet
        .shielded_fund_from_asset_lock(
            AssetLockFunding::DrainWalletBalance {
                minimum_recipient_credits: None,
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

#[tokio::test]
async fn should_refuse_a_confirmed_drain_repriced_after_a_protocol_upgrade() {
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_initial_version(PlatformVersion::get(15).unwrap())
        .build()
        .unwrap();
    sdk.mock().set_response_protocol_version(16);
    sdk.mock()
        .expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(vec![])))
        .await
        .unwrap();
    let sdk = Arc::new(sdk);
    let (wallet, persistence, _, _dir, signer) =
        signed_wallet_fixture_on(&lock, keys, false, sdk.clone()).await;
    let fee = wallet
        .shielded_wallet_drain_preview(0, 0)
        .await
        .unwrap()
        .estimated_l1_fee_duffs
        .unwrap();
    {
        let mut manager = wallet.wallet_manager().write().await;
        let account = manager
            .info_mut(&wallet.wallet_id())
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap();
        assert_eq!(account.utxos.len(), 1);
        account.utxos.values_mut().next().unwrap().txout.value = 220_112 + fee;
    }
    assert_eq!(sdk.protocol_version_number(), 15);
    let preview = wallet.shielded_wallet_drain_preview(0, 0).await.unwrap();
    assert_eq!(preview.estimated_lock_duffs, Some(220_112));
    assert_eq!(preview.estimated_recipient_credits, Some(55_972_000));

    // A mock fetch ratchets the SDK. Supply the verified network answer separately
    // because the mock does not verify proofs.
    ShieldedAnchors::fetch_current_with_metadata(&sdk)
        .await
        .unwrap();
    sdk.mock_verified_protocol_version(16).unwrap();
    assert_eq!(sdk.protocol_version_number(), 16);
    let refreshed = wallet.shielded_wallet_drain_preview(0, 0).await.unwrap();
    assert_eq!(refreshed.estimated_lock_duffs, preview.estimated_lock_duffs);
    assert_eq!(refreshed.estimated_recipient_credits, Some(250));

    let operation = Arc::new(AssetLockOperationContext::new(OPERATION_ID));
    let _registration = wallet.register_wallet_drain_operation(operation.clone());
    let seen = Mutex::new(Vec::new());
    let observe = |point: OutPoint| seen.lock().unwrap().push(point);
    let error = Box::pin(wallet.shielded_fund_from_asset_lock(
        AssetLockFunding::DrainWalletBalance {
            minimum_recipient_credits: preview.estimated_recipient_credits,
            account_index: 0,
            minimum_lock_duffs: preview.estimated_lock_duffs,
            operation,
        },
        vec![(recipient, None)],
        &signer,
        &super::prover::CachedOrchardProver,
        None,
        0,
        None,
        None,
        Some(&observe),
    ))
    .await
    .unwrap_err();
    assert!(
        seen.lock().unwrap().is_empty(),
        "Core lock built despite reduced payout: {error:?}"
    );
    assert_eq!(
        persistence
            .committed
            .lock()
            .unwrap()
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        [lock.out_point]
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::AssetLockInsufficientFunds {
            available: 220_112,
            ..
        }
    );
}

#[tokio::test]
async fn should_apply_the_archive_floor_before_building_fresh_and_drain_locks() {
    for drain in [false, true] {
        for amount_duffs in [220_111, 220_112] {
            let (mut lock, keys) = drain_lock_fixture();
            lock.operation_id = None;
            let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
            let (wallet, _, _, _dir, signer) =
                signed_wallet_fixture_at(&lock, keys, false, PlatformVersion::latest()).await;
            let operation = Arc::new(AssetLockOperationContext::new([0x6b; 16]));
            let _registration = wallet.register_wallet_drain_operation(operation.clone());
            let funding = if drain {
                let preview = wallet.shielded_wallet_drain_preview(0, 0).await.unwrap();
                let fee = preview.estimated_l1_fee_duffs.unwrap();
                {
                    let mut manager = wallet.wallet_manager().write().await;
                    let account = manager
                        .info_mut(&wallet.wallet_id())
                        .core_wallet
                        .accounts
                        .standard_bip44_accounts
                        .get_mut(&ChildIndex::ZERO)
                        .unwrap();
                    assert_eq!(account.utxos.len(), 1);
                    account.utxos.values_mut().next().unwrap().txout.value = amount_duffs + fee;
                }
                let preview = wallet.shielded_wallet_drain_preview(0, 0).await.unwrap();
                assert_eq!(preview.estimated_lock_duffs, Some(amount_duffs));
                assert_eq!(
                    preview.estimated_recipient_credits,
                    if amount_duffs == 220_112 {
                        Some(250)
                    } else {
                        None
                    }
                );
                AssetLockFunding::DrainWalletBalance {
                    minimum_recipient_credits: preview.estimated_recipient_credits,
                    account_index: 0,
                    minimum_lock_duffs: preview.estimated_lock_duffs,
                    operation,
                }
            } else {
                AssetLockFunding::FromWalletBalance {
                    account_index: 0,
                    amount_duffs,
                    max_fee_duffs: None,
                }
            };
            let seen = Mutex::new(vec![]);
            let observe = |point: OutPoint| seen.lock().unwrap().push(point);
            let prover: &'static super::prover::CachedOrchardProver =
                &super::prover::CachedOrchardProver;
            let error = Box::pin(wallet.shielded_fund_from_asset_lock(
                funding,
                vec![(recipient, None)],
                &signer,
                prover,
                None,
                0,
                None,
                None,
                Some(&observe),
            ))
            .await
            .expect_err("the fixture has no live SPV channel");
            assert_eq!(
                seen.into_inner().unwrap().len(),
                usize::from(amount_duffs == 220_112),
                "drain={drain} {amount_duffs}: {error:?}"
            );
            if amount_duffs == 220_111 {
                assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
            }
        }
    }
}

#[tokio::test]
async fn should_refuse_a_batch_no_proof_can_carry_before_any_core_funding() {
    let dummy_outputs = 16;
    let (mut lock, keys) = drain_lock_fixture();
    lock.operation_id = None;
    let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
    let (wallet, _persistence, _coordinator, _dir, signer) =
        signed_wallet_fixture(&lock, keys).await;
    let prover: &'static super::prover::CachedOrchardProver = &super::prover::CachedOrchardProver;
    let tracked_before = wallet.asset_locks().list_tracked_locks().await.len();
    let operation = Arc::new(AssetLockOperationContext::new([0x6b; 16]));
    let fundings = [
        AssetLockFunding::FromWalletBalance {
            amount_duffs: 5_000_000,
            account_index: 0,
            max_fee_duffs: None,
        },
        AssetLockFunding::DrainWalletBalance {
            minimum_recipient_credits: None,
            account_index: 0,
            minimum_lock_duffs: None,
            operation: operation.clone(),
        },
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
            .unwrap_err();
        assert_matches!(error.dispatched_source(), PlatformWalletError::ShieldedBuildError(m) if m.contains("17 actions"),
            "{label}: got {error:?}");
        assert_eq!(error.payment_delivery(), expected_delivery, "{label}");
        assert!(!error.is_retryable(), "{label}");
        assert!(
            seen.into_inner().unwrap().is_empty(),
            "{label}: no lock built"
        );
        assert_eq!(
            wallet.asset_locks().list_tracked_locks().await.len(),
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
    assert_matches!(preview, Err(PlatformWalletError::ShieldedBuildError(_)));
    wallet
        .shielded_wallet_drain_preview(0, dummy_outputs - 1)
        .await
        .unwrap();
}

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
        .unwrap_err();
    assert_matches!(
        zero.dispatched_source(),
        PlatformWalletError::ShieldedBuildError(_)
    );
    assert_eq!(zero.payment_delivery(), PaymentDelivery::NotSent);

    let unbound = wallet
        .shielded_plan_spend(
            9,
            kind,
            super::note_selection::ShieldedSpendAmount::Exact(1),
        )
        .await
        .unwrap_err();
    assert_matches!(
        unbound.dispatched_source(),
        PlatformWalletError::ShieldedKeyDerivation(_)
    );
    assert_eq!(unbound.payment_delivery(), PaymentDelivery::NotSent);
}

#[tokio::test]
async fn should_refuse_archive_funding_before_any_core_send() {
    let version = PlatformVersion::latest().protocol_version;
    for (sdk, amount_duffs) in [
        (cold_mock_sdk_on_network_at(version), 200_000),
        (pinned_mock_sdk_on_network_at(15), 5_000_000),
        (cold_mock_sdk_on_network_at(u32::MAX), 5_000_000),
    ] {
        let (lock, keys) = drain_lock_fixture();
        let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
        let (wallet, persistence, _, _dir, signer) =
            signed_wallet_fixture_on(&lock, keys, true, Arc::new(sdk)).await;
        wallet
            .fail_shield_from_asset_lock_proof
            .store(true, Ordering::SeqCst);
        let seen = Mutex::new(Vec::new());
        let observer = |point: OutPoint| seen.lock().unwrap().push(point);
        let error = Box::pin(wallet.shielded_fund_from_asset_lock(
            AssetLockFunding::FromWalletBalance {
                amount_duffs,
                account_index: 0,
                max_fee_duffs: None,
            },
            vec![(recipient, None)],
            &signer,
            &super::prover::CachedOrchardProver,
            None,
            0,
            None,
            None,
            Some(&observer),
        ))
        .await
        .unwrap_err();
        match error.dispatched_source() {
            PlatformWalletError::InvalidParameter(msg) => {
                assert_eq!(amount_duffs, 200_000);
                assert!(msg.contains("minimum 220112"));
            }
            PlatformWalletError::ShieldedProtocolVersionMismatch {
                network_version, ..
            } => {
                assert_eq!(amount_duffs, 5_000_000);
                assert_eq!(*network_version, 15);
            }
            PlatformWalletError::NetworkProtocolVersionUnsupported { network, .. } => {
                assert_eq!(*network, u32::MAX)
            }
            other => panic!("unexpected preflight refusal: {other:?}"),
        }
        assert!(seen.lock().unwrap().is_empty(), "{error:?}");
        assert!(persistence.instant_locked.lock().unwrap().is_empty());
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    }
}

#[tokio::test]
async fn should_preserve_archive_drain_preview_when_instant_send_is_available() {
    let pv = PlatformVersion::latest();
    let (lock, keys) = drain_lock_fixture();
    let (wallet, _, _, _dir, _) = signed_wallet_fixture_at(&lock, keys, true, pv).await;
    let preview = wallet.shielded_wallet_drain_preview(0, 0).await.unwrap();
    let credits = preview.estimated_lock_duffs.unwrap() * CREDITS_PER_DUFF;
    let tx = instant_asset_lock_proof_transaction_fixture(None, None);
    let instant = AssetLockProof::Instant(InstantAssetLockProof::new(
        instant_asset_lock_is_lock_fixture(tx.txid()),
        tx,
        0,
    ));
    let chain = PlatformWallet::fallback_proof();
    let quote = |proof| {
        PlatformWallet::solve_lock(credits, 2, proof, None, pv)
            .unwrap()
            .amount
    };
    assert!(quote(&instant) < quote(&chain));
    let proof = if super::fund_from_asset_lock::requires_chain_proof(0, &instant, true, pv) {
        &chain
    } else {
        &instant
    };
    assert!(quote(proof) >= preview.estimated_recipient_credits.unwrap());
}

#[tokio::test]
async fn should_refuse_archive_relay_of_an_underfunded_lock_without_finality() {
    for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
        let (result, broadcast, live, stored) = resume_shield_lock(
            PlatformVersion::latest().protocol_version,
            status.clone(),
            200_000,
            None,
        )
        .await;
        let error = result.unwrap_err();
        assert_matches!(error.dispatched_source(),PlatformWalletError::InvalidParameter(message) if message.contains("minimum 220112"));
        assert!(!broadcast);
        assert_eq!(live, status);
        assert_eq!(stored, status);
    }
}

#[tokio::test]
async fn should_check_the_shield_floor_on_generic_asset_lock_resume() {
    for (status, finalized) in [
        (AssetLockStatus::Built, false),
        (AssetLockStatus::Broadcast, false),
        (AssetLockStatus::Built, true),
        (AssetLockStatus::Broadcast, true),
        (AssetLockStatus::ChainLocked, true),
    ] {
        for shielded in [false, true] {
            let (fixture, keys) = drain_lock_worth(200_000);
            let (wallet, persistence, _, _dir, _) = signed_wallet_fixture_on(
                &fixture,
                keys,
                true,
                Arc::new(cold_mock_sdk_on_network_at(
                    PlatformVersion::latest().protocol_version,
                )),
            )
            .await;
            let mut lock = fixture;
            lock.operation_id = None;
            lock.status = status.clone();
            if !shielded {
                lock.funding_type = AssetLockFundingType::AssetLockAddressTopUp;
            }
            {
                let mut manager = wallet.wallet_manager().write().await;
                let info = manager.info_mut(&wallet.wallet_id());
                let accounts = &mut info.core_wallet.accounts;
                let account = if shielded {
                    &mut accounts.asset_lock_shielded_address_topup
                } else {
                    &mut accounts.asset_lock_address_topup
                };
                let address = account.as_mut().unwrap().next_address(None).unwrap();
                let Some(TransactionPayload::AssetLockPayloadType(payload)) =
                    &mut lock.transaction.special_transaction_payload
                else {
                    unreachable!()
                };
                payload.credit_outputs[0].script_pubkey = address.script_pubkey();
                lock.out_point = OutPoint::new(lock.transaction.txid(), 0);
                lock.proof = finalized.then_some(AssetLockProof::Chain(ChainAssetLockProof {
                    core_chain_locked_height: 42,
                    out_point: lock.out_point,
                }));
                info.tracked_asset_locks
                    .insert(lock.out_point, lock.clone());
            }
            let result = wallet
                .asset_locks()
                .resume_asset_lock(&lock.out_point, Some(Duration::from_secs(1)))
                .await;
            let sent = persistence
                .instant_locked
                .lock()
                .unwrap()
                .contains_key(&lock.transaction.txid());
            assert_eq!(
                sent,
                !shielded && !finalized,
                "{status:?} {shielded} {result:?}"
            );
            if shielded && !finalized {
                let error = result.unwrap_err();
                assert_matches!(error.dispatched_source(), PlatformWalletError::InvalidParameter(message) if message.contains("minimum 220112"));
                assert_eq!(live_status(&wallet, &lock.out_point).await, status);
            } else {
                result.unwrap();
            }
        }
    }
}

async fn track_shield(
    wallet: &PlatformWallet,
    persistence: &RecoveryPersistence,
    fixture_lock: &TrackedAssetLock,
    recipient: dpp::address_funds::OrchardAddress,
    amount: u64,
    status: AssetLockStatus,
    operation_id: Option<[u8; 16]>,
) -> TrackedAssetLock {
    let lock = {
        let mut manager = wallet.wallet_manager().write().await;
        let info = manager.info_mut(&wallet.wallet_id());
        let credit_address = info
            .core_wallet
            .accounts
            .asset_lock_shielded_address_topup
            .as_mut()
            .unwrap()
            .next_address(None)
            .unwrap();
        let mut lock = fixture_lock.clone();
        lock.transaction.special_transaction_payload =
            Some(TransactionPayload::AssetLockPayloadType(AssetLockPayload {
                version: 1,
                credit_outputs: vec![TxOut {
                    value: amount,
                    script_pubkey: credit_address.script_pubkey(),
                }],
            }));
        lock.out_point = OutPoint::new(lock.transaction.txid(), 0);
        lock.proof = (status == AssetLockStatus::ChainLocked).then_some(AssetLockProof::Chain(
            ChainAssetLockProof {
                core_chain_locked_height: 42,
                out_point: lock.out_point,
            },
        ));
        lock.amount = amount;
        lock.operation_id = operation_id;
        lock.status = status;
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
    lock
}

#[tokio::test]
async fn should_resolve_a_finalized_shield_below_the_new_lock_floor_without_relay() {
    let (fixture, keys) = drain_lock_fixture();
    let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
    let (wallet, persistence, _, _dir, signer) =
        signed_wallet_fixture_at(&fixture, keys, false, PlatformVersion::latest()).await;
    let lock = track_shield(
        &wallet,
        &persistence,
        &fixture,
        recipient,
        220_098,
        AssetLockStatus::ChainLocked,
        None,
    )
    .await;
    let funding = AssetLockFunding::FromExistingAssetLock {
        out_point: lock.out_point,
        consume_invitation_voucher: false,
    };
    let (pv, fee) = wallet.shield_lock_floor(&funding, 2, None).await.unwrap();
    assert!(lock.amount * CREDITS_PER_DUFF < fee);
    let FundingResolution::Resolved(resolved) = wallet
        .asset_locks()
        .resolve_funding_with_is_timeout_fallback(
            funding,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            lock.shielded_recipient.map(AssetLockRecipient::Shielded),
            &signer,
            None,
        )
        .await
        .unwrap()
    else {
        panic!("expected a persisted chain proof")
    };
    let quote =
        PlatformWallet::solve_lock(lock.amount * CREDITS_PER_DUFF, 2, &resolved.proof, None, pv)
            .unwrap();
    assert!(quote.amount > 0);
    assert!(persistence.instant_locked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn should_enforce_a_repriced_drain_minimum_on_uuid_resume_only_before_core_relay() {
    check_repriced_drain_resume(false).await;
}

#[tokio::test]
async fn should_enforce_the_stored_drain_minimum_after_restart_only_before_core_relay() {
    check_repriced_drain_resume(true).await;
}

async fn check_repriced_drain_resume(restart: bool) {
    const CONFIRMED: u64 = 55_972_000;
    let amount = 220_112;
    let minimum = PlatformWallet::solve_lock(
        amount * CREDITS_PER_DUFF,
        2,
        &PlatformWallet::fallback_proof(),
        None,
        PlatformVersion::get(15).unwrap(),
    )
    .unwrap()
    .amount;
    assert_eq!(minimum, CONFIRMED);
    for status in [
        AssetLockStatus::Built,
        AssetLockStatus::Broadcast,
        AssetLockStatus::ChainLocked,
    ] {
        let (mut fixture, keys) = drain_lock_fixture();
        fixture.operation_id = None;
        // A UUID retry can raise the minimum. An outpoint-only retry must
        // retain the stronger minimum from the original checkpoint.
        fixture.minimum_recipient_credits = Some(if restart { minimum } else { 1 });
        let recipient = dpp::address_funds::OrchardAddress::from(keys[&0].default_address);
        let (wallet, persistence, _, _dir, signer) =
            signed_wallet_fixture_with(&fixture, keys, true).await;
        let lock = track_shield(
            &wallet,
            &persistence,
            &fixture,
            recipient,
            amount,
            status.clone(),
            Some(OPERATION_ID),
        )
        .await;
        let operation = Arc::new(AssetLockOperationContext::new(OPERATION_ID));
        let wallet = if restart {
            restart_wallet(wallet, persistence.clone()).await
        } else {
            wallet
        };
        let funding = if restart {
            if status != AssetLockStatus::ChainLocked {
                let error = wallet
                    .asset_locks()
                    .resume_asset_lock(&lock.out_point, Some(Duration::from_secs(1)))
                    .await
                    .unwrap_err();
                assert_eq!(
                    error.payment_delivery(),
                    PaymentDelivery::LockHeld(lock.out_point)
                );
            }
            AssetLockFunding::FromExistingAssetLock {
                out_point: lock.out_point,
                consume_invitation_voucher: false,
            }
        } else {
            AssetLockFunding::DrainWalletBalance {
                account_index: 0,
                operation: operation.clone(),
                minimum_lock_duffs: Some(amount),
                minimum_recipient_credits: Some(minimum),
            }
        };
        if restart && status != AssetLockStatus::ChainLocked {
            let error = wallet
                .shield_lock_floor(&funding, 2, Some(1))
                .await
                .unwrap_err();
            assert_eq!(
                error.payment_delivery(),
                PaymentDelivery::LockHeld(lock.out_point)
            );
        }
        let resume = wallet.shielded_fund_from_asset_lock(
            funding,
            vec![(recipient, None)],
            &signer,
            &super::prover::CachedOrchardProver,
            None,
            0,
            None,
            Some(Duration::from_secs(1)),
            None,
        );
        let result = MOCK_SHIELD_BROADCAST
            .scope(
                |st| {
                    assert_matches!(st, StateTransition::ShieldFromAssetLock(shield)
                        if (1..CONFIRMED).contains(&shield.value_balance()));
                    StateTransitionProofResult::VerifiedAssetLockConsumed(
                        StoredAssetLockInfo::FullyConsumed,
                    )
                },
                Box::pin(resume),
            )
            .await;
        // The accepting SPV channel records every Core relay as an instant lock.
        assert!(
            persistence.instant_locked.lock().unwrap().is_empty(),
            "{status:?}: {result:?}"
        );
        if !restart {
            assert_eq!(operation.snapshot().out_point, Some(lock.out_point));
        }
        if status == AssetLockStatus::ChainLocked {
            result.unwrap();
            if !restart {
                assert_eq!(
                    operation.snapshot().state,
                    AssetLockOperationState::Completed
                );
            }
            assert_eq!(
                persistence.committed_status(&lock.out_point),
                AssetLockStatus::DrainCompleted
            );
        } else {
            let error = result.unwrap_err();
            assert_matches!(error.dispatched_source(), PlatformWalletError::AssetLockInsufficientFunds {
                available, required
            } if *available == amount && *required > amount);
            assert_eq!(
                error.payment_delivery(),
                PaymentDelivery::LockHeld(lock.out_point)
            );
            if !restart {
                assert_eq!(operation.snapshot().state, AssetLockOperationState::Pending);
            }
            assert_eq!(persistence.committed_status(&lock.out_point), status);
            assert_eq!(live_status(&wallet, &lock.out_point).await, status);
        }
    }
}
