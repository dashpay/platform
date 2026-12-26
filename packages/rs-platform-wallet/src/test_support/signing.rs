//! Signers, wallets holding signing keys and the checks that tests of signing share.

use std::assert_matches;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dashcore::signer;
use dpp::address_funds::AddressWitness;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use secp256k1::{PublicKey, SecretKey};

use super::fixtures::{self, FixtureWallets};
use super::scenario::WalletScenario;
use crate::changeset::{
    ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::network::IdentityWallet;
use crate::wallet::persister::NoPlatformPersistence;
use crate::wallet::platform_wallet::{PlatformWallet, WalletId};
use crate::{PlatformWalletError, WALLET_SIGNING_KEY_TYPES};

/// Test signer that can sign with the keys `F` accepts; selection must never sign.
pub(crate) struct KeyFilter<F: Fn(&IdentityPublicKey) -> bool>(pub F);

impl<F: Fn(&IdentityPublicKey) -> bool> std::fmt::Debug for KeyFilter<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeyFilter")
    }
}

#[async_trait]
impl<F: Fn(&IdentityPublicKey) -> bool + Send + Sync> Signer<IdentityPublicKey> for KeyFilter<F> {
    async fn sign(&self, _: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        panic!("key selection must not sign")
    }
    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        panic!("key selection must not create a witness")
    }
    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        (self.0)(key)
    }
}

/// A host signer whose stored private key for each of the `mismatched` keys is not that key's. Like
/// the hosts, it reports every key available, since that check does not read the private key; asked
/// to sign with a mismatched key it answers with the signer's key-unavailable error, and it signs
/// with any other key. It records each key it was asked to sign with, in order.
#[derive(Debug)]
pub(crate) struct MismatchedStoredKeys {
    mismatched: Vec<KeyID>,
    asked: Mutex<Vec<KeyID>>,
}

impl MismatchedStoredKeys {
    pub(crate) fn new(mismatched: &[KeyID]) -> Self {
        Self {
            mismatched: mismatched.to_vec(),
            asked: Mutex::default(),
        }
    }

    /// A host that holds every key: it signs with any of them.
    pub(crate) fn holding_every_key() -> Self {
        Self::new(&[])
    }

    pub(crate) fn asked(&self) -> Vec<KeyID> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait]
impl Signer<IdentityPublicKey> for MismatchedStoredKeys {
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        self.asked.lock().unwrap().push(key.id());
        if self.mismatched.contains(&key.id()) {
            Err(ProtocolError::Generic(format!(
                "{SIGNER_KEY_UNAVAILABLE_PREFIX}the stored private key is not key {}'s",
                key.id()
            )))
        } else if key.purpose() == Purpose::TRANSFER {
            // Split-form transfers verify the selected key's signature before broadcasting.
            Ok(signer::sign(data, &transfer_secret(key.id()))?
                .to_vec()
                .into())
        } else {
            Ok(BinaryData::new(vec![7; 65]))
        }
    }
    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        panic!("an identity operation creates no witness")
    }
    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

/// A host whose user cancels the signature prompt: every key is available, and asked to sign it
/// answers with an error that does not say a key is unavailable. It counts how often it was
/// asked.
#[derive(Debug, Default)]
pub(crate) struct CancelledPrompt {
    asked: std::sync::atomic::AtomicUsize,
}

impl CancelledPrompt {
    pub(crate) fn times_asked(&self) -> usize {
        self.asked.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[async_trait]
impl Signer<IdentityPublicKey> for CancelledPrompt {
    async fn sign(&self, _: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(ProtocolError::Generic("User not authenticated".to_string()))
    }
    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        panic!("an identity operation creates no witness")
    }
    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

/// A host signer like [`MismatchedStoredKeys`] refusing key 1, during whose refusal the
/// wallet's copy of the default identity changes: the key `disables` is disabled, as an
/// identity update landing meanwhile leaves it.
#[derive(Debug)]
pub(crate) struct DisablesAKeyWhileRefusingKey1 {
    pub(crate) wallet: Arc<PlatformWallet>,
    pub(crate) disables: KeyID,
    pub(crate) asked: Mutex<Vec<KeyID>>,
}

#[async_trait]
impl Signer<IdentityPublicKey> for DisablesAKeyWhileRefusingKey1 {
    async fn sign(&self, key: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.asked.lock().unwrap().push(key.id());
        if key.id() != 1 {
            return Ok(BinaryData::new(vec![7; 65]));
        }
        let identity_wallet = self.wallet.identity();
        let mut wm = identity_wallet.core.wallet_manager.write().await;
        wm.info_mut(&identity_wallet.core.wallet_id)
            .identity_manager
            .managed_identity_mut(&Identifier::default())
            .unwrap()
            .identity
            .public_keys_mut()
            .get_mut(&self.disables)
            .unwrap()
            .set_disabled_at(1);
        Err(ProtocolError::Generic(format!(
            "{SIGNER_KEY_UNAVAILABLE_PREFIX}the stored private key is not key 1's"
        )))
    }
    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        panic!("an identity operation creates no witness")
    }
    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

pub(crate) async fn wallet_and_signer_disabling_key_2(
    sdk: dash_sdk::Sdk,
) -> (Arc<PlatformWallet>, DisablesAKeyWhileRefusingKey1) {
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    {
        let identity_wallet = wallet.identity();
        let mut wm = identity_wallet.core.wallet_manager.write().await;
        wm.info_mut(&identity_wallet.core.wallet_id)
            .identity_manager
            .managed_identity_mut(&Identifier::default())
            .unwrap()
            .identity
            .add_public_key(
                IdentityPublicKeyV0 {
                    id: 3,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::CRITICAL,
                    key_type: KeyType::ECDSA_SECP256K1,
                    data: vec![3; KeyType::ECDSA_SECP256K1.default_size()].into(),
                    ..Default::default()
                }
                .into(),
            );
    }
    let signer = DisablesAKeyWhileRefusingKey1 {
        wallet: Arc::clone(&wallet),
        disables: 2,
        asked: Mutex::default(),
    };
    (wallet, signer)
}

/// A host signer refusing key 1 as [`MismatchedStoredKeys`] does, during whose refusal the
/// wallet is removed and imported again from the same seed: the wallet manager holds the
/// same wallet and identity under a new generation, which is not the one the operation's
/// handle was taken on. Any other key it signs with.
#[derive(Debug)]
pub(crate) struct ReplacesTheWalletWhileRefusingKey1 {
    pub(crate) wallet: Arc<PlatformWallet>,
    pub(crate) asked: Mutex<Vec<KeyID>>,
}

#[async_trait]
impl Signer<IdentityPublicKey> for ReplacesTheWalletWhileRefusingKey1 {
    async fn sign(&self, key: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.asked.lock().unwrap().push(key.id());
        if key.id() != 1 {
            return Ok(BinaryData::new(vec![7; 65]));
        }
        let identity_wallet = self.wallet.identity();
        let mut wm = identity_wallet.core.wallet_manager.write().await;
        wm.info_mut(&identity_wallet.core.wallet_id).generation = Arc::new(WalletGeneration::new());
        Err(ProtocolError::Generic(format!(
            "{SIGNER_KEY_UNAVAILABLE_PREFIX}the stored private key is not key 1's"
        )))
    }
    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        panic!("an identity operation creates no witness")
    }
    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

pub(crate) async fn wallet_and_signer_replacing_the_wallet(
    sdk: dash_sdk::Sdk,
) -> (Arc<PlatformWallet>, ReplacesTheWalletWhileRefusingKey1) {
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    let signer = ReplacesTheWalletWhileRefusingKey1 {
        wallet: Arc::clone(&wallet),
        asked: Mutex::default(),
    };
    (wallet, signer)
}

pub(crate) fn assert_sent_once_with_the_next_key(
    signer: &MismatchedStoredKeys,
    passed_over: &[KeyID],
    signed_with: KeyID,
    error: &impl std::fmt::Debug,
) {
    let expected: Vec<KeyID> = passed_over.iter().copied().chain([signed_with]).collect();
    assert_eq!(signer.asked(), expected, "{error:?}");
    assert!(
        format!("{error:?}").contains("BroadcastStateTransitionRequest"),
        "expected the mock's refusal of the one broadcast, got {error:?}"
    );
}

pub(crate) fn available(
    ids: &[u32],
) -> KeyFilter<impl Fn(&IdentityPublicKey) -> bool + Send + Sync + '_> {
    KeyFilter(move |key| ids.contains(&key.id()))
}

pub(crate) fn lock_checking_signer(
    wallet: &IdentityWallet,
) -> KeyFilter<impl Fn(&IdentityPublicKey) -> bool + Send + Sync + '_> {
    KeyFilter(move |_| {
        assert!(wallet.core.wallet_manager.try_write().is_ok());
        false
    })
}

pub(crate) fn identity(purpose: Purpose, level: SecurityLevel, key_type: KeyType) -> Identity {
    let mut identity = Identity::default_versioned(PlatformVersion::latest()).unwrap();
    for id in [1, 2] {
        identity.add_public_key(
            IdentityPublicKeyV0 {
                id,
                purpose,
                security_level: level,
                key_type,
                data: vec![id as u8; key_type.default_size()].into(),
                ..Default::default()
            }
            .into(),
        );
    }
    identity
}

pub(crate) async fn sdk_answering_the_identity_nonce() -> dash_sdk::Sdk {
    let mut sdk = fixtures::latest_sdk();
    sdk.mock()
        .expect_fetch(
            Identifier::default(),
            Some(dash_sdk::query_types::IdentityNonceFetcher(3)),
        )
        .await
        .unwrap();
    sdk
}

fn transfer_secret(id: KeyID) -> [u8; 32] {
    [id as u8; 32]
}

pub(crate) fn transfer_public_key(id: KeyID) -> [u8; 33] {
    PublicKey::from_secret_key(&SecretKey::from_secret_bytes(transfer_secret(id)).unwrap())
        .serialize()
}

/// A wallet whose identity holds the transfer keys 3 and 4, on a mock SDK whose network runs
/// `network` (`None`: a network whose version the SDK cannot prove).
pub(crate) async fn wallet_with_transfer_keys(network: Option<u32>) -> Arc<PlatformWallet> {
    let sdk = sdk_answering_the_identity_nonce().await;
    if let Some(network) = network {
        sdk.mock_verified_protocol_version(network).unwrap();
    }
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    {
        let identity_wallet = wallet.identity();
        let mut wm = identity_wallet.core.wallet_manager.write().await;
        let managed = wm
            .info_mut(&identity_wallet.core.wallet_id)
            .identity_manager
            .managed_identity_mut(&Identifier::default())
            .unwrap();
        for id in [3, 4] {
            managed.identity.add_public_key(
                IdentityPublicKeyV0 {
                    id,
                    purpose: Purpose::TRANSFER,
                    security_level: SecurityLevel::CRITICAL,
                    key_type: KeyType::ECDSA_SECP256K1,
                    data: transfer_public_key(id).to_vec().into(),
                    ..Default::default()
                }
                .into(),
            );
        }
    }
    wallet
}

pub(crate) async fn sdk_stopping(key_type: KeyType) -> dash_sdk::Sdk {
    use dash_sdk::platform::emergency_switches::{
        EmergencySwitch, EmergencySwitchStatus, EmergencySwitchStatuses,
        EmergencySwitchStatusesQuery,
    };

    const BLOCK_TIME_MS: u64 = 1_800_000_000_000;
    let version = PlatformVersion::latest();
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(version)
        .build()
        .unwrap();
    let paused = EmergencySwitchStatus::default()
        .advance(1, 4, BLOCK_TIME_MS, version)
        .unwrap();
    sdk.mock().set_response_time_ms(BLOCK_TIME_MS);
    sdk.mock()
        .expect_fetch(
            EmergencySwitchStatusesQuery,
            Some(EmergencySwitchStatuses(
                [(EmergencySwitch::for_key_type(key_type), paused)].into(),
            )),
        )
        .await
        .unwrap();
    sdk.emergency_switch_snapshot().await.unwrap();
    assert_eq!(sdk.stopped_key_types(), StoppedKeyTypes::new([key_type]));
    sdk
}

/// Records every changeset, so a test can read what reached the store.
#[derive(Default)]
pub(crate) struct CapturingStore(std::sync::Mutex<Vec<PlatformWalletChangeSet>>);

impl PlatformWalletPersistence for CapturingStore {
    fn store(
        &self,
        _: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.0.lock().unwrap().push(changeset);
        Ok(())
    }
    fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(Default::default())
    }
}

impl CapturingStore {
    pub(crate) fn take(&self) -> Vec<PlatformWalletChangeSet> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }

    pub(crate) fn stored_key(
        &self,
        identity_id: Identifier,
        key_id: dpp::identity::KeyID,
    ) -> Option<crate::changeset::IdentityKeyEntry> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .rev()
            .filter_map(|changeset| changeset.identity_keys.as_ref())
            .find_map(|keys| keys.upserts.get(&(identity_id, key_id)).cloned())
    }
}

pub(crate) async fn wallet_with_signing_keys() -> Arc<PlatformWallet> {
    wallet_with_signing_keys_on(dash_sdk::Sdk::new_mock(), Arc::new(NoPlatformPersistence)).await
}

pub(crate) async fn wallet_with_signing_keys_on<P>(
    sdk: dash_sdk::Sdk,
    persistence: Arc<P>,
) -> Arc<PlatformWallet>
where
    P: PlatformWalletPersistence + 'static,
{
    WalletScenario::on(sdk)
        .persisting_to(persistence)
        .managing(identity(
            Purpose::AUTHENTICATION,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
        ))
        .wallet()
        .await
}

pub(crate) async fn wallet_with_identity(identity: Identity) -> Arc<PlatformWallet> {
    wallet_with_identity_on(dash_sdk::Sdk::new_mock(), identity).await
}

pub(crate) async fn wallet_with_identity_on(
    sdk: dash_sdk::Sdk,
    identity: Identity,
) -> Arc<PlatformWallet> {
    WalletScenario::on(sdk).managing(identity).wallet().await
}

pub(crate) fn assert_no_usable_key(
    error: PlatformWalletError,
    identity: Identifier,
    level: SecurityLevel,
) {
    assert_matches!(
            &error,
            PlatformWalletError::NoUsableSigningKey {
                identity_id,
                purposes,
                security_levels,
                key_types,
                ..
            } if *identity_id == identity
                && purposes == &[Purpose::AUTHENTICATION]
                && security_levels == &[level]
                && key_types == &WALLET_SIGNING_KEY_TYPES);
}
