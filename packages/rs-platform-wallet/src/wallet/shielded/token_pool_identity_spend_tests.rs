use dash_sdk::query_types::{
    IdentityBalance, IdentityContractNonceFetcher, ShieldedAnchors, TokenShieldedPoolQuery,
};
use dash_sdk::Error as SdkError;
use dpp::data_contract::DataContract;
use dpp::fee::Credits;
use dpp::state_transition::validate_state_transition_size;
use dpp::version::feature_initial_protocol_versions::TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION;
use simple_signer::signer::SimpleSigner;

use super::*;
use crate::broadcast_outcome::test_sdks::{sdk_refusing_connections, sdk_without_addresses};
use crate::error::PlatformWalletError as E;
use crate::wallet::shielded::note_selection::max_bundle_actions;
use crate::wallet::shielded::test_kit::{test_keys, UnreachableProver};
use crate::wallet::shielded::token_pool::{
    insert_note_for_test, orphaned_reservations, purge_all, purge_subwallet, purge_wallet, storage,
};
use crate::wallet::shielded::token_pool_identity::tests::{
    authentication_key, base_tx, count_rows, mock_sdk_base, on, seed_scan, tok_note,
    token_contract, TestTables, CONTRACT, IDENTITY, PROOF_HEIGHT, WALLET,
};
use crate::wallet::shielded::token_pool_identity::token_pool_batch_credit_floor;
use crate::PaymentDelivery;

const NONCE: IdentityNonce = 7;
const ANCHOR: [u8; 32] = [0xA7; 32];
const ANCHOR_HEIGHT: u64 = PROOF_HEIGHT - 10;
const ACT_V: u32 = TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION;

fn spender() -> TokenPoolIdentitySpender {
    TokenPoolIdentitySpender {
        wallet_id: WALLET,
        account: 0,
        identity_id: Identifier::from(IDENTITY),
        data_contract_id: Identifier::from(CONTRACT),
        token_contract_position: 0,
    }
}

fn note(index: u8, value: u64) -> TokenPoolNote {
    let sp = spender();
    tok_note(sp.subwallet(), sp.token_id(), u64::from(index), value, 0x9C)
}

async fn insert_notes(s: &RwLock<TestTables>, notes: &[TokenPoolNote]) {
    on(s, |c| {
        notes.iter().try_for_each(|n| insert_note_for_test(c, n))
    })
    .await;
}

async fn held_notes(s: &RwLock<TestTables>) -> i64 {
    let sql = "SELECT COUNT(*) FROM shielded_token_pool_notes WHERE reserved_by IS NOT NULL";
    on(s, |c| {
        c.query_row(sql, [], |r| r.get(0)).map_err(storage("holds"))
    })
    .await
}

async fn records(s: &RwLock<TestTables>) -> Vec<OpenSpend> {
    on(s, |c| open_spends(c)).await
}

async fn scanned(s: &RwLock<TestTables>, leaves: u8, count: u64, h: u64) {
    let cmxs: Vec<_> = (0..leaves).map(|p| [p.wrapping_add(1); 32]).collect();
    seed_scan(s, spender().token_id(), &cmxs, count, h).await;
}

#[derive(Default)]
struct Answers {
    contract: Option<DataContract>,
    anchors: Option<Vec<[u8; 32]>>,
    credits: Option<Credits>,
    no_balance: bool,
    nonce: Option<IdentityNonce>,
}

fn ans(nonce: Option<IdentityNonce>, anchors: Option<Vec<[u8; 32]>>) -> Answers {
    Answers {
        nonce,
        anchors,
        ..Answers::default()
    }
}

async fn sdk_with(ver: &'static PlatformVersion, a: Answers) -> Arc<Sdk> {
    let mut sdk = mock_sdk_base(ver);
    let (cid, iid) = (Identifier::from(CONTRACT), Identifier::from(IDENTITY));
    if let Some(c) = a.contract {
        sdk.mock().expect_fetch(cid, Some(c)).await.expect("c");
    }
    if let Some(anc) = a.anchors {
        let q = TokenShieldedPoolQuery {
            token_id: spender().token_id(),
        };
        sdk.mock()
            .expect_fetch(q, Some(ShieldedAnchors(anc)))
            .await
            .expect("a");
    }
    if let Some(c) = a.credits {
        sdk.mock()
            .expect_fetch::<IdentityBalance, Identifier>(iid, Some(c))
            .await
            .expect("b");
    }
    if a.no_balance {
        sdk.mock()
            .expect_fetch::<IdentityBalance, Identifier>(iid, None)
            .await
            .expect("nb");
    }
    if let Some(n) = a.nonce {
        sdk.mock()
            .expect_fetch((iid, cid), Some(IdentityContractNonceFetcher(n)))
            .await
            .expect("n");
    }
    Arc::new(sdk)
}

fn serving(credits: Credits) -> Answers {
    Answers {
        contract: Some(token_contract(true)),
        anchors: Some(vec![ANCHOR]),
        credits: Some(credits),
        no_balance: false,
        nonce: Some(3),
    }
}

async fn refused(sdk: &Arc<Sdk>, s: &RwLock<TestTables>, amt: TokenAmount) -> E {
    let e = submit_identity_signed_token_pool_spend(
        sdk,
        s,
        &spender(),
        amt,
        TOKEN_TRANSFER_OPERATION,
        max_transfer_notes,
        |_, _| async { panic!("not built") },
    )
    .await
    .expect_err("refused");
    assert_eq!(e.payment_delivery(), PaymentDelivery::NotSent);
    match e {
        E::RefusedBeforeDispatch { source } => *source,
        other => other,
    }
}

fn transfer_batch() -> StateTransition {
    let sp = spender();
    let base = base_tx(
        NONCE,
        sp.token_contract_position,
        sp.data_contract_id,
        sp.token_id(),
    );
    let xfer = TokenShieldedTransferTransition::V0(TokenShieldedTransferTransitionV0 {
        base,
        actions: vec![largest_action(); 2],
        anchor: ANCHOR,
        ..Default::default()
    });
    StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: sp.identity_id,
        transitions: vec![BatchedTransition::Token(TokenTransition::ShieldedTransfer(
            xfer,
        ))],
        ..Default::default()
    }))
}

fn built(anchor_height: u64) -> BuiltSpend {
    BuiltSpend {
        state_transition: transfer_batch(),
        nonce: NONCE,
        anchor: ANCHOR,
        anchor_height,
    }
}

async fn reserve(s: &RwLock<TestTables>, amt: u64) -> TokenNoteReservation {
    let sp = spender();
    reserve_token_notes(&*s.read().await, sp.subwallet(), sp.token_id(), amt, 16)
        .expect("res")
        .1
}

async fn open_spend_at(s: &RwLock<TestTables>, ah: u64) -> [u8; 32] {
    insert_notes(s, &[note(0, 10)]).await;
    let mk = reserve(s, 10).await.marker();
    on(s, |c| record_spend(c, &spender(), mk, &built(ah))).await;
    mk
}

async fn settle(sdk: &Arc<Sdk>, s: &RwLock<TestTables>) {
    settle_spends(sdk, s).await.expect("settle");
}

fn held_spend() -> OpenSpend {
    let sp = spender();
    OpenSpend {
        id: sp.subwallet(),
        token_id: sp.token_id(),
        marker: [1; 32],
        identity_id: sp.identity_id,
        data_contract_id: sp.data_contract_id,
        nonce: NONCE,
        anchor: ANCHOR,
        anchor_height: ANCHOR_HEIGHT,
        transition: Vec::new(),
        consumed_height: None,
        anchor_gone_height: None,
        rebroadcasts: 0,
        held_notes: 1,
        spent_notes: 0,
    }
}

#[test]
fn should_size_transfer_batches_and_judge_anchors_and_nonces_accurately() {
    use AnchorVerdict as A;
    use NonceSettlement as N;
    let (v14, pv) = (
        PlatformVersion::get(ACT_V).expect("v14"),
        PlatformVersion::latest(),
    );
    let (a14, alat) = (
        max_transfer_notes(v14).expect("l"),
        max_transfer_notes(pv).expect("l"),
    );
    assert!(a14 >= 2 && a14 < alat && alat == max_bundle_actions(pv));
    let fits = |n| {
        let s = transfer_batch_wire_size(token_pool_spend_token_actions(n)).expect("s");
        validate_state_transition_size(s, v14).is_ok()
    };
    assert!(fits(a14) && !fits(a14 + 1));

    let sz = spend_sizing_version(pv, Some(ACT_V));
    assert_eq!(sz.protocol_version, ACT_V);
    assert!(max_transfer_notes(sz).expect("l") < alat);
    assert_eq!(
        spend_sizing_version(pv, None).protocol_version,
        pv.protocol_version
    );
    assert_eq!(
        spend_sizing_version(pv, Some(u32::MAX)).protocol_version,
        pv.protocol_version
    );

    let (w, wo) = (HashSet::from([ANCHOR]), HashSet::from([[0x01; 32]]));
    let ca = |g, cov, set, h, exp| {
        let sp = OpenSpend {
            anchor_gone_height: g,
            ..held_spend()
        };
        assert_eq!(judge_anchor(&sp, cov, set, h), exp);
    };
    ca(None, Some(900), &w, 600, A::Recorded);
    ca(None, Some(900), &wo, ANCHOR_HEIGHT - 1, A::Unknown);
    ca(None, None, &wo, 600, A::AwaitingScan(600));
    ca(None, Some(599), &wo, 600, A::AwaitingScan(600));
    ca(None, Some(600), &wo, 600, A::Pruned);
    ca(Some(550), Some(540), &w, 600, A::AwaitingScan(550));
    ca(Some(550), Some(550), &w, 600, A::Pruned);

    let aw = N::AwaitingScan {
        consumed_height: 500,
        newly_consumed: true,
    };
    let cn = |k, c, p, h, e| assert_eq!(IdentityNonceSettlement::judge(NONCE, k, c, p, h), e);
    cn(None, Some(900), None, 500, N::Executable);
    cn(None, Some(900), Some(NONCE - 1), 500, N::Executable);
    cn(None, None, Some(NONCE), 500, aw);
    cn(None, Some(499), Some(NONCE), 500, aw);
    cn(None, Some(500), Some(NONCE), 500, N::Settled);
    cn(Some(400), Some(450), Some(NONCE - 1), 500, N::Settled);
}

#[tokio::test]
async fn should_refuse_invalid_spends_before_proving_without_holding_notes() {
    let pv = PlatformVersion::latest();
    let v14 = PlatformVersion::get(ACT_V).expect("v14");
    let v13 = PlatformVersion::get(ACT_V - 1).expect("v13");

    let s = TestTables::new();
    insert_notes(&s, &[note(0, 10), note(1, 5)]).await;
    let e = refused(&sdk_with(v13, serving(u64::MAX)).await, &s, 5).await;
    assert!(matches!(
        e,
        E::Sdk(SdkError::ProtocolVersionNotActive {
            required: ACT_V,
            ..
        })
    ));
    let ok = sdk_with(pv, serving(u64::MAX)).await;
    assert!(matches!(
        refused(&ok, &s, 0).await,
        E::ShieldedBuildError(_)
    ));
    let np = sdk_with(
        pv,
        Answers {
            contract: Some(token_contract(false)),
            ..serving(u64::MAX)
        },
    )
    .await;
    assert!(matches!(
        refused(&np, &s, 5).await,
        E::TokenShieldedPoolDisabled { .. }
    ));
    let e = refused(&ok, &s, 16).await;
    assert!(matches!(
        e,
        E::TokenShieldedInsufficientBalance {
            available: 15,
            required: 16,
            ..
        }
    ));
    assert_eq!(held_notes(&s).await, 0);

    let lim = max_transfer_notes(v14).expect("limit");
    let ms = TestTables::new();
    insert_notes(
        &ms,
        &(0..=lim as u8).map(|i| note(i, 1)).collect::<Vec<_>>(),
    )
    .await;
    let e = refused(&sdk_with(v14, serving(u64::MAX)).await, &ms, lim as u64 + 1).await;
    assert!(
        matches!(e, E::ShieldedTooManyNotes { required_notes: r, max_notes: m } if (r, m) == (lim + 1, lim))
    );
    assert_eq!(held_notes(&ms).await, 0);

    let fl = |a| token_pool_batch_credit_floor(a, pv).expect("floor");
    assert!(fl(3) > fl(2));
    let nb = Answers {
        credits: None,
        no_balance: true,
        ..serving(0)
    };
    let cases = [
        (
            vec![note(0, 10)],
            10,
            serving(fl(2) - 1),
            Some((fl(2), fl(2) - 1)),
        ),
        (
            vec![note(0, 1), note(1, 1), note(2, 1)],
            3,
            serving(fl(2)),
            Some((fl(3), fl(2))),
        ),
        (vec![note(0, 10)], 10, nb, None),
    ];
    for (ns, amt, a, exp) in cases {
        let s = TestTables::new();
        insert_notes(&s, &ns).await;
        let e = refused(&sdk_with(pv, a).await, &s, amt).await;
        match exp {
            Some((r, av)) => assert!(
                matches!(e, E::InsufficientIdentityCredits { required, available, .. } if (required, available) == (r, av))
            ),
            None => assert!(matches!(e, E::IdentityBalanceUnavailable(_))),
        }
        assert_eq!(held_notes(&s).await, 0);
    }

    let u = TestTables::new();
    insert_notes(&u, &[note(0, 10)]).await;
    scanned(&u, 1, 1, PROOF_HEIGHT).await;
    assert!(matches!(
        refused(&ok, &u, 10).await,
        E::ShieldedNoRecordedAnchor(_)
    ));
    assert!(held_notes(&u).await == 0 && records(&u).await.is_empty());
    assert_eq!(
        on(&u, |c| count_rows(c, "shielded_token_pool_watches")).await,
        1
    );

    let keys = test_keys(7, 0);
    let rcpt = default_orchard_address(&keys.viewing_keys()).expect("addr");
    let (sp, ak, sig) = (spender(), authentication_key(), SimpleSigner::default());
    let e = token_shielded_transfer_from_identity(
        &ok,
        &u,
        &sp,
        &keys,
        &ak,
        &rcpt,
        11,
        &sig,
        &UnreachableProver,
    )
    .await
    .expect_err("insuff");
    assert_eq!(e.payment_delivery(), PaymentDelivery::NotSent);
    assert!(held_notes(&u).await == 0 && records(&u).await.is_empty());
}

#[tokio::test]
async fn should_protect_recorded_spends_from_sweep_and_unwind_undelivered_ones() {
    let (s, sp, op) = (TestTables::new(), spender(), TOKEN_TRANSFER_OPERATION);
    insert_notes(&s, &[note(0, 10)]).await;
    let na = Arc::new(sdk_without_addresses());
    let b = built(ANCHOR_HEIGHT);
    let e = dispatch_recorded_spend(&na, &s, &sp, reserve(&s, 10).await, &b, op)
        .await
        .expect_err("e");
    assert!(
        matches!(e, E::ShieldedBroadcastFailed(_))
            && records(&s).await.is_empty()
            && held_notes(&s).await == 0
    );

    let res = reserve(&s, 10).await;
    let mk = res.marker();
    let (refusing, _port) = sdk_refusing_connections();
    let e = dispatch_recorded_spend(&Arc::new(refusing), &s, &sp, res, &b, op)
        .await
        .expect_err("r");
    assert!(matches!(
        e,
        E::ShieldedSpendUnconfirmed {
            operation: TOKEN_TRANSFER_OPERATION,
            ..
        }
    ));
    let k = records(&s).await;
    assert_eq!(
        (k.len(), k[0].marker, k[0].nonce, k[0].anchor),
        (1, mk, NONCE, ANCHOR)
    );
    assert_eq!(
        (k[0].anchor_height, k[0].held_notes, held_notes(&s).await),
        (ANCHOR_HEIGHT, 1, 1)
    );
    assert_eq!(
        StateTransition::deserialize_from_bytes_trusted(&k[0].transition).expect("b"),
        transfer_batch()
    );

    scanned(&s, 1, 1, 100).await;
    let (id, tok) = (sp.subwallet(), sp.token_id());
    let (owners, pools) = (BTreeSet::from([id]), BTreeSet::from([tok]));
    let live = on(&s, |c| open_spend_markers(c)).await;
    assert_eq!(live, BTreeSet::from([mk]));
    let orph = on(&s, |c| {
        orphaned_reservations(c, &owners, &pools, 100, &live)
    })
    .await;
    assert!(orph.is_empty());
    on(&s, |c| forget_spend(c, id, tok, mk)).await;
    let live = on(&s, |c| open_spend_markers(c)).await;
    let o = on(&s, |c| {
        orphaned_reservations(c, &owners, &pools, 100, &live)
    })
    .await
    .into_iter()
    .next()
    .expect("o");
    assert_eq!((o.marker, o.record_saved), (mk, false));
}

#[tokio::test]
async fn should_settle_open_spends_locally_by_rebroadcast_by_anchor_and_by_nonce() {
    let ver = PlatformVersion::latest();
    let silent = sdk_with(ver, Answers::default()).await;
    let no_anc = sdk_with(ver, ans(Some(NONCE - 1), None)).await;
    let live = sdk_with(ver, ans(Some(NONCE - 1), Some(vec![[0x01; 32], ANCHOR]))).await;
    let pruned = sdk_with(ver, ans(Some(NONCE - 1), Some(vec![[0x01; 32]]))).await;
    let used = sdk_with(ver, ans(Some(NONCE), None)).await;

    for sql in [
        "UPDATE shielded_token_pool_notes SET spent = 1",
        "DELETE FROM shielded_token_pool_notes",
    ] {
        let s = TestTables::new();
        open_spend_at(&s, ANCHOR_HEIGHT).await;
        on(&s, |c| exec(c, sql, [], "sql")).await;
        settle(&silent, &s).await;
        assert!(records(&s).await.is_empty());
    }

    let s = TestTables::new();
    open_spend_at(&s, ANCHOR_HEIGHT).await;
    scanned(&s, 1, 1, PROOF_HEIGHT).await;
    settle(&silent, &s).await;
    settle(&no_anc, &s).await;
    assert_eq!(records(&s).await.len(), 1);
    settle(&live, &s).await;
    let k = records(&s).await;
    assert_eq!(
        (
            k.len(),
            k[0].consumed_height,
            k[0].anchor_gone_height,
            k[0].rebroadcasts
        ),
        (1, None, None, 1)
    );
    for _ in 0..MAX_REBROADCASTS + 2 {
        settle(&live, &s).await;
    }
    assert_eq!(records(&s).await[0].rebroadcasts, MAX_REBROADCASTS);

    let s = TestTables::new();
    open_spend_at(&s, ANCHOR_HEIGHT).await;
    scanned(&s, 1, 1, PROOF_HEIGHT - 1).await;
    settle(&pruned, &s).await;
    let k = records(&s).await;
    assert_eq!(
        (k.len(), k[0].anchor_gone_height, k[0].rebroadcasts),
        (1, Some(PROOF_HEIGHT), 0)
    );
    settle(&live, &s).await;
    assert_eq!(records(&s).await[0].rebroadcasts, 0);
    scanned(&s, 1, 1, PROOF_HEIGHT).await;
    settle(&silent, &s).await;
    assert!(records(&s).await.is_empty());

    let s = TestTables::new();
    open_spend_at(&s, PROOF_HEIGHT + 1).await;
    scanned(&s, 1, 1, PROOF_HEIGHT + 1).await;
    settle(&pruned, &s).await;
    let k = records(&s).await;
    assert_eq!(
        (k.len(), k[0].anchor_gone_height, k[0].rebroadcasts),
        (1, None, 0)
    );

    let s = TestTables::new();
    open_spend_at(&s, ANCHOR_HEIGHT).await;
    scanned(&s, 1, 1, PROOF_HEIGHT - 1).await;
    settle(&used, &s).await;
    assert_eq!(records(&s).await[0].consumed_height, Some(PROOF_HEIGHT));
    scanned(&s, 1, 2, PROOF_HEIGHT).await;
    settle(&used, &s).await;
    assert_eq!(records(&s).await.len(), 1);
    scanned(&s, 2, 2, PROOF_HEIGHT).await;
    settle(&no_anc, &s).await;
    assert!(records(&s).await.is_empty());
}

#[tokio::test]
async fn should_track_accounts_with_open_spends_and_drop_records_on_purge() {
    let s = TestTables::new();
    assert!(on(&s, |c| accounts_with_open_spends(c, WALLET))
        .await
        .is_empty());
    open_spend_at(&s, ANCHOR_HEIGHT).await;
    assert_eq!(
        on(&s, |c| accounts_with_open_spends(c, WALLET)).await,
        BTreeSet::from([0])
    );
    assert!(on(&s, |c| accounts_with_open_spends(c, [0x12; 32]))
        .await
        .is_empty());

    type Purge = fn(&mut Connection) -> rusqlite::Result<()>;
    let cases: [(Option<Purge>, Purge); 3] = [
        (
            Some(|c| purge_subwallet(c, SubwalletId::new(WALLET, 1))),
            |c| purge_subwallet(c, spender().subwallet()),
        ),
        (Some(|c| purge_wallet(c, [0x12; 32])), |c| {
            purge_wallet(c, WALLET)
        }),
        (None, purge_all),
    ];
    for (keep, drop_fn) in cases {
        let s = TestTables::new();
        open_spend_at(&s, ANCHOR_HEIGHT).await;
        if let Some(k) = keep {
            on(&s, |c| k(c).map_err(storage("p"))).await;
            assert_eq!(records(&s).await.len(), 1);
        }
        on(&s, |c| drop_fn(c).map_err(storage("p"))).await;
        assert!(records(&s).await.is_empty());
    }
}
