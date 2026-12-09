//! The key check of an identity create from the shielded pool: the keys are checked at the
//! protocol version the network proves now, after the notes are reserved and before anything is
//! proved, saved or sent, and a refusal gives the notes back.

use super::*;
use crate::wallet::shielded::store::InMemoryShieldedStore;
use crate::CreationKeyPolicy;
use crate::PaymentDelivery;
use dash_sdk::platform::types::epoch::EpochQuery;
use dash_sdk::platform::LimitQuery;
use dash_sdk::query_types::ExtendedEpochInfos;
use dash_sdk::SdkBuilder;
use dpp::block::extended_epoch_info::v0::ExtendedEpochInfoV0;
use dpp::block::extended_epoch_info::ExtendedEpochInfo;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{KeyType, Purpose, SecurityLevel};
use dpp::util::ml_dsa_65;
use dpp::version::LATEST_VERSION;
use grovedb_commitment_tree::ProvingKey;
use simple_signer::signer::SimpleSigner;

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

/// A mock SDK on a network at the latest protocol version, answering the proved current-epoch
/// queries the key check sends.
async fn sdk_at_the_latest_protocol_version() -> Arc<dash_sdk::Sdk> {
    let mut sdk = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .expect("a mock SDK");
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
        .expect("epoch probe expectation");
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
        .expect("epoch confirmation expectation");
    sdk.mock_verified_protocol_version(LATEST_VERSION)
        .expect("a mock SDK");
    Arc::new(sdk)
}

/// The smallest denomination an identity create may take at the latest protocol version.
fn denomination() -> u64 {
    *PlatformVersion::latest()
        .drive_abci
        .validation_and_processing
        .event_constants
        .shielded_identity_create_denominations
        .iter()
        .min()
        .expect("a denomination")
}

/// A store holding one note worth `denomination()` for [`ID`].
fn store_with_a_note() -> Store {
    let mut store = InMemoryShieldedStore::new();
    let note = super::select_recorded_spends_tests::real_note_worth(0, denomination());
    store.save_note(ID, &note).expect("a note");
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
) -> Result<(Identifier, Identity), PlatformWalletError> {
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
    let pairs = keys
        .into_iter()
        .map(|key| {
            let in_creation = IdentityPublicKeyInCreation::from(&key);
            (key, in_creation)
        })
        .collect();
    create_with_pairs(sdk, store, pairs).await
}

async fn create_with_pairs(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Store,
    public_keys: Vec<(IdentityPublicKey, IdentityPublicKeyInCreation)>,
) -> Result<(Identifier, Identity), PlatformWalletError> {
    let keys = OrchardKeySet::from_seed(&[0x42; 32], dashcore::Network::Testnet, 0).expect("keys");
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
        PlatformAddress::P2pkh([0x11; 20]),
        &SimpleSigner::default(),
        &UnreachableProver,
    )
    .await
}

/// A create whose master key the network refuses at its version (a classical master key at
/// the latest one) is refused by the key check before anything is proved or sent, as made
/// before anything was dispatched, and its note is free to spend again.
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
    .expect_err("the network refuses a classical master key");

    assert!(
        matches!(refused.dispatched_source(), PlatformWalletError::InvalidIdentityData(message)
            if message.contains("protocol version")),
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
        "the note is released"
    );
}

/// A create whose keys the network takes passes the key check and goes on to the spend: here
/// to the recorded anchors, which the mock SDK does not answer.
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
    .expect_err("the mock SDK answers no anchors");

    assert!(
        !matches!(
            error.dispatched_source(),
            PlatformWalletError::InvalidIdentityData(_)
        ),
        "past the key check: {error:?}"
    );
    assert_eq!(
        store
            .read()
            .await
            .get_unspent_notes(ID)
            .expect("notes")
            .len(),
        1,
        "the note is released"
    );
}

/// A network whose protocol version cannot be proved takes no create: the keys cannot be
/// checked, and nothing is spent.
#[tokio::test]
async fn should_refuse_a_create_when_the_networks_version_cannot_be_proved() {
    let sdk = Arc::new(
        SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("a mock SDK"),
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
    .expect_err("no version was proved");

    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(
        store
            .read()
            .await
            .get_unspent_notes(ID)
            .expect("notes")
            .len(),
        1,
        "the note is released"
    );
}

/// The keys of a create are checked as one set at the boundary, before anything is reserved or
/// the network asked: a key id used twice, which the map the admission check reads would hide,
/// and a pair whose in-creation half (what the transition carries) is not the key the check
/// judges, are refused, as made before anything was dispatched.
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
    .expect_err("key id 0 is used twice");
    let mismatched = create_with_pairs(
        &sdk,
        &store,
        vec![(master.clone(), IdentityPublicKeyInCreation::from(&other))],
    )
    .await
    .expect_err("the pair's halves differ");

    for (refused, what) in [(duplicate, "used twice"), (mismatched, "differ")] {
        assert!(
            matches!(refused.dispatched_source(), PlatformWalletError::InvalidIdentityData(message)
                if message.contains(what)),
            "{refused:?}"
        );
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    }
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
