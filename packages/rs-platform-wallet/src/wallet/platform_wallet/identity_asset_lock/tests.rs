//! The registration of an identity paid by an asset lock, recorded as a pending operation and
//! resolved against a mock SDK.

use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dpp::asset_lock::reduced_asset_lock_value::AssetLockValue;
use dpp::identity::accessors::IdentitySettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::identity::PartialIdentity;
use dpp::prelude::AssetLockProof;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
use dpp::util::hash::hash_single;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use super::*;
use crate::outbox::kind::{IdentityCreateOrigin, OperationKind};
use crate::outbox::now;
use crate::outbox::policy::{ResumePolicy, ResumeSchedule};
use crate::outbox::record::{
    CannotLandReason, DispatchState, IntentKey, LandedBy, NewOperation, OperationId,
    PAID_FAILURE_CODE_NOT_KNOWN,
};
use crate::outbox::resolve::{OutcomeSource, Resolution};
use crate::outbox::store::{InMemoryOutboxStore, InsertOutcome, OutboxStore};
use crate::outbox::view::{PendingOperationInfo, PendingOperationKind};
use crate::test_support::outbox::ScriptedReads;
use crate::test_support::persisters::RecordingPersister;
use crate::test_support::prelude::*;
use crate::test_support::scenario::WalletScenario;
use crate::wallet::asset_lock::tracked::AssetLockStatus;
use IdentityCreateOrigin::{InvitationClaim, InvitationReclaim, Registration};

const SLOT: u32 = 3;
/// A post-quantum key that was checked against the seed when the registration was signed.
const SEED_VERIFIED_KEY: KeyID = 2;
/// The height of the block that used the lock up.
const USED_AT: u64 = 100;

/// The identity slot in the stored breadcrumb of each key, `None` for a key stored without one.
type KeySlots = BTreeMap<KeyID, Option<u32>>;

fn out_point(vout: u32) -> OutPoint {
    OutPoint::new(Txid::from([0x71; 32]), vout)
}

fn create(origin: IdentityCreateOrigin) -> AssetLockIdentityCreate {
    AssetLockIdentityCreate {
        out_point: out_point(1),
        identity_index: SLOT,
        origin,
        seed_verified: BTreeSet::from([SEED_VERIFIED_KEY]),
    }
}

fn key(id: KeyID, key_type: KeyType, byte: u8) -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id,
        key_type,
        data: vec![byte; key_type.default_size()].into(),
        ..Default::default()
    }
    .into()
}

fn identity_with(keys: impl IntoIterator<Item = IdentityPublicKey>) -> Identity {
    let keys = keys.into_iter().map(|key| (key.id(), key)).collect();
    fixtures::identity(create(Registration).identity_id(), keys)
}

/// The identity the recorded registration creates: two classical keys, and two post-quantum ones,
/// of which the seed was seen to derive one.
fn signed_identity() -> Identity {
    identity_with([
        key(0, KeyType::ECDSA_SECP256K1, 1),
        key(1, KeyType::ECDSA_SECP256K1, 2),
        key(SEED_VERIFIED_KEY, KeyType::ML_DSA_65, 3),
        key(3, KeyType::ML_DSA_65, 4),
    ])
}

/// The identity another transition paid by the same lock creates.
fn identity_of_another_signer() -> Identity {
    identity_with([
        key(0, KeyType::ECDSA_SECP256K1, 11),
        key(1, KeyType::ECDSA_SECP256K1, 12),
    ])
}

/// [`signed_identity`] after updates that disabled a key and added another.
fn updated_identity() -> Identity {
    let mut identity = signed_identity();
    let mut keys = identity.public_keys().clone();
    keys.get_mut(&1).unwrap().set_disabled_at(5);
    keys.insert(9, key(9, KeyType::ECDSA_SECP256K1, 9));
    identity.set_public_keys(keys);
    identity
}

/// The registration paid by the lock at `out_point`, signed with its ChainLock proof at
/// `core_height`.
fn signed(out_point: OutPoint, core_height: u32) -> StateTransition {
    let signed = IdentityCreateTransitionV0::try_from_identity_v0(
        &signed_identity(),
        AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: core_height,
            out_point,
        }),
    )
    .unwrap();
    IdentityCreateTransition::V0(signed).into()
}

/// The signed registration, paid by the lock at `out_point`, as the engine records it.
fn attempt(out_point: OutPoint) -> Attempt {
    let bytes = signed(out_point, 42).serialize_to_bytes().unwrap();
    Attempt {
        hash: hash_single(&bytes),
        witness: None,
        bytes,
        protocol_version: PlatformVersion::latest().protocol_version,
        dispatch: DispatchState::NotYet,
    }
}

/// The lock with a rest, after it was charged for the failures of `failed`.
fn charged_for<'a>(failed: impl IntoIterator<Item = &'a Attempt>) -> StoredAssetLockInfo {
    let version = PlatformVersion::latest();
    let tags = failed
        .into_iter()
        .map(|attempt| attempt.raw().asset_lock_usage_tag(version))
        .map(|tag| tag.unwrap().unwrap())
        .collect();
    StoredAssetLockInfo::PartiallyConsumed(
        AssetLockValue::new(100, Vec::new(), 40, tags, version).unwrap(),
    )
}

fn atomic() -> RecordingPersister {
    RecordingPersister::new().attesting(PersistenceCapabilities::ATOMIC_CHANGESETS)
}

/// A wallet that tracks the lock of a registration it sent, whose outcome it does not know.
struct Sent {
    wallet: Arc<PlatformWallet>,
    persister: Arc<RecordingPersister>,
    sdk: dash_sdk::Sdk,
    operations: Arc<InMemoryOutboxStore>,
    operation: OperationId,
}

impl Sent {
    async fn registration() -> Self {
        Self::from(Registration).await
    }

    async fn from(origin: IdentityCreateOrigin) -> Self {
        Self::stored_in(origin, RecordingPersister::new()).await
    }

    /// A registration whose record now holds `stored` as the bytes it sent.
    async fn holding(stored: Attempt) -> Self {
        let sent = Self::registration().await;
        sent.operations.replace_sent_attempt(sent.operation, stored);
        sent
    }

    async fn stored_in(origin: IdentityCreateOrigin, persister: RecordingPersister) -> Self {
        let persister = Arc::new(persister);
        let operations = Arc::new(InMemoryOutboxStore::new());
        let sdk = fixtures::latest_sdk();
        let wallet = wallet(&sdk, &persister, &operations).await;
        let inserted = operations
            .insert(NewOperation {
                wallet_id: wallet.wallet_id(),
                kind: OperationKind::IdentityCreateFromAssetLock(create(origin)),
                intent_key: IntentKey::new("identity-create"),
                gates: vec![Gate::AssetLockOutPoint(out_point(1))],
                created_at: now(),
            })
            .unwrap();
        let InsertOutcome::Inserted(operation) = inserted else {
            panic!("{inserted:?}");
        };
        operations
            .record_attempt(operation, attempt(out_point(1)))
            .unwrap();
        operations.claim_dispatch(operation, now()).unwrap();
        persister.clear_stored();
        Self {
            wallet,
            persister,
            sdk,
            operations,
            operation,
        }
    }

    /// Platform proves the lock in `state` at the block [`USED_AT`].
    async fn proving_lock(self, state: StoredAssetLockInfo) -> Self {
        let mut mock = self.sdk.clone();
        mock.mock()
            .expect_fetch(out_point(1), Some(state))
            .await
            .unwrap()
            .set_response_height_of::<StoredAssetLockInfo>(USED_AT);
        self
    }

    async fn proving_lock_used(self) -> Self {
        self.proving_lock(StoredAssetLockInfo::FullyConsumed).await
    }

    /// Platform proves `identity` under the id the registration creates, at the block `height`.
    async fn proving_identity(self, identity: Option<Identity>, height: u64) -> Self {
        let mut mock = self.sdk.clone();
        mock.mock()
            .expect_fetch(create(Registration).identity_id(), identity)
            .await
            .unwrap()
            .set_response_height_of::<Identity>(height);
        self
    }

    async fn resolve_from(&self, source: &impl OutcomeSource) -> Resolution {
        self.wallet
            .outbox()
            .resolve(source, &self.wallet, self.operation, None)
            .await
            .unwrap()
    }

    /// Resolved from the SDK, which gives no generic answer for an asset lock.
    async fn resolve(&self) -> Resolution {
        self.resolve_from(&self.sdk).await
    }

    fn record(&self) -> PendingOperation {
        self.wallet.stored_operation(self.operation)
    }

    async fn attribute(&self, evidence: Evidence<'_>) -> Attribution {
        let record = self.record();
        let OperationKind::IdentityCreateFromAssetLock(create) = &record.kind else {
            panic!("{:?}", record.kind);
        };
        self.wallet
            .attribute_asset_lock_identity_create(create, &record, evidence)
            .await
    }

    async fn change_row(&self, change: impl FnOnce(&mut TrackedAssetLock)) {
        let mut info = self.wallet.core().write_info().await.unwrap();
        change(info.tracked_asset_locks.get_mut(&out_point(1)).unwrap());
    }

    async fn lock_status(&self) -> AssetLockStatus {
        let info = self.wallet.core().read_info().await.unwrap();
        info.tracked_asset_locks[&out_point(1)].status.clone()
    }

    async fn identity_at_the_slot(&self) -> Option<Identifier> {
        let info = self.wallet.core().read_info().await.unwrap();
        info.identity_manager
            .identity_id_at_index(&self.wallet.wallet_id(), SLOT)
    }

    /// The keys and the lock's status in each committed changeset that has either.
    fn committed(&self) -> Vec<(KeySlots, Option<AssetLockStatus>)> {
        self.persister
            .committed(&self.wallet.wallet_id())
            .iter()
            .map(|changes| {
                let keys = changes.identity_keys.iter().flat_map(|keys| &keys.upserts);
                let slots: KeySlots = keys
                    .map(|((_, id), key)| {
                        let indices = key.derivation_indices.as_ref();
                        (*id, indices.map(|indices| indices.identity_index))
                    })
                    .collect();
                let locks = changes.asset_locks.as_ref();
                let lock = locks.and_then(|locks| locks.asset_locks.get(&out_point(1)));
                (slots, lock.map(|lock| lock.status.clone()))
            })
            .filter(|(keys, lock)| !keys.is_empty() || lock.is_some())
            .collect()
    }
}

/// The wallet of every test, tracking the lock at `out_point(1)`.
async fn wallet(
    sdk: &dash_sdk::Sdk,
    persister: &Arc<RecordingPersister>,
    operations: &Arc<InMemoryOutboxStore>,
) -> Arc<PlatformWallet> {
    let wallet = WalletScenario::on(sdk.clone())
        .persisting_to(Arc::clone(persister))
        .pending_operations(Arc::clone(operations) as Arc<dyn OutboxStore>)
        .wallet()
        .await;
    let row = TrackedAssetLock {
        platform_address_recipients: None,
        operation_id: None,
        out_point: out_point(1),
        transaction: fixtures::transaction(3, vec![], vec![]),
        account_index: 0,
        funding_type: AssetLockFundingType::IdentityRegistration,
        identity_index: SLOT,
        amount: 1_000_000,
        status: AssetLockStatus::ChainLocked,
        proof: None,
        shielded_recipient: None,
        identity_recipient: None,
        minimum_recipient_credits: None,
    };
    let mut info = wallet.core().write_info().await.unwrap();
    info.tracked_asset_locks.insert(row.out_point, row);
    drop(info);
    wallet
}

/// The slot each signed key is stored with: the classical ones by their type, a post-quantum one
/// only when it was checked against the seed.
fn signed_key_slots() -> KeySlots {
    BTreeMap::from([
        (0, Some(SLOT)),
        (1, Some(SLOT)),
        (SEED_VERIFIED_KEY, Some(SLOT)),
        (3, None),
    ])
}

fn landed(height: u64) -> OperationState {
    OperationState::Landed {
        height,
        by: LandedBy::Handler,
    }
}

const CANNOT_LAND: OperationState = OperationState::CannotLand {
    reason: CannotLandReason::EffectAbsent,
};

#[test]
fn should_store_a_registration_as_its_lock_slot_origin_and_checked_keys_under_tag_3() {
    let kind = |origin| {
        OperationKind::IdentityCreateFromAssetLock(AssetLockIdentityCreate {
            seed_verified: BTreeSet::from([2, 256]),
            ..create(origin)
        })
    };
    let stored = |origin: u8, key_ids: &[u32]| {
        let mut payload = vec![1];
        payload.extend([0x71; 32]);
        payload.extend(1u32.to_le_bytes());
        payload.extend(SLOT.to_le_bytes());
        payload.push(origin);
        payload.extend(key_ids.iter().flat_map(|id| id.to_le_bytes()));
        payload
    };

    for (tag, origin) in [
        (0, Registration),
        (1, InvitationReclaim),
        (2, InvitationClaim),
    ] {
        assert_eq!(kind(origin).tag(), 3);
        assert_eq!(kind(origin).payload(), stored(tag, &[2, 256]));
        assert_eq!(
            OperationKind::decode(3, &stored(tag, &[2, 256])),
            Some(kind(origin))
        );
    }

    let another_version = [vec![2], stored(0, &[])[1..].to_vec()].concat();
    let cut = stored(0, &[2])[..44].to_vec();
    for unreadable in [
        another_version,
        cut,
        stored(3, &[]),
        stored(0, &[2, 2]),
        stored(0, &[256, 2]),
        vec![],
    ] {
        assert_eq!(OperationKind::decode(3, &unreadable), None);
    }
}

#[tokio::test]
async fn should_show_a_host_the_identity_a_registration_creates() {
    let sent = Sent::registration().await;
    let summaries = sent.operations.summaries(sent.wallet.wallet_id()).unwrap();

    let shown = PendingOperationInfo::of(&summaries[0], &ResumePolicy::DEFAULT);

    assert_eq!(
        shown.kind,
        PendingOperationKind::IdentityCreateFromAssetLock {
            identity_id: signed_identity().id()
        }
    );
    assert_eq!(shown.kind.stored_tag(), 3);
}

#[tokio::test]
async fn should_recognise_its_identity_in_the_proof_of_the_result_wait() {
    let whole = StateTransitionProofResult::VerifiedIdentity;
    let created = |identity: Identity| {
        StateTransitionProofResult::VerifiedCreatedIdentity(PartialIdentity {
            id: identity.id(),
            loaded_public_keys: identity.public_keys().clone(),
            balance: Some(1),
            revision: Some(0),
            not_found_public_keys: BTreeSet::new(),
        })
    };
    let mut elsewhere = signed_identity();
    elsewhere.set_id(identifier(8));
    let landed = Attribution::Landed { height: 70 };

    for (origin, identity, expected) in [
        (Registration, signed_identity(), landed),
        (Registration, identity_of_another_signer(), landed),
        (Registration, elsewhere, Attribution::Unknown),
        (InvitationClaim, signed_identity(), landed),
        (
            InvitationClaim,
            identity_of_another_signer(),
            Attribution::NotLanded,
        ),
    ] {
        let sent = Sent::from(origin).await;
        for result in [whole(identity.clone()), created(identity)] {
            let evidence = Evidence::WaitProof {
                result: &result,
                metadata: &ResponseMetadata {
                    height: 70,
                    ..Default::default()
                },
            };
            assert_eq!(sent.attribute(evidence).await, expected, "{origin:?}");
        }
    }
}

#[tokio::test]
async fn should_adopt_the_identity_and_consume_its_lock_after_a_restart_with_no_user_action() {
    let before = Sent::registration()
        .await
        .proving_lock_used()
        .await
        .proving_identity(Some(signed_identity()), USED_AT)
        .await;
    let restarted = Sent {
        wallet: wallet(&before.sdk, &before.persister, &before.operations).await,
        ..before
    };

    let still_open = restarted
        .wallet
        .settle_due_operations(
            &ResumePolicy::DEFAULT,
            &ResumeSchedule::looking_at_once(),
            now(),
        )
        .await;

    assert_eq!(still_open, Some(vec![]));
    assert_eq!(restarted.record().state, landed(USED_AT));
    assert!(!restarted.record().is_open());
    assert_eq!(
        restarted.identity_at_the_slot().await,
        Some(signed_identity().id())
    );
    assert_eq!(restarted.lock_status().await, AssetLockStatus::Consumed);
}

#[tokio::test]
async fn should_store_the_identity_and_the_consumed_lock_as_one_changeset_when_the_store_is_atomic()
{
    let consumed = Some(AssetLockStatus::Consumed);
    for (persister, expected) in [
        (atomic(), vec![(signed_key_slots(), consumed.clone())]),
        (
            RecordingPersister::new(),
            vec![(signed_key_slots(), None), (BTreeMap::new(), consumed)],
        ),
    ] {
        let sent = Sent::stored_in(Registration, persister)
            .await
            .proving_lock_used()
            .await
            .proving_identity(Some(signed_identity()), USED_AT)
            .await;

        assert_matches!(sent.resolve().await, Resolution::Closed(state) if state == landed(USED_AT));

        assert_eq!(sent.committed(), expected);
    }
}

#[tokio::test]
async fn should_keep_the_record_open_until_the_outcome_is_durable() {
    for persister in [atomic(), RecordingPersister::new()] {
        let sent = Sent::stored_in(Registration, persister)
            .await
            .proving_lock_used()
            .await
            .proving_identity(Some(signed_identity()), USED_AT)
            .await;
        sent.persister
            .refuse_stores(Some(PersistenceErrorKind::Fatal));

        assert_matches!(
            sent.resolve().await,
            Resolution::NotApplied {
                error: ApplyError::NotDurable(_),
                ..
            }
        );
        assert!(sent.record().is_open());
        assert!(sent.committed().is_empty());

        // The wallet holds both in memory by now, and still stores both.
        sent.persister.refuse_stores(None);
        assert_matches!(sent.resolve().await, Resolution::Closed(_));
        let committed = sent.committed();
        assert!(committed
            .iter()
            .any(|(keys, _)| *keys == signed_key_slots()));
        assert!(committed
            .iter()
            .any(|(_, lock)| *lock == Some(AssetLockStatus::Consumed)));
    }
}

#[tokio::test]
async fn should_store_an_outcome_refused_for_now_before_anything_later_of_the_wallet() {
    let sent = Sent::stored_in(Registration, atomic())
        .await
        .proving_lock_used()
        .await
        .proving_identity(Some(signed_identity()), USED_AT)
        .await;
    sent.persister
        .refuse_stores(Some(PersistenceErrorKind::Transient));
    assert_matches!(sent.resolve().await, Resolution::NotApplied { .. });
    assert!(sent.committed().is_empty());
    sent.persister.refuse_stores(None);

    sent.wallet.persister().settle().unwrap();

    assert_eq!(
        sent.committed(),
        [(signed_key_slots(), Some(AssetLockStatus::Consumed))]
    );
    assert!(sent.record().is_open());
}

#[tokio::test]
async fn should_store_every_key_it_holds_when_a_retry_reads_an_older_identity() {
    let mut updated = updated_identity();
    updated.set_revision(signed_identity().revision() + 1);
    let sent = Sent::registration()
        .await
        .proving_lock_used()
        .await
        .proving_identity(Some(updated), USED_AT)
        .await;
    sent.persister
        .refuse_stores(Some(PersistenceErrorKind::Fatal));
    assert_matches!(sent.resolve().await, Resolution::NotApplied { .. });
    sent.persister.refuse_stores(None);
    let mut mock = sent.sdk.clone();
    mock.mock()
        .remove_fetch_expectation::<Identity, _>(signed_identity().id())
        .await;
    let sent = sent
        .proving_identity(Some(signed_identity()), USED_AT)
        .await;

    assert_matches!(sent.resolve().await, Resolution::Closed(_));

    let mut expected = signed_key_slots();
    expected.insert(9, None);
    assert_eq!(sent.committed()[0].0, expected);
}

#[tokio::test]
async fn should_store_a_slot_only_with_the_keys_it_signed() {
    let sent = Sent::registration()
        .await
        .proving_lock_used()
        .await
        .proving_identity(Some(updated_identity()), USED_AT)
        .await;

    sent.resolve().await;

    let mut expected = signed_key_slots();
    expected.insert(9, None);
    assert_eq!(sent.committed()[0].0, expected);
}

#[tokio::test]
async fn should_consume_the_lock_and_close_when_the_identity_cannot_be_held_at_the_slot() {
    let holder = identifier(9);
    for (created, held) in [
        (signed_identity(), Some(holder)),
        // Another installation with the same seed created it, at a slot nothing here shows.
        (identity_of_another_signer(), None),
    ] {
        let sent = Sent::registration()
            .await
            .proving_lock_used()
            .await
            .proving_identity(Some(created), USED_AT)
            .await;
        if let Some(holder) = held {
            let mut info = sent.wallet.core().write_info().await.unwrap();
            info.identity_manager
                .add_identity_unstored(
                    fixtures::identity(holder, BTreeMap::new()),
                    SLOT,
                    sent.wallet.wallet_id(),
                )
                .unwrap();
        }

        assert_matches!(sent.resolve().await, Resolution::Closed(state) if state == landed(USED_AT));

        assert_eq!(sent.identity_at_the_slot().await, held);
        assert_eq!(
            sent.committed(),
            [(BTreeMap::new(), Some(AssetLockStatus::Consumed))]
        );
    }
}

#[tokio::test]
async fn should_tell_by_the_keys_who_used_an_invitations_lock() {
    for origin in [InvitationReclaim, InvitationClaim] {
        for (created, expected) in [
            (updated_identity(), landed(USED_AT)),
            (identity_of_another_signer(), CANNOT_LAND),
        ] {
            let sent = Sent::from(origin)
                .await
                .proving_lock_used()
                .await
                .proving_identity(Some(created), USED_AT)
                .await;

            assert_matches!(sent.resolve().await, Resolution::Closed(state) if state == expected);

            let is_held = sent.identity_at_the_slot().await.is_some();
            assert_eq!(is_held, expected == landed(USED_AT));
            assert_eq!(sent.lock_status().await, AssetLockStatus::Consumed);
        }
    }
}

#[tokio::test]
async fn should_close_as_not_executed_only_when_the_identity_is_absent_once_the_lock_is_used() {
    let sent = Sent::registration()
        .await
        .proving_lock_used()
        .await
        .proving_identity(None, USED_AT - 1)
        .await;
    assert_matches!(sent.resolve().await, Resolution::StillPossible);
    assert_eq!(sent.lock_status().await, AssetLockStatus::ChainLocked);

    let sent = Sent::registration()
        .await
        .proving_lock_used()
        .await
        .proving_identity(None, USED_AT)
        .await;
    assert_matches!(sent.resolve().await, Resolution::Closed(state) if state == CANNOT_LAND);
    assert_eq!(
        sent.committed(),
        [(BTreeMap::new(), Some(AssetLockStatus::Consumed))]
    );
}

#[tokio::test]
async fn should_stay_dispatched_while_the_lock_can_still_pay_or_cannot_be_read() {
    for state in [
        Some(StoredAssetLockInfo::NotPresent),
        Some(charged_for(&[])),
        // By another registration: one signed over another lock is one.
        Some(charged_for(&[attempt(out_point(2))])),
        None,
    ] {
        let mut sent = Sent::registration()
            .await
            .proving_identity(None, USED_AT)
            .await;
        if let Some(state) = state {
            sent = sent.proving_lock(state).await;
        }

        assert_matches!(sent.resolve().await, Resolution::StillPossible);

        assert_eq!(sent.record().state, OperationState::Dispatched);
        assert_eq!(sent.lock_status().await, AssetLockStatus::ChainLocked);
        assert!(sent.committed().is_empty());
    }
}

#[tokio::test]
async fn should_go_by_the_identity_alone_when_the_network_does_not_serve_the_state_of_a_lock() {
    for (identity, expected) in [
        (Some(signed_identity()), Attribution::Landed { height: 7 }),
        (None, Attribution::Unknown),
    ] {
        let sent = Sent::registration()
            .await
            .proving_identity(identity, 7)
            .await;
        let signed = signed_keys(&create(Registration), &sent.record()).unwrap();

        let attribution = sent
            .wallet
            .attribute_from_lock(
                &create(Registration),
                &sent.record(),
                &signed,
                OutpointRead::NotServed,
            )
            .await;

        assert_eq!(attribution, expected);
    }
}

#[tokio::test]
async fn should_apply_a_proved_block_result_only_once_the_identity_is_read() {
    let sent = Sent::registration().await;
    let executed = ScriptedReads::in_block(0, USED_AT);

    assert_matches!(
        sent.resolve_from(&executed).await,
        Resolution::NotApplied {
            error: ApplyError::Handler(_),
            ..
        }
    );
    assert!(sent.record().is_open());
    assert_eq!(sent.lock_status().await, AssetLockStatus::ChainLocked);

    let sent = sent
        .proving_identity(Some(signed_identity()), USED_AT)
        .await;
    assert_matches!(sent.resolve_from(&executed).await, Resolution::Closed(_));
    assert_eq!(
        sent.identity_at_the_slot().await,
        Some(signed_identity().id())
    );
}

#[tokio::test]
async fn should_keep_the_record_open_when_it_cannot_read_which_keys_were_signed() {
    let of_a_later_protocol = Attempt {
        protocol_version: u32::MAX,
        ..attempt(out_point(1))
    };
    for unreadable in [of_a_later_protocol, attempt(out_point(2))] {
        let sent = Sent::holding(unreadable)
            .await
            .proving_identity(Some(signed_identity()), USED_AT)
            .await;

        assert_matches!(
            sent.resolve_from(&ScriptedReads::in_block(0, USED_AT))
                .await,
            Resolution::NotApplied {
                error: ApplyError::Handler(_),
                ..
            }
        );

        assert!(sent.record().is_open());
        assert_eq!(sent.identity_at_the_slot().await, None);
        assert_eq!(sent.lock_status().await, AssetLockStatus::ChainLocked);
        assert!(sent.committed().is_empty());
    }
}

/// A resume signs the registration again while the user stops its retries. Giving up closes the
/// record with both attempts in it, and frees the lock.
#[tokio::test]
async fn should_give_up_on_a_registration_that_is_signed_again_meanwhile() {
    let sent = Sent::registration().await;
    let outbox = sent.wallet.outbox();
    let signed_again = signed(out_point(1), 43);
    let is_told = AtomicBool::new(false);
    // Giving up has read the record with one attempt once both wait for the wallet.
    let busy = sent.wallet.core().generation().teardown_guard().await;
    let mut sending = pin!(outbox.send_further_attempt(
        &sent.sdk,
        &sent.wallet,
        sent.operation,
        &signed_again,
        None,
        || is_told.store(true, Ordering::SeqCst),
        sent.sdk.version(),
    ));
    assert!(futures::poll!(sending.as_mut()).is_pending());
    let mut giving_up = pin!(outbox.give_up(&sent.wallet, sent.operation));
    assert!(futures::poll!(giving_up.as_mut()).is_pending());
    drop(busy);

    sending.await.unwrap();
    giving_up.await.unwrap();

    assert!(is_told.load(Ordering::SeqCst));
    let record = sent.record();
    assert_eq!(record.state, OperationState::Abandoned);
    assert_eq!(record.attempts.len(), 2);
    outbox
        .ensure_gates_free(
            sent.wallet.wallet_id(),
            &[Gate::AssetLockOutPoint(out_point(1))],
        )
        .unwrap();
    assert_eq!(sent.lock_status().await, AssetLockStatus::ChainLocked);
}

#[tokio::test]
async fn should_leave_the_lock_resumable_after_a_proved_paid_failure() {
    let sent = Sent::registration().await;

    let resolution = sent
        .resolve_from(&ScriptedReads::in_block(40_207, USED_AT))
        .await;

    assert_matches!(
        resolution,
        Resolution::Closed(OperationState::FailedPaid { code: 40_207, .. })
    );
    assert_eq!(sent.lock_status().await, AssetLockStatus::ChainLocked);
    assert!(sent.committed().is_empty());
}

/// Platform burns the rest of a lock with the last charge it takes. A row left as it is would offer
/// a resume that can never go through.
#[tokio::test]
async fn should_record_a_lock_as_used_when_the_charge_of_a_paid_failure_used_it_up() {
    let sent = Sent::registration().await.proving_lock_used().await;

    let resolution = sent
        .resolve_from(&ScriptedReads::in_block(40_207, USED_AT))
        .await;

    assert_matches!(
        resolution,
        Resolution::Closed(OperationState::FailedPaid { code: 40_207, .. })
    );
    assert_eq!(sent.lock_status().await, AssetLockStatus::Consumed);
    assert_eq!(sent.identity_at_the_slot().await, None);
    assert_eq!(sent.committed().len(), 1);
}

/// Platform keeps the tag of a registration it charged a lock for, so the failure shows long after
/// no block with it can be found.
#[tokio::test]
async fn should_close_as_failed_paid_and_leave_the_lock_resumable_when_the_lock_records_it() {
    for origin in [Registration, InvitationReclaim, InvitationClaim] {
        let sent = Sent::from(origin)
            .await
            .proving_lock(charged_for(&[attempt(out_point(2)), attempt(out_point(1))]))
            .await;
        let failed = OperationState::FailedPaid {
            height: USED_AT,
            code: PAID_FAILURE_CODE_NOT_KNOWN,
        };

        assert_matches!(sent.resolve().await, Resolution::Closed(state) if state == failed);

        assert!(!sent.record().is_open());
        assert_eq!(sent.lock_status().await, AssetLockStatus::ChainLocked);
        assert!(sent.committed().is_empty());
        // The same registration can be sent again, over the same lock.
        let again = sent.operations.insert(NewOperation {
            wallet_id: sent.wallet.wallet_id(),
            kind: OperationKind::IdentityCreateFromAssetLock(create(origin)),
            intent_key: IntentKey::new("identity-create"),
            gates: vec![Gate::AssetLockOutPoint(out_point(1))],
            created_at: now(),
        });
        assert_matches!(again, Ok(InsertOutcome::Inserted(_)));
    }
}

/// The lock can still pay for an attempt it was not charged for, so the failure is the
/// registration's only when there is no such attempt that may have reached a node.
#[tokio::test]
async fn should_tell_a_failure_of_some_attempts_from_one_of_every_sent_attempt() {
    let mut record = Sent::registration().await.record();
    let failed = record.attempts[0].clone();
    let not_sent = Attempt {
        dispatch: DispatchState::NotYet,
        ..failed.clone()
    };
    let other = |dispatch| Attempt {
        dispatch,
        ..attempt(out_point(2))
    };
    // Charged for too, and signed by the rules of a build this one does not know.
    let unreadable = Attempt {
        protocol_version: u32::MAX,
        ..failed.clone()
    };
    let lock = charged_for([&failed]);
    let every = Attribution::FailedPaid { by_height: USED_AT };
    let some = Attribution::AttemptFailedPaid { by_height: USED_AT };

    for (attempts, shown) in [
        (vec![failed.clone()], every),
        (vec![failed.clone(), other(DispatchState::NotYet)], every),
        (vec![failed.clone(), other(DispatchState::MaybeSent)], some),
        (vec![other(DispatchState::Admitted), failed.clone()], some),
        (vec![unreadable.clone(), failed], some),
        (vec![unreadable], Attribution::Unknown),
        (vec![other(DispatchState::MaybeSent)], Attribution::Unknown),
        (vec![not_sent], Attribution::Unknown),
    ] {
        record.attempts = attempts;
        assert_eq!(attribute_charges(&record, &lock, USED_AT), shown);
    }
}

#[tokio::test]
async fn should_adopt_the_identity_of_a_claimed_invitation_whose_lock_it_does_not_track() {
    let sent = Sent::from(InvitationClaim)
        .await
        .proving_lock_used()
        .await
        .proving_identity(Some(signed_identity()), USED_AT)
        .await;
    {
        let mut info = sent.wallet.core().write_info().await.unwrap();
        info.tracked_asset_locks.clear();
    }

    assert_matches!(sent.resolve().await, Resolution::Closed(_));

    assert_eq!(sent.committed(), [(signed_key_slots(), None)]);
}

#[tokio::test]
async fn should_leave_a_lock_that_ends_in_its_own_flow_as_it_is() {
    let of_a_drain = |row: &mut TrackedAssetLock| row.operation_id = Some([7; 16]);
    let refunded = |row: &mut TrackedAssetLock| row.status = AssetLockStatus::Refunded;
    for change in [of_a_drain as fn(&mut TrackedAssetLock), refunded] {
        let sent = Sent::registration()
            .await
            .proving_lock_used()
            .await
            .proving_identity(None, USED_AT)
            .await;
        sent.change_row(change).await;
        let before = sent.lock_status().await;

        assert_matches!(sent.resolve().await, Resolution::Closed(state) if state == CANNOT_LAND);

        assert_eq!(sent.lock_status().await, before);
        assert!(sent.committed().is_empty());
    }
}

#[tokio::test]
async fn should_not_judge_bytes_signed_over_another_lock() {
    let sent = Sent::holding(attempt(out_point(2)))
        .await
        .proving_lock_used()
        .await
        .proving_identity(Some(signed_identity()), USED_AT)
        .await;

    assert_eq!(
        sent.attribute(Evidence::NoGenericAnswer).await,
        Attribution::Unknown
    );
}
