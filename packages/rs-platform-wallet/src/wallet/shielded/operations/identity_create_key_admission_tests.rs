//! The key check of an identity create from the shielded pool: the keys are checked at the
//! protocol version the network proves now, after the notes are reserved and before anything is
//! proved, saved or sent, and a refusal gives the notes back. The fallback address is checked
//! right after them, at the same version.

use super::*;
use crate::CreationKeyPolicy;
use crate::{
    test_support::prelude::*, wallet::shielded::store::InMemoryShieldedStore, PaymentDelivery,
};
use dash_sdk::query_types::{NoParamQuery, ShieldedAnchors};
use dash_sdk::{
    platform::{types::epoch::EpochQuery, LimitQuery},
    query_types::ExtendedEpochInfos,
    SdkBuilder,
};
use dpp::shielded::OrchardBundleParams;
use dpp::{
    block::extended_epoch_info::{v0::ExtendedEpochInfoV0, ExtendedEpochInfo},
    consensus::{basic::BasicError, ConsensusError},
    util::ml_dsa_65,
    version::LATEST_VERSION,
};
use grovedb_commitment_tree::ProvingKey;
use simple_signer::signer::SimpleSigner;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;

type Store = Arc<RwLock<InMemoryShieldedStore>>;

const WALLET: WalletId = [0x6A; 32];
const ID: SubwalletId = SubwalletId {
    wallet_id: WALLET,
    account_index: 0,
};

/// A prover the creates here never reach: a refused one stops before the proof, and an
/// admitted one stops at the anchors the mock SDK does not answer.
struct UnreachableProver;
impl OrchardProver for UnreachableProver {
    fn proving_key(&self) -> &ProvingKey {
        panic!("nothing is proved")
    }
}

type Answer = Pin<Box<dyn Future<Output = ()> + Send>>;

/// What a test's SDK answers right after a create's keys are admitted, by the SDK's address.
static AFTER_KEY_ADMISSION: Mutex<Vec<(usize, Answer)>> = Mutex::new(Vec::new());

/// Called by a create right after its keys are admitted: runs what the test set for `sdk`.
pub(super) async fn after_key_admission(sdk: &Arc<dash_sdk::Sdk>) {
    let sdk = Arc::as_ptr(sdk) as usize;
    let answer = {
        let mut answers = AFTER_KEY_ADMISSION.lock().unwrap();
        let at = answers.iter().position(|(answered, _)| *answered == sdk);
        at.map(|at| answers.swap_remove(at).1)
    };
    if let Some(answer) = answer {
        answer.await;
    }
}

async fn sdk_at_the_latest_protocol_version() -> Arc<dash_sdk::Sdk> {
    let mut sdk = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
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
    Arc::new(sdk)
}

fn denomination() -> u64 {
    *PlatformVersion::latest()
        .drive_abci
        .validation_and_processing
        .event_constants
        .shielded_identity_create_denominations
        .iter()
        .min()
        .unwrap()
}

fn store_with_a_note() -> Store {
    let mut store = InMemoryShieldedStore::new();
    let note = super::select_recorded_spends_tests::real_note_worth(0, denomination());
    store.save_note(ID, &note).unwrap();
    Arc::new(RwLock::new(store))
}

fn master_key(key_type: KeyType, data: Vec<u8>) -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id: 0,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::MASTER,
        contract_bounds: None,
        key_type,
        read_only: false,
        data: data.into(),
        disabled_at: None,
    }
    .into()
}

/// A create of `key` as the master key, with the CRITICAL and HIGH `ML_DSA_65` authentication
/// keys the wallet's creation key policy requires next to it.
async fn create(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Store,
    key: IdentityPublicKey,
) -> WalletResult<(Identifier, Identity)> {
    create_with_pairs(sdk, store, with_the_policys_levels(key)).await
}

/// `key` as the master key, with the CRITICAL and HIGH `ML_DSA_65` authentication keys the
/// wallet's creation key policy requires next to it, each with its in-creation half.
fn with_the_policys_levels(
    key: IdentityPublicKey,
) -> Vec<(IdentityPublicKey, IdentityPublicKeyInCreation)> {
    let mut keys = vec![key];
    for (id, security_level) in [(1, SecurityLevel::CRITICAL), (2, SecurityLevel::HIGH)] {
        keys.push(
            IdentityPublicKeyV0 {
                id,
                purpose: Purpose::AUTHENTICATION,
                security_level,
                contract_bounds: None,
                key_type: KeyType::ML_DSA_65,
                read_only: false,
                data: ml_dsa_65::public_key_from_seed(&[10 + id as u8; 32]).into(),
                disabled_at: None,
            }
            .into(),
        );
    }
    keys.into_iter()
        .map(|key| {
            let in_creation = IdentityPublicKeyInCreation::from(&key);
            (key, in_creation)
        })
        .collect()
}

async fn create_with_pairs(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Store,
    public_keys: Vec<(IdentityPublicKey, IdentityPublicKeyInCreation)>,
) -> WalletResult<(Identifier, Identity)> {
    create_with_fallback(sdk, store, public_keys, PlatformAddress::P2pqkh([0x11; 32])).await
}

async fn create_with_fallback(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Store,
    public_keys: Vec<(IdentityPublicKey, IdentityPublicKeyInCreation)>,
    fallback: PlatformAddress,
) -> WalletResult<(Identifier, Identity)> {
    let keys = fixtures::orchard_keys(&[0x42; 32], 0);
    identity_create_from_shielded_pool(
        sdk,
        store,
        &RecordedAnchorCache::new(),
        None,
        WALLET,
        &keys,
        0,
        public_keys,
        CreationKeyPolicy::default(),
        denomination(),
        fallback,
        &SimpleSigner::default(),
        &UnreachableProver,
    )
    .await
}

/// The address dpp's credited-address rule (consensus error 10830) refused, when `error` is that
/// refusal.
pub(super) fn deprecated_address(error: &PlatformWalletError) -> Option<&PlatformAddress> {
    let PlatformWalletError::Sdk(source) = error.dispatched_source() else {
        return None;
    };
    match source.consensus_error()? {
        ConsensusError::BasicError(BasicError::DeprecatedPlatformAddressTypeError(refusal)) => {
            Some(refusal.address())
        }
        _ => None,
    }
}

#[tokio::test]
async fn should_refuse_a_create_whose_keys_the_network_refuses_before_anything_is_spent() {
    let sdk = sdk_at_the_latest_protocol_version().await;
    let store = store_with_a_note();

    let refused = create(
        &sdk,
        &store,
        master_key(KeyType::ECDSA_SECP256K1, vec![0x02; 33]),
    )
    .await
    .unwrap_err();

    assert_matches!(refused.dispatched_source(), PlatformWalletError::InvalidIdentityData(message)
            if message.contains("protocol version"));
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(store.read().await.get_unspent_notes(ID).unwrap().len(), 1);
}

#[tokio::test]
async fn should_take_a_create_whose_keys_the_network_takes_on_to_the_spend() {
    let sdk = sdk_at_the_latest_protocol_version().await;
    let store = store_with_a_note();

    let error = create(
        &sdk,
        &store,
        master_key(
            KeyType::ML_DSA_65,
            ml_dsa_65::public_key_from_seed(&[3; 32]),
        ),
    )
    .await
    .unwrap_err();

    assert!(
        !matches!(
            error.dispatched_source(),
            PlatformWalletError::InvalidIdentityData(_)
        ),
        "past the key check: {error:?}"
    );
    assert_eq!(
        deprecated_address(&error),
        None,
        "past the fallback address check: {error:?}"
    );
    assert_eq!(store.read().await.get_unspent_notes(ID).unwrap().len(), 1);
}

#[tokio::test]
async fn should_refuse_a_create_with_a_deprecated_fallback_address_before_proving() {
    let sdk = sdk_at_the_latest_protocol_version().await;
    let master = master_key(
        KeyType::ML_DSA_65,
        ml_dsa_65::public_key_from_seed(&[3; 32]),
    );
    for fallback in [
        PlatformAddress::P2pkh([0x11; 20]),
        PlatformAddress::P2sh([0x11; 20]),
    ] {
        let store = store_with_a_note();

        let refused = create_with_fallback(
            &sdk,
            &store,
            with_the_policys_levels(master.clone()),
            fallback,
        )
        .await
        .unwrap_err();

        assert_eq!(deprecated_address(&refused), Some(&fallback), "{refused:?}");
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
        assert_eq!(store.read().await.get_unspent_notes(ID).unwrap().len(), 1);
    }
}

#[tokio::test]
async fn should_refuse_a_create_when_the_networks_version_cannot_be_proved() {
    let sdk = Arc::new(
        SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap(),
    );
    let store = store_with_a_note();

    let refused = create(
        &sdk,
        &store,
        master_key(
            KeyType::ML_DSA_65,
            ml_dsa_65::public_key_from_seed(&[3; 32]),
        ),
    )
    .await
    .unwrap_err();

    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(store.read().await.get_unspent_notes(ID).unwrap().len(), 1);
}

#[tokio::test]
async fn should_refuse_duplicate_key_ids_and_mismatched_pairs_before_anything_is_reserved() {
    let sdk = sdk_at_the_latest_protocol_version().await;
    let store = store_with_a_note();
    let master = master_key(
        KeyType::ML_DSA_65,
        ml_dsa_65::public_key_from_seed(&[3; 32]),
    );
    let other = master_key(
        KeyType::ML_DSA_65,
        ml_dsa_65::public_key_from_seed(&[4; 32]),
    );

    let duplicate = create_with_pairs(
        &sdk,
        &store,
        vec![
            (master.clone(), IdentityPublicKeyInCreation::from(&master)),
            (other.clone(), IdentityPublicKeyInCreation::from(&other)),
        ],
    )
    .await
    .unwrap_err();
    let mismatched = create_with_pairs(
        &sdk,
        &store,
        vec![(master.clone(), IdentityPublicKeyInCreation::from(&other))],
    )
    .await
    .unwrap_err();

    for (refused, what) in [(duplicate, "used twice"), (mismatched, "differ")] {
        assert_matches!(refused.dispatched_source(), PlatformWalletError::InvalidIdentityData(message)
                if message.contains(what));
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    }
    assert_eq!(store.read().await.get_unspent_notes(ID).unwrap().len(), 1);
}

#[tokio::test]
async fn should_cancel_identity_creation_at_archive_activation_when_the_anchor_read_moves_the_version(
) {
    let mut sdk = SdkBuilder::new_mock()
        .with_initial_version(PlatformVersion::get(15).unwrap())
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(15).unwrap();
    sdk.mock()
        .set_response_protocol_version(PlatformVersion::latest().protocol_version);
    let dir = tempfile::tempdir().unwrap();
    let mut store = fixtures::open_store(dir.path().join("shielded.sqlite"));
    let owned = super::select_recorded_spends_tests::real_note_worth(0, denomination());
    store.append_commitment(&owned.cmx, true).unwrap();
    store.checkpoint_tree(1).unwrap();
    store.save_note(ID, &owned).unwrap();
    sdk.mock()
        .expect_fetch(
            NoParamQuery {},
            Some(ShieldedAnchors(vec![store.tree_anchor().unwrap()])),
        )
        .await
        .unwrap();
    let sdk = Arc::new(sdk);
    let store = Arc::new(RwLock::new(store));
    let key = master_key(KeyType::ECDSA_SECP256K1, vec![0x02; 33]);
    let in_creation = IdentityPublicKeyInCreation::from(&key);
    let error = identity_create_from_shielded_pool(
        &sdk,
        &store,
        &RecordedAnchorCache::new(),
        None,
        WALLET,
        &fixtures::orchard_keys(&[0x42; 32], 0),
        0,
        vec![(key, in_creation)],
        CreationKeyPolicy {
            allow_missing_levels: vec![SecurityLevel::CRITICAL, SecurityLevel::HIGH],
            ..CreationKeyPolicy::default()
        },
        denomination(),
        PlatformAddress::P2pkh([3; 20]),
        &SimpleSigner::default(),
        &UnreachableProver,
    )
    .await
    .unwrap_err();
    assert_eq!(
        sdk.protocol_version_number(),
        PlatformVersion::latest().protocol_version
    );
    assert_matches!(error.dispatched_source(), PlatformWalletError::ShieldedBuildError(message) if message.contains("version moved"));
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(store.read().await.get_unspent_notes(ID).unwrap().len(), 1);
}

/// A create of `key` alone, as its MASTER key, under a policy that takes it alone.
async fn create_master_only(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Store,
    key: IdentityPublicKey,
) -> WalletResult<(Identifier, Identity)> {
    let in_creation = IdentityPublicKeyInCreation::from(&key);
    identity_create_from_shielded_pool(
        sdk,
        store,
        &RecordedAnchorCache::new(),
        None,
        WALLET,
        &fixtures::orchard_keys(&[0x42; 32], 0),
        0,
        vec![(key, in_creation)],
        CreationKeyPolicy {
            allow_missing_levels: vec![SecurityLevel::CRITICAL, SecurityLevel::HIGH],
            ..CreationKeyPolicy::default()
        },
        denomination(),
        PlatformAddress::P2pkh([3; 20]),
        &SimpleSigner::default(),
        &UnreachableProver,
    )
    .await
}

fn assert_version_moved(error: &PlatformWalletError, from: u32, to: u32) {
    assert_matches!(error.dispatched_source(), PlatformWalletError::ShieldedBuildError(message)
            if message.contains(&format!("moved from {from} to {to}")));
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

/// A version the key check's proved answer moves the SDK to stops the create before any note is
/// reserved, proved or signed: the create runs at the version it started at.
#[tokio::test]
async fn should_cancel_identity_creation_when_the_key_check_moves_the_version() {
    let latest = PlatformVersion::latest().protocol_version;
    let mut sdk = SdkBuilder::new_mock()
        .with_initial_version(PlatformVersion::get(15).unwrap())
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(15).unwrap();
    sdk.mock().set_response_protocol_version(latest);
    sdk.mock()
        .expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(vec![[0; 32]])))
        .await
        .unwrap();
    let sdk = Arc::new(sdk);
    let store = store_with_a_note();
    // A verified answer the network signed at its new version, as the key check's probe gets.
    let answering = Arc::clone(&sdk);
    let answer = async move {
        ShieldedAnchors::fetch(&answering, NoParamQuery {})
            .await
            .unwrap();
        answering.mock_verified_protocol_version(latest).unwrap();
    };
    AFTER_KEY_ADMISSION
        .lock()
        .unwrap()
        .push((Arc::as_ptr(&sdk) as usize, Box::pin(answer)));

    let key = master_key(KeyType::ECDSA_SECP256K1, vec![0x02; 33]);
    let error = create_master_only(&sdk, &store, key).await.unwrap_err();

    assert_eq!(sdk.protocol_version_number(), latest);
    assert_version_moved(&error, 15, latest);
    assert_eq!(store.read().await.get_unspent_notes(ID).unwrap().len(), 1);
}

/// An SDK at the latest version that verified the network at 15 is refused before its keys are
/// checked, though the key check's probe would prove the network at the latest version.
#[tokio::test]
async fn should_cancel_identity_creation_ahead_of_the_verified_version_before_the_key_check() {
    let latest = PlatformVersion::latest().protocol_version;
    let sdk = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(15).unwrap();
    let sdk = Arc::new(sdk);
    let address = Arc::as_ptr(&sdk) as usize;
    let probing = Arc::clone(&sdk);
    let probe = async move { probing.mock_verified_protocol_version(latest).unwrap() };
    AFTER_KEY_ADMISSION
        .lock()
        .unwrap()
        .push((address, Box::pin(probe)));
    let store = store_with_a_note();

    let key = master_key(KeyType::ECDSA_SECP256K1, vec![0x02; 33]);
    let error = create_master_only(&sdk, &store, key).await.unwrap_err();

    let unreached = {
        let mut answers = AFTER_KEY_ADMISSION.lock().unwrap();
        let position = answers.iter().position(|(sdk, _)| *sdk == address);
        position.map(|position| answers.swap_remove(position))
    };
    assert!(unreached.is_some(), "the keys were checked");
    assert_version_moved(&error, latest, 15);
    assert_eq!(sdk.mock_network_version_reads().unwrap(), 0);
    assert_eq!(store.read().await.get_unspent_notes(ID).unwrap().len(), 1);
}

/// An SDK pinned at 15 that verified the network at the latest version gets the version's
/// refusal, not that of its keys.
#[tokio::test]
async fn should_cancel_identity_creation_behind_the_verified_version_before_the_key_check() {
    let latest = PlatformVersion::latest().protocol_version;
    let sdk = SdkBuilder::new_mock()
        .with_version(PlatformVersion::get(15).unwrap())
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(latest).unwrap();
    let sdk = Arc::new(sdk);
    let store = store_with_a_note();

    let key = master_key(
        KeyType::ML_DSA_65,
        ml_dsa_65::public_key_from_seed(&[3; 32]),
    );
    let error = create_master_only(&sdk, &store, key).await.unwrap_err();

    assert_version_moved(&error, 15, latest);
    assert_eq!(sdk.mock_network_version_reads().unwrap(), 0);
    assert_eq!(store.read().await.get_unspent_notes(ID).unwrap().len(), 1);
}

#[test]
fn should_record_the_built_identity_fee_and_net_amount() {
    let build = IdentityCreateFromShieldedPoolBuildResult {
        public_keys: vec![],
        identity_id: Identifier::default(),
        predicted_fee: 123_456,
        bundle: OrchardBundleParams {
            actions: vec![],
            anchor: [0; 32],
            proof: vec![],
            binding_signature: [0; 64],
        },
    };
    let entry = identity_create_activity(&build, 1_000_000, &[]);
    assert_eq!(entry.fee, Some(build.predicted_fee));
    assert_eq!(entry.amount, 1_000_000 - build.predicted_fee);
}

/// A create the wallet's creation key policy refuses (a MASTER key alone, which the network
/// would take) is refused before anything is reserved or proved, as made before anything was
/// dispatched, and its note stays free to spend.
#[tokio::test]
async fn should_refuse_a_create_the_key_policy_refuses_before_anything_is_reserved() {
    let sdk = sdk_at_the_latest_protocol_version().await;
    let store = store_with_a_note();
    let master = master_key(
        KeyType::ML_DSA_65,
        ml_dsa_65::public_key_from_seed(&[3; 32]),
    );

    let refused = create_with_pairs(
        &sdk,
        &store,
        vec![(master.clone(), IdentityPublicKeyInCreation::from(&master))],
    )
    .await
    .expect_err("CRITICAL and HIGH are required");

    assert!(
        matches!(
            refused.dispatched_source(),
            PlatformWalletError::IdentityCreationKeys(
                crate::IdentityCreationKeysError::MissingAuthenticationKey {
                    security_level: SecurityLevel::CRITICAL
                }
            )
        ),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(
        store
            .read()
            .await
            .get_unspent_notes(ID)
            .expect("notes")
            .len(),
        1,
        "nothing was reserved"
    );
}
