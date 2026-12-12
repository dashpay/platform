use super::*;
use crate::wallet::shielded::store::InMemoryShieldedStore;
use dashcore::Network;
use dpp::shielded::compute_minimum_shielded_fee;
use dpp::version::PlatformVersion;
use grovedb_commitment_tree::ProvingKey;

/// A note worth 1 DASH, so the fee never decides how many notes an amount needs.
const NOTE: u64 = 100_000_000_000;
const WALLET_ID: WalletId = [0x71; 32];
const ID: SubwalletId = SubwalletId {
    wallet_id: WALLET_ID,
    account_index: 0,
};

struct UnreachableProver;
impl OrchardProver for UnreachableProver {
    fn proving_key(&self) -> &ProvingKey {
        panic!("nothing is proved")
    }
}

fn note(position: u8, value: u64) -> ShieldedNote {
    ShieldedNote {
        position: position.into(),
        cmx: [position; 32],
        nullifier: [position; 32],
        block_height: 1,
        is_spent: false,
        value,
        note_data: vec![],
    }
}

fn sdk() -> Arc<dash_sdk::Sdk> {
    Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap(),
    )
}

#[tokio::test]
async fn should_refuse_an_unshield_to_an_address_type_its_version_lacks_before_selecting_notes() {
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::get(15).unwrap())
            .build()
            .unwrap(),
    );
    let store = store_with(&[]).await;
    let keys = OrchardKeySet::from_seed(&[0x42; 32], Network::Testnet, 0).unwrap();
    let error = unshield_with_plan(
        &sdk,
        &store,
        &RecordedAnchorCache::new(),
        None,
        WALLET_ID,
        &keys,
        0,
        &PlatformAddress::P2pqkh([9; 32]),
        NOTE,
        &UnreachableProver,
        None,
    )
    .await
    .expect_err("protocol version 15 has no P2pqkh addresses");
    std::assert_matches!(&error, PlatformWalletError::ShieldedBuildError(message)
            if message.contains("protocol version 15 does not have"));
    assert_eq!(unspent(&store).await, 0);
}

async fn store_with(notes: &[ShieldedNote]) -> Arc<RwLock<InMemoryShieldedStore>> {
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    for note in notes {
        store.write().await.save_note(ID, note).unwrap();
    }
    store
}

async fn unspent(store: &Arc<RwLock<InMemoryShieldedStore>>) -> usize {
    store.read().await.get_unspent_notes(ID).unwrap().len()
}

async fn plan(store: &Arc<RwLock<InMemoryShieldedStore>>, amount: u64) -> ShieldedSpendPlan {
    plan_spend(
        &sdk(),
        store,
        WALLET_ID,
        0,
        ShieldedSpendKind::Transfer,
        ShieldedSpendAmount::Exact(amount),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn should_plan_five_notes_at_their_fee_without_reserving_them() {
    let store = store_with(&(0..6).map(|i| note(i, NOTE)).collect::<Vec<_>>()).await;

    let plan = plan(&store, 4 * NOTE + 1).await;

    assert_eq!(plan.note_count(), 5);
    assert_eq!(
        plan.fee,
        compute_minimum_shielded_fee(5, PlatformVersion::latest()).expect("fee")
    );
    assert_eq!(unspent(&store).await, 6);
}

#[tokio::test]
async fn should_reserve_the_planned_notes_when_nothing_moved() {
    let store = store_with(&(0..6).map(|i| note(i, NOTE)).collect::<Vec<_>>()).await;
    let amount = 4 * NOTE + 1;
    let plan = plan(&store, amount).await;

    let (selected, total_input, fee, reservation) = reserve_unspent_notes(
        &sdk(),
        &store,
        ID,
        amount,
        ShieldedSpendKind::Transfer,
        Some(&plan.digest),
        PlatformVersion::latest(),
    )
    .await
    .unwrap();

    let mut nullifiers: Vec<[u8; 32]> = selected.iter().map(|n| n.nullifier).collect();
    nullifiers.sort_unstable();
    assert_eq!(
        (nullifiers, total_input, fee),
        (plan.nullifiers.clone(), plan.total_input, plan.fee)
    );
    assert_eq!(unspent(&store).await, 1);
    reservation.cancel().await;
}

#[tokio::test]
async fn should_refuse_a_spend_of_a_transition_not_active_at_its_version_and_reserve_nothing() {
    let store = store_with(&[note(0, NOTE)]).await;
    let reserve_at = |version| {
        let store = store.clone();
        async move {
            reserve_unspent_notes(
                &sdk(),
                &store,
                ID,
                NOTE / 2,
                ShieldedSpendKind::IdentityTopUp,
                None,
                PlatformVersion::get(version).unwrap(),
            )
            .await
        }
    };

    let refused = reserve_at(13).await;
    assert!(
        matches!(refused, Err(PlatformWalletError::ShieldedBuildError(_))),
        "an identity top-up is not active at protocol 13, got {:?}",
        refused.map(|(selected, ..)| selected.len())
    );
    assert_eq!(unspent(&store).await, 1);

    let (_, _, _, reservation) = reserve_at(14).await.unwrap();
    assert_eq!(unspent(&store).await, 0);
    reservation.cancel().await;
}

#[tokio::test]
async fn should_refuse_a_plan_whose_notes_moved_and_reserve_nothing() {
    let amount = 4 * NOTE + 1;
    for change in ["added", "spent"] {
        let store = store_with(&(0..6).map(|i| note(i, NOTE)).collect::<Vec<_>>()).await;
        let plan = plan(&store, amount).await;
        match change {
            "added" => store
                .write()
                .await
                .save_note(ID, &note(9, 10 * NOTE))
                .unwrap(),
            _ => {
                store
                    .write()
                    .await
                    .mark_spent(ID, &plan.nullifiers[0])
                    .unwrap();
            }
        }
        let before = unspent(&store).await;

        let refused = reserve_unspent_notes(
            &sdk(),
            &store,
            ID,
            amount,
            ShieldedSpendKind::Transfer,
            Some(&plan.digest),
            PlatformVersion::latest(),
        )
        .await;

        assert!(
            matches!(
                refused,
                Err(PlatformWalletError::ShieldedPlanChanged { .. })
            ),
            "a note {change} after the plan must refuse it, got {:?}",
            refused.map(|(selected, ..)| selected.len())
        );
        assert_eq!(unspent(&store).await, before, "nothing reserved ({change})");
    }
}

#[tokio::test]
async fn should_run_a_transfer_against_its_plan_or_refuse_it_unbuilt() {
    let keys = OrchardKeySet::from_seed(&[0x42; 64], Network::Testnet, 0).unwrap();
    let store = store_with(&(0..3).map(|i| note(i, NOTE)).collect::<Vec<_>>()).await;
    let amount = NOTE;
    let plan = plan(&store, amount).await;
    let transfer = |expected: [u8; 32]| {
        let (store, keys) = (Arc::clone(&store), &keys);
        async move {
            transfer_with_plan(
                &sdk(),
                &store,
                &RecordedAnchorCache::with_ttl(std::time::Duration::ZERO),
                None,
                WALLET_ID,
                keys,
                0,
                &keys.default_address,
                amount,
                [0; 36],
                &UnreachableProver,
                Some(&expected),
            )
            .await
        }
    };

    let held = transfer(plan.digest).await;
    std::assert_matches!(
        held,
        Err(PlatformWalletError::Sdk(_)),
        "an unchanged plan must reach the mocked anchor fetch, got {held:?}"
    );

    store
        .write()
        .await
        .save_note(ID, &note(9, 10 * NOTE))
        .unwrap();
    let moved = transfer(plan.digest).await;
    std::assert_matches!(
        moved,
        Err(PlatformWalletError::ShieldedPlanChanged { .. }),
        "got {moved:?}"
    );
    assert_eq!(unspent(&store).await, 4);
}

#[tokio::test]
async fn should_check_the_plan_at_the_spends_captured_protocol_version() {
    let captured = PlatformVersion::get(13).unwrap();
    let notes: Vec<ShieldedNote> = (0..6).map(|i| note(i, NOTE)).collect();
    let amount = 4 * NOTE + 1;
    assert_ne!(
        compute_minimum_shielded_fee(5, captured).expect("fee"),
        compute_minimum_shielded_fee(5, sdk().version()).expect("fee")
    );
    let store = store_with(&notes).await;
    let plan = super::super::note_selection::plan_spend(
        &notes,
        ShieldedSpendKind::Transfer,
        ShieldedSpendAmount::Exact(amount),
        captured,
    )
    .unwrap();

    let moved = reserve_unspent_notes(
        &sdk(),
        &store,
        ID,
        amount,
        ShieldedSpendKind::Transfer,
        Some(&plan.digest),
        captured,
    )
    .await;
    assert!(
        matches!(
            moved,
            Err(PlatformWalletError::ShieldedPlanChanged {
                fresh_selection: None
            })
        ),
        "the SDK moved past the captured version, got {:?}",
        moved.map(|(selected, ..)| selected.len())
    );
    assert_eq!(unspent(&store).await, 6);

    let pinned = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_version(captured)
            .build()
            .unwrap(),
    );
    let (_, _, fee, reservation) = reserve_unspent_notes(
        &pinned,
        &store,
        ID,
        amount,
        ShieldedSpendKind::Transfer,
        Some(&plan.digest),
        captured,
    )
    .await
    .expect("the plan holds at the captured version");

    assert_eq!(fee, plan.fee);
    reservation.cancel().await;
}

#[tokio::test]
async fn should_refuse_a_plan_made_at_another_protocol_version_even_at_an_equal_fee() {
    let kind = ShieldedSpendKind::IdentityTopUp;
    let planned_at = PlatformVersion::get(14).unwrap();
    let spent_at = PlatformVersion::latest();
    assert_ne!(planned_at.protocol_version, spent_at.protocol_version);
    let notes: Vec<ShieldedNote> = (0..3).map(|i| note(i, NOTE)).collect();
    let store = store_with(&notes).await;
    let plan = super::super::note_selection::plan_spend(
        &notes,
        kind,
        ShieldedSpendAmount::Exact(NOTE),
        planned_at,
    )
    .unwrap();
    let at_spend = super::super::note_selection::plan_spend(
        &notes,
        kind,
        ShieldedSpendAmount::Exact(NOTE),
        spent_at,
    )
    .unwrap();
    assert_eq!(
        (at_spend.fee, &at_spend.nullifiers),
        (plan.fee, &plan.nullifiers)
    );

    let refused =
        reserve_unspent_notes(&sdk(), &store, ID, NOTE, kind, Some(&plan.digest), spent_at).await;

    assert!(
        matches!(
            refused,
            Err(PlatformWalletError::ShieldedPlanChanged { .. })
        ),
        "got {:?}",
        refused.map(|(selected, ..)| selected.len())
    );
    assert_eq!(unspent(&store).await, 3);
}

#[tokio::test]
async fn should_quote_no_fresh_selection_when_notes_and_network_version_both_moved() {
    use std::task::{Context, Poll, Waker};

    let kind = ShieldedSpendKind::Transfer;
    let network = PlatformVersion::latest().protocol_version;
    assert_ne!(start_version(kind), network);
    let case = VersionMovesDuringAnchorFetch::serving_pinned(kind, start_version(kind)).await;
    // Hold the store so that the reservation suspends at its write lock, after every
    // check it runs before the lock.
    let mut held = case.store.write().await;
    let mut reserving = Box::pin(reserve_unspent_notes(
        &case.sdk,
        &case.store,
        ID,
        NOTE,
        kind,
        Some(&case.plan.digest),
        PlatformVersion::get(start_version(kind)).unwrap(),
    ));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(reserving.as_mut().poll(&mut cx).is_pending());
    // Meanwhile the planned note is replaced and another task verifies a newer version.
    held.mark_spent(ID, &case.plan.nullifiers[0]).unwrap();
    held.save_note(ID, &note(9, 10 * NOTE)).unwrap();
    case.sdk.mock_verified_protocol_version(network).unwrap();
    drop(held);

    let Poll::Ready(refused) = reserving.as_mut().poll(&mut cx) else {
        panic!("the reservation finishes once the store is free");
    };

    assert!(
        matches!(
            refused,
            Err(PlatformWalletError::ShieldedPlanChanged {
                fresh_selection: None
            })
        ),
        "got {:?}",
        refused.map(|(selected, ..)| selected.len())
    );
    assert_eq!(
        case.store
            .read()
            .await
            .get_unspent_notes(ID)
            .expect("notes")
            .len(),
        1
    );
    let _ = std::fs::remove_file(&case.path);
}

#[test]
fn should_refuse_a_built_fee_other_than_the_planned_one() {
    let digest = [7; 32];
    ensure_built_fee(500, 500, 500, Some(&digest)).unwrap();
    ensure_built_fee(500, 500, 500, None).unwrap();
    std::assert_matches!(
        ensure_built_fee(510, 500, 500, Some(&digest)),
        Err(PlatformWalletError::ShieldedPlanChanged {
            fresh_selection: None
        })
    );
    std::assert_matches!(
        ensure_built_fee(510, 500, 500, None),
        Err(PlatformWalletError::ShieldedBuildError(_))
    );
    // Built and selected at the old version, the network applies the new one's fee.
    std::assert_matches!(
        ensure_built_fee(500, 500, 530, Some(&digest)),
        Err(PlatformWalletError::ShieldedPlanChanged {
            fresh_selection: None
        })
    );
    std::assert_matches!(
        ensure_built_fee(500, 500, 530, None),
        Err(PlatformWalletError::ShieldedBuildError(_))
    );
}

#[tokio::test]
async fn should_report_an_exhausted_selection_as_a_changed_plan() {
    let amount = 4 * NOTE + 1;
    for (left, unplanned) in [(0, "no unspent notes"), (2, "insufficient balance")] {
        let store = store_with(&(0..6).map(|i| note(i, NOTE)).collect::<Vec<_>>()).await;
        let plan = plan(&store, amount).await;
        for position in left..6u8 {
            store.write().await.mark_spent(ID, &[position; 32]).unwrap();
        }
        let reserve = |expected: Option<[u8; 32]>| {
            let store = Arc::clone(&store);
            async move {
                reserve_unspent_notes(
                    &sdk(),
                    &store,
                    ID,
                    amount,
                    ShieldedSpendKind::Transfer,
                    expected.as_ref(),
                    PlatformVersion::latest(),
                )
                .await
                .map(|(selected, ..)| selected.len())
            }
        };

        let planned = reserve(Some(plan.digest)).await;
        std::assert_matches!(
            planned,
            Err(PlatformWalletError::ShieldedPlanChanged { .. }),
            "{unplanned} with a plan: got {planned:?}"
        );
        let bare = reserve(None).await;
        std::assert_matches!(
            bare,
            Err(PlatformWalletError::ShieldedNoUnspentNotes
                | PlatformWalletError::ShieldedInsufficientBalance { .. }),
            "{unplanned} without a plan: got {bare:?}"
        );
    }
}

#[tokio::test]
async fn should_report_a_selection_that_no_longer_fits_one_transition_as_a_changed_plan() {
    // One transition spends 16 notes at the latest protocol version.
    let amount = 16 * NOTE;
    let mut notes = vec![note(0, 20 * NOTE)];
    notes.extend((1..=17).map(|i| note(i, NOTE)));
    let store = store_with(&notes).await;
    let plan = plan(&store, amount).await;
    store.write().await.mark_spent(ID, &[0; 32]).unwrap();
    let reserve = |expected: Option<[u8; 32]>| {
        let store = Arc::clone(&store);
        async move {
            reserve_unspent_notes(
                &sdk(),
                &store,
                ID,
                amount,
                ShieldedSpendKind::Transfer,
                expected.as_ref(),
                PlatformVersion::latest(),
            )
            .await
            .map(|(selected, ..)| selected.len())
        }
    };

    let planned = reserve(Some(plan.digest)).await;
    std::assert_matches!(
        planned,
        Err(PlatformWalletError::ShieldedPlanChanged { .. }),
        "with a plan: got {planned:?}"
    );
    let message = planned.unwrap_err().to_string();
    assert!(
        !message.contains("0 notes") && message.contains("plan the spend again"),
        "no fresh selection is quoted as 0 notes for a fee of 0: {message}"
    );
    let bare = reserve(None).await;
    std::assert_matches!(
        bare,
        Err(PlatformWalletError::ShieldedSpendTooManyNotes {
            needed: 17,
            max: 16
        }),
        "without a plan: got {bare:?}"
    );
}

#[tokio::test]
async fn should_run_a_public_identity_top_up_against_its_plan() {
    let keys = OrchardKeySet::from_seed(&[0x42; 64], Network::Testnet, 0).unwrap();
    let store = store_with(&(0..3).map(|i| note(i, NOTE)).collect::<Vec<_>>()).await;
    let amount = NOTE;
    let plan = plan_spend(
        &sdk(),
        &store,
        WALLET_ID,
        0,
        ShieldedSpendKind::IdentityTopUp,
        ShieldedSpendAmount::Exact(amount),
    )
    .await
    .unwrap();
    let top_up = |expected: [u8; 32]| {
        let (store, keys) = (Arc::clone(&store), &keys);
        async move {
            identity_top_up_from_pool_with_plan(
                &sdk(),
                &store,
                &RecordedAnchorCache::with_ttl(std::time::Duration::ZERO),
                None,
                WALLET_ID,
                keys,
                0,
                Identifier::new([5; 32]),
                amount,
                &UnreachableProver,
                Some(&expected),
            )
            .await
        }
    };

    let held = top_up(plan.digest).await;
    std::assert_matches!(
        held,
        Err(PlatformWalletError::Sdk(_)),
        "an unchanged plan must reach the mocked anchor fetch, got {held:?}"
    );

    store
        .write()
        .await
        .save_note(ID, &note(9, 10 * NOTE))
        .unwrap();
    let moved = top_up(plan.digest).await;
    std::assert_matches!(
        moved,
        Err(PlatformWalletError::ShieldedPlanChanged { .. }),
        "got {moved:?}"
    );
    assert_eq!(unspent(&store).await, 4);
}

/// The protocol version a `kind` spend starts at in these fixtures: 13, or 14 for an
/// identity top-up, which activates there ([`ensure_spend_kind_active`]).
fn start_version(kind: ShieldedSpendKind) -> u32 {
    match kind {
        ShieldedSpendKind::IdentityTopUp => 14,
        _ => 13,
    }
}

/// The fee of a `kind` plan made at its start version moves with the network's newest
/// version, except for an identity top-up, whose fee is the same from 14 to the newest:
/// the spend is refused there on the version moving alone, with the plan's own fee.
fn assert_fee_moved_with_version(
    kind: ShieldedSpendKind,
    fee_at_newest: Credits,
    planned_fee: Credits,
    context: &str,
) {
    match kind {
        ShieldedSpendKind::IdentityTopUp => assert_eq!(
            fee_at_newest, planned_fee,
            "the fee holds from 14 ({context})"
        ),
        _ => assert_ne!(fee_at_newest, planned_fee, "the fee moved ({context})"),
    }
}

/// A spend whose version check is the only thing in its way: one real note in a real
/// tree, a plan made at the kind's start version ([`start_version`]), and a mocked anchor
/// fetch whose answer moves the SDK to the newest version.
struct VersionMovesDuringAnchorFetch {
    sdk: Arc<dash_sdk::Sdk>,
    store: Arc<RwLock<crate::wallet::shielded::file_store::FileBackedShieldedStore>>,
    plan: ShieldedSpendPlan,
    path: std::path::PathBuf,
    /// The spend's recorded-anchor cache: a zero TTL (nothing reused) unless
    /// [`Self::with_warm_cache`] filled it.
    anchor_cache: RecordedAnchorCache,
    anchor: [u8; 32],
}

impl VersionMovesDuringAnchorFetch {
    async fn new(kind: ShieldedSpendKind) -> Self {
        Self::serving(kind, PlatformVersion::latest().protocol_version).await
    }

    /// The mocked answers report protocol version `served`, so one at the SDK's own
    /// version teaches it nothing until [`Self::move_version_now`].
    async fn serving(kind: ShieldedSpendKind, served: u32) -> Self {
        Self::serving_with(kind, served, false).await
    }

    /// [`Self::serving`] for an SDK whose operation version is pinned to the kind's start
    /// version
    /// (`SdkBuilder::with_version`): it still learns the verified network version from
    /// the answers, but never moves its own.
    async fn serving_pinned(kind: ShieldedSpendKind, served: u32) -> Self {
        Self::serving_with(kind, served, true).await
    }

    async fn serving_with(kind: ShieldedSpendKind, served: u32, pinned: bool) -> Self {
        use crate::wallet::shielded::file_store::FileBackedShieldedStore;
        use dash_sdk::query_types::{NoParamQuery, ShieldedAnchors};

        let path = select_recorded_spends_tests::temp_tree_path("version_moves");
        let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
        let owned = select_recorded_spends_tests::real_note_worth(0, 10 * NOTE);
        store.append_commitment(&owned.cmx, true).unwrap();
        store.checkpoint_tree(1).unwrap();
        let anchor = store.tree_anchor().unwrap();
        store.save_note(ID, &owned).unwrap();
        let store = Arc::new(RwLock::new(store));

        let start = PlatformVersion::get(start_version(kind)).unwrap();
        let builder = dash_sdk::SdkBuilder::new_mock();
        let mut sdk = if pinned {
            builder.with_version(start)
        } else {
            builder.with_initial_version(start)
        }
        .build()
        .unwrap();
        assert_eq!(sdk.protocol_version_number(), start.protocol_version);
        sdk.mock().set_response_protocol_version(served);
        sdk.mock()
            .expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(vec![anchor])))
            .await
            .unwrap();
        let sdk = Arc::new(sdk);
        let plan = plan_spend(
            &sdk,
            &store,
            WALLET_ID,
            0,
            kind,
            ShieldedSpendAmount::Exact(NOTE),
        )
        .await
        .unwrap();
        Self {
            sdk,
            store,
            plan,
            path,
            anchor_cache: RecordedAnchorCache::with_ttl(std::time::Duration::ZERO),
            anchor,
        }
    }

    /// A cache that already holds the recorded set with the note's anchor, fetched at the
    /// start version, as an earlier spend or the reservation-release pass leaves it.
    async fn with_warm_cache(mut self) -> Self {
        let size = self.store.read().await.tree_size().unwrap();
        let anchor_cache = RecordedAnchorCache::new();
        let bound = anchor_cache.for_sdk(&self.sdk).unwrap();
        bound.insert(
            Arc::new([self.anchor].into_iter().collect()),
            bound.stamp(),
            size,
            1,
        );
        assert!(bound.get(size).is_some());
        self.anchor_cache = anchor_cache;
        self
    }

    async fn run(
        &self,
        kind: ShieldedSpendKind,
        expected_plan: Option<&[u8; 32]>,
    ) -> Result<(), PlatformWalletError> {
        self.run_with(kind, expected_plan, &UnreachableProver).await
    }

    /// The SDK learns the newest protocol version from the next answer it verifies, as
    /// a verified query of another task would teach it.
    fn move_version_now(sdk: &Arc<dash_sdk::Sdk>) {
        use dash_sdk::platform::fetch_current_no_parameters::FetchCurrent;
        use dash_sdk::query_types::ShieldedAnchors;

        std::thread::scope(|scope| {
            scope.spawn(|| {
                sdk.as_ref()
                    .clone()
                    .mock()
                    .set_response_protocol_version(PlatformVersion::latest().protocol_version);
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(ShieldedAnchors::fetch_current_with_metadata(sdk))
                    .unwrap();
            });
        });
        assert_eq!(
            sdk.protocol_version_number(),
            PlatformVersion::latest().protocol_version
        );
    }

    async fn run_with<P: OrchardProver>(
        &self,
        kind: ShieldedSpendKind,
        expected_plan: Option<&[u8; 32]>,
        prover: &P,
    ) -> Result<(), PlatformWalletError> {
        let keys = OrchardKeySet::from_seed(&[0x42; 32], Network::Testnet, 0).unwrap();
        let (sdk, store) = (&self.sdk, &self.store);
        match kind {
            ShieldedSpendKind::Transfer => {
                transfer_with_plan(
                    sdk,
                    store,
                    &self.anchor_cache,
                    None,
                    WALLET_ID,
                    &keys,
                    0,
                    &keys.default_address,
                    NOTE,
                    [0; 36],
                    prover,
                    expected_plan,
                )
                .await
            }
            ShieldedSpendKind::Unshield => {
                unshield_with_plan(
                    sdk,
                    store,
                    &self.anchor_cache,
                    None,
                    WALLET_ID,
                    &keys,
                    0,
                    &PlatformAddress::P2pkh([9; 20]),
                    NOTE,
                    prover,
                    expected_plan,
                )
                .await
            }
            ShieldedSpendKind::Withdrawal { core_fee_per_byte } => {
                withdraw_with_plan(
                    sdk,
                    store,
                    &self.anchor_cache,
                    None,
                    WALLET_ID,
                    &keys,
                    0,
                    &dashcore::Address::dummy(Network::Testnet, 1),
                    NOTE,
                    core_fee_per_byte,
                    prover,
                    expected_plan,
                )
                .await
            }
            ShieldedSpendKind::IdentityTopUp => identity_top_up_from_pool_with_plan(
                sdk,
                store,
                &self.anchor_cache,
                None,
                WALLET_ID,
                &keys,
                0,
                Identifier::new([5; 32]),
                NOTE,
                prover,
                expected_plan,
            )
            .await
            .map(|_| ()),
        }
    }
}

#[tokio::test]
async fn should_refuse_a_spend_when_the_protocol_version_moved_during_the_anchor_fetch() {
    for kind in [
        ShieldedSpendKind::Transfer,
        ShieldedSpendKind::Unshield,
        ShieldedSpendKind::Withdrawal {
            core_fee_per_byte: 1,
        },
        ShieldedSpendKind::IdentityTopUp,
    ] {
        for planned in [true, false] {
            let case = VersionMovesDuringAnchorFetch::new(kind).await;
            let refused = case.run(kind, planned.then_some(&case.plan.digest)).await;

            assert_eq!(
                case.sdk.protocol_version_number(),
                PlatformVersion::latest().protocol_version,
                "the anchor fetch moved the version ({kind:?})"
            );
            let fresh = plan_spend(
                &case.sdk,
                &case.store,
                WALLET_ID,
                0,
                kind,
                ShieldedSpendAmount::Exact(NOTE),
            )
            .await
            .unwrap();
            assert_fee_moved_with_version(kind, fresh.fee, case.plan.fee, &format!("{kind:?}"));
            match (planned, &refused) {
                (true, Err(PlatformWalletError::ShieldedPlanChanged { fresh_selection })) => {
                    assert_eq!(
                        *fresh_selection, None,
                        "a moved version quotes no selection it did not make ({kind:?})"
                    )
                }
                (false, Err(PlatformWalletError::ShieldedBuildError(message))) => {
                    assert!(
                        message.contains(&start_version(kind).to_string())
                            && message
                                .contains(&PlatformVersion::latest().protocol_version.to_string()),
                        "the build error names both versions: {message}"
                    )
                }
                _ => panic!("{kind:?} planned={planned}: got {refused:?}"),
            }
            let guard = case.store.read().await;
            assert_eq!(
                guard.get_unspent_notes(ID).expect("notes").len(),
                1,
                "the note is released ({kind:?})"
            );
            assert!(
                guard.get_activity_ids(ID).expect("activity").is_empty(),
                "no activity row ({kind:?})"
            );
            drop(guard);
            let _ = std::fs::remove_file(&case.path);
        }
    }
}

#[tokio::test]
async fn should_fetch_the_anchor_set_for_a_plan_checked_spend_despite_a_warm_cache() {
    use dash_sdk::dapi_grpc::platform::v0::get_shielded_anchors_request::{
        self, GetShieldedAnchorsRequestV0,
    };
    use dash_sdk::dapi_grpc::platform::v0::GetShieldedAnchorsRequest;

    let anchors_request = GetShieldedAnchorsRequest {
        version: Some(get_shielded_anchors_request::Version::V0(
            GetShieldedAnchorsRequestV0 {
                prove: true,
                token_id: None,
            },
        )),
    };
    for kind in [
        ShieldedSpendKind::Transfer,
        ShieldedSpendKind::Unshield,
        ShieldedSpendKind::Withdrawal {
            core_fee_per_byte: 1,
        },
        ShieldedSpendKind::IdentityTopUp,
    ] {
        let case = VersionMovesDuringAnchorFetch::new(kind)
            .await
            .with_warm_cache()
            .await;
        let refused = case.run(kind, Some(&case.plan.digest)).await;

        std::assert_matches!(
            refused,
            Err(PlatformWalletError::ShieldedPlanChanged {
                fresh_selection: None
            }),
            "{kind:?}: got {refused:?}"
        );
        assert_eq!(
            (*case.sdk)
                .clone()
                .mock()
                .request_count(&anchors_request)
                .await,
            1,
            "the spend fetched the recorded set ({kind:?})"
        );
        assert_eq!(
            case.sdk.protocol_version_number(),
            PlatformVersion::latest().protocol_version,
            "the fetch taught the SDK the network's version ({kind:?})"
        );
        let guard = case.store.read().await;
        assert_eq!(
            guard.get_unspent_notes(ID).expect("notes").len(),
            1,
            "the note is released ({kind:?})"
        );
        assert!(
            guard.get_activity_ids(ID).expect("activity").is_empty(),
            "no activity row ({kind:?})"
        );
        drop(guard);
        let _ = std::fs::remove_file(&case.path);
    }
}

/// When, after the spend checked the version at the anchor, the SDK learns the newer one.
#[derive(Clone, Copy, Debug)]
enum LearnsVersion {
    /// While the proof is made, as a verified query of another task answers meanwhile.
    WhileProving,
    /// While the spend waits for the store to record its activity row.
    WhileRecordingActivity,
    /// While the proof is made, a pinned SDK verifies an answer of the newest network
    /// version: its own version never moves, only the verified network version does.
    VerifiedNetworkWhileProving,
}

/// The real prover, which first does what `when` asks of the world.
struct VersionMovingProver {
    when: LearnsVersion,
    sdk: Arc<dash_sdk::Sdk>,
    store: Arc<RwLock<crate::wallet::shielded::file_store::FileBackedShieldedStore>>,
    held: std::sync::Mutex<
        Option<
            tokio::sync::OwnedRwLockWriteGuard<
                crate::wallet::shielded::file_store::FileBackedShieldedStore,
            >,
        >,
    >,
    key: &'static crate::wallet::shielded::prover::CachedOrchardProver,
}

impl OrchardProver for VersionMovingProver {
    fn proving_key(&self) -> &ProvingKey {
        match self.when {
            LearnsVersion::WhileProving => {
                VersionMovesDuringAnchorFetch::move_version_now(&self.sdk)
            }
            LearnsVersion::VerifiedNetworkWhileProving => self
                .sdk
                .mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
                .unwrap(),
            // The store stays locked from here, so the spend parks at the write that
            // records its activity row.
            LearnsVersion::WhileRecordingActivity => {
                *self.held.lock().unwrap() = Some(
                    self.store
                        .clone()
                        .try_write_owned()
                        .expect("nobody holds the store while proving"),
                );
            }
        }
        OrchardProver::proving_key(&self.key)
    }
}

#[tokio::test]
async fn should_refuse_a_spend_when_the_protocol_version_moved_after_the_anchor_check() {
    let key: &'static crate::wallet::shielded::prover::CachedOrchardProver =
        Box::leak(Box::default());
    for when in [
        LearnsVersion::WhileProving,
        LearnsVersion::WhileRecordingActivity,
    ] {
        for kind in [
            ShieldedSpendKind::Transfer,
            ShieldedSpendKind::Unshield,
            ShieldedSpendKind::Withdrawal {
                core_fee_per_byte: 1,
            },
            ShieldedSpendKind::IdentityTopUp,
        ] {
            let case = VersionMovesDuringAnchorFetch::serving(kind, start_version(kind)).await;
            let prover = VersionMovingProver {
                when,
                sdk: case.sdk.clone(),
                store: case.store.clone(),
                held: std::sync::Mutex::new(None),
                key,
            };
            let mut spend = Box::pin(case.run_with(kind, Some(&case.plan.digest), &prover));
            let refused = match when {
                LearnsVersion::WhileProving | LearnsVersion::VerifiedNetworkWhileProving => {
                    spend.await
                }
                LearnsVersion::WhileRecordingActivity => {
                    // Poll until the spend parks on the held store lock.
                    loop {
                        let polled = std::future::poll_fn(|cx| {
                            std::task::Poll::Ready(spend.as_mut().poll(cx))
                        })
                        .await;
                        if let std::task::Poll::Ready(done) = polled {
                            panic!("{kind:?} was not parked on the store: {done:?}");
                        }
                        if prover.held.lock().unwrap().is_some() {
                            break;
                        }
                        tokio::task::yield_now().await;
                    }
                    VersionMovesDuringAnchorFetch::move_version_now(&case.sdk);
                    drop(prover.held.lock().unwrap().take());
                    spend.await
                }
            };

            std::assert_matches!(
                refused,
                Err(PlatformWalletError::ShieldedPlanChanged { .. }),
                "{when:?} {kind:?} is refused as a changed plan, got {refused:?}"
            );
            let fresh = plan_spend(
                &case.sdk,
                &case.store,
                WALLET_ID,
                0,
                kind,
                ShieldedSpendAmount::Exact(NOTE),
            )
            .await
            .unwrap();
            assert_fee_moved_with_version(
                kind,
                fresh.fee,
                case.plan.fee,
                &format!("{when:?} {kind:?}"),
            );
            match &refused {
                Err(PlatformWalletError::ShieldedPlanChanged { fresh_selection }) => {
                    assert_eq!(
                        *fresh_selection, None,
                        "a moved version quotes no selection it did not make \
                         ({when:?} {kind:?})"
                    )
                }
                other => panic!("{when:?} {kind:?}: got {other:?}"),
            }
            let guard = case.store.read().await;
            assert_eq!(
                guard.get_unspent_notes(ID).expect("notes").len(),
                1,
                "the note is released ({when:?} {kind:?})"
            );
            assert!(
                guard
                    .get_activity(ID, 0, 10)
                    .expect("activity")
                    .iter()
                    .all(|row| row.status != ShieldedActivityStatus::Pending),
                "no activity row reads in flight ({when:?} {kind:?})"
            );
            assert!(
                guard.pending_redrives(ID).expect("records").is_empty(),
                "no recovery record stays ({when:?} {kind:?})"
            );
            drop(guard);
            let _ = std::fs::remove_file(&case.path);
        }
    }
}

/// What a pinned SDK's spend leaves behind when it is refused as a changed plan priced
/// at the newest network version: the note released, no activity row, no recovery record.
async fn assert_pinned_spend_refused(
    case: &VersionMovesDuringAnchorFetch,
    kind: ShieldedSpendKind,
    refused: Result<(), PlatformWalletError>,
) {
    let network = PlatformVersion::latest().protocol_version;
    let info = case.sdk.protocol_version_info();
    assert_eq!(info.verified_version, Some(network), "{kind:?}");
    assert_eq!(
        case.sdk.protocol_version_number(),
        start_version(kind),
        "the pin held ({kind:?})"
    );
    let at_network = kind
        .fee_kind()
        .compute(SPEND_MIN_ACTIONS, PlatformVersion::latest())
        .unwrap();
    assert_fee_moved_with_version(kind, at_network, case.plan.fee, &format!("{kind:?}"));
    match refused {
        Err(PlatformWalletError::ShieldedPlanChanged { fresh_selection }) => assert_eq!(
            fresh_selection, None,
            "a moved version quotes no selection it did not make ({kind:?})"
        ),
        other => panic!("{kind:?}: got {other:?}"),
    }
    let guard = case.store.read().await;
    assert_eq!(
        guard.get_unspent_notes(ID).expect("notes").len(),
        1,
        "the note is released ({kind:?})"
    );
    assert!(
        guard
            .get_activity(ID, 0, 10)
            .expect("activity")
            .iter()
            .all(|row| row.status != ShieldedActivityStatus::Pending),
        "no activity row reads in flight ({kind:?})"
    );
    assert!(
        guard.pending_redrives(ID).expect("records").is_empty(),
        "no recovery record ({kind:?})"
    );
}

const EVERY_SPEND_KIND: [ShieldedSpendKind; 4] = [
    ShieldedSpendKind::Transfer,
    ShieldedSpendKind::Unshield,
    ShieldedSpendKind::Withdrawal {
        core_fee_per_byte: 1,
    },
    ShieldedSpendKind::IdentityTopUp,
];

#[tokio::test]
async fn should_refuse_a_pinned_sdk_spend_whose_verified_network_version_differs() {
    for kind in EVERY_SPEND_KIND {
        let case = VersionMovesDuringAnchorFetch::serving_pinned(kind, start_version(kind)).await;
        // The plan was made before the SDK verified anything newer.
        case.sdk
            .mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
            .unwrap();

        let refused = case.run(kind, Some(&case.plan.digest)).await;

        assert_pinned_spend_refused(&case, kind, refused).await;
        let _ = std::fs::remove_file(&case.path);
    }
}

#[tokio::test]
async fn should_refuse_a_pinned_sdk_spend_when_the_network_version_is_verified_while_proving() {
    let key: &'static crate::wallet::shielded::prover::CachedOrchardProver =
        Box::leak(Box::default());
    for kind in EVERY_SPEND_KIND {
        let case = VersionMovesDuringAnchorFetch::serving_pinned(kind, start_version(kind)).await;
        let prover = VersionMovingProver {
            when: LearnsVersion::VerifiedNetworkWhileProving,
            sdk: case.sdk.clone(),
            store: case.store.clone(),
            held: std::sync::Mutex::new(None),
            key,
        };

        let refused = case.run_with(kind, Some(&case.plan.digest), &prover).await;

        assert_pinned_spend_refused(&case, kind, refused).await;
        let _ = std::fs::remove_file(&case.path);
    }
}

#[tokio::test]
async fn should_refuse_to_plan_with_a_pinned_sdk_whose_verified_network_version_differs() {
    let network = PlatformVersion::latest().protocol_version;
    let case = VersionMovesDuringAnchorFetch::serving_pinned(ShieldedSpendKind::Unshield, 13).await;
    case.sdk.mock_verified_protocol_version(network).unwrap();

    let planned = plan_spend(
        &case.sdk,
        &case.store,
        WALLET_ID,
        0,
        ShieldedSpendKind::Unshield,
        ShieldedSpendAmount::Exact(NOTE),
    )
    .await;

    std::assert_matches!(&planned, Err(PlatformWalletError::ShieldedBuildError(message))
            if message.contains("13") && message.contains(&network.to_string()),
        "got {planned:?}");
    let _ = std::fs::remove_file(&case.path);
}

#[tokio::test]
async fn should_refuse_to_plan_when_the_verified_network_version_is_unsupported() {
    let unsupported = PlatformVersion::latest().protocol_version + 1;
    let case = VersionMovesDuringAnchorFetch::serving_pinned(ShieldedSpendKind::Unshield, 13).await;
    case.sdk
        .mock_verified_protocol_version(unsupported)
        .unwrap();

    let planned = plan_spend(
        &case.sdk,
        &case.store,
        WALLET_ID,
        0,
        ShieldedSpendKind::Unshield,
        ShieldedSpendAmount::Exact(NOTE),
    )
    .await;

    std::assert_matches!(
            &planned,
            Err(PlatformWalletError::NetworkProtocolVersionUnsupported {
                network,
                latest_supported,
            }) if *network == unsupported
                && *latest_supported == PlatformVersion::latest().protocol_version,
        "got {planned:?}");
    let _ = std::fs::remove_file(&case.path);
}

#[tokio::test]
async fn should_refuse_to_plan_when_the_network_version_is_verified_during_the_store_read() {
    use std::task::{Context, Poll, Waker};

    let network = PlatformVersion::latest().protocol_version;
    let case = VersionMovesDuringAnchorFetch::serving_pinned(ShieldedSpendKind::Unshield, 13).await;
    // Hold the store so that the planner suspends at its read.
    let held = case.store.write().await;
    let mut planning = Box::pin(plan_spend(
        &case.sdk,
        &case.store,
        WALLET_ID,
        0,
        ShieldedSpendKind::Unshield,
        ShieldedSpendAmount::Exact(NOTE),
    ));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(planning.as_mut().poll(&mut cx).is_pending());
    // Another task verifies a newer protocol version meanwhile.
    case.sdk.mock_verified_protocol_version(network).unwrap();
    drop(held);

    let Poll::Ready(planned) = planning.as_mut().poll(&mut cx) else {
        panic!("planning finishes once the store is free");
    };
    std::assert_matches!(&planned, Err(PlatformWalletError::ShieldedBuildError(message))
            if message.contains("13") && message.contains(&network.to_string()),
        "got {planned:?}");
    let _ = std::fs::remove_file(&case.path);
}

#[tokio::test]
async fn should_refuse_a_spend_when_the_verified_network_version_is_unsupported() {
    let unsupported = PlatformVersion::latest().protocol_version + 1;
    for planned in [true, false] {
        let case =
            VersionMovesDuringAnchorFetch::serving_pinned(ShieldedSpendKind::Unshield, 13).await;
        case.sdk
            .mock_verified_protocol_version(unsupported)
            .unwrap();

        let refused = case
            .run(
                ShieldedSpendKind::Unshield,
                planned.then_some(&case.plan.digest),
            )
            .await;

        std::assert_matches!(
                &refused,
                Err(PlatformWalletError::NetworkProtocolVersionUnsupported {
                    network,
                    latest_supported,
                }) if *network == unsupported
                    && *latest_supported == PlatformVersion::latest().protocol_version,
            "planned={planned}: got {refused:?}");
        assert_eq!(
            case.store
                .read()
                .await
                .get_unspent_notes(ID)
                .expect("notes")
                .len(),
            1
        );
        let _ = std::fs::remove_file(&case.path);
    }
}

#[tokio::test]
async fn should_refuse_every_spend_before_reserving_when_the_verified_network_version_is_unsupported(
) {
    use std::task::{Context, Poll, Waker};

    let unsupported = PlatformVersion::latest().protocol_version + 1;
    for kind in EVERY_SPEND_KIND {
        for planned in [true, false] {
            let case =
                VersionMovesDuringAnchorFetch::serving_pinned(kind, start_version(kind)).await;
            case.sdk
                .mock_verified_protocol_version(unsupported)
                .unwrap();
            // Hold the store: a spend that tries to reserve a note waits here.
            let held = case.store.read().await;

            let mut spend = Box::pin(case.run(kind, planned.then_some(&case.plan.digest)));
            let Poll::Ready(refused) = spend.as_mut().poll(&mut Context::from_waker(Waker::noop()))
            else {
                panic!("{kind:?} planned={planned} waited for the store to reserve notes");
            };

            std::assert_matches!(
                    &refused,
                    Err(PlatformWalletError::NetworkProtocolVersionUnsupported {
                        network,
                        latest_supported,
                    }) if *network == unsupported
                        && *latest_supported == PlatformVersion::latest().protocol_version,
                "{kind:?} planned={planned}: got {refused:?}");
            assert_eq!(
                held.get_unspent_notes(ID).expect("notes").len(),
                1,
                "nothing reserved ({kind:?} planned={planned})"
            );
            drop(spend);
            drop(held);
            let _ = std::fs::remove_file(&case.path);
        }
    }
}

#[tokio::test]
async fn should_refuse_every_spend_when_the_network_version_turns_unsupported_while_it_waits_for_the_store(
) {
    use std::task::{Context, Poll, Waker};

    let unsupported = PlatformVersion::latest().protocol_version + 1;
    for kind in EVERY_SPEND_KIND {
        for planned in [true, false] {
            let case =
                VersionMovesDuringAnchorFetch::serving_pinned(kind, start_version(kind)).await;
            // Hold the store: the spend passes its early gate and waits for the lock.
            let held = case.store.read().await;
            let mut spend = Box::pin(case.run(kind, planned.then_some(&case.plan.digest)));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(
                spend.as_mut().poll(&mut cx).is_pending(),
                "{kind:?} planned={planned} waits for the store"
            );
            case.sdk
                .mock_verified_protocol_version(unsupported)
                .unwrap();
            drop(held);

            let Poll::Ready(refused) = spend.as_mut().poll(&mut cx) else {
                panic!("{kind:?} planned={planned} went on to the anchor fetch");
            };
            std::assert_matches!(
                    &refused,
                    Err(PlatformWalletError::NetworkProtocolVersionUnsupported { network, .. })
                        if *network == unsupported,
                "{kind:?} planned={planned}: got {refused:?}");
            drop(spend);
            assert_eq!(
                case.store
                    .read()
                    .await
                    .get_unspent_notes(ID)
                    .expect("notes")
                    .len(),
                1,
                "nothing reserved ({kind:?} planned={planned})"
            );
            let _ = std::fs::remove_file(&case.path);
        }
    }
}

#[tokio::test]
async fn should_refuse_an_unsupported_network_version_before_any_check_priced_at_the_sdk_version() {
    let unsupported = PlatformVersion::latest().protocol_version + 1;
    let is_unsupported = |result: &Result<(), PlatformWalletError>| {
        matches!(
            result,
            Err(PlatformWalletError::NetworkProtocolVersionUnsupported { network, .. })
                if *network == unsupported
        )
    };
    async fn withdraw_one_credit(
        case: &VersionMovesDuringAnchorFetch,
        plan: Option<&[u8; 32]>,
    ) -> Result<(), PlatformWalletError> {
        let keys = OrchardKeySet::from_seed(&[0x42; 32], Network::Testnet, 0).unwrap();
        withdraw_with_plan(
            &case.sdk,
            &case.store,
            &RecordedAnchorCache::with_ttl(std::time::Duration::ZERO),
            None,
            WALLET_ID,
            &keys,
            0,
            &dashcore::Address::dummy(Network::Testnet, 1),
            1,
            1,
            &UnreachableProver,
            plan,
        )
        .await
    }
    let withdrawal = ShieldedSpendKind::Withdrawal {
        core_fee_per_byte: 1,
    };

    for planned in [true, false] {
        // A one-credit withdrawal is out of range at the SDK's version...
        let case =
            VersionMovesDuringAnchorFetch::serving_pinned(withdrawal, start_version(withdrawal))
                .await;
        let digest = planned.then_some(case.plan.digest);
        let out_of_range = withdraw_one_credit(&case, digest.as_ref()).await;
        std::assert_matches!(
            out_of_range,
            Err(PlatformWalletError::ShieldedWithdrawalAmountOutOfRange { .. }),
            "planned={planned}: got {out_of_range:?}"
        );
        // ...but with an unsupported verified network version it is refused as that.
        case.sdk
            .mock_verified_protocol_version(unsupported)
            .unwrap();
        let refused = withdraw_one_credit(&case, digest.as_ref()).await;
        assert!(
            is_unsupported(&refused),
            "planned={planned}: got {refused:?}"
        );
        let _ = std::fs::remove_file(&case.path);

        // An identity top-up is not active at 13, the SDK's pinned version: the SDK's own
        // protocol gate refuses it first, before anything is reserved, with or without an
        // unsupported verified network version.
        let case =
            VersionMovesDuringAnchorFetch::serving_pinned(ShieldedSpendKind::Transfer, 13).await;
        let digest = planned.then_some(case.plan.digest);
        let is_not_active = |result: &Result<(), PlatformWalletError>| {
            matches!(
                result,
                Err(PlatformWalletError::Sdk(
                    dash_sdk::Error::ProtocolVersionNotActive { .. }
                ))
            )
        };
        let inactive = case
            .run(ShieldedSpendKind::IdentityTopUp, digest.as_ref())
            .await;
        assert!(
            is_not_active(&inactive),
            "planned={planned}: got {inactive:?}"
        );
        assert_eq!(
            case.store
                .read()
                .await
                .get_unspent_notes(ID)
                .expect("notes")
                .len(),
            1,
            "nothing reserved (planned={planned})"
        );
        case.sdk
            .mock_verified_protocol_version(unsupported)
            .unwrap();
        let refused = case
            .run(ShieldedSpendKind::IdentityTopUp, digest.as_ref())
            .await;
        assert!(
            is_not_active(&refused),
            "planned={planned}: got {refused:?}"
        );
        assert_eq!(
            case.store
                .read()
                .await
                .get_unspent_notes(ID)
                .expect("notes")
                .len(),
            1,
            "nothing reserved (planned={planned})"
        );
        let _ = std::fs::remove_file(&case.path);

        // A top-up the SDK's gate lets through (active at the SDK's version) is still
        // refused as unsupported once the verified network version has no tables here.
        let case = VersionMovesDuringAnchorFetch::serving_pinned(
            ShieldedSpendKind::IdentityTopUp,
            start_version(ShieldedSpendKind::IdentityTopUp),
        )
        .await;
        let digest = planned.then_some(case.plan.digest);
        case.sdk
            .mock_verified_protocol_version(unsupported)
            .unwrap();
        let refused = case
            .run(ShieldedSpendKind::IdentityTopUp, digest.as_ref())
            .await;
        assert!(
            is_unsupported(&refused),
            "planned={planned}: got {refused:?}"
        );
        let _ = std::fs::remove_file(&case.path);
    }
}
