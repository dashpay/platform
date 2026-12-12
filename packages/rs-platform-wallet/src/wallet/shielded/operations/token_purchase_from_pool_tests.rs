use super::*;
use crate::wallet::shielded::activity::ShieldedActivityEntry;
use crate::wallet::shielded::note_selection::compute_token_purchase_from_pool_fee;
use crate::wallet::shielded::InMemoryShieldedStore;
use dash_sdk::SdkBuilder;
use dashcore::Network;
use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
use dpp::data_contract::associated_token::token_configuration::v1::TokenConfigurationV1;
use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_function::MAX_DISTRIBUTION_PARAM;
use dpp::data_contract::config::DataContractConfig;
use dpp::data_contract::v1::DataContractV1;
use dpp::data_contract::TokenConfiguration;
use dpp::shielded::SerializedAction;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::v0::TokenPurchaseFromShieldedPoolTransitionV0;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition;
use drive_proof_verifier::types::{NoParamQuery, ShieldedAnchors};
use grovedb_commitment_tree::ProvingKey;
use std::collections::BTreeMap;

const WALLET_ID: [u8; 32] = [0x71; 32];
const CONTRACT_ID: [u8; 32] = [0x44; 32];

/// A prover the purchases here never reach: each stops before the build.
struct UnreachableProver;
impl OrchardProver for UnreachableProver {
    fn proving_key(&self) -> &ProvingKey {
        panic!("nothing is proved")
    }
}

fn subwallet() -> SubwalletId {
    SubwalletId::new(WALLET_ID, 0)
}

fn token_id() -> Identifier {
    Identifier::from(calculate_token_id(&CONTRACT_ID, 0))
}

fn note(value: u64, index: u8) -> ShieldedNote {
    ShieldedNote {
        position: u64::from(index),
        cmx: [index.wrapping_add(1); 32],
        nullifier: [0x5B ^ index; 32],
        block_height: 1,
        is_spent: false,
        value,
        note_data: vec![],
    }
}

async fn store_with(notes: &[ShieldedNote]) -> Arc<RwLock<InMemoryShieldedStore>> {
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    for note in notes {
        store.write().await.save_note(subwallet(), note).unwrap();
    }
    store
}

/// A contract holding one token at position 0, with or without a shielded pool.
fn token_contract(has_shielded_pool: bool) -> DataContract {
    let platform_version = PlatformVersion::latest();
    DataContract::V1(DataContractV1 {
        id: Identifier::from(CONTRACT_ID),
        version: 1,
        owner_id: Identifier::from([0x45; 32]),
        document_types: BTreeMap::new(),
        config: DataContractConfig::default_for_version(platform_version).unwrap(),
        schema_defs: None,
        created_at: None,
        updated_at: None,
        created_at_block_height: None,
        updated_at_block_height: None,
        created_at_epoch: None,
        updated_at_epoch: None,
        groups: BTreeMap::new(),
        tokens: BTreeMap::from([(
            0,
            TokenConfiguration::V1(TokenConfigurationV1::from_v0(
                TokenConfigurationV0::default_most_restrictive(),
                has_shielded_pool,
            )),
        )]),
        keywords: vec![],
        description: None,
    })
}

/// A mock SDK pinned at `version` that answers the token's contract with
/// `contract` (none: the fetch fails), answers the recorded anchor set
/// with an anchor no note's witness reaches, and, given one, takes
/// `verified_network` as the network's verified version.
async fn sdk_with(
    version: &'static PlatformVersion,
    contract: Option<DataContract>,
    verified_network: Option<u32>,
) -> Arc<dash_sdk::Sdk> {
    sdk_answering(version, contract, verified_network, true).await
}

/// [`sdk_with`], answering the recorded anchor set only when `anchors`.
async fn sdk_answering(
    version: &'static PlatformVersion,
    contract: Option<DataContract>,
    verified_network: Option<u32>,
    anchors: bool,
) -> Arc<dash_sdk::Sdk> {
    let mut sdk = SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(version)
        .build()
        .unwrap();
    if let Some(verified) = verified_network {
        sdk.mock_verified_protocol_version(verified).unwrap();
    }
    if let Some(contract) = contract {
        sdk.mock()
            .expect_fetch(Identifier::from(CONTRACT_ID), Some(contract))
            .await
            .unwrap();
    }
    if anchors {
        sdk.mock()
            .expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(vec![[0xEE; 32]])))
            .await
            .unwrap();
    }
    Arc::new(sdk)
}

/// A mock SDK at the latest version whose token has a shielded pool.
async fn pool_sdk() -> Arc<dash_sdk::Sdk> {
    sdk_with(PlatformVersion::latest(), Some(token_contract(true)), None).await
}

async fn purchase_count(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<InMemoryShieldedStore>>,
    token_count: TokenAmount,
    price: Credits,
) -> Result<ShieldedTokenPurchaseOutcome, PlatformWalletError> {
    let keys = OrchardKeySet::from_seed(&[0x42; 64], Network::Testnet, 0).unwrap();
    token_purchase_from_pool(
        sdk,
        store,
        None,
        WALLET_ID,
        &keys,
        0,
        Identifier::from(CONTRACT_ID),
        0,
        token_count,
        price,
        &UnreachableProver,
    )
    .await
}

async fn purchase(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<InMemoryShieldedStore>>,
    price: Credits,
) -> Result<ShieldedTokenPurchaseOutcome, PlatformWalletError> {
    purchase_count(sdk, store, 10, price).await
}

async fn unspent_nullifiers(store: &Arc<RwLock<InMemoryShieldedStore>>) -> Vec<[u8; 32]> {
    let mut nullifiers: Vec<[u8; 32]> = store
        .read()
        .await
        .get_unspent_notes(subwallet())
        .unwrap()
        .iter()
        .map(|note| note.nullifier)
        .collect();
    nullifiers.sort();
    nullifiers
}

fn nullifiers_of(notes: &[ShieldedNote]) -> Vec<[u8; 32]> {
    let mut nullifiers: Vec<[u8; 32]> = notes.iter().map(|note| note.nullifier).collect();
    nullifiers.sort();
    nullifiers
}

/// Nothing was reserved, saved or recorded: every note is spendable and
/// no recovery record or activity row exists.
async fn assert_nothing_held(store: &Arc<RwLock<InMemoryShieldedStore>>, notes: &[ShieldedNote]) {
    assert_eq!(unspent_nullifiers(store).await, nullifiers_of(notes));
    let store = store.read().await;
    assert!(store
        .pending_redrives(subwallet())
        .expect("records")
        .is_empty());
    assert!(store
        .get_activity(subwallet(), 0, 10)
        .expect("activity")
        .is_empty());
}

#[tokio::test]
async fn should_refuse_a_token_purchase_its_notes_cannot_pay_without_reserving_them() {
    let sdk = pool_sdk().await;
    let price = 1_000_000;
    let fee = compute_token_purchase_from_pool_fee(2, sdk.version()).unwrap();
    let short = note(price + fee - 1, 0);
    let store = store_with(std::slice::from_ref(&short)).await;

    let err = purchase(&sdk, &store, price)
        .await
        .expect_err("the notes cannot pay price plus fee");
    std::assert_matches!(
            err,
            PlatformWalletError::ShieldedInsufficientBalance { available, required }
                if available == price + fee - 1 && required == price + fee,
        "got {err:?}");
    assert_nothing_held(&store, &[short]).await;
}

#[tokio::test]
async fn should_release_the_notes_of_a_token_purchase_that_fails_before_its_broadcast() {
    let sdk = pool_sdk().await;
    let funded = note(1_000_000_000_000, 0);
    let store = store_with(std::slice::from_ref(&funded)).await;

    purchase(&sdk, &store, 1_000_000)
        .await
        .expect_err("the in-memory store holds no witnesses");
    assert_nothing_held(&store, &[funded]).await;
}

#[tokio::test]
async fn should_take_a_zero_price_token_purchase_to_its_build() {
    let sdk = pool_sdk().await;
    let funded = note(1_000_000_000_000, 0);
    let store = store_with(std::slice::from_ref(&funded)).await;

    let err = purchase(&sdk, &store, 0)
        .await
        .expect_err("the in-memory store holds no witnesses");
    assert!(
        !matches!(err, PlatformWalletError::InvalidParameter(_)),
        "a zero price is allowed: {err:?}"
    );
    assert_nothing_held(&store, &[funded]).await;
}

#[tokio::test]
async fn should_refuse_a_token_purchase_count_out_of_bounds_before_reserving() {
    let sdk = sdk_with(PlatformVersion::latest(), None, None).await;
    let funded = note(1_000_000_000_000, 0);
    let store = store_with(std::slice::from_ref(&funded)).await;

    for token_count in [0, MAX_DISTRIBUTION_PARAM + 1, u64::MAX] {
        let err = purchase_count(&sdk, &store, token_count, 1_000)
            .await
            .unwrap_err();
        std::assert_matches!(
            err,
            PlatformWalletError::InvalidParameter(_),
            "count {token_count}: {err:?}"
        );
    }
    assert_nothing_held(&store, &[funded]).await;
}

#[tokio::test]
async fn should_take_the_largest_token_purchase_count_past_the_local_check() {
    let sdk = pool_sdk().await;
    let funded = note(1_000_000_000_000, 0);
    let store = store_with(std::slice::from_ref(&funded)).await;

    let err = purchase_count(&sdk, &store, MAX_DISTRIBUTION_PARAM, 1_000)
        .await
        .expect_err("the in-memory store holds no witnesses");
    assert!(
        !matches!(err, PlatformWalletError::InvalidParameter(_)),
        "the largest count is allowed: {err:?}"
    );
}

#[tokio::test]
async fn should_refuse_a_token_purchase_needing_more_notes_than_fit() {
    assert_eq!(
        max_token_purchase_fee_notes(PlatformVersion::latest()).expect("the bound"),
        16
    );
    let sdk = sdk_with(
        PlatformVersion::get(15).unwrap(),
        Some(token_contract(true)),
        None,
    )
    .await;
    let platform_version = sdk.version();
    assert_eq!(
        max_token_purchase_fee_notes(platform_version).expect("the bound"),
        3
    );
    let value = compute_token_purchase_from_pool_fee(4, platform_version).unwrap() * 10;

    // Three notes of `value` pay twice `value` plus the fee, two do not.
    let three: Vec<ShieldedNote> = (0..3).map(|i| note(value, i)).collect();
    let store = store_with(&three).await;
    let err = purchase(&sdk, &store, 2 * value)
        .await
        .expect_err("the in-memory store holds no witnesses");
    assert!(
        !matches!(err, PlatformWalletError::ShieldedTooManyNotes { .. }),
        "three notes fit: {err:?}"
    );
    assert_nothing_held(&store, &three).await;

    // Four notes of `value` pay three times `value` plus the fee, three
    // do not.
    let four: Vec<ShieldedNote> = (0..4).map(|i| note(value, i)).collect();
    let store = store_with(&four).await;
    let err = purchase(&sdk, &store, 3 * value).await.unwrap_err();
    std::assert_matches!(
        err,
        PlatformWalletError::ShieldedTooManyNotes {
            required_notes: 4,
            max_notes: 3
        },
        "got {err:?}"
    );
    assert_nothing_held(&store, &four).await;
}

#[tokio::test]
async fn should_refuse_a_token_purchase_before_its_activation_without_reserving() {
    let v13 = PlatformVersion::get(13).unwrap();
    let sdk = sdk_with(v13, Some(token_contract(true)), None).await;
    let funded = note(1_000_000_000_000, 0);
    let store = store_with(std::slice::from_ref(&funded)).await;

    let err = purchase(&sdk, &store, 1_000).await.unwrap_err();
    std::assert_matches!(
        err,
        PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive { required: 14, .. }),
        "got {err:?}"
    );
    assert_nothing_held(&store, &[funded]).await;
}

#[tokio::test]
async fn should_refuse_a_token_purchase_signed_for_another_network_version() {
    let v14 = PlatformVersion::get(14).unwrap();
    let v15 = PlatformVersion::get(15).unwrap();
    for (sdk_version, network) in [(v14, 15), (v15, 14)] {
        let sdk = sdk_with(sdk_version, Some(token_contract(true)), Some(network)).await;
        let funded = note(1_000_000_000_000, 0);
        let store = store_with(std::slice::from_ref(&funded)).await;

        let err = purchase(&sdk, &store, 1_000).await.unwrap_err();
        std::assert_matches!(
                err,
                PlatformWalletError::ShieldedProtocolVersionMismatch {
                    sdk_version: s,
                    network_version: n,
                } if s == sdk_version.protocol_version && n == network,
            "sdk {}, network {network}: {err:?}",
            sdk_version.protocol_version);
        assert_nothing_held(&store, &[funded]).await;
    }
}

#[tokio::test]
async fn should_check_the_signing_version_after_every_network_read() {
    let v14 = PlatformVersion::get(14).unwrap();
    let funded = note(1_000_000_000_000, 0);

    let unread = sdk_answering(v14, Some(token_contract(true)), Some(15), false).await;
    let store = store_with(std::slice::from_ref(&funded)).await;
    let err = purchase(&unread, &store, 1_000).await.unwrap_err();
    std::assert_matches!(
        err,
        PlatformWalletError::Sdk(_),
        "the anchor read runs before the version check: {err:?}"
    );
    assert_nothing_held(&store, std::slice::from_ref(&funded)).await;

    let read = sdk_with(v14, Some(token_contract(true)), Some(15)).await;
    let store = store_with(std::slice::from_ref(&funded)).await;
    let err = purchase(&read, &store, 1_000)
        .await
        .expect_err("the versions differ after the reads");
    std::assert_matches!(
        err,
        PlatformWalletError::ShieldedProtocolVersionMismatch {
            sdk_version: 14,
            network_version: 15,
        },
        "got {err:?}"
    );
    assert_nothing_held(&store, &[funded]).await;
}

#[test]
fn should_sign_a_token_pool_transition_at_the_network_version() {
    let v15 = PlatformVersion::get(15).unwrap();
    for verified in [None, Some(15)] {
        assert_eq!(
            token_pool_paid_signing_version(v15, verified)
                .expect("the versions agree")
                .protocol_version,
            15
        );
    }
    std::assert_matches!(
        token_pool_paid_signing_version(v15, Some(16)),
        Err(PlatformWalletError::ShieldedProtocolVersionMismatch {
            sdk_version: 15,
            network_version: 16,
        })
    );
}

#[tokio::test]
async fn should_refuse_a_token_purchase_for_a_token_without_a_shielded_pool() {
    let funded = note(1_000_000_000_000, 0);

    let no_pool = sdk_with(PlatformVersion::latest(), Some(token_contract(false)), None).await;
    let store = store_with(std::slice::from_ref(&funded)).await;
    let err = purchase(&no_pool, &store, 1_000).await.unwrap_err();
    std::assert_matches!(err, PlatformWalletError::TokenShieldedPoolDisabled { token_id: t } if t == token_id(),
        "got {err:?}");
    assert_nothing_held(&store, std::slice::from_ref(&funded)).await;

    let unreadable = sdk_with(PlatformVersion::latest(), None, None).await;
    let store = store_with(std::slice::from_ref(&funded)).await;
    let err = purchase(&unreadable, &store, 1_000).await.unwrap_err();
    std::assert_matches!(err, PlatformWalletError::TokenConfigurationUnavailable { token_id: t, .. } if t == token_id(),
        "got {err:?}");
    assert_nothing_held(&store, &[funded]).await;
}

#[tokio::test]
async fn should_report_whether_a_token_can_be_bought_from_the_shielded_pool() {
    let contract_id = Identifier::from(CONTRACT_ID);
    for (sdk, expected) in [
        (
            pool_sdk().await,
            ShieldedTokenPurchaseAvailability::Available,
        ),
        (
            sdk_with(PlatformVersion::latest(), Some(token_contract(false)), None).await,
            ShieldedTokenPurchaseAvailability::NoShieldedPool,
        ),
        (
            sdk_with(PlatformVersion::latest(), None, None).await,
            ShieldedTokenPurchaseAvailability::ConfigurationUnreadable,
        ),
    ] {
        assert_eq!(
            token_shielded_purchase_availability(&sdk, contract_id, 0).await,
            expected
        );
    }
    // No token at the position: unreadable, not "no pool".
    assert_eq!(
        token_shielded_purchase_availability(&pool_sdk().await, contract_id, 1).await,
        ShieldedTokenPurchaseAvailability::ConfigurationUnreadable
    );
}

/// A placeholder type 28 transition for a settlement test: only its
/// bytes are saved.
fn placeholder_purchase() -> StateTransition {
    let action = SerializedAction {
        nullifier: [1; 32],
        rk: [2; 32],
        cmx: [3; 32],
        encrypted_note: vec![4; 216],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    };
    StateTransition::TokenPurchaseFromShieldedPool(TokenPurchaseFromShieldedPoolTransition::V0(
        TokenPurchaseFromShieldedPoolTransitionV0 {
            data_contract_id: Identifier::from(CONTRACT_ID),
            token_contract_position: 0,
            token_id: token_id(),
            token_count: 10,
            total_agreed_price: 1_000,
            token_actions: vec![action.clone(), action.clone()],
            token_anchor: [7; 32],
            token_proof: vec![8; 64],
            token_binding_signature: [9; 64],
            fee_actions: vec![action.clone(), action],
            fee_anchor: [7; 32],
            fee_proof: vec![8; 64],
            fee_binding_signature: [9; 64],
            credit_amount: 2_000,
        },
    ))
}

fn pending_purchase_entry(spent: &ShieldedNote) -> ShieldedActivityEntry {
    ShieldedActivityEntry {
        id: [0xE1; 32],
        kind: ShieldedActivityKind::TokenPurchase,
        direction: ShieldedDirection::Out,
        amount: 1_000,
        fee: Some(1_000),
        counterparty: Some(token_id().to_vec()),
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Pending,
        created_at_ms: 1,
        min_note_position: None,
        note_cmxs: vec![[0xC1; 32]],
        spent_nullifiers: vec![spent.nullifier],
    }
}

#[tokio::test]
async fn should_keep_a_purchase_pending_when_platform_answers_with_the_pool_balance() {
    let funded = note(1_000_000_000_000, 0);
    let store = store_with(std::slice::from_ref(&funded)).await;
    let entry = pending_purchase_entry(&funded);

    let outcome = purchase_token_with_outcome(
        &store,
        WALLET_ID,
        subwallet(),
        std::slice::from_ref(&funded),
        entry.clone(),
        placeholder_purchase(),
        token_id(),
        Ok(StateTransitionProofResult::VerifiedTokenShieldedPoolBalance(token_id(), 5_000)),
    )
    .await
    .unwrap();
    assert_eq!(outcome, ShieldedTokenPurchaseOutcome::Submitted);

    let store = store.read().await;
    let row = store
        .get_activity_by_entry_id(subwallet(), &entry.id)
        .unwrap()
        .unwrap();
    assert_eq!(row.status, ShieldedActivityStatus::Pending);
    let notes = store.get_all_notes(subwallet()).unwrap();
    assert!(notes.iter().all(|note| !note.is_spent));
    assert!(store
        .get_unspent_notes(subwallet())
        .expect("notes")
        .is_empty());
    let records = store.pending_redrives(subwallet()).unwrap();
    assert_eq!(
        records.iter().map(|r| r.activity_id).collect::<Vec<_>>(),
        vec![entry.id]
    );
}

#[tokio::test]
async fn should_keep_an_unconfirmed_purchase_pending_and_report_it() {
    let funded = note(1_000_000_000_000, 0);
    let store = store_with(std::slice::from_ref(&funded)).await;
    let entry = pending_purchase_entry(&funded);

    let err = purchase_token_with_outcome(
        &store,
        WALLET_ID,
        subwallet(),
        std::slice::from_ref(&funded),
        entry.clone(),
        placeholder_purchase(),
        token_id(),
        Err(SpendFailure::from(
            PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: TOKEN_PURCHASE_OPERATION,
                reason: "the result wait timed out".to_string(),
            },
        )),
    )
    .await
    .unwrap_err();
    std::assert_matches!(
        err,
        PlatformWalletError::ShieldedSpendUnconfirmed { .. },
        "got {err:?}"
    );
    let store = store.read().await;
    assert_eq!(
        store
            .get_activity_by_entry_id(subwallet(), &entry.id)
            .expect("the row reads")
            .expect("the row")
            .status,
        ShieldedActivityStatus::Pending
    );
    assert!(store
        .get_unspent_notes(subwallet())
        .expect("notes")
        .is_empty());
    assert_eq!(
        store.pending_redrives(subwallet()).expect("records").len(),
        1
    );
}
