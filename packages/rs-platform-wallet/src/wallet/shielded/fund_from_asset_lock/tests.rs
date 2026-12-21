use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[test]
fn should_keep_the_higher_of_the_caller_minimum_and_the_pool_floor() {
    // A 5,000,000-credit pool fee is 5,000 duffs, so the pool floor is 5,001.
    assert_eq!(super::drain_lock_floor(None, 5_000_000), 5_001);
    assert_eq!(super::drain_lock_floor(Some(1), 5_000_000), 5_001);
    assert_eq!(super::drain_lock_floor(Some(5_001), 5_000_000), 5_001);
    assert_eq!(super::drain_lock_floor(Some(250_000), 5_000_000), 250_000);
}

use dashcore::{Network, OutPoint};
use dpp::consensus::basic::identity::IdentityAssetLockTransactionOutPointAlreadyConsumedError;
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use key_wallet::account::account_type::StandardAccountType;
use key_wallet_manager::WalletManager;
use tokio::sync::{Notify, RwLock};

use super::*;
use crate::changeset::{
    ClientStartState, PersistenceCapabilities, PersistenceError, PersistenceErrorKind,
    PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::error::PaymentDelivery;
use crate::test_support::{funded_wallet_manager, AlwaysRejectedBroadcaster};
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::asset_lock::{AssetLockOperationContext, AssetLockOperationRegistration};
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

/// The batch a funding asks for is never shrunk to fit its proof, so the fee and the
/// recipient's payout do not depend on whether an attempt carries the InstantSend proof or,
/// after a fallback or on resume, the ChainLock one. An InstantSend proof that leaves no room
/// for the batch gives way to the ChainLock proof instead; a ChainLock proof never does.
#[test]
fn should_keep_the_requested_batch_and_move_an_instant_proof_that_cannot_carry_it() {
    use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
    use dpp::tests::fixtures::{
        instant_asset_lock_is_lock_fixture,
        instant_asset_lock_proof_transaction_fixture_with_inputs,
    };
    use dpp::version::PlatformVersion;

    // Protocol version 15, where the 20,480 bytes of a transition bind: six actions
    // are a full batch and a large InstantSend proof takes room from them.
    let version = PlatformVersion::get(15).expect("expected protocol version 15");
    let full_batch = 5;
    let instant = |inputs: u32| {
        let mut transaction =
            instant_asset_lock_proof_transaction_fixture_with_inputs(None, None, inputs);
        for input in &mut transaction.input {
            input.script_sig = dashcore::ScriptBuf::from_bytes(vec![0x30; 107]);
        }
        let mut lock = instant_asset_lock_is_lock_fixture(transaction.txid());
        lock.inputs = transaction
            .input
            .iter()
            .map(|i| i.previous_output)
            .collect();
        AssetLockProof::Instant(InstantAssetLockProof::new(lock, transaction, 0))
    };
    let chain = AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: 100,
        out_point: OutPoint::from([11u8; 36]),
    });

    let cannot = |dummy_outputs, proof: &AssetLockProof| {
        instant_proof_cannot_carry_batch(dummy_outputs, proof, version)
    };
    assert!(
        !cannot(full_batch, &chain),
        "a ChainLock proof carries the batch"
    );
    assert!(!cannot(full_batch, &instant(1)));
    assert!(
        cannot(full_batch, &instant(7)),
        "a 7-input lock does not fit 6 actions: the ChainLock proof carries them"
    );
    assert!(
        !cannot(2, &instant(7)),
        "3 actions fit beside a 7-input proof"
    );
    assert!(
        cannot(0, &instant(100)),
        "no batch fits a 100-input InstantSend proof"
    );
    assert!(
        cannot(full_batch, &instant(100)),
        "the 6 requested actions are kept, not clamped to the InstantSend proof"
    );
    // The fee is priced from the requested batch alone, whichever proof carries it.
    assert_eq!(shield_from_asset_lock_num_actions(full_batch), 6);

    // From protocol version 16 a transition is up to 65,535 bytes: the InstantSend proof
    // with the most inputs a lock may have carries the full batch of 16 actions.
    assert!(!instant_proof_cannot_carry_batch(
        15,
        &instant(100),
        PlatformVersion::latest()
    ));
}

// The preflight is a pure length/cardinality check; the
// recipient type is irrelevant for what we're testing. Using
// `u8` as the placeholder type avoids needing to construct a
// curve-valid `OrchardAddress` (which requires the Orchard
// crate's spend-key plumbing) inside this crate.

#[test]
fn drain_completion_requires_a_fully_consumed_lock_in_the_proof_result() {
    use dpp::asset_lock::reduced_asset_lock_value::AssetLockValue;
    use dpp::platform_value::Bytes32;
    use dpp::version::PlatformVersion;
    use std::collections::BTreeMap;

    let partial = AssetLockValue::new(
        1_000_000,
        vec![0xaa, 0xbb],
        500_000,
        vec![Bytes32::new([0x42; 32])],
        PlatformVersion::latest(),
    )
    .expect("fixture");

    assert!(proof_attests_full_consumption(
        &StateTransitionProofResult::VerifiedAssetLockConsumed(StoredAssetLockInfo::FullyConsumed)
    ));
    assert!(proof_attests_full_consumption(
        &StateTransitionProofResult::VerifiedAssetLockConsumedWithAddressInfos(
            StoredAssetLockInfo::FullyConsumed,
            BTreeMap::new()
        )
    ));
    assert!(!proof_attests_full_consumption(
        &StateTransitionProofResult::VerifiedAssetLockConsumed(
            StoredAssetLockInfo::PartiallyConsumed(partial)
        )
    ));
    assert!(!proof_attests_full_consumption(
        &StateTransitionProofResult::VerifiedAssetLockConsumed(StoredAssetLockInfo::NotPresent)
    ));
    assert!(!proof_attests_full_consumption(
        &StateTransitionProofResult::VerifiedShieldedNullifiers(Vec::new())
    ));
}

#[test]
fn resume_recipient_pays_the_recorded_one_and_refuses_another() {
    let out_point = OutPoint::null();
    let recorded = crate::test_support::orchard_address_fixture(0x61);
    let other = crate::test_support::orchard_address_fixture(0x62);
    assert_eq!(
        resume_recipient(
            out_point,
            &AssetLockStatus::ChainLocked,
            Some(recorded.to_raw_bytes()),
            recorded
        )
        .unwrap(),
        recorded
    );
    assert_eq!(
        resume_recipient(out_point, &AssetLockStatus::ChainLocked, None, other).unwrap(),
        other
    );
    assert!(matches!(
        resume_recipient(out_point, &AssetLockStatus::ChainLocked, Some(recorded.to_raw_bytes()), other),
        Err(PlatformWalletError::AssetLockRecipientMismatch {
            out_point: o,
            recorded: r,
            requested: q,
        }) if o == out_point && r == recorded.to_raw_bytes() && q == other.to_raw_bytes()
    ));
    // Bytes that are not an address match nothing: refused, not paid.
    assert!(matches!(
        resume_recipient(
            out_point,
            &AssetLockStatus::ChainLocked,
            Some([0xff; SHIELDED_RECIPIENT_SIZE]),
            other
        ),
        Err(PlatformWalletError::AssetLockRecipientMismatch { .. })
    ));
}

/// A consumed lock keeps its recorded recipient on the tombstone. A
/// resume to another recipient is refused as consumed, so no held lock
/// is advertised for it.
#[test]
fn resume_recipient_refuses_a_consumed_lock_as_consumed_not_as_a_mismatch() {
    let out_point = OutPoint::null();
    let recorded = crate::test_support::orchard_address_fixture(0x61);
    let other = crate::test_support::orchard_address_fixture(0x62);
    let error = resume_recipient(
        out_point,
        &AssetLockStatus::Consumed,
        Some(recorded.to_raw_bytes()),
        other,
    )
    .expect_err("a consumed lock is not resumable");
    assert!(
        matches!(error, PlatformWalletError::AssetLockAlreadyConsumed(o) if o == out_point),
        "{error:?}"
    );
    assert_eq!(error.held_asset_lock(), None);
}

/// A consumption-unknown row (`RecoveredFromChain`, where Platform may
/// already have consumed the lock) keeps the mismatch diagnostic but
/// names no lock to resume: only a resumable status offers one.
#[test]
fn resume_recipient_names_no_lock_for_a_mismatch_on_a_consumption_unknown_row() {
    let out_point = OutPoint::null();
    let recorded = crate::test_support::orchard_address_fixture(0x61);
    let other = crate::test_support::orchard_address_fixture(0x62);
    let unknown = resume_recipient(
        out_point,
        &AssetLockStatus::RecoveredFromChain,
        Some(recorded.to_raw_bytes()),
        other,
    )
    .expect_err("a mismatch is refused");
    assert!(
        matches!(
            unknown.dispatched_source(),
            PlatformWalletError::AssetLockRecipientMismatch { .. }
        ),
        "{unknown:?}"
    );
    assert_eq!(unknown.held_asset_lock(), None);
    assert_eq!(
        unknown.payment_delivery(),
        crate::error::PaymentDelivery::MaybeSent
    );

    let resumable = resume_recipient(
        out_point,
        &AssetLockStatus::ChainLocked,
        Some(recorded.to_raw_bytes()),
        other,
    )
    .expect_err("a mismatch is refused");
    assert_eq!(resumable.held_asset_lock(), Some(out_point));
}

#[test]
fn validate_rejects_empty_recipients() {
    let v: Vec<(u8, Option<Credits>)> = Vec::new();
    let err = validate_shielded_recipients(&v).expect_err("empty must reject");
    assert!(format!("{err}").contains("at least one recipient"));
}

#[test]
fn validate_rejects_multi_recipient_for_now() {
    let v: Vec<(u8, Option<Credits>)> = vec![(1, None), (2, Some(100))];
    let err = validate_shielded_recipients(&v).expect_err("multi-recipient must reject (TODO)");
    let msg = format!("{err}");
    assert!(
        msg.contains("exactly one recipient"),
        "unexpected error: {msg}"
    );
}

#[test]
fn validate_rejects_explicit_some_for_now() {
    // Until DPP grows multi-output Orchard bundles for Type 18,
    // we ignore explicit amounts (the single recipient receives
    // lock_value - min_fee). Reject explicit `Some(_)` so the
    // caller's expectation matches the wallet's behaviour
    // instead of silently dropping the value.
    let v: Vec<(u8, Option<Credits>)> = vec![(0, Some(500_000))];
    let err = validate_shielded_recipients(&v)
        .expect_err("explicit Some must reject until multi-output is wired");
    let msg = format!("{err}");
    assert!(
        msg.contains("currently ignores explicit recipient credits"),
        "unexpected error: {msg}"
    );
}

#[test]
fn validate_accepts_single_none_recipient() {
    let v: Vec<(u8, Option<Credits>)> = vec![(0, None)];
    validate_shielded_recipients(&v).expect("single recipient with None must pass");
}

#[derive(Default)]
struct RecordingPersistence {
    stored: Mutex<Vec<PlatformWalletChangeSet>>,
    fail_next_store: AtomicBool,
    fail_next_flush: Mutex<Option<PersistenceErrorKind>>,
    store_commits_inline: AtomicBool,
    omit_reconciliation_capabilities: AtomicBool,
    use_full_wallet_restore: AtomicBool,
    /// Attest the full wallet-drain contract instead of bare reconciliation.
    wallet_drain: AtomicBool,
}

impl PlatformWalletPersistence for RecordingPersistence {
    fn store_commits_inline(&self) -> bool {
        self.store_commits_inline.load(Ordering::SeqCst)
    }

    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        let writes = PersistenceCapabilities::ATOMIC_CHANGESETS
            .union(PersistenceCapabilities::TRACKED_ASSET_LOCKS);
        if self.omit_reconciliation_capabilities.load(Ordering::SeqCst) {
            PersistenceCapabilities::ATOMIC_CHANGESETS
        } else if self.wallet_drain.load(Ordering::SeqCst) {
            PersistenceCapabilities::WALLET_DRAIN
        } else if self.use_full_wallet_restore.load(Ordering::SeqCst) {
            writes.union(PersistenceCapabilities::WALLET_RESTORE)
        } else {
            writes
        }
    }

    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if self.fail_next_store.swap(false, Ordering::SeqCst) {
            return Err(PersistenceError::backend(
                "simulated asset-lock store failure",
            ));
        }
        self.stored
            .lock()
            .expect("recording persistence mutex")
            .push(changeset);
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        let failure = self
            .fail_next_flush
            .lock()
            .expect("recording persistence mutex")
            .take();
        if let Some(kind) = failure {
            Err(PersistenceError::backend_with_kind(
                kind,
                "simulated asset-lock flush failure",
            ))
        } else {
            Ok(())
        }
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

struct ConsumptionReportContext {
    manager: AssetLockManager<AlwaysRejectedBroadcaster>,
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    out_point: OutPoint,
    proof: AssetLockProof,
    persistence: Arc<RecordingPersistence>,
}

async fn consumption_report_context() -> ConsumptionReportContext {
    consumption_report_context_for(AssetLockFundingType::AssetLockShieldedAddressTopUp).await
}

async fn consumption_report_context_for(
    funding_type: AssetLockFundingType,
) -> ConsumptionReportContext {
    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let persistence = Arc::new(RecordingPersistence::default());
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .expect("mock sdk"),
    );
    let manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysRejectedBroadcaster),
        WalletPersister::new(wallet_id, Arc::<RecordingPersistence>::clone(&persistence)),
        generation,
    );
    let (transaction, _path) = manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            &signer,
        )
        .await
        .expect("build asset lock");
    let out_point = OutPoint::new(transaction.txid(), 0);
    let proof = AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: 42,
        out_point,
    });
    {
        let mut wm = wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&wallet_id)
            .expect("wallet must remain registered");
        info.tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                operation_id: None,
                shielded_recipient: None,
                identity_recipient: None,
                minimum_recipient_credits: None,
                out_point,
                transaction,
                account_index: 0,
                funding_type,
                identity_index: 0,
                amount: 1_000_000,
                status: AssetLockStatus::ChainLocked,
                proof: Some(proof.clone()),
            },
        );
    }

    ConsumptionReportContext {
        manager,
        wallet_manager,
        wallet_id,
        out_point,
        proof,
        persistence,
    }
}

fn already_consumed_error(out_point: OutPoint) -> dash_sdk::Error {
    dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
        IdentityAssetLockTransactionOutPointAlreadyConsumedError::new(
            out_point.txid,
            out_point.vout as usize,
        )
        .into(),
    )))
}

const DRAIN_OPERATION_ID: [u8; 16] = [0x33; 16];

/// The consumption-report context with its lock tagged as a wallet drain
/// and a registered Pending operation context, as after a dispatched
/// drain whose Type18 outcome is still unknown.
async fn drain_report_context() -> (
    ConsumptionReportContext,
    Arc<AssetLockOperationContext>,
    AssetLockOperationRegistration,
) {
    let ctx = consumption_report_context().await;
    ctx.persistence.wallet_drain.store(true, Ordering::SeqCst);
    // Drains admit inline-committing backends only.
    ctx.persistence
        .store_commits_inline
        .store(true, Ordering::SeqCst);
    ctx.wallet_manager
        .write()
        .await
        .get_wallet_info_mut(&ctx.wallet_id)
        .expect("wallet")
        .tracked_asset_locks
        .get_mut(&ctx.out_point)
        .expect("tracked lock")
        .operation_id = Some(DRAIN_OPERATION_ID);
    let operation = Arc::new(AssetLockOperationContext::new(DRAIN_OPERATION_ID));
    operation.set(AssetLockOperationState::Pending, Some(ctx.out_point));
    let registration = ctx
        .manager
        .register_wallet_drain_operation(operation.clone());
    (ctx, operation, registration)
}

async fn live_lock(ctx: &ConsumptionReportContext) -> TrackedAssetLock {
    ctx.wallet_manager
        .read()
        .await
        .get_wallet_info(&ctx.wallet_id)
        .expect("wallet")
        .tracked_asset_locks
        .get(&ctx.out_point)
        .expect("tracked lock")
        .clone()
}

/// Every asset-lock status written for the context's outpoint, in order.
fn persisted_statuses(ctx: &ConsumptionReportContext) -> Vec<AssetLockStatus> {
    ctx.persistence
        .stored
        .lock()
        .expect("recording persistence mutex")
        .iter()
        .filter_map(|cs| cs.asset_locks.as_ref())
        .filter_map(|asset_locks| asset_locks.asset_locks.get(&ctx.out_point))
        .map(|entry| entry.status.clone())
        .collect()
}

#[tokio::test]
async fn should_keep_drain_pending_on_exact_outpoint_already_consumed_report() {
    let (ctx, operation, _registration) = drain_report_context().await;
    let error = ctx
        .manager
        .reconcile_asset_lock_submit_result::<()>(
            Err(already_consumed_error(ctx.out_point)),
            &ctx.out_point,
            &ctx.proof,
            None,
        )
        .await
        .expect_err("outpoint consumption does not prove the requested output landed");
    assert!(matches!(
        error,
        PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == ctx.out_point
    ));
    let lock = live_lock(&ctx).await;
    assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
    assert_eq!(lock.proof, Some(ctx.proof.clone()));
    assert_eq!(
        persisted_statuses(&ctx),
        vec![AssetLockStatus::RecoveredFromChain]
    );
    assert_eq!(operation.snapshot().state, AssetLockOperationState::Pending);
    assert_eq!(operation.snapshot().out_point, Some(ctx.out_point));
}

#[tokio::test]
async fn complete_wallet_drain_is_idempotent_and_refuses_a_foreign_operation_id() {
    let (ctx, _operation, _registration) = drain_report_context().await;
    assert!(matches!(
        ctx.manager
            .complete_wallet_drain(ctx.out_point, [0x44; 16])
            .await,
        Err(PlatformWalletError::AssetLockNotTracked(_))
    ));
    assert_eq!(live_lock(&ctx).await.status, AssetLockStatus::ChainLocked);
    ctx.manager
        .complete_wallet_drain(ctx.out_point, DRAIN_OPERATION_ID)
        .await
        .expect("first completion");
    assert_eq!(
        persisted_statuses(&ctx),
        vec![AssetLockStatus::DrainCompleted]
    );
    ctx.manager
        .complete_wallet_drain(ctx.out_point, DRAIN_OPERATION_ID)
        .await
        .expect("second completion is a no-op");
    assert_eq!(
        persisted_statuses(&ctx),
        vec![AssetLockStatus::DrainCompleted],
        "an already completed row is not rewritten"
    );

    let (ctx, _operation, _registration) = drain_report_context().await;
    ctx.persistence.wallet_drain.store(false, Ordering::SeqCst);
    assert!(matches!(
        ctx.manager
            .complete_wallet_drain(ctx.out_point, DRAIN_OPERATION_ID)
            .await,
        Err(PlatformWalletError::Persistence(_))
    ));
    assert_eq!(live_lock(&ctx).await.status, AssetLockStatus::ChainLocked);
    assert!(persisted_statuses(&ctx).is_empty());
}

#[tokio::test]
async fn drain_completed_never_regresses() {
    let (ctx, _operation, _registration) = drain_report_context().await;
    ctx.manager
        .complete_wallet_drain(ctx.out_point, DRAIN_OPERATION_ID)
        .await
        .expect("completion");
    assert!(matches!(
        ctx.manager
            .advance_asset_lock_status(
                &ctx.out_point,
                AssetLockStatus::ChainLocked,
                Some(ctx.proof.clone()),
            )
            .await,
        Err(PlatformWalletError::AssetLockAlreadyConsumed(_))
    ));
    assert!(matches!(
        ctx.manager.consume_asset_lock(&ctx.out_point).await,
        Err(PlatformWalletError::Persistence(_))
    ));
    assert!(matches!(
        ctx.manager
            .resume_asset_lock(&ctx.out_point, Some(Duration::from_secs(1)))
            .await,
        Err(PlatformWalletError::AssetLockAlreadyConsumed(_))
    ));
    assert_eq!(
        live_lock(&ctx).await.status,
        AssetLockStatus::DrainCompleted
    );
}

fn failing_proof() -> AbortOnDropHandle<Result<ProvedShieldFromAssetLockBundle, ProtocolError>> {
    AbortOnDropHandle::new(tokio::task::spawn_blocking(|| {
        Err(ProtocolError::Generic(
            "simulated Orchard proving failure".into(),
        ))
    }))
}

/// The first proof is local and precedes every submit: its failure names
/// the still-resumable lock as held, so the host resumes it instead of
/// reconciling.
#[tokio::test]
async fn should_hold_the_resumable_lock_when_the_initial_proof_fails() {
    let ctx = consumption_report_context().await;
    let error = ctx
        .manager
        .with_funded_lock(Some(ctx.out_point), async {
            join_initial_proof(failing_proof(), true).await.map(|_| ())
        })
        .await
        .expect_err("the proof failed");
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::LockHeld(ctx.out_point)
    );
}

/// A lock that can no longer be resumed is not offered, even for a
/// failure before the first submit.
#[tokio::test]
async fn should_name_no_lock_when_the_initial_proof_fails_on_a_consumed_lock() {
    let ctx = consumption_report_context().await;
    ctx.wallet_manager
        .write()
        .await
        .get_wallet_info_mut(&ctx.wallet_id)
        .expect("wallet")
        .tracked_asset_locks
        .get_mut(&ctx.out_point)
        .expect("tracked lock")
        .status = AssetLockStatus::Consumed;
    let error = ctx
        .manager
        .with_funded_lock(Some(ctx.out_point), async {
            join_initial_proof(failing_proof(), true).await.map(|_| ())
        })
        .await
        .expect_err("the proof failed");
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
}

/// A resumed lock may already have been submitted by an earlier call
/// whose outcome was never confirmed: a proof failure on resume keeps
/// `MaybeSent` and names no lock, even while the row is resumable.
#[tokio::test]
async fn should_name_no_lock_when_the_initial_proof_of_a_resumed_lock_fails() {
    let ctx = consumption_report_context().await;
    let error = ctx
        .manager
        .with_funded_lock(Some(ctx.out_point), async {
            join_initial_proof(failing_proof(), false).await.map(|_| ())
        })
        .await
        .expect_err("the proof failed");
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
}

/// A re-proof inside the submit closure follows an attempt that may have
/// been dispatched: its failure, carried out as the closure carries it,
/// stays `MaybeSent` and names no lock.
#[tokio::test]
async fn should_name_no_lock_when_a_re_proof_after_an_attempt_fails() {
    let ctx = consumption_report_context().await;
    let error = ctx
        .manager
        .with_funded_lock(Some(ctx.out_point), async {
            join_proof(failing_proof())
                .await
                .map(|_| ())
                .map_err(|e| PlatformWalletError::Sdk(dash_sdk::Error::Generic(e.to_string())))
        })
        .await
        .expect_err("the re-proof failed");
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
}

#[tokio::test]
async fn should_release_a_speculative_read_queued_behind_resolution() {
    let lock = RwLock::new(());
    let held = lock.write().await;
    // Speculation queues a read behind the held write; resolution then
    // releases the write, granting that read before it is polled again.
    let speculate = async {
        let _read = lock.read().await;
        Some(())
    };
    let resolve = async move { drop(held) };

    let ((), speculative) = resolve_while_speculating(resolve, speculate).await;

    assert!(speculative.is_none());
    let _write = tokio::time::timeout(Duration::from_secs(5), lock.write())
        .await
        .expect("a later writer must not starve behind dropped speculation");
}

#[tokio::test]
async fn should_return_a_started_speculation_without_waiting_for_it() {
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let speculate = async move {
        let proving = tokio::spawn(async move { release_rx.await.map(|()| 7u8) });
        let _ = started_tx.send(());
        Some(proving)
    };
    // Resolution only completes once the proof has started.
    let resolve = async move { started_rx.await.is_ok() };

    let (resolved, speculative) = resolve_while_speculating(resolve, speculate).await;

    assert!(resolved);
    let proving = speculative.expect("the started proof is handed back");
    assert!(!proving.is_finished());
    release_tx.send(()).unwrap();
    assert_eq!(proving.await.unwrap(), Ok(7));
}

#[tokio::test]
async fn should_keep_resolving_after_speculation_gives_up() {
    // Speculation finishes first, so the select runs again afterwards:
    // polling the completed speculation there would panic.
    let speculate = async { None::<()> };
    let resolve = async { 1 };

    let (resolution, speculative) = resolve_while_speculating(resolve, speculate).await;

    assert_eq!(resolution, 1);
    assert!(speculative.is_none());
}

#[tokio::test]
async fn successful_submit_result_passes_through_without_mutation() {
    let ctx = consumption_report_context().await;
    let stored_before = ctx
        .persistence
        .stored
        .lock()
        .expect("recording persistence mutex")
        .len();

    let value = ctx
        .manager
        .reconcile_asset_lock_submit_result(
            Ok::<_, dash_sdk::Error>(42u64),
            &ctx.out_point,
            &ctx.proof,
            None,
        )
        .await
        .expect("successful submission must pass through");
    assert_eq!(value, 42);

    let wm = ctx.wallet_manager.read().await;
    let lock = wm
        .get_wallet_info(&ctx.wallet_id)
        .expect("wallet")
        .tracked_asset_locks
        .get(&ctx.out_point)
        .expect("tracked lock");
    assert_eq!(lock.status, AssetLockStatus::ChainLocked);
    assert_eq!(lock.proof, Some(ctx.proof));
    assert_eq!(
        ctx.persistence
            .stored
            .lock()
            .expect("recording persistence mutex")
            .len(),
        stored_before
    );
}

#[tokio::test]
async fn consumed_report_reconciliation_is_funding_role_agnostic() {
    for funding_type in [
        AssetLockFundingType::IdentityRegistration,
        AssetLockFundingType::IdentityTopUp,
        AssetLockFundingType::IdentityInvitation,
        AssetLockFundingType::AssetLockAddressTopUp,
        AssetLockFundingType::AssetLockShieldedAddressTopUp,
    ] {
        let ctx = consumption_report_context_for(funding_type).await;
        ctx.persistence
            .use_full_wallet_restore
            .store(true, Ordering::SeqCst);
        let error = ctx
            .manager
            .reconcile_asset_lock_submit_result::<()>(
                Err(already_consumed_error(ctx.out_point)),
                &ctx.out_point,
                &ctx.proof,
                None,
            )
            .await
            .expect_err("already-consumed report must stay a typed error");
        assert!(matches!(
            error,
            PlatformWalletError::AssetLockAlreadyConsumed(actual)
                if actual == ctx.out_point
        ));
        let wm = ctx.wallet_manager.read().await;
        let lock = wm
            .get_wallet_info(&ctx.wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&ctx.out_point)
            .expect("tracked lock");
        assert_eq!(lock.funding_type, funding_type);
        assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
    }
}

/// Two consumers can hold a proof of the same lock at once. When one has recorded its
/// spend, the other's late, unauthenticated `already consumed` report must not turn the
/// tombstone back into a consumption-unknown row.
#[tokio::test]
async fn should_keep_a_consumed_lock_consumed_when_a_late_consumed_report_arrives() {
    let ctx = consumption_report_context().await;
    ctx.manager
        .consume_asset_lock(&ctx.out_point)
        .await
        .expect("the first consumer records its spend");

    let error = ctx
        .manager
        .reconcile_asset_lock_submit_result::<()>(
            Err(already_consumed_error(ctx.out_point)),
            &ctx.out_point,
            &ctx.proof,
            None,
        )
        .await
        .expect_err("the late consumer is told the lock is consumed");
    assert!(
        matches!(
            error,
            PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == ctx.out_point
        ),
        "{error:?}"
    );

    let wm = ctx.wallet_manager.read().await;
    let lock = wm
        .get_wallet_info(&ctx.wallet_id)
        .expect("wallet")
        .tracked_asset_locks
        .get(&ctx.out_point)
        .expect("the tombstone stays tracked");
    assert_eq!(lock.status, AssetLockStatus::Consumed);
    assert!(lock.proof.is_none());
}

#[tokio::test]
async fn consumed_report_returns_typed_error_and_persists_nonterminal_state() {
    let ctx = consumption_report_context().await;

    let error = ctx
        .manager
        .reconcile_asset_lock_submit_result::<()>(
            Err(already_consumed_error(ctx.out_point)),
            &ctx.out_point,
            &ctx.proof,
            None,
        )
        .await
        .expect_err("already-consumed report remains a typed host signal");
    assert!(matches!(
        error,
        PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == ctx.out_point
    ));

    let wm = ctx.wallet_manager.read().await;
    let lock = wm
        .get_wallet_info(&ctx.wallet_id)
        .expect("wallet")
        .tracked_asset_locks
        .get(&ctx.out_point)
        .expect("tracked lock is retained");
    assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
    assert!(matches!(lock.proof, Some(AssetLockProof::Chain(_))));
    drop(wm);

    let persisted_status = ctx
        .persistence
        .stored
        .lock()
        .expect("recording persistence mutex")
        .iter()
        .filter_map(|cs| cs.asset_locks.as_ref())
        .filter_map(|asset_locks| asset_locks.asset_locks.get(&ctx.out_point))
        .map(|entry| entry.status.clone())
        .next_back();
    assert_eq!(persisted_status, Some(AssetLockStatus::RecoveredFromChain));
}

#[tokio::test]
async fn consumed_report_without_persistence_contract_keeps_pending_state() {
    let ctx = consumption_report_context().await;
    ctx.persistence
        .omit_reconciliation_capabilities
        .store(true, Ordering::SeqCst);

    let error = ctx
        .manager
        .reconcile_asset_lock_submit_result::<()>(
            Err(already_consumed_error(ctx.out_point)),
            &ctx.out_point,
            &ctx.proof,
            None,
        )
        .await
        .expect_err("unsupported persistence must fail before reconciliation");
    assert!(matches!(error, PlatformWalletError::Persistence(_)));

    let wm = ctx.wallet_manager.read().await;
    let lock = wm
        .get_wallet_info(&ctx.wallet_id)
        .expect("wallet")
        .tracked_asset_locks
        .get(&ctx.out_point)
        .expect("tracked lock");
    assert_eq!(lock.status, AssetLockStatus::ChainLocked);
    assert_eq!(lock.proof, Some(ctx.proof));
    assert!(ctx
        .persistence
        .stored
        .lock()
        .expect("recording persistence mutex")
        .is_empty());
}

#[tokio::test]
async fn unrelated_or_mismatched_errors_do_not_mutate_asset_lock() {
    let ctx = consumption_report_context().await;
    let stored_before = ctx
        .persistence
        .stored
        .lock()
        .expect("recording persistence mutex")
        .len();

    for error in [
        dash_sdk::Error::Generic("unrelated".to_string()),
        already_consumed_error(OutPoint::new(ctx.out_point.txid, ctx.out_point.vout + 1)),
    ] {
        let mapped = ctx
            .manager
            .reconcile_asset_lock_submit_result::<()>(Err(error), &ctx.out_point, &ctx.proof, None)
            .await
            .expect_err("submit error must remain an error");
        assert!(matches!(mapped, PlatformWalletError::Sdk(_)));
    }

    let wm = ctx.wallet_manager.read().await;
    let lock = wm
        .get_wallet_info(&ctx.wallet_id)
        .expect("wallet")
        .tracked_asset_locks
        .get(&ctx.out_point)
        .expect("tracked lock");
    assert_eq!(lock.status, AssetLockStatus::ChainLocked);
    assert_eq!(lock.proof, Some(ctx.proof));
    assert_eq!(
        ctx.persistence
            .stored
            .lock()
            .expect("recording persistence mutex")
            .len(),
        stored_before
    );
}

#[tokio::test]
async fn persistence_failure_rolls_back_consumption_unknown_state() {
    let ctx = consumption_report_context().await;
    ctx.persistence
        .fail_next_store
        .store(true, Ordering::SeqCst);

    let error = ctx
        .manager
        .reconcile_asset_lock_submit_result::<()>(
            Err(already_consumed_error(ctx.out_point)),
            &ctx.out_point,
            &ctx.proof,
            None,
        )
        .await
        .expect_err("host persistence rejection must surface");
    assert!(matches!(error, PlatformWalletError::Persistence(_)));

    let wm = ctx.wallet_manager.read().await;
    let lock = wm
        .get_wallet_info(&ctx.wallet_id)
        .expect("wallet")
        .tracked_asset_locks
        .get(&ctx.out_point)
        .expect("tracked lock");
    assert_eq!(lock.status, AssetLockStatus::ChainLocked);
    assert_eq!(lock.proof, Some(ctx.proof));
}

#[tokio::test]
async fn transient_flush_failure_keeps_buffered_candidate_in_memory() {
    let ctx = consumption_report_context().await;
    *ctx.persistence
        .fail_next_flush
        .lock()
        .expect("recording persistence mutex") = Some(PersistenceErrorKind::Transient);

    let error = ctx
        .manager
        .reconcile_asset_lock_submit_result::<()>(
            Err(already_consumed_error(ctx.out_point)),
            &ctx.out_point,
            &ctx.proof,
            None,
        )
        .await
        .expect_err("host flush rejection must surface");
    assert!(matches!(error, PlatformWalletError::Persistence(_)));

    let wm = ctx.wallet_manager.read().await;
    let lock = wm
        .get_wallet_info(&ctx.wallet_id)
        .expect("wallet")
        .tracked_asset_locks
        .get(&ctx.out_point)
        .expect("tracked lock");
    assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
}

#[tokio::test]
async fn fatal_post_commit_flush_failure_keeps_durable_candidate_in_memory() {
    let ctx = consumption_report_context().await;
    ctx.persistence
        .store_commits_inline
        .store(true, Ordering::SeqCst);
    *ctx.persistence
        .fail_next_flush
        .lock()
        .expect("recording persistence mutex") = Some(PersistenceErrorKind::Fatal);

    let error = ctx
        .manager
        .reconcile_asset_lock_submit_result::<()>(
            Err(already_consumed_error(ctx.out_point)),
            &ctx.out_point,
            &ctx.proof,
            None,
        )
        .await
        .expect_err("post-commit flush rejection must surface");
    assert!(matches!(error, PlatformWalletError::Persistence(_)));

    let wm = ctx.wallet_manager.read().await;
    let lock = wm
        .get_wallet_info(&ctx.wallet_id)
        .expect("wallet")
        .tracked_asset_locks
        .get(&ctx.out_point)
        .expect("tracked lock");
    assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
}
#[test]
fn should_preserve_archive_shield_when_the_surplus_destination_changes() {
    let pv = PlatformVersion::latest();
    let proof = PlatformWallet::fallback_proof();
    let quote = |surplus| PlatformWallet::solve_lock(220_112_000, 2, &proof, surplus, pv).unwrap();
    let original = quote(None);
    for address in [
        PlatformAddress::P2pqkh([3; 32]),
        PlatformAddress::P2pqkh([4; 32]),
    ] {
        let resumed = quote(Some(address));
        assert_eq!(resumed.output, None);
        assert_eq!(
            (resumed.amount, resumed.fee),
            (original.amount, original.fee)
        );
    }
}

mod paid_shield_activity {
    use std::collections::BTreeMap;

    use super::*;
    use crate::changeset::PersistenceCapabilities;
    use crate::test_support::{fixtures, persisters::RecordingPersister};
    use crate::wallet::shielded::{
        activity::{ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection},
        store::{ShieldedStore, SubwalletId},
        tip_payment_tests::output_with_memo,
        viewing_key_bind_tests::{coordinator_at, platform_wallet_with, temp_dir, BIND_SEED},
        ShieldedActivityEntry,
    };

    const SHIELDED: u64 = 9_835_860_000;

    /// Bind `accounts` of one wallet, record a funding of `recipient` whose output is encrypted to
    /// account `payer`'s outgoing viewing key, and return each account's activity.
    async fn recorded_after_funding(
        tag: &str,
        accounts: &[u32],
        payer: u32,
        recipient: grovedb_commitment_tree::PaymentAddress,
    ) -> BTreeMap<u32, Vec<ShieldedActivityEntry>> {
        let persister =
            RecordingPersister::new().attesting(PersistenceCapabilities::SHIELDED_FVK_RESTART);
        let wallet = platform_wallet_with(Arc::new(persister)).await;
        let coordinator = coordinator_at(&temp_dir(tag));
        wallet
            .bind_shielded(&BIND_SEED, accounts, &coordinator)
            .await
            .unwrap();
        // The funding builder encrypts the output to the payer's outgoing viewing key whatever
        // address it pays, so the payer can always recover it.
        let payer = fixtures::orchard_keys(&BIND_SEED, payer);
        let action = output_with_memo(
            recipient,
            Some(payer.outgoing_viewing_key.clone()),
            SHIELDED,
            [0; 36],
        );
        wallet
            .record_shield_from_asset_lock_activity(&coordinator, &[action], SHIELDED)
            .await;
        let store = coordinator.store().read().await;
        accounts
            .iter()
            .map(|&account| {
                let id = SubwalletId::new(wallet.wallet_id(), account);
                (account, store.get_activity(id, 0, usize::MAX).unwrap())
            })
            .collect()
    }

    #[tokio::test]
    async fn should_record_a_funding_paid_to_another_wallet_as_the_payers_send() {
        let other_wallet = fixtures::orchard_keys(&[0x99; 64], 0).default_address;
        let rows =
            &recorded_after_funding("funding_to_another_wallet", &[0], 0, other_wallet).await[&0];

        assert_eq!(rows.len(), 1, "one row, and no receipt: {rows:?}");
        let row = &rows[0];
        assert_eq!(row.kind, ShieldedActivityKind::Sent);
        assert_eq!(row.direction, ShieldedDirection::Out);
        assert_eq!(
            row.counterparty.as_deref(),
            Some(&other_wallet.to_raw_address_bytes()[..])
        );
        assert_eq!(row.amount, SHIELDED);
        assert_eq!(row.status, ShieldedActivityStatus::Confirmed);
    }

    #[tokio::test]
    async fn should_record_a_funding_of_the_wallets_own_address_as_coming_in() {
        let own = fixtures::orchard_keys(&BIND_SEED, 0).default_address;
        let rows = &recorded_after_funding("funding_to_own_address", &[0], 0, own).await[&0];

        assert_eq!(rows.len(), 1, "{rows:?}");
        let row = &rows[0];
        assert_eq!(row.kind, ShieldedActivityKind::ShieldFromAssetLock);
        assert_eq!(row.direction, ShieldedDirection::In);
        assert_eq!(row.counterparty, None);
        assert_eq!(row.amount, SHIELDED);
    }

    /// An account whose incoming viewing key sees the output owns the funding, even when another
    /// account's outgoing viewing key recovers it and comes first.
    #[tokio::test]
    async fn should_record_a_funding_of_another_own_account_on_that_account_alone() {
        let second = fixtures::orchard_keys(&BIND_SEED, 1).default_address;
        let rows = recorded_after_funding("funding_to_second_account", &[0, 1], 0, second).await;

        assert_eq!(rows[&0], vec![], "no send from the first account");
        assert_eq!(rows[&1].len(), 1, "{:?}", rows[&1]);
        let row = &rows[&1][0];
        assert_eq!(row.kind, ShieldedActivityKind::ShieldFromAssetLock);
        assert_eq!(row.direction, ShieldedDirection::In);
        assert_eq!(row.amount, SHIELDED);
    }
}
