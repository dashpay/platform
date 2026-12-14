use dash_sdk::query_types::{ShieldedAnchors, TokenShieldedPoolQuery};
use dash_sdk::SdkBuilder;
use dashcore::Network;
use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
use dpp::data_contract::associated_token::token_configuration::v1::TokenConfigurationV1;
use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_function::MAX_DISTRIBUTION_PARAM;
use dpp::data_contract::change_control_rules::authorized_action_takers::AuthorizedActionTakers;
use dpp::data_contract::change_control_rules::v0::ChangeControlRulesV0;
use dpp::data_contract::change_control_rules::ChangeControlRules;
use dpp::data_contract::group::v0::GroupV0;
use dpp::data_contract::group::Group;
use dpp::data_contract::{DataContract, GroupContractPosition, TokenConfiguration};
use dpp::version::feature_initial_protocol_versions::TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION;

use super::*;
use crate::broadcast_outcome::test_sdks::{sdk_refusing_connections, sdk_without_addresses};
use crate::wallet::shielded::token_pool::{
    insert_note_for_test, orphaned_reservations, purge_all, purge_subwallet, purge_wallet,
};
use crate::wallet::shielded::token_pool_identity::tests::{
    on, token_contract, TestTables, UnreachableProver, CONTRACT, IDENTITY, PROOF_HEIGHT, WALLET,
};
use crate::PaymentDelivery;

/// The identity contract nonce the spends recorded here were built on.
const NONCE: IdentityNonce = 7;
/// The anchor the spends recorded here were proved against.
const ANCHOR: [u8; 32] = [0xA7; 32];
/// The height of the proof that showed the pool recording [`ANCHOR`] before the broadcast.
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

/// A free, unspent note of the spender's account at position `index`.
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

/// How many notes are held under any marker.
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

/// The records written down, as a settle pass reads them.
async fn records(store: &RwLock<TestTables>) -> Vec<OpenSpend> {
    on(store, |conn| open_spends(conn)).await
}

/// Make the scan of the spender's pool hold `leaves` leaves and report `count` notes proved
/// at `height`.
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
    /// The network proves the identity has no balance at all.
    no_balance: bool,
    nonce: Option<IdentityNonce>,
}

/// A mock SDK pinned at `version` answering as `answers` says, all proved at
/// [`PROOF_HEIGHT`].
async fn sdk_with(version: &'static PlatformVersion, answers: Answers) -> Arc<dash_sdk::Sdk> {
    let mut sdk = SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(version)
        .build()
        .expect("mock sdk");
    sdk.mock().set_response_height(PROOF_HEIGHT);
    if let Some(contract) = answers.contract {
        sdk.mock()
            .expect_fetch(Identifier::from(CONTRACT), Some(contract))
            .await
            .expect("contract expectation");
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
            .expect("anchors expectation");
    }
    if let Some(credits) = answers.credits {
        sdk.mock()
            .expect_fetch::<IdentityBalance, Identifier>(Identifier::from(IDENTITY), Some(credits))
            .await
            .expect("balance expectation");
    }
    if answers.no_balance {
        sdk.mock()
            .expect_fetch::<IdentityBalance, Identifier>(Identifier::from(IDENTITY), None)
            .await
            .expect("absent balance expectation");
    }
    if let Some(nonce) = answers.nonce {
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

/// A network that serves the token with its pool and records [`ANCHOR`].
fn serving(credits: Credits) -> Answers {
    Answers {
        contract: Some(token_contract(true)),
        anchors: Some(vec![ANCHOR]),
        credits: Some(credits),
        no_balance: false,
        nonce: Some(3),
    }
}

/// The transfer, as the steps the kinds share are told of it.
fn transfer_kind() -> IdentitySpendKind {
    IdentitySpendKind {
        operation: TOKEN_TRANSFER_OPERATION,
        max_notes: max_transfer_notes,
        evidence: SpendEvidence::SpentNullifiers,
        admit: None,
    }
}

/// A transfer of `amount` refused before its build: the refusal as the operation reported
/// it, which sent nothing.
async fn refused_spend(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<TestTables>,
    amount: TokenAmount,
) -> PlatformWalletError {
    let error = submit_identity_signed_token_pool_spend(
        sdk,
        store,
        &spender(),
        amount,
        transfer_kind(),
        |_, _| async { panic!("nothing is built") },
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

/// A transfer batch of the spender's as the builder shapes it, with nothing proved or signed.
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

/// [`transfer_batch`] as a build hands it on, its anchor shown recorded at `anchor_height`.
fn built(anchor_height: u64) -> BuiltSpend {
    BuiltSpend {
        state_transition: transfer_batch(),
        nonce: NONCE,
        anchor: ANCHOR,
        anchor_height,
    }
}

/// Reserve the spender's notes covering `amount`.
async fn reserve(store: &RwLock<TestTables>, amount: u64) -> TokenNoteReservation {
    let (_, reservation) = reserve_token_notes(
        &*store.read().await,
        spender().subwallet(),
        spender().token_id(),
        amount,
        16,
    )
    .expect("notes to reserve");
    reservation
}

/// A hold on the spender's one note with its record, as a spend whose outcome is unknown
/// leaves them. Returns the marker.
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

/// An [`OpenSpend`] of the spender's holding one unspent note, as [`open_spend`] records it.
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
    let v14 = PlatformVersion::get(TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION)
        .expect("the activation version");
    let latest = PlatformVersion::latest();

    let at_activation = max_transfer_notes(v14).expect("a limit");
    let now = max_transfer_notes(latest).expect("a limit");

    assert!(
        at_activation >= 2,
        "a transfer of two notes fits: {at_activation}"
    );
    assert!(at_activation < now, "{at_activation} notes then, {now} now");
    assert_eq!(
        now,
        max_bundle_actions(latest),
        "only the action cap binds now"
    );
    let fits = |notes: usize| {
        let size = transfer_batch_wire_size(token_pool_spend_token_actions(notes)).expect("a size");
        validate_state_transition_size(size, v14).is_ok()
    };
    assert!(fits(at_activation));
    assert!(!fits(at_activation + 1));
}

#[tokio::test]
async fn should_refuse_a_spend_before_token_pools_are_active() {
    let v13 = PlatformVersion::get(TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION - 1)
        .expect("the version before activation");
    let sdk = sdk_with(v13, serving(u64::MAX)).await;
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;

    let error = refused_spend(&sdk, &store, 5).await;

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
    assert_eq!(held_notes(&store).await, 0);
}

#[tokio::test]
async fn should_refuse_a_zero_amount_and_a_token_without_a_pool_holding_nothing() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;

    let sdk = sdk_with(PlatformVersion::latest(), serving(u64::MAX)).await;
    let error = refused_spend(&sdk, &store, 0).await;
    assert!(
        matches!(error, PlatformWalletError::ShieldedBuildError(_)),
        "got {error:?}"
    );

    let no_pool = sdk_with(
        PlatformVersion::latest(),
        Answers {
            contract: Some(token_contract(false)),
            ..serving(u64::MAX)
        },
    )
    .await;
    let error = refused_spend(&no_pool, &store, 5).await;
    assert!(
        matches!(error, PlatformWalletError::TokenShieldedPoolDisabled { .. }),
        "got {error:?}"
    );
    assert_eq!(held_notes(&store).await, 0);
}

#[tokio::test]
async fn should_refuse_an_amount_the_free_notes_do_not_cover_holding_nothing() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10), note(1, 5)]).await;
    let sdk = sdk_with(PlatformVersion::latest(), serving(u64::MAX)).await;

    let error = refused_spend(&sdk, &store, 16).await;

    assert!(
        matches!(
            error,
            PlatformWalletError::TokenShieldedInsufficientBalance {
                available: 15,
                required: 16,
                ..
            }
        ),
        "got {error:?}"
    );
    assert_eq!(held_notes(&store).await, 0);
}

#[tokio::test]
async fn should_refuse_a_spend_needing_more_notes_than_one_batch_carries() {
    let v14 = PlatformVersion::get(TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION)
        .expect("the activation version");
    let limit = max_transfer_notes(v14).expect("a limit");
    let store = TestTables::new();
    let notes: Vec<TokenPoolNote> = (0..=limit as u8).map(|index| note(index, 1)).collect();
    insert_notes(&store, &notes).await;
    let sdk = sdk_with(v14, serving(u64::MAX)).await;

    let error = refused_spend(&sdk, &store, limit as u64 + 1).await;

    assert!(
        matches!(
            error,
            PlatformWalletError::ShieldedTooManyNotes { required_notes, max_notes }
                if required_notes == limit + 1 && max_notes == limit
        ),
        "got {error:?}"
    );
    assert_eq!(held_notes(&store).await, 0);
}

#[tokio::test]
async fn should_ask_for_the_credits_of_a_bundle_of_the_reserved_notes_and_release_them() {
    let version = PlatformVersion::latest();
    let floor = |actions| token_pool_batch_credit_floor(actions, version).expect("a floor");
    assert!(floor(3) > floor(2), "a larger bundle costs more to verify");

    // One note: Orchard pads the bundle to two actions.
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let short = sdk_with(version, serving(floor(2) - 1)).await;
    let error = refused_spend(&short, &store, 10).await;
    assert!(
        matches!(
            error,
            PlatformWalletError::InsufficientIdentityCredits { required, available, .. }
                if required == floor(2) && available == floor(2) - 1
        ),
        "got {error:?}"
    );
    assert_eq!(held_notes(&store).await, 0, "the notes come back");

    // Three notes: three actions, and the floor of two no longer suffices.
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 1), note(1, 1), note(2, 1)]).await;
    let short = sdk_with(version, serving(floor(2))).await;
    let error = refused_spend(&short, &store, 3).await;
    assert!(
        matches!(
            error,
            PlatformWalletError::InsufficientIdentityCredits { required, .. }
                if required == floor(3)
        ),
        "got {error:?}"
    );
    assert_eq!(held_notes(&store).await, 0);

    // No balance at all is its own refusal.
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
    assert!(
        matches!(error, PlatformWalletError::IdentityBalanceUnavailable(_)),
        "got {error:?}"
    );
    assert_eq!(held_notes(&store).await, 0);
}

#[tokio::test]
async fn should_release_the_notes_when_the_pool_does_not_record_their_root() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    // The scan kept the note's leaf, but the pool records another root.
    scanned(&store, 1, 1, PROOF_HEIGHT).await;
    let sdk = sdk_with(PlatformVersion::latest(), serving(u64::MAX)).await;

    let error = refused_spend(&sdk, &store, 10).await;

    assert!(
        matches!(error, PlatformWalletError::ShieldedNoRecordedAnchor(_)),
        "got {error:?}"
    );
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
    assert_eq!(watched, 1, "a spend watches the pool it spends in");
}

#[tokio::test]
async fn should_take_back_the_record_and_the_notes_of_a_spend_that_was_never_delivered() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let reservation = reserve(&store, 10).await;

    let error = dispatch_recorded_spend(
        &Arc::new(sdk_without_addresses()),
        &store,
        &spender(),
        reservation,
        &built(ANCHOR_HEIGHT),
        &transfer_kind(),
    )
    .await
    .expect_err("nothing to send it to");

    assert!(
        matches!(error, PlatformWalletError::ShieldedBroadcastFailed(_)),
        "got {error:?}"
    );
    assert!(records(&store).await.is_empty());
    assert_eq!(held_notes(&store).await, 0);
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
        &spender(),
        reservation,
        &built(ANCHOR_HEIGHT),
        &transfer_kind(),
    )
    .await
    .expect_err("no node answers");

    assert!(
        matches!(
            error,
            PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: TOKEN_TRANSFER_OPERATION,
                ..
            }
        ),
        "got {error:?}"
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
        StateTransition::deserialize_from_bytes_trusted(&kept[0].transition)
            .expect("the kept bytes"),
        transfer_batch(),
        "the bytes a sync sends again are the ones that were signed"
    );
    assert_eq!(held_notes(&store).await, 1);
}

/// The sweep reads the holds of this process as in flight; a hold whose spend returned is
/// kept by its record alone, as it is after a restart.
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
    assert_eq!(
        orphaned.len(),
        1,
        "without its record the hold is the sweep's"
    );
    let orphan = orphaned.into_iter().next().expect("one orphan");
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
    // Any read of this SDK fails.
    let silent = sdk_with(PlatformVersion::latest(), Answers::default()).await;

    settle_spends(&silent, &store).await.expect("settled");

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

    settle_spends(&silent, &store).await.expect("settled");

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

    settle_spends(&sdk, &store).await.expect("judged");

    let kept = records(&store).await;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].consumed_height, None);
    assert_eq!(kept[0].anchor_gone_height, None);
    assert_eq!(
        kept[0].rebroadcasts, 1,
        "it may have reached no node: its bytes are sent again"
    );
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
        settle_spends(&sdk, &store).await.expect("judged");
    }

    let kept = records(&store).await;
    assert_eq!(kept.len(), 1, "sending it again settles nothing by itself");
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
        settle_spends(&sdk, &store).await.expect("judged");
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
        rebroadcasts_allowed(&spend, ANCHOR_HEIGHT + REBROADCAST_REFILL_BLOCKS - 1),
        MAX_REBROADCASTS,
        "nothing more before the first stretch of blocks has passed"
    );
    let allowed = rebroadcasts_allowed(&spend, ANCHOR_HEIGHT + 50 * REBROADCAST_REFILL_BLOCKS);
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

    settle_spends(&silent, &store).await.expect("judged");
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
    settle_spends(&no_anchors, &store).await.expect("judged");
    assert_eq!(records(&store).await.len(), 1);
}

#[tokio::test]
async fn should_settle_a_pruned_anchor_only_once_the_scan_holds_the_pool_at_that_height() {
    let store = TestTables::new();
    open_spend(&store).await;
    // The set proved at PROOF_HEIGHT lacks the anchor; the scan is one block short of it.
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

    settle_spends(&pruned, &store).await.expect("judged");
    let kept = records(&store).await;
    assert_eq!(kept.len(), 1, "the spend may have landed unseen");
    assert_eq!(kept[0].anchor_gone_height, Some(PROOF_HEIGHT));
    assert_eq!(
        kept[0].rebroadcasts, 0,
        "a spend that cannot run is not sent"
    );

    // A node behind still holds the anchor: the height kept wins, and nothing is sent.
    let behind = sdk_with(
        PlatformVersion::latest(),
        Answers {
            nonce: Some(NONCE - 1),
            anchors: Some(vec![ANCHOR]),
            ..Answers::default()
        },
    )
    .await;
    settle_spends(&behind, &store).await.expect("judged");
    let kept = records(&store).await;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].rebroadcasts, 0);

    // The scan now holds the pool there with the note unspent: no read is needed.
    scanned(&store, 1, 1, PROOF_HEIGHT).await;
    let silent = sdk_with(PlatformVersion::latest(), Answers::default()).await;
    settle_spends(&silent, &store).await.expect("settled");
    assert!(records(&store).await.is_empty());
}

#[tokio::test]
async fn should_keep_a_spend_whose_anchor_is_missing_from_an_older_set() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let reservation = reserve(&store, 10).await;
    let marker = reservation.marker();
    // The anchor was shown recorded one block above the set the settlement is answered from.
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

    settle_spends(&older, &store).await.expect("judged");

    let kept = records(&store).await;
    assert_eq!(kept.len(), 1, "the set may predate the anchor");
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
    assert!(
        max_transfer_notes(sized).expect("a limit") < max_transfer_notes(latest).expect("a limit"),
        "a pin above the network must not size the batch"
    );
    // Nothing verified yet, or a network ahead of this build: the SDK's own version.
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
    // The nonce is used, proved at PROOF_HEIGHT; the scan is one block short of it.
    scanned(&store, 1, 1, PROOF_HEIGHT - 1).await;
    let used = sdk_with(
        PlatformVersion::latest(),
        Answers {
            nonce: Some(NONCE),
            ..Answers::default()
        },
    )
    .await;

    settle_spends(&used, &store).await.expect("judged");
    let kept = records(&store).await;
    assert_eq!(kept.len(), 1, "the spend may have landed unseen");
    assert_eq!(kept[0].consumed_height, Some(PROOF_HEIGHT));

    // The scan knows of a note it has not read yet: still not the whole pool.
    scanned(&store, 1, 2, PROOF_HEIGHT).await;
    settle_spends(&used, &store).await.expect("judged");
    assert_eq!(records(&store).await.len(), 1);

    // A node a block behind still shows the nonce free: the height kept wins, and the scan
    // now holds the pool there with the note unspent.
    scanned(&store, 2, 2, PROOF_HEIGHT).await;
    let behind = sdk_with(
        PlatformVersion::latest(),
        Answers {
            nonce: Some(NONCE - 1),
            ..Answers::default()
        },
    )
    .await;
    settle_spends(&behind, &store).await.expect("settled");
    assert!(records(&store).await.is_empty());
}

#[test]
fn should_judge_a_nonce_by_the_proof_and_the_reach_of_the_scan() {
    let spend = |consumed_height| OpenSpend {
        consumed_height,
        ..held_spend()
    };
    // Never used against the contract, or used below the spend's nonce.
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
        let tx = conn.transaction().map_err(storage("test purge"))?;
        purge_subwallet(&tx, SubwalletId::new(WALLET, 1)).map_err(storage("test purge"))?;
        tx.commit().map_err(storage("test purge"))
    })
    .await;
    assert_eq!(records(&store).await.len(), 1, "another account's purge");
    on(&store, |conn| {
        let tx = conn.transaction().map_err(storage("test purge"))?;
        purge_subwallet(&tx, spender().subwallet()).map_err(storage("test purge"))?;
        tx.commit().map_err(storage("test purge"))
    })
    .await;
    assert!(records(&store).await.is_empty());

    let store = recorded().await;
    on(&store, |conn| {
        let tx = conn.transaction().map_err(storage("test purge"))?;
        purge_wallet(&tx, [0x12; 32]).map_err(storage("test purge"))?;
        tx.commit().map_err(storage("test purge"))
    })
    .await;
    assert_eq!(records(&store).await.len(), 1, "another wallet's removal");
    on(&store, |conn| {
        let tx = conn.transaction().map_err(storage("test purge"))?;
        purge_wallet(&tx, WALLET).map_err(storage("test purge"))?;
        tx.commit().map_err(storage("test purge"))
    })
    .await;
    assert!(records(&store).await.is_empty());

    let store = recorded().await;
    on(&store, |conn| {
        let tx = conn.transaction().map_err(storage("test purge"))?;
        purge_all(&tx).map_err(storage("test purge"))?;
        tx.commit().map_err(storage("test purge"))
    })
    .await;
    assert!(
        records(&store).await.is_empty(),
        "a Clear drops the notes too"
    );
}

/// A transfer never reaches the prover when it is refused before its build.
#[tokio::test]
async fn should_refuse_a_transfer_the_notes_do_not_cover_before_anything_is_proved() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let sdk = sdk_with(PlatformVersion::latest(), serving(u64::MAX)).await;
    let keys = OrchardKeySet::from_seed(&[7u8; 64], Network::Testnet, 0).expect("keys");
    let recipient = default_orchard_address(&keys.viewing_keys()).expect("an address");
    let signing_key = crate::wallet::shielded::token_pool_identity::tests::authentication_key();
    let signer = simple_signer::signer::SimpleSigner::default();

    let error = token_shielded_transfer_from_identity(
        &sdk,
        &store,
        &spender(),
        &keys,
        &signing_key,
        &recipient,
        11,
        &signer,
        &UnreachableProver,
    )
    .await
    .expect_err("the notes do not cover it");

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(held_notes(&store).await, 0);
    assert!(records(&store).await.is_empty());
}

#[test]
fn should_fit_no_more_notes_in_an_unshield_than_in_a_transfer() {
    let v14 = PlatformVersion::get(TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION)
        .expect("the activation version");
    let latest = PlatformVersion::latest();

    let at_activation = max_unshield_notes(v14).expect("a limit");

    assert!(
        at_activation >= 2,
        "an unshield of two notes fits: {at_activation}"
    );
    assert!(at_activation <= max_transfer_notes(v14).expect("a limit"));
    assert_eq!(
        max_unshield_notes(latest).expect("a limit"),
        max_bundle_actions(latest),
        "only the action cap binds now"
    );
    let size = |notes: usize| {
        unshield_batch_wire_size(token_pool_spend_token_actions(notes)).expect("a size")
    };
    assert!(validate_state_transition_size(size(at_activation), v14).is_ok());
    assert!(validate_state_transition_size(size(at_activation + 1), v14).is_err());
    assert!(
        size(2) > transfer_batch_wire_size(token_pool_spend_token_actions(2)).expect("a size"),
        "an unshield also carries its amount and its recipient"
    );
}

#[test]
fn should_take_only_the_answer_of_its_kind_as_an_accepted_spend() {
    let recipient = Identifier::from([0x21; 32]);
    let balance_of =
        |identity: Identifier| StateTransitionProofResult::VerifiedTokenBalance(identity, 5);
    let nullifiers = StateTransitionProofResult::VerifiedShieldedNullifiers(Vec::new());
    let unshield = SpendEvidence::TokenBalanceOf(recipient);

    assert!(unshield.shown_by(&balance_of(recipient)));
    assert!(
        !unshield.shown_by(&balance_of(Identifier::from(IDENTITY))),
        "the balance of another identity says nothing of this unshield"
    );
    assert!(!unshield.shown_by(&nullifiers));
    assert!(SpendEvidence::SpentNullifiers.shown_by(&nullifiers));
    assert!(!SpendEvidence::SpentNullifiers.shown_by(&balance_of(recipient)));
}

/// An unshield of `amount` to another identity, refused before its build: the refusal, which
/// sent nothing and never reached the prover.
async fn refused_unshield(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &RwLock<TestTables>,
    amount: TokenAmount,
) -> PlatformWalletError {
    let keys = OrchardKeySet::from_seed(&[7u8; 64], Network::Testnet, 0).expect("keys");
    let signing_key = crate::wallet::shielded::token_pool_identity::tests::authentication_key();
    let signer = simple_signer::signer::SimpleSigner::default();

    let error = token_unshield_from_identity(
        sdk,
        store,
        &spender(),
        &keys,
        &signing_key,
        Identifier::from([0x21; 32]),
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

#[tokio::test]
async fn should_refuse_an_unshield_the_notes_do_not_cover_before_anything_is_proved() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let sdk = sdk_with(PlatformVersion::latest(), serving(u64::MAX)).await;

    let error = refused_unshield(&sdk, &store, 11).await;

    assert!(
        matches!(
            error,
            PlatformWalletError::TokenShieldedInsufficientBalance { .. }
        ),
        "got {error:?}"
    );
}

/// The bound is read before the network: the mock here answers nothing.
#[tokio::test]
async fn should_refuse_an_unshield_above_the_most_one_transition_moves_out_of_a_pool() {
    let store = TestTables::new();
    insert_notes(&store, &[note(0, 10)]).await;
    let sdk = sdk_with(PlatformVersion::latest(), Answers::default()).await;

    let error = refused_unshield(&sdk, &store, MAX_DISTRIBUTION_PARAM + 1).await;

    assert!(
        matches!(error, PlatformWalletError::InvalidParameter(_)),
        "got {error:?}"
    );
}

/// The SDK refuses to send a batch above the size limit of its own version, whatever the
/// network takes.
#[test]
fn should_take_no_more_notes_than_the_sdk_itself_sends() {
    let latest = PlatformVersion::latest();
    let activation =
        PlatformVersion::get(TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION).expect("version 14");
    let fewer = max_unshield_notes(activation).expect("a limit");
    assert!(
        fewer < max_unshield_notes(latest).expect("a limit"),
        "the largest transition grew since the activation"
    );

    for max_notes in [max_unshield_notes, max_transfer_notes] {
        let fewer = max_notes(activation).expect("a limit");
        assert_eq!(
            max_sendable_notes(max_notes, activation, Some(latest.protocol_version))
                .expect("a limit"),
            fewer,
            "an SDK pinned below the network sends what its own version allows"
        );
        assert_eq!(
            max_sendable_notes(max_notes, latest, Some(activation.protocol_version))
                .expect("a limit"),
            fewer,
            "an SDK pinned above the network sends what the network takes"
        );
        assert_eq!(
            max_sendable_notes(max_notes, latest, None).expect("a limit"),
            max_notes(latest).expect("a limit")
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

    assert!(
        !dropped,
        "its bytes may be on their way: it is not reported as not sent"
    );
    assert_eq!(records(&store).await.len(), 1);
    assert_eq!(held_notes(&store).await, 1);
}

#[tokio::test]
async fn should_send_nothing_again_for_a_spend_that_was_taken_back() {
    let store = TestTables::new();
    let marker = open_spend(&store).await;
    // A sync read the record, then the spend that wrote it took it back as never delivered.
    let spend = records(&store).await.remove(0);
    let dropped = on(&store, |conn| {
        forget_unclaimed_spend(conn, spender().subwallet(), spender().token_id(), marker)
    })
    .await;
    assert!(dropped, "an unclaimed record is taken back");

    let claimed = on(&store, |conn| {
        claim_rebroadcast(conn, &spend, MAX_REBROADCASTS)
    })
    .await;

    assert!(!claimed, "nothing is sent for a record that is gone");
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
            &spend,
            MAX_REBROADCASTS,
        )
        .await
        .expect("tried");
    }
    assert_eq!(
        records(&store).await[0].rebroadcasts,
        0,
        "nothing was sent: every try is still there once a node can be reached"
    );

    let (refusing, _port) = sdk_refusing_connections();
    rebroadcast(&Arc::new(refusing), &store, &spend, MAX_REBROADCASTS)
        .await
        .expect("tried");
    assert_eq!(
        records(&store).await[0].rebroadcasts,
        1,
        "a sending that may have reached a node is one of the bounded tries"
    );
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
