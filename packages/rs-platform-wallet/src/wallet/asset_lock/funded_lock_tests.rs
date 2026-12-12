//! Flow-level tests of the funded-lock seam
//! ([`AssetLockManager::with_funded_lock`]): once an asset-lock-funded
//! operation holds its Core lock, no failure is `NotSent`, and the lock is
//! named as held only for a refusal that proves nothing reached Platform,
//! while the lock is resumable.
//!
//! Each flow resumes a tracked, chain-locked lock (so no broadcast is needed)
//! against a mock SDK with no expectations, so the Platform submit fails. A
//! signer refusal (`NotSent`) names the resumed lock as held; a submit that
//! may have reached Platform (the mock's transport error, `MaybeSent`) names
//! none, as the lock may already be spent.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dash_spv::BroadcastResult;
use dashcore::OutPoint;
use dpp::address_funds::{AddressWitness, PlatformAddress};
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::{AssetLockProof, Identifier};
use dpp::ProtocolError;
use key_wallet::account::account_collection::PlatformPaymentAccountKey;
use key_wallet::bip32::ChildIndex;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use tokio::sync::Notify;

use dash_sdk::platform::types::epoch::EpochQuery;
use dash_sdk::platform::LimitQuery;
use dash_sdk::query_types::ExtendedEpochInfos;
use dpp::block::extended_epoch_info::v0::ExtendedEpochInfoV0;
use dpp::block::extended_epoch_info::ExtendedEpochInfo;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::version::LATEST_VERSION;

use crate::broadcaster::{BroadcastError, SpvBroadcaster, SpvChannel};
use crate::error::{PlatformWalletError, SIGNER_KEY_UNAVAILABLE_PREFIX};
use crate::test_support::{
    fund_test_platform_wallet, test_platform_wallet_manager, test_platform_wallet_manager_on,
    test_pubkey, NoopTestPersister, WalletSigner, TEST_PLATFORM_WALLET_MNEMONIC,
};
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::asset_lock::AssetLockFunding;
use crate::wallet::identity::network::{classical_new_identity_keys, new_identity_keys};
use crate::wallet::PlatformWallet;
use crate::{seed_for_mnemonic, PaymentDelivery, CLASSICAL_NEW_IDENTITY_KEY_COUNT};

/// A signer that has no key for anything it is asked to sign: the SDK's
/// "key unavailable" refusal, which on its own is `NotSent`.
#[derive(Debug)]
struct KeylessSigner;

fn key_unavailable() -> ProtocolError {
    ProtocolError::Generic(format!(
        "{SIGNER_KEY_UNAVAILABLE_PREFIX}no key in this test"
    ))
}

#[async_trait::async_trait]
impl dpp::identity::signer::Signer<IdentityPublicKey> for KeylessSigner {
    async fn sign(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        Err(key_unavailable())
    }

    async fn sign_create_witness(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(key_unavailable())
    }

    fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
        true
    }
}

#[async_trait::async_trait]
impl dpp::identity::signer::Signer<PlatformAddress> for KeylessSigner {
    async fn sign(
        &self,
        _key: &PlatformAddress,
        _data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        Err(key_unavailable())
    }

    async fn sign_create_witness(
        &self,
        _key: &PlatformAddress,
        _data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(key_unavailable())
    }

    fn can_sign_with(&self, _key: &PlatformAddress) -> bool {
        true
    }
}

/// A funded test wallet and a signer over its seed.
async fn wallet() -> (
    std::sync::Arc<crate::PlatformWalletManager<crate::test_support::NoopTestPersister>>,
    std::sync::Arc<PlatformWallet>,
    WalletSigner,
) {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let signer = fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 50_000_000).await;
    (manager, wallet, signer)
}

/// [`wallet`] on an SDK that builds at the latest protocol version, as an SDK does once a
/// verified answer showed the network there.
async fn wallet_building_at_the_latest_version() -> (
    std::sync::Arc<crate::PlatformWalletManager<NoopTestPersister>>,
    std::sync::Arc<PlatformWallet>,
    WalletSigner,
) {
    let (manager, wallet_id) = test_platform_wallet_manager_on(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(dashcore::Network::Testnet)
            .with_initial_version(dpp::version::PlatformVersion::latest())
            .build()
            .unwrap(),
        std::sync::Arc::new(NoopTestPersister),
    )
    .await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let signer = fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 50_000_000).await;
    (manager, wallet, signer)
}

/// Track a chain-locked lock of `funding_type` at `identity_index`, built
/// from the wallet's own funding account so its credit-output path
/// re-derives on resume. Returns its outpoint.
async fn track_chain_locked_lock(
    wallet: &PlatformWallet,
    signer: &WalletSigner,
    funding_type: AssetLockFundingType,
    identity_index: u32,
) -> OutPoint {
    track_chain_locked_lock_at(wallet, signer, funding_type, identity_index)
        .await
        .0
}

/// [`track_chain_locked_lock`], also returning the lock's credit-output path.
async fn track_chain_locked_lock_at(
    wallet: &PlatformWallet,
    signer: &WalletSigner,
    funding_type: AssetLockFundingType,
    identity_index: u32,
) -> (OutPoint, key_wallet::bip32::DerivationPath) {
    track_lock_of(
        wallet,
        signer,
        funding_type,
        identity_index,
        1_000_000,
        AssetLockStatus::ChainLocked,
    )
    .await
}

/// Track a lock of `amount_duffs` of `funding_type` at `identity_index`, built from the wallet's
/// own funding account so its credit-output path re-derives on resume, at `status`: holding a
/// ChainLock proof, unless it is `Built` or `Broadcast`, which hold none and have no record
/// proving them final. Returns its outpoint and its credit-output path.
async fn track_lock_of(
    wallet: &PlatformWallet,
    signer: &WalletSigner,
    funding_type: AssetLockFundingType,
    identity_index: u32,
    amount_duffs: u64,
    status: AssetLockStatus,
) -> (OutPoint, key_wallet::bip32::DerivationPath) {
    let (transaction, path) = wallet
        .asset_locks()
        .build_asset_lock_transaction(amount_duffs, 0, funding_type, identity_index, signer)
        .await
        .unwrap();
    let out_point = OutPoint::new(transaction.txid(), 0);
    let proof = (!matches!(status, AssetLockStatus::Built | AssetLockStatus::Broadcast)).then_some(
        AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 42,
            out_point,
        }),
    );
    let mut wm = wallet.wallet_manager().write().await;
    wm.get_wallet_info_mut(&wallet.wallet_id())
        .unwrap()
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

/// The status of the tracked lock at `out_point`.
async fn tracked_status(wallet: &PlatformWallet, out_point: OutPoint) -> AssetLockStatus {
    wallet
        .wallet_manager()
        .read()
        .await
        .get_wallet_info(&wallet.wallet_id())
        .unwrap()
        .tracked_asset_locks
        .get(&out_point)
        .unwrap()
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

/// The class every funded flow must end with here: the resumed lock, held.
fn assert_holds(error: &PlatformWalletError, out_point: OutPoint) {
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::LockHeld(out_point),
        "{error:?}"
    );
    assert!(!error.is_retryable(), "{error:?}");
}

/// The class of a funded failure whose lock is not the way on: it may have
/// been sent, and it names no lock.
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
async fn should_hold_the_lock_when_a_resumed_registration_fails_at_platform() {
    let (_manager, wallet, signer) = wallet().await;
    let out_point = track_chain_locked_lock(
        &wallet,
        &signer,
        AssetLockFundingType::IdentityRegistration,
        0,
    )
    .await;

    let error = wallet
        .identity()
        .register_identity_with_funding(
            resume(out_point),
            0,
            BTreeMap::from([(0, master_key())]),
            &KeylessSigner,
            &signer,
            None,
            None,
        )
        .await
        .unwrap_err();

    assert_holds(&error, out_point);
}

#[tokio::test]
async fn should_check_the_keys_before_broadcasting_a_resumed_built_lock() {
    let (_manager, wallet, signer) = wallet().await;
    let out_point = track_chain_locked_lock(
        &wallet,
        &signer,
        AssetLockFundingType::IdentityRegistration,
        0,
    )
    .await;
    {
        let mut wm = wallet.wallet_manager().write().await;
        let lock = wm
            .get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .tracked_asset_locks
            .get_mut(&out_point)
            .unwrap();
        lock.status = AssetLockStatus::Built;
        lock.proof = None;
    }

    let error = wallet
        .identity()
        .register_identity_with_funding(
            resume(out_point),
            0,
            BTreeMap::from([(0, master_key())]),
            &KeylessSigner,
            &signer,
            None,
            None,
        )
        .await
        .expect_err("the mock SDK proves no protocol version");

    assert_holds(&error, out_point);
    assert_eq!(
        tracked_status(&wallet, out_point).await,
        AssetLockStatus::Built
    );
}

/// An identity signer that holds no key, as [`KeylessSigner`], and records the type of every
/// key it was asked to sign with.
#[derive(Debug, Default)]
struct RecordingKeylessSigner(std::sync::Mutex<Vec<KeyType>>);

impl RecordingKeylessSigner {
    fn asked(&self) -> Vec<KeyType> {
        self.0.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl dpp::identity::signer::Signer<IdentityPublicKey> for RecordingKeylessSigner {
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        self.0.lock().unwrap().push(key.key_type());
        Err(key_unavailable())
    }

    async fn sign_create_witness(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(key_unavailable())
    }

    fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
        true
    }
}

/// Answer the proved current-epoch queries the key check sends, and take the latest protocol
/// version as the network's, on the SDK `wallet` runs on (a clone of a mock SDK shares its
/// expectations).
async fn network_at_the_latest_protocol_version(wallet: &PlatformWallet) {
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
        .unwrap();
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
        .unwrap();
    sdk.mock_verified_protocol_version(LATEST_VERSION).unwrap();
}

#[tokio::test]
async fn should_take_the_post_quantum_keys_of_a_new_identity_to_the_identity_signer() {
    let (_manager, wallet, signer) = wallet_building_at_the_latest_version().await;
    network_at_the_latest_protocol_version(&wallet).await;
    let out_point = track_chain_locked_lock(
        &wallet,
        &signer,
        AssetLockFundingType::IdentityRegistration,
        0,
    )
    .await;
    let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC).unwrap();
    let network = wallet.network();

    let keys = new_identity_keys(&seed, network, 0, LATEST_VERSION)
        .unwrap()
        .keys;
    let identity_signer = RecordingKeylessSigner::default();
    let error = wallet
        .identity()
        .register_identity_with_funding(
            resume(out_point),
            0,
            keys.iter()
                .map(|key| (key.key.id(), key.key.clone()))
                .collect(),
            &identity_signer,
            &signer,
            None,
            None,
        )
        .await
        .expect_err("the identity signer holds no key");
    assert_holds(&error, out_point);
    let asked = identity_signer.asked();
    assert!(!asked.is_empty());
    assert!(asked.iter().all(|key_type| *key_type == KeyType::ML_DSA_65));

    let classical =
        classical_new_identity_keys(&seed, network, 0, CLASSICAL_NEW_IDENTITY_KEY_COUNT).unwrap();
    let identity_signer = RecordingKeylessSigner::default();
    let error = wallet
        .identity()
        .register_identity_with_funding(
            resume(out_point),
            0,
            classical
                .iter()
                .map(|key| (key.key.id(), key.key.clone()))
                .collect(),
            &identity_signer,
            &signer,
            None,
            None,
        )
        .await
        .expect_err("the network refuses a classical master key");
    assert_holds(&error, out_point);
    assert!(
        error.to_string().contains("protocol version"),
        "refused by the key check: {error}"
    );
    assert!(identity_signer.asked().is_empty());
}

#[tokio::test]
async fn should_refuse_a_new_lock_below_what_the_identitys_keys_need() {
    let (_manager, wallet, signer) = wallet_building_at_the_latest_version().await;
    network_at_the_latest_protocol_version(&wallet).await;
    let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC).unwrap();
    let keys = new_identity_keys(&seed, wallet.network(), 0, LATEST_VERSION).unwrap();
    let minimum_duffs = keys.funding_minimum_credits.div_ceil(1_000);
    assert!(minimum_duffs > 250_000, "{minimum_duffs}");
    let keys_map: BTreeMap<u32, IdentityPublicKey> = keys
        .keys
        .iter()
        .map(|key| (key.key.id(), key.key.clone()))
        .collect();

    let identity_signer = RecordingKeylessSigner::default();
    let error = wallet
        .identity()
        .register_identity_with_funding(
            AssetLockFunding::FromWalletBalance {
                amount_duffs: minimum_duffs - 1,
                account_index: 0,
                max_fee_duffs: None,
            },
            0,
            keys_map.clone(),
            &identity_signer,
            &signer,
            None,
            None,
        )
        .await
        .unwrap_err();
    std::assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::IdentityFundingBelowMinimum {
                funding_duffs,
                minimum_duffs: minimum,
            } if *funding_duffs == minimum_duffs - 1 && *minimum == minimum_duffs);
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(identity_signer.asked().is_empty());
    {
        let wm = wallet.wallet_manager().read().await;
        assert!(wm
            .get_wallet_info(&wallet.wallet_id())
            .expect("wallet registered")
            .tracked_asset_locks
            .is_empty());
    }

    // A resumed chain-locked lock below the minimum is not refused for its amount.
    let (out_point, _) = track_lock_of(
        &wallet,
        &signer,
        AssetLockFundingType::IdentityRegistration,
        0,
        minimum_duffs - 1,
        AssetLockStatus::ChainLocked,
    )
    .await;
    let identity_signer = RecordingKeylessSigner::default();
    let error = wallet
        .identity()
        .register_identity_with_funding(
            resume(out_point),
            0,
            keys_map,
            &identity_signer,
            &signer,
            None,
            None,
        )
        .await
        .expect_err("the identity signer holds no key");
    assert_holds(&error, out_point);
    assert!(!identity_signer.asked().is_empty());
}

#[tokio::test]
async fn should_refuse_a_new_lock_below_what_the_keys_need_at_the_settings_fee_increase() {
    use dash_sdk::platform::transition::put_settings::PutSettings;
    use dpp::state_transition::identity_create_transition::IdentityCreateTransition;

    let (_manager, wallet, signer) = wallet_building_at_the_latest_version().await;
    network_at_the_latest_protocol_version(&wallet).await;
    let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC).unwrap();
    let keys = new_identity_keys(&seed, wallet.network(), 0, LATEST_VERSION).unwrap();
    let default_minimum = keys.funding_minimum_credits.div_ceil(1_000);
    let public_keys: Vec<IdentityPublicKey> = keys.keys.iter().map(|key| key.key.clone()).collect();
    let raised_minimum = IdentityCreateTransition::estimated_funding_for_keys(
        &public_keys,
        2_000,
        dpp::version::PlatformVersion::latest(),
    )
    .unwrap()
    .div_ceil(1_000);
    assert!(raised_minimum > default_minimum);

    let identity_signer = RecordingKeylessSigner::default();
    let error = wallet
        .identity()
        .register_identity_with_funding(
            AssetLockFunding::FromWalletBalance {
                amount_duffs: default_minimum,
                account_index: 0,
                max_fee_duffs: None,
            },
            0,
            keys.keys
                .iter()
                .map(|key| (key.key.id(), key.key.clone()))
                .collect(),
            &identity_signer,
            &signer,
            None,
            Some(PutSettings {
                user_fee_increase: Some(2_000),
                ..Default::default()
            }),
        )
        .await
        .unwrap_err();
    std::assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::IdentityFundingBelowMinimum { funding_duffs, minimum_duffs }
                if *funding_duffs == default_minimum && *minimum_duffs == raised_minimum);
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(identity_signer.asked().is_empty());
    let wm = wallet.wallet_manager().read().await;
    assert!(wm
        .get_wallet_info(&wallet.wallet_id())
        .expect("wallet registered")
        .tracked_asset_locks
        .is_empty());
}

#[tokio::test]
async fn should_refuse_a_resumed_built_lock_below_what_the_keys_need_before_sending_it() {
    let (_manager, wallet, signer) = wallet_building_at_the_latest_version().await;
    network_at_the_latest_protocol_version(&wallet).await;
    let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC).unwrap();
    let keys = new_identity_keys(&seed, wallet.network(), 0, LATEST_VERSION).unwrap();
    let minimum_duffs = keys.funding_minimum_credits.div_ceil(1_000);
    let (out_point, _) = track_lock_of(
        &wallet,
        &signer,
        AssetLockFundingType::IdentityRegistration,
        0,
        minimum_duffs - 1,
        AssetLockStatus::Built,
    )
    .await;

    let identity_signer = RecordingKeylessSigner::default();
    let error = wallet
        .identity()
        .register_identity_with_funding(
            resume(out_point),
            0,
            keys.keys
                .iter()
                .map(|key| (key.key.id(), key.key.clone()))
                .collect(),
            &identity_signer,
            &signer,
            None,
            None,
        )
        .await
        .unwrap_err();
    std::assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::IdentityFundingBelowMinimum {
                funding_duffs,
                minimum_duffs: minimum,
            } if *funding_duffs == minimum_duffs - 1 && *minimum == minimum_duffs);
    assert_holds(&error, out_point);
    assert!(identity_signer.asked().is_empty());
    assert_eq!(
        tracked_status(&wallet, out_point).await,
        AssetLockStatus::Built
    );
}

/// An SPV channel that is always ready and counts every send it is asked for, each refused
/// before dispatch.
#[derive(Default)]
struct CountingSpvChannel {
    sends: AtomicUsize,
}

#[async_trait::async_trait]
impl SpvChannel for CountingSpvChannel {
    async fn broadcast_and_wait(
        &self,
        _transaction: &dashcore::Transaction,
        _timeout: Option<Duration>,
    ) -> Result<BroadcastResult, BroadcastError> {
        self.sends.fetch_add(1, Ordering::SeqCst);
        Err(BroadcastError::Rejected {
            reason: "counted, never sent".to_string(),
        })
    }

    async fn wait_until_ready(&self, _timeout: Duration) -> bool {
        true
    }
}

#[tokio::test]
async fn should_refuse_a_resumed_broadcast_lock_below_what_the_keys_need_before_relaying_it() {
    let (_manager, wallet, signer) = wallet_building_at_the_latest_version().await;
    network_at_the_latest_protocol_version(&wallet).await;
    let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC).unwrap();
    let keys = new_identity_keys(&seed, wallet.network(), 0, LATEST_VERSION).unwrap();
    let minimum_duffs = keys.funding_minimum_credits.div_ceil(1_000);
    let (out_point, _) = track_lock_of(
        &wallet,
        &signer,
        AssetLockFundingType::IdentityRegistration,
        0,
        minimum_duffs - 1,
        AssetLockStatus::Broadcast,
    )
    .await;
    // The same wallet, its asset locks relayed through a channel that counts every send.
    let channel = Arc::new(CountingSpvChannel::default());
    let mut identity = wallet.identity().clone();
    identity.asset_locks = Arc::new(AssetLockManager::new(
        Arc::clone(&identity.core.sdk),
        Arc::clone(&identity.core.wallet_manager),
        identity.core.wallet_id,
        Arc::new(Notify::new()),
        Arc::new(SpvBroadcaster::from_channel(channel.clone())),
        identity.persister.clone(),
    ));

    let identity_signer = RecordingKeylessSigner::default();
    let error = identity
        .register_identity_with_funding(
            resume(out_point),
            0,
            keys.keys
                .iter()
                .map(|key| (key.key.id(), key.key.clone()))
                .collect(),
            &identity_signer,
            &signer,
            None,
            None,
        )
        .await
        .unwrap_err();
    std::assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::IdentityFundingBelowMinimum {
                funding_duffs,
                minimum_duffs: minimum,
            } if *funding_duffs == minimum_duffs - 1 && *minimum == minimum_duffs);
    assert_holds(&error, out_point);
    assert!(identity_signer.asked().is_empty());
    assert_eq!(channel.sends.load(Ordering::SeqCst), 0);
    assert_eq!(
        tracked_status(&wallet, out_point).await,
        AssetLockStatus::Broadcast
    );
}

#[tokio::test]
async fn should_name_no_lock_when_a_resumed_top_up_may_have_reached_platform() {
    const INDEX: u32 = 3;
    let (_manager, wallet, signer) = wallet().await;
    let identity = Identity::V0(IdentityV0 {
        id: Identifier::from([4; 32]),
        public_keys: BTreeMap::from([(0, master_key())]),
        balance: 0,
        revision: 0,
    });
    {
        let mut wm = wallet.wallet_manager().write().await;
        wm.get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .identity_manager
            .add_identity_unstored(identity, INDEX, wallet.wallet_id())
            .unwrap();
    }
    let out_point =
        track_chain_locked_lock(&wallet, &signer, AssetLockFundingType::IdentityTopUp, INDEX).await;

    let error = wallet
        .identity()
        .top_up_identity_with_funding(&Identifier::from([4; 32]), resume(out_point), &signer, None)
        .await
        .unwrap_err();

    assert_names_no_lock(&error);
}

#[tokio::test]
async fn should_name_no_lock_when_a_resumed_address_funding_may_have_reached_platform() {
    let (_manager, wallet, signer) = wallet().await;
    let address = wallet
        .platform()
        .next_unused_receive_address(PlatformPaymentAccountKey {
            account: ChildIndex::ZERO,
            key_class: ChildIndex::ZERO,
        })
        .await
        .unwrap();
    let out_point = track_chain_locked_lock(
        &wallet,
        &signer,
        AssetLockFundingType::AssetLockAddressTopUp,
        0,
    )
    .await;

    let error = wallet
        .platform()
        .fund_from_asset_lock(
            resume(out_point),
            0,
            BTreeMap::from([(address, None)]),
            vec![],
            &KeylessSigner,
            &signer,
            None,
            None,
        )
        .await
        .unwrap_err();

    assert_names_no_lock(&error);
}

#[tokio::test]
async fn should_name_only_a_tracked_unconsumed_lock() {
    let (_manager, wallet, signer) = wallet().await;
    let out_point = track_chain_locked_lock(
        &wallet,
        &signer,
        AssetLockFundingType::IdentityRegistration,
        0,
    )
    .await;
    let refused = || PlatformWalletError::Sdk(dash_sdk::Error::Protocol(key_unavailable()));
    assert_eq!(refused().payment_delivery(), PaymentDelivery::NotSent);
    let locks = &wallet.asset_locks();

    let held = locks.funded_lock_error(refused(), Some(out_point)).await;
    assert_holds(&held, out_point);
    assert_eq!(held.to_string(), refused().to_string());
    std::assert_matches!(held.dispatched_source(), PlatformWalletError::Sdk(_));

    // A failure that may have reached Platform names no lock, resumable or
    // not: the lock may already be spent.
    let transport = PlatformWalletError::Sdk(dash_sdk::Error::Generic("transport".into()));
    assert_names_no_lock(&locks.funded_lock_error(transport, Some(out_point)).await);
    let unconfirmed = PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(
        Box::new(dash_sdk::Error::Generic("no proof".into())),
    ));
    assert_names_no_lock(&locks.funded_lock_error(unconfirmed, Some(out_point)).await);
    // A held-lock error naming this resumable lock keeps it.
    assert_holds(
        &locks
            .funded_lock_error(
                PlatformWalletError::FinalityTimeout(out_point),
                Some(out_point),
            )
            .await,
        out_point,
    );

    let consumed = locks
        .funded_lock_error(
            PlatformWalletError::AssetLockAlreadyConsumed(out_point),
            Some(out_point),
        )
        .await;
    std::assert_matches!(consumed, PlatformWalletError::AssetLockAlreadyConsumed(_));

    let untracked = OutPoint::new(dashcore::Txid::from_byte_array([1; 32]), 9);
    let not_named = locks.funded_lock_error(refused(), Some(untracked)).await;
    assert_eq!(not_named.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(
        locks
            .funded_lock_error(refused(), None)
            .await
            .payment_delivery(),
        PaymentDelivery::MaybeSent
    );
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
    assert_holds(&locks.resume_error(refused(), &out_point).await, out_point);

    for status in [
        AssetLockStatus::Consumed,
        AssetLockStatus::DrainCompleted,
        AssetLockStatus::RecoveredFromChain,
    ] {
        {
            let mut wm = wallet.wallet_manager().write().await;
            wm.get_wallet_info_mut(&wallet.wallet_id())
                .unwrap()
                .tracked_asset_locks
                .get_mut(&out_point)
                .unwrap()
                .status = status.clone();
        }
        let error = locks.funded_lock_error(refused(), Some(out_point)).await;
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::MaybeSent,
            "{status:?}"
        );
        // A held-lock error names no lock once the row is not resumable
        // (the proofless recovered row's finality timeout, for one), through
        // the funded seam and the resume's.
        let named = || PlatformWalletError::FinalityTimeout(out_point);
        assert_names_no_lock(&locks.funded_lock_error(named(), Some(out_point)).await);
        assert_names_no_lock(&locks.resume_error(named(), &out_point).await);
        let wrapped = PlatformWalletError::PaymentAlreadyDispatched {
            held_lock: Some(out_point),
            source: Box::new(refused()),
        };
        assert_names_no_lock(&locks.resume_error(wrapped, &out_point).await);
    }
}

/// A persister that refuses to store an invitation record and accepts
/// everything else.
struct InvitationRecordRefused;

impl crate::changeset::PlatformWalletPersistence for InvitationRecordRefused {
    fn store(
        &self,
        _wallet_id: crate::wallet::platform_wallet::WalletId,
        changeset: crate::changeset::PlatformWalletChangeSet,
    ) -> Result<(), crate::changeset::PersistenceError> {
        if changeset.invitations.is_some() {
            return Err(crate::changeset::PersistenceError::backend(
                "simulated invitation store failure",
            ));
        }
        Ok(())
    }

    fn flush(
        &self,
        _wallet_id: crate::wallet::platform_wallet::WalletId,
    ) -> Result<(), crate::changeset::PersistenceError> {
        Ok(())
    }

    fn load(
        &self,
    ) -> Result<crate::changeset::ClientStartState, crate::changeset::PersistenceError> {
        Ok(crate::changeset::ClientStartState::default())
    }
}

#[tokio::test]
async fn should_name_no_voucher_lock_when_its_invitation_row_is_not_saved() {
    use crate::wallet::identity::network::SeedCryptoProvider;

    let (manager, wallet_id) = crate::test_support::test_platform_wallet_manager_with(
        std::sync::Arc::new(InvitationRecordRefused),
    )
    .await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let signer = fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 50_000_000).await;
    let (out_point, path) = track_chain_locked_lock_at(
        &wallet,
        &signer,
        AssetLockFundingType::IdentityInvitation,
        0,
    )
    .await;

    let error = wallet
        .identity()
        .funded_invitation_uri(
            &path,
            out_point,
            1_000_000,
            1,
            1,
            None,
            0,
            &SeedCryptoProvider::from_seed([0; 64], dashcore::Network::Testnet),
        )
        .await
        .expect_err("the invitation record cannot be stored");

    std::assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::AssetLockTransaction(_)
    );
    assert_names_no_lock(&error);
}

#[tokio::test]
async fn should_name_no_lock_for_a_handed_back_failure() {
    let (_manager, wallet, signer) = wallet().await;
    let out_point = track_chain_locked_lock(
        &wallet,
        &signer,
        AssetLockFundingType::IdentityRegistration,
        0,
    )
    .await;
    assert_names_no_lock(&wallet.asset_locks().handoff_failure(out_point).await);

    for status in [
        AssetLockStatus::RecoveredFromChain,
        AssetLockStatus::Consumed,
    ] {
        {
            let mut wm = wallet.wallet_manager().write().await;
            wm.get_wallet_info_mut(&wallet.wallet_id())
                .unwrap()
                .tracked_asset_locks
                .get_mut(&out_point)
                .unwrap()
                .status = status.clone();
        }
        let error = wallet.asset_locks().handoff_failure(out_point).await;
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::MaybeSent,
            "{status:?}"
        );
        assert!(!error.is_retryable(), "{status:?}");
    }
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_offer_no_resume_when_a_resumed_shielded_funding_cannot_cover_its_fee() {
    use crate::wallet::shielded::{
        prover::CachedOrchardProver, FileBackedShieldedStore, NetworkShieldedCoordinator,
    };
    use dpp::balances::credits::CREDITS_PER_DUFF;

    let (_manager, wallet, signer) = wallet().await;
    let dir = std::env::temp_dir().join(format!("funded_lock_{}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("shielded.sqlite");
    let store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    let coordinator = std::sync::Arc::new(NetworkShieldedCoordinator::new(
        wallet.sdk_arc(),
        dashcore::Network::Testnet,
        path,
        store,
    ));
    let pool_fee =
        PlatformWallet::shield_from_asset_lock_pool_fee(2, wallet.core().sdk.version()).unwrap();
    let out_point = track_chain_locked_lock(
        &wallet,
        &signer,
        AssetLockFundingType::AssetLockShieldedAddressTopUp,
        0,
    )
    .await;
    // The value a chain-proven lock funds is its row's recorded amount:
    // record the pool fee, so the funding has nothing left to shield.
    {
        let mut wm = wallet.wallet_manager().write().await;
        let lock = wm
            .get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .tracked_asset_locks
            .get_mut(&out_point)
            .unwrap();
        lock.amount = pool_fee / CREDITS_PER_DUFF;
    }

    let error = wallet
        .shielded_fund_from_asset_lock(
            &coordinator,
            resume(out_point),
            vec![(crate::test_support::orchard_address_fixture(0x58), None)],
            &signer,
            &CachedOrchardProver,
            None,
            0,
            None,
            None,
            None,
        )
        .await
        .expect_err("the lock cannot pay the pool fee");
    let _ = std::fs::remove_dir_all(&dir);

    std::assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::ShieldedBuildError(_)
    );
    assert_names_no_lock(&error);
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_refuse_a_fresh_shielded_funding_below_the_pool_fee_as_not_sent() {
    use crate::wallet::shielded::{
        prover::CachedOrchardProver, FileBackedShieldedStore, NetworkShieldedCoordinator,
    };
    use dpp::balances::credits::CREDITS_PER_DUFF;

    let (_manager, wallet, signer) = wallet().await;
    let dir = std::env::temp_dir().join(format!("funded_lock_{}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("shielded.sqlite");
    let store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    let coordinator = std::sync::Arc::new(NetworkShieldedCoordinator::new(
        wallet.sdk_arc(),
        dashcore::Network::Testnet,
        path,
        store,
    ));
    let pool_fee =
        PlatformWallet::shield_from_asset_lock_pool_fee(2, wallet.core().sdk.version()).unwrap();

    let error = wallet
        .shielded_fund_from_asset_lock(
            &coordinator,
            AssetLockFunding::FromWalletBalance {
                amount_duffs: pool_fee / CREDITS_PER_DUFF,
                account_index: 0,
                max_fee_duffs: None,
            },
            vec![(crate::test_support::orchard_address_fixture(0x58), None)],
            &signer,
            &CachedOrchardProver,
            None,
            0,
            None,
            None,
            None,
        )
        .await
        .expect_err("the lock could not pay the pool fee");
    let _ = std::fs::remove_dir_all(&dir);

    // A refusal of the requested amount, with the minimum: not a measured
    // coin-selection shortfall (`AssetLockInsufficientFunds`).
    let requested = pool_fee / CREDITS_PER_DUFF;
    let minimum = requested + 1;
    std::assert_matches!(
            &error,
            PlatformWalletError::InvalidParameter(message)
                if message.contains(&format!("{requested} duffs"))
                    && message.contains(&format!("minimum {minimum} duffs")));
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    let wm = wallet.wallet_manager().read().await;
    assert!(wm
        .get_wallet_info(&wallet.wallet_id())
        .expect("wallet registered")
        .tracked_asset_locks
        .is_empty());
}
