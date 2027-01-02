//! A shield paid by an asset lock, recorded as a pending operation and resolved against a mock
//! SDK, with bundles made without a proof.

use std::pin::pin;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::query_types::ShieldedNullifierStatuses;
use dashcore::Txid;
use dpp::asset_lock::reduced_asset_lock_value::AssetLockValue;
use dpp::fee::Credits;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::util::hash::hash_single;
use grovedb_commitment_tree::PaymentAddress;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use super::*;
use crate::outbox::kind::OperationKind;
use crate::outbox::now;
use crate::outbox::policy::ResumePolicy;
use crate::outbox::record::{
    CannotLandReason, DispatchState, Gate, IntentKey, LandedBy, NewOperation, OperationId,
};
use crate::outbox::resolve::{OutcomeSource, Resolution, ATTRIBUTION_WINDOW};
use crate::outbox::store::{InMemoryOutboxStore, InsertOutcome, OutboxStore};
use crate::outbox::view::{PendingOperationInfo, PendingOperationKind};
use crate::test_support::outbox::ScriptedReads;
use crate::test_support::prelude::*;
use crate::test_support::scenario::WalletScenario;
use crate::test_support::RecordingPersister;
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::platform_wallet::recorded_shield::fixture::{
    activity_rows, expect_nullifiers, recipients, rows_on_disk, statuses_given, unproved_actions,
    OTHER_SHIELDED_ACCOUNT, SEED, SHIELDED_ACCOUNT,
};
use crate::wallet::shielded::operations::{ShieldOutput, StagedShieldRow};
use crate::wallet::shielded::viewing_key_bind_tests::coordinator_at;
use crate::wallet::shielded::{NetworkShieldedCoordinator, ShieldedActivityKind, SubwalletId};
use ShieldedActivityStatus::{Failed, Pending, Unknown};

const AMOUNT: Credits = 30_000_000;
/// The height of the block that used the lock up.
const USED_AT: u64 = 100;
/// The wallet drain a drain's lock is of.
const DRAIN: [u8; 16] = [0xD1; 16];

fn out_point() -> OutPoint {
    OutPoint::new(Txid::from([0x71; 32]), 1)
}

fn latest() -> u32 {
    PlatformVersion::latest().protocol_version
}

fn landed(by: LandedBy) -> OperationState {
    OperationState::Landed {
        height: USED_AT,
        by,
    }
}

const CANNOT_LAND: OperationState = OperationState::CannotLand {
    reason: CannotLandReason::EffectAbsent,
};

/// The lock with a rest, charged for a failure nothing here names.
fn partly_used() -> StoredAssetLockInfo {
    StoredAssetLockInfo::PartiallyConsumed(
        AssetLockValue::new(100, Vec::new(), 40, Vec::new(), PlatformVersion::latest()).unwrap(),
    )
}

/// A shield a test sends.
struct Shield {
    /// Who it pays: the wallet itself with none.
    recipient: Option<PaymentAddress>,
    /// The shielded account its row is of, which is bound.
    account: Option<u32>,
    /// The bundle each of its attempts carries.
    attempts: &'static [usize],
    /// The protocol version its attempts are signed at.
    version: u32,
    /// The wallet drain its lock is of.
    drain: Option<[u8; 16]>,
}

impl Default for Shield {
    fn default() -> Self {
        Self {
            recipient: None,
            account: Some(SHIELDED_ACCOUNT),
            attempts: &[0],
            version: latest(),
            drain: None,
        }
    }
}

/// A wallet that tracks the lock of a shield it sent, whose outcome it does not know.
struct Sent {
    wallet: Arc<PlatformWallet>,
    coordinator: Arc<NetworkShieldedCoordinator>,
    host: Arc<RecordingPersister>,
    sdk: dash_sdk::Sdk,
    operations: Arc<InMemoryOutboxStore>,
    operation: OperationId,
    shield: Shield,
    /// The Orchard actions of each bundle it was signed with.
    bundles: Vec<Vec<SerializedAction>>,
    _dir: tempfile::TempDir,
}

impl Sent {
    async fn plain() -> Self {
        Self::of(Shield::default()).await
    }

    async fn of(shield: Shield) -> Self {
        let bundles: Vec<_> = (0..=*shield.attempts.iter().max().unwrap())
            .map(|_| {
                unproved_actions(
                    shield.account.unwrap_or(SHIELDED_ACCOUNT),
                    shield.recipient,
                    AMOUNT,
                )
            })
            .collect();
        let host = Arc::new(
            RecordingPersister::new().attesting(
                PersistenceCapabilities::SHIELDED_FVK_RESTART
                    .union(PersistenceCapabilities::WALLET_DRAIN),
            ),
        );
        let operations = Arc::new(InMemoryOutboxStore::new());
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        let wallet = WalletScenario::on(sdk.clone())
            .seed(SEED)
            .persisting_to(Arc::clone(&host))
            .pending_operations(Arc::clone(&operations) as Arc<dyn OutboxStore>)
            .wallet()
            .await;
        let lock = TrackedAssetLock {
            platform_address_recipients: None,
            operation_id: shield.drain,
            out_point: out_point(),
            transaction: fixtures::transaction(3, vec![], vec![]),
            account_index: 0,
            funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
            identity_index: 0,
            amount: 1_000_000,
            status: AssetLockStatus::ChainLocked,
            proof: None,
            shielded_recipient: None,
            identity_recipient: None,
            minimum_recipient_credits: None,
        };
        wallet
            .core()
            .write_info()
            .await
            .unwrap()
            .tracked_asset_locks
            .insert(lock.out_point, lock);
        let inserted = operations
            .insert(NewOperation {
                wallet_id: wallet.wallet_id(),
                kind: OperationKind::ShieldFromAssetLock(AssetLockShield {
                    out_point: out_point(),
                    shielded_account: shield.account,
                }),
                intent_key: IntentKey::new("shield-from-asset-lock"),
                gates: vec![Gate::AssetLockOutPoint(out_point())],
                created_at: now(),
            })
            .unwrap();
        let InsertOutcome::Inserted(operation) = inserted else {
            panic!("{inserted:?}");
        };
        let dir = tempfile::tempdir().unwrap();
        let sent = Self {
            coordinator: coordinator_at(dir.path()),
            wallet,
            host,
            sdk,
            operations,
            operation,
            shield,
            bundles,
            _dir: dir,
        };
        for attempt in 0..sent.shield.attempts.len() {
            sent.operations
                .record_attempt(operation, sent.attempt(attempt))
                .unwrap();
            if attempt == 0 {
                sent.operations.claim_dispatch(operation, now()).unwrap();
            } else {
                sent.operations
                    .note_delivery(operation, DispatchState::MaybeSent)
                    .unwrap();
            }
        }
        if let Some(account) = sent.shield.account {
            sent.bind(&[account]).await;
            for bundle in 0..sent.bundles.len() {
                let row = sent.stage_row(account, bundle).await;
                row.hand_to_host(sent.wallet.persister());
            }
        }
        sent.host.clear_stored();
        sent
    }

    async fn bind(&self, accounts: &[u32]) {
        self.wallet
            .bind_shielded(&SEED, accounts, &self.coordinator)
            .await
            .unwrap();
    }

    /// The transition of the attempt numbered `n`, over the bundle numbered `bundle`.
    fn signed(&self, n: usize, bundle: usize) -> StateTransition {
        fixtures::asset_lock_shield(
            out_point(),
            42 + u32::try_from(n).unwrap(),
            self.bundles[bundle].clone(),
            AMOUNT,
            self.shield.version,
        )
    }

    /// The attempt numbered `n` as the engine records it.
    fn attempt(&self, n: usize) -> Attempt {
        let bytes = self
            .signed(n, self.shield.attempts[n])
            .serialize_to_bytes()
            .unwrap();
        Attempt {
            hash: hash_single(&bytes),
            witness: None,
            bytes,
            protocol_version: self.shield.version,
            dispatch: DispatchState::NotYet,
        }
    }

    /// The Pending row of the bundle numbered `bundle`, in the memory of the wallet.
    async fn stage_row(&self, account: u32, bundle: usize) -> StagedShieldRow {
        ShieldOutput::new(
            SubwalletId::new(self.wallet.wallet_id(), account),
            self.wallet.bound_account_keys(account).await.unwrap(),
            self.shield.recipient.as_ref(),
            ShieldedActivityKind::ShieldFromAssetLock,
            AMOUNT,
            [0; 36],
        )
        .unwrap()
        .stage_row(self.coordinator.store(), &self.signed(0, bundle))
        .await
        .unwrap()
    }

    /// Platform proves the lock in `state` at the block [`USED_AT`].
    async fn proving_lock(self, state: StoredAssetLockInfo) -> Self {
        let mut mock = self.sdk.clone();
        mock.mock()
            .expect_fetch(out_point(), Some(state))
            .await
            .unwrap()
            .set_response_height_of::<StoredAssetLockInfo>(USED_AT);
        self
    }

    async fn proving_lock_used(self) -> Self {
        self.proving_lock(StoredAssetLockInfo::FullyConsumed).await
    }

    /// Platform proves at the block `height` which nullifiers of each bundle are recorded.
    async fn proving_nullifiers(self, recorded: &[[bool; 2]], height: u64) -> Self {
        let mut mock = self.sdk.clone();
        for (actions, recorded) in self.bundles.iter().zip(recorded) {
            expect_nullifiers(&mut mock, actions, *recorded).await;
        }
        mock.mock()
            .set_response_height_of::<ShieldedNullifierStatuses>(height);
        self
    }

    /// Resolved without a receipt, which the SDK gives no generic answer for.
    async fn resolve(&self) -> Resolution {
        self.resolve_from(&ScriptedReads::left_to_the_handler())
            .await
    }

    async fn resolve_from(&self, reads: &ScriptedReads) -> Resolution {
        self.wallet
            .outbox()
            .resolve(reads, &self.wallet, self.operation, None)
            .await
            .unwrap()
    }

    fn record(&self) -> PendingOperation {
        self.wallet.stored_operation(self.operation)
    }

    async fn lock_status(&self) -> AssetLockStatus {
        let info = self.wallet.core().read_info().await.unwrap();
        info.tracked_asset_locks[&out_point()].status.clone()
    }

    /// The statuses of the rows the host has on disk, in the order they were written.
    fn statuses_on_disk(&self) -> Vec<ShieldedActivityStatus> {
        rows_on_disk(&self.host, &self.wallet)
            .iter()
            .map(|row| row.status)
            .collect()
    }

    /// The statuses of the rows of its bundles, in the order of these.
    async fn row_statuses(&self) -> Vec<ShieldedActivityStatus> {
        let rows = activity_rows(
            &self.coordinator,
            &self.wallet,
            self.shield.account.unwrap(),
        )
        .await;
        assert_eq!(rows.len(), self.bundles.len(), "one row each: {rows:?}");
        self.bundles
            .iter()
            .map(|actions| {
                rows.iter()
                    .find(|row| row.note_cmxs.contains(&actions[0].cmx))
                    .expect("the row of the bundle")
                    .status
            })
            .collect()
    }
}

#[test]
fn should_store_a_shield_as_its_lock_and_account_under_tag_22() {
    let kind = |shielded_account| {
        OperationKind::ShieldFromAssetLock(AssetLockShield {
            out_point: out_point(),
            shielded_account,
        })
    };
    let lock = [vec![0x71; 32], vec![1, 0, 0, 0]].concat();
    let stored = |version: u8, rest: &[u8]| [&[version], &lock[..], rest].concat();

    for (account, payload) in [
        (None, stored(1, &[])),
        (Some(0x0506_0708), stored(1, &[8, 7, 6, 5])),
    ] {
        assert_eq!(kind(account).tag(), 22);
        assert_eq!(kind(account).payload(), payload);
        assert_eq!(OperationKind::decode(22, &payload), Some(kind(account)));
        assert_eq!(kind(account).asset_lock_out_point(), Some(out_point()));
    }
    // A payload of another version or length is one this build cannot read.
    for unreadable in [
        stored(2, &[8, 7, 6, 5]),
        stored(1, &[8, 7, 6]),
        stored(1, &[8, 7, 6, 5, 0]),
        stored(1, &[])[..36].to_vec(),
        vec![],
    ] {
        assert_eq!(OperationKind::decode(22, &unreadable), None);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn should_show_a_host_the_lock_that_pays_for_a_shield() {
    let sent = Sent::plain().await;
    let summaries = sent.operations.summaries(sent.wallet.wallet_id()).unwrap();

    let shown = PendingOperationInfo::of(&summaries[0], &ResumePolicy::DEFAULT);

    assert_eq!(
        shown.kind,
        PendingOperationKind::ShieldFromAssetLock {
            out_point: out_point()
        }
    );
    assert_eq!(shown.kind.stored_tag(), 22);
}

/// Whichever attempt a block holds, the shield executed: its lock is used, and its row is left to
/// the scan, which confirms it with the height and the position of its note.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_as_executed_by_the_receipt_of_either_attempt() {
    for recipient in recipients() {
        for executed in [0, 1] {
            let sent = Sent::of(Shield {
                recipient,
                attempts: &[0, 0],
                ..Shield::default()
            })
            .await;
            let reads = ScriptedReads::in_block(0, USED_AT).of_only(sent.attempt(executed).hash);

            assert_matches!(
                sent.resolve_from(&reads).await,
                Resolution::Closed(state) if state == landed(LandedBy::Hash)
            );

            assert_eq!(sent.lock_status().await, AssetLockStatus::Consumed);
            assert_eq!(sent.row_statuses().await, [Pending]);
            assert!(statuses_given(&sent.host).is_empty());
        }
    }
}

/// A bundle that was proved again between two attempts has a row of its own. No scan ever sees the
/// note of the one that did not execute, so its row is failed here.
#[tokio::test(flavor = "multi_thread")]
async fn should_fail_the_row_of_the_bundle_that_did_not_execute() {
    for (recorded, statuses) in [
        ([[true; 2], [false; 2]], [Pending, Failed]),
        ([[false; 2], [true; 2]], [Failed, Pending]),
    ] {
        for reads in [
            ScriptedReads::in_block(0, USED_AT),
            ScriptedReads::left_to_the_handler(),
        ] {
            let sent = Sent::of(Shield {
                attempts: &[0, 1],
                ..Shield::default()
            })
            .await
            .proving_lock_used()
            .await
            .proving_nullifiers(&recorded, USED_AT)
            .await;

            assert_matches!(
                sent.resolve_from(&reads).await,
                Resolution::Closed(OperationState::Landed { .. })
            );

            assert_eq!(sent.lock_status().await, AssetLockStatus::Consumed);
            assert_eq!(sent.row_statuses().await, statuses);
            assert_eq!(statuses_given(&sent.host), [Failed]);
        }
    }
}

/// A block holds one of two bundles, and which one is not read yet: the record stays open, so
/// neither row is left pending for good.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_an_executed_shield_open_until_it_is_known_which_bundle_executed() {
    let executed = ScriptedReads::in_block(0, USED_AT);
    let sent = Sent::of(Shield {
        attempts: &[0, 1],
        ..Shield::default()
    })
    .await;

    // No node answers, and then one that is behind the block does.
    assert_matches!(
        sent.resolve_from(&executed).await,
        Resolution::NotApplied {
            error: ApplyError::Handler(_),
            ..
        }
    );
    let sent = sent
        .proving_nullifiers(&[[false; 2], [false; 2]], USED_AT - 1)
        .await;
    assert_matches!(
        sent.resolve_from(&executed).await,
        Resolution::NotApplied {
            error: ApplyError::NotStored,
            ..
        }
    );
    assert_eq!(sent.row_statuses().await, [Pending, Pending]);
    assert!(sent.record().is_open());
}

/// Before protocol version 14 Platform records no nullifiers of this shield, so nothing tells which
/// bundle executed. The scan still confirms a row that reads unknown.
#[tokio::test(flavor = "multi_thread")]
async fn should_show_both_rows_as_unknown_when_nothing_tells_which_bundle_executed() {
    let sent = Sent::of(Shield {
        attempts: &[0, 1],
        version: 13,
        ..Shield::default()
    })
    .await
    .proving_nullifiers(&[[false; 2], [false; 2]], USED_AT)
    .await;

    assert_matches!(
        sent.resolve_from(&ScriptedReads::in_block(0, USED_AT))
            .await,
        Resolution::Closed(_)
    );

    assert_eq!(sent.row_statuses().await, [Unknown, Unknown]);
}

/// A shield that failed and was charged for it leaves the lock the rest of its value, to be
/// resumed, unless the charge used the lock up.
#[tokio::test(flavor = "multi_thread")]
async fn should_fail_the_row_and_keep_a_lock_that_still_holds_value_after_a_paid_failure() {
    for (lock, status) in [
        (Some(partly_used()), AssetLockStatus::ChainLocked),
        (
            Some(StoredAssetLockInfo::FullyConsumed),
            AssetLockStatus::Consumed,
        ),
        // No node answers the read.
        (None, AssetLockStatus::ChainLocked),
    ] {
        let mut sent = Sent::plain().await;
        if let Some(lock) = lock {
            sent = sent.proving_lock(lock).await;
        }

        assert_matches!(
            sent.resolve_from(&ScriptedReads::in_block(40_000, USED_AT))
                .await,
            Resolution::Closed(OperationState::FailedPaid { code: 40_000, .. })
        );

        assert_eq!(sent.lock_status().await, status);
        assert_eq!(sent.row_statuses().await, [Failed]);
        assert_eq!(statuses_given(&sent.host), [Failed]);
    }
}

/// Another attempt of the same shield may still execute, so the record stays open, and the row with
/// it.
#[tokio::test(flavor = "multi_thread")]
async fn should_stay_open_when_one_of_two_attempts_failed_and_paid() {
    let sent = Sent::of(Shield {
        attempts: &[0, 0],
        ..Shield::default()
    })
    .await
    .proving_lock(partly_used())
    .await;
    let failed = ScriptedReads::in_block(40_000, USED_AT)
        .of_only(sent.attempt(0).hash)
        .once(Arc::new(AtomicBool::new(true)));

    assert_matches!(
        sent.resolve_from(&failed).await,
        Resolution::AttemptFailedPaid { code: 40_000, .. }
    );

    assert!(sent.record().is_open());
    assert_eq!(sent.row_statuses().await, [Pending]);
}

/// Without a receipt the nullifiers of its bundle tell what used the lock: this shield, or
/// something else.
#[tokio::test(flavor = "multi_thread")]
async fn should_tell_by_its_nullifiers_whether_the_shield_used_its_lock() {
    for (recorded, outcome, status) in [
        (true, landed(LandedBy::Handler), Pending),
        (false, CANNOT_LAND, Failed),
    ] {
        for recipient in recipients() {
            let sent = Sent::of(Shield {
                recipient,
                ..Shield::default()
            })
            .await
            .proving_lock_used()
            .await
            .proving_nullifiers(&[[recorded; 2]], USED_AT)
            .await;

            assert_matches!(sent.resolve().await, Resolution::Closed(state) if state == outcome);

            assert_eq!(sent.lock_status().await, AssetLockStatus::Consumed);
            assert_eq!(sent.row_statuses().await, [status]);
        }
    }
}

/// A node behind the block that used the lock up shows the pool from before it, which tells
/// nothing.
#[tokio::test(flavor = "multi_thread")]
async fn should_stay_open_when_its_nullifiers_are_read_before_the_lock_was_used() {
    let sent = Sent::plain()
        .await
        .proving_lock_used()
        .await
        .proving_nullifiers(&[[false; 2]], USED_AT - 1)
        .await;

    assert_matches!(sent.resolve().await, Resolution::StillPossible);

    assert_eq!(sent.lock_status().await, AssetLockStatus::ChainLocked);
    assert_eq!(sent.row_statuses().await, [Pending]);
}

/// The lock is used up and the nullifiers do not tell by what: Platform did not record them yet
/// when the shield was signed, or shows only some. The record is closed as not known once the wait
/// for a better answer is over.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_as_not_known_when_the_nullifiers_do_not_tell_what_used_the_lock() {
    for (version, recorded) in [(13, [false; 2]), (latest(), [true, false])] {
        let mut sent = Sent::of(Shield {
            version,
            ..Shield::default()
        })
        .await
        .proving_lock_used()
        .await
        .proving_nullifiers(&[recorded], USED_AT)
        .await;
        sent.operation = sent
            .wallet
            .recorded_ago(sent.record(), ATTRIBUTION_WINDOW.as_secs() + 1);
        assert_matches!(sent.resolve().await, Resolution::NotYetAttributed { .. });
        assert_eq!(sent.row_statuses().await, [Pending]);
        sent.wallet.pass_the_recheck_gap(sent.operation);

        assert_matches!(
            sent.resolve().await,
            Resolution::Closed(OperationState::Unattributed { .. })
        );

        assert_eq!(sent.lock_status().await, AssetLockStatus::Consumed);
        assert_eq!(sent.row_statuses().await, [Unknown]);
    }
}

#[test]
fn should_judge_a_shield_by_its_nullifiers_from_protocol_version_14_on() {
    for version in 1..=latest() {
        assert_eq!(
            records_the_nullifiers_of_a_shield(PlatformVersion::get(version).unwrap()),
            version >= 14,
            "{version}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn should_stay_open_while_the_lock_can_still_pay_or_cannot_be_read() {
    for lock in [
        Some(StoredAssetLockInfo::NotPresent),
        Some(partly_used()),
        None,
    ] {
        let mut sent = Sent::plain().await;
        if let Some(lock) = lock {
            sent = sent.proving_lock(lock).await;
        }

        assert_matches!(sent.resolve().await, Resolution::StillPossible);

        assert_eq!(sent.record().state, OperationState::Dispatched);
        assert_eq!(sent.lock_status().await, AssetLockStatus::ChainLocked);
        assert_eq!(sent.row_statuses().await, [Pending]);
    }
}

/// `CannotLand` and `Unattributed` store the lock as used without a read of their own, so neither
/// may come of anything but a lock proved used up: the SDK gives no answer of its own for a shield a
/// lock pays for, and no wait, however long, closes one whose lock may still hold value.
#[tokio::test(flavor = "multi_thread")]
async fn should_never_close_a_shield_as_not_executed_or_unknown_while_its_lock_may_hold_value() {
    for lock in [
        Some(StoredAssetLockInfo::NotPresent),
        Some(partly_used()),
        None,
    ] {
        let mut sent = Sent::plain().await;
        if let Some(lock) = lock {
            sent = sent.proving_lock(lock).await;
        }
        assert_matches!(
            sent.sdk
                .outcome(&sent.attempt(0).transition().unwrap())
                .await,
            Err(dash_sdk::Error::InvalidRequest(_))
        );
        sent.operation = sent
            .wallet
            .recorded_ago(sent.record(), ATTRIBUTION_WINDOW.as_secs() + 1);
        sent.wallet.pass_the_recheck_gap(sent.operation);

        assert_matches!(sent.resolve().await, Resolution::StillPossible);

        assert_eq!(sent.record().state, OperationState::Dispatched);
        assert_eq!(sent.lock_status().await, AssetLockStatus::ChainLocked);
        assert_eq!(sent.row_statuses().await, [Pending]);
    }
}

/// The proof of the result wait shows the lock used up, not by which transition.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_take_a_used_lock_for_its_own_execution() {
    let sent = Sent::plain().await;
    let record = sent.record();
    let OperationKind::ShieldFromAssetLock(shield) = &record.kind else {
        panic!("{:?}", record.kind);
    };
    let result =
        StateTransitionProofResult::VerifiedAssetLockConsumed(StoredAssetLockInfo::FullyConsumed);
    let metadata = ResponseMetadata {
        height: USED_AT,
        ..Default::default()
    };

    for evidence in [
        Evidence::WaitProof {
            result: &result,
            metadata: &metadata,
        },
        Evidence::GatesConsumed {
            consumed_by_height: USED_AT,
        },
    ] {
        let attribution = sent
            .wallet
            .attribute_shield_from_asset_lock(shield, &record, evidence)
            .await
            .unwrap();
        assert_eq!(attribution, Attribution::Unknown);
    }
}

/// The lock of a wallet drain completes the drain when its shield executed. One that did not
/// execute leaves the lock to the drain's own flow.
#[tokio::test(flavor = "multi_thread")]
async fn should_complete_a_drain_only_when_its_shield_executed() {
    for (recorded, status) in [
        (true, AssetLockStatus::DrainCompleted),
        (false, AssetLockStatus::ChainLocked),
    ] {
        let sent = Sent::of(Shield {
            drain: Some(DRAIN),
            ..Shield::default()
        })
        .await
        .proving_lock_used()
        .await
        .proving_nullifiers(&[[recorded; 2]], USED_AT)
        .await;

        assert_matches!(sent.resolve().await, Resolution::Closed(_));

        assert_eq!(sent.lock_status().await, status);
    }
}

/// The user stops the retries of a shield nothing can settle, such as one whose lock lost on Core
/// after Platform was sent it: the record ends, and its row with it. The lock is as it was.
#[tokio::test(flavor = "multi_thread")]
async fn should_show_a_shield_the_user_gave_up_on_as_unknown() {
    let sent = Sent::of(Shield {
        attempts: &[0, 1],
        ..Shield::default()
    })
    .await;

    sent.wallet
        .outbox()
        .give_up(&sent.wallet, sent.operation)
        .await
        .unwrap();

    assert_eq!(sent.record().state, OperationState::Abandoned);
    assert!(!sent.record().is_open());
    assert_eq!(sent.lock_status().await, AssetLockStatus::ChainLocked);
    assert_eq!(sent.row_statuses().await, [Unknown, Unknown]);
}

/// A resume proved the shield again and records that attempt while the user stops the retries. The
/// record keeps both attempts, and neither leaves a row that stays pending.
#[tokio::test(flavor = "multi_thread")]
async fn should_settle_the_row_of_an_attempt_recorded_while_the_user_gives_up() {
    let mut sent = Sent::plain().await;
    let again = unproved_actions(SHIELDED_ACCOUNT, None, AMOUNT);
    sent.bundles.push(again);
    let row = sent.stage_row(SHIELDED_ACCOUNT, 1).await;
    let outbox = sent.wallet.outbox();
    // Giving up has read the record once it waits for the rows.
    let rows = sent.coordinator.store().read().await;
    let mut giving_up = pin!(outbox.give_up(&sent.wallet, sent.operation));
    assert!(futures::poll!(giving_up.as_mut()).is_pending());

    outbox
        .send_further_attempt(
            &sent.sdk,
            &sent.wallet,
            sent.operation,
            &sent.signed(1, 1),
            None,
            || row.hand_to_host(sent.wallet.persister()),
            sent.sdk.version(),
        )
        .await
        .unwrap();
    drop(rows);
    giving_up.await.unwrap();

    assert_eq!(sent.record().state, OperationState::Abandoned);
    assert_eq!(sent.record().attempts.len(), 2);
    assert_eq!(sent.row_statuses().await, [Unknown, Unknown]);
    // The row of the first attempt is written by both turns of giving up.
    assert_eq!(
        sent.statuses_on_disk(),
        [Pending, Pending, Unknown, Unknown, Unknown]
    );
}

/// The user stops the retries when the attempt of a resume is recorded and the host does not have
/// its row yet. The host gets that row before what giving up writes for it, not after.
#[tokio::test(flavor = "multi_thread")]
async fn should_settle_the_row_of_an_attempt_the_host_is_told_of_while_the_user_gives_up() {
    let mut sent = Sent::plain().await;
    let again = unproved_actions(SHIELDED_ACCOUNT, None, AMOUNT);
    sent.bundles.push(again);
    let row = sent.stage_row(SHIELDED_ACCOUNT, 1).await;
    let mut giving_up = None;

    sent.wallet
        .outbox()
        .send_further_attempt(
            &sent.sdk,
            &sent.wallet,
            sent.operation,
            &sent.signed(1, 1),
            None,
            || {
                let (wallet, id) = (Arc::clone(&sent.wallet), sent.operation);
                giving_up = Some(tokio::spawn(async move {
                    wallet.outbox().give_up(&wallet, id).await
                }));
                // Long enough for it to write, were it not to wait for this hook.
                let until = Instant::now() + Duration::from_millis(300);
                while Instant::now() < until && !sent.statuses_on_disk().contains(&Unknown) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                row.hand_to_host(sent.wallet.persister());
            },
            sent.sdk.version(),
        )
        .await
        .unwrap();
    giving_up.unwrap().await.unwrap().unwrap();

    assert_eq!(sent.record().state, OperationState::Abandoned);
    assert_eq!(
        sent.statuses_on_disk(),
        [Pending, Pending, Unknown, Unknown]
    );
}

/// Nothing of the shield was sent: its row, which the host was given as the dispatch was claimed,
/// reads failed before the record goes.
#[tokio::test(flavor = "multi_thread")]
async fn should_fail_the_row_of_a_shield_that_was_never_sent() {
    let sent = Sent::plain().await;
    let record = sent.record();
    let OperationKind::ShieldFromAssetLock(shield) = &record.kind else {
        panic!("{:?}", record.kind);
    };

    sent.wallet
        .retract_shield_from_asset_lock(shield, &record)
        .await
        .unwrap();

    assert_eq!(sent.row_statuses().await, [Failed]);
    assert_eq!(statuses_given(&sent.host), [Failed]);
    assert_eq!(sent.lock_status().await, AssetLockStatus::ChainLocked);
}

/// A wallet with no shielded account bound when it signed has no row of the shield, so its record
/// waits for none.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_a_shield_without_a_row_in_a_wallet_that_binds_no_account() {
    for recorded in [true, false] {
        let sent = Sent::of(Shield {
            account: None,
            ..Shield::default()
        })
        .await
        .proving_lock_used()
        .await
        .proving_nullifiers(&[[recorded; 2]], USED_AT)
        .await;

        assert_matches!(sent.resolve().await, Resolution::Closed(_));

        assert_eq!(sent.lock_status().await, AssetLockStatus::Consumed);
    }
}

/// The account of the row is not bound: a row that has to be failed is out of reach, and the record
/// waits for it. One the scan confirms is not waited for.
#[tokio::test(flavor = "multi_thread")]
async fn should_wait_for_the_account_of_a_row_only_when_the_row_has_to_be_settled() {
    for recorded in [true, false] {
        let sent = Sent::of(Shield {
            account: Some(OTHER_SHIELDED_ACCOUNT),
            ..Shield::default()
        })
        .await
        .proving_lock_used()
        .await
        .proving_nullifiers(&[[recorded; 2]], USED_AT)
        .await;
        sent.bind(&[SHIELDED_ACCOUNT]).await;

        let resolution = sent.resolve().await;

        if recorded {
            assert_matches!(resolution, Resolution::Closed(_));
        } else {
            assert_matches!(
                resolution,
                Resolution::NotApplied {
                    error: ApplyError::ShieldedAccountNotBound {
                        account: OTHER_SHIELDED_ACCOUNT
                    },
                    ..
                }
            );
            assert!(sent.record().is_open());
        }
    }
}

/// Both outcomes were told from a lock proved used up, so no node has to answer for it once more.
#[tokio::test(flavor = "multi_thread")]
async fn should_store_a_lock_proved_used_up_when_it_cannot_be_read_again() {
    for (outcome, status) in [
        (CANNOT_LAND, Failed),
        (
            OperationState::Unattributed {
                consumed_by_height: USED_AT,
            },
            Unknown,
        ),
    ] {
        let sent = Sent::plain().await;
        let record = sent.record();
        let OperationKind::ShieldFromAssetLock(shield) = &record.kind else {
            panic!("{:?}", record.kind);
        };

        sent.wallet
            .apply_shield_from_asset_lock_outcome(shield, &record, &outcome)
            .await
            .unwrap();

        assert_eq!(sent.lock_status().await, AssetLockStatus::Consumed);
        assert_eq!(sent.row_statuses().await, [status]);
    }
}

/// Each step of the outcome may run again: a stop between two of them repeats the first.
#[tokio::test(flavor = "multi_thread")]
async fn should_write_an_outcome_again_without_changing_it() {
    for drain in [None, Some(DRAIN)] {
        for outcome in [
            landed(LandedBy::Hash),
            CANNOT_LAND,
            OperationState::FailedPaid {
                height: USED_AT,
                code: 40_000,
            },
            OperationState::Abandoned,
        ] {
            let sent = Sent::of(Shield {
                attempts: &[0, 1],
                drain,
                ..Shield::default()
            })
            .await
            .proving_lock_used()
            .await
            .proving_nullifiers(&[[false; 2], [true; 2]], USED_AT)
            .await;
            let record = sent.record();
            let OperationKind::ShieldFromAssetLock(shield) = &record.kind else {
                panic!("{:?}", record.kind);
            };
            let apply = async || {
                sent.wallet
                    .apply_shield_from_asset_lock_outcome(shield, &record, &outcome)
                    .await
                    .unwrap();
                (sent.lock_status().await, sent.row_statuses().await)
            };

            let first = apply().await;

            assert_eq!(apply().await, first, "{outcome:?}");
        }
    }
}

/// The host refuses the settled row: the record stays open and hands it over again.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_the_record_open_until_the_host_has_the_settled_row() {
    let sent = Sent::of(Shield {
        drain: Some(DRAIN),
        ..Shield::default()
    })
    .await
    .proving_lock_used()
    .await
    .proving_nullifiers(&[[false; 2]], USED_AT)
    .await;
    sent.host.refuse_stores(Some(PersistenceErrorKind::Fatal));

    assert_matches!(
        sent.resolve().await,
        Resolution::NotApplied {
            outcome: CANNOT_LAND,
            ..
        }
    );
    assert!(sent.record().is_open());

    sent.host.refuse_stores(None);
    assert_matches!(sent.resolve().await, Resolution::Closed(_));
    assert_eq!(sent.statuses_on_disk(), [Pending, Failed]);
}

/// A further attempt over a bundle that was proved again hands its row to the host once it is
/// recorded. A host that refuses the row does not stop the attempt, and the record settles that row
/// with the others.
#[tokio::test(flavor = "multi_thread")]
async fn should_send_a_further_attempt_and_settle_its_row_when_the_host_refuses_the_row() {
    let mut sent = Sent::plain().await;
    let again = unproved_actions(SHIELDED_ACCOUNT, None, AMOUNT);
    sent.bundles.push(again);
    let row = sent.stage_row(SHIELDED_ACCOUNT, 1).await;
    sent.host.refuse_stores(Some(PersistenceErrorKind::Fatal));

    sent.wallet
        .outbox()
        .send_further_attempt(
            &sent.sdk,
            &sent.wallet,
            sent.operation,
            &sent.signed(1, 1),
            None,
            || row.hand_to_host(sent.wallet.persister()),
            sent.sdk.version(),
        )
        .await
        .unwrap();

    let attempts = sent.record().attempts;
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[1].dispatch, DispatchState::MaybeSent);
    assert_eq!(statuses_given(&sent.host), [Pending], "the row it refused");
    assert_eq!(sent.statuses_on_disk(), [Pending]);

    sent.host.refuse_stores(None);
    let sent = sent
        .proving_lock_used()
        .await
        .proving_nullifiers(&[[false; 2], [false; 2]], USED_AT)
        .await;
    assert_matches!(
        sent.resolve().await,
        Resolution::Closed(state) if state == CANNOT_LAND
    );
    assert_eq!(sent.row_statuses().await, [Failed, Failed]);
    assert_eq!(sent.statuses_on_disk(), [Pending, Failed, Failed]);
}
