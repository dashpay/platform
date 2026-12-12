use std::sync::Mutex;

use dash_sdk::{Error as SdkError, SdkBuilder};
use dashcore::Network;
use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
use dpp::data_contract::associated_token::token_configuration::v1::TokenConfigurationV1;
use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Setters;
use dpp::data_contract::change_control_rules::authorized_action_takers::AuthorizedActionTakers as Takers;
use dpp::data_contract::change_control_rules::v0::ChangeControlRulesV0;
use dpp::data_contract::change_control_rules::ChangeControlRules;
use dpp::data_contract::config::DataContractConfig;
use dpp::data_contract::group::v0::GroupV0;
use dpp::data_contract::group::Group;
use dpp::data_contract::v1::DataContractV1;
use dpp::data_contract::{GroupContractPosition, TokenConfiguration};
use dpp::group::group_action_status::GroupActionStatus;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::shielded::SerializedAction;
use dpp::state_transition::batch_transition::batched_transition::token_direct_purchase_to_pool_transition::{
    TokenDirectPurchaseToPoolTransition, TokenDirectPurchaseToPoolTransitionV0,
};
use dpp::state_transition::batch_transition::batched_transition::token_mint_to_pool_transition::{
    TokenMintToPoolTransition, TokenMintToPoolTransitionV0,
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
use simple_signer::signer::SimpleSigner;

use super::*;
use crate::broadcast_outcome::test_sdks::{sdk_refusing_connections, sdk_without_addresses};
use crate::error::PlatformWalletError as E;
use crate::wallet::shielded::store::SubwalletId;
use crate::wallet::shielded::test_kit::{test_keys, UnreachableProver};
use crate::wallet::shielded::token_pool::{create_tables, purge_all, purge_wallet, TokenPoolNote};
use crate::PaymentDelivery;

pub(in crate::wallet::shielded) const WALLET: WalletId = [0x11; 32];
pub(in crate::wallet::shielded) const IDENTITY: [u8; 32] = [0x71; 32];
pub(in crate::wallet::shielded) const CONTRACT: [u8; 32] = [0x44; 32];
pub(in crate::wallet::shielded) const PROOF_HEIGHT: u64 = 500;
const CONTRACT_OWNER: [u8; 32] = [0x45; 32];
const ACT_V: u32 = TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION;

pub(in crate::wallet::shielded) struct TestTables(Mutex<Connection>);

impl TestTables {
    pub(in crate::wallet::shielded) fn new() -> RwLock<Self> {
        let conn = Connection::open_in_memory().expect("open in-memory sqlite");
        create_tables(&conn).expect("create tables");
        RwLock::new(Self(Mutex::new(conn)))
    }
}

impl TokenPoolConnection for TestTables {
    fn with_token_pool_conn<T>(
        &self,
        f: impl FnOnce(&mut Connection) -> WalletResult<T>,
    ) -> WalletResult<T> {
        f(&mut self.0.lock().expect("test connection"))
    }
}

pub(in crate::wallet::shielded) async fn on<S: TokenPoolConnection, T>(
    store: &RwLock<S>,
    f: impl FnOnce(&mut Connection) -> WalletResult<T>,
) -> T {
    with_pool(store, f).await.expect("store")
}

pub(in crate::wallet::shielded) fn count_rows(c: &Connection, table: &str) -> WalletResult<i64> {
    c.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .map_err(storage("cnt"))
}

pub(in crate::wallet::shielded) fn mock_sdk_base(ver: &'static PlatformVersion) -> Sdk {
    let mut sdk = SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(ver)
        .build()
        .expect("sdk");
    sdk.mock().set_response_height(PROOF_HEIGHT);
    sdk
}

pub(in crate::wallet::shielded) fn tok_note(
    id: SubwalletId,
    token_id: Identifier,
    pos: u64,
    value: u64,
    nf_xor: u8,
) -> TokenPoolNote {
    TokenPoolNote {
        id,
        token_id,
        position: pos,
        cmx: [(pos as u8).wrapping_add(1); 32],
        nullifier: [nf_xor ^ pos as u8; 32],
        value,
        note_data: vec![0; 115],
        block_height: 1,
        is_spent: false,
        reserved_by: None,
    }
}

pub(in crate::wallet::shielded) fn base_tx(
    nonce: IdentityNonce,
    pos: u16,
    cid: Identifier,
    tid: Identifier,
) -> TokenBaseTransition {
    TokenBaseTransition::V0(TokenBaseTransitionV0 {
        identity_contract_nonce: nonce,
        token_contract_position: pos,
        data_contract_id: cid,
        token_id: tid,
        using_group_info: None,
    })
}

pub(in crate::wallet::shielded) async fn seed_scan(
    s: &RwLock<TestTables>,
    tok: Identifier,
    leaves: &[[u8; 32]],
    count: u64,
    height: u64,
) {
    on(s, |c| {
        let lsql = "INSERT OR IGNORE INTO shielded_token_pool_leaves (token_id,position,cmx) VALUES (?1,?2,?3)";
        for (pos, cmx) in leaves.iter().enumerate() {
            exec(c, lsql, params![tok.as_slice(), pos as i64, cmx.as_slice()], "leaf")?;
        }
        let ssql = "INSERT INTO shielded_token_pool_scans (token_id,pool_note_count,scanned_height) \
                    VALUES (?1,?2,?3) ON CONFLICT(token_id) DO UPDATE SET \
                    pool_note_count=excluded.pool_note_count, scanned_height=excluded.scanned_height";
        exec(c, ssql, params![tok.as_slice(), count as i64, height as i64], "scan")?;
        Ok(())
    })
    .await;
}

pub(in crate::wallet::shielded) fn token_contract(has_shielded_pool: bool) -> DataContract {
    let pv = PlatformVersion::latest();
    let cfg = TokenConfigurationV0::default_most_restrictive();
    let tok = TokenConfiguration::V1(TokenConfigurationV1::from_v0(cfg, has_shielded_pool));
    DataContract::V1(DataContractV1 {
        id: Identifier::from(CONTRACT),
        version: 1,
        owner_id: Identifier::from(CONTRACT_OWNER),
        document_types: BTreeMap::new(),
        config: DataContractConfig::default_for_version(pv).expect("config"),
        schema_defs: None,
        created_at: None,
        updated_at: None,
        created_at_block_height: None,
        updated_at_block_height: None,
        created_at_epoch: None,
        updated_at_epoch: None,
        groups: BTreeMap::new(),
        tokens: BTreeMap::from([(0, tok)]),
        keywords: vec![],
        description: None,
    })
}

pub(in crate::wallet::shielded) fn authentication_key() -> IdentityPublicKey {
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

fn depositor() -> TokenPoolDepositor {
    TokenPoolDepositor {
        wallet_id: WALLET,
        identity_id: Identifier::from(IDENTITY),
        data_contract_id: Identifier::from(CONTRACT),
        token_contract_position: 0,
    }
}

async fn recorded_nonces(s: &RwLock<TestTables>, dep: TokenPoolDepositor) -> Vec<u64> {
    on(s, |c| pending_deposits(c, &dep))
        .await
        .consumed_heights
        .into_keys()
        .collect()
}

async fn watch_count(s: &RwLock<TestTables>) -> i64 {
    on(s, |c| count_rows(c, "shielded_token_pool_watches")).await
}

async fn scanned(s: &RwLock<TestTables>, leaves: &[[u8; 32]], count: u64, h: u64) {
    seed_scan(s, depositor().token_id(), leaves, count, h).await;
}

async fn sdk_with(
    ver: &'static PlatformVersion,
    contract: Option<DataContract>,
    credits: Option<Credits>,
    nonce: Option<IdentityNonce>,
) -> Arc<Sdk> {
    let mut sdk = mock_sdk_base(ver);
    let (cid, iid) = (Identifier::from(CONTRACT), Identifier::from(IDENTITY));
    if let Some(c) = contract {
        sdk.mock().expect_fetch(cid, Some(c)).await.expect("c");
    }
    sdk.mock()
        .expect_fetch::<IdentityBalance, Identifier>(iid, credits)
        .await
        .expect("b");
    if let Some(n) = nonce {
        sdk.mock()
            .expect_fetch((iid, cid), Some(IdentityContractNonceFetcher(n)))
            .await
            .expect("n");
    }
    Arc::new(sdk)
}

async fn sdk_pool(ver: &'static PlatformVersion, credits: Option<Credits>, nonce: u64) -> Arc<Sdk> {
    sdk_with(ver, Some(token_contract(true)), credits, Some(nonce)).await
}

enum DepositKind {
    Shield,
    Purchase,
    Mint,
}

fn deposit_batch(kind: DepositKind, cmx: [u8; 32], nonce: IdentityNonce) -> BatchTransition {
    let dep = depositor();
    let act = |cmx| SerializedAction {
        nullifier: [1; 32],
        rk: [2; 32],
        cmx,
        encrypted_note: vec![4; 216],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    };
    let actions = vec![act(cmx), act([0xEE; 32])];
    let base = base_tx(
        nonce,
        dep.token_contract_position,
        dep.data_contract_id,
        dep.token_id(),
    );
    let t = match kind {
        DepositKind::Shield => {
            TokenTransition::Shield(TokenShieldTransition::V0(TokenShieldTransitionV0 {
                base,
                amount: 10,
                actions,
                ..Default::default()
            }))
        }
        DepositKind::Purchase => TokenTransition::DirectPurchaseToPool(
            TokenDirectPurchaseToPoolTransition::V0(TokenDirectPurchaseToPoolTransitionV0 {
                base,
                token_count: 10,
                total_agreed_price: 1_000,
                actions,
                ..Default::default()
            }),
        ),
        DepositKind::Mint => TokenTransition::MintToPool(TokenMintToPoolTransition::V0(
            TokenMintToPoolTransitionV0 {
                base,
                amount: 10,
                actions,
                ..Default::default()
            },
        )),
    };
    BatchTransition::V1(BatchTransitionV1 {
        owner_id: dep.identity_id,
        transitions: vec![BatchedTransition::Token(t)],
        ..Default::default()
    })
}

fn mint_contract(
    minters: Takers,
    groups: BTreeMap<GroupContractPosition, Group>,
    main_control_group: Option<GroupContractPosition>,
    allow_dest: bool,
) -> DataContract {
    let mut cfg = TokenConfigurationV0::default_most_restrictive();
    cfg.manual_minting_rules = ChangeControlRules::V0(ChangeControlRulesV0 {
        authorized_to_make_change: minters,
        ..Default::default()
    });
    cfg.main_control_group = main_control_group;
    cfg.distribution_rules
        .set_minting_allow_choosing_destination(allow_dest);
    let DataContract::V1(mut c) = token_contract(true) else {
        panic!("v1")
    };
    c.groups = groups;
    c.tokens = BTreeMap::from([(
        0,
        TokenConfiguration::V1(TokenConfigurationV1::from_v0(cfg, true)),
    )]);
    DataContract::V1(c)
}

fn group(own: u32, required_power: u32) -> BTreeMap<GroupContractPosition, Group> {
    let members = BTreeMap::from([
        (Identifier::from(IDENTITY), own),
        (Identifier::from([0x72; 32]), 1),
    ]);
    BTreeMap::from([(
        0,
        Group::V0(GroupV0 {
            members,
            required_power,
        }),
    )])
}

async fn refused(sdk: &Arc<Sdk>, s: &RwLock<TestTables>, p: Credits) -> E {
    let err = submit_identity_signed_token_pool_deposit(
        sdk,
        s,
        &depositor(),
        p,
        TOKEN_SHIELD_OPERATION,
        any_pool_token,
        |_| async { panic!("not built") },
    )
    .await
    .expect_err("refused");
    assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
    match err {
        E::RefusedBeforeDispatch { source } => *source,
        other => other,
    }
}

fn assert_short(err: &E, req: Credits, avail: Credits) {
    let inner = match err {
        E::RefusedBeforeDispatch { source } => source.as_ref(),
        other => other,
    };
    assert!(
        matches!(inner, E::InsufficientIdentityCredits { required, available, .. } if (*required, *available) == (req, avail)),
        "got {err:?}"
    );
}

async fn mint_err(sdk: &Arc<Sdk>, s: &RwLock<TestTables>, note: Option<String>) -> E {
    let (dep, keys, ak, sig) = (
        depositor(),
        test_keys(0x21, 0).viewing_keys(),
        authentication_key(),
        SimpleSigner::default(),
    );
    let err = token_mint_to_pool_from_identity(
        sdk,
        s,
        &dep,
        &keys,
        &ak,
        1_000,
        note,
        &sig,
        &UnreachableProver,
    )
    .await
    .expect_err("mint err");
    assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
    err
}

async fn prep(sdk: &Arc<Sdk>, s: &RwLock<TestTables>, p: Credits) -> u64 {
    prepare_deposit(sdk, s, &depositor(), p, any_pool_token)
        .await
        .expect("prep")
}

async fn pend(s: &RwLock<TestTables>) -> PendingDeposits {
    let dep = depositor();
    on(s, |c| pending_deposits(c, &dep)).await
}

#[tokio::test]
async fn should_gate_deposits_on_protocol_version_pool_existence_and_credit_floor() {
    let ver = PlatformVersion::latest();
    let floor = token_pool_batch_credit_floor(DEPOSIT_NUM_ACTIONS, ver).expect("floor");
    let s = TestTables::new();

    let v13 = PlatformVersion::get(ACT_V - 1).expect("v13");
    let e = refused(&sdk_pool(v13, Some(u64::MAX), 3).await, &s, 0).await;
    assert!(matches!(
        e,
        E::Sdk(SdkError::ProtocolVersionNotActive {
            required: ACT_V,
            ..
        })
    ));

    let np = sdk_with(ver, Some(token_contract(false)), Some(u64::MAX), Some(3)).await;
    assert!(matches!(
        refused(&np, &s, 0).await,
        E::TokenShieldedPoolDisabled { .. }
    ));
    let ms = sdk_with(ver, None, Some(u64::MAX), Some(3)).await;
    assert!(matches!(
        refused(&ms, &s, 0).await,
        E::TokenConfigurationUnavailable { .. }
    ));
    assert_eq!(watch_count(&s).await, 0);

    let e = refused(&sdk_pool(ver, Some(floor - 1), 3).await, &s, 0).await;
    assert_short(&e, floor, floor - 1);
    let e = refused(&sdk_pool(ver, None, 3).await, &s, 0).await;
    assert!(matches!(e, E::IdentityBalanceUnavailable(id) if id == IDENTITY));

    assert_eq!(prep(&sdk_pool(ver, Some(floor), 3).await, &s, 0).await, 4);
    assert_eq!(watch_count(&s).await, 1);

    let b = deposit_batch(DepositKind::Shield, [7; 32], 1);
    assert!(!b
        .validate_estimated_fee_with_shielded_compute(floor - 1, ver)
        .expect("r")
        .is_valid());
    assert!(b
        .validate_estimated_fee_with_shielded_compute(floor, ver)
        .expect("r")
        .is_valid());
}

#[tokio::test]
async fn should_require_agreed_price_plus_floor_for_direct_purchase_before_proving() {
    const PRICE: Credits = 30_000_000;
    let ver = PlatformVersion::latest();
    let req = token_pool_batch_credit_floor(DEPOSIT_NUM_ACTIONS, ver).expect("floor") + PRICE;
    let s = TestTables::new();

    let short = sdk_pool(ver, Some(req - 1), 3).await;
    assert_short(&refused(&short, &s, PRICE).await, req, req - 1);
    assert!(recorded_nonces(&s, depositor()).await.is_empty());

    let (dep, keys, ak, sig) = (
        depositor(),
        test_keys(0x21, 0).viewing_keys(),
        authentication_key(),
        SimpleSigner::default(),
    );
    let err = token_direct_purchase_to_pool_from_identity(
        &short,
        &s,
        &dep,
        &keys,
        &ak,
        7,
        PRICE,
        &sig,
        &UnreachableProver,
    )
    .await
    .expect_err("short");
    assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
    assert_short(&err, req, req - 1);
    assert!(recorded_nonces(&s, dep).await.is_empty());

    assert_eq!(prep(&sdk_pool(ver, Some(req), 3).await, &s, PRICE).await, 4);
}

#[test]
fn should_judge_open_deposits_by_nonce_proof_kept_height_and_scan_coverage() {
    use DepositNonce as DN;
    let ph = PROOF_HEIGHT;
    let chk = |o: &[(u64, Option<u64>)], cov, p, h, en, enew: &[u64], eset: &[u64]| {
        let v = judge_open_deposits(&o.iter().copied().collect(), cov, p, h);
        assert_eq!(v.nonce, en);
        assert_eq!(
            (v.newly_consumed.as_slice(), v.settled.as_slice()),
            (enew, eset)
        );
    };
    let (r7, fr) = (Some(DN::Reuse(7)), Some(DN::Fresh));
    chk(&[(7, None)], Some(1_000), Some(6), ph, r7, &[], &[]);
    chk(&[(7, None)], Some(1_000), None, ph, r7, &[], &[]);
    chk(&[(7, None)], Some(499), Some(7), 500, None, &[7], &[]);
    chk(&[(7, Some(500))], None, Some(9), 900, None, &[], &[]);
    chk(&[(7, Some(500))], Some(499), Some(6), 499, None, &[], &[]);
    chk(&[(7, Some(500))], Some(500), Some(6), 499, fr, &[], &[7]);
    chk(&[(7, Some(500))], Some(500), Some(9), 900, fr, &[], &[7]);
    chk(
        &[(7, None), (8, None)],
        Some(1_000),
        Some(6),
        ph,
        None,
        &[],
        &[],
    );
}

#[tokio::test]
async fn should_settle_landed_reused_used_and_purged_deposits_in_store() {
    let ver = PlatformVersion::latest();
    let floor = token_pool_batch_credit_floor(DEPOSIT_NUM_ACTIONS, ver).expect("floor");
    let dep = depositor();

    let s = TestTables::new();
    on(&s, |c| {
        record_deposit(c, &dep, 7, [0xA1; 32])?;
        record_deposit(c, &dep, 7, [0xA2; 32])
    })
    .await;
    scanned(&s, &[[0xA2; 32]], 1, 400).await;
    let silent = sdk_with(ver, None, None, None).await;
    let res = settle_pending_deposits(&silent, &s, &dep)
        .await
        .expect("landed");
    assert_eq!(res, DepositNonce::Fresh);
    assert!(recorded_nonces(&s, dep).await.is_empty());

    let partial = TestTables::new();
    scanned(&partial, &[[0xB0; 32]], 2, 400).await;
    assert_eq!(pend(&partial).await.covered_through, None);

    let s = TestTables::new();
    on(&s, |c| record_deposit(c, &dep, 7, [0xA1; 32])).await;
    assert_eq!(prep(&sdk_pool(ver, Some(floor), 6).await, &s, 0).await, 7);
    let used = sdk_pool(ver, Some(floor), 7).await;
    let e = refused(&used, &s, 0).await;
    assert!(
        matches!(e, E::ShieldedIdentityDebitPending { identity_id } if identity_id == IDENTITY)
    );
    assert_eq!(
        pend(&s).await.consumed_heights,
        BTreeMap::from([(7, Some(PROOF_HEIGHT))])
    );
    scanned(&s, &[[0xB0; 32]], 1, PROOF_HEIGHT).await;
    assert_eq!(prep(&used, &s, 0).await, 8);
    assert!(recorded_nonces(&s, dep).await.is_empty());

    on(&s, |c| record_deposit(c, &dep, 7, [0xA1; 32])).await;
    let d2 = TokenPoolDepositor {
        identity_id: Identifier::from([0x72; 32]),
        ..dep
    };
    let d3 = TokenPoolDepositor {
        token_contract_position: 1,
        ..dep
    };
    assert!(recorded_nonces(&s, d2).await.is_empty() && recorded_nonces(&s, d3).await.is_empty());
    on(&s, |c| purge_all(c).map_err(storage("clear"))).await;
    assert_eq!(recorded_nonces(&s, dep).await, vec![7]);
    on(&s, |c| purge_wallet(c, WALLET).map_err(storage("purge"))).await;
    assert!(recorded_nonces(&s, dep).await.is_empty());
}

#[tokio::test]
async fn should_manage_deposit_records_across_broadcasts_and_verify_pool_proofs() {
    use StateTransitionProofResult as PR;
    let (dep, s) = (depositor(), TestTables::new());
    let st = StateTransition::Batch(deposit_batch(DepositKind::Shield, [0xA1; 32], 7));
    let na = Arc::new(sdk_without_addresses());
    let e = dispatch_recorded_deposit(&na, &s, &dep, 7, &st, TOKEN_SHIELD_OPERATION)
        .await
        .expect_err("e");
    assert!(
        matches!(e, E::ShieldedBroadcastFailed(_)) && recorded_nonces(&s, dep).await.is_empty()
    );

    let cases = [
        (DepositKind::Shield, [0xA1; 32], 7, TOKEN_SHIELD_OPERATION),
        (
            DepositKind::Purchase,
            [0xC1; 32],
            9,
            TOKEN_PURCHASE_TO_POOL_OPERATION,
        ),
        (
            DepositKind::Mint,
            [0xD1; 32],
            9,
            TOKEN_MINT_TO_POOL_OPERATION,
        ),
    ];
    for (kind, cmx, nonce, op) in cases {
        let s = TestTables::new();
        let st = StateTransition::Batch(deposit_batch(kind, cmx, nonce));
        assert_eq!(deposit_commitment(&st), Some(cmx));
        let (refusing, _port) = sdk_refusing_connections();
        let e = dispatch_recorded_deposit(&Arc::new(refusing), &s, &dep, nonce, &st, op)
            .await
            .expect_err("r");
        assert!(matches!(e, E::ShieldedSpendUnconfirmed { operation, .. } if operation == op));
        assert_eq!(recorded_nonces(&s, dep).await, vec![nonce]);
        assert!(pend(&s).await.landed.is_empty());
        scanned(&s, &[cmx], 1, 400).await;
        assert_eq!(pend(&s).await.landed, BTreeSet::from([nonce]));
    }

    let tok = dep.token_id();
    let own = PR::VerifiedTokenShieldedPoolBalance(tok, 1_000);
    let bads = [
        PR::VerifiedTokenShieldedPoolBalance(Identifier::from([0x99; 32]), 1_000),
        PR::VerifiedTokenBalance(Identifier::from(IDENTITY), 1_000),
        PR::VerifiedTokenGroupActionWithShieldedPoolBalance(
            1,
            GroupActionStatus::ActionActive,
            Some(1_000),
        ),
    ];
    for op in [
        TOKEN_PURCHASE_TO_POOL_OPERATION,
        TOKEN_MINT_TO_POOL_OPERATION,
    ] {
        expect_pool_balance_proof(&own, tok, op).expect("own");
        for other in &bads {
            let e = expect_pool_balance_proof(other, tok, op).expect_err("mismatch");
            assert!(matches!(e, E::ShieldedSpendUnconfirmed { operation, .. } if operation == op));
            assert_eq!(e.payment_delivery(), PaymentDelivery::MaybeSent);
        }
    }
}

#[tokio::test]
async fn should_enforce_solo_minting_rules_and_fee_floor_before_watching_or_proving() {
    let (dep, id, ver) = (
        depositor(),
        Identifier::from(IDENTITY),
        PlatformVersion::latest(),
    );
    let floor = token_pool_batch_credit_floor(DEPOSIT_NUM_ACTIONS, ver).expect("floor");
    let ng = BTreeMap::new;

    let named = mint_contract(Takers::Identity(id), ng(), None, true);
    ensure_identity_may_mint_to_pool(&named, &dep).expect("named");
    let DataContract::V1(mut owned) = mint_contract(Takers::ContractOwner, ng(), None, true) else {
        panic!("v1")
    };
    owned.owner_id = id;
    ensure_identity_may_mint_to_pool(&DataContract::V1(owned), &dep).expect("owner");
    let grp = mint_contract(Takers::Group(0), group(2, 2), None, true);
    ensure_identity_may_mint_to_pool(&grp, &dep).expect("group");

    let deny = |t, g, mg, dest, fixed: bool| {
        let c = mint_contract(t, g, mg, dest);
        let e = ensure_identity_may_mint_to_pool(&c, &dep).expect_err("denied");
        assert!(matches!(
            &e,
            E::TokenMintToPoolNotPermitted { token_id, identity_id, reason }
                if (*token_id, *identity_id) == (dep.token_id(), id) && (!fixed || reason.contains("fixed destination"))
        ));
        assert_eq!(e.payment_delivery(), PaymentDelivery::NotSent);
    };
    let owner = Identifier::from(CONTRACT_OWNER);
    deny(Takers::NoOne, ng(), None, true, false);
    deny(Takers::ContractOwner, ng(), None, true, false);
    deny(Takers::Identity(owner), ng(), None, true, false);
    deny(Takers::Group(0), group(1, 2), None, true, false);
    deny(Takers::MainGroup, group(1, 2), Some(0), true, false);
    deny(Takers::MainGroup, group(2, 2), None, true, false);
    deny(Takers::Identity(id), ng(), None, false, true);

    let s = TestTables::new();
    let restr = sdk_pool(ver, Some(floor), 3).await;
    let e = mint_err(&restr, &s, Some("note".into())).await;
    assert!(matches!(e, E::TokenMintToPoolNotPermitted { .. }));
    assert!(recorded_nonces(&s, dep).await.is_empty() && watch_count(&s).await == 0);

    let short = sdk_with(ver, Some(named.clone()), Some(floor - 1), Some(3)).await;
    assert_short(&mint_err(&short, &s, None).await, floor, floor - 1);

    let ok = sdk_with(ver, Some(named), Some(floor), Some(3)).await;
    let n = prepare_deposit(&ok, &s, &dep, 0, |c| {
        ensure_identity_may_mint_to_pool(c, &dep)
    })
    .await
    .expect("ok");
    assert_eq!(n, 4);
}
