//! The top-up of an identity paid by an asset lock, recorded as a pending operation and resolved
//! against a mock SDK.

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dpp::asset_lock::reduced_asset_lock_value::AssetLockValue;
use dpp::identity::accessors::IdentitySettersV0;
use dpp::identity::PartialIdentity;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use super::*;
use crate::outbox::kind::{IdentityCreateOrigin, OperationKind, TopUpLockOrigin};
use crate::outbox::policy::ResumePolicy;
use crate::outbox::record::{
    CannotLandReason, IntentKey, LandedBy, OperationId, PAID_FAILURE_CODE_NOT_KNOWN,
};
use crate::outbox::resolve::{OutcomeSource, Resolution, WaitProof, ATTRIBUTION_WINDOW};
use crate::outbox::view::{PendingOperationInfo, PendingOperationKind};
use crate::test_support::outbox::ScriptedReads;
use crate::test_support::persisters::RecordingPersister;
use crate::test_support::prelude::*;
use crate::test_support::scenario::WalletScenario;
use crate::wallet::asset_lock::tracked::AssetLockStatus;
use TopUpLockOrigin::{InvitationReclaim, OwnLock, RecordedRecipient};

/// The height of the block that proves the state of the lock.
const READ_AT: u64 = 100;
const BALANCE_BEFORE: u64 = 5_000;
const BALANCE_AFTER: u64 = 905_000;

fn out_point() -> OutPoint {
    OutPoint::new(Txid::from([0x71; 32]), 1)
}

fn recipient() -> Identifier {
    identifier(5)
}

/// A top-up from a lock of the wallet's own, known to be unused before it was sent.
fn top_up() -> AssetLockIdentityTopUp {
    AssetLockIdentityTopUp {
        out_point: out_point(),
        identity_id: recipient(),
        origin: OwnLock,
        unused_before_send: true,
    }
}

/// One whose lock may have been used in part before it was sent.
fn top_up_from_a_used_lock() -> AssetLockIdentityTopUp {
    AssetLockIdentityTopUp {
        unused_before_send: false,
        ..top_up()
    }
}

fn partly_used() -> StoredAssetLockInfo {
    let version = PlatformVersion::latest();
    StoredAssetLockInfo::PartiallyConsumed(
        AssetLockValue::new(100, Vec::new(), 40, Vec::new(), version).unwrap(),
    )
}

/// An SDK on a network that does not serve the state of an asset lock, as none does before protocol
/// version 16.
fn sdk_without_the_lock_read() -> dash_sdk::Sdk {
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::get(15).unwrap())
        .build()
        .unwrap()
        .with_protocol_gate_enforced();
    sdk.mock().set_response_protocol_version(15);
    sdk
}

/// A wallet that holds the identity and tracks the lock of a top-up it sent, whose outcome it does
/// not know.
struct Sent {
    wallet: Arc<PlatformWallet>,
    persister: Arc<RecordingPersister>,
    sdk: dash_sdk::Sdk,
    operation: OperationId,
    /// How many changesets the wallet stored before the top-up.
    stored_before: usize,
}

impl Sent {
    async fn new(top_up: AssetLockIdentityTopUp) -> Self {
        Self::on(fixtures::latest_sdk(), top_up).await
    }

    async fn on(sdk: dash_sdk::Sdk, top_up: AssetLockIdentityTopUp) -> Self {
        let mut identity = fixtures::identity(recipient(), BTreeMap::new());
        identity.set_balance(BALANCE_BEFORE);
        let wallet = WalletScenario::on(sdk.clone()).managing(identity);
        Self::by(wallet, sdk, top_up).await
    }

    /// The same of a wallet that does not hold the identity.
    async fn to_someone_else(top_up: AssetLockIdentityTopUp) -> Self {
        let sdk = fixtures::latest_sdk();
        Self::by(WalletScenario::on(sdk.clone()), sdk, top_up).await
    }

    async fn by(
        wallet: WalletScenario,
        sdk: dash_sdk::Sdk,
        top_up: AssetLockIdentityTopUp,
    ) -> Self {
        let persister = Arc::new(RecordingPersister::new());
        let wallet = wallet.persisting_to(Arc::clone(&persister)).wallet().await;
        let row = TrackedAssetLock {
            platform_address_recipients: None,
            operation_id: None,
            out_point: out_point(),
            transaction: fixtures::transaction(3, vec![], vec![]),
            account_index: 0,
            funding_type: AssetLockFundingType::IdentityTopUp,
            identity_index: 0,
            amount: 1_000_000,
            status: AssetLockStatus::ChainLocked,
            proof: None,
            shielded_recipient: None,
            identity_recipient: None,
            minimum_recipient_credits: None,
        };
        {
            let mut info = wallet.core().write_info().await.unwrap();
            info.tracked_asset_locks.insert(row.out_point, row);
        }
        let operation = wallet.outbox().dispatched_for_test(
            wallet.wallet_id(),
            OperationKind::IdentityTopUpFromAssetLock(top_up),
            IntentKey::new("top-up"),
            vec![Gate::AssetLockOutPoint(out_point())],
            fixtures::top_up_bytes(out_point(), recipient(), 42),
        );
        let stored_before = persister.committed(&wallet.wallet_id()).len();
        Self {
            wallet,
            persister,
            sdk,
            operation,
            stored_before,
        }
    }

    /// The same operation recorded longer ago than the wait for an outcome lasts, after a look that
    /// could not tell what became of it.
    fn past_the_wait(mut self) -> Self {
        let age = ATTRIBUTION_WINDOW.as_secs() + 1;
        self.operation = self.wallet.recorded_ago(self.record(), age);
        self.wallet.pass_the_recheck_gap(self.operation);
        self
    }

    /// Platform proves the lock in `state` at the block [`READ_AT`].
    async fn proving_lock(self, state: StoredAssetLockInfo) -> Self {
        let mut mock = self.sdk.clone();
        mock.mock()
            .expect_fetch(out_point(), Some(state))
            .await
            .unwrap()
            .set_response_height_of::<StoredAssetLockInfo>(READ_AT);
        self
    }

    /// Platform proves the balance after the top-up at the block `height`.
    async fn proving_balance(self, height: u64) -> Self {
        let mut mock = self.sdk.clone();
        mock.mock()
            .expect_fetch::<IdentityBalance, _>(recipient(), Some(BALANCE_AFTER))
            .await
            .unwrap()
            .set_response_height_of::<IdentityBalance>(height);
        self
    }

    fn record(&self) -> PendingOperation {
        self.wallet.stored_operation(self.operation)
    }

    async fn resolve_from(
        &self,
        source: &impl OutcomeSource,
        wait: Option<WaitProof<'_>>,
    ) -> Resolution {
        self.wallet
            .outbox()
            .resolve(source, &self.wallet, self.operation, wait)
            .await
            .unwrap()
    }

    /// Resolved with no block result of the top-up to be found.
    async fn resolve(&self) -> Resolution {
        self.resolve_from(&ScriptedReads::left_to_the_handler(), None)
            .await
    }

    async fn attribute(&self, evidence: Evidence<'_>) -> Attribution {
        let OperationKind::IdentityTopUpFromAssetLock(top_up) = self.record().kind else {
            panic!("{:?}", self.record().kind);
        };
        self.wallet
            .attribute_asset_lock_identity_top_up(&top_up, evidence)
            .await
    }

    async fn apply(&self, outcome: OperationState) -> Result<DurablyApplied, ApplyError> {
        let lifecycle = self.wallet.core().generation_payment_guard().await;
        self.wallet
            .apply_asset_lock_identity_top_up_outcome(&top_up(), &outcome, &lifecycle)
            .await
    }

    async fn lock_status(&self) -> AssetLockStatus {
        let info = self.wallet.core().read_info().await.unwrap();
        info.tracked_asset_locks[&out_point()].status.clone()
    }

    async fn forget_the_lock(&self) {
        let mut info = self.wallet.core().write_info().await.unwrap();
        info.tracked_asset_locks.clear();
    }

    async fn balance(&self) -> u64 {
        self.wallet.managed_balance(&recipient()).await
    }

    /// What was stored since the top-up was sent, in order: the status of the lock, or `None` for
    /// the identity.
    fn committed(&self) -> Vec<Option<AssetLockStatus>> {
        self.persister.committed(&self.wallet.wallet_id())[self.stored_before..]
            .iter()
            .filter(|changes| changes.identities.is_some() || changes.asset_locks.is_some())
            .map(|changes| {
                let locks = changes.asset_locks.as_ref();
                locks.map(|locks| locks.asset_locks[&out_point()].status.clone())
            })
            .collect()
    }
}

fn landed(height: u64, by: LandedBy) -> OperationState {
    OperationState::Landed { height, by }
}

fn unattributed(height: u64) -> OperationState {
    OperationState::Unattributed {
        consumed_by_height: height,
    }
}

const CANNOT_LAND: OperationState = OperationState::CannotLand {
    reason: CannotLandReason::EffectAbsent,
};

#[test]
fn should_store_a_top_up_as_its_lock_recipient_origin_and_first_look_under_tag_4() {
    let stored = |origin: u8, unused: u8| {
        let mut payload = vec![1];
        payload.extend([0x71; 32]);
        payload.extend(1u32.to_le_bytes());
        payload.extend([5; 32]);
        payload.extend([origin, unused]);
        payload
    };

    for (tag, origin) in [(0, OwnLock), (1, RecordedRecipient), (2, InvitationReclaim)] {
        for (flag, unused_before_send) in [(0, false), (1, true)] {
            let kind = OperationKind::IdentityTopUpFromAssetLock(AssetLockIdentityTopUp {
                origin,
                unused_before_send,
                ..top_up()
            });
            assert_eq!(kind.tag(), 4);
            assert_eq!(kind.payload(), stored(tag, flag));
            assert_eq!(kind.payload().len(), 71);
            assert_eq!(OperationKind::decode(4, &stored(tag, flag)), Some(kind));
        }
    }

    let another_version = [vec![2], stored(0, 1)[1..].to_vec()].concat();
    let cut = stored(0, 1)[..70].to_vec();
    let longer = [stored(0, 1), vec![0]].concat();
    for unreadable in [
        another_version,
        cut,
        longer,
        stored(3, 1),
        stored(0, 2),
        vec![],
    ] {
        assert_eq!(OperationKind::decode(4, &unreadable), None);
    }
}

#[test]
fn should_name_the_lock_of_every_operation_an_asset_lock_pays_for() {
    let registration = OperationKind::IdentityCreateFromAssetLock(AssetLockIdentityCreate {
        out_point: out_point(),
        identity_index: 0,
        origin: IdentityCreateOrigin::Registration,
        seed_verified: BTreeSet::new(),
    });
    let top_up = OperationKind::IdentityTopUpFromAssetLock(top_up());

    assert_eq!(registration.asset_lock_out_point(), Some(out_point()));
    assert_eq!(top_up.asset_lock_out_point(), Some(out_point()));
    assert_eq!(top_up.asset_lock_identity_create(), None);
}

#[tokio::test]
async fn should_show_a_host_the_identity_a_top_up_pays() {
    let sent = Sent::new(top_up()).await;
    let store = sent.wallet.outbox().store();
    let summaries = store.summaries(sent.wallet.wallet_id()).unwrap();

    let shown = PendingOperationInfo::of(&summaries[0], &ResumePolicy::DEFAULT);

    assert_eq!(
        shown.kind,
        PendingOperationKind::IdentityTopUpFromAssetLock {
            identity_id: recipient()
        }
    );
    assert_eq!(shown.kind.stored_tag(), 4);
}

/// Something else can have used a lock up unless the wallet knew it to be unused and holds its only
/// key.
#[tokio::test]
async fn should_take_a_used_lock_for_its_own_only_when_nothing_else_can_have_used_it() {
    let landed = Attribution::Landed { height: READ_AT };
    let used = Attribution::InputConsumed { by_height: READ_AT };
    for (origin, unused_before_send, expected) in [
        (OwnLock, true, landed),
        (OwnLock, false, used),
        (RecordedRecipient, true, landed),
        (RecordedRecipient, false, used),
        (InvitationReclaim, true, used),
        (InvitationReclaim, false, used),
    ] {
        let sent = Sent::new(AssetLockIdentityTopUp {
            origin,
            unused_before_send,
            ..top_up()
        })
        .await
        .proving_lock(StoredAssetLockInfo::FullyConsumed)
        .await;

        assert_eq!(
            sent.attribute(Evidence::NoGenericAnswer).await,
            expected,
            "{origin:?}, unused before: {unused_before_send}"
        );
    }
}

#[tokio::test]
async fn should_not_tell_from_a_lock_that_can_still_pay() {
    for state in [StoredAssetLockInfo::NotPresent, partly_used()] {
        let sent = Sent::new(top_up()).await.proving_lock(state).await;

        assert_eq!(
            sent.attribute(Evidence::NoGenericAnswer).await,
            Attribution::CannotTell {
                read_at_height: READ_AT
            }
        );
    }
}

/// A read that failed may answer next time, so it must not count as one that could not tell.
#[tokio::test]
async fn should_say_nothing_when_the_lock_could_not_be_read() {
    let sent = Sent::new(top_up()).await.proving_balance(READ_AT).await;

    assert_eq!(
        sent.attribute(Evidence::NoGenericAnswer).await,
        Attribution::Unknown
    );
}

#[tokio::test]
async fn should_not_tell_on_a_network_without_the_lock_read_once_a_proved_read_answers() {
    let sent = Sent::on(sdk_without_the_lock_read(), top_up()).await;
    assert_eq!(
        sent.attribute(Evidence::NoGenericAnswer).await,
        Attribution::Unknown
    );

    let sent = sent.proving_balance(READ_AT + 3).await;
    assert_eq!(
        sent.attribute(Evidence::NoGenericAnswer).await,
        Attribution::CannotTell {
            read_at_height: READ_AT + 3
        }
    );
}

/// The balance of an identity changes with every other transition too.
#[tokio::test]
async fn should_leave_a_proved_balance_and_gates_it_does_not_read_to_the_engine() {
    let sent = Sent::new(top_up()).await;
    let result = proved_balance();
    for evidence in [
        Evidence::WaitProof {
            result: &result,
            metadata: &ResponseMetadata::default(),
        },
        Evidence::GatesConsumed {
            consumed_by_height: READ_AT,
        },
    ] {
        assert_eq!(sent.attribute(evidence).await, Attribution::Unknown);
    }
}

/// What the result wait of a top-up proves.
fn proved_balance() -> StateTransitionProofResult {
    StateTransitionProofResult::VerifiedPartialIdentity(PartialIdentity {
        id: recipient(),
        loaded_public_keys: BTreeMap::new(),
        balance: Some(BALANCE_AFTER),
        revision: None,
        not_found_public_keys: BTreeSet::new(),
    })
}

/// A wait that proved the balance alone is settled by the block result, which the engine looks for,
/// and by the lock when no node has the block result.
#[tokio::test]
async fn should_settle_a_proved_balance_by_the_block_result_and_then_by_the_lock() {
    let in_block = ScriptedReads::in_block(0, READ_AT - 1);
    let no_block = ScriptedReads::left_to_the_handler();
    for (reads, outcome) in [
        (in_block, landed(READ_AT - 1, LandedBy::Hash)),
        (no_block, landed(READ_AT, LandedBy::Handler)),
    ] {
        let sent = Sent::new(top_up())
            .await
            .proving_lock(StoredAssetLockInfo::FullyConsumed)
            .await
            .proving_balance(READ_AT)
            .await;
        let result = proved_balance();
        let metadata = ResponseMetadata::default();
        let wait = WaitProof {
            result: &result,
            metadata: &metadata,
            receipt: None,
        };

        let resolution = sent.resolve_from(&reads, Some(wait)).await;

        assert_matches!(resolution, Resolution::Closed(state) if state == outcome);
        assert_eq!(sent.balance().await, BALANCE_AFTER);
        assert_eq!(sent.lock_status().await, AssetLockStatus::Consumed);
    }
}

#[tokio::test]
async fn should_store_the_balance_and_then_the_lock_as_used() {
    let sent = Sent::new(top_up())
        .await
        .proving_lock(StoredAssetLockInfo::FullyConsumed)
        .await
        .proving_balance(READ_AT)
        .await;

    let resolution = sent.resolve().await;

    assert_matches!(
        resolution,
        Resolution::Closed(state) if state == landed(READ_AT, LandedBy::Handler)
    );
    assert!(!sent.record().is_open());
    assert_eq!(sent.balance().await, BALANCE_AFTER);
    assert_eq!(sent.committed(), [None, Some(AssetLockStatus::Consumed)]);
}

/// A node behind the block that holds the top-up proves the balance from before it.
#[tokio::test]
async fn should_keep_the_record_open_and_the_lock_as_it_is_while_the_balance_is_an_older_one() {
    let sent = Sent::new(top_up())
        .await
        .proving_lock(StoredAssetLockInfo::FullyConsumed)
        .await
        .proving_balance(READ_AT - 1)
        .await;

    assert_matches!(
        sent.resolve().await,
        Resolution::NotApplied {
            error: ApplyError::Handler(_),
            ..
        }
    );

    assert!(sent.record().is_open());
    assert_eq!(sent.balance().await, BALANCE_BEFORE);
    assert_eq!(sent.lock_status().await, AssetLockStatus::ChainLocked);
    assert!(sent.committed().is_empty());
}

#[tokio::test]
async fn should_not_record_the_lock_as_used_before_the_balance_is_durable() {
    let sent = Sent::new(top_up())
        .await
        .proving_lock(StoredAssetLockInfo::FullyConsumed)
        .await
        .proving_balance(READ_AT)
        .await;
    sent.persister
        .refuse_stores(Some(PersistenceErrorKind::Fatal));

    assert_matches!(
        sent.resolve().await,
        Resolution::NotApplied {
            error: ApplyError::NotStored,
            ..
        }
    );
    assert!(sent.record().is_open());
    assert_eq!(sent.lock_status().await, AssetLockStatus::ChainLocked);

    sent.persister.refuse_stores(None);
    assert_matches!(sent.resolve().await, Resolution::Closed(_));
    assert_eq!(
        sent.committed().last(),
        Some(&Some(AssetLockStatus::Consumed))
    );
}

/// A proved read of the lock marks its row used whoever makes it, and a sweep removes the row.
/// Neither may keep the balance from being written.
#[tokio::test]
async fn should_close_when_the_row_of_the_lock_is_used_already_or_gone() {
    for is_gone in [false, true] {
        let sent = Sent::new(top_up())
            .await
            .proving_lock(StoredAssetLockInfo::FullyConsumed)
            .await
            .proving_balance(READ_AT)
            .await;
        if is_gone {
            sent.forget_the_lock().await;
        } else {
            sent.wallet
                .asset_locks()
                .consume_asset_lock(&out_point())
                .await
                .unwrap();
        }

        assert_matches!(sent.resolve().await, Resolution::Closed(_));

        assert!(!sent.record().is_open());
        assert_eq!(sent.balance().await, BALANCE_AFTER);
    }
}

#[tokio::test]
async fn should_record_the_lock_as_used_for_an_identity_the_wallet_does_not_hold() {
    let sent = Sent::to_someone_else(AssetLockIdentityTopUp {
        origin: RecordedRecipient,
        ..top_up()
    })
    .await
    .proving_lock(StoredAssetLockInfo::FullyConsumed)
    .await
    .proving_balance(READ_AT)
    .await;

    assert_matches!(sent.resolve().await, Resolution::Closed(_));

    assert_eq!(sent.committed(), [Some(AssetLockStatus::Consumed)]);
}

/// A lock that is not proved used may still hold the value of a top-up that never executed.
#[tokio::test]
async fn should_end_a_top_up_nothing_can_prove_and_leave_its_lock_to_be_resumed() {
    let proved = |state| async {
        let sent = Sent::new(top_up()).await.proving_lock(state).await;
        (sent, READ_AT)
    };
    let not_served = async {
        let sent = Sent::on(sdk_without_the_lock_read(), top_up()).await;
        (sent, READ_AT + 3)
    };
    for (sent, height) in [
        proved(StoredAssetLockInfo::NotPresent).await,
        proved(partly_used()).await,
        not_served.await,
    ] {
        let sent = sent.proving_balance(READ_AT + 3).await;
        assert_matches!(sent.resolve().await, Resolution::StillPossible);
        assert!(sent.record().is_open());

        let sent = sent.past_the_wait();
        let resolution = sent.resolve().await;

        assert_matches!(resolution, Resolution::Closed(state) if state == unattributed(height));
        assert!(!sent.record().is_open());
        assert_eq!(sent.balance().await, BALANCE_AFTER);
        assert_eq!(sent.lock_status().await, AssetLockStatus::ChainLocked);
        assert_eq!(sent.committed(), [None]);
    }
}

#[tokio::test]
async fn should_record_the_lock_as_used_when_something_else_may_have_used_it() {
    let sent = Sent::new(top_up_from_a_used_lock())
        .await
        .proving_lock(StoredAssetLockInfo::FullyConsumed)
        .await
        .proving_balance(READ_AT)
        .await;
    assert_matches!(
        sent.resolve().await,
        Resolution::NotYetAttributed {
            consumed_by_height: READ_AT
        }
    );
    assert_eq!(sent.lock_status().await, AssetLockStatus::ChainLocked);

    let sent = sent.past_the_wait();
    let resolution = sent.resolve().await;

    assert_matches!(resolution, Resolution::Closed(state) if state == unattributed(READ_AT));
    assert_eq!(sent.balance().await, BALANCE_AFTER);
    assert_eq!(sent.lock_status().await, AssetLockStatus::Consumed);
}

/// Closing on a read that failed would leave a used lock listed as one to resume, or a lock with
/// value recorded as used.
#[tokio::test]
async fn should_not_close_an_unproved_top_up_while_its_lock_cannot_be_read() {
    let sent = Sent::new(top_up()).await.proving_balance(READ_AT).await;

    assert_matches!(
        sent.apply(unattributed(READ_AT)).await,
        Err(ApplyError::Handler(_))
    );

    assert_eq!(sent.lock_status().await, AssetLockStatus::ChainLocked);
    assert!(sent.committed().is_empty());
}

/// The lock was proved used when the outcome was found, and the node asked when it is stored is a
/// block behind: it does not know that yet.
#[tokio::test]
async fn should_not_take_the_word_of_a_node_behind_the_outcome_that_the_lock_is_not_used() {
    for state in [StoredAssetLockInfo::NotPresent, partly_used()] {
        let sent = Sent::new(top_up())
            .await
            .proving_lock(state)
            .await
            .proving_balance(READ_AT + 1)
            .await;

        assert_matches!(
            sent.apply(unattributed(READ_AT + 1)).await,
            Err(ApplyError::Handler(_))
        );

        assert!(sent.committed().is_empty());
        sent.apply(unattributed(READ_AT)).await.unwrap();
        assert_eq!(sent.lock_status().await, AssetLockStatus::ChainLocked);
    }
}

/// The top-up can execute between the look that could not tell and the write of what it found.
#[tokio::test]
async fn should_store_a_balance_no_older_than_the_proof_that_the_lock_is_used() {
    for (balance_at, is_stored) in [(READ_AT - 1, false), (READ_AT, true)] {
        let sent = Sent::new(top_up())
            .await
            .proving_lock(StoredAssetLockInfo::FullyConsumed)
            .await
            .proving_balance(balance_at)
            .await;

        let applied = sent.apply(unattributed(READ_AT - 1)).await;

        if is_stored {
            applied.unwrap();
            assert_eq!(sent.committed(), [None, Some(AssetLockStatus::Consumed)]);
        } else {
            assert_matches!(applied, Err(ApplyError::Handler(_)));
            assert!(sent.committed().is_empty());
        }
    }
}

#[tokio::test]
async fn should_write_the_lock_alone_or_nothing_for_an_outcome_that_changed_no_balance() {
    let sent = Sent::new(top_up()).await;
    let failed = OperationState::FailedPaid {
        height: READ_AT,
        code: PAID_FAILURE_CODE_NOT_KNOWN,
    };
    for nothing_to_write in [failed, OperationState::Abandoned] {
        sent.apply(nothing_to_write).await.unwrap();
        assert!(sent.committed().is_empty());
    }
    for not_an_outcome in [OperationState::Recorded, OperationState::Dispatched] {
        assert_matches!(sent.apply(not_an_outcome).await, Err(ApplyError::NotStored));
        assert!(sent.committed().is_empty());
    }

    sent.apply(CANNOT_LAND).await.unwrap();

    assert_eq!(sent.committed(), [Some(AssetLockStatus::Consumed)]);
    assert_eq!(sent.balance().await, BALANCE_BEFORE);
}
