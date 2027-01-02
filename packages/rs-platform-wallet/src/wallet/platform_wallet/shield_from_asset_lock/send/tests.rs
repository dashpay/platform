//! Sending a shield paid by an asset lock, against a mock SDK and with bundles made without a
//! proof. What tells the outcome of a recorded shield has its own tests ([`super::super`]).

use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use dashcore::{InstantLock, Transaction};
use dpp::asset_lock::reduced_asset_lock_value::AssetLockValue;
use dpp::consensus::basic::identity::{
    IdentityAssetLockTransactionOutPointAlreadyConsumedError,
    InvalidAssetLockProofCoreChainHeightError, InvalidInstantAssetLockProofSignatureError,
};
use dpp::consensus::ConsensusError;
use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
use dpp::identity::state_transition::OptionallyAssetLockProved;
use dpp::shielded::SerializedAction;
use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use key_wallet::account::account_collection::PlatformPaymentAccountKey;
use key_wallet::managed_account::transaction_record::{TransactionDirection, TransactionRecord};
use key_wallet::transaction_checking::TransactionType;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::Wallet;
use key_wallet::Seed;
use tokio::time::timeout;

use super::super::super::lock_paid_attempts::{
    CORE_HEIGHT_CHECK_INTERVAL, UNANSWERED_CHAIN_LOCK_WAIT,
};
use super::*;
use crate::outbox::now;
use crate::outbox::policy::{ResumePolicy, ResumeSchedule};
use crate::outbox::record::CannotLandReason;
use crate::outbox::row::{host_outbox_store, MemoryRows};
use crate::test_support::outbox::{refuse_broadcasts_of, ScriptedReads};
use crate::test_support::persisters::RecordingPersister;
use crate::test_support::prelude::*;
use crate::test_support::scenario::WalletScenario;
use crate::test_support::{fund_test_platform_wallet, orchard_address_fixture, WalletSigner};
use crate::wallet::asset_lock::funded_lock_tests::track_lock_of;
use crate::wallet::asset_lock::orchestration::CL_FALLBACK_TIMEOUT;
use crate::wallet::asset_lock::tracked::AssetLockStatus;
use crate::wallet::asset_lock::AssetLockFunding;
use crate::wallet::platform_wallet::address_spend::fixture::HostSigner;
use crate::wallet::platform_wallet::recorded_shield::fixture::{
    activity_rows, expect_nullifiers, statuses_given, unproved_actions, SEED, SHIELDED_ACCOUNT,
};
use crate::wallet::shielded::prover::CachedOrchardProver;
use crate::wallet::shielded::viewing_key_bind_tests::coordinator_at;
use crate::wallet::shielded::{ShieldedActivityEntry, ShieldedActivityStatus};
use crate::{OperationRowStore, PlatformWalletManager};
use ShieldedActivityStatus::{Failed, Pending, Unknown};

const LOCK_DUFFS: u64 = 10_000_000;
const AMOUNT: Credits = 9_000_000_000;
/// The Core height of the ChainLock proof of the tracked lock.
const PROOF_HEIGHT: u32 = 42;
/// The Core height of the chain-locked block the transaction of the lock is seen in later.
const MINED_AT: u32 = 120;
/// The height of the block the shield executed in.
const EXECUTED_AT: u64 = 100;

/// Where the bundles of a test come from: none is proved, and each pays the wallet itself.
struct Unproved {
    /// What the shield pays over a proof at a protocol version.
    amount: fn(&AssetLockProof, &PlatformVersion) -> Credits,
    needs_a_chain_lock_proof: fn(&AssetLockProof, &PlatformVersion) -> bool,
    /// What the user confirmed that the shield pays at least.
    confirmed_minimum: Credits,
    fails_to_prove: bool,
    fails_to_sign: bool,
    /// Runs to its end while the first bundle is proved.
    while_proving: Option<BoxFuture<'static, ()>>,
    /// Runs to its end while the first transition is signed.
    while_signing: Option<BoxFuture<'static, ()>>,
    /// Every bundle made, with the amount it pays.
    made: Vec<(Vec<SerializedAction>, Credits)>,
    /// The protocol version of every signature.
    signed_at: Vec<u32>,
}

impl Default for Unproved {
    fn default() -> Self {
        Self {
            amount: |_, _| AMOUNT,
            needs_a_chain_lock_proof: |_, _| false,
            confirmed_minimum: 0,
            fails_to_prove: false,
            fails_to_sign: false,
            while_proving: None,
            while_signing: None,
            made: Vec::new(),
            signed_at: Vec::new(),
        }
    }
}

impl LockShieldBundles for Unproved {
    fn needs_a_chain_lock_proof(&self, proof: &AssetLockProof, version: &PlatformVersion) -> bool {
        (self.needs_a_chain_lock_proof)(proof, version)
    }

    fn check_confirmed_minimum(
        &self,
        proof: &AssetLockProof,
        version: &PlatformVersion,
    ) -> WalletResult<()> {
        if (self.amount)(proof, version) < self.confirmed_minimum {
            return Err(PlatformWalletError::ShieldedBuildError("too little".into()));
        }
        Ok(())
    }

    fn make_ready<'a>(
        &'a mut self,
        proof: &'a AssetLockProof,
        version: &'static PlatformVersion,
    ) -> BoxFuture<'a, WalletResult<()>> {
        Box::pin(async move {
            let amount = (self.amount)(proof, version);
            if self.made.last().is_some_and(|(_, paid)| *paid == amount) {
                return Ok(());
            }
            if let Some(meanwhile) = self.while_proving.take() {
                meanwhile.await;
            }
            if self.fails_to_prove {
                return Err(PlatformWalletError::ShieldedBuildError("no proof".into()));
            }
            self.made
                .push((unproved_actions(SHIELDED_ACCOUNT, None, amount), amount));
            Ok(())
        })
    }

    fn sign<'a>(
        &'a mut self,
        proof: &'a AssetLockProof,
        version: &'static PlatformVersion,
    ) -> BoxFuture<'a, WalletResult<SignedLockShield>> {
        Box::pin(async move {
            self.make_ready(proof, version).await?;
            if let Some(meanwhile) = self.while_signing.take() {
                meanwhile.await;
            }
            if self.fails_to_sign {
                return Err(PlatformWalletError::ShieldedBuildError("declined".into()));
            }
            self.signed_at.push(version.protocol_version);
            let (actions, amount) = self.made.last().unwrap().clone();
            let mut transition = fixtures::asset_lock_shield(
                OutPoint::null(),
                0,
                actions,
                amount,
                version.protocol_version,
            );
            // Two signatures of one bundle differ, as the real ones do.
            let signature = BinaryData::new(vec![u8::try_from(self.signed_at.len()).unwrap(); 65]);
            match &mut transition {
                StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(shield)) => {
                    shield.asset_lock_proof = proof.clone();
                    shield.signature = signature;
                }
                StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V0(shield)) => {
                    shield.asset_lock_proof = proof.clone();
                    shield.signature = signature;
                }
                other => panic!("not a shield from an asset lock: {other:?}"),
            }
            Ok(SignedLockShield { transition, amount })
        })
    }
}

/// A funded wallet with a proved lock for a shield, a bound shielded account, and the host's side
/// of a shield resumed from the lock. Platform answers no broadcast and no result wait: what is
/// sent may have been delivered.
struct Fixture {
    wallet: Arc<PlatformWallet>,
    manager: Arc<PlatformWalletManager<RecordingPersister>>,
    host: Arc<RecordingPersister>,
    rows: Arc<MemoryRows>,
    sdk: dash_sdk::Sdk,
    coordinator: Arc<NetworkShieldedCoordinator>,
    core_signer: WalletSigner,
    out_point: OutPoint,
    _dir: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Self {
        Self::over(Arc::default()).await
    }

    /// A wallet whose host already holds the operations `rows`, as after a restart. The wallet and
    /// its lock are the same every time.
    async fn over(rows: Arc<MemoryRows>) -> Self {
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock_verified_protocol_version(latest()).unwrap();
        Self::on(sdk, rows).await
    }

    async fn on(sdk: dash_sdk::Sdk, rows: Arc<MemoryRows>) -> Self {
        let host = Arc::new(
            RecordingPersister::new().attesting(
                PersistenceCapabilities::SHIELDED_FVK_RESTART
                    .union(PersistenceCapabilities::WALLET_DRAIN),
            ),
        );
        let (manager, wallet) = WalletScenario::on(sdk.clone())
            .seed(SEED)
            .persisting_to(Arc::clone(&host))
            .pending_operations(host_outbox_store(
                Arc::clone(&rows) as Arc<dyn OperationRowStore>
            ))
            .build()
            .await;
        fund_test_platform_wallet(wallet.wallet_manager(), &wallet.wallet_id(), 50_000_000).await;
        // The bundles of a test pay the accounts of this seed.
        let core_signer = WalletSigner::for_wallet(
            Wallet::from_seed(
                Seed::new(SEED),
                Network::Testnet,
                WalletAccountCreationOptions::Default,
            )
            .unwrap(),
        );
        let (out_point, _) = track_lock_of(
            &wallet,
            &core_signer,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            LOCK_DUFFS,
            AssetLockStatus::ChainLocked,
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let coordinator = coordinator_at(dir.path());
        wallet
            .bind_shielded(&SEED, &[SHIELDED_ACCOUNT], &coordinator)
            .await
            .unwrap();
        host.clear_stored();
        Self {
            wallet,
            manager,
            host,
            rows,
            sdk,
            coordinator,
            core_signer,
            out_point,
            _dir: dir,
        }
    }

    /// Shield from the lock as a resume of it does.
    async fn shield_from(
        &self,
        source: &impl OutcomeSource,
        bundles: &mut Unproved,
    ) -> WalletResult<WriteEvidence> {
        let _funding = self.wallet.shielded().funding.lock().await;
        let record = match self
            .wallet
            .settle_earlier_lock_shields(source, &self.out_point, true)
            .await?
        {
            EarlierLockShields::Executed => {
                return Ok(no_wait(AbsentWait::EarlierResultAdopted));
            }
            EarlierLockShields::LeaveIt(record) => record,
        };
        let account = match &record {
            LockShieldRecord::New(_) => Some(SHIELDED_ACCOUNT),
            LockShieldRecord::Open { shield, .. } => shield.shielded_account,
        };
        let priced_at = self.price().await?;
        let keys = self.wallet.bound_account_keys(account.unwrap()).await?;
        self.wallet
            .submit_lock_shield(
                source,
                record,
                FundedLockShield {
                    coordinator: &self.coordinator,
                    out_point: self.out_point,
                    proof: self.proof().await,
                    priced_at,
                    bundles,
                    account: account.map(|account| (account, keys)),
                    settings: None,
                    cl_wait: None,
                },
            )
            .await
    }

    async fn price(&self) -> WalletResult<PricedAt> {
        let (priced_at, _) = self
            .wallet
            .shield_lock_floor(&self.resume(), 2, None)
            .await?;
        Ok(priced_at)
    }

    fn resume(&self) -> AssetLockFunding {
        AssetLockFunding::FromExistingAssetLock {
            out_point: self.out_point,
            consume_invitation_voucher: false,
        }
    }

    async fn shield(&self, bundles: &mut Unproved) -> WalletResult<WriteEvidence> {
        self.shield_from(&ScriptedReads::left_to_the_handler(), bundles)
            .await
    }

    /// Shield and return the record of a shield that was sent, with no proof of its outcome.
    async fn sent(&self, bundles: &mut Unproved) -> PendingOperation {
        let error = self.shield(bundles).await.unwrap_err();
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
        assert_matches!(&error, PlatformWalletError::Sdk(error)
            if error.is_state_transition_result_unconfirmed(), "{error:?}");
        self.wallet.pending_operation()
    }

    /// The proof the row of the lock holds.
    async fn proof(&self) -> AssetLockProof {
        let info = self.wallet.core().read_info().await.unwrap();
        let lock = &info.tracked_asset_locks[&self.out_point];
        lock.proof.clone().expect("a proof")
    }

    async fn lock_status(&self) -> AssetLockStatus {
        let info = self.wallet.core().read_info().await.unwrap();
        info.tracked_asset_locks[&self.out_point].status.clone()
    }

    /// The statuses of the wallet's activity rows, each with its bundle's place in `bundles`.
    async fn row_statuses(&self, bundles: &Unproved) -> Vec<ShieldedActivityStatus> {
        let rows = self.activity().await;
        assert_eq!(rows.len(), bundles.made.len(), "one row each: {rows:?}");
        bundles
            .made
            .iter()
            .map(|(actions, _)| {
                rows.iter()
                    .find(|row| row.note_cmxs.contains(&actions[0].cmx))
                    .expect("the row of the bundle")
                    .status
            })
            .collect()
    }

    async fn activity(&self) -> Vec<ShieldedActivityEntry> {
        activity_rows(&self.coordinator, &self.wallet, SHIELDED_ACCOUNT).await
    }

    /// Platform proves the lock in `state` from here on, in the block [`EXECUTED_AT`].
    async fn proves_lock(&self, state: StoredAssetLockInfo) {
        let mut sdk = self.sdk.clone();
        let mut mock = sdk.mock();
        mock.remove_fetch_expectation::<StoredAssetLockInfo, _>(self.out_point)
            .await;
        mock.expect_fetch(self.out_point, Some(state))
            .await
            .unwrap();
        mock.set_response_height(EXECUTED_AT)
            .set_response_core_chain_locked_height(PROOF_HEIGHT);
    }

    /// Platform proves the lock used up, and which of `bundles` used it.
    async fn proves_execution(&self, bundles: &Unproved, executed: Option<usize>) {
        for (place, (actions, _)) in bundles.made.iter().enumerate() {
            let recorded = [executed == Some(place); 2];
            expect_nullifiers(&mut self.sdk.clone(), actions, recorded).await;
        }
        self.proves_lock(StoredAssetLockInfo::FullyConsumed).await;
    }

    /// While the shield of `bundles` is signed its lock is used up, by that shield when it is
    /// `executed` and by something else when not.
    async fn use_the_lock_while_signing(&self, bundles: &mut Unproved, executed: bool) {
        bundles
            .make_ready(&self.proof().await, PlatformVersion::latest())
            .await
            .unwrap();
        for (actions, _) in &bundles.made {
            expect_nullifiers(&mut self.sdk.clone(), actions, [executed; 2]).await;
        }
        let (mut sdk, out_point) = (self.sdk.clone(), self.out_point);
        bundles.while_signing = Some(Box::pin(async move {
            sdk.mock()
                .expect_fetch(out_point, Some(StoredAssetLockInfo::FullyConsumed))
                .await
                .unwrap()
                .set_response_height(EXECUTED_AT);
        }));
    }

    /// The lock is that of a drain of the whole wallet.
    async fn make_a_drain(&self) {
        let mut info = self.wallet.core().write_info().await.unwrap();
        let lock = info.tracked_asset_locks.get_mut(&self.out_point).unwrap();
        lock.operation_id = Some([0xD1; 16]);
    }

    /// One look of the resume loop at the wallet's open operations.
    async fn look(&self) {
        self.wallet
            .settle_due_operations_from(
                &ScriptedReads::left_to_the_handler(),
                &ResumePolicy::DEFAULT,
                &ResumeSchedule::looking_at_once(),
                now(),
            )
            .await
            .expect("listed");
    }

    /// A node refuses every attempt this wallet sends with what `refusal` makes of it, as it
    /// arrives. One it makes nothing of is answered by nobody.
    fn refuse_what_is_sent(
        &self,
        refusal: impl Fn(&PendingOperation) -> Option<ConsensusError> + Send + Sync + 'static,
    ) {
        let store = Arc::clone(self.wallet.outbox().store());
        let sdk = self.sdk.clone();
        let wallet_id = self.wallet.wallet_id();
        self.wallet.outbox().on_stage(move |stage| {
            if stage != Stage::BytesStored {
                return;
            }
            let open = store.open_operations(wallet_id).unwrap();
            let record = open.first().unwrap();
            if let Some(refusal) = refusal(record) {
                refuse_broadcasts_of(&mut sdk.clone(), record, &refusal);
            }
        });
    }

    /// The shield `id` was sent as often as the wallet sends one by itself.
    fn stall(&self, id: OperationId) {
        let store = self.wallet.outbox().store();
        while !ResumePolicy::DEFAULT.is_stalled(store.get(id).unwrap().unwrap().rebroadcasts) {
            store.note_rebroadcast(id, now()).unwrap();
        }
    }

    /// The lock has an InstantSend proof, and its transaction, which is returned, is in no block
    /// yet.
    async fn instant_send_lock(&self) -> Transaction {
        let mut info = self.wallet.core().write_info().await.unwrap();
        let lock = info.tracked_asset_locks.get_mut(&self.out_point).unwrap();
        lock.status = AssetLockStatus::InstantSendLocked;
        lock.proof = Some(AssetLockProof::Instant(InstantAssetLockProof::new(
            InstantLock {
                inputs: InstantLock::lock_inputs(&lock.transaction),
                txid: self.out_point.txid,
                ..Default::default()
            },
            lock.transaction.clone(),
            self.out_point.vout,
        )));
        lock.transaction.clone()
    }

    /// The wallet sees the transaction of its lock in a chain-locked block `after` from now.
    async fn chain_lock_after(&self, after: Duration, transaction: Transaction) {
        tokio::time::sleep(after).await;
        let txid = transaction.txid();
        let record = TransactionRecord::new(
            transaction,
            fixtures::BIP44,
            TransactionContext::InChainLockedBlock(BlockInfo::new(
                MINED_AT,
                dashcore::BlockHash::all_zeros(),
                0,
            )),
            TransactionType::Standard,
            TransactionDirection::Outgoing,
            vec![],
            vec![],
            0,
        );
        let mut info = self.wallet.core().write_info().await.unwrap();
        info.core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .transactions_mut()
            .insert(txid, record);
    }

    /// Fund an address of the wallet with what the lock holds.
    async fn fund_an_address_from_the_lock(&self) -> PlatformWalletError {
        let platform = self.wallet.platform();
        let address = platform
            .next_unused_receive_address(PlatformPaymentAccountKey {
                account: ChildIndex::ZERO,
                key_class: ChildIndex::ZERO,
            })
            .await
            .unwrap();
        Box::pin(platform.fund_from_shielded_remainder_asset_lock(
            self.out_point,
            0,
            BTreeMap::from([(address, None)]),
            &HostSigner::default(),
            &self.core_signer,
            None,
        ))
        .await
        .expect_err("the mock network answers no broadcast")
    }

    /// Every shield the host holds a record of, open or closed, oldest first.
    fn recorded(&self) -> Vec<PendingOperation> {
        self.wallet
            .outbox()
            .summaries(self.wallet.wallet_id())
            .unwrap()
            .iter()
            .map(|summary| self.wallet.stored_operation(summary.id))
            .collect()
    }
}

fn latest() -> u32 {
    PlatformVersion::latest().protocol_version
}

fn no_wait(reason: AbsentWait) -> WriteEvidence {
    WriteEvidence::absent(WriteStep::ShieldFromAssetLock, reason)
}

/// Whether the proof of each attempt of `record` is a ChainLock one, in order.
fn chain_locked(record: &PendingOperation) -> Vec<bool> {
    record
        .attempts
        .iter()
        .map(|attempt| {
            let signed = attempt.transition().expect("a transition");
            matches!(
                signed.optional_asset_lock_proof(),
                Some(AssetLockProof::Chain(_))
            )
        })
        .collect()
}

/// A node refuses the InstantSend proof of every attempt that has one.
fn refuse_instant_send_proofs(record: &PendingOperation) -> Option<ConsensusError> {
    let instant = !chain_locked(record).last().expect("an attempt");
    instant.then(|| InvalidInstantAssetLockProofSignatureError::new().into())
}

fn core_height_refusal() -> ConsensusError {
    InvalidAssetLockProofCoreChainHeightError::new(PROOF_HEIGHT, PROOF_HEIGHT - 1).into()
}

/// What a ChainLock proof pays is another amount than what an InstantSend one does.
fn less_by_a_chain_lock_proof(proof: &AssetLockProof, _: &PlatformVersion) -> Credits {
    match proof {
        AssetLockProof::Chain(_) => AMOUNT - 13_500,
        AssetLockProof::Instant(_) => AMOUNT,
    }
}

fn partly_used() -> StoredAssetLockInfo {
    let credits = LOCK_DUFFS * 1_000;
    StoredAssetLockInfo::PartiallyConsumed(
        AssetLockValue::new(
            credits,
            Vec::new(),
            credits / 2,
            Vec::new(),
            PlatformVersion::latest(),
        )
        .unwrap(),
    )
}

/// The bytes are stored before they are first sent, and the host is given the row of the shield
/// after that and before the send. The row shows no fee and no memo.
#[tokio::test(flavor = "multi_thread")]
async fn should_store_the_signed_shield_before_its_row_and_both_before_it_is_sent() {
    let fixture = Fixture::new().await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (store, host) = (
        Arc::clone(fixture.wallet.outbox().store()),
        Arc::clone(&fixture.host),
    );
    let (wallet_id, seeing) = (fixture.wallet.wallet_id(), Arc::clone(&seen));
    fixture.wallet.outbox().on_stage(move |stage| {
        let attempts = store
            .open_operations(wallet_id)
            .unwrap()
            .first()
            .map(|record| record.attempts.len());
        let given = statuses_given(&host);
        seeing.lock().unwrap().push((stage, attempts, given));
    });
    let mut bundles = Unproved::default();

    let sent = fixture.sent(&mut bundles).await;

    assert_eq!(
        *seen.lock().unwrap(),
        [
            (Stage::Reserved, Some(0), vec![]),
            (Stage::BytesStored, Some(1), vec![]),
            (Stage::DispatchClaimed, Some(1), vec![Pending]),
            (Stage::Dispatched, Some(1), vec![Pending]),
        ]
    );
    assert_eq!(
        sent.kind,
        OperationKind::ShieldFromAssetLock(AssetLockShield {
            out_point: fixture.out_point,
            shielded_account: Some(SHIELDED_ACCOUNT),
        })
    );
    assert_eq!(sent.gates, [Gate::AssetLockOutPoint(fixture.out_point)]);
    let rows = fixture.activity().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, Pending);
    assert_eq!((rows[0].amount, rows[0].fee), (AMOUNT, None));
    assert_eq!(rows[0].memo, None);
    assert_eq!(fixture.lock_status().await, AssetLockStatus::ChainLocked);
}

/// The evidence says what showed the execution: a proved block that holds the shield itself, or
/// only its effect in proved state.
#[tokio::test(flavor = "multi_thread")]
async fn should_use_the_lock_and_leave_the_row_to_the_scan_once_the_shield_is_proved() {
    for (by_its_hash, reason) in [
        (true, AbsentWait::ProvedByLaterRead),
        (false, AbsentWait::EffectProvedByLaterRead),
    ] {
        let fixture = Fixture::new().await;
        let mut bundles = Unproved::default();
        let evidence = if by_its_hash {
            let reads = ScriptedReads::in_block(0, EXECUTED_AT);
            fixture.shield_from(&reads, &mut bundles).await.unwrap()
        } else {
            fixture.use_the_lock_while_signing(&mut bundles, true).await;
            fixture.shield(&mut bundles).await.unwrap()
        };

        assert_eq!(evidence, no_wait(reason));
        assert_eq!(fixture.lock_status().await, AssetLockStatus::Consumed);
        assert_eq!(fixture.row_statuses(&bundles).await, [Pending]);
        assert!(fixture.wallet.open_operations().is_empty());
        assert_matches!(
            fixture.recorded()[0].state,
            OperationState::Landed {
                height: EXECUTED_AT,
                ..
            }
        );
    }
}

/// The app stopped after the send. After its restart the wallet finds the outcome by itself.
#[tokio::test(flavor = "multi_thread")]
async fn should_finish_by_itself_a_shield_whose_outcome_was_not_known_when_the_app_stopped() {
    let mut bundles = Unproved::default();
    let before = Fixture::new().await;
    let sent = before.sent(&mut bundles).await;
    let after = Fixture::over(Arc::clone(&before.rows)).await;
    assert_eq!(after.wallet.pending_operation().id, sent.id);
    after.proves_execution(&bundles, Some(0)).await;

    after.look().await;

    assert!(after.wallet.open_operations().is_empty());
    assert_eq!(after.lock_status().await, AssetLockStatus::Consumed);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_make_and_sign_nothing_for_a_resume_whose_shield_executed() {
    let fixture = Fixture::new().await;
    fixture.sent(&mut Unproved::default()).await;
    let mut resumed = Unproved::default();

    let evidence = fixture
        .shield_from(&ScriptedReads::in_block(0, EXECUTED_AT), &mut resumed)
        .await
        .unwrap();

    assert_eq!(evidence, no_wait(AbsentWait::EarlierResultAdopted));
    assert!(resumed.made.is_empty());
    assert_eq!(fixture.lock_status().await, AssetLockStatus::Consumed);
    assert_eq!(fixture.recorded().len(), 1);
}

/// What was sent a moment ago may be about to execute, and the network has the bytes: signing it
/// again changes nothing. The refusal names the lock, which is still to be resumed.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_resume_while_the_shield_may_be_about_to_execute() {
    let fixture = Fixture::new().await;
    let sent = fixture.sent(&mut Unproved::default()).await;
    let mut resumed = Unproved::default();

    let error = fixture.shield(&mut resumed).await.unwrap_err();

    assert_matches!(error.dispatched_source(),
        PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == sent.id.to_string());
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::LockHeld(fixture.out_point)
    );
    assert!(resumed.made.is_empty());
    assert_eq!(fixture.wallet.pending_operation().attempts.len(), 1);
}

/// The wallet stopped sending it, so only the user moves it: their resume signs the same shield
/// again, in the same record. Its bundle is another one, with a row of its own, and the row of the
/// one that does not execute is failed in the end.
#[tokio::test(flavor = "multi_thread")]
async fn should_sign_a_stalled_shield_again_in_its_record_when_its_lock_is_resumed() {
    let fixture = Fixture::new().await;
    let mut bundles = Unproved::default();
    let sent = fixture.sent(&mut bundles).await;
    fixture.stall(sent.id);
    let mut resumed = Unproved::default();

    let signed_again = fixture.sent(&mut resumed).await;

    assert_eq!(signed_again.id, sent.id);
    assert_eq!(signed_again.attempts.len(), 2);
    bundles.made.append(&mut resumed.made);
    assert_eq!(fixture.row_statuses(&bundles).await, [Pending, Pending]);
    assert_eq!(statuses_given(&fixture.host), [Pending, Pending]);

    fixture.proves_execution(&bundles, Some(1)).await;
    fixture.look().await;

    assert!(fixture.wallet.open_operations().is_empty());
    assert_eq!(fixture.row_statuses(&bundles).await, [Failed, Pending]);
    assert_eq!(fixture.lock_status().await, AssetLockStatus::Consumed);
}

/// The store fails right after it took another attempt, and cannot be read then either. What it
/// holds is sent later, so the row of that attempt is not failed.
#[tokio::test(flavor = "multi_thread")]
async fn should_leave_the_row_of_a_recorded_attempt_pending_when_the_store_fails() {
    let fixture = Fixture::new().await;
    let mut bundles = Unproved::default();
    let sent = fixture.sent(&mut bundles).await;
    fixture.stall(sent.id);
    let rows = Arc::clone(&fixture.rows);
    fixture.wallet.outbox().on_stage(move |stage| {
        if stage == Stage::BytesStored {
            rows.fail_with(Some("the disk is full"));
        }
    });
    let mut resumed = Unproved::default();

    fixture.shield(&mut resumed).await.unwrap_err();

    fixture.rows.fail_with(None);
    assert_eq!(fixture.wallet.stored_operation(sent.id).attempts.len(), 2);
    bundles.made.append(&mut resumed.made);
    assert_eq!(fixture.row_statuses(&bundles).await, [Pending, Pending]);
}

/// The record does not say whom the shield pays. Where the row of the lock does not either, the
/// resume could be for somebody else.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_sign_a_stalled_shield_again_when_nothing_says_whom_it_pays() {
    let fixture = Fixture::new().await;
    let sent = fixture.sent(&mut Unproved::default()).await;
    fixture.stall(sent.id);

    let settled = fixture
        .wallet
        .settle_earlier_lock_shields(
            &ScriptedReads::left_to_the_handler(),
            &fixture.out_point,
            false,
        )
        .await;

    let error = settled.err().expect("refused");
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::PendingOperationInProgress { .. }
    );
}

/// Once the user gave up on the shield, a resume of its lock is another one, with a record of its
/// own. The earlier row stays unknown: the scan may still find its note.
#[tokio::test(flavor = "multi_thread")]
async fn should_record_another_shield_after_the_user_gave_up_on_the_first() {
    let fixture = Fixture::new().await;
    let mut bundles = Unproved::default();
    let first = fixture.sent(&mut bundles).await;
    fixture.stall(first.id);
    fixture
        .wallet
        .outbox()
        .give_up(&fixture.wallet, first.id)
        .await
        .unwrap();
    assert_matches!(&fixture.activity().await[..], [row] if row.status == Unknown);

    let second = fixture.sent(&mut bundles).await;

    assert_ne!(second.id, first.id);
    assert_eq!(second.attempts.len(), 1);
    assert_eq!(fixture.recorded().len(), 2);
}

/// A node refuses an InstantSend proof once it is a few minutes old. The shield goes on in the
/// same call with the ChainLock proof of its lock. Where the amount stays the same, so do the
/// bundle and its row.
#[tokio::test(start_paused = true)]
async fn should_go_over_to_a_chain_lock_proof_in_the_same_record() {
    for (amount, bundle_count) in [
        (Unproved::default().amount, 1),
        (
            less_by_a_chain_lock_proof as fn(&AssetLockProof, &PlatformVersion) -> Credits,
            2,
        ),
    ] {
        let fixture = Fixture::new().await;
        let transaction = fixture.instant_send_lock().await;
        fixture.refuse_what_is_sent(refuse_instant_send_proofs);
        let mut bundles = Unproved {
            amount,
            ..Unproved::default()
        };

        let (sent, ()) = tokio::join!(
            fixture.sent(&mut bundles),
            fixture.chain_lock_after(Duration::from_secs(60), transaction)
        );

        assert_eq!(chain_locked(&sent), [false, true]);
        assert_eq!(sent.state, OperationState::Dispatched);
        assert_eq!(fixture.recorded().len(), 1);
        assert_ne!(sent.attempts[0].hash, sent.attempts[1].hash);
        assert_eq!(bundles.made.len(), bundle_count);
        assert_eq!(
            fixture.row_statuses(&bundles).await,
            vec![Pending; bundle_count]
        );
        assert_eq!(
            statuses_given(&fixture.host),
            vec![Pending; bundle_count],
            "the row of a bundle is given once"
        );

        fixture
            .proves_execution(&bundles, Some(bundle_count - 1))
            .await;
        fixture.look().await;
        assert!(fixture.wallet.open_operations().is_empty());
        assert_eq!(fixture.lock_status().await, AssetLockStatus::Consumed);
        let mut settled = vec![Failed; bundle_count - 1];
        settled.push(Pending);
        assert_eq!(fixture.row_statuses(&bundles).await, settled);
    }
}

/// The shield cannot be made over an InstantSend proof at all: none is sent with one.
#[tokio::test(start_paused = true)]
async fn should_wait_for_the_chain_lock_proof_a_shield_needs_before_it_is_recorded() {
    let fixture = Fixture::new().await;
    let transaction = fixture.instant_send_lock().await;
    let mut bundles = Unproved {
        needs_a_chain_lock_proof: |proof, _| matches!(proof, AssetLockProof::Instant(_)),
        ..Unproved::default()
    };

    let (sent, ()) = tokio::join!(fixture.sent(&mut bundles), async {
        tokio::time::sleep(Duration::from_secs(30)).await;
        assert!(fixture.recorded().is_empty());
        fixture
            .chain_lock_after(Duration::from_secs(30), transaction)
            .await;
    });

    assert_eq!(chain_locked(&sent), [true]);
}

/// Nodes know the Core height of a ChainLock proof a little later than the wallet. Every try is
/// another signature, as the same bytes could be refused as a replay, and all are of one bundle.
#[tokio::test(start_paused = true)]
async fn should_sign_again_until_a_node_knows_the_core_height_of_the_proof() {
    const BEHIND_FOR: usize = 3;
    let fixture = Fixture::new().await;
    fixture
        .refuse_what_is_sent(|sent| (sent.attempts.len() < BEHIND_FOR).then(core_height_refusal));
    let mut bundles = Unproved::default();
    let started = tokio::time::Instant::now();

    let sent = fixture.sent(&mut bundles).await;

    let mut hashes: Vec<_> = sent.attempts.iter().map(|attempt| attempt.hash).collect();
    hashes.sort_unstable();
    hashes.dedup();
    assert_eq!(hashes.len(), BEHIND_FOR);
    assert_eq!(bundles.made.len(), 1);
    assert_eq!(fixture.row_statuses(&bundles).await, [Pending]);
    let waited = started.elapsed();
    let waits = CORE_HEIGHT_CHECK_INTERVAL * 2;
    assert!(
        (waits..waits + CORE_HEIGHT_CHECK_INTERVAL).contains(&waited),
        "{waited:?}"
    );
}

/// Nothing was sent, so nothing is left behind: no record, no row, and the lock to be resumed.
#[tokio::test(flavor = "multi_thread")]
async fn should_leave_nothing_behind_when_the_shield_is_not_proved_or_not_signed() {
    for fails_to_prove in [true, false] {
        let fixture = Fixture::new().await;
        let mut bundles = Unproved {
            fails_to_prove,
            fails_to_sign: !fails_to_prove,
            ..Unproved::default()
        };

        let error = fixture.shield(&mut bundles).await.unwrap_err();

        // A proof that fails says nothing of a shield an earlier build sent without a record.
        let delivery = if fails_to_prove {
            PaymentDelivery::MaybeSent
        } else {
            PaymentDelivery::NotSent
        };
        assert_eq!(error.payment_delivery(), delivery);
        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::ShieldedBuildError(_)
        );
        assert!(fixture.recorded().is_empty());
        assert!(fixture.activity().await.is_empty());
        assert!(statuses_given(&fixture.host).is_empty());
        assert_eq!(fixture.lock_status().await, AssetLockStatus::ChainLocked);
        // The next one is let in.
        fixture.sent(&mut Unproved::default()).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn should_fail_the_row_of_a_shield_no_node_was_there_for() {
    let fixture = Fixture::new().await;
    fixture.wallet.send_with_no_node_there(|_| ());
    let mut bundles = Unproved::default();

    let error = fixture.shield(&mut bundles).await.unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(fixture.wallet.open_operations().is_empty());
    assert_eq!(fixture.row_statuses(&bundles).await, [Failed]);
    assert_eq!(statuses_given(&fixture.host).last(), Some(&Failed));
    assert_eq!(fixture.lock_status().await, AssetLockStatus::ChainLocked);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_send_nothing_for_a_wallet_removed_while_the_shield_is_signed() {
    let fixture = Fixture::new().await;
    let (manager, wallet_id) = (Arc::clone(&fixture.manager), fixture.wallet.wallet_id());
    let mut bundles = Unproved {
        while_signing: Some(Box::pin(async move {
            manager.remove_wallet(&wallet_id).await.unwrap();
        })),
        ..Unproved::default()
    };
    let sent = Arc::new(AtomicBool::new(false));
    let sending = Arc::clone(&sent);
    fixture.wallet.outbox().on_stage(move |stage| {
        if stage == Stage::BytesStored {
            sending.store(true, Ordering::SeqCst);
        }
    });

    let error = timeout(Duration::from_secs(60), fixture.shield(&mut bundles))
        .await
        .expect("no deadlock with the removal")
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(!sent.load(Ordering::SeqCst));
    assert!(fixture.recorded().is_empty());
}

/// A removal that begins while the bundle is proved waits for nothing of the shield, and the
/// shield is not recorded for a wallet that is gone.
#[tokio::test(flavor = "multi_thread")]
async fn should_record_nothing_for_a_wallet_removed_while_the_shield_is_proved() {
    let fixture = Fixture::new().await;
    let (manager, wallet_id) = (Arc::clone(&fixture.manager), fixture.wallet.wallet_id());
    let mut bundles = Unproved {
        while_proving: Some(Box::pin(async move {
            manager.remove_wallet(&wallet_id).await.unwrap();
        })),
        ..Unproved::default()
    };

    let error = timeout(Duration::from_secs(60), fixture.shield(&mut bundles))
        .await
        .expect("no deadlock with the removal")
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(fixture.recorded().is_empty());
    assert!(bundles.signed_at.is_empty());
}

/// Platform charged the lock for a shield that failed, and holds the rest of its value. The amount
/// of another shield is worked out from the whole value, so none is signed.
#[tokio::test(flavor = "multi_thread")]
async fn should_sign_no_shield_from_a_lock_that_holds_only_a_rest() {
    let fixture = Fixture::new().await;
    fixture.proves_lock(partly_used()).await;
    let mut bundles = Unproved::default();

    let error = fixture.shield(&mut bundles).await.unwrap_err();

    assert_matches!(error.dispatched_source(), PlatformWalletError::ShieldedBuildError(reason)
        if reason.contains("failed shield"), "{error:?}");
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(bundles.made.is_empty());
    assert!(fixture.recorded().is_empty());
}

/// No read shows the rest of the lock here, but the wallet has the record of the shield that
/// failed. The record of another one would hold the rest.
#[tokio::test(flavor = "multi_thread")]
async fn should_sign_no_shield_after_a_paid_failure_when_the_lock_cannot_be_read() {
    let fixture = Fixture::new().await;
    fixture
        .shield_from(
            &ScriptedReads::in_block(40_000, EXECUTED_AT),
            &mut Unproved::default(),
        )
        .await
        .unwrap_err();
    let mut resumed = Unproved::default();

    let error = fixture.shield(&mut resumed).await.unwrap_err();

    assert_matches!(error.dispatched_source(), PlatformWalletError::ShieldedBuildError(reason)
        if reason.contains("failed shield"), "{error:?}");
    assert!(resumed.made.is_empty());
    assert_eq!(fixture.recorded().len(), 1);
    assert!(fixture.wallet.open_operations().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn should_report_a_paid_failure_and_leave_the_rest_of_the_lock_held() {
    let fixture = Fixture::new().await;
    let mut bundles = Unproved::default();

    let error = fixture
        .shield_from(&ScriptedReads::in_block(40_000, EXECUTED_AT), &mut bundles)
        .await
        .unwrap_err();

    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::LockHeld(fixture.out_point)
    );
    assert!(
        error.to_string().contains("nothing was shielded"),
        "{error}"
    );
    assert!(fixture.wallet.open_operations().is_empty());
    assert_eq!(fixture.row_statuses(&bundles).await, [Failed]);
    // What holds the lock while the shield is open holds it no more.
    fixture
        .wallet
        .outbox()
        .ensure_gates_free(
            fixture.wallet.wallet_id(),
            &[Gate::AssetLockOutPoint(fixture.out_point)],
        )
        .unwrap();
}

/// What is left of a lock after a failed shield can fund an address of the wallet. Not while the
/// shield may still execute: one of the two would then fail.
#[tokio::test(flavor = "multi_thread")]
async fn should_fund_an_address_from_the_lock_only_once_its_shield_is_closed() {
    // The last version that credits the addresses this wallet derives at once.
    let version = PlatformVersion::get(15).unwrap();
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(version)
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(version.protocol_version)
        .unwrap();
    let fixture = Fixture::on(sdk, Arc::default()).await;
    {
        // As the lock of a shield this wallet funded records whom it pays.
        let mut wm = fixture.wallet.wallet_manager().write().await;
        wm.info_mut(&fixture.wallet.wallet_id())
            .tracked_asset_locks
            .get_mut(&fixture.out_point)
            .unwrap()
            .shielded_recipient = Some(orchard_address_fixture(0x45).to_raw_bytes());
    }
    let sent = fixture.sent(&mut Unproved::default()).await;

    let refused = fixture.fund_an_address_from_the_lock().await;

    assert_matches!(refused.dispatched_source(),
        PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == sent.id.to_string());
    assert_eq!(
        refused.payment_delivery(),
        PaymentDelivery::LockHeld(fixture.out_point)
    );

    fixture
        .shield_from(
            &ScriptedReads::in_block(40_000, EXECUTED_AT),
            &mut Unproved::default(),
        )
        .await
        .unwrap_err();
    assert!(fixture.wallet.open_operations().is_empty());

    let asked = fixture.fund_an_address_from_the_lock().await;

    assert_matches!(
        asked.dispatched_source(),
        PlatformWalletError::Sdk(_),
        "it was sent"
    );
}

/// Another installation of the wallet used the lock: before this call, which then sends nothing,
/// or while it ran. Neither is a success.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_report_a_shield_from_a_lock_that_something_else_used() {
    for used_before in [true, false] {
        let fixture = Fixture::new().await;
        let mut bundles = Unproved::default();
        if used_before {
            fixture
                .proves_lock(StoredAssetLockInfo::FullyConsumed)
                .await;
        } else {
            fixture
                .use_the_lock_while_signing(&mut bundles, false)
                .await;
            let out_point = fixture.out_point;
            fixture.refuse_what_is_sent(move |_| {
                Some(
                    IdentityAssetLockTransactionOutPointAlreadyConsumedError::new(
                        out_point.txid,
                        out_point.vout as usize,
                    )
                    .into(),
                )
            });
        }

        let error = fixture.shield(&mut bundles).await.unwrap_err();

        assert_matches!(error.dispatched_source(),
            PlatformWalletError::AssetLockAlreadyConsumed(used) if *used == fixture.out_point);
        assert!(fixture.wallet.open_operations().is_empty());
        assert_ne!(fixture.lock_status().await, AssetLockStatus::ChainLocked);
        if used_before {
            assert!(bundles.made.is_empty());
            assert!(fixture.recorded().is_empty());
        } else {
            assert_eq!(fixture.row_statuses(&bundles).await, [Failed]);
            assert_eq!(
                fixture.recorded()[0].state,
                OperationState::CannotLand {
                    reason: CannotLandReason::EffectAbsent
                }
            );
        }
    }
}

/// A drain empties the wallet, so it is complete with its lock, whatever used that. The evidence
/// says what the call can vouch for.
#[tokio::test(flavor = "multi_thread")]
async fn should_complete_a_drain_whatever_used_its_lock() {
    for (executed, sends, reason) in [
        (false, false, AbsentWait::EarlierResultAdopted),
        (false, true, AbsentWait::EffectProvedByLaterRead),
        (true, true, AbsentWait::EffectProvedByLaterRead),
    ] {
        let fixture = Fixture::new().await;
        fixture.make_a_drain().await;
        let mut bundles = Unproved::default();
        if sends {
            fixture
                .use_the_lock_while_signing(&mut bundles, executed)
                .await;
        } else {
            fixture
                .proves_lock(StoredAssetLockInfo::FullyConsumed)
                .await;
        }

        let evidence = fixture.shield(&mut bundles).await.unwrap();

        assert_eq!(evidence, no_wait(reason));
        assert_eq!(fixture.lock_status().await, AssetLockStatus::DrainCompleted);
        assert!(fixture.wallet.open_operations().is_empty());
        assert_eq!(fixture.recorded().len(), usize::from(sends));
    }
}

/// Whatever changed since a shield was priced, the place that signs refuses it: another version of
/// the SDK or of the network, which a pinned SDK does not follow, a proof the price does not hold
/// for, and less for the recipient than was confirmed.
#[tokio::test(flavor = "multi_thread")]
async fn should_sign_only_the_shield_that_was_priced_and_confirmed() {
    let latest = latest();
    let pinned = |version| {
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::get(version).unwrap())
            .build()
            .unwrap()
    };
    // The SDK, whether it moves too, the network's version at the price, and who moved from what.
    // An SDK and a network at two versions price a shield only where both charge the same, as
    // versions 14 and 15 do.
    for (sdk, refreshes, network, whose, from, to) in [
        (
            fixtures::sdk_behind_its_network(latest - 1, latest).await,
            true,
            latest - 1,
            "network",
            latest - 1,
            latest,
        ),
        (
            pinned(latest - 1),
            false,
            latest - 1,
            "network",
            latest - 1,
            latest,
        ),
        (pinned(15), false, 14, "network", 14, 15),
        (
            fixtures::sdk_behind_its_network(14, 15).await,
            true,
            15,
            "SDK",
            14,
            15,
        ),
    ] {
        let sdk_version = sdk.protocol_version_number();
        sdk.mock_verified_protocol_version(network).unwrap();
        let fixture = Fixture::on(sdk.clone(), Arc::default()).await;
        fixture.instant_send_lock().await;
        let proof = fixture.proof().await;
        let priced_at = fixture.price().await.unwrap();
        let sign = async |mut bundles: Unproved| {
            let signed = fixture
                .wallet
                .sign_lock_shield(&mut bundles, &proof, priced_at)
                .await;
            (
                signed.map(drop).map_err(|error| error.to_string()),
                bundles.signed_at,
            )
        };

        let (signed, signed_at) = sign(Unproved::default()).await;
        assert_eq!((signed, signed_at.len()), (Ok(()), 1));
        for (bundles, reason) in [
            (
                Unproved {
                    needs_a_chain_lock_proof: |_, _| true,
                    ..Unproved::default()
                },
                "priced for the ChainLock proof",
            ),
            (
                Unproved {
                    confirmed_minimum: AMOUNT + 1,
                    ..Unproved::default()
                },
                "too little",
            ),
        ] {
            let (refused, signed_at) = sign(bundles).await;
            assert!(refused.unwrap_err().contains(reason));
            assert!(signed_at.is_empty());
        }

        sdk.mock_verified_protocol_version(to).unwrap();
        if refreshes {
            assert_eq!(sdk.refresh_protocol_version().await.unwrap(), to);
        } else {
            assert_eq!(sdk.protocol_version_number(), sdk_version);
        }
        let (refused, signed_at) = sign(Unproved::default()).await;
        let (refused, moved) = (
            refused.unwrap_err(),
            format!("the {whose}'s protocol version moved from {from} to {to} "),
        );
        assert!(refused.contains(&moved), "{refused}");
        assert!(signed_at.is_empty());
    }
}

/// The SDK learns of a protocol upgrade after the shield was priced, while its bundle is proved or
/// while the user is asked to sign. From the new version on the shield needs the ChainLock proof of
/// its lock. Nothing is sent or left behind, and a resume prices it anew and waits for that proof.
#[tokio::test(start_paused = true)]
async fn should_send_no_shield_priced_for_the_version_before_an_upgrade() {
    let latest = latest();
    for upgrades_while_signing in [false, true] {
        let sdk = fixtures::sdk_behind_its_network(latest - 1, latest).await;
        sdk.mock_verified_protocol_version(latest - 1).unwrap();
        let fixture = Fixture::on(sdk.clone(), Arc::default()).await;
        let transaction = fixture.instant_send_lock().await;
        let upgrade: BoxFuture<'static, ()> = Box::pin(async move {
            sdk.mock_verified_protocol_version(latest).unwrap();
            assert_eq!(sdk.refresh_protocol_version().await.unwrap(), latest);
        });
        let (while_proving, while_signing) = if upgrades_while_signing {
            (None, Some(upgrade))
        } else {
            (Some(upgrade), None)
        };
        let mut bundles = Unproved {
            amount: |_, version| AMOUNT - Credits::from(version.protocol_version),
            needs_a_chain_lock_proof: |proof, version| {
                matches!(proof, AssetLockProof::Instant(_))
                    && version.protocol_version == PlatformVersion::latest().protocol_version
            },
            while_proving,
            while_signing,
            ..Unproved::default()
        };

        let error = fixture.shield(&mut bundles).await.unwrap_err();

        assert!(
            error.to_string().contains("protocol version moved"),
            "{error:?}"
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert_eq!(bundles.signed_at.len(), usize::from(upgrades_while_signing));
        assert!(fixture.recorded().is_empty());
        assert!(fixture.activity().await.is_empty());

        fixture.chain_lock_after(Duration::ZERO, transaction).await;
        let sent = fixture.sent(&mut bundles).await;
        assert_eq!(chain_locked(&sent), [true]);
        assert_eq!(sent.attempts[0].protocol_version, latest);
        assert_eq!(
            fixture.activity().await[0].amount,
            AMOUNT - Credits::from(latest)
        );
    }
}

/// The network is upgraded after a node refused the first shield of a call for its proof, before the
/// second one is signed. The first may have been sent, and nothing in the error denies it.
#[tokio::test(start_paused = true)]
async fn should_not_deny_an_earlier_send_when_a_further_attempt_is_refused() {
    let latest = latest();
    let sdk = fixtures::sdk_behind_its_network(latest - 1, latest).await;
    sdk.mock_verified_protocol_version(latest - 1).unwrap();
    let fixture = Fixture::on(sdk.clone(), Arc::default()).await;
    let transaction = fixture.instant_send_lock().await;
    fixture.refuse_what_is_sent(refuse_instant_send_proofs);
    let mut bundles = Unproved::default();

    let (shielded, ()) = tokio::join!(fixture.shield(&mut bundles), async {
        tokio::time::sleep(Duration::from_secs(30)).await;
        sdk.mock_verified_protocol_version(latest).unwrap();
        fixture
            .chain_lock_after(Duration::from_secs(30), transaction)
            .await;
    });

    let error = shielded.unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    let error = error.to_string();
    assert!(error.contains("this attempt was not sent"), "{error}");
    assert!(!error.contains("nothing was"), "{error}");
    assert_eq!(bundles.signed_at, [latest - 1]);
    assert_eq!(fixture.wallet.pending_operation().attempts.len(), 1);
}

/// A lock that is final already is priced like any other: an SDK pinned to a version with another
/// price shields nothing from it. Every node would refuse the shield, and its record stay open.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_to_resume_a_final_lock_with_an_sdk_pinned_to_another_price() {
    let latest = latest();
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(PlatformVersion::get(latest - 1).unwrap())
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(latest).unwrap();
    let fixture = Fixture::on(sdk, Arc::default()).await;

    let error = Box::pin(fixture.wallet.shielded_fund_from_asset_lock(
        &fixture.coordinator,
        fixture.resume(),
        vec![(orchard_address_fixture(7), None)],
        &fixture.core_signer,
        &CachedOrchardProver,
        None,
        0,
        None,
        None,
        None,
    ))
    .await
    .unwrap_err();

    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::ShieldedProtocolVersionMismatch { sdk_version, network_version }
            if (*sdk_version, *network_version) == (latest - 1, latest),
        "{error:?}"
    );
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::LockHeld(fixture.out_point)
    );
    assert!(fixture.recorded().is_empty());
    assert_eq!(fixture.lock_status().await, AssetLockStatus::ChainLocked);
}

/// After a restart the SDK is at the version it starts from until a node proves the network's. What
/// is priced at an older version every node refuses, so nothing is made or signed meanwhile, for the
/// first attempt as for another one of an open shield.
#[tokio::test(flavor = "multi_thread")]
async fn should_sign_nothing_until_the_version_of_the_network_is_proved() {
    let latest = latest();
    for has_an_open_shield in [false, true] {
        let rows = Arc::<MemoryRows>::default();
        if has_an_open_shield {
            let before = Fixture::over(Arc::clone(&rows)).await;
            let sent = before.sent(&mut Unproved::default()).await;
            before.stall(sent.id);
        }
        let sdk = fixtures::sdk_behind_its_network(latest - 1, latest).await;
        let fixture = Fixture::on(sdk.clone(), rows).await;
        let recorded = fixture.recorded();
        let mut bundles = Unproved::default();

        let error = fixture.shield(&mut bundles).await.unwrap_err();

        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::Sdk(dash_sdk::Error::Config(_))
        );
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::LockHeld(fixture.out_point)
        );
        assert!(bundles.made.is_empty());
        assert!(fixture.activity().await.is_empty());
        assert_eq!(fixture.recorded(), recorded);

        sdk.refresh_protocol_version().await.unwrap();
        sdk.mock_verified_protocol_version(latest).unwrap();
        let sent = fixture.sent(&mut bundles).await;
        assert_eq!(bundles.signed_at, [latest]);
        assert_eq!(sent.attempts.len(), recorded.len() + 1);
    }
}

/// Two calls for one lock: the second is refused at once and does not wait for the first.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_second_shield_from_a_lock_while_the_first_is_prepared() {
    let fixture = Fixture::new().await;
    let _first = fixture
        .wallet
        .admit_lock_shield(&fixture.out_point)
        .unwrap();

    let second = pin!(async { fixture.wallet.admit_lock_shield(&fixture.out_point) });
    let error = timeout(Duration::from_secs(5), second)
        .await
        .expect("no wait")
        .err()
        .expect("refused");

    assert_matches!(error, PlatformWalletError::InvalidParameter(reason)
        if reason.contains("is being prepared"));
    fixture
        .wallet
        .admit_lock_shield(&OutPoint::new(fixture.out_point.txid, 7))
        .expect("another lock is another shield");
}

/// The rows of a shield sent with another coordinator than the one the wallet is bound on would be
/// kept where nothing settles them.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_another_coordinator_than_the_bound_one_before_funding() {
    let fixture = Fixture::new().await;
    let other = coordinator_at(tempfile::tempdir().unwrap().path());
    let recipient = orchard_address_fixture(7);

    for (funding, delivery) in [
        (
            AssetLockFunding::FromWalletBalance {
                amount_duffs: LOCK_DUFFS,
                account_index: 0,
                max_fee_duffs: None,
            },
            PaymentDelivery::NotSent,
        ),
        (fixture.resume(), PaymentDelivery::MaybeSent),
    ] {
        let error = fixture
            .wallet
            .shielded_fund_from_asset_lock(
                &other,
                funding,
                vec![(recipient, None)],
                &fixture.core_signer,
                &CachedOrchardProver,
                None,
                0,
                None,
                None,
                None,
            )
            .await
            .unwrap_err();

        assert!(
            error.to_string().contains("another shielded coordinator"),
            "{error:?}"
        );
        assert_eq!(error.payment_delivery(), delivery);
    }
    let locks = fixture.wallet.asset_locks().list_tracked_locks().await;
    assert_eq!(locks.len(), 1, "no lock was built");
    assert!(fixture.recorded().is_empty());
}

/// Nodes may refuse the InstantSend proof of the first shield, so a resume signs over a ChainLock
/// proof. None comes: the resume ends, sooner when Platform does not answer either, and leaves
/// everything as it was. The next one signs once the proof is there.
#[tokio::test(start_paused = true)]
async fn should_end_a_resume_when_no_chain_lock_proof_comes() {
    for (gave_up, platform_answers, longest) in [
        (false, true, CL_FALLBACK_TIMEOUT),
        (false, false, UNANSWERED_CHAIN_LOCK_WAIT),
        (true, true, CL_FALLBACK_TIMEOUT),
        (true, false, UNANSWERED_CHAIN_LOCK_WAIT),
    ] {
        let fixture = Fixture::new().await;
        let transaction = fixture.instant_send_lock().await;
        let sent = fixture.sent(&mut Unproved::default()).await;
        if gave_up {
            fixture
                .wallet
                .outbox()
                .give_up(&fixture.wallet, sent.id)
                .await
                .unwrap();
        }
        if platform_answers {
            fixture.proves_lock(StoredAssetLockInfo::NotPresent).await;
            let mut sdk = fixture.sdk.clone();
            sdk.mock().set_response_core_chain_locked_height(MINED_AT);
        }
        let recorded = fixture.recorded();
        let mut resumed = Unproved::default();
        let started = tokio::time::Instant::now();

        let error = timeout(longest * 2, fixture.shield(&mut resumed))
            .await
            .expect("the wait has an end")
            .unwrap_err();

        assert!(started.elapsed() >= longest);
        assert_matches!(error.dispatched_source(),
            PlatformWalletError::FinalityTimeout(out_point) if *out_point == fixture.out_point);
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::LockHeld(fixture.out_point)
        );
        assert!(resumed.made.is_empty());
        assert_eq!(fixture.recorded(), recorded);

        fixture.chain_lock_after(Duration::ZERO, transaction).await;
        let signed_again = fixture.sent(&mut resumed).await;
        assert_eq!(chain_locked(&signed_again).last(), Some(&true));
    }
}
