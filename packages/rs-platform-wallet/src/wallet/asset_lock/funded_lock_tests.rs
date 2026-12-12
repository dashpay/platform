//! Flow-level tests of the funded-lock seam (`AssetLockManager::with_funded_lock`):
//! once an operation holds a Core lock, no failure is `NotSent`, and the lock is
//! named as held only when the error proves nothing reached Platform while the
//! lock remains resumable.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::types::epoch::EpochQuery;
use dash_sdk::platform::LimitQuery;
use dash_sdk::query_types::ExtendedEpochInfos;
use dash_spv::BroadcastResult;
use dashcore::{Network, OutPoint, Transaction, Txid};
use dpp::address_funds::{AddressWitness, PlatformAddress};
use dpp::block::extended_epoch_info::v0::ExtendedEpochInfoV0;
use dpp::block::extended_epoch_info::ExtendedEpochInfo;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::signer::Signer;
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::{AssetLockProof, Identifier};
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
use dpp::version::{PlatformVersion, LATEST_VERSION};
use dpp::ProtocolError;
use key_wallet::account::account_collection::PlatformPaymentAccountKey;
use key_wallet::bip32::{ChildIndex, DerivationPath};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use tokio::sync::Notify;

use crate::broadcaster::{BroadcastError, SpvBroadcaster, SpvChannel};
use crate::changeset::{
    ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::error::{PlatformWalletError, SIGNER_KEY_UNAVAILABLE_PREFIX};
use crate::test_support::{
    fund_test_platform_wallet, test_platform_wallet_manager, test_platform_wallet_manager_on,
    test_platform_wallet_manager_with, test_pubkey, NoopTestPersister, WalletSigner,
    TEST_PLATFORM_WALLET_MNEMONIC,
};
use crate::util::lock_unpoisoned;
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::asset_lock::AssetLockFunding;
use crate::wallet::identity::network::{
    classical_new_identity_keys, new_identity_keys, SeedCryptoProvider,
};
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;
use crate::{
    seed_for_mnemonic, PaymentDelivery, PlatformWalletManager, CLASSICAL_NEW_IDENTITY_KEY_COUNT,
};

#[derive(Debug, Default)]
struct KeylessSigner(Mutex<Vec<KeyType>>);

impl KeylessSigner {
    fn asked(&self) -> Vec<KeyType> {
        lock_unpoisoned(&self.0).clone()
    }
}

fn key_unavailable() -> ProtocolError {
    ProtocolError::Generic(format!(
        "{SIGNER_KEY_UNAVAILABLE_PREFIX}no key in this test"
    ))
}

#[async_trait]
impl Signer<IdentityPublicKey> for KeylessSigner {
    async fn sign(&self, key: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        lock_unpoisoned(&self.0).push(key.key_type());
        Err(key_unavailable())
    }
    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(key_unavailable())
    }
    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

#[async_trait]
impl Signer<PlatformAddress> for KeylessSigner {
    async fn sign(&self, _: &PlatformAddress, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        Err(key_unavailable())
    }
    async fn sign_create_witness(
        &self,
        _: &PlatformAddress,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(key_unavailable())
    }
    fn can_sign_with(&self, _: &PlatformAddress) -> bool {
        true
    }
}

#[derive(Default)]
struct CountingSpvChannel {
    sends: AtomicUsize,
}

#[async_trait]
impl SpvChannel for CountingSpvChannel {
    async fn broadcast_and_wait(
        &self,
        _: &Transaction,
        _: Option<Duration>,
    ) -> Result<BroadcastResult, BroadcastError> {
        self.sends.fetch_add(1, Ordering::SeqCst);
        Err(BroadcastError::Rejected {
            reason: "counted, never sent".to_string(),
        })
    }
    async fn wait_until_ready(&self, _: Duration) -> bool {
        true
    }
}

struct InvitationRecordRefused;

impl PlatformWalletPersistence for InvitationRecordRefused {
    fn store(&self, _: WalletId, cs: PlatformWalletChangeSet) -> Result<(), PersistenceError> {
        if cs.invitations.is_some() {
            return Err(PersistenceError::backend(
                "simulated invitation store failure",
            ));
        }
        Ok(())
    }
    fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

async fn wallet() -> (
    Arc<PlatformWalletManager<NoopTestPersister>>,
    Arc<PlatformWallet>,
    WalletSigner,
) {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    let signer = fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 50_000_000).await;
    (manager, wallet, signer)
}

async fn wallet_at_latest() -> (
    Arc<PlatformWalletManager<NoopTestPersister>>,
    Arc<PlatformWallet>,
    WalletSigner,
) {
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_initial_version(PlatformVersion::latest())
        .build()
        .expect("mock sdk");
    let (manager, wallet_id) =
        test_platform_wallet_manager_on(sdk, Arc::new(NoopTestPersister)).await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    let signer = fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 50_000_000).await;
    (manager, wallet, signer)
}

async fn network_at_latest(wallet: &PlatformWallet) {
    let mut sdk = wallet.sdk().clone();
    let epoch = ExtendedEpochInfo::from(ExtendedEpochInfoV0 {
        index: 0,
        first_block_time: 0,
        first_block_height: 0,
        first_core_block_height: 0,
        fee_multiplier_permille: 0,
        protocol_version: LATEST_VERSION,
    });
    sdk.mock()
        .expect_fetch::<ExtendedEpochInfo, _>(
            LimitQuery {
                query: EpochQuery::genesis(),
                limit: Some(1),
                start_info: None,
            },
            Some(epoch.clone()),
        )
        .await
        .expect("epoch probe");
    sdk.mock()
        .expect_fetch_many::<_, ExtendedEpochInfo, _, ExtendedEpochInfos>(
            LimitQuery {
                query: EpochQuery::ascending_from(0),
                limit: Some(2),
                start_info: None,
            },
            Some(ExtendedEpochInfos::from_iter([(0, Some(epoch))])),
        )
        .await
        .expect("epoch confirm");
    sdk.mock_verified_protocol_version(LATEST_VERSION)
        .expect("mock version");
}

async fn track_lock_of(
    wallet: &PlatformWallet,
    signer: &WalletSigner,
    funding_type: AssetLockFundingType,
    identity_index: u32,
    amount_duffs: u64,
    status: AssetLockStatus,
) -> (OutPoint, DerivationPath) {
    let (transaction, path) = wallet
        .asset_locks
        .build_asset_lock_transaction(amount_duffs, 0, funding_type, identity_index, signer)
        .await
        .expect("build asset lock");
    let out_point = OutPoint::new(transaction.txid(), 0);
    let proof = (!matches!(status, AssetLockStatus::Built | AssetLockStatus::Broadcast)).then_some(
        AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 42,
            out_point,
        }),
    );
    wallet
        .wallet_manager()
        .write()
        .await
        .get_wallet_info_mut(&wallet.wallet_id())
        .expect("wallet")
        .tracked_asset_locks
        .insert(
            out_point,
            TrackedAssetLock {
                operation_id: None,
                shielded_recipient: None,
                out_point,
                transaction,
                account_index: 0,
                funding_type,
                identity_index,
                amount: amount_duffs,
                status,
                proof,
            },
        );
    (out_point, path)
}

async fn tracked_status(wallet: &PlatformWallet, out_point: OutPoint) -> AssetLockStatus {
    wallet
        .wallet_manager()
        .read()
        .await
        .get_wallet_info(&wallet.wallet_id())
        .expect("wallet")
        .tracked_asset_locks[&out_point]
        .status
        .clone()
}

fn resume(out_point: OutPoint) -> AssetLockFunding {
    AssetLockFunding::FromExistingAssetLock {
        out_point,
        consume_invitation_voucher: false,
    }
}

fn master_key() -> IdentityPublicKey {
    IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 0,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::MASTER,
        contract_bounds: None,
        key_type: KeyType::ECDSA_SECP256K1,
        read_only: false,
        data: BinaryData::new(test_pubkey().to_bytes()),
        disabled_at: None,
    })
}

fn assert_holds(error: &PlatformWalletError, out_point: OutPoint) {
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::LockHeld(out_point),
        "{error:?}"
    );
    assert!(!error.is_retryable(), "{error:?}");
}

fn assert_names_no_lock(error: &PlatformWalletError) {
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::MaybeSent,
        "{error:?}"
    );
    assert_eq!(error.held_asset_lock(), None, "{error:?}");
    assert!(!error.is_retryable(), "{error:?}");
}

#[tokio::test]
async fn registration_holds_lock_and_checks_keys_before_broadcasting_built_lock() {
    let (_m, wallet, signer) = wallet().await;
    let (cl_op, _) = track_lock_of(
        &wallet,
        &signer,
        AssetLockFundingType::IdentityRegistration,
        0,
        1_000_000,
        AssetLockStatus::ChainLocked,
    )
    .await;
    let err = wallet
        .identity()
        .register_identity_with_funding(
            resume(cl_op),
            0,
            BTreeMap::from([(0, master_key())]),
            &KeylessSigner::default(),
            &signer,
            None,
            None,
        )
        .await
        .expect_err("mock fails");
    assert_holds(&err, cl_op);

    let (_m2, wallet2, signer2) = self::wallet().await;
    let (built_op, _) = track_lock_of(
        &wallet2,
        &signer2,
        AssetLockFundingType::IdentityRegistration,
        0,
        1_000_000,
        AssetLockStatus::Built,
    )
    .await;
    let err = wallet2
        .identity()
        .register_identity_with_funding(
            resume(built_op),
            0,
            BTreeMap::from([(0, master_key())]),
            &KeylessSigner::default(),
            &signer2,
            None,
            None,
        )
        .await
        .expect_err("refused before broadcast");
    assert_holds(&err, built_op);
    assert_eq!(
        tracked_status(&wallet2, built_op).await,
        AssetLockStatus::Built
    );
}

#[tokio::test]
async fn post_quantum_keys_and_funding_minimums_at_latest_protocol_version() {
    let (_m, wallet, signer) = wallet_at_latest().await;
    network_at_latest(&wallet).await;
    let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC).expect("seed");
    let pq = new_identity_keys(&seed, wallet.network(), 0, LATEST_VERSION).expect("pq keys");
    let min_duffs = pq.funding_minimum_credits.div_ceil(1_000);
    assert!(min_duffs > 250_000);
    let pq_map: BTreeMap<u32, IdentityPublicKey> = pq
        .keys
        .iter()
        .map(|k| (k.key.id(), k.key.clone()))
        .collect();

    // 1. Fresh lock below minimum (and below fee-increase-raised minimum) refused as NotSent without building.
    let id_signer = KeylessSigner::default();
    let err = wallet
        .identity()
        .register_identity_with_funding(
            AssetLockFunding::FromWalletBalance {
                amount_duffs: min_duffs - 1,
                account_index: 0,
                max_fee_duffs: None,
            },
            0,
            pq_map.clone(),
            &id_signer,
            &signer,
            None,
            None,
        )
        .await
        .expect_err("below min");
    assert!(matches!(
        err.dispatched_source(),
        PlatformWalletError::IdentityFundingBelowMinimum { funding_duffs, minimum_duffs }
            if *funding_duffs == min_duffs - 1 && *minimum_duffs == min_duffs
    ));
    assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
    assert!(id_signer.asked().is_empty());
    assert!(wallet.asset_locks.list_tracked_locks().await.is_empty());

    let public_keys: Vec<_> = pq.keys.iter().map(|k| k.key.clone()).collect();
    let raised_min = IdentityCreateTransition::estimated_funding_for_keys(
        &public_keys,
        2_000,
        PlatformVersion::latest(),
    )
    .expect("estimate")
    .div_ceil(1_000);
    assert!(raised_min > min_duffs);
    let err = wallet
        .identity()
        .register_identity_with_funding(
            AssetLockFunding::FromWalletBalance {
                amount_duffs: min_duffs,
                account_index: 0,
                max_fee_duffs: None,
            },
            0,
            pq_map.clone(),
            &KeylessSigner::default(),
            &signer,
            None,
            Some(PutSettings {
                user_fee_increase: Some(2_000),
                ..Default::default()
            }),
        )
        .await
        .expect_err("short at fee increase");
    assert!(matches!(
        err.dispatched_source(),
        PlatformWalletError::IdentityFundingBelowMinimum { funding_duffs, minimum_duffs }
            if *funding_duffs == min_duffs && *minimum_duffs == raised_min
    ));
    assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);

    // 2. Resumed Built & Broadcast locks below minimum are refused before relay and stay held.
    for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
        let (_m_res, wallet_res, signer_res) = wallet_at_latest().await;
        network_at_latest(&wallet_res).await;
        let (op, _) = track_lock_of(
            &wallet_res,
            &signer_res,
            AssetLockFundingType::IdentityRegistration,
            0,
            min_duffs - 1,
            status.clone(),
        )
        .await;
        let channel = Arc::new(CountingSpvChannel::default());
        let mut identity = wallet_res.identity().clone();
        identity.asset_locks = Arc::new(AssetLockManager::new(
            Arc::clone(&identity.sdk),
            Arc::clone(&identity.wallet_manager),
            identity.wallet_id,
            Arc::new(Notify::new()),
            Arc::new(SpvBroadcaster::from_channel(Arc::clone(&channel) as _)),
            identity.persister.clone(),
        ));
        let id_signer = KeylessSigner::default();
        let err = identity
            .register_identity_with_funding(
                resume(op),
                0,
                pq_map.clone(),
                &id_signer,
                &signer_res,
                None,
                None,
            )
            .await
            .expect_err("short resumed lock");
        assert!(matches!(
            err.dispatched_source(),
            PlatformWalletError::IdentityFundingBelowMinimum { funding_duffs, minimum_duffs }
                if *funding_duffs == min_duffs - 1 && *minimum_duffs == min_duffs
        ));
        assert_holds(&err, op);
        assert!(id_signer.asked().is_empty());
        assert_eq!(channel.sends.load(Ordering::SeqCst), 0);
        assert_eq!(tracked_status(&wallet_res, op).await, status);
    }

    // 3. Resumed ChainLocked lock (even below min) reaches identity signer with ML_DSA_65 keys;
    //    classical keys are refused before signing.
    let (_m_cl, wallet_cl, signer_cl) = wallet_at_latest().await;
    network_at_latest(&wallet_cl).await;
    let (cl_op, _) = track_lock_of(
        &wallet_cl,
        &signer_cl,
        AssetLockFundingType::IdentityRegistration,
        0,
        min_duffs - 1,
        AssetLockStatus::ChainLocked,
    )
    .await;
    let id_signer = KeylessSigner::default();
    let err = wallet_cl
        .identity()
        .register_identity_with_funding(
            resume(cl_op),
            0,
            pq_map,
            &id_signer,
            &signer_cl,
            None,
            None,
        )
        .await
        .expect_err("keyless");
    assert_holds(&err, cl_op);
    let asked = id_signer.asked();
    assert!(!asked.is_empty() && asked.iter().all(|t| *t == KeyType::ML_DSA_65));

    let classical = classical_new_identity_keys(
        &seed,
        wallet_cl.network(),
        0,
        CLASSICAL_NEW_IDENTITY_KEY_COUNT,
    )
    .expect("classical");
    let id_signer = KeylessSigner::default();
    let err = wallet_cl
        .identity()
        .register_identity_with_funding(
            resume(cl_op),
            0,
            classical
                .iter()
                .map(|k| (k.key.id(), k.key.clone()))
                .collect(),
            &id_signer,
            &signer_cl,
            None,
            None,
        )
        .await
        .expect_err("classical refused");
    assert_holds(&err, cl_op);
    assert!(err.to_string().contains("protocol version"));
    assert!(id_signer.asked().is_empty());
}

#[tokio::test]
async fn top_up_reaching_mock_sdk_transport_error_names_no_lock() {
    let (_m, wallet, signer) = wallet().await;
    let id = Identifier::from([4; 32]);
    let identity = Identity::V0(IdentityV0 {
        id,
        public_keys: BTreeMap::from([(0, master_key())]),
        balance: 0,
        revision: 0,
    });
    wallet
        .wallet_manager()
        .write()
        .await
        .get_wallet_info_mut(&wallet.wallet_id())
        .unwrap()
        .identity_manager
        .add_identity_unstored(identity, 3, wallet.wallet_id())
        .unwrap();
    let (topup_op, _) = track_lock_of(
        &wallet,
        &signer,
        AssetLockFundingType::IdentityTopUp,
        3,
        1_000_000,
        AssetLockStatus::ChainLocked,
    )
    .await;
    assert_names_no_lock(
        &wallet
            .identity()
            .top_up_identity_with_funding(&id, resume(topup_op), &signer, None)
            .await
            .expect_err("mock fails"),
    );
}

#[tokio::test]
async fn address_funding_reaching_mock_sdk_transport_error_names_no_lock() {
    let (_m, wallet, signer) = wallet().await;
    let addr = wallet
        .platform()
        .next_unused_receive_address(PlatformPaymentAccountKey {
            account: ChildIndex::ZERO,
            key_class: ChildIndex::ZERO,
        })
        .await
        .expect("address");
    let (addr_op, _) = track_lock_of(
        &wallet,
        &signer,
        AssetLockFundingType::AssetLockAddressTopUp,
        0,
        1_000_000,
        AssetLockStatus::ChainLocked,
    )
    .await;
    assert_names_no_lock(
        &wallet
            .platform()
            .fund_from_asset_lock(
                resume(addr_op),
                0,
                BTreeMap::from([(addr, None)]),
                vec![],
                &KeylessSigner::default(),
                &signer,
                None,
                None,
            )
            .await
            .expect_err("mock fails"),
    );
}

#[tokio::test]
async fn funded_lock_seam_boundaries_and_terminal_statuses() {
    let (_m, wallet, signer) = wallet().await;
    let (op, _) = track_lock_of(
        &wallet,
        &signer,
        AssetLockFundingType::IdentityRegistration,
        0,
        1_000_000,
        AssetLockStatus::ChainLocked,
    )
    .await;
    let refused = || PlatformWalletError::Sdk(dash_sdk::Error::Protocol(key_unavailable()));
    let locks = &wallet.asset_locks;
    assert_holds(&locks.funded_lock_error(refused(), Some(op)).await, op);
    assert_holds(&locks.resume_error(refused(), &op).await, op);
    assert_holds(
        &locks
            .funded_lock_error(PlatformWalletError::FinalityTimeout(op), Some(op))
            .await,
        op,
    );
    assert_names_no_lock(
        &locks
            .funded_lock_error(
                PlatformWalletError::Sdk(dash_sdk::Error::Generic("transport".into())),
                Some(op),
            )
            .await,
    );
    assert_names_no_lock(&locks.handoff_failure(op).await);
    assert!(matches!(
        locks
            .funded_lock_error(PlatformWalletError::AssetLockAlreadyConsumed(op), Some(op))
            .await,
        PlatformWalletError::AssetLockAlreadyConsumed(_)
    ));

    let untracked = OutPoint::new(Txid::from_byte_array([1; 32]), 9);
    assert_names_no_lock(&locks.funded_lock_error(refused(), Some(untracked)).await);
    assert_names_no_lock(&locks.funded_lock_error(refused(), None).await);
    assert_eq!(
        locks
            .resume_error(
                PlatformWalletError::AssetLockNotTracked(untracked),
                &untracked
            )
            .await
            .payment_delivery(),
        PaymentDelivery::NotSent
    );

    for status in [
        AssetLockStatus::Consumed,
        AssetLockStatus::DrainCompleted,
        AssetLockStatus::RecoveredFromChain,
    ] {
        wallet
            .wallet_manager()
            .write()
            .await
            .get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .tracked_asset_locks
            .get_mut(&op)
            .unwrap()
            .status = status;
        assert_names_no_lock(&locks.funded_lock_error(refused(), Some(op)).await);
        assert_names_no_lock(
            &locks
                .funded_lock_error(PlatformWalletError::FinalityTimeout(op), Some(op))
                .await,
        );
        assert_names_no_lock(
            &locks
                .resume_error(PlatformWalletError::FinalityTimeout(op), &op)
                .await,
        );
        assert_names_no_lock(&locks.handoff_failure(op).await);
    }
}

#[tokio::test]
async fn invitation_row_store_failure_names_no_voucher_lock() {
    let (mgr, wid) = test_platform_wallet_manager_with(Arc::new(InvitationRecordRefused)).await;
    let w = mgr.get_wallet(&wid).await.expect("wallet");
    let s = fund_test_platform_wallet(w.wallet_manager(), &wid, 50_000_000).await;
    let (inv_op, inv_path) = track_lock_of(
        &w,
        &s,
        AssetLockFundingType::IdentityInvitation,
        0,
        1_000_000,
        AssetLockStatus::ChainLocked,
    )
    .await;
    let err = w
        .identity()
        .funded_invitation_uri(
            &inv_path,
            inv_op,
            1_000_000,
            1,
            1,
            None,
            0,
            &SeedCryptoProvider::from_seed([0; 64], Network::Testnet),
        )
        .await
        .expect_err("store refused");
    assert!(matches!(
        err.dispatched_source(),
        PlatformWalletError::AssetLockTransaction(_)
    ));
    assert_names_no_lock(&err);
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn shielded_funding_below_pool_fee_classifies_fresh_vs_resumed() {
    use crate::test_support::orchard_address_fixture;
    use crate::wallet::shielded::{
        prover::CachedOrchardProver, FileBackedShieldedStore, NetworkShieldedCoordinator,
    };
    use dpp::balances::credits::CREDITS_PER_DUFF;

    let (_m, wallet, signer) = wallet().await;
    let dir = std::env::temp_dir().join(format!("funded_lock_{}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("shielded.sqlite");
    let store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    let coordinator = Arc::new(NetworkShieldedCoordinator::new(
        wallet.sdk_arc(),
        Network::Testnet,
        path,
        store,
    ));
    let pool_fee =
        PlatformWallet::shield_from_asset_lock_pool_fee(2, wallet.sdk.version()).unwrap();
    let requested = pool_fee / CREDITS_PER_DUFF;

    // 1. Fresh funding below pool fee -> NotSent, InvalidParameter, no lock tracked.
    let err = wallet
        .shielded_fund_from_asset_lock(
            &coordinator,
            AssetLockFunding::FromWalletBalance {
                amount_duffs: requested,
                account_index: 0,
                max_fee_duffs: None,
            },
            vec![(orchard_address_fixture(0x58), None)],
            &signer,
            &CachedOrchardProver,
            None,
            0,
            None,
            None,
            None,
        )
        .await
        .expect_err("below pool fee");
    let minimum = requested + 1;
    assert!(matches!(
        &err,
        PlatformWalletError::InvalidParameter(m)
            if m.contains(&format!("{requested} duffs"))
                && m.contains(&format!("minimum {minimum} duffs"))
    ));
    assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
    assert!(wallet.asset_locks.list_tracked_locks().await.is_empty());

    // 2. Resumed lock too small for pool fee -> MaybeSent, names no lock.
    let (op, _) = track_lock_of(
        &wallet,
        &signer,
        AssetLockFundingType::AssetLockShieldedAddressTopUp,
        0,
        1_000_000,
        AssetLockStatus::ChainLocked,
    )
    .await;
    wallet
        .wallet_manager()
        .write()
        .await
        .get_wallet_info_mut(&wallet.wallet_id())
        .unwrap()
        .tracked_asset_locks
        .get_mut(&op)
        .unwrap()
        .amount = requested;
    let err = wallet
        .shielded_fund_from_asset_lock(
            &coordinator,
            resume(op),
            vec![(orchard_address_fixture(0x58), None)],
            &signer,
            &CachedOrchardProver,
            None,
            0,
            None,
            None,
            None,
        )
        .await
        .expect_err("resumed lock too small");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(matches!(
        err.dispatched_source(),
        PlatformWalletError::ShieldedBuildError(_)
    ));
    assert_names_no_lock(&err);
}
