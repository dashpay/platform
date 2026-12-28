//! Flow-level tests of the funded-lock seam
//! ([`AssetLockManager::with_funded_lock`]): once an asset-lock-funded
//! operation holds its Core lock, no failure is `NotSent`, and the lock is
//! named as held only for a refusal that proves nothing reached Platform,
//! while the lock is resumable.

mod beside_an_unfinished_lock;
mod invitation_reclaim;

use crate::test_support::prelude::*;
#[cfg(feature = "shielded")]
use dpp::balances::credits::CREDITS_PER_DUFF;
use std::sync::atomic::{AtomicUsize, Ordering};

use dash_spv::BroadcastResult;
use dashcore::crypto::ecdsa::{EcdsaPublicKey, EcdsaSignature};
use dashcore::OutPoint;
use dpp::{
    address_funds::AddressWitness,
    identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof,
    prelude::AssetLockProof, ProtocolError,
};
use key_wallet::{
    account::account_collection::PlatformPaymentAccountKey,
    bip32::{DerivationPath, ExtendedPubKey},
    signer::{ExtendedPubKeySigner, Signer as CoreSigner, SignerMethod},
    wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType,
};
use tokio::sync::Notify;
use zeroize::Zeroizing;

use dash_sdk::{
    platform::{types::epoch::EpochQuery, LimitQuery},
    query_types::ExtendedEpochInfos,
};
use dpp::{
    block::extended_epoch_info::{v0::ExtendedEpochInfoV0, ExtendedEpochInfo},
    version::LATEST_VERSION,
};

use crate::{
    broadcaster::{BroadcastError, SpvBroadcaster, SpvChannel},
    error::SIGNER_KEY_UNAVAILABLE_PREFIX,
    seed_for_mnemonic,
    test_support::{
        fund_test_platform_wallet, test_platform_wallet_manager, test_platform_wallet_manager_on,
        test_pubkey, NoopTestPersister, WalletSigner, TEST_FRENCH_MNEMONIC,
        TEST_PLATFORM_WALLET_MNEMONIC,
    },
    wallet::{
        asset_lock::{
            manager::AssetLockManager,
            tracked::{AssetLockStatus, TrackedAssetLock},
            AssetLockFunding,
        },
        identity::network::{classical_new_identity_keys, new_identity_keys, IdentityWallet},
    },
    IdentityKeySeedResolver, PaymentDelivery, WalletResult, CLASSICAL_NEW_IDENTITY_KEY_COUNT,
};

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

async fn wallet() -> (
    Arc<PlatformWalletManager<crate::test_support::NoopTestPersister>>,
    Arc<PlatformWallet>,
    WalletSigner,
) {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let signer = fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 50_000_000).await;
    (manager, wallet, signer)
}

async fn wallet_building_at_the_latest_version() -> (
    Arc<PlatformWalletManager<NoopTestPersister>>,
    Arc<PlatformWallet>,
    WalletSigner,
) {
    wallet_on(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_initial_version(PlatformVersion::latest())
            .build()
            .unwrap(),
    )
    .await
}

async fn wallet_on(
    sdk: dash_sdk::Sdk,
) -> (
    Arc<PlatformWalletManager<NoopTestPersister>>,
    Arc<PlatformWallet>,
    WalletSigner,
) {
    let (manager, wallet_id) =
        test_platform_wallet_manager_on(sdk, Arc::new(NoopTestPersister)).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let signer = fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 50_000_000).await;
    (manager, wallet, signer)
}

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
    wm.info_mut(&wallet.wallet_id()).tracked_asset_locks.insert(
        out_point,
        TrackedAssetLock {
            identity_recipient: None,
            platform_address_recipients: None,
            operation_id: None,
            shielded_recipient: None,
            minimum_recipient_credits: None,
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
        .info(&wallet.wallet_id())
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

/// The seed of the wallet [`wallet`] and [`wallet_building_at_the_latest_version`] make, as a
/// registration reads it.
fn resolve_test_wallet_seed() -> WalletResult<Zeroizing<[u8; 64]>> {
    seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "")
}

/// The test wallet's seed resolver, which a resumed registration needs to check its keys.
fn test_wallet_seed() -> Option<IdentityKeySeedResolver<'static>> {
    Some(&resolve_test_wallet_seed)
}

/// The test wallet's classical keys at identity slot `identity_index`, as a registration takes
/// them.
fn classical_keys_at(
    wallet: &PlatformWallet,
    identity_index: u32,
) -> BTreeMap<u32, IdentityPublicKey> {
    let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").unwrap();
    classical_new_identity_keys(
        &seed,
        wallet.network(),
        identity_index,
        CLASSICAL_NEW_IDENTITY_KEY_COUNT,
    )
    .unwrap()
    .into_iter()
    .map(|key| (key.key.id(), key.key))
    .collect()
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
        PaymentDelivery::LockHeld(out_point)
    );
    assert!(!error.is_retryable(), "{error:?}");
}

fn assert_names_no_lock(error: &PlatformWalletError) {
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(error.held_asset_lock(), None);
    assert!(!error.is_retryable(), "{error:?}");
}

/// A registration at a slot the wallet's provisioning holds ends the hold when it is refused
/// with nothing sent, so the slot is provisioned again, and keeps it when it holds the funded
/// lock.
#[tokio::test]
async fn should_end_a_provisioned_slots_hold_only_when_the_registration_sent_nothing() {
    let (_manager, wallet, signer) = wallet().await;
    let identity = wallet.identity();

    assert_eq!(
        identity.reserve_next_identity_slot().await.unwrap().keep(),
        0
    );
    let error = identity
        .register_identity_with_funding(
            resume(OutPoint::null()),
            0,
            classical_keys_at(&wallet, 0),
            &KeylessSigner,
            &signer,
            test_wallet_seed(),
            None,
        )
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::AssetLockNotTracked(_));
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(identity.held_identity_slots().is_empty());

    assert_eq!(
        identity.reserve_next_identity_slot().await.unwrap().keep(),
        0
    );
    let out_point = track_chain_locked_lock(
        &wallet,
        &signer,
        AssetLockFundingType::IdentityRegistration,
        0,
    )
    .await;
    let error = identity
        .register_identity_with_funding(
            resume(out_point),
            0,
            classical_keys_at(&wallet, 0),
            &KeylessSigner,
            &signer,
            test_wallet_seed(),
            None,
        )
        .await
        .unwrap_err();
    assert_holds(&error, out_point);
    assert_eq!(identity.held_identity_slots(), vec![0]);
    assert_eq!(
        identity.reserve_next_identity_slot().await.unwrap().keep(),
        1
    );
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
            classical_keys_at(&wallet, 0),
            &KeylessSigner,
            &signer,
            test_wallet_seed(),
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
            .info_mut(&wallet.wallet_id())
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
            classical_keys_at(&wallet, 0),
            &KeylessSigner,
            &signer,
            test_wallet_seed(),
            None,
        )
        .await
        .unwrap_err();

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
    let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").unwrap();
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
            test_wallet_seed(),
            None,
        )
        .await
        .unwrap_err();
    assert_holds(&error, out_point);
    let asked = identity_signer.asked();
    assert!(!asked.is_empty());
    assert_eq!(
        asked[0],
        KeyType::ML_DSA_65_ECDSA_P384,
        "the MASTER key first"
    );
    assert!(
        asked.iter().all(
            |key_type| keys.iter().any(|key| key.key.key_type() == *key_type)
                && *key_type != KeyType::ECDSA_SECP256K1
        ),
        "only the new identity's post-quantum keys: {asked:?}"
    );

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
            test_wallet_seed(),
            None,
        )
        .await
        .unwrap_err();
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
    let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").unwrap();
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
    assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::IdentityFundingBelowMinimum {
                funding_duffs,
                minimum_duffs: minimum,
            } if *funding_duffs == minimum_duffs - 1 && *minimum == minimum_duffs);
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(identity_signer.asked().is_empty());
    {
        let wm = wallet.wallet_manager().read().await;
        assert!(wm.info(&wallet.wallet_id()).tracked_asset_locks.is_empty());
    }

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
            test_wallet_seed(),
            None,
        )
        .await
        .unwrap_err();
    assert_holds(&error, out_point);
    assert!(!identity_signer.asked().is_empty());
}

#[tokio::test]
async fn should_refuse_a_new_lock_below_what_the_keys_need_at_the_settings_fee_increase() {
    use dash_sdk::platform::transition::put_settings::PutSettings;
    use dpp::state_transition::identity_create_transition::IdentityCreateTransition;

    let (_manager, wallet, signer) = wallet_building_at_the_latest_version().await;
    network_at_the_latest_protocol_version(&wallet).await;
    let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").unwrap();
    let keys = new_identity_keys(&seed, wallet.network(), 0, LATEST_VERSION).unwrap();
    let default_minimum = keys.funding_minimum_credits.div_ceil(1_000);
    let public_keys: Vec<IdentityPublicKey> = keys.keys.iter().map(|key| key.key.clone()).collect();
    let raised_minimum = IdentityCreateTransition::estimated_funding_for_keys(
        &public_keys,
        2_000,
        PlatformVersion::latest(),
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
    assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::IdentityFundingBelowMinimum { funding_duffs, minimum_duffs }
                if *funding_duffs == default_minimum && *minimum_duffs == raised_minimum);
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(identity_signer.asked().is_empty());
    let wm = wallet.wallet_manager().read().await;
    assert!(wm.info(&wallet.wallet_id()).tracked_asset_locks.is_empty());
}

#[tokio::test]
async fn should_refuse_a_resumed_built_lock_below_what_the_keys_need_before_sending_it() {
    let (_manager, wallet, signer) = wallet_building_at_the_latest_version().await;
    network_at_the_latest_protocol_version(&wallet).await;
    let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").unwrap();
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
            test_wallet_seed(),
            None,
        )
        .await
        .unwrap_err();
    assert_matches!(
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
/// before dispatch unless it `accepts` them.
#[derive(Default)]
struct CountingSpvChannel {
    sends: AtomicUsize,
    accepts: bool,
}

#[async_trait::async_trait]
impl SpvChannel for CountingSpvChannel {
    async fn broadcast_and_wait(
        &self,
        _transaction: &dashcore::Transaction,
        _timeout: Option<Duration>,
    ) -> Result<BroadcastResult, BroadcastError> {
        self.sends.fetch_add(1, Ordering::SeqCst);
        if self.accepts {
            return Ok(BroadcastResult::Accepted { relayed_by: 1 });
        }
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
    let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").unwrap();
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
    let channel = Arc::new(CountingSpvChannel::default());
    let mut identity = wallet.identity().clone();
    identity.asset_locks = Arc::new(AssetLockManager::new(
        Arc::clone(&identity.core.sdk),
        Arc::clone(&identity.core.wallet_manager),
        identity.core.wallet_id,
        Arc::new(Notify::new()),
        Arc::new(SpvBroadcaster::from_channel(channel.clone())),
        identity.persister.clone(),
        Arc::clone(identity.asset_locks.core.generation()),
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
            test_wallet_seed(),
            None,
        )
        .await
        .unwrap_err();
    assert_matches!(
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

/// The identity wallet of `wallet` with an asset-lock manager whose every relay goes to
/// `channel`, which counts it and sends nothing.
fn identity_relaying_to(
    wallet: &PlatformWallet,
    channel: &Arc<CountingSpvChannel>,
) -> IdentityWallet<SpvBroadcaster> {
    let mut identity = wallet.identity().clone();
    identity.asset_locks = Arc::new(AssetLockManager::new(
        Arc::clone(&identity.core.sdk),
        Arc::clone(&identity.core.wallet_manager),
        identity.core.wallet_id,
        Arc::new(Notify::new()),
        Arc::new(SpvBroadcaster::from_channel(channel.clone())),
        identity.persister.clone(),
        Arc::clone(identity.asset_locks.core.generation()),
    ));
    identity
}

#[tokio::test]
async fn should_refuse_a_resume_at_another_slot_than_the_locks_before_relaying_it() {
    let (_manager, wallet, signer) = wallet().await;
    let (out_point, _) = track_lock_of(
        &wallet,
        &signer,
        AssetLockFundingType::IdentityRegistration,
        0,
        1_000_000,
        AssetLockStatus::Broadcast,
    )
    .await;
    let channel = Arc::new(CountingSpvChannel::default());
    let identity = identity_relaying_to(&wallet, &channel);

    // Keys derived at the slot asked for, which is not the lock's.
    let identity_signer = RecordingKeylessSigner::default();
    let error = identity
        .register_identity_with_funding(
            resume(out_point),
            1,
            classical_keys_at(&wallet, 1),
            &identity_signer,
            &signer,
            test_wallet_seed(),
            None,
        )
        .await
        .unwrap_err();

    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::AssetLockRegistrationSlotMismatch {
            out_point: refused,
            recorded_identity_index: 0,
            requested_identity_index: 1,
        } if *refused == out_point
    );
    // Refused as the role check refuses a lock: nothing of this call was sent.
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(!error.is_retryable());
    assert!(identity_signer.asked().is_empty());
    assert_eq!(channel.sends.load(Ordering::SeqCst), 0);
    assert_eq!(
        tracked_status(&wallet, out_point).await,
        AssetLockStatus::Broadcast
    );
}

#[tokio::test]
async fn should_refuse_resume_keys_not_derived_at_the_locks_slot_before_relaying_it() {
    let (_manager, wallet, signer) = wallet().await;
    let (out_point, _) = track_lock_of(
        &wallet,
        &signer,
        AssetLockFundingType::IdentityRegistration,
        0,
        1_000_000,
        AssetLockStatus::Broadcast,
    )
    .await;
    let channel = Arc::new(CountingSpvChannel::default());
    let identity = identity_relaying_to(&wallet, &channel);
    let at_the_locks_slot = classical_keys_at(&wallet, 0);
    let mut one_foreign_key = at_the_locks_slot.clone();
    one_foreign_key.insert(0, master_key());

    for (keys, expected) in [
        // Every key derived at another slot, the slot the lock's records asked for.
        (
            classical_keys_at(&wallet, 1),
            at_the_locks_slot.keys().copied().collect::<Vec<_>>(),
        ),
        // One key the wallet does not derive at all.
        (one_foreign_key, vec![0]),
    ] {
        let identity_signer = RecordingKeylessSigner::default();
        let error = identity
            .register_identity_with_funding(
                resume(out_point),
                0,
                keys,
                &identity_signer,
                &signer,
                test_wallet_seed(),
                None,
            )
            .await
            .unwrap_err();

        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::IdentityKeysNotDerivedAtSlot {
                out_point: refused,
                identity_index: 0,
                key_ids,
            } if *refused == out_point && *key_ids == expected
        );
        assert_holds(&error, out_point);
        assert!(identity_signer.asked().is_empty());
    }
    assert_eq!(channel.sends.load(Ordering::SeqCst), 0);
    assert_eq!(
        tracked_status(&wallet, out_point).await,
        AssetLockStatus::Broadcast
    );
}

/// Another wallet's seed, as a host's resolver could give it by mistake.
fn resolve_another_wallets_seed() -> WalletResult<Zeroizing<[u8; 64]>> {
    seed_for_mnemonic(TEST_FRENCH_MNEMONIC, "")
}

#[tokio::test]
async fn should_refuse_a_resume_without_this_wallets_seed_before_relaying_it() {
    let (_manager, wallet, signer) = wallet().await;
    let (out_point, _) = track_lock_of(
        &wallet,
        &signer,
        AssetLockFundingType::IdentityRegistration,
        0,
        1_000_000,
        AssetLockStatus::Broadcast,
    )
    .await;
    let channel = Arc::new(CountingSpvChannel::default());
    let identity = identity_relaying_to(&wallet, &channel);
    let another_wallets_seed: IdentityKeySeedResolver<'_> = &resolve_another_wallets_seed;

    for key_seed in [None, Some(another_wallets_seed)] {
        let identity_signer = RecordingKeylessSigner::default();
        let error = identity
            .register_identity_with_funding(
                resume(out_point),
                0,
                classical_keys_at(&wallet, 0),
                &identity_signer,
                &signer,
                key_seed,
                None,
            )
            .await
            .unwrap_err();

        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::InvalidParameter(_) | PlatformWalletError::SeedMismatch { .. }
        );
        assert_holds(&error, out_point);
        assert!(identity_signer.asked().is_empty());
    }
    assert_eq!(channel.sends.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn should_let_a_reclaimed_invitation_lock_register_at_any_slot_with_its_keys() {
    let (_manager, wallet, signer) = wallet().await;
    let out_point = track_chain_locked_lock(
        &wallet,
        &signer,
        AssetLockFundingType::IdentityInvitation,
        0,
    )
    .await;

    let error = wallet
        .identity()
        .register_identity_with_funding(
            AssetLockFunding::FromExistingAssetLock {
                out_point,
                consume_invitation_voucher: true,
            },
            5,
            classical_keys_at(&wallet, 5),
            &KeylessSigner,
            &signer,
            test_wallet_seed(),
            None,
        )
        .await
        .unwrap_err();

    // Past the slot and key checks: refused later, by the read of the network's protocol
    // version this mock SDK has no answer for, with the lock held.
    assert!(
        !matches!(
            error.dispatched_source(),
            PlatformWalletError::AssetLockRegistrationSlotMismatch { .. }
                | PlatformWalletError::IdentityKeysNotDerivedAtSlot { .. }
                | PlatformWalletError::InvalidParameter(_)
                | PlatformWalletError::SeedMismatch { .. }
        ),
        "{error:?}"
    );
    assert_holds(&error, out_point);
}

const KEY_STORE_LOCKED: &str = "User not authenticated";

/// Host signers whose key store locked again while the lock was confirming: what they are asked to
/// sign with is refused, without saying that the key is missing.
struct LockedKeyStore<'a> {
    core: &'a WalletSigner,
    identity_keys_unlocked: bool,
}

#[async_trait::async_trait]
impl dpp::identity::signer::Signer<IdentityPublicKey> for LockedKeyStore<'_> {
    async fn sign(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        if self.identity_keys_unlocked {
            Ok(BinaryData::new(vec![7; 65]))
        } else {
            Err(ProtocolError::Generic(KEY_STORE_LOCKED.into()))
        }
    }

    async fn sign_create_witness(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(ProtocolError::Generic(KEY_STORE_LOCKED.into()))
    }

    fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
        true
    }
}

impl std::fmt::Debug for LockedKeyStore<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LockedKeyStore")
    }
}

#[async_trait::async_trait]
impl CoreSigner for LockedKeyStore<'_> {
    type Error = String;

    fn supported_methods(&self) -> &[SignerMethod] {
        self.core.supported_methods()
    }

    async fn sign_ecdsa(
        &self,
        _path: &DerivationPath,
        _digest: [u8; 32],
    ) -> Result<(EcdsaSignature, EcdsaPublicKey), Self::Error> {
        Err(KEY_STORE_LOCKED.into())
    }

    async fn public_key(&self, path: &DerivationPath) -> Result<EcdsaPublicKey, Self::Error> {
        self.core.public_key(path).await
    }
}

#[async_trait::async_trait]
impl ExtendedPubKeySigner for LockedKeyStore<'_> {
    async fn extended_public_key(
        &self,
        path: &DerivationPath,
    ) -> Result<ExtendedPubKey, Self::Error> {
        self.core.extended_public_key(path).await
    }
}

/// A slow lock outlasts the time a PIN entry unlocks the key store for: nothing was sent, so the
/// registration goes on with the lock, whichever of its signatures was refused.
#[tokio::test]
async fn should_hold_the_lock_when_the_key_store_refuses_to_sign_a_registration() {
    let (_manager, wallet, signer) = wallet_building_at_the_latest_version().await;
    network_at_the_latest_protocol_version(&wallet).await;
    let out_point = track_chain_locked_lock(
        &wallet,
        &signer,
        AssetLockFundingType::IdentityRegistration,
        0,
    )
    .await;
    let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").unwrap();
    let keys: BTreeMap<u32, IdentityPublicKey> =
        new_identity_keys(&seed, wallet.network(), 0, LATEST_VERSION)
            .unwrap()
            .keys
            .into_iter()
            .map(|key| (key.key.id(), key.key))
            .collect();

    for identity_keys_unlocked in [false, true] {
        let key_store = LockedKeyStore {
            core: &signer,
            identity_keys_unlocked,
        };
        let error = wallet
            .identity()
            .register_identity_with_funding(
                resume(out_point),
                0,
                keys.clone(),
                &key_store,
                &key_store,
                test_wallet_seed(),
                None,
            )
            .await
            .unwrap_err();

        assert!(error.to_string().contains(KEY_STORE_LOCKED), "{error}");
        assert_holds(&error, out_point);
    }
}

#[tokio::test]
async fn should_hold_the_lock_when_the_key_store_refuses_to_sign_a_top_up() {
    const INDEX: u32 = 3;
    let (_manager, wallet, signer) = wallet().await;
    let identity = fixtures::identity(
        Identifier::from([4; 32]),
        BTreeMap::from([(0, master_key())]),
    );
    {
        let mut wm = wallet.wallet_manager().write().await;
        wm.info_mut(&wallet.wallet_id())
            .identity_manager
            .add_identity_unstored(identity, INDEX, wallet.wallet_id())
            .unwrap();
    }
    let out_point =
        track_chain_locked_lock(&wallet, &signer, AssetLockFundingType::IdentityTopUp, INDEX).await;

    let error = wallet
        .identity()
        .top_up_identity_with_funding(
            &Identifier::from([4; 32]),
            resume(out_point),
            &LockedKeyStore {
                core: &signer,
                identity_keys_unlocked: false,
            },
            None,
        )
        .await
        .unwrap_err();

    assert!(error.to_string().contains(KEY_STORE_LOCKED), "{error}");
    assert_holds(&error, out_point);
}

#[tokio::test]
async fn should_hold_the_lock_when_the_key_store_refuses_to_sign_an_address_funding() {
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
            &LockedKeyStore {
                core: &signer,
                identity_keys_unlocked: false,
            },
            None,
            None,
        )
        .await
        .unwrap_err();

    assert!(error.to_string().contains(KEY_STORE_LOCKED), "{error}");
    assert_holds(&error, out_point);
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_hold_the_lock_when_the_key_store_refuses_to_sign_a_shielded_funding() {
    use crate::wallet::shielded::{prover::CachedOrchardProver, NetworkShieldedCoordinator};

    let (_manager, wallet, signer) = wallet().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shielded.sqlite");
    let store = fixtures::open_store(&path);
    let coordinator = Arc::new(NetworkShieldedCoordinator::new(
        wallet.sdk_arc(),
        Network::Testnet,
        path,
        store,
    ));
    let (out_point, _) = track_lock_of(
        &wallet,
        &signer,
        AssetLockFundingType::AssetLockShieldedAddressTopUp,
        0,
        10_000_000,
        AssetLockStatus::ChainLocked,
    )
    .await;

    let error = Box::pin(wallet.shielded_fund_from_asset_lock(
        &coordinator,
        resume(out_point),
        vec![(crate::test_support::orchard_address_fixture(0x58), None)],
        &LockedKeyStore {
            core: &signer,
            identity_keys_unlocked: false,
        },
        &CachedOrchardProver,
        None,
        0,
        None,
        None,
        None,
    ))
    .await
    .unwrap_err();

    assert!(error.to_string().contains(KEY_STORE_LOCKED), "{error}");
    assert_holds(&error, out_point);
}

/// The network moves to the latest protocol version while the lock's key signs for the first time,
/// and the key store is locked from then on.
#[cfg(feature = "shielded")]
struct VersionMovesWhileSigning<'a> {
    core: &'a WalletSigner,
    sdk: dash_sdk::Sdk,
    signatures: AtomicUsize,
}

#[cfg(feature = "shielded")]
#[async_trait::async_trait]
impl CoreSigner for VersionMovesWhileSigning<'_> {
    type Error = String;

    fn supported_methods(&self) -> &[SignerMethod] {
        self.core.supported_methods()
    }

    async fn sign_ecdsa(
        &self,
        path: &DerivationPath,
        digest: [u8; 32],
    ) -> Result<(EcdsaSignature, EcdsaPublicKey), Self::Error> {
        if self.signatures.fetch_add(1, Ordering::Relaxed) > 0 {
            return Err(KEY_STORE_LOCKED.into());
        }
        self.sdk.refresh_protocol_version().await.unwrap();
        self.core.sign_ecdsa(path, digest).await
    }

    async fn public_key(&self, path: &DerivationPath) -> Result<EcdsaPublicKey, Self::Error> {
        self.core.public_key(path).await
    }
}

#[cfg(feature = "shielded")]
#[async_trait::async_trait]
impl ExtendedPubKeySigner for VersionMovesWhileSigning<'_> {
    async fn extended_public_key(
        &self,
        path: &DerivationPath,
    ) -> Result<ExtendedPubKey, Self::Error> {
        self.core.extended_public_key(path).await
    }
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_hold_the_lock_when_a_signed_shielded_funding_was_thrown_away_unsent() {
    use crate::wallet::shielded::{prover::CachedOrchardProver, NetworkShieldedCoordinator};

    let (_manager, wallet, signer) =
        wallet_on(fixtures::sdk_behind_its_network(LATEST_VERSION - 1, LATEST_VERSION).await).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shielded.sqlite");
    let store = fixtures::open_store(&path);
    let coordinator = Arc::new(NetworkShieldedCoordinator::new(
        wallet.sdk_arc(),
        wallet.network(),
        path,
        store,
    ));
    let (out_point, _) = track_lock_of(
        &wallet,
        &signer,
        AssetLockFundingType::AssetLockShieldedAddressTopUp,
        0,
        10_000_000,
        AssetLockStatus::ChainLocked,
    )
    .await;
    let signer = VersionMovesWhileSigning {
        core: &signer,
        sdk: wallet.sdk().clone(),
        signatures: AtomicUsize::new(0),
    };

    let error = Box::pin(wallet.shielded_fund_from_asset_lock(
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
    ))
    .await
    .unwrap_err();

    assert_eq!(signer.signatures.load(Ordering::Relaxed), 2, "{error}");
    assert!(error.to_string().contains(KEY_STORE_LOCKED), "{error}");
    assert_holds(&error, out_point);
}

#[tokio::test]
async fn should_name_no_lock_when_a_resumed_top_up_may_have_reached_platform() {
    const INDEX: u32 = 3;
    let (_manager, wallet, signer) = wallet().await;
    let identity = fixtures::identity(
        Identifier::from([4; 32]),
        BTreeMap::from([(0, master_key())]),
    );
    {
        let mut wm = wallet.wallet_manager().write().await;
        wm.info_mut(&wallet.wallet_id())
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
    assert_matches!(held.dispatched_source(), PlatformWalletError::Sdk(_));

    let transport = PlatformWalletError::Sdk(dash_sdk::Error::Generic("transport".into()));
    assert_names_no_lock(&locks.funded_lock_error(transport, Some(out_point)).await);
    let unconfirmed = PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(
        Box::new(dash_sdk::Error::Generic("no proof".into())),
    ));
    assert_names_no_lock(&locks.funded_lock_error(unconfirmed, Some(out_point)).await);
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
    assert_matches!(consumed, PlatformWalletError::AssetLockAlreadyConsumed(_));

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
            wm.info_mut(&wallet.wallet_id())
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

impl PlatformWalletPersistence for InvitationRecordRefused {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if changeset.invitations.is_some() {
            return Err(PersistenceError::backend(
                "simulated invitation store failure",
            ));
        }
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

#[tokio::test]
async fn should_name_no_voucher_lock_when_its_invitation_row_is_not_saved() {
    use crate::wallet::identity::network::SeedCryptoProvider;

    let (manager, wallet_id) =
        crate::test_support::test_platform_wallet_manager_with(Arc::new(InvitationRecordRefused))
            .await;
    let wallet = manager.registered_wallet(&wallet_id).await;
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
            &SeedCryptoProvider::from_seed([0; 64], Network::Testnet),
        )
        .await
        .unwrap_err();

    assert_matches!(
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
            wm.info_mut(&wallet.wallet_id())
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
    use crate::wallet::shielded::{prover::CachedOrchardProver, NetworkShieldedCoordinator};

    let (_manager, wallet, signer) = wallet().await;
    let dir = std::env::temp_dir().join(format!("funded_lock_{}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("shielded.sqlite");
    let store = fixtures::open_store(&path);
    let coordinator = Arc::new(NetworkShieldedCoordinator::new(
        wallet.sdk_arc(),
        Network::Testnet,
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
    {
        let mut wm = wallet.wallet_manager().write().await;
        let lock = wm
            .info_mut(&wallet.wallet_id())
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
        .unwrap_err();
    let _ = std::fs::remove_dir_all(&dir);

    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::ShieldedBuildError(_)
    );
    assert_names_no_lock(&error);
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_refuse_a_fresh_shielded_funding_below_the_pool_fee_as_not_sent() {
    use crate::wallet::shielded::{prover::CachedOrchardProver, NetworkShieldedCoordinator};

    let (_manager, wallet, signer) = wallet().await;
    wallet
        .sdk()
        .mock_verified_protocol_version(wallet.sdk().protocol_version_number())
        .unwrap();
    let dir = std::env::temp_dir().join(format!("funded_lock_{}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("shielded.sqlite");
    let store = fixtures::open_store(&path);
    let coordinator = Arc::new(NetworkShieldedCoordinator::new(
        wallet.sdk_arc(),
        Network::Testnet,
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
        .unwrap_err();
    let _ = std::fs::remove_dir_all(&dir);

    let requested = pool_fee / CREDITS_PER_DUFF;
    let minimum = requested + 1;
    assert_matches!(
            &error,
            PlatformWalletError::InvalidParameter(message)
                if message.contains(&format!("{requested} duffs"))
                    && message.contains(&format!("minimum {minimum} duffs")));
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    let wm = wallet.wallet_manager().read().await;
    assert!(wm.info(&wallet.wallet_id()).tracked_asset_locks.is_empty());
}
