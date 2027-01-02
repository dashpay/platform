use crate::test_support::prelude::*;
use std::sync::Mutex;

use dash_sdk::SdkBuilder;
use dpp::{
    consensus::{state::token::TokenDirectPurchaseUserPriceTooLow, ConsensusError},
    data_contract::{
        associated_token::{
            token_configuration::{v0::TokenConfigurationV0, v1::TokenConfigurationV1},
            token_distribution_rules::accessors::v0::TokenDistributionRulesV0Setters,
        },
        change_control_rules::{
            authorized_action_takers::AuthorizedActionTakers, v0::ChangeControlRulesV0,
            ChangeControlRules,
        },
        config::DataContractConfig,
        group::{v0::GroupV0, Group},
        v1::DataContractV1,
        DataContract, GroupContractPosition, TokenConfiguration,
    },
    group::group_action_status::GroupActionStatus,
    shielded::SerializedAction,
    state_transition::batch_transition::{
        batched_transition::{
            token_burn_from_pool_transition::{
                TokenBurnFromPoolTransition, TokenBurnFromPoolTransitionV0,
            },
            token_direct_purchase_to_pool_transition::{
                TokenDirectPurchaseToPoolTransition, TokenDirectPurchaseToPoolTransitionV0,
            },
            token_mint_to_pool_transition::{
                TokenMintToPoolTransition, TokenMintToPoolTransitionV0,
            },
            token_shield_transition::{TokenShieldTransition, TokenShieldTransitionV0},
            token_unshield_transition::{TokenUnshieldTransition, TokenUnshieldTransitionV0},
            BatchedTransition, TokenTransition,
        },
        token_base_transition::{v0::TokenBaseTransitionV0, TokenBaseTransition},
        BatchTransition, BatchTransitionV1,
    },
};

use grovedb_commitment_tree::ProvingKey;
use simple_signer::signer::SimpleSigner;

use super::*;
use crate::write_evidence::test_waits::full_wait;
use crate::write_evidence::WriteStep;
use crate::{
    broadcast_outcome::test_sdks::{sdk_refusing, sdk_refusing_connections, sdk_without_addresses},
    wallet::shielded::token_pool::{create_tables, purge_wallet, restart_scans},
    PaymentDelivery,
};

pub(in crate::wallet::shielded) const WALLET: WalletId = [0x11; 32];
pub(in crate::wallet::shielded) const IDENTITY: [u8; 32] = [0x71; 32];
pub(in crate::wallet::shielded) const CONTRACT: [u8; 32] = [0x44; 32];
pub(in crate::wallet::shielded) const PROOF_HEIGHT: u64 = 500;
pub(in crate::wallet::shielded) const KEY_TYPE: KeyType = KeyType::ECDSA_SECP256K1;

/// An in-memory connection with the token pool tables.
pub(in crate::wallet::shielded) struct TestTables(Mutex<Connection>);

impl TestTables {
    pub(in crate::wallet::shielded) fn new() -> RwLock<Self> {
        let conn = Connection::open_in_memory().unwrap();
        create_tables(&conn).unwrap();
        RwLock::new(Self(Mutex::new(conn)))
    }
}

impl TokenPoolConnection for TestTables {
    fn with_token_pool_conn<T>(
        &self,
        f: impl FnOnce(&mut Connection) -> WalletResult<T>,
    ) -> WalletResult<T> {
        f(&mut self.0.lock().unwrap())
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

pub(in crate::wallet::shielded) async fn on<T>(
    store: &RwLock<TestTables>,
    f: impl FnOnce(&mut Connection) -> WalletResult<T>,
) -> T {
    store.read().await.with_token_pool_conn(f).unwrap()
}

async fn recorded_nonces(store: &RwLock<TestTables>, depositor: TokenPoolDepositor) -> Vec<u64> {
    on(store, |conn| pending_deposits(conn, &depositor))
        .await
        .consumed_heights
        .into_keys()
        .collect()
}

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

pub(in crate::wallet::shielded) fn token_contract(has_shielded_pool: bool) -> DataContract {
    let platform_version = PlatformVersion::latest();
    DataContract::V1(DataContractV1 {
        id: Identifier::from(CONTRACT),
        version: 1,
        owner_id: Identifier::from(CONTRACT_OWNER),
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
        .unwrap();
    sdk.mock().set_response_height(PROOF_HEIGHT);
    if let Some(contract) = contract {
        sdk.mock()
            .expect_fetch(Identifier::from(CONTRACT), Some(contract))
            .await
            .unwrap();
    }
    sdk.mock()
        .expect_fetch::<IdentityBalance, Identifier>(Identifier::from(IDENTITY), credits)
        .await
        .unwrap();
    if let Some(nonce) = nonce {
        sdk.mock()
            .expect_fetch(
                (Identifier::from(IDENTITY), Identifier::from(CONTRACT)),
                Some(IdentityContractNonceFetcher(nonce)),
            )
            .await
            .unwrap();
    }
    Arc::new(sdk)
}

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

fn batch_of(transition: TokenTransition) -> BatchTransition {
    BatchTransition::V1(BatchTransitionV1 {
        owner_id: depositor().identity_id,
        transitions: vec![BatchedTransition::Token(transition)],
        ..Default::default()
    })
}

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

fn mint_batch(cmx: [u8; 32], nonce: IdentityNonce) -> BatchTransition {
    batch_of(TokenTransition::MintToPool(TokenMintToPoolTransition::V0(
        TokenMintToPoolTransitionV0 {
            base: token_base(nonce),
            amount: 10,
            actions: deposit_actions(cmx),
            anchor: [0; 32],
            proof: vec![],
            binding_signature: [0; 64],
            public_note: None,
        },
    )))
}

const CONTRACT_OWNER: [u8; 32] = [0x45; 32];

fn mint_contract(
    minters: AuthorizedActionTakers,
    groups: BTreeMap<GroupContractPosition, Group>,
    main_control_group: Option<GroupContractPosition>,
    allow_choosing_destination: bool,
) -> DataContract {
    let mut configuration = TokenConfigurationV0::default_most_restrictive();
    configuration.manual_minting_rules = ChangeControlRules::V0(ChangeControlRulesV0 {
        authorized_to_make_change: minters,
        admin_action_takers: AuthorizedActionTakers::NoOne,
        changing_authorized_action_takers_to_no_one_allowed: false,
        changing_admin_action_takers_to_no_one_allowed: false,
        self_changing_admin_action_takers_allowed: false,
    });
    configuration.main_control_group = main_control_group;
    configuration
        .distribution_rules
        .set_minting_allow_choosing_destination(allow_choosing_destination);
    let DataContract::V1(mut contract) = token_contract(true) else {
        panic!("a v1 contract");
    };
    contract.groups = groups;
    contract.tokens = BTreeMap::from([(
        0,
        TokenConfiguration::V1(TokenConfigurationV1::from_v0(configuration, true)),
    )]);
    DataContract::V1(contract)
}

fn group_with_the_depositor(
    own_power: u32,
    required_power: u32,
) -> BTreeMap<GroupContractPosition, Group> {
    BTreeMap::from([(
        0,
        Group::V0(GroupV0 {
            members: BTreeMap::from([
                (Identifier::from(IDENTITY), own_power),
                (Identifier::from([0x72; 32]), 1),
            ]),
            required_power,
        }),
    )])
}

/// A prover the refused purchases here never reach.
pub(in crate::wallet::shielded) struct UnreachableProver;

impl OrchardProver for UnreachableProver {
    fn proving_key(&self) -> &ProvingKey {
        panic!("nothing is proved")
    }
}

pub(in crate::wallet::shielded) fn authentication_key() -> IdentityPublicKey {
    IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 1,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::CRITICAL,
        contract_bounds: None,
        key_type: KEY_TYPE,
        read_only: false,
        data: BinaryData::new(vec![2; 33]),
        disabled_at: None,
    })
}

async fn refused_deposit(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<TestTables>,
) -> PlatformWalletError {
    refused_deposit_paying(sdk, store, 0).await
}

async fn refused_deposit_paying(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<TestTables>,
    principal: Credits,
) -> PlatformWalletError {
    let error = submit_identity_signed_token_pool_deposit(
        sdk,
        store,
        &depositor(),
        KEY_TYPE,
        principal,
        TOKEN_SHIELD_OPERATION,
        any_pool_token,
        |_| async { panic!("nothing is built") },
    )
    .await
    .unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    match error {
        PlatformWalletError::RefusedBeforeDispatch { source } => *source,
        other => other,
    }
}

#[tokio::test]
async fn should_refuse_a_deposit_before_token_pools_are_active() {
    let v13 = PlatformVersion::get(TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION - 1).unwrap();
    let sdk = sdk_with(v13, Some(token_contract(true)), Some(u64::MAX), Some(3)).await;
    let store = TestTables::new();

    let error = refused_deposit(&sdk, &store).await;

    assert_matches!(
        error,
        PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive {
            required: TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
            ..
        })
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
    assert_matches!(error, PlatformWalletError::TokenShieldedPoolDisabled { .. });

    let unreadable = sdk_with(PlatformVersion::latest(), None, Some(u64::MAX), Some(3)).await;
    let error = refused_deposit(&unreadable, &store).await;
    assert_matches!(
        error,
        PlatformWalletError::TokenConfigurationUnavailable { .. }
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
    assert_eq!(watched, 0);
}

#[tokio::test]
async fn should_refuse_an_identity_short_of_the_floor_or_without_a_balance() {
    let version = PlatformVersion::latest();
    let floor = token_pool_batch_credit_floor(DEPOSIT_NUM_ACTIONS, KEY_TYPE, version).unwrap();
    let store = TestTables::new();

    let short = sdk_with(
        version,
        Some(token_contract(true)),
        Some(floor - 1),
        Some(3),
    )
    .await;
    let error = refused_deposit(&short, &store).await;
    assert_matches!(
            error,
            PlatformWalletError::InsufficientIdentityCredits { required, available, .. }
                if required == floor && available == floor - 1);

    let no_balance = sdk_with(version, Some(token_contract(true)), None, Some(3)).await;
    let error = refused_deposit(&no_balance, &store).await;
    assert_matches!(error, PlatformWalletError::IdentityBalanceUnavailable(id) if id == IDENTITY);
}

#[tokio::test]
async fn should_build_on_the_next_nonce_when_the_identity_holds_the_floor() {
    let version = PlatformVersion::latest();
    let floor = token_pool_batch_credit_floor(DEPOSIT_NUM_ACTIONS, KEY_TYPE, version).unwrap();
    let sdk = sdk_with(version, Some(token_contract(true)), Some(floor), Some(3)).await;
    let store = TestTables::new();

    let nonce = prepare_deposit(&sdk, &store, &depositor(), KEY_TYPE, 0, any_pool_token)
        .await
        .unwrap();

    assert_eq!(nonce, 4);
    let watched: i64 = on(&store, |conn| {
        conn.query_row(
            "SELECT COUNT(*) FROM shielded_token_pool_watches WHERE wallet_id = ?1",
            params![WALLET.as_slice()],
            |row| row.get(0),
        )
        .map_err(storage("test watches"))
    })
    .await;
    assert_eq!(watched, 1);
}

#[tokio::test]
async fn should_hold_a_purchase_to_its_agreed_price_on_top_of_the_floor() {
    const AGREED_PRICE: Credits = 30_000_000;
    let version = PlatformVersion::latest();
    let required = token_pool_batch_credit_floor(DEPOSIT_NUM_ACTIONS, KEY_TYPE, version).unwrap()
        + AGREED_PRICE;
    let store = TestTables::new();

    let short = sdk_with(
        version,
        Some(token_contract(true)),
        Some(required - 1),
        Some(3),
    )
    .await;
    let error = refused_deposit_paying(&short, &store, AGREED_PRICE).await;
    assert_matches!(
            error,
            PlatformWalletError::InsufficientIdentityCredits { required: asked, available, .. }
                if asked == required && available == required - 1);
    assert!(recorded_nonces(&store, depositor()).await.is_empty());

    let enough = sdk_with(version, Some(token_contract(true)), Some(required), Some(3)).await;
    let nonce = prepare_deposit(
        &enough,
        &store,
        &depositor(),
        KEY_TYPE,
        AGREED_PRICE,
        any_pool_token,
    )
    .await
    .unwrap();
    assert_eq!(nonce, 4);
}

#[tokio::test]
async fn should_refuse_a_purchase_one_credit_short_of_its_agreed_price_before_proving() {
    const TOKEN_COUNT: TokenAmount = 7;
    const AGREED_PRICE: Credits = 30_000_000;
    let version = PlatformVersion::latest();
    let required = token_pool_batch_credit_floor(DEPOSIT_NUM_ACTIONS, KEY_TYPE, version).unwrap()
        + AGREED_PRICE;
    let sdk = sdk_with(
        version,
        Some(token_contract(true)),
        Some(required - 1),
        Some(3),
    )
    .await;
    let store = TestTables::new();
    let keys = fixtures::orchard_keys(&[0x21; 64], 0).viewing_keys();

    let error = token_direct_purchase_to_pool_from_identity(
        &sdk,
        &store,
        &depositor(),
        &keys,
        &authentication_key(),
        TOKEN_COUNT,
        AGREED_PRICE,
        &SimpleSigner::default(),
        &UnreachableProver,
    )
    .await
    .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_matches!(
    &error,
    PlatformWalletError::RefusedBeforeDispatch { source }
        if matches!(
            **source,
            PlatformWalletError::InsufficientIdentityCredits { required: asked, available, .. }
                if asked == required && available == required - 1
        ));
    assert!(recorded_nonces(&store, depositor()).await.is_empty());
}

#[test]
fn should_ask_for_the_credits_the_batch_rule_asks_for() {
    let v15 = PlatformVersion::get(15).unwrap();
    assert!(v15.dpp.methods.archive_fee.is_none());
    let actions = || deposit_actions([7; 32]);
    let batches = [
        shield_batch([7; 32], 1),
        purchase_batch([7; 32], 1),
        mint_batch([7; 32], 1),
        batch_of(TokenTransition::ShieldedTransfer(
            TokenShieldedTransferTransition::V0(TokenShieldedTransferTransitionV0 {
                actions: actions(),
                ..Default::default()
            }),
        )),
        batch_of(TokenTransition::Unshield(TokenUnshieldTransition::V0(
            TokenUnshieldTransitionV0 {
                actions: actions(),
                ..Default::default()
            },
        ))),
        batch_of(TokenTransition::BurnFromPool(
            TokenBurnFromPoolTransition::V0(TokenBurnFromPoolTransitionV0 {
                actions: actions(),
                ..Default::default()
            }),
        )),
    ];
    for version in [v15, PlatformVersion::latest()] {
        for key_type in [KEY_TYPE, KeyType::BLS12_381, KeyType::ML_DSA_65] {
            let floor =
                token_pool_batch_credit_floor(DEPOSIT_NUM_ACTIONS, key_type, version).unwrap();
            for batch in &batches {
                let bytes = batch.legacy_archive_bytes(key_type).unwrap();
                let archive = archive_fee(bytes, version).unwrap();
                let rule = |balance| {
                    batch
                        .validate_estimated_fee_with_shielded_compute(balance, version)
                        .unwrap()
                        .is_valid()
                };

                // The floor covers the rule alone, and never passes the rule and the archive fee.
                assert!(rule(floor));
                assert!(!rule(floor - 1 - archive), "{key_type:?}: {batch:?}");
            }
        }
    }
}

/// The balance of an identity that passed the check before the archive fee was part of it, on a
/// network of protocol version 16, and was then refused by the node.
#[test]
fn should_ask_for_the_archive_fee_where_one_is_charged() {
    const REFUSED_BY_THE_NODE: Credits = 104_743_782;
    let version = PlatformVersion::latest();

    let floor = token_pool_batch_credit_floor(DEPOSIT_NUM_ACTIONS, KEY_TYPE, version).unwrap();

    assert!(floor > REFUSED_BY_THE_NODE, "{floor}");
}

#[test]
fn should_reuse_the_nonce_of_a_deposit_that_may_still_execute() {
    let open = BTreeMap::from([(7, None)]);

    for proven in [Some(6), None] {
        let verdict =
            judge_open_deposits(&open, &BTreeSet::new(), Some(1_000), proven, PROOF_HEIGHT);
        assert_eq!(verdict.nonce, Some(DepositNonce::Reuse(7)));
        assert!(verdict.settled.is_empty() && verdict.newly_consumed.is_empty());
    }
}

#[test]
fn should_wait_for_the_scan_to_cover_the_height_a_nonce_was_used_at() {
    let first_seen = judge_open_deposits(
        &BTreeMap::from([(7, None)]),
        &BTreeSet::new(),
        Some(499),
        Some(7),
        500,
    );
    assert_eq!(first_seen.nonce, None);
    assert_eq!(first_seen.newly_consumed, vec![7]);
    assert!(first_seen.settled.is_empty());

    let unscanned = judge_open_deposits(
        &BTreeMap::from([(7, Some(500))]),
        &BTreeSet::new(),
        None,
        Some(9),
        900,
    );
    assert_eq!(unscanned.nonce, None);
    assert!(unscanned.newly_consumed.is_empty() && unscanned.settled.is_empty());
}

#[test]
fn should_not_reuse_a_nonce_already_kept_as_used_when_an_older_proof_shows_it_free() {
    let behind = judge_open_deposits(
        &BTreeMap::from([(7, Some(500))]),
        &BTreeSet::new(),
        Some(499),
        Some(6),
        499,
    );
    assert_eq!(behind.nonce, None);
    assert!(behind.settled.is_empty() && behind.newly_consumed.is_empty());

    let covered = judge_open_deposits(
        &BTreeMap::from([(7, Some(500))]),
        &BTreeSet::new(),
        Some(500),
        Some(6),
        499,
    );
    assert_eq!(covered.settled, vec![7]);
    assert_eq!(covered.nonce, Some(DepositNonce::Fresh));
}

#[test]
fn should_settle_a_used_nonce_once_the_scan_covers_its_height() {
    let verdict = judge_open_deposits(
        &BTreeMap::from([(7, Some(500))]),
        &BTreeSet::new(),
        Some(500),
        Some(9),
        900,
    );

    assert_eq!(verdict.settled, vec![7]);
    assert_eq!(verdict.nonce, Some(DepositNonce::Fresh));
}

#[test]
fn should_refuse_while_more_than_one_nonce_is_open() {
    let open = BTreeMap::from([(7, None), (8, None)]);

    let verdict = judge_open_deposits(&open, &BTreeSet::new(), Some(1_000), Some(6), PROOF_HEIGHT);

    assert_eq!(verdict.nonce, None);
}

#[tokio::test]
async fn should_drop_a_landed_deposit_without_asking_the_network() {
    let store = TestTables::new();
    let depositor = depositor();
    on(&store, |conn| {
        record_deposit(conn, &depositor, 7, [0xA1; 32])?;
        record_deposit(conn, &depositor, 7, [0xA2; 32])
    })
    .await;
    scanned(&store, &[[0xA2; 32]], 1, 400).await;
    let sdk = sdk_with(PlatformVersion::latest(), None, None, None).await;

    let nonce = settle_pending_deposits(&sdk, &store, &depositor)
        .await
        .unwrap();

    assert_eq!(nonce, DepositNonce::Fresh);
    assert!(recorded_nonces(&store, depositor).await.is_empty());
}

#[tokio::test]
async fn should_build_on_the_open_nonce_then_refuse_once_it_is_used() {
    let version = PlatformVersion::latest();
    let floor = token_pool_batch_credit_floor(DEPOSIT_NUM_ACTIONS, KEY_TYPE, version).unwrap();
    let depositor = depositor();
    let store = TestTables::new();
    on(&store, |conn| {
        record_deposit(conn, &depositor, 7, [0xA1; 32])
    })
    .await;

    let unused = sdk_with(version, Some(token_contract(true)), Some(floor), Some(6)).await;
    let nonce = prepare_deposit(&unused, &store, &depositor, KEY_TYPE, 0, any_pool_token)
        .await
        .unwrap();
    assert_eq!(nonce, 7);

    let used = sdk_with(version, Some(token_contract(true)), Some(floor), Some(7)).await;
    let error = refused_deposit(&used, &store).await;
    assert_matches!(
            error,
            PlatformWalletError::ShieldedIdentityDebitPending { identity_id }
                if identity_id == IDENTITY);
    let pending = on(&store, |conn| pending_deposits(conn, &depositor)).await;
    assert_eq!(
        pending.consumed_heights,
        BTreeMap::from([(7, Some(PROOF_HEIGHT))])
    );

    scanned(&store, &[[0xB0; 32]], 1, PROOF_HEIGHT).await;
    let nonce = prepare_deposit(&used, &store, &depositor, KEY_TYPE, 0, any_pool_token)
        .await
        .unwrap();
    assert_eq!(nonce, 8);
    assert!(recorded_nonces(&store, depositor).await.is_empty());
}

/// A batch of `identity` that reserved `first..=last` of the token's contract, signed and
/// kept, in the given state.
fn batch_holding(
    first: IdentityNonce,
    last: IdentityNonce,
    state: crate::wallet::identity::network::PendingBatchState,
) -> crate::wallet::identity::network::PendingBatch {
    use crate::wallet::identity::network::{PendingBatch, PendingBatchAttempt, ReservedNonces};
    PendingBatch {
        protocol_version: None,
        intent_id: [0xB7; 32],
        wallet_id: WALLET,
        identity_id: Identifier::from(IDENTITY),
        attempts: vec![PendingBatchAttempt {
            id: [0xB7; 32],
            transaction: vec![1],
            witness: None,
        }],
        first_contract: Identifier::from(CONTRACT),
        nonces: vec![ReservedNonces {
            contract_id: Identifier::from(CONTRACT),
            first,
            last,
        }],
        notes_spent_elsewhere: vec![],
        refused_on_arrival: false,
        state,
    }
}

#[tokio::test]
async fn should_not_reuse_the_nonce_of_a_deposit_inside_an_unresolved_batch() {
    use crate::wallet::identity::network::PendingBatchState;
    let version = PlatformVersion::latest();
    let floor = token_pool_batch_credit_floor(DEPOSIT_NUM_ACTIONS, KEY_TYPE, version).unwrap();
    let depositor = depositor();
    let store = TestTables::new();
    // A batch reserved nonces 6 and 7 and carries a shield at 7. It was sent, and nothing
    // proves what became of it.
    let mut batch = batch_holding(6, 7, PendingBatchState::Unresolved);
    on(&store, |conn| {
        record_batch_deposits(
            conn,
            WALLET,
            Identifier::from(IDENTITY),
            &StateTransition::Batch(shield_batch([0xA1; 32], 7)),
        )?;
        super::super::pending_batches::store(conn, &batch)
    })
    .await;

    // The proved window shows 7 unused, so a standalone deposit could reuse it, and the
    // batch could then never execute. While the batch is unresolved its nonce is not given
    // away: the deposit waits.
    let unused = sdk_with(version, Some(token_contract(true)), Some(floor), Some(5)).await;
    let error = refused_deposit(&unused, &store).await;
    assert_matches!(
        error,
        PlatformWalletError::ShieldedIdentityDebitPending { identity_id } if identity_id == IDENTITY
    );
    assert_eq!(recorded_nonces(&store, depositor).await, vec![7]);

    // Once a proof resolves the batch, its recorded deposit is judged as any other.
    batch.record_first_nonce_consumed();
    on(&store, |conn| {
        super::super::pending_batches::store(conn, &batch)
    })
    .await;
    let nonce = prepare_deposit(&unused, &store, &depositor, KEY_TYPE, 0, any_pool_token)
        .await
        .unwrap();
    assert_eq!(nonce, 7);
}

#[tokio::test]
async fn should_count_the_scan_as_covering_only_with_every_leaf() {
    let store = TestTables::new();
    let depositor = depositor();
    scanned(&store, &[[0xB0; 32]], 2, 400).await;

    let pending = on(&store, |conn| pending_deposits(conn, &depositor)).await;

    assert_eq!(pending.covered_through, None);
}

#[tokio::test]
async fn should_keep_deposits_through_a_restarted_scan_and_drop_them_with_the_wallet() {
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
        restart_scans(conn).map_err(storage("test restart"))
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
    .unwrap_err();

    assert_matches!(error, PlatformWalletError::ShieldedBroadcastFailed(_));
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
    .unwrap_err();

    assert_matches!(
        error,
        PlatformWalletError::ShieldedSpendUnconfirmed {
            operation: TOKEN_SHIELD_OPERATION,
            ..
        }
    );
    assert_eq!(recorded_nonces(&store, depositor).await, vec![7]);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_keep_the_node_s_reason_and_the_record_of_a_refused_purchase() {
    let store = TestTables::new();
    let depositor = depositor();
    let transition = StateTransition::Batch(purchase_batch([0xC1; 32], 9));
    let refusal = ConsensusError::from(TokenDirectPurchaseUserPriceTooLow::new(
        depositor.token_id(),
        5_000_000,
        10_000_000,
    ));

    let error = dispatch_recorded_deposit(
        &Arc::new(sdk_refusing(&transition, &refusal)),
        &store,
        &depositor,
        9,
        &transition,
        TOKEN_PURCHASE_TO_POOL_OPERATION,
    )
    .await
    .unwrap_err();

    assert_matches!(
        error,
        PlatformWalletError::ShieldedSpendUnconfirmed {
            operation: TOKEN_PURCHASE_TO_POOL_OPERATION,
            ..
        }
    );
    assert_eq!(error.consensus_error(), Some(&refusal));
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    // The next purchase takes the same nonce, so at most one of the two executes.
    assert_eq!(recorded_nonces(&store, depositor).await, vec![9]);
}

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
    .unwrap_err();

    assert_matches!(
        error,
        PlatformWalletError::ShieldedSpendUnconfirmed {
            operation: TOKEN_PURCHASE_TO_POOL_OPERATION,
            ..
        }
    );
    assert_eq!(recorded_nonces(&store, depositor).await, vec![9]);
    let pending = on(&store, |conn| pending_deposits(conn, &depositor)).await;
    assert!(pending.landed.is_empty());

    scanned(&store, &[[0xC1; 32]], 1, 400).await;
    let pending = on(&store, |conn| pending_deposits(conn, &depositor)).await;
    assert_eq!(pending.landed, BTreeSet::from([9]));
}

/// An accepted deposit hands back what its wait established, whole, under the step of its own
/// transition: a shield with the identity's proved token balance, a purchase and a mint with
/// nothing beside it. The wait shows the state the deposit affects, not that it executed.
#[test]
fn should_hand_back_the_wait_of_an_accepted_deposit_under_its_own_step() {
    let token = depositor().token_id();
    let identity = Identifier::from(IDENTITY);

    let shielded = shielded_token_balance(
        identity,
        full_wait(StateTransitionProofResult::VerifiedTokenBalance(
            identity, 75,
        )),
    )
    .unwrap();
    assert_eq!(
        shielded,
        Written::waited(WriteStep::TokenShield, full_wait(75))
    );

    for (deposit, step) in [
        (
            PoolDeposit::purchase(),
            WriteStep::TokenDirectPurchaseToPool,
        ),
        (PoolDeposit::mint(), WriteStep::TokenMintToPool),
    ] {
        let deposited = deposited_into_pool(
            full_wait(StateTransitionProofResult::VerifiedTokenShieldedPoolBalance(token, 1_000)),
            token,
            deposit,
        )
        .unwrap();
        assert_eq!(
            deposited,
            Written::waited(step, full_wait(())),
            "{}",
            deposit.operation
        );
    }
}

/// A purchase and a mint into the pool each own the name they are reported under and the
/// write their step is read from, as a pair: neither can be given the other's.
#[test]
fn should_pair_each_pool_deposit_with_its_own_name_and_step() {
    assert_eq!(
        PoolDeposit::purchase(),
        PoolDeposit {
            operation: TOKEN_PURCHASE_TO_POOL_OPERATION,
            write: TokenPoolWrite::PurchaseToPool,
        }
    );
    assert_eq!(
        PoolDeposit::mint(),
        PoolDeposit {
            operation: TOKEN_MINT_TO_POOL_OPERATION,
            write: TokenPoolWrite::MintToPool,
        }
    );
    assert_ne!(
        PoolDeposit::purchase().write.step(),
        PoolDeposit::mint().write.step()
    );
}

/// A wait that proved something other than the deposit's own state hands out no evidence: the
/// deposit is unconfirmed, as before.
#[test]
fn should_hand_back_nothing_for_a_deposit_whose_wait_proved_something_else() {
    let token = depositor().token_id();
    let another = Identifier::from([0x99; 32]);

    let shield = shielded_token_balance(
        Identifier::from(IDENTITY),
        full_wait(StateTransitionProofResult::VerifiedTokenBalance(
            another, 75,
        )),
    );
    assert_matches!(
        shield,
        Err(PlatformWalletError::ShieldedSpendUnconfirmed {
            operation: TOKEN_SHIELD_OPERATION,
            ..
        })
    );
    let mint = deposited_into_pool(
        full_wait(StateTransitionProofResult::VerifiedTokenShieldedPoolBalance(another, 1_000)),
        token,
        PoolDeposit::mint(),
    );
    assert_matches!(
        mint,
        Err(PlatformWalletError::ShieldedSpendUnconfirmed {
            operation: TOKEN_MINT_TO_POOL_OPERATION,
            ..
        })
    );
}

#[test]
fn should_take_only_the_pool_of_the_bought_token_as_a_purchase_proof() {
    let token = depositor().token_id();
    let own_pool = StateTransitionProofResult::VerifiedTokenShieldedPoolBalance(token, 0);
    expect_pool_balance_proof(&own_pool, token, TOKEN_PURCHASE_TO_POOL_OPERATION).unwrap();

    for other in [
        StateTransitionProofResult::VerifiedTokenShieldedPoolBalance(
            Identifier::from([0x99; 32]),
            10,
        ),
        StateTransitionProofResult::VerifiedTokenBalance(Identifier::from(IDENTITY), 10),
    ] {
        let error =
            expect_pool_balance_proof(&other, token, TOKEN_PURCHASE_TO_POOL_OPERATION).unwrap_err();
        assert_matches!(
            error,
            PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: TOKEN_PURCHASE_TO_POOL_OPERATION,
                ..
            }
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    }
}

#[test]
fn should_let_only_an_identity_the_minting_rule_authorizes_alone_mint_into_the_pool() {
    let depositor = depositor();
    let identity = Identifier::from(IDENTITY);
    let no_groups = BTreeMap::new;

    let named = mint_contract(
        AuthorizedActionTakers::Identity(identity),
        no_groups(),
        None,
        true,
    );
    ensure_identity_may_mint_to_pool(&named, &depositor).unwrap();

    let DataContract::V1(mut owned) = mint_contract(
        AuthorizedActionTakers::ContractOwner,
        no_groups(),
        None,
        true,
    ) else {
        panic!("a v1 contract");
    };
    owned.owner_id = identity;
    ensure_identity_may_mint_to_pool(&DataContract::V1(owned), &depositor).unwrap();

    let sole_power = mint_contract(
        AuthorizedActionTakers::Group(0),
        group_with_the_depositor(2, 2),
        None,
        true,
    );
    ensure_identity_may_mint_to_pool(&sole_power, &depositor).unwrap();

    for (case, contract) in [
        (
            "nobody mints",
            mint_contract(AuthorizedActionTakers::NoOne, no_groups(), None, true),
        ),
        (
            "the owner mints and the identity is not the owner",
            mint_contract(
                AuthorizedActionTakers::ContractOwner,
                no_groups(),
                None,
                true,
            ),
        ),
        (
            "another identity mints",
            mint_contract(
                AuthorizedActionTakers::Identity(Identifier::from(CONTRACT_OWNER)),
                no_groups(),
                None,
                true,
            ),
        ),
        (
            "the group needs a second member",
            mint_contract(
                AuthorizedActionTakers::Group(0),
                group_with_the_depositor(1, 2),
                None,
                true,
            ),
        ),
        (
            "the main group needs a second member",
            mint_contract(
                AuthorizedActionTakers::MainGroup,
                group_with_the_depositor(1, 2),
                Some(0),
                true,
            ),
        ),
        (
            "the contract sets no main group",
            mint_contract(
                AuthorizedActionTakers::MainGroup,
                group_with_the_depositor(2, 2),
                None,
                true,
            ),
        ),
    ] {
        let error = ensure_identity_may_mint_to_pool(&contract, &depositor).unwrap_err();
        assert_matches!(
                error,
                PlatformWalletError::TokenMintToPoolNotPermitted { token_id, identity_id, .. }
                    if token_id == depositor.token_id() && identity_id == identity,
            "{case}: got {error:?}");
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent, "{case}");
    }
}

#[test]
fn should_refuse_a_mint_into_the_pool_of_a_token_with_a_fixed_mint_destination() {
    let depositor = depositor();
    let fixed = mint_contract(
        AuthorizedActionTakers::Identity(Identifier::from(IDENTITY)),
        BTreeMap::new(),
        None,
        false,
    );

    let error = ensure_identity_may_mint_to_pool(&fixed, &depositor).unwrap_err();

    assert_matches!(
            error,
            PlatformWalletError::TokenMintToPoolNotPermitted { reason, .. }
                if reason.contains("fixed destination"));
}

#[tokio::test]
async fn should_refuse_a_mint_the_identity_may_not_make_before_watching_or_proving() {
    let version = PlatformVersion::latest();
    let floor = token_pool_batch_credit_floor(DEPOSIT_NUM_ACTIONS, KEY_TYPE, version).unwrap();
    let sdk = sdk_with(version, Some(token_contract(true)), Some(floor), Some(3)).await;
    let store = TestTables::new();
    let keys = fixtures::orchard_keys(&[0x21; 64], 0).viewing_keys();

    let error = token_mint_to_pool_from_identity(
        &sdk,
        &store,
        &depositor(),
        &keys,
        &authentication_key(),
        1_000,
        Some("note".to_string()),
        &SimpleSigner::default(),
        &UnreachableProver,
    )
    .await
    .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_matches!(
        error,
        PlatformWalletError::TokenMintToPoolNotPermitted { .. }
    );
    assert!(recorded_nonces(&store, depositor()).await.is_empty());
    let watched: i64 = on(&store, |conn| {
        conn.query_row(
            "SELECT COUNT(*) FROM shielded_token_pool_watches",
            [],
            |row| row.get(0),
        )
        .map_err(storage("test watches"))
    })
    .await;
    assert_eq!(watched, 0);
}

#[tokio::test]
async fn should_hold_an_authorized_mint_to_the_fee_floor_alone() {
    let version = PlatformVersion::latest();
    let floor = token_pool_batch_credit_floor(DEPOSIT_NUM_ACTIONS, KEY_TYPE, version).unwrap();
    let depositor = depositor();
    let mintable = || {
        mint_contract(
            AuthorizedActionTakers::Identity(Identifier::from(IDENTITY)),
            BTreeMap::new(),
            None,
            true,
        )
    };
    let store = TestTables::new();
    let keys = fixtures::orchard_keys(&[0x21; 64], 0).viewing_keys();

    let short = sdk_with(version, Some(mintable()), Some(floor - 1), Some(3)).await;
    let error = token_mint_to_pool_from_identity(
        &short,
        &store,
        &depositor,
        &keys,
        &authentication_key(),
        1_000,
        None,
        &SimpleSigner::default(),
        &UnreachableProver,
    )
    .await
    .unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_matches!(
    &error,
    PlatformWalletError::RefusedBeforeDispatch { source }
        if matches!(
            **source,
            PlatformWalletError::InsufficientIdentityCredits { required, available, .. }
                if required == floor && available == floor - 1
        ));
    assert!(recorded_nonces(&store, depositor).await.is_empty());

    let enough = sdk_with(version, Some(mintable()), Some(floor), Some(3)).await;
    let nonce = prepare_deposit(&enough, &store, &depositor, KEY_TYPE, 0, |contract| {
        ensure_identity_may_mint_to_pool(contract, &depositor)
    })
    .await
    .unwrap();
    assert_eq!(nonce, 4);
}

#[tokio::test]
async fn should_record_a_mint_by_its_note_commitment_while_its_outcome_is_unknown() {
    let store = TestTables::new();
    let depositor = depositor();
    let transition = StateTransition::Batch(mint_batch([0xD1; 32], 9));
    assert_eq!(deposit_commitment(&transition), Some([0xD1; 32]));
    let (refusing, _port) = sdk_refusing_connections();

    let error = dispatch_recorded_deposit(
        &Arc::new(refusing),
        &store,
        &depositor,
        9,
        &transition,
        TOKEN_MINT_TO_POOL_OPERATION,
    )
    .await
    .unwrap_err();

    assert_matches!(
        error,
        PlatformWalletError::ShieldedSpendUnconfirmed {
            operation: TOKEN_MINT_TO_POOL_OPERATION,
            ..
        }
    );
    assert_eq!(recorded_nonces(&store, depositor).await, vec![9]);

    scanned(&store, &[[0xD1; 32]], 1, 400).await;
    let pending = on(&store, |conn| pending_deposits(conn, &depositor)).await;
    assert_eq!(pending.landed, BTreeSet::from([9]));
}

#[test]
fn should_take_only_the_pool_of_the_minted_token_as_a_mint_proof() {
    let token = depositor().token_id();
    let own_pool = StateTransitionProofResult::VerifiedTokenShieldedPoolBalance(token, 1_000);
    expect_pool_balance_proof(&own_pool, token, TOKEN_MINT_TO_POOL_OPERATION).unwrap();

    for other in [
        StateTransitionProofResult::VerifiedTokenShieldedPoolBalance(
            Identifier::from([0x99; 32]),
            1_000,
        ),
        StateTransitionProofResult::VerifiedTokenBalance(Identifier::from(IDENTITY), 1_000),
        StateTransitionProofResult::VerifiedTokenGroupActionWithShieldedPoolBalance(
            1,
            GroupActionStatus::ActionActive,
            Some(1_000),
        ),
    ] {
        let error =
            expect_pool_balance_proof(&other, token, TOKEN_MINT_TO_POOL_OPERATION).unwrap_err();
        assert_matches!(
            error,
            PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: TOKEN_MINT_TO_POOL_OPERATION,
                ..
            }
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    }
}
