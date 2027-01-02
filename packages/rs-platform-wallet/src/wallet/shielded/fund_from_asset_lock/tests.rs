use dashcore::OutPoint;
use dpp::{
    asset_lock::StoredAssetLockInfo,
    consensus::basic::identity::IdentityAssetLockTransactionOutPointAlreadyConsumedError,
    identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof,
};
use tokio::sync::{Notify, RwLock};

use super::*;
use crate::{
    error::PaymentDelivery,
    test_support::AlwaysRejectedBroadcaster,
    wallet::asset_lock::{
        manager::AssetLockManager,
        tracked::{AssetLockStatus, TrackedAssetLock},
        AssetLockOperationContext, AssetLockOperationRegistration,
    },
};

use crate::test_support::prelude::*;
use crate::test_support::{orchard_address_fixture, WalletSigner};
use crate::wallet::shielded::CachedOrchardProver;
use dpp::shielded::builder::build_shield_from_asset_lock_transition;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::Wallet;
use key_wallet::Seed;

use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Mutex,
};

#[tokio::test]
async fn should_reprove_after_activation_and_a_change_of_lock_proof() {
    use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
    use dpp::tests::fixtures::{
        instant_asset_lock_is_lock_fixture, instant_asset_lock_proof_transaction_fixture,
    };
    let tx = instant_asset_lock_proof_transaction_fixture(None, None);
    let instant = AssetLockProof::Instant(InstantAssetLockProof::new(
        instant_asset_lock_is_lock_fixture(tx.txid()),
        tx,
        0,
    ));
    let out_point = out_point_from_proof(&instant);
    let chain = AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: 65536,
        out_point,
    });
    let value = 5_000_000_000;
    let closed = PlatformVersion::get(15).unwrap();
    let open = PlatformVersion::latest();
    let calls = AtomicUsize::new(0);
    let prove = |point, amount, pv: &'static PlatformVersion| {
        calls.fetch_add(1, Ordering::SeqCst);
        AbortOnDropHandle::new(tokio::task::spawn_blocking(move || {
            ProvedShieldFromAssetLockBundle::prove(
                &orchard_address_fixture(0x61),
                amount,
                point,
                &&CachedOrchardProver::new(),
                [0; 36],
                None,
                0,
                pv,
            )
        }))
    };
    let mut bundles = PricedBundles {
        lock_value: value,
        dummy_outputs: 0,
        wallet_drain: false,
        confirmed_minimum: None,
        surplus_output: None,
        fresh_lock: false,
        prove,
        begun: None,
        ready: None,
        path: DerivationPath::master(),
        signer: &(),
    };
    for (proof, version, expected_calls) in [
        (&instant, closed, 1),
        (&instant, closed, 1),
        (&instant, open, 2),
        (&chain, open, 3),
        (&chain, open, 3),
    ] {
        let ReadyBundle { bundle, quote } = bundles.ready_for(proof, version).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), expected_calls);
        assert_eq!(quote.amount + quote.fee, value);
        assert!(bundle.is_bound_to(proof, version).unwrap());
        if version.protocol_version == open.protocol_version {
            assert_eq!(
                quote.fee,
                lock_quote(164_140_000, proof, 2, quote.amount, None, open)
                    .unwrap()
                    .fee
            );
        }
    }
}

/// The place that signs holds the shield to what the user confirmed, and a lock that is final to what
/// it can still pay where prices rose since. Neither moves with the fillers or the surplus address
/// of the call.
#[test]
fn should_hold_a_shield_to_the_confirmed_minimum_as_far_as_its_lock_can_pay_it() {
    use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
    use dpp::tests::fixtures::{
        instant_asset_lock_is_lock_fixture, instant_asset_lock_proof_transaction_fixture,
    };
    const LOCK: Credits = 5_000_000_000;
    let tx = instant_asset_lock_proof_transaction_fixture(None, None);
    let instant = AssetLockProof::Instant(InstantAssetLockProof::new(
        instant_asset_lock_is_lock_fixture(tx.txid()),
        tx,
        0,
    ));
    let chain = AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: 65536,
        out_point: out_point_from_proof(&instant),
    });
    let signer = WalletSigner::for_wallet(
        Wallet::from_seed(
            Seed::new([7; 64]),
            Network::Testnet,
            WalletAccountCreationOptions::None,
        )
        .unwrap(),
    );
    let version = PlatformVersion::latest();
    let previewed =
        PlatformWallet::solve_lock(LOCK, 2, &PlatformWallet::fallback_proof(), None, version)
            .unwrap()
            .amount;
    for surplus_output in [None, Some(PlatformAddress::P2pqkh([7; 32]))] {
        for (dummy_outputs, pays_enough) in [(0, true), (1, true), (2, false), (9, false)] {
            for confirmed_minimum in [None, Some(previewed), Some(previewed + 1_000_000_000)] {
                let bundles = PricedBundles {
                    lock_value: LOCK,
                    dummy_outputs,
                    wallet_drain: false,
                    confirmed_minimum,
                    surplus_output,
                    fresh_lock: false,
                    prove: |_: OutPoint,
                            _: Credits,
                            _: &'static PlatformVersion|
                     -> AbortOnDropHandle<
                        Result<ProvedShieldFromAssetLockBundle, ProtocolError>,
                    > { unreachable!("nothing is proved") },
                    begun: None,
                    ready: None,
                    path: DerivationPath::master(),
                    signer: &signer,
                };
                for (proof, passes) in [
                    (&chain, confirmed_minimum.is_none() || pays_enough),
                    (&instant, confirmed_minimum.is_none()),
                ] {
                    let checked = bundles.check_confirmed_minimum(proof, version);
                    assert_eq!(checked.is_ok(), passes, "{dummy_outputs} fillers");
                    if let Err(error) = checked {
                        let error = error.to_string();
                        assert!(
                            error.contains(&format!("less than the {previewed} "))
                                && error.contains("A resume with no fillers pays that much"),
                            "{error}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn should_maximize_the_shield_across_each_wire_boundary() {
    let pv = PlatformVersion::latest();
    let flat = PlatformWallet::shield_from_asset_lock_pool_fee(2, pv).unwrap();
    let chain = PlatformWallet::fallback_proof();
    for surplus in [None, Some(PlatformAddress::P2pqkh([7; 32]))] {
        let fee = |x| lock_quote(flat, &chain, 2, x, None, pv).unwrap().fee;
        for boundary in [251, 65536, 1u64 << 32] {
            let first = boundary + fee(boundary);
            let last = boundary - 1 + fee(boundary - 1);
            for value in [last - 1, last, last + 1, first - 1, first, first + 1] {
                let LockQuote {
                    amount, fee: paid, ..
                } = PlatformWallet::solve_lock(value, 2, &chain, surplus, pv).unwrap();
                assert!(amount + fee(amount) <= value);
                assert!(amount + 1 + fee(amount + 1) > value);
                assert_eq!(paid, value - amount);
                if value == first - 1 {
                    assert_eq!(amount, boundary - 1);
                    assert!(value - fee(amount) >= boundary);
                    assert_eq!(value - fee(value - fee(amount)), boundary - 1);
                }
            }
        }
    }
}

#[test]
fn should_reserve_a_positive_shield_at_every_chain_height() {
    let pv = PlatformVersion::latest();
    let flat = PlatformWallet::shield_from_asset_lock_pool_fee(2, pv).unwrap();
    assert_eq!(flat, 164_140_000);
    let fee = PlatformWallet::lock_floor_fee(2, None, pv).unwrap();
    let chain = |height| {
        AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: height,
            out_point: OutPoint::from([0; 36]),
        })
    };
    let low = chain(65535);
    let high = chain(65536);
    let one = |proof| lock_quote(flat, proof, 2, 1, None, pv).unwrap().fee;
    assert_eq!(one(&high) - one(&low), 13_500);
    assert_eq!(fee, one(&high));
    let solve = |value, proof| PlatformWallet::solve_lock(value, 2, proof, None, pv);
    let short = drain_lock_floor(None, one(&low)) * CREDITS_PER_DUFF;
    assert_eq!(short, 220_098_000);
    assert_eq!(solve(short, &low).unwrap().amount, 250);
    assert!(solve(short, &high).is_err());
    for (proof, expected, residual) in [(&low, 1000, 0), (&high, 250, 750)] {
        let quote = solve(220_112_000, proof).unwrap();
        let LockQuote {
            amount, fee: paid, ..
        } = quote;
        let signed = build_shield_from_asset_lock_transition(
            &orchard_address_fixture(0x61),
            amount,
            proof.clone(),
            &[1; 32],
            &&CachedOrchardProver::new(),
            [0; 36],
            None,
            None,
            0,
            pv,
        )
        .unwrap();
        assert_eq!(quote.tx_bytes, Some(8292));
        quote.verify_length(&signed).unwrap();
        let stale = LockQuote {
            tx_bytes: Some(8290),
            ..quote
        };
        assert!(matches!(
            stale.verify_length(&signed),
            Err(ProtocolError::ShieldedBuildError(_))
        ));
        let actual = lock_quote(flat, proof, 2, amount, None, pv).unwrap().fee;
        assert_eq!(amount, expected);
        assert_eq!(actual - flat, 8292 * 6750);
        assert_eq!(actual + residual, paid);
        assert_eq!(amount + paid, 220_112_000);
    }
    assert!(solve(220_111_000, &high).is_err());
    assert_eq!(drain_lock_floor(None, fee), 220_112);
}

#[test]
fn should_keep_the_higher_of_the_caller_minimum_and_the_pool_floor() {
    assert_eq!(super::drain_lock_floor(None, 5_000_000), 5_001);
    assert_eq!(super::drain_lock_floor(Some(1), 5_000_000), 5_001);
    assert_eq!(super::drain_lock_floor(Some(5_001), 5_000_000), 5_001);
    assert_eq!(super::drain_lock_floor(Some(250_000), 5_000_000), 250_000);
}

#[test]
fn should_keep_the_requested_batch_and_move_an_instant_proof_that_cannot_carry_it() {
    use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
    use dpp::tests::fixtures::{
        instant_asset_lock_is_lock_fixture,
        instant_asset_lock_proof_transaction_fixture_with_inputs,
    };

    let version = PlatformVersion::get(15).unwrap();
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

    let value = 5_000_000_000;
    let instant_proof = instant(2);
    let solve = |proof, pv| PlatformWallet::solve_lock(value, 2, proof, None, pv).unwrap();
    let old = solve(&instant_proof, PlatformVersion::get(15).unwrap()).amount;
    let initial = solve(&instant_proof, PlatformVersion::latest()).amount;
    let LockQuote {
        amount: retry,
        fee: paid,
        ..
    } = solve(&chain, PlatformVersion::latest());
    assert!(initial < retry && retry < old);
    assert_eq!(value - retry, paid);
    assert_eq!(
        paid,
        lock_quote(
            164_140_000,
            &chain,
            2,
            retry,
            None,
            PlatformVersion::latest()
        )
        .unwrap()
        .fee
    );

    let cannot = |dummy_outputs, proof: &AssetLockProof| {
        instant_proof_cannot_carry_batch(dummy_outputs, proof, version)
    };
    assert!(!cannot(full_batch, &chain));
    assert!(!cannot(full_batch, &instant(1)));
    assert!(cannot(full_batch, &instant(7)));
    assert!(!cannot(2, &instant(7)));
    assert!(cannot(0, &instant(100)));
    assert!(cannot(full_batch, &instant(100)));
    assert_eq!(shield_from_asset_lock_num_actions(full_batch), 6);

    assert!(!instant_proof_cannot_carry_batch(
        15,
        &instant(100),
        PlatformVersion::latest()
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
    assert_matches!(
        resume_recipient(out_point, &AssetLockStatus::ChainLocked, Some(recorded.to_raw_bytes()), other),
        Err(PlatformWalletError::AssetLockRecipientMismatch {
            out_point: o,
            recorded: r,
            requested: q,
        }) if o == out_point && r == recorded.to_raw_bytes() && q == other.to_raw_bytes());
    assert_matches!(
        resume_recipient(
            out_point,
            &AssetLockStatus::ChainLocked,
            Some([0xff; SHIELDED_RECIPIENT_SIZE]),
            other
        ),
        Err(PlatformWalletError::AssetLockRecipientMismatch { .. })
    );
}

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
    .unwrap_err();
    assert_matches!(error, PlatformWalletError::AssetLockAlreadyConsumed(o) if o == out_point);
    assert_eq!(error.held_asset_lock(), None);
}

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
    .unwrap_err();
    assert_matches!(
        unknown.dispatched_source(),
        PlatformWalletError::AssetLockRecipientMismatch { .. }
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
    .unwrap_err();
    assert_eq!(resumable.held_asset_lock(), Some(out_point));
}

#[test]
fn validate_rejects_empty_recipients() {
    let v: Vec<(u8, Option<Credits>)> = Vec::new();
    let err = validate_shielded_recipients(&v).unwrap_err();
    assert!(format!("{err}").contains("at least one recipient"));
}

#[test]
fn validate_rejects_multi_recipient_for_now() {
    let v: Vec<(u8, Option<Credits>)> = vec![(1, None), (2, Some(100))];
    let err = validate_shielded_recipients(&v).unwrap_err();
    let msg = format!("{err}");
    assert!(
        msg.contains("exactly one recipient"),
        "unexpected error: {msg}"
    );
}

#[test]
fn validate_rejects_explicit_some_for_now() {
    let v: Vec<(u8, Option<Credits>)> = vec![(0, Some(500_000))];
    let err = validate_shielded_recipients(&v).unwrap_err();
    let msg = format!("{err}");
    assert!(
        msg.contains("currently ignores explicit recipient credits"),
        "unexpected error: {msg}"
    );
}

#[test]
fn validate_accepts_single_none_recipient() {
    let v: Vec<(u8, Option<Credits>)> = vec![(0, None)];
    validate_shielded_recipients(&v).unwrap();
}

#[derive(Default)]
struct RecordingPersistence {
    stored: Mutex<Vec<PlatformWalletChangeSet>>,
    fail_next_store: AtomicBool,
    omit_reconciliation_capabilities: AtomicBool,
    use_full_wallet_restore: AtomicBool,
    wallet_drain: AtomicBool,
}

impl PlatformWalletPersistence for RecordingPersistence {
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
        self.stored.lock().unwrap().push(changeset);
        Ok(())
    }

    noop_persistence!(load);
}

struct ConsumptionReportContext {
    sdk: dash_sdk::Sdk,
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
    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let persistence = Arc::new(RecordingPersistence::default());
    let sdk = mock_testnet();
    let manager = AssetLockManager::new(
        Arc::new(sdk.clone()),
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysRejectedBroadcaster),
        WalletPersister::new(wallet_id, Arc::<RecordingPersistence>::clone(&persistence)),
        Arc::clone(&generation),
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
        .unwrap();
    let out_point = OutPoint::new(transaction.txid(), 0);
    let proof = AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: 42,
        out_point,
    });
    {
        let mut wm = wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                identity_recipient: None,
                platform_address_recipients: None,
                operation_id: None,
                shielded_recipient: None,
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
        sdk,
        manager,
        wallet_manager,
        wallet_id,
        out_point,
        proof,
        persistence,
    }
}

pub(super) fn already_consumed_error(out_point: OutPoint) -> dash_sdk::Error {
    dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
        IdentityAssetLockTransactionOutPointAlreadyConsumedError::new(
            out_point.txid,
            out_point.vout as usize,
        )
        .into(),
    )))
}

const DRAIN_OPERATION_ID: [u8; 16] = [0x33; 16];

async fn drain_report_context() -> (
    ConsumptionReportContext,
    Arc<AssetLockOperationContext>,
    AssetLockOperationRegistration,
) {
    let ctx = consumption_report_context().await;
    ctx.persistence.wallet_drain.store(true, Ordering::SeqCst);
    ctx.wallet_manager
        .write()
        .await
        .info_mut(&ctx.wallet_id)
        .tracked_asset_locks
        .get_mut(&ctx.out_point)
        .unwrap()
        .operation_id = Some(DRAIN_OPERATION_ID);
    let operation = Arc::new(AssetLockOperationContext::new(DRAIN_OPERATION_ID));
    operation.set(AssetLockOperationState::Pending, Some(ctx.out_point));
    let registration = ctx
        .manager
        .register_wallet_drain_operation(operation.clone());
    (ctx, operation, registration)
}

/// Have Platform prove `state` for the lock; a read given no answer fails.
async fn prove_lock_state(ctx: &ConsumptionReportContext, state: StoredAssetLockInfo) {
    ctx.sdk
        .clone()
        .mock()
        .expect_fetch(ctx.out_point, Some(state))
        .await
        .unwrap();
}

async fn live_lock(ctx: &ConsumptionReportContext) -> TrackedAssetLock {
    ctx.wallet_manager
        .read()
        .await
        .info(&ctx.wallet_id)
        .tracked_asset_locks
        .get(&ctx.out_point)
        .unwrap()
        .clone()
}

fn persisted_statuses(ctx: &ConsumptionReportContext) -> Vec<AssetLockStatus> {
    ctx.persistence
        .stored
        .lock()
        .unwrap()
        .iter()
        .filter_map(|cs| cs.asset_locks.as_ref())
        .filter_map(|asset_locks| asset_locks.asset_locks.get(&ctx.out_point))
        .map(|entry| entry.status.clone())
        .collect()
}

#[tokio::test]
async fn should_complete_a_drain_on_an_already_consumed_report_only_when_platform_proves_it() {
    let (ctx, operation, _registration) = drain_report_context().await;
    prove_lock_state(&ctx, StoredAssetLockInfo::FullyConsumed).await;

    settle_already_consumed(&ctx).await.unwrap();

    let lock = live_lock(&ctx).await;
    assert_eq!(lock.status, AssetLockStatus::DrainCompleted);
    assert!(lock.proof.is_none());
    assert_eq!(
        persisted_statuses(&ctx),
        vec![AssetLockStatus::DrainCompleted]
    );
    assert_eq!(
        operation.snapshot().state,
        AssetLockOperationState::Completed
    );
    assert_eq!(operation.snapshot().out_point, Some(ctx.out_point));
}

#[tokio::test]
async fn should_keep_a_drain_pending_on_an_unproved_already_consumed_report() {
    for proved in [None, Some(StoredAssetLockInfo::NotPresent)] {
        let (ctx, operation, _registration) = drain_report_context().await;
        if let Some(state) = proved {
            prove_lock_state(&ctx, state).await;
        }

        let error = settle_already_consumed(&ctx).await.unwrap_err();

        assert_matches!(
            error,
            PlatformWalletError::TransactionBroadcastUnconfirmed(_)
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
        let lock = live_lock(&ctx).await;
        assert_eq!(lock.status, AssetLockStatus::ChainLocked);
        assert_eq!(lock.proof, Some(ctx.proof.clone()));
        assert!(persisted_statuses(&ctx).is_empty());
        assert_eq!(operation.snapshot().state, AssetLockOperationState::Pending);
        assert_eq!(operation.snapshot().out_point, Some(ctx.out_point));
    }
}

async fn settle_already_consumed(ctx: &ConsumptionReportContext) -> WalletResult<()> {
    ctx.manager
        .settle_reported_drain_consumption(&ctx.out_point, DRAIN_OPERATION_ID)
        .await
}

#[tokio::test]
async fn should_keep_a_drain_pending_when_its_proved_completion_is_not_stored() {
    let (ctx, operation, _registration) = drain_report_context().await;
    prove_lock_state(&ctx, StoredAssetLockInfo::FullyConsumed).await;
    let settle = settle_already_consumed;

    ctx.persistence
        .fail_next_store
        .store(true, Ordering::SeqCst);
    assert_matches!(settle(&ctx).await, Err(PlatformWalletError::Persistence(_)));
    assert_eq!(live_lock(&ctx).await.status, AssetLockStatus::ChainLocked);
    assert!(persisted_statuses(&ctx).is_empty());
    assert_eq!(operation.snapshot().state, AssetLockOperationState::Pending);

    settle(&ctx).await.unwrap();
    assert_eq!(
        live_lock(&ctx).await.status,
        AssetLockStatus::DrainCompleted
    );
    assert_eq!(
        operation.snapshot().state,
        AssetLockOperationState::Completed
    );
}

#[tokio::test]
async fn complete_wallet_drain_is_idempotent_and_refuses_a_foreign_operation_id() {
    let (ctx, _operation, _registration) = drain_report_context().await;
    assert_matches!(
        ctx.manager
            .complete_wallet_drain(ctx.out_point, [0x44; 16])
            .await,
        Err(PlatformWalletError::AssetLockNotTracked(_))
    );
    assert_eq!(live_lock(&ctx).await.status, AssetLockStatus::ChainLocked);
    ctx.manager
        .complete_wallet_drain(ctx.out_point, DRAIN_OPERATION_ID)
        .await
        .unwrap();
    assert_eq!(
        persisted_statuses(&ctx),
        vec![AssetLockStatus::DrainCompleted]
    );
    ctx.manager
        .complete_wallet_drain(ctx.out_point, DRAIN_OPERATION_ID)
        .await
        .unwrap();
    assert_eq!(
        persisted_statuses(&ctx),
        vec![AssetLockStatus::DrainCompleted]
    );

    let (ctx, _operation, _registration) = drain_report_context().await;
    ctx.persistence.wallet_drain.store(false, Ordering::SeqCst);
    assert_matches!(
        ctx.manager
            .complete_wallet_drain(ctx.out_point, DRAIN_OPERATION_ID)
            .await,
        Err(PlatformWalletError::Persistence(_))
    );
    assert_eq!(live_lock(&ctx).await.status, AssetLockStatus::ChainLocked);
    assert!(persisted_statuses(&ctx).is_empty());
}

#[tokio::test]
async fn drain_completed_never_regresses() {
    let (ctx, _operation, _registration) = drain_report_context().await;
    ctx.manager
        .complete_wallet_drain(ctx.out_point, DRAIN_OPERATION_ID)
        .await
        .unwrap();
    assert_matches!(
        ctx.manager
            .advance_asset_lock_status(
                &ctx.out_point,
                AssetLockStatus::ChainLocked,
                Some(ctx.proof.clone()),
            )
            .await,
        Err(PlatformWalletError::AssetLockAlreadyConsumed(_))
    );
    assert_matches!(
        ctx.manager.consume_asset_lock(&ctx.out_point).await,
        Err(PlatformWalletError::Persistence(_))
    );
    assert_matches!(
        ctx.manager
            .resume_asset_lock(&ctx.out_point, Some(Duration::from_secs(1)))
            .await,
        Err(PlatformWalletError::AssetLockAlreadyConsumed(_))
    );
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

#[tokio::test]
async fn should_hold_the_resumable_lock_when_the_initial_proof_fails() {
    let ctx = consumption_report_context().await;
    let error = ctx
        .manager
        .with_funded_lock(Some(ctx.out_point), async {
            join_initial_proof(failing_proof(), true).await.map(|_| ())
        })
        .await
        .unwrap_err();
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::LockHeld(ctx.out_point)
    );
}

#[tokio::test]
async fn should_name_no_lock_when_the_initial_proof_fails_on_a_consumed_lock() {
    let ctx = consumption_report_context().await;
    ctx.wallet_manager
        .write()
        .await
        .info_mut(&ctx.wallet_id)
        .tracked_asset_locks
        .get_mut(&ctx.out_point)
        .unwrap()
        .status = AssetLockStatus::Consumed;
    let error = ctx
        .manager
        .with_funded_lock(Some(ctx.out_point), async {
            join_initial_proof(failing_proof(), true).await.map(|_| ())
        })
        .await
        .unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
}

#[tokio::test]
async fn should_name_no_lock_when_the_initial_proof_of_a_resumed_lock_fails() {
    let ctx = consumption_report_context().await;
    let error = ctx
        .manager
        .with_funded_lock(Some(ctx.out_point), async {
            join_initial_proof(failing_proof(), false).await.map(|_| ())
        })
        .await
        .unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
}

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
        .unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
}

#[tokio::test]
async fn should_release_a_speculative_read_queued_behind_resolution() {
    let lock = RwLock::new(());
    let held = lock.write().await;
    let speculate = async {
        let _read = lock.read().await;
        Some(())
    };
    let resolve = async move { drop(held) };

    let ((), speculative) = resolve_while_speculating(resolve, speculate).await;

    assert!(speculative.is_none());
    let _write = tokio::time::timeout(Duration::from_secs(5), lock.write())
        .await
        .unwrap();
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
    let resolve = async move { started_rx.await.is_ok() };

    let (resolved, speculative) = resolve_while_speculating(resolve, speculate).await;

    assert!(resolved);
    let proving = speculative.unwrap();
    assert!(!proving.is_finished());
    release_tx.send(()).unwrap();
    assert_eq!(proving.await.unwrap(), Ok(7));
}

#[tokio::test]
async fn should_keep_resolving_after_speculation_gives_up() {
    let speculate = async { None::<()> };
    let resolve = async { 1 };

    let (resolution, speculative) = resolve_while_speculating(resolve, speculate).await;

    assert_eq!(resolution, 1);
    assert!(speculative.is_none());
}

#[tokio::test]
async fn successful_submit_result_passes_through_without_mutation() {
    let ctx = consumption_report_context().await;
    let stored_before = ctx.persistence.stored.lock().unwrap().len();

    let value = ctx
        .manager
        .reconcile_asset_lock_submit_result(
            Ok::<_, dash_sdk::Error>(42u64),
            &ctx.out_point,
            &ctx.proof,
            None,
        )
        .await
        .unwrap();
    assert_eq!(value, 42);

    let wm = ctx.wallet_manager.read().await;
    let lock = wm
        .info(&ctx.wallet_id)
        .tracked_asset_locks
        .get(&ctx.out_point)
        .unwrap();
    assert_eq!(lock.status, AssetLockStatus::ChainLocked);
    assert_eq!(lock.proof, Some(ctx.proof));
    assert_eq!(ctx.persistence.stored.lock().unwrap().len(), stored_before);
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
            .unwrap_err();
        assert_matches!(
            error,
            PlatformWalletError::AssetLockAlreadyConsumed(actual)
                if actual == ctx.out_point);
        let wm = ctx.wallet_manager.read().await;
        let lock = wm
            .info(&ctx.wallet_id)
            .tracked_asset_locks
            .get(&ctx.out_point)
            .unwrap();
        assert_eq!(lock.funding_type, funding_type);
        assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
    }
}

#[tokio::test]
async fn should_keep_a_consumed_lock_consumed_when_a_late_consumed_report_arrives() {
    let ctx = consumption_report_context().await;
    ctx.manager
        .consume_asset_lock(&ctx.out_point)
        .await
        .unwrap();

    let error = ctx
        .manager
        .reconcile_asset_lock_submit_result::<()>(
            Err(already_consumed_error(ctx.out_point)),
            &ctx.out_point,
            &ctx.proof,
            None,
        )
        .await
        .unwrap_err();
    assert_matches!(
            error,
            PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == ctx.out_point);

    let wm = ctx.wallet_manager.read().await;
    let lock = wm
        .info(&ctx.wallet_id)
        .tracked_asset_locks
        .get(&ctx.out_point)
        .unwrap();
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
        .unwrap_err();
    assert_matches!(
        error,
        PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == ctx.out_point);

    let wm = ctx.wallet_manager.read().await;
    let lock = wm
        .info(&ctx.wallet_id)
        .tracked_asset_locks
        .get(&ctx.out_point)
        .unwrap();
    assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
    assert_matches!(lock.proof, Some(AssetLockProof::Chain(_)));
    drop(wm);

    let persisted_status = ctx
        .persistence
        .stored
        .lock()
        .unwrap()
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
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::Persistence(_));

    let wm = ctx.wallet_manager.read().await;
    let lock = wm
        .info(&ctx.wallet_id)
        .tracked_asset_locks
        .get(&ctx.out_point)
        .unwrap();
    assert_eq!(lock.status, AssetLockStatus::ChainLocked);
    assert_eq!(lock.proof, Some(ctx.proof));
    assert!(ctx.persistence.stored.lock().unwrap().is_empty());
}

#[tokio::test]
async fn unrelated_or_mismatched_errors_do_not_mutate_asset_lock() {
    let ctx = consumption_report_context().await;
    let stored_before = ctx.persistence.stored.lock().unwrap().len();

    for error in [
        dash_sdk::Error::Generic("unrelated".to_string()),
        already_consumed_error(OutPoint::new(ctx.out_point.txid, ctx.out_point.vout + 1)),
    ] {
        let mapped = ctx
            .manager
            .reconcile_asset_lock_submit_result::<()>(Err(error), &ctx.out_point, &ctx.proof, None)
            .await
            .unwrap_err();
        assert_matches!(mapped, PlatformWalletError::Sdk(_));
    }

    let wm = ctx.wallet_manager.read().await;
    let lock = wm
        .info(&ctx.wallet_id)
        .tracked_asset_locks
        .get(&ctx.out_point)
        .unwrap();
    assert_eq!(lock.status, AssetLockStatus::ChainLocked);
    assert_eq!(lock.proof, Some(ctx.proof));
    assert_eq!(ctx.persistence.stored.lock().unwrap().len(), stored_before);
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
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::Persistence(_));

    let wm = ctx.wallet_manager.read().await;
    let lock = wm
        .info(&ctx.wallet_id)
        .tracked_asset_locks
        .get(&ctx.out_point)
        .unwrap();
    assert_eq!(lock.status, AssetLockStatus::ChainLocked);
    assert_eq!(lock.proof, Some(ctx.proof));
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
    use super::*;
    use crate::changeset::PersistenceCapabilities;
    use crate::test_support::persisters::RecordingPersister;
    use crate::wallet::shielded::{
        activity::{ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection},
        operations::stage_paid_shield_row,
        store::{ShieldedStore, SubwalletId},
        tip_payment_tests::output_with_memo,
        viewing_key_bind_tests::{coordinator_at, platform_wallet_with, temp_dir, BIND_SEED},
        ShieldedActivityEntry,
    };

    const SHIELDED: u64 = 9_835_860_000;

    /// Bind `accounts` of one wallet, stage the row of a funding of `recipient` in the list of the
    /// account the funding is of, and return each account's activity.
    async fn staged_for_a_funding(
        tag: &str,
        accounts: &[u32],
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
        let (payer, keys) = wallet
            .account_shielding_to(&OrchardAddress::from(recipient))
            .await
            .unwrap();
        // The funding builder encrypts the output to the payer's outgoing viewing key whatever
        // address it pays, so the payer can always recover it.
        let action = output_with_memo(
            recipient,
            Some(keys.outgoing_viewing_key.clone()),
            SHIELDED,
            [0; 36],
        );
        let id = SubwalletId::new(wallet.wallet_id(), payer);
        stage_paid_shield_row(
            coordinator.store(),
            id,
            &keys,
            SHIELDED,
            &fixtures::asset_lock_shield(
                OutPoint::null(),
                42,
                vec![action],
                SHIELDED,
                PlatformVersion::latest().protocol_version,
            ),
        )
        .await
        .unwrap()
        .expect("a row");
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
        let rows = staged_for_a_funding("funding_to_another_wallet", &[0, 1], other_wallet).await;
        assert_eq!(rows[&1], vec![], "the lowest account pays");
        let rows = &rows[&0];

        assert_eq!(rows.len(), 1, "one row, and no receipt: {rows:?}");
        let row = &rows[0];
        assert_eq!(row.kind, ShieldedActivityKind::Sent);
        assert_eq!(row.direction, ShieldedDirection::Out);
        assert_eq!(
            row.counterparty.as_deref(),
            Some(&other_wallet.to_raw_address_bytes()[..])
        );
        assert_eq!(row.amount, SHIELDED);
        assert_eq!(row.fee, None);
        assert_eq!(row.status, ShieldedActivityStatus::Pending);
    }

    #[tokio::test]
    async fn should_record_a_funding_of_the_wallets_own_address_as_coming_in() {
        let own = fixtures::orchard_keys(&BIND_SEED, 0).default_address;
        let rows = &staged_for_a_funding("funding_to_own_address", &[0], own).await[&0];

        assert_eq!(rows.len(), 1, "{rows:?}");
        let row = &rows[0];
        assert_eq!(row.kind, ShieldedActivityKind::ShieldFromAssetLock);
        assert_eq!(row.direction, ShieldedDirection::In);
        assert_eq!(row.counterparty, None);
        assert_eq!(row.amount, SHIELDED);
    }

    /// The account that is paid owns the funding, even when another one comes first.
    #[tokio::test]
    async fn should_record_a_funding_of_another_own_account_on_that_account_alone() {
        let second = fixtures::orchard_keys(&BIND_SEED, 1).default_address;
        let rows = staged_for_a_funding("funding_to_second_account", &[0, 1], second).await;

        assert_eq!(rows[&0], vec![], "no send from the first account");
        assert_eq!(rows[&1].len(), 1, "{:?}", rows[&1]);
        let row = &rows[&1][0];
        assert_eq!(row.kind, ShieldedActivityKind::ShieldFromAssetLock);
        assert_eq!(row.direction, ShieldedDirection::In);
        assert_eq!(row.amount, SHIELDED);
    }
}
