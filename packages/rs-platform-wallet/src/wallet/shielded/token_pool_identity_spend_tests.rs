use crate::test_support::prelude::*;
use dash_sdk::{
    platform::transition::broadcast_request::BroadcastRequestForStateTransition,
    query_types::{ShieldedAnchors, TokenShieldedPoolQuery},
    SdkBuilder,
};
use dpp::{
    consensus::{
        state::{identity::IdentityInsufficientBalanceError, state_error::StateError},
        ConsensusError,
    },
    data_contract::{
        associated_token::{
            token_configuration::{v0::TokenConfigurationV0, v1::TokenConfigurationV1},
            token_perpetual_distribution::distribution_function::MAX_DISTRIBUTION_PARAM,
        },
        change_control_rules::{
            authorized_action_takers::AuthorizedActionTakers, v0::ChangeControlRulesV0,
            ChangeControlRules,
        },
        group::{v0::GroupV0, Group},
        DataContract, GroupContractPosition, TokenConfiguration,
    },
    util::hash::hash_single,
    version::feature_initial_protocol_versions::TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
};

use super::*;
use crate::write_evidence::test_waits::{metadata, waited_at};
use dash_sdk::dapi_grpc::platform::v0::wait_for_state_transition_result_response::wait_for_state_transition_result_response_v1::Result as WaitAnswer;
use dash_sdk::dapi_grpc::platform::v0::wait_for_state_transition_result_response::WaitForStateTransitionResultResponseV1;
use dpp::state_transition::proof_result::StateTransitionProofOutcome;
use crate::{
    broadcast_outcome::test_sdks::{sdk_refusing, sdk_refusing_connections, sdk_without_addresses},
    wallet::shielded::{
        dispatch::{
            tests::{RecordingHook, SilentHook, StopDuringAdmit},
            DispatchedNote, DispatchedTokenSpend, ShieldedDispatchKind, ShieldedDispatchPayload,
        },
        rebroadcast_pace::{MAX_REBROADCASTS, REBROADCAST_REFILL_BLOCKS},
        token_pool::{
            insert_note_for_test, orphaned_reservations, purge_subwallet, purge_wallet,
            restart_scans,
        },
        token_pool_identity::tests::{
            on, token_contract, TestTables, UnreachableProver, CONTRACT, IDENTITY, KEY_TYPE,
            PROOF_HEIGHT, WALLET,
        },
    },
    PaymentDelivery,
};

const NONCE: IdentityNonce = 7;
const ANCHOR: [u8; 32] = [0xA7; 32];
const ANCHOR_HEIGHT: u64 = PROOF_HEIGHT - 10;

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
    TokenPoolNote {
        id: spender().subwallet(),
        token_id: spender().token_id(),
        position: u64::from(index),
        cmx: [index.wrapping_add(1); 32],
        nullifier: [0x9C ^ index; 32],
        value,
        note_data: vec![0; 115],
        block_height: 1,
        is_spent: false,
        reserved_by: None,
    }
}

async fn insert_notes(store: &RwLock<TestTables>, notes: &[TokenPoolNote]) {
    on(store, |conn| {
        notes
            .iter()
            .try_for_each(|note| insert_note_for_test(conn, note))
    })
    .await;
}

async fn held_notes(store: &RwLock<TestTables>) -> i64 {
    on(store, |conn| {
        conn.query_row(
            "SELECT COUNT(*) FROM shielded_token_pool_notes WHERE reserved_by IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .map_err(storage("test holds"))
    })
    .await
}

async fn records(store: &RwLock<TestTables>) -> Vec<OpenSpend> {
    on(store, |conn| open_spends(conn)).await
}

async fn scanned(store: &RwLock<TestTables>, leaves: u8, count: u64, height: u64) {
    let token = spender().token_id();
    on(store, |conn| {
        for position in 0..leaves {
            conn.execute(
                "INSERT OR IGNORE INTO shielded_token_pool_leaves (token_id, position, cmx) \
                 VALUES (?1, ?2, ?3)",
                params![
                    token.as_slice(),
                    i64::from(position),
                    [position.wrapping_add(1); 32].as_slice()
                ],
            )
            .map_err(storage("test leaf"))?;
        }
        conn.execute(
            "INSERT INTO shielded_token_pool_scans (token_id, pool_note_count, scanned_height) \
             VALUES (?1, ?2, ?3) ON CONFLICT(token_id) DO UPDATE SET \
             pool_note_count = excluded.pool_note_count, \
             scanned_height = excluded.scanned_height",
            params![token.as_slice(), count as i64, height as i64],
        )
        .map_err(storage("test scan"))?;
        Ok(())
    })
    .await;
}

/// What the mock network answers a spend with; a `None` leaves the read without an answer,
/// which fails it.
#[derive(Default)]
struct Answers {
    contract: Option<DataContract>,
    anchors: Option<Vec<[u8; 32]>>,
    credits: Option<Credits>,
    no_balance: bool,
    nonce: Option<IdentityNonce>,
}

async fn sdk_with(version: &'static PlatformVersion, answers: Answers) -> Arc<dash_sdk::Sdk> {
    let mut sdk = SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(version)
        .build()
        .unwrap();
    sdk.mock().set_response_height(PROOF_HEIGHT);
    if let Some(contract) = answers.contract {
        sdk.mock()
            .expect_fetch(Identifier::from(CONTRACT), Some(contract))
            .await
            .unwrap();
    }
    if let Some(anchors) = answers.anchors {
        sdk.mock()
            .expect_fetch(
                TokenShieldedPoolQuery {
                    token_id: spender().token_id(),
                },
                Some(ShieldedAnchors(anchors)),
            )
            .await
            .unwrap();
    }
    if let Some(credits) = answers.credits {
        sdk.mock()
            .expect_fetch::<IdentityBalance, Identifier>(Identifier::from(IDENTITY), Some(credits))
            .await
            .unwrap();
    }
    if answers.no_balance {
        sdk.mock()
            .expect_fetch::<IdentityBalance, Identifier>(Identifier::from(IDENTITY), None)
            .await
            .unwrap();
    }
    if let Some(nonce) = answers.nonce {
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

fn serving(credits: Credits) -> Answers {
    Answers {
        contract: Some(token_contract(true)),
        anchors: Some(vec![ANCHOR]),
        credits: Some(credits),
        no_balance: false,
        nonce: Some(3),
    }
}

fn transfer_kind() -> IdentitySpendKind {
    IdentitySpendKind::transfer()
}

async fn refused_spend(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<TestTables>,
    amount: TokenAmount,
) -> PlatformWalletError {
    let error = submit_identity_signed_token_pool_spend(
        sdk,
        store,
        None,
        &spender(),
        KEY_TYPE,
        amount,
        transfer_kind(),
        |_, _| async { panic!("nothing is built") },
    )
    .await
    .unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    match error {
        PlatformWalletError::RefusedBeforeDispatch { source } => *source,
        other => other,
    }
}

fn transfer_batch() -> StateTransition {
    let spender = spender();
    StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: spender.identity_id,
        transitions: vec![BatchedTransition::Token(TokenTransition::ShieldedTransfer(
            TokenShieldedTransferTransition::V0(TokenShieldedTransferTransitionV0 {
                base: TokenBaseTransition::V0(TokenBaseTransitionV0 {
                    identity_contract_nonce: NONCE,
                    token_contract_position: spender.token_contract_position,
                    data_contract_id: spender.data_contract_id,
                    token_id: spender.token_id(),
                    using_group_info: None,
                }),
                actions: vec![largest_action(); 2],
                anchor: ANCHOR,
                proof: vec![],
                binding_signature: [0; 64],
            }),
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

async fn reserve(store: &RwLock<TestTables>, amount: u64) -> TokenNoteReservation {
    let (_, reservation) = reserve_token_notes(
        &*store.read().await,
        spender().subwallet(),
        spender().token_id(),
        amount,
        16,
    )
    .unwrap();
    reservation
}

async fn open_spend(store: &RwLock<TestTables>) -> [u8; 32] {
    insert_notes(store, &[note(0, 10)]).await;
    let reservation = reserve(store, 10).await;
    let marker = reservation.marker();
    on(store, |conn| {
        record_spend(conn, &spender(), marker, &built(ANCHOR_HEIGHT))
    })
    .await;
    marker
}

fn held_spend() -> OpenSpend {
    OpenSpend {
        id: spender().subwallet(),
        token_id: spender().token_id(),
        marker: [1; 32],
        identity_id: spender().identity_id,
        data_contract_id: spender().data_contract_id,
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
fn should_fit_fewer_notes_in_one_batch_before_the_larger_transition_limit() {
    let v14 = PlatformVersion::get(TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION).unwrap();
    let latest = PlatformVersion::latest();

    let at_activation = max_transfer_notes(v14).unwrap();
    let now = max_transfer_notes(latest).unwrap();

    assert!(
        at_activation >= 2,
        "a transfer of two notes fits: {at_activation}"
    );
    assert!(at_activation < now, "{at_activation} notes then, {now} now");
    assert_eq!(now, max_bundle_actions(latest));
    let fits = |notes: usize| {
        let size = transfer_batch_wire_size(token_pool_spend_token_actions(notes)).unwrap();
        validate_state_transition_size(size, v14).is_ok()
    };
    assert!(fits(at_activation));
    assert!(!fits(at_activation + 1));
}

#[tokio::test]
async fn should_refuse_a_spend_before_token_pools_are_active() {
    let v13 = PlatformVersion::get(TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION - 1).unwrap();
    let sdk = sdk_with(v13, serving(u64::MAX)).await;
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;

    let error = refused_spend(&sdk, &store, 5).await;

    assert_matches!(
        error,
        PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive {
            required: TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
            ..
        })
    );
    assert_eq!(held_notes(&store).await, 0);
}

#[tokio::test]
async fn should_refuse_a_zero_amount_and_a_token_without_a_pool_holding_nothing() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;

    let sdk = sdk_with(PlatformVersion::latest(), serving(u64::MAX)).await;
    let error = refused_spend(&sdk, &store, 0).await;
    assert_matches!(error, PlatformWalletError::ShieldedBuildError(_));

    let no_pool = sdk_with(
        PlatformVersion::latest(),
        Answers {
            contract: Some(token_contract(false)),
            ..serving(u64::MAX)
        },
    )
    .await;
    let error = refused_spend(&no_pool, &store, 5).await;
    assert_matches!(error, PlatformWalletError::TokenShieldedPoolDisabled { .. });
    assert_eq!(held_notes(&store).await, 0);
}

#[tokio::test]
async fn should_refuse_an_amount_the_free_notes_do_not_cover_holding_nothing() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10), note(1, 5)]).await;
    let sdk = sdk_with(PlatformVersion::latest(), serving(u64::MAX)).await;

    let error = refused_spend(&sdk, &store, 16).await;

    assert_matches!(
        error,
        PlatformWalletError::TokenShieldedInsufficientBalance {
            available: 15,
            required: 16,
            ..
        }
    );
    assert_eq!(held_notes(&store).await, 0);
}

#[tokio::test]
async fn should_refuse_a_spend_needing_more_notes_than_one_batch_carries() {
    let v14 = PlatformVersion::get(TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION).unwrap();
    let limit = max_transfer_notes(v14).unwrap();
    let store = TestTables::new();
    let notes: Vec<TokenPoolNote> = (0..=limit as u8).map(|index| note(index, 1)).collect();
    insert_notes(&store, &notes).await;
    let sdk = sdk_with(v14, serving(u64::MAX)).await;

    let error = refused_spend(&sdk, &store, limit as u64 + 1).await;

    assert_matches!(
            error,
            PlatformWalletError::ShieldedTooManyNotes { required_notes, max_notes }
                if required_notes == limit + 1 && max_notes == limit);
    assert_eq!(held_notes(&store).await, 0);
}

#[tokio::test]
async fn should_ask_for_the_credits_of_a_bundle_of_the_reserved_notes_and_release_them() {
    let version = PlatformVersion::latest();
    let floor = |actions| token_pool_batch_credit_floor(actions, KEY_TYPE, version).unwrap();
    assert!(floor(3) > floor(2));

    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let short = sdk_with(version, serving(floor(2) - 1)).await;
    let error = refused_spend(&short, &store, 10).await;
    assert_matches!(
            error,
            PlatformWalletError::InsufficientIdentityCredits { required, available, .. }
                if required == floor(2) && available == floor(2) - 1);
    assert_eq!(held_notes(&store).await, 0);

    let store = TestTables::new();
    insert_notes(&store, &[note(0, 1), note(1, 1), note(2, 1)]).await;
    let short = sdk_with(version, serving(floor(2))).await;
    let error = refused_spend(&short, &store, 3).await;
    assert_matches!(
            error,
            PlatformWalletError::InsufficientIdentityCredits { required, .. }
                if required == floor(3));
    assert_eq!(held_notes(&store).await, 0);

    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let none = sdk_with(
        version,
        Answers {
            credits: None,
            no_balance: true,
            ..serving(0)
        },
    )
    .await;
    let error = refused_spend(&none, &store, 10).await;
    assert_matches!(error, PlatformWalletError::IdentityBalanceUnavailable(_));
    assert_eq!(held_notes(&store).await, 0);
}

#[tokio::test]
async fn should_release_the_notes_when_the_pool_does_not_record_their_root() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    scanned(&store, 1, 1, PROOF_HEIGHT).await;
    let sdk = sdk_with(PlatformVersion::latest(), serving(u64::MAX)).await;

    let error = refused_spend(&sdk, &store, 10).await;

    assert_matches!(error, PlatformWalletError::ShieldedNoRecordedAnchor(_));
    assert_eq!(held_notes(&store).await, 0);
    assert!(records(&store).await.is_empty());
    let watched: i64 = on(&store, |conn| {
        conn.query_row(
            "SELECT COUNT(*) FROM shielded_token_pool_watches",
            [],
            |row| row.get(0),
        )
        .map_err(storage("test watches"))
    })
    .await;
    assert_eq!(watched, 1);
}

/// A node that takes the spend's broadcast and answers its wait at `height` with `proved`,
/// read as the state the spend affects.
async fn sdk_confirming(proved: StateTransitionProofResult, height: u64) -> dash_sdk::Sdk {
    let mut sdk = fixtures::latest_sdk();
    let answer = WaitForStateTransitionResultResponseV1 {
        result: Some(WaitAnswer::Proof(Default::default())),
        metadata: Some(metadata(height)),
        ..Default::default()
    };
    sdk.mock()
        .expect_batch_wait(
            &transfer_batch(),
            answer.into(),
            Some(StateTransitionProofOutcome::affected_state(proved)),
        )
        .await
        .unwrap();
    sdk
}

/// An accepted identity-paid spend is `Submitted` with what its wait established, under the
/// step of its own kind: a transfer, an unshield to an identity and a burn each name theirs.
/// The wait shows the state the spend affects, not that it executed, and the record and the
/// notes stay for the scan.
#[tokio::test]
async fn should_hand_back_the_wait_of_an_accepted_spend_under_the_step_of_its_kind() {
    let recipient = Identifier::from([0x5E; 32]);
    let spent = || StateTransitionProofResult::VerifiedShieldedNullifiers(vec![]);
    let kinds = [
        (
            IdentitySpendKind::transfer(),
            WriteStep::TokenShieldedTransfer,
            spent(),
        ),
        (
            IdentitySpendKind::unshield(recipient),
            WriteStep::TokenUnshield,
            StateTransitionProofResult::VerifiedTokenBalance(recipient, 40),
        ),
        (
            IdentitySpendKind::burn(),
            WriteStep::TokenBurnFromPool,
            spent(),
        ),
    ];
    for (height, (kind, step, proved)) in (60u64..).zip(kinds) {
        let store = TestTables::new();
        insert_notes(&store, &[note(0, 10)]).await;
        let reservation = reserve(&store, 10).await;

        let accepted = dispatch_recorded_spend(
            &Arc::new(sdk_confirming(proved, height).await),
            &store,
            None,
            &spender(),
            reservation,
            &built(ANCHOR_HEIGHT),
            &kind,
        )
        .await
        .unwrap_or_else(|error| panic!("{}: {error:?}", kind.operation));

        assert_eq!(accepted.value, ShieldedTokenSpendOutcome::Submitted);
        assert_eq!(
            accepted.evidence,
            WriteEvidence::waited(step, waited_at(metadata(height))),
            "{}",
            kind.operation
        );
        assert_eq!(records(&store).await.len(), 1, "{}", kind.operation);
        assert_eq!(held_notes(&store).await, 1, "{}", kind.operation);
    }
}

#[tokio::test]
async fn should_take_back_the_record_and_the_notes_of_a_spend_that_was_never_delivered() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let reservation = reserve(&store, 10).await;

    let error = dispatch_recorded_spend(
        &Arc::new(sdk_without_addresses()),
        &store,
        None,
        &spender(),
        reservation,
        &built(ANCHOR_HEIGHT),
        &transfer_kind(),
    )
    .await
    .unwrap_err();

    assert_matches!(error, PlatformWalletError::ShieldedBroadcastFailed(_));
    assert!(records(&store).await.is_empty());
    assert_eq!(held_notes(&store).await, 0);
}

/// The host's hook is shown an identity-paid spend once its record is written, by the marker the
/// record and its notes carry. A refusal sends nothing and takes back the record and the notes.
#[tokio::test]
async fn should_take_back_the_record_and_the_notes_of_a_spend_a_dispatch_hook_refuses() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let reservation = reserve(&store, 10).await;
    let marker = reservation.marker();
    let hook = RecordingHook::new(false);
    let mut sdk = dash_sdk::Sdk::new_mock();

    let error = dispatch_recorded_spend(
        &Arc::new(sdk.clone()),
        &store,
        Some(SpendDispatch {
            hook: &hook,
            token_notes: &[note(0, 10)],
        }),
        &spender(),
        reservation,
        &built(ANCHOR_HEIGHT),
        &transfer_kind(),
    )
    .await
    .unwrap_err();

    assert_matches!(error, PlatformWalletError::ShieldedDispatchRefused { .. });
    let request = transfer_batch()
        .broadcast_request_for_state_transition()
        .unwrap();
    assert_eq!(sdk.mock().request_count(&request).await, 0);
    assert!(records(&store).await.is_empty());
    assert_eq!(held_notes(&store).await, 0);
    let st_bytes = transfer_batch().serialize_to_bytes().unwrap();
    let token_id = spender().token_id().to_buffer();
    assert_eq!(
        hook.shown(),
        [ShieldedDispatchPayload {
            kind: ShieldedDispatchKind::TokenTransfer { token_id },
            wallet_id: spender().wallet_id,
            account_index: spender().account,
            activity_id: marker,
            st_hash: hash_single(&st_bytes),
            st_bytes,
            anchor: ANCHOR,
            selected_notes: vec![],
            published_nullifiers: vec![],
            token_spend: Some(DispatchedTokenSpend {
                token_id,
                anchor: ANCHOR,
                selected_notes: vec![DispatchedNote::from(&note(0, 10))],
                published_nullifiers: vec![largest_action().nullifier; 2],
            }),
        }]
    );
}

/// An identity-paid spend dropped while its hook is awaited keeps its record and its notes: the
/// record holds them from the moment it is written.
#[tokio::test]
async fn should_keep_the_record_and_the_notes_of_a_spend_dropped_mid_hook() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let reservation = reserve(&store, 10).await;
    let marker = reservation.marker();
    let sdk = Arc::new(sdk_without_addresses());
    let (spender, spend, kind) = (spender(), built(ANCHOR_HEIGHT), transfer_kind());

    let mut send = Box::pin(dispatch_recorded_spend(
        &sdk,
        &store,
        Some(SpendDispatch::of_credit_spend(&SilentHook)),
        &spender,
        reservation,
        &spend,
        &kind,
    ));
    assert!(futures::poll!(&mut send).is_pending());
    drop(send);

    let kept = records(&store).await;
    assert_eq!(kept.len(), 1);
    assert_eq!((kept[0].marker, kept[0].rebroadcasts), (marker, 0));
    assert_eq!(held_notes(&store).await, 1);
    assert_eq!(
        on(&store, |conn| open_spend_markers(conn)).await,
        BTreeSet::from([marker]),
        "the sweep leaves the notes to the record"
    );
}

/// An identity-paid spend whose hook accepts it goes on to its broadcast.
#[tokio::test]
async fn should_broadcast_an_identity_paid_spend_its_dispatch_hook_accepts() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let reservation = reserve(&store, 10).await;
    let hook = RecordingHook::new(true);

    let error = dispatch_recorded_spend(
        &Arc::new(sdk_without_addresses()),
        &store,
        Some(SpendDispatch::of_credit_spend(&hook)),
        &spender(),
        reservation,
        &built(ANCHOR_HEIGHT),
        &transfer_kind(),
    )
    .await
    .unwrap_err();

    assert_matches!(error, PlatformWalletError::ShieldedBroadcastFailed(_));
    assert_eq!(hook.shown().len(), 1);
}

#[tokio::test]
async fn should_keep_the_record_and_the_notes_of_a_spend_whose_outcome_is_unknown() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let reservation = reserve(&store, 10).await;
    let marker = reservation.marker();
    let (refusing, _port) = sdk_refusing_connections();

    let error = dispatch_recorded_spend(
        &Arc::new(refusing),
        &store,
        None,
        &spender(),
        reservation,
        &built(ANCHOR_HEIGHT),
        &transfer_kind(),
    )
    .await
    .unwrap_err();

    assert_matches!(
        error,
        PlatformWalletError::ShieldedSpendUnconfirmed {
            operation: TOKEN_TRANSFER_OPERATION,
            ..
        }
    );
    let kept = records(&store).await;
    assert_eq!(kept.len(), 1);
    assert_eq!(
        (
            kept[0].marker,
            kept[0].nonce,
            kept[0].anchor,
            kept[0].anchor_height,
            kept[0].held_notes
        ),
        (marker, NONCE, ANCHOR, ANCHOR_HEIGHT, 1)
    );
    assert_eq!(
        StateTransition::deserialize_from_bytes_trusted(&kept[0].transition).unwrap(),
        transfer_batch()
    );
    assert_eq!(held_notes(&store).await, 1);
}

#[tokio::test]
async fn should_keep_a_hold_from_the_sweep_while_its_record_is_there() {
    let store = TestTables::new();
    let marker = open_spend(&store).await;
    scanned(&store, 1, 1, 100).await;
    let id = spender().subwallet();
    let owners = BTreeSet::from([id]);
    let scanned_pools = BTreeSet::from([spender().token_id()]);
    let tables = &store;
    let orphans = |live: BTreeSet<[u8; 32]>| {
        let owners = owners.clone();
        let scanned_pools = scanned_pools.clone();
        async move {
            on(tables, |conn| {
                orphaned_reservations(conn, &owners, &scanned_pools, 100, &live)
            })
            .await
        }
    };

    let live = on(&store, |conn| open_spend_markers(conn)).await;
    assert_eq!(live, BTreeSet::from([marker]));
    assert!(orphans(live).await.is_empty());

    on(&store, |conn| {
        forget_spend(conn, id, spender().token_id(), marker)
    })
    .await;
    let live = on(&store, |conn| open_spend_markers(conn)).await;
    let orphaned = orphans(live).await;
    assert_eq!(orphaned.len(), 1);
    let orphan = orphaned.into_iter().next().unwrap();
    assert_eq!(orphan.marker, marker);
    assert!(!orphan.record_saved);
}

#[tokio::test]
async fn should_settle_a_spend_whose_note_the_scan_saw_spent_without_asking_the_network() {
    let store = TestTables::new();
    open_spend(&store).await;
    on(&store, |conn| {
        conn.execute("UPDATE shielded_token_pool_notes SET spent = 1", [])
            .map_err(storage("test spent"))
    })
    .await;
    let silent = sdk_with(PlatformVersion::latest(), Answers::default()).await;

    settle_spends(&silent, &store, None, &CancellationToken::new())
        .await
        .unwrap();

    assert!(records(&store).await.is_empty());
}

#[tokio::test]
async fn should_drop_a_record_whose_notes_are_gone() {
    let store = TestTables::new();
    open_spend(&store).await;
    on(&store, |conn| {
        conn.execute("DELETE FROM shielded_token_pool_notes", [])
            .map_err(storage("test purge"))
    })
    .await;
    let silent = sdk_with(PlatformVersion::latest(), Answers::default()).await;

    settle_spends(&silent, &store, None, &CancellationToken::new())
        .await
        .unwrap();

    assert!(records(&store).await.is_empty());
}

#[tokio::test]
async fn should_keep_a_spend_whose_nonce_is_unused_and_whose_anchor_the_pool_records() {
    let store = TestTables::new();
    open_spend(&store).await;
    scanned(&store, 1, 1, PROOF_HEIGHT).await;
    let sdk = sdk_with(
        PlatformVersion::latest(),
        Answers {
            nonce: Some(NONCE - 1),
            anchors: Some(vec![[0x01; 32], ANCHOR]),
            ..Answers::default()
        },
    )
    .await;

    settle_spends(&sdk, &store, None, &CancellationToken::new())
        .await
        .unwrap();

    let kept = records(&store).await;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].consumed_height, None);
    assert_eq!(kept[0].anchor_gone_height, None);
    assert_eq!(kept[0].rebroadcasts, 1);
}

/// A sync asks the host's hook to admit each sending of an identity-paid spend, by the record's
/// marker and the transition's SHA-256, before it claims it. Not admitted, the record keeps its
/// notes and its count; admitted, it is sent as without a hook, and the hook is asked no more once
/// the sendings are used up.
#[tokio::test]
async fn should_send_an_identity_paid_spend_again_only_once_the_hook_admits_it() {
    let store = TestTables::new();
    let marker = open_spend(&store).await;
    let sdk = sdk_with(
        PlatformVersion::latest(),
        Answers {
            nonce: Some(NONCE - 1),
            anchors: Some(vec![ANCHOR]),
            ..Answers::default()
        },
    )
    .await;
    let cancel = CancellationToken::new();
    let question = (
        spender().wallet_id,
        spender().account,
        marker,
        hash_single(transfer_batch().serialize_to_bytes().unwrap()),
    );

    let refusing = RecordingHook::new(false);
    settle_spends(&sdk, &store, Some(&refusing), &cancel)
        .await
        .unwrap();
    let request = transfer_batch()
        .broadcast_request_for_state_transition()
        .unwrap();
    let mut mock = dash_sdk::Sdk::clone(&sdk);
    assert_eq!(refusing.asked(), [question]);
    assert_eq!(mock.mock().request_count(&request).await, 0);
    assert_eq!(records(&store).await[0].rebroadcasts, 0);
    assert_eq!(held_notes(&store).await, 1);

    let admitting = RecordingHook::new(true);
    for _ in 0..MAX_REBROADCASTS + 2 {
        settle_spends(&sdk, &store, Some(&admitting), &cancel)
            .await
            .unwrap();
    }
    assert_eq!(admitting.asked(), vec![question; MAX_REBROADCASTS as usize]);
    assert_ne!(mock.mock().request_count(&request).await, 0);
    assert_eq!(records(&store).await[0].rebroadcasts, MAX_REBROADCASTS);
}

/// A stop of the pass while the hook is asked sends nothing, whether the hook never answers or
/// answers after the stop.
#[tokio::test]
async fn should_send_no_identity_paid_spend_again_once_the_pass_is_stopped_during_admit() {
    let store = TestTables::new();
    open_spend(&store).await;
    let spend = records(&store).await.remove(0);
    let sdk = sdk_with(PlatformVersion::latest(), Answers::default()).await;
    for answer in [None, Some(true), Some(false)] {
        let cancel = CancellationToken::new();
        let hook = StopDuringAdmit {
            cancel: cancel.clone(),
            answer,
        };
        tokio::time::timeout(
            Duration::from_secs(30),
            rebroadcast(&sdk, &store, Some(&hook), &spend, MAX_REBROADCASTS, &cancel),
        )
        .await
        .expect("the sending ends")
        .unwrap();
        assert_eq!(records(&store).await[0].rebroadcasts, 0, "{answer:?}");
    }
}

#[tokio::test]
async fn should_stop_sending_a_spend_again_after_the_bounded_tries() {
    let store = TestTables::new();
    open_spend(&store).await;
    let sdk = sdk_with(
        PlatformVersion::latest(),
        Answers {
            nonce: Some(NONCE - 1),
            anchors: Some(vec![ANCHOR]),
            ..Answers::default()
        },
    )
    .await;

    for _ in 0..MAX_REBROADCASTS + 2 {
        settle_spends(&sdk, &store, None, &CancellationToken::new())
            .await
            .unwrap();
    }

    let kept = records(&store).await;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].rebroadcasts, MAX_REBROADCASTS);
}

/// A spend a node refuses for the fee its identity cannot pay yet uses up its first tries at
/// once. Its nonce stays unused and its anchor recorded, so without a later try its notes
/// would stay held after the identity is topped up.
#[tokio::test]
async fn should_send_a_spend_again_once_the_chain_moved_on_past_its_first_tries() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let marker = reserve(&store, 10).await.marker();
    let broadcast_height = PROOF_HEIGHT - 2 * REBROADCAST_REFILL_BLOCKS;
    on(&store, |conn| {
        record_spend(conn, &spender(), marker, &built(broadcast_height))
    })
    .await;
    let sdk = sdk_with(
        PlatformVersion::latest(),
        Answers {
            nonce: Some(NONCE - 1),
            anchors: Some(vec![ANCHOR]),
            ..Answers::default()
        },
    )
    .await;

    for _ in 0..MAX_REBROADCASTS + 3 {
        settle_spends(&sdk, &store, None, &CancellationToken::new())
            .await
            .expect("judged");
    }

    let kept = records(&store).await;
    assert_eq!(kept.len(), 1);
    assert_eq!(
        kept[0].rebroadcasts,
        MAX_REBROADCASTS + 2,
        "the blocks since its broadcast allow sendings past the first tries"
    );
    assert_eq!(held_notes(&store).await, 1, "its notes stay held meanwhile");
}

#[tokio::test]
async fn should_send_a_spend_once_for_the_blocks_it_missed_after_its_first_tries() {
    let store = TestTables::new();
    open_spend(&store).await;
    let spend = records(&store).await.remove(0);
    assert_eq!(
        rebroadcasts_allowed(
            Some(spend.anchor_height),
            ANCHOR_HEIGHT + REBROADCAST_REFILL_BLOCKS - 1
        ),
        MAX_REBROADCASTS,
        "nothing more before the first stretch of blocks has passed"
    );
    let allowed = rebroadcasts_allowed(
        Some(spend.anchor_height),
        ANCHOR_HEIGHT + 50 * REBROADCAST_REFILL_BLOCKS,
    );
    assert_eq!(allowed, MAX_REBROADCASTS + 50);

    let mut claims = 0;
    for _ in 0..allowed + 2 {
        if on(&store, |conn| claim_rebroadcast(conn, &spend, allowed)).await {
            claims += 1;
        }
    }

    assert_eq!(
        claims,
        MAX_REBROADCASTS + 1,
        "the first tries, then one sending for all the blocks that passed"
    );
    assert_eq!(records(&store).await[0].rebroadcasts, allowed);
    assert!(
        on(&store, |conn| claim_rebroadcast(conn, &spend, allowed + 1)).await,
        "the next stretch of blocks allows the next sending"
    );
}

#[tokio::test]
async fn should_keep_a_spend_nothing_could_be_read_about() {
    let store = TestTables::new();
    open_spend(&store).await;
    scanned(&store, 1, 1, PROOF_HEIGHT).await;
    let silent = sdk_with(PlatformVersion::latest(), Answers::default()).await;

    settle_spends(&silent, &store, None, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(records(&store).await.len(), 1);

    // The nonce reads unused, the anchors do not read.
    let no_anchors = sdk_with(
        PlatformVersion::latest(),
        Answers {
            nonce: Some(NONCE - 1),
            ..Answers::default()
        },
    )
    .await;
    settle_spends(&no_anchors, &store, None, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(records(&store).await.len(), 1);
}

#[tokio::test]
async fn should_settle_a_pruned_anchor_only_once_the_scan_holds_the_pool_at_that_height() {
    let store = TestTables::new();
    open_spend(&store).await;
    scanned(&store, 1, 1, PROOF_HEIGHT - 1).await;
    let pruned = sdk_with(
        PlatformVersion::latest(),
        Answers {
            nonce: Some(NONCE - 1),
            anchors: Some(vec![[0x01; 32]]),
            ..Answers::default()
        },
    )
    .await;

    settle_spends(&pruned, &store, None, &CancellationToken::new())
        .await
        .unwrap();
    let kept = records(&store).await;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].anchor_gone_height, Some(PROOF_HEIGHT));
    assert_eq!(kept[0].rebroadcasts, 0);

    let behind = sdk_with(
        PlatformVersion::latest(),
        Answers {
            nonce: Some(NONCE - 1),
            anchors: Some(vec![ANCHOR]),
            ..Answers::default()
        },
    )
    .await;
    settle_spends(&behind, &store, None, &CancellationToken::new())
        .await
        .unwrap();
    let kept = records(&store).await;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].rebroadcasts, 0);

    scanned(&store, 1, 1, PROOF_HEIGHT).await;
    let silent = sdk_with(PlatformVersion::latest(), Answers::default()).await;
    settle_spends(&silent, &store, None, &CancellationToken::new())
        .await
        .unwrap();
    assert!(records(&store).await.is_empty());
}

#[tokio::test]
async fn should_keep_a_spend_whose_anchor_is_missing_from_an_older_set() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let reservation = reserve(&store, 10).await;
    let marker = reservation.marker();
    on(&store, |conn| {
        record_spend(conn, &spender(), marker, &built(PROOF_HEIGHT + 1))
    })
    .await;
    scanned(&store, 1, 1, PROOF_HEIGHT + 1).await;
    let older = sdk_with(
        PlatformVersion::latest(),
        Answers {
            nonce: Some(NONCE - 1),
            anchors: Some(vec![[0x01; 32]]),
            ..Answers::default()
        },
    )
    .await;

    settle_spends(&older, &store, None, &CancellationToken::new())
        .await
        .unwrap();

    let kept = records(&store).await;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].anchor_gone_height, None);
    assert_eq!(kept[0].rebroadcasts, 0);
}

#[test]
fn should_judge_an_anchor_by_the_heights_of_the_sets_and_the_reach_of_the_scan() {
    let with = HashSet::from([ANCHOR]);
    let without = HashSet::from([[0x01; 32]]);
    let gone_at = |height| OpenSpend {
        anchor_gone_height: Some(height),
        ..held_spend()
    };
    assert_eq!(
        judge_anchor(&held_spend(), Some(900), &with, 600),
        AnchorVerdict::Recorded
    );
    assert_eq!(
        judge_anchor(&held_spend(), Some(900), &without, ANCHOR_HEIGHT - 1),
        AnchorVerdict::Unknown
    );
    assert_eq!(
        judge_anchor(&held_spend(), None, &without, 600),
        AnchorVerdict::AwaitingScan(600)
    );
    assert_eq!(
        judge_anchor(&held_spend(), Some(599), &without, 600),
        AnchorVerdict::AwaitingScan(600)
    );
    assert_eq!(
        judge_anchor(&held_spend(), Some(600), &without, 600),
        AnchorVerdict::Pruned
    );
    assert_eq!(
        judge_anchor(&gone_at(550), Some(540), &with, 600),
        AnchorVerdict::AwaitingScan(550)
    );
    assert_eq!(
        judge_anchor(&gone_at(550), Some(550), &with, 600),
        AnchorVerdict::Pruned
    );
}

#[test]
fn should_size_a_spend_at_the_version_the_network_runs() {
    let latest = PlatformVersion::latest();
    let activation = TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION;

    let sized = spend_sizing_version(latest, Some(activation));
    assert_eq!(sized.protocol_version, activation);
    assert!(max_transfer_notes(sized).unwrap() < max_transfer_notes(latest).unwrap());
    assert_eq!(
        spend_sizing_version(latest, None).protocol_version,
        latest.protocol_version
    );
    assert_eq!(
        spend_sizing_version(latest, Some(u32::MAX)).protocol_version,
        latest.protocol_version
    );
}

#[tokio::test]
async fn should_name_the_accounts_whose_spends_are_still_written_down() {
    let store = TestTables::new();
    assert!(on(&store, |conn| accounts_with_open_spends(conn, WALLET))
        .await
        .is_empty());

    open_spend(&store).await;

    assert_eq!(
        on(&store, |conn| accounts_with_open_spends(conn, WALLET)).await,
        BTreeSet::from([0])
    );
    assert!(
        on(&store, |conn| accounts_with_open_spends(conn, [0x12; 32]))
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn should_settle_a_used_nonce_only_once_the_scan_holds_the_pool_at_that_height() {
    let store = TestTables::new();
    open_spend(&store).await;
    scanned(&store, 1, 1, PROOF_HEIGHT - 1).await;
    let used = sdk_with(
        PlatformVersion::latest(),
        Answers {
            nonce: Some(NONCE),
            ..Answers::default()
        },
    )
    .await;

    settle_spends(&used, &store, None, &CancellationToken::new())
        .await
        .unwrap();
    let kept = records(&store).await;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].consumed_height, Some(PROOF_HEIGHT));

    scanned(&store, 1, 2, PROOF_HEIGHT).await;
    settle_spends(&used, &store, None, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(records(&store).await.len(), 1);

    scanned(&store, 2, 2, PROOF_HEIGHT).await;
    let behind = sdk_with(
        PlatformVersion::latest(),
        Answers {
            nonce: Some(NONCE - 1),
            ..Answers::default()
        },
    )
    .await;
    settle_spends(&behind, &store, None, &CancellationToken::new())
        .await
        .unwrap();
    assert!(records(&store).await.is_empty());
}

#[test]
fn should_judge_a_nonce_by_the_proof_and_the_reach_of_the_scan() {
    let spend = |consumed_height| OpenSpend {
        consumed_height,
        ..held_spend()
    };
    assert_eq!(
        judge_nonce(&spend(None), Some(900), None, 500),
        NonceVerdict::Executable
    );
    assert_eq!(
        judge_nonce(&spend(None), Some(900), Some(NONCE - 1), 500),
        NonceVerdict::Executable
    );
    assert_eq!(
        judge_nonce(&spend(None), None, Some(NONCE), 500),
        NonceVerdict::AwaitingScan(500)
    );
    assert_eq!(
        judge_nonce(&spend(None), Some(499), Some(NONCE), 500),
        NonceVerdict::AwaitingScan(500)
    );
    assert_eq!(
        judge_nonce(&spend(None), Some(500), Some(NONCE), 500),
        NonceVerdict::Dead
    );
    assert_eq!(
        judge_nonce(&spend(Some(400)), Some(450), Some(NONCE - 1), 500),
        NonceVerdict::Dead
    );
}

#[tokio::test]
async fn should_drop_the_records_with_the_notes_they_hold() {
    let recorded = || async {
        let store = TestTables::new();
        open_spend(&store).await;
        store
    };

    let store = recorded().await;
    on(&store, |conn| {
        purge_subwallet(conn, SubwalletId::new(WALLET, 1)).map_err(storage("test purge"))
    })
    .await;
    assert_eq!(records(&store).await.len(), 1);
    on(&store, |conn| {
        purge_subwallet(conn, spender().subwallet()).map_err(storage("test purge"))
    })
    .await;
    assert!(records(&store).await.is_empty());

    let store = recorded().await;
    on(&store, |conn| {
        purge_wallet(conn, [0x12; 32]).map_err(storage("test purge"))
    })
    .await;
    assert_eq!(records(&store).await.len(), 1);
    on(&store, |conn| {
        purge_wallet(conn, WALLET).map_err(storage("test purge"))
    })
    .await;
    assert!(records(&store).await.is_empty());

    let store = recorded().await;
    on(&store, |conn| {
        restart_scans(conn).map_err(storage("test restart"))
    })
    .await;
    assert_eq!(records(&store).await.len(), 1);
}

#[tokio::test]
async fn should_refuse_a_transfer_the_notes_do_not_cover_before_anything_is_proved() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let sdk = sdk_with(PlatformVersion::latest(), serving(u64::MAX)).await;
    let keys = fixtures::orchard_keys(&[7u8; 64], 0);
    let recipient = default_orchard_address(&keys.viewing_keys()).unwrap();
    let signing_key = crate::wallet::shielded::token_pool_identity::tests::authentication_key();
    let signer = simple_signer::signer::SimpleSigner::default();

    let error = token_shielded_transfer_from_identity(
        &sdk,
        &store,
        None,
        &spender(),
        &keys,
        &signing_key,
        &recipient,
        11,
        &signer,
        &UnreachableProver,
    )
    .await
    .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(held_notes(&store).await, 0);
    assert!(records(&store).await.is_empty());
}

#[test]
fn should_fit_no_more_notes_in_an_unshield_than_in_a_transfer() {
    let v14 = PlatformVersion::get(TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION).unwrap();
    let latest = PlatformVersion::latest();

    let at_activation = max_unshield_notes(v14).unwrap();

    assert!(
        at_activation >= 2,
        "an unshield of two notes fits: {at_activation}"
    );
    assert!(at_activation <= max_transfer_notes(v14).unwrap());
    assert_eq!(
        max_unshield_notes(latest).unwrap(),
        max_bundle_actions(latest)
    );
    let size =
        |notes: usize| unshield_batch_wire_size(token_pool_spend_token_actions(notes)).unwrap();
    assert!(validate_state_transition_size(size(at_activation), v14).is_ok());
    assert!(validate_state_transition_size(size(at_activation + 1), v14).is_err());
    assert!(size(2) > transfer_batch_wire_size(token_pool_spend_token_actions(2)).unwrap());
}

#[test]
fn should_take_only_the_answer_of_its_kind_as_an_accepted_spend() {
    let recipient = Identifier::from([0x21; 32]);
    let balance_of =
        |identity: Identifier| StateTransitionProofResult::VerifiedTokenBalance(identity, 5);
    let nullifiers = StateTransitionProofResult::VerifiedShieldedNullifiers(Vec::new());
    let unshield = SpendEvidence::TokenBalanceOf(recipient);

    assert!(unshield.shown_by(&balance_of(recipient)));
    assert!(!unshield.shown_by(&balance_of(Identifier::from(IDENTITY))));
    assert!(!unshield.shown_by(&nullifiers));
    assert!(SpendEvidence::SpentNullifiers.shown_by(&nullifiers));
    assert!(!SpendEvidence::SpentNullifiers.shown_by(&balance_of(recipient)));
}

async fn refused_unshield(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<TestTables>,
    amount: TokenAmount,
) -> PlatformWalletError {
    let keys = fixtures::orchard_keys(&[7u8; 64], 0);
    let signing_key = crate::wallet::shielded::token_pool_identity::tests::authentication_key();
    let signer = simple_signer::signer::SimpleSigner::default();

    let error = token_unshield_from_identity(
        sdk,
        store,
        None,
        &spender(),
        &keys,
        &signing_key,
        Identifier::from([0x21; 32]),
        amount,
        &signer,
        &UnreachableProver,
    )
    .await
    .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(held_notes(store).await, 0);
    assert!(records(store).await.is_empty());
    match error {
        PlatformWalletError::RefusedBeforeDispatch { source } => *source,
        other => other,
    }
}

#[tokio::test]
async fn should_refuse_an_unshield_the_notes_do_not_cover_before_anything_is_proved() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let sdk = sdk_with(PlatformVersion::latest(), serving(u64::MAX)).await;

    let error = refused_unshield(&sdk, &store, 11).await;

    assert_matches!(
        error,
        PlatformWalletError::TokenShieldedInsufficientBalance { .. }
    );
}

#[tokio::test]
async fn should_refuse_an_unshield_above_the_most_one_transition_moves_out_of_a_pool() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let sdk = sdk_with(PlatformVersion::latest(), Answers::default()).await;

    let error = refused_unshield(&sdk, &store, MAX_DISTRIBUTION_PARAM + 1).await;

    assert_matches!(error, PlatformWalletError::InvalidParameter(_));
}

#[test]
fn should_take_no_more_notes_than_the_sdk_itself_sends() {
    let latest = PlatformVersion::latest();
    let activation = PlatformVersion::get(TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION).unwrap();
    let fewer = max_unshield_notes(activation).unwrap();
    assert!(fewer < max_unshield_notes(latest).unwrap());

    for max_notes in [max_unshield_notes, max_transfer_notes] {
        let fewer = max_notes(activation).unwrap();
        assert_eq!(
            max_sendable_notes(max_notes, activation, Some(latest.protocol_version)).unwrap(),
            fewer
        );
        assert_eq!(
            max_sendable_notes(max_notes, latest, Some(activation.protocol_version)).unwrap(),
            fewer
        );
        assert_eq!(
            max_sendable_notes(max_notes, latest, None).unwrap(),
            max_notes(latest).unwrap()
        );
    }
}

#[tokio::test]
async fn should_not_take_back_a_spend_a_sync_took_to_send_again() {
    let store = TestTables::new();
    let marker = open_spend(&store).await;
    let spend = records(&store).await.remove(0);

    let claimed = on(&store, |conn| {
        claim_rebroadcast(conn, &spend, MAX_REBROADCASTS)
    })
    .await;
    assert!(claimed, "a record with sendings left is claimed");
    let dropped = on(&store, |conn| {
        forget_unclaimed_spend(conn, spender().subwallet(), spender().token_id(), marker)
    })
    .await;

    assert!(!dropped);
    assert_eq!(records(&store).await.len(), 1);
    assert_eq!(held_notes(&store).await, 1);
}

#[tokio::test]
async fn should_send_nothing_again_for_a_spend_that_was_taken_back() {
    let store = TestTables::new();
    let marker = open_spend(&store).await;
    let spend = records(&store).await.remove(0);
    let dropped = on(&store, |conn| {
        forget_unclaimed_spend(conn, spender().subwallet(), spender().token_id(), marker)
    })
    .await;
    assert!(dropped);

    let claimed = on(&store, |conn| {
        claim_rebroadcast(conn, &spend, MAX_REBROADCASTS)
    })
    .await;

    assert!(!claimed);
    assert!(records(&store).await.is_empty());
}

#[tokio::test]
async fn should_not_count_a_sending_that_never_left_the_wallet() {
    let store = TestTables::new();
    open_spend(&store).await;
    let spend = records(&store).await.remove(0);

    for _ in 0..MAX_REBROADCASTS + 2 {
        rebroadcast(
            &Arc::new(sdk_without_addresses()),
            &store,
            None,
            &spend,
            MAX_REBROADCASTS,
            &CancellationToken::new(),
        )
        .await
        .expect("tried");
    }
    assert_eq!(records(&store).await[0].rebroadcasts, 0);

    let (refusing, _port) = sdk_refusing_connections();
    rebroadcast(
        &Arc::new(refusing),
        &store,
        None,
        &spend,
        MAX_REBROADCASTS,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(records(&store).await[0].rebroadcasts, 1);
}

/// The spender's token with its pool, whose manual burning rule authorizes `burners`.
fn burn_contract(burners: AuthorizedActionTakers) -> DataContract {
    burn_contract_with_groups(burners, BTreeMap::new(), None)
}

/// A group at position 0 in which the spender's identity holds `own_power` and another
/// member holds 1, needing `required_power` to act.
fn group_with_the_spender(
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

/// [`burn_contract`] with `groups` and `main_control_group` as given.
fn burn_contract_with_groups(
    burners: AuthorizedActionTakers,
    groups: BTreeMap<GroupContractPosition, Group>,
    main_control_group: Option<GroupContractPosition>,
) -> DataContract {
    let mut configuration = TokenConfigurationV0::default_most_restrictive();
    configuration.main_control_group = main_control_group;
    configuration.manual_burning_rules = ChangeControlRules::V0(ChangeControlRulesV0 {
        authorized_to_make_change: burners,
        admin_action_takers: AuthorizedActionTakers::NoOne,
        changing_authorized_action_takers_to_no_one_allowed: false,
        changing_admin_action_takers_to_no_one_allowed: false,
        self_changing_admin_action_takers_allowed: false,
    });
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

/// The wallet answers a burn from the pool with the protocol's own reading of the token's
/// manual burning rule, for an identity that names no group: the identity the rule names,
/// the contract's owner when the identity is the owner, and a member whose own power
/// completes its group's action may burn; a group that needs a second member and a main
/// group the contract does not set may not.
#[test]
fn should_let_only_an_identity_the_burning_rule_authorizes_alone_burn_from_the_pool() {
    let spender = spender();
    let identity = Identifier::from(IDENTITY);

    ensure_identity_may_burn_from_pool(
        &burn_contract(AuthorizedActionTakers::Identity(identity)),
        &spender,
    )
    .expect("the rule names the identity");

    let DataContract::V1(mut owned) = burn_contract(AuthorizedActionTakers::ContractOwner) else {
        panic!("a v1 contract");
    };
    owned.owner_id = identity;
    ensure_identity_may_burn_from_pool(&DataContract::V1(owned), &spender)
        .expect("the identity owns the contract");

    for (case, burners, main_control_group) in [
        ("its group", AuthorizedActionTakers::Group(0), None),
        ("the main group", AuthorizedActionTakers::MainGroup, Some(0)),
    ] {
        let sole_power =
            burn_contract_with_groups(burners, group_with_the_spender(2, 2), main_control_group);
        ensure_identity_may_burn_from_pool(&sole_power, &spender)
            .unwrap_or_else(|e| panic!("{case}: its own power completes the action: {e:?}"));
    }

    for (case, contract) in [
        (
            "the group needs a second member",
            burn_contract_with_groups(
                AuthorizedActionTakers::Group(0),
                group_with_the_spender(1, 2),
                None,
            ),
        ),
        (
            "the main group needs a second member",
            burn_contract_with_groups(
                AuthorizedActionTakers::MainGroup,
                group_with_the_spender(1, 2),
                Some(0),
            ),
        ),
        (
            "the contract sets no main group",
            burn_contract_with_groups(
                AuthorizedActionTakers::MainGroup,
                group_with_the_spender(2, 2),
                None,
            ),
        ),
    ] {
        let error = ensure_identity_may_burn_from_pool(&contract, &spender).expect_err("refused");
        assert!(
            matches!(
                error,
                PlatformWalletError::TokenBurnFromPoolNotPermitted { .. }
            ),
            "{case}: got {error:?}"
        );
    }
}

/// A network that serves the spender's token with `burners` as those its manual burning
/// rule authorizes.
fn serving_a_token_burned_by(burners: AuthorizedActionTakers) -> Answers {
    Answers {
        contract: Some(burn_contract(burners)),
        ..serving(u64::MAX)
    }
}

/// A burn of `amount` refused before its build: the refusal as the operation reported it,
/// which sent nothing and holds no note.
async fn refused_burn(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<TestTables>,
    amount: TokenAmount,
) -> PlatformWalletError {
    let keys = OrchardKeySet::from_seed(&[7u8; 64], Network::Testnet, 0).expect("keys");
    let signing_key = crate::wallet::shielded::token_pool_identity::tests::authentication_key();
    let signer = simple_signer::signer::SimpleSigner::default();

    let error = token_burn_from_pool_from_identity(
        sdk,
        store,
        None,
        &spender(),
        &keys,
        &signing_key,
        amount,
        &signer,
        &UnreachableProver,
    )
    .await
    .expect_err("refused before the build");

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(held_notes(store).await, 0);
    assert!(records(store).await.is_empty());
    match error {
        PlatformWalletError::RefusedBeforeDispatch { source } => *source,
        other => other,
    }
}

#[test]
fn should_fit_no_more_notes_in_a_burn_than_in_a_transfer() {
    let v14 = PlatformVersion::get(TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION)
        .expect("the activation version");
    let latest = PlatformVersion::latest();

    let at_activation = max_burn_notes(v14).expect("a limit");

    assert!(
        at_activation >= 2,
        "a burn of two notes fits: {at_activation}"
    );
    assert!(at_activation <= max_transfer_notes(v14).expect("a limit"));
    assert_eq!(
        max_burn_notes(latest).expect("a limit"),
        max_bundle_actions(latest),
        "only the action cap binds now"
    );
    let size =
        |notes: usize| burn_batch_wire_size(token_pool_spend_token_actions(notes)).expect("a size");
    assert!(validate_state_transition_size(size(at_activation), v14).is_ok());
    assert!(validate_state_transition_size(size(at_activation + 1), v14).is_err());
    assert!(
        size(2) > transfer_batch_wire_size(token_pool_spend_token_actions(2)).expect("a size"),
        "a burn also carries its amount"
    );
}

#[tokio::test]
async fn should_refuse_a_burn_by_an_identity_the_burning_rule_does_not_authorize() {
    for burners in [
        AuthorizedActionTakers::NoOne,
        AuthorizedActionTakers::ContractOwner,
        AuthorizedActionTakers::Identity(Identifier::from([0x72; 32])),
        AuthorizedActionTakers::MainGroup,
    ] {
        let store = TestTables::new();
        insert_notes(&store, &[note(0, 10)]).await;
        let sdk = sdk_with(
            PlatformVersion::latest(),
            serving_a_token_burned_by(burners),
        )
        .await;

        let error = refused_burn(&sdk, &store, 5).await;

        assert!(
            matches!(
                error,
                PlatformWalletError::TokenBurnFromPoolNotPermitted { token_id, identity_id, .. }
                    if token_id == spender().token_id()
                        && identity_id == Identifier::from(IDENTITY)
            ),
            "{burners:?}: got {error:?}"
        );
    }
}

#[tokio::test]
async fn should_refuse_a_burn_the_notes_do_not_cover_once_the_burning_rule_admits_the_identity() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let sdk = sdk_with(
        PlatformVersion::latest(),
        serving_a_token_burned_by(AuthorizedActionTakers::Identity(Identifier::from(IDENTITY))),
    )
    .await;

    let error = refused_burn(&sdk, &store, 11).await;

    assert!(
        matches!(
            error,
            PlatformWalletError::TokenShieldedInsufficientBalance { .. }
        ),
        "got {error:?}"
    );
}

#[tokio::test]
async fn should_refuse_a_burn_above_the_most_one_transition_takes_out_of_a_pool() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let sdk = sdk_with(PlatformVersion::latest(), Answers::default()).await;

    let error = refused_burn(&sdk, &store, MAX_DISTRIBUTION_PARAM + 1).await;

    assert!(
        matches!(error, PlatformWalletError::InvalidParameter(_)),
        "got {error:?}"
    );
}

#[tokio::test]
async fn should_leave_a_transfer_to_a_holder_the_burning_rule_does_not_authorize() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let sdk = sdk_with(
        PlatformVersion::latest(),
        serving_a_token_burned_by(AuthorizedActionTakers::NoOne),
    )
    .await;

    let error = refused_spend(&sdk, &store, 11).await;

    assert!(
        matches!(
            error,
            PlatformWalletError::TokenShieldedInsufficientBalance { .. }
        ),
        "got {error:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn should_keep_the_node_s_reason_and_the_notes_of_a_refused_spend() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let reservation = reserve(&store, 10).await;
    let spend = built(ANCHOR_HEIGHT);
    let refusal = ConsensusError::from(StateError::IdentityInsufficientBalanceError(
        IdentityInsufficientBalanceError::new(Identifier::from(IDENTITY), 150_000_000, 199_000_000),
    ));

    let error = dispatch_recorded_spend(
        &Arc::new(sdk_refusing(&spend.state_transition, &refusal)),
        &store,
        None,
        &spender(),
        reservation,
        &spend,
        &transfer_kind(),
    )
    .await
    .unwrap_err();

    assert_eq!(error.consensus_error(), Some(&refusal));
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(records(&store).await.len(), 1);
    assert_eq!(held_notes(&store).await, 1);
}
