use std::collections::BTreeMap;
use std::sync::Mutex;

use dash_sdk::SdkBuilder;
use dashcore::Network;
use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
use dpp::data_contract::associated_token::token_configuration::v1::TokenConfigurationV1;
use dpp::data_contract::config::DataContractConfig;
use dpp::data_contract::v1::DataContractV1;
use dpp::data_contract::{DataContract, TokenConfiguration};
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::shielded::SerializedAction;
use dpp::state_transition::batch_transition::batched_transition::token_direct_purchase_to_pool_transition::{
    TokenDirectPurchaseToPoolTransition, TokenDirectPurchaseToPoolTransitionV0,
};
use dpp::state_transition::batch_transition::batched_transition::token_shield_transition::{
    TokenShieldTransition, TokenShieldTransitionV0,
};
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition, TokenTransition,
};
use dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
use dpp::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use dpp::ProtocolError;

use grovedb_commitment_tree::ProvingKey;
use simple_signer::signer::SimpleSigner;

use super::*;
use crate::broadcast_outcome::test_sdks::{sdk_refusing_connections, sdk_without_addresses};
use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
use crate::wallet::identity::network::{
    wallet_with_signing_keys_on, MismatchedStoredKeys, FIXTURE_WALLET_SEED,
};
use crate::wallet::shielded::token_pool::{create_tables, purge_all, purge_wallet};
use crate::wallet::shielded::viewing_key_bind_tests::{coordinator_at, CapturingPersistence};
use crate::wallet::shielded::CachedOrchardProver;
use crate::wallet::shielded::OrchardKeySet;
use crate::PaymentDelivery;

const WALLET: WalletId = [0x11; 32];
const IDENTITY: [u8; 32] = [0x71; 32];
const CONTRACT: [u8; 32] = [0x44; 32];
/// The height the mock SDK proves its answers at.
const PROOF_HEIGHT: u64 = 500;

/// An in-memory connection with the token pool tables.
struct TestTables(Mutex<Connection>);

impl TestTables {
    fn new() -> RwLock<Self> {
        let conn = Connection::open_in_memory().expect("open in-memory sqlite");
        create_tables(&conn).expect("create tables");
        RwLock::new(Self(Mutex::new(conn)))
    }
}

impl TokenPoolConnection for TestTables {
    fn with_token_pool_conn<T>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T, PlatformWalletError>,
    ) -> Result<T, PlatformWalletError> {
        f(&mut self.0.lock().expect("test connection"))
    }
}

fn depositor() -> TokenPoolDepositor {
    TokenPoolDepositor {
        wallet_id: WALLET,
        identity_id: Identifier::from(IDENTITY),
        data_contract_id: Identifier::from(CONTRACT),
        token_contract_position: 0,
    }
}

/// Run `f` on the test connection.
async fn on<T>(
    store: &RwLock<TestTables>,
    f: impl FnOnce(&mut Connection) -> Result<T, PlatformWalletError>,
) -> T {
    store
        .read()
        .await
        .with_token_pool_conn(f)
        .expect("a store call")
}

/// The nonces the depositor still has deposits written down on.
async fn recorded_nonces(store: &RwLock<TestTables>, depositor: TokenPoolDepositor) -> Vec<u64> {
    on(store, |conn| pending_deposits(conn, &depositor))
        .await
        .consumed_heights
        .into_keys()
        .collect()
}

/// Make the scan of the depositor's pool hold `leaves` and report `count` notes proved at
/// `height`.
async fn scanned(store: &RwLock<TestTables>, leaves: &[[u8; 32]], count: u64, height: u64) {
    let token = depositor().token_id();
    on(store, |conn| {
        for (position, cmx) in leaves.iter().enumerate() {
            conn.execute(
                "INSERT INTO shielded_token_pool_leaves (token_id, position, cmx) \
                 VALUES (?1, ?2, ?3)",
                params![token.as_slice(), position as i64, cmx.as_slice()],
            )
            .map_err(storage("test leaf"))?;
        }
        conn.execute(
            "INSERT INTO shielded_token_pool_scans (token_id, pool_note_count, scanned_height) \
             VALUES (?1, ?2, ?3)",
            params![token.as_slice(), count as i64, height as i64],
        )
        .map_err(storage("test scan"))?;
        Ok(())
    })
    .await;
}

/// A contract holding one token at position 0, with or without a shielded pool.
fn token_contract(has_shielded_pool: bool) -> DataContract {
    let platform_version = PlatformVersion::latest();
    DataContract::V1(DataContractV1 {
        id: Identifier::from(CONTRACT),
        version: 1,
        owner_id: Identifier::from([0x45; 32]),
        document_types: BTreeMap::new(),
        config: DataContractConfig::default_for_version(platform_version)
            .expect("a contract config"),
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

/// A mock SDK pinned at `version` that answers the token's contract with `contract` (none:
/// the fetch fails), the identity's credits with `credits` (none: proved to have no balance)
/// and its identity contract nonce word with `nonce` when given, all proved at
/// [`PROOF_HEIGHT`].
async fn sdk_with(
    version: &'static PlatformVersion,
    contract: Option<DataContract>,
    credits: Option<Credits>,
    nonce: Option<IdentityNonce>,
) -> Arc<dash_sdk::Sdk> {
    let mut sdk = SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(version)
        .build()
        .expect("mock sdk");
    sdk.mock().set_response_height(PROOF_HEIGHT);
    if let Some(contract) = contract {
        sdk.mock()
            .expect_fetch(Identifier::from(CONTRACT), Some(contract))
            .await
            .expect("contract expectation");
    }
    sdk.mock()
        .expect_fetch::<IdentityBalance, Identifier>(Identifier::from(IDENTITY), credits)
        .await
        .expect("balance expectation");
    if let Some(nonce) = nonce {
        sdk.mock()
            .expect_fetch(
                (Identifier::from(IDENTITY), Identifier::from(CONTRACT)),
                Some(IdentityContractNonceFetcher(nonce)),
            )
            .await
            .expect("nonce expectation");
    }
    Arc::new(sdk)
}

/// The two actions of a deposit's bundle as the builder shapes it, the first carrying `cmx`.
fn deposit_actions(cmx: [u8; 32]) -> Vec<SerializedAction> {
    let action = |cmx| SerializedAction {
        nullifier: [1; 32],
        rk: [2; 32],
        cmx,
        encrypted_note: vec![4; 216],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    };
    vec![action(cmx), action([0xEE; 32])]
}

/// The base of a token transition of the depositor's on `nonce`.
fn token_base(nonce: IdentityNonce) -> TokenBaseTransition {
    let depositor = depositor();
    TokenBaseTransition::V0(TokenBaseTransitionV0 {
        identity_contract_nonce: nonce,
        token_contract_position: depositor.token_contract_position,
        data_contract_id: depositor.data_contract_id,
        token_id: depositor.token_id(),
        using_group_info: None,
    })
}

/// A batch of the depositor's carrying `transition` alone, with nothing signed.
fn batch_of(transition: TokenTransition) -> BatchTransition {
    BatchTransition::V1(BatchTransitionV1 {
        owner_id: depositor().identity_id,
        transitions: vec![BatchedTransition::Token(transition)],
        ..Default::default()
    })
}

/// A shield batch as the builder shapes it (one token transition, a bundle of two actions),
/// with nothing proved or signed.
fn shield_batch(cmx: [u8; 32], nonce: IdentityNonce) -> BatchTransition {
    batch_of(TokenTransition::Shield(TokenShieldTransition::V0(
        TokenShieldTransitionV0 {
            base: token_base(nonce),
            amount: 10,
            actions: deposit_actions(cmx),
            anchor: [0; 32],
            proof: vec![],
            binding_signature: [0; 64],
        },
    )))
}

/// A direct purchase into the pool as the builder shapes it, with nothing proved or signed.
fn purchase_batch(cmx: [u8; 32], nonce: IdentityNonce) -> BatchTransition {
    batch_of(TokenTransition::DirectPurchaseToPool(
        TokenDirectPurchaseToPoolTransition::V0(TokenDirectPurchaseToPoolTransitionV0 {
            base: token_base(nonce),
            token_count: 10,
            total_agreed_price: 1_000,
            actions: deposit_actions(cmx),
            anchor: [0; 32],
            proof: vec![],
            binding_signature: [0; 64],
        }),
    ))
}

/// A prover the refused purchases here never reach.
struct UnreachableProver;

impl OrchardProver for UnreachableProver {
    fn proving_key(&self) -> &ProvingKey {
        panic!("nothing is proved")
    }
}

/// A key of the kind an identity signs its token transitions with. The refusals here come
/// before anything is signed.
fn authentication_key() -> IdentityPublicKey {
    IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 1,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::CRITICAL,
        contract_bounds: None,
        key_type: KeyType::ECDSA_SECP256K1,
        read_only: false,
        data: BinaryData::new(vec![2; 33]),
        disabled_at: None,
    })
}

/// A deposit that pays its fee only, refused before its build
/// ([`refused_deposit_paying`]).
async fn refused_deposit(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<TestTables>,
) -> PlatformWalletError {
    refused_deposit_paying(sdk, store, 0).await
}

/// A deposit paying `principal` credits besides its fee, refused before its build: the
/// refusal as the operation reported it.
async fn refused_deposit_paying(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<TestTables>,
    principal: Credits,
) -> PlatformWalletError {
    let error = submit_identity_signed_token_pool_deposit(
        sdk,
        store,
        &depositor(),
        principal,
        TOKEN_SHIELD_OPERATION,
        |_| async { panic!("nothing is built") },
    )
    .await
    .expect_err("refused before the build");
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::NotSent,
        "a refusal before the build sent nothing: {error:?}"
    );
    match error {
        PlatformWalletError::RefusedBeforeDispatch { source } => *source,
        other => other,
    }
}

#[tokio::test]
async fn should_refuse_a_deposit_before_token_pools_are_active() {
    let v13 = PlatformVersion::get(TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION - 1)
        .expect("the version before activation");
    let sdk = sdk_with(v13, Some(token_contract(true)), Some(u64::MAX), Some(3)).await;
    let store = TestTables::new();

    let error = refused_deposit(&sdk, &store).await;

    assert!(
        matches!(
            error,
            PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive {
                required: TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
                ..
            })
        ),
        "got {error:?}"
    );
}

#[tokio::test]
async fn should_refuse_a_token_without_a_pool_without_watching_it() {
    let store = TestTables::new();
    let no_pool = sdk_with(
        PlatformVersion::latest(),
        Some(token_contract(false)),
        Some(u64::MAX),
        Some(3),
    )
    .await;
    let error = refused_deposit(&no_pool, &store).await;
    assert!(
        matches!(error, PlatformWalletError::TokenShieldedPoolDisabled { .. }),
        "got {error:?}"
    );

    let unreadable = sdk_with(PlatformVersion::latest(), None, Some(u64::MAX), Some(3)).await;
    let error = refused_deposit(&unreadable, &store).await;
    assert!(
        matches!(
            error,
            PlatformWalletError::TokenConfigurationUnavailable { .. }
        ),
        "got {error:?}"
    );

    let watched: i64 = on(&store, |conn| {
        conn.query_row(
            "SELECT COUNT(*) FROM shielded_token_pool_watches",
            [],
            |row| row.get(0),
        )
        .map_err(storage("test watches"))
    })
    .await;
    assert_eq!(watched, 0, "a token without a pool is not watched");
}

#[tokio::test]
async fn should_refuse_an_identity_short_of_the_floor_or_without_a_balance() {
    let version = PlatformVersion::latest();
    let floor = deposit_credit_floor(version).expect("a floor");
    let store = TestTables::new();

    let short = sdk_with(
        version,
        Some(token_contract(true)),
        Some(floor - 1),
        Some(3),
    )
    .await;
    let error = refused_deposit(&short, &store).await;
    assert!(
        matches!(
            error,
            PlatformWalletError::InsufficientIdentityCredits { required, available, .. }
                if required == floor && available == floor - 1
        ),
        "got {error:?}"
    );

    let no_balance = sdk_with(version, Some(token_contract(true)), None, Some(3)).await;
    let error = refused_deposit(&no_balance, &store).await;
    assert!(
        matches!(error, PlatformWalletError::IdentityBalanceUnavailable(id) if id == IDENTITY),
        "got {error:?}"
    );
}

#[tokio::test]
async fn should_build_on_the_next_nonce_when_the_identity_holds_the_floor() {
    let version = PlatformVersion::latest();
    let floor = deposit_credit_floor(version).expect("a floor");
    let sdk = sdk_with(version, Some(token_contract(true)), Some(floor), Some(3)).await;
    let store = TestTables::new();

    let nonce = prepare_deposit(&sdk, &store, &depositor(), 0)
        .await
        .expect("the floor is enough");

    assert_eq!(nonce, 4, "the nonce after the one Platform holds");
    let watched: i64 = on(&store, |conn| {
        conn.query_row(
            "SELECT COUNT(*) FROM shielded_token_pool_watches WHERE wallet_id = ?1",
            params![WALLET.as_slice()],
            |row| row.get(0),
        )
        .map_err(storage("test watches"))
    })
    .await;
    assert_eq!(watched, 1, "the wallet watches the pool it deposits into");
}

/// A purchase pays its agreed price besides the fee, so the identity has to hold both before
/// anything is proved: one credit short is refused with the whole figure and nothing
/// recorded, and the exact sum goes on to the build.
#[tokio::test]
async fn should_hold_a_purchase_to_its_agreed_price_on_top_of_the_floor() {
    const AGREED_PRICE: Credits = 30_000_000;
    let version = PlatformVersion::latest();
    let required = deposit_credit_floor(version).expect("a floor") + AGREED_PRICE;
    let store = TestTables::new();

    let short = sdk_with(
        version,
        Some(token_contract(true)),
        Some(required - 1),
        Some(3),
    )
    .await;
    let error = refused_deposit_paying(&short, &store, AGREED_PRICE).await;
    assert!(
        matches!(
            error,
            PlatformWalletError::InsufficientIdentityCredits { required: asked, available, .. }
                if asked == required && available == required - 1
        ),
        "got {error:?}"
    );
    assert!(recorded_nonces(&store, depositor()).await.is_empty());

    let enough = sdk_with(version, Some(token_contract(true)), Some(required), Some(3)).await;
    let nonce = prepare_deposit(&enough, &store, &depositor(), AGREED_PRICE)
        .await
        .expect("the price and the floor are held");
    assert_eq!(nonce, 4);
}

/// The purchase itself hands its agreed price to the credit check, not its count and not the
/// shield's nothing: a buyer one credit short of the floor plus the agreed price is refused
/// as not sent, before a proof is built or a signature asked for.
#[tokio::test]
async fn should_refuse_a_purchase_one_credit_short_of_its_agreed_price_before_proving() {
    const TOKEN_COUNT: TokenAmount = 7;
    const AGREED_PRICE: Credits = 30_000_000;
    let version = PlatformVersion::latest();
    let required = deposit_credit_floor(version).expect("a floor") + AGREED_PRICE;
    let sdk = sdk_with(
        version,
        Some(token_contract(true)),
        Some(required - 1),
        Some(3),
    )
    .await;
    let store = TestTables::new();
    let keys = OrchardKeySet::from_seed(&[0x21; 64], Network::Testnet, 0)
        .expect("derive keys")
        .viewing_keys();

    let error = token_direct_purchase_to_pool_from_identity(
        &sdk,
        &store,
        &depositor(),
        &keys,
        authentication_key(),
        || async { panic!("nothing is signed, so no other key is chosen") },
        TOKEN_COUNT,
        AGREED_PRICE,
        &SigningAttempts::new(&SimpleSigner::default()),
        &UnreachableProver,
    )
    .await
    .expect_err("one credit short");

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(
        matches!(
            &error,
            PlatformWalletError::RefusedBeforeDispatch { source }
                if matches!(
                    **source,
                    PlatformWalletError::InsufficientIdentityCredits { required: asked, available, .. }
                        if asked == required && available == required - 1
                )
        ),
        "got {error:?}"
    );
    assert!(recorded_nonces(&store, depositor()).await.is_empty());
}

/// The floor is consensus's own: the batch rule refuses one credit below it and admits it.
#[test]
fn should_ask_for_the_credits_the_batch_rule_asks_for() {
    let version = PlatformVersion::latest();
    let floor = deposit_credit_floor(version).expect("a floor");
    let batch = shield_batch([7; 32], 1);

    let short = batch
        .validate_estimated_fee_with_shielded_compute(floor - 1, version)
        .expect("the rule runs");
    let enough = batch
        .validate_estimated_fee_with_shielded_compute(floor, version)
        .expect("the rule runs");

    assert!(!short.is_valid(), "one credit short is refused");
    assert!(enough.is_valid(), "{:?}", enough.errors);
}

#[test]
fn should_reuse_the_nonce_of_a_deposit_that_may_still_execute() {
    let open = BTreeMap::from([(7, None)]);

    // Platform holds 6, or nothing yet: 7 is still to come.
    for proven in [Some(6), None] {
        let verdict = judge_open_deposits(&open, Some(1_000), proven, PROOF_HEIGHT);
        assert_eq!(verdict.nonce, Some(DepositNonce::Reuse(7)));
        assert!(verdict.settled.is_empty() && verdict.newly_consumed.is_empty());
    }
}

#[test]
fn should_wait_for_the_scan_to_cover_the_height_a_nonce_was_used_at() {
    // Platform holds 7: it was used at or before the proof's height.
    let first_seen = judge_open_deposits(&BTreeMap::from([(7, None)]), Some(499), Some(7), 500);
    assert_eq!(first_seen.nonce, None);
    assert_eq!(first_seen.newly_consumed, vec![7]);
    assert!(first_seen.settled.is_empty());

    // No scan at all waits too, and a height already kept is not stamped again.
    let unscanned = judge_open_deposits(&BTreeMap::from([(7, Some(500))]), None, Some(9), 900);
    assert_eq!(unscanned.nonce, None);
    assert!(unscanned.newly_consumed.is_empty() && unscanned.settled.is_empty());
}

#[test]
fn should_not_reuse_a_nonce_already_kept_as_used_when_an_older_proof_shows_it_free() {
    // 7 was proved used at 500. A node one block behind now proves the word still at 6.
    let behind = judge_open_deposits(&BTreeMap::from([(7, Some(500))]), Some(499), Some(6), 499);
    assert_eq!(behind.nonce, None, "the scan has not covered 500 yet");
    assert!(behind.settled.is_empty() && behind.newly_consumed.is_empty());

    // The kept height still settles it once the scan covers it, whatever the proof shows.
    let covered = judge_open_deposits(&BTreeMap::from([(7, Some(500))]), Some(500), Some(6), 499);
    assert_eq!(covered.settled, vec![7]);
    assert_eq!(covered.nonce, Some(DepositNonce::Fresh));
}

#[test]
fn should_settle_a_used_nonce_once_the_scan_covers_its_height() {
    // Judged against the height first kept, not the later proof's: the scan need not catch
    // up with every new block.
    let verdict = judge_open_deposits(&BTreeMap::from([(7, Some(500))]), Some(500), Some(9), 900);

    assert_eq!(verdict.settled, vec![7]);
    assert_eq!(verdict.nonce, Some(DepositNonce::Fresh));
}

#[test]
fn should_refuse_while_more_than_one_nonce_is_open() {
    let open = BTreeMap::from([(7, None), (8, None)]);

    let verdict = judge_open_deposits(&open, Some(1_000), Some(6), PROOF_HEIGHT);

    assert_eq!(verdict.nonce, None);
}

#[tokio::test]
async fn should_drop_a_landed_deposit_without_asking_the_network() {
    let store = TestTables::new();
    let depositor = depositor();
    on(&store, |conn| {
        record_deposit(conn, &depositor, 7, [0xA1; 32])?;
        // A retry built on the same nonce: only one of the two can land.
        record_deposit(conn, &depositor, 7, [0xA2; 32])
    })
    .await;
    scanned(&store, &[[0xA2; 32]], 1, 400).await;
    // No expectation at all: any read would fail.
    let sdk = sdk_with(PlatformVersion::latest(), None, None, None).await;

    let nonce = settle_pending_deposits(&sdk, &store, &depositor)
        .await
        .expect("settled from the scan alone");

    assert_eq!(nonce, DepositNonce::Fresh);
    assert!(recorded_nonces(&store, depositor).await.is_empty());
}

#[tokio::test]
async fn should_build_on_the_open_nonce_then_refuse_once_it_is_used() {
    let version = PlatformVersion::latest();
    let floor = deposit_credit_floor(version).expect("a floor");
    let depositor = depositor();
    let store = TestTables::new();
    on(&store, |conn| {
        record_deposit(conn, &depositor, 7, [0xA1; 32])
    })
    .await;

    let unused = sdk_with(version, Some(token_contract(true)), Some(floor), Some(6)).await;
    let nonce = prepare_deposit(&unused, &store, &depositor, 0)
        .await
        .expect("the earlier deposit may still execute");
    assert_eq!(nonce, 7, "the same nonce: at most one of the two lands");

    let used = sdk_with(version, Some(token_contract(true)), Some(floor), Some(7)).await;
    let error = refused_deposit(&used, &store).await;
    assert!(
        matches!(
            error,
            PlatformWalletError::ShieldedIdentityDebitPending { identity_id }
                if identity_id == IDENTITY
        ),
        "got {error:?}"
    );
    let pending = on(&store, |conn| pending_deposits(conn, &depositor)).await;
    assert_eq!(
        pending.consumed_heights,
        BTreeMap::from([(7, Some(PROOF_HEIGHT))]),
        "the height that showed the nonce used is kept"
    );

    // The scan reaches that height without the commitment: the deposit never landed.
    scanned(&store, &[[0xB0; 32]], 1, PROOF_HEIGHT).await;
    let nonce = prepare_deposit(&used, &store, &depositor, 0)
        .await
        .expect("settled by the scan");
    assert_eq!(nonce, 8);
    assert!(recorded_nonces(&store, depositor).await.is_empty());
}

#[tokio::test]
async fn should_count_the_scan_as_covering_only_with_every_leaf() {
    let store = TestTables::new();
    let depositor = depositor();
    // A page proved two notes at height 400, and the scan holds one of them.
    scanned(&store, &[[0xB0; 32]], 2, 400).await;

    let pending = on(&store, |conn| pending_deposits(conn, &depositor)).await;

    assert_eq!(pending.covered_through, None);
}

#[tokio::test]
async fn should_keep_deposits_through_a_clear_and_drop_them_with_the_wallet() {
    let store = TestTables::new();
    let depositor = depositor();
    let other_identity = TokenPoolDepositor {
        identity_id: Identifier::from([0x72; 32]),
        ..depositor
    };
    let other_token = TokenPoolDepositor {
        token_contract_position: 1,
        ..depositor
    };
    on(&store, |conn| {
        record_deposit(conn, &depositor, 7, [0xA1; 32])
    })
    .await;

    assert!(recorded_nonces(&store, other_identity).await.is_empty());
    assert!(recorded_nonces(&store, other_token).await.is_empty());

    on(&store, |conn| {
        purge_all(conn).map_err(storage("test clear"))
    })
    .await;
    assert_eq!(recorded_nonces(&store, depositor).await, vec![7]);

    on(&store, |conn| {
        purge_wallet(conn, WALLET).map_err(storage("test removal"))
    })
    .await;
    assert!(recorded_nonces(&store, depositor).await.is_empty());
}

#[tokio::test]
async fn should_take_back_the_record_of_a_deposit_that_was_never_delivered() {
    let store = TestTables::new();
    let depositor = depositor();
    let transition = StateTransition::Batch(shield_batch([0xA1; 32], 7));

    let error = dispatch_recorded_deposit(
        &Arc::new(sdk_without_addresses()),
        &store,
        &depositor,
        7,
        &transition,
        TOKEN_SHIELD_OPERATION,
    )
    .await
    .expect_err("nothing to send it to");

    assert!(
        matches!(error, PlatformWalletError::ShieldedBroadcastFailed(_)),
        "got {error:?}"
    );
    assert!(recorded_nonces(&store, depositor).await.is_empty());
}

#[tokio::test]
async fn should_keep_the_record_of_a_deposit_whose_outcome_is_unknown() {
    let store = TestTables::new();
    let depositor = depositor();
    let transition = StateTransition::Batch(shield_batch([0xA1; 32], 7));
    let (refusing, _port) = sdk_refusing_connections();

    let error = dispatch_recorded_deposit(
        &Arc::new(refusing),
        &store,
        &depositor,
        7,
        &transition,
        TOKEN_SHIELD_OPERATION,
    )
    .await
    .expect_err("no node answers");

    assert!(
        matches!(
            error,
            PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: TOKEN_SHIELD_OPERATION,
                ..
            }
        ),
        "got {error:?}"
    );
    assert_eq!(recorded_nonces(&store, depositor).await, vec![7]);
}

/// A purchase into the pool is recorded as any deposit is, by the first note commitment of
/// its bundle, and the record stays while nothing shows what became of it.
#[tokio::test]
async fn should_record_a_purchase_by_its_note_commitment_while_its_outcome_is_unknown() {
    let store = TestTables::new();
    let depositor = depositor();
    let transition = StateTransition::Batch(purchase_batch([0xC1; 32], 9));
    assert_eq!(deposit_commitment(&transition), Some([0xC1; 32]));
    let (refusing, _port) = sdk_refusing_connections();

    let error = dispatch_recorded_deposit(
        &Arc::new(refusing),
        &store,
        &depositor,
        9,
        &transition,
        TOKEN_PURCHASE_TO_POOL_OPERATION,
    )
    .await
    .expect_err("no node answers");

    assert!(
        matches!(
            error,
            PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: TOKEN_PURCHASE_TO_POOL_OPERATION,
                ..
            }
        ),
        "got {error:?}"
    );
    assert_eq!(recorded_nonces(&store, depositor).await, vec![9]);
    let pending = on(&store, |conn| pending_deposits(conn, &depositor)).await;
    assert!(pending.landed.is_empty());

    // The scan finds the commitment: the purchase landed.
    scanned(&store, &[[0xC1; 32]], 1, 400).await;
    let pending = on(&store, |conn| pending_deposits(conn, &depositor)).await;
    assert_eq!(pending.landed, BTreeSet::from([9]));
}

/// The proof of a purchase into the pool is the pool's total balance, whatever it reads: the
/// token is what the wallet can check. Another token's pool, or the proof of another kind of
/// transition, leaves the purchase unconfirmed.
#[test]
fn should_take_only_the_pool_of_the_bought_token_as_a_purchase_proof() {
    let token = depositor().token_id();
    let own_pool = StateTransitionProofResult::VerifiedTokenShieldedPoolBalance(token, 0);
    expect_pool_balance_proof(&own_pool, token, TOKEN_PURCHASE_TO_POOL_OPERATION)
        .expect("the bought token's pool");

    for other in [
        StateTransitionProofResult::VerifiedTokenShieldedPoolBalance(
            Identifier::from([0x99; 32]),
            10,
        ),
        StateTransitionProofResult::VerifiedTokenBalance(Identifier::from(IDENTITY), 10),
    ] {
        let error = expect_pool_balance_proof(&other, token, TOKEN_PURCHASE_TO_POOL_OPERATION)
            .expect_err("not the bought token's pool");
        assert!(
            matches!(
                error,
                PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation: TOKEN_PURCHASE_TO_POOL_OPERATION,
                    ..
                }
            ),
            "got {error:?}"
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    }
}

/// A purchase into the pool from the default identity of a wallet whose identity holds the
/// eligible keys 1 and 2, signed through `signer` with a real prover on a mock SDK that answers
/// the contract, the buyer's credits and its nonce (3) but no result wait. Returns the
/// purchase's error and the nonce of every deposit row written down for the buyer, one per row.
async fn purchase_into_pool_signed_by(
    signer: &MismatchedStoredKeys,
) -> (PlatformWalletError, Vec<u64>) {
    let buyer = Identifier::default();
    let mut sdk = SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(PlatformVersion::latest())
        .build()
        .expect("mock sdk");
    sdk.mock().set_response_height(PROOF_HEIGHT);
    sdk.mock()
        .expect_fetch(Identifier::from(CONTRACT), Some(token_contract(true)))
        .await
        .expect("contract expectation");
    sdk.mock()
        .expect_fetch::<IdentityBalance, Identifier>(buyer, Some(u64::MAX))
        .await
        .expect("balance expectation");
    sdk.mock()
        .expect_fetch(
            (buyer, Identifier::from(CONTRACT)),
            Some(IdentityContractNonceFetcher(3)),
        )
        .await
        .expect("nonce expectation");
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(CapturingPersistence::default())).await;
    let dir = tempfile::tempdir().expect("temp dir");
    let coordinator = coordinator_at(dir.path());
    wallet
        .bind_shielded(&FIXTURE_WALLET_SEED, &[0], &coordinator)
        .await
        .expect("bound");

    let error = wallet
        .shielded_token_purchase_to_pool_from_identity(
            &coordinator,
            0,
            &buyer,
            &Identifier::from(CONTRACT),
            0,
            7,
            30_000_000,
            signer,
            &CachedOrchardProver,
        )
        .await
        .expect_err("the mock answers no result wait");

    let rows = coordinator
        .store()
        .read()
        .await
        .with_token_pool_conn(|conn| {
            let mut statement = conn
                .prepare(
                    "SELECT nonce FROM shielded_token_pool_deposits \
                     WHERE wallet_id = ?1 AND identity_id = ?2",
                )
                .map_err(storage("test deposits"))?;
            let rows = statement
                .query_map(
                    params![wallet.wallet_id().as_slice(), buyer.as_slice()],
                    |row| row.get::<_, i64>(0),
                )
                .map_err(storage("test deposits"))?;
            rows.map(|nonce| {
                from_sql_u64(nonce.map_err(storage("test deposits"))?, "deposit nonce")
            })
            .collect()
        })
        .expect("read deposits");
    (error, rows)
}

/// A buyer whose preferred key passes the signer's availability check but fails when asked to
/// sign buys with its next eligible key: the first key produced no signature, so nothing was
/// written down or sent with it. The purchase signed with the second is written down once, on
/// the nonce after the one Platform holds, and sent: the mock answers no result wait, so its
/// outcome is unknown.
#[tokio::test]
async fn should_buy_into_the_pool_with_the_next_key_when_the_first_cannot_sign() {
    let signer = MismatchedStoredKeys::new(&[1]);

    let (error, rows) = purchase_into_pool_signed_by(&signer).await;

    assert_eq!(signer.asked(), vec![1, 2], "{error:?}");
    assert!(
        matches!(
            error,
            PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: TOKEN_PURCHASE_TO_POOL_OPERATION,
                ..
            }
        ),
        "got {error:?}"
    );
    assert_eq!(rows, vec![4], "one deposit row, on nonce 4");
}

/// When the signer refuses every eligible key at signing, the purchase ends in its
/// key-unavailable error, as not sent: no key produced a signature, so nothing was written
/// down or broadcast.
#[tokio::test]
async fn should_end_a_pool_purchase_unsent_when_no_key_can_sign() {
    let signer = MismatchedStoredKeys::new(&[1, 2]);

    let (error, rows) = purchase_into_pool_signed_by(&signer).await;

    assert_eq!(signer.asked(), vec![1, 2], "{error:?}");
    assert!(
        matches!(
            &error,
            PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(message)))
                if message.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX)
        ),
        "got {error:?}"
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(rows.is_empty(), "nothing written down: {rows:?}");
}
