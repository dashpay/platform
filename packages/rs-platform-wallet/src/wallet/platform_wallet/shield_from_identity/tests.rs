//! A shield from an identity as a pending operation, against a mock SDK, scripted proved reads
//! and bundles made without a proof. What it shares with the other spends of an identity's
//! credits is tested there.

use std::pin::pin;
use std::sync::Mutex;
use std::time::Duration;

use dash_sdk::platform::transition::outcome::{CannotExecuteReason, TransitionOutcome};
use dash_sdk::query_types::IdentityBalance;
use dpp::serialization::PlatformSerializable;
use dpp::shielded::compute_shielded_identity_balance_write_fee;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::shield_from_identity_transition::methods::ShieldFromIdentityTransitionMethodsV0;
use dpp::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
use tokio::sync::Notify;
use tokio::time::timeout;

use super::*;
use crate::outbox::crash_point::Stage;
use crate::outbox::kind::{ApplyError, OperationKind};
use crate::outbox::now;
use crate::outbox::policy::ResumePolicy;
use crate::outbox::record::{CannotLandReason, DispatchState, OperationSummary};
use crate::outbox::resolve::{GiveUpError, Resolution, ATTRIBUTION_WINDOW};
use crate::outbox::store::{InMemoryOutboxStore, OutboxStore};
use crate::outbox::tests::ScriptedStore;
use crate::outbox::view::{PendingOperationInfo, PendingOperationKind};
use crate::test_support::outbox::{
    consumed_by, refuse_broadcasts_of, still_possible, ScriptedReads,
};
use crate::test_support::prelude::*;
use crate::test_support::{removal_waits, RecordingPersister};
use crate::wallet::identity::network::{
    signed_identity_nonce, WaitedResult, UNADMITTED_SETTLE_TIME,
};
use crate::wallet::platform_wallet::identity_credit_spend::fixture::{
    insufficient_balance, insufficient_balance_refusal, proved_identity, Fixture as SpendFixture,
    NONCE_ON_PLATFORM,
};
use crate::wallet::platform_wallet::recorded_shield::fixture::{
    activity_rows, expect_nullifiers, recipients, rows_on_disk, statuses_given, timed_out,
    unproved_actions, OTHER_SHIELDED_ACCOUNT, SEED, SHIELDED_ACCOUNT,
};
use crate::wallet::shielded::viewing_key_bind_tests::coordinator_at;
use crate::wallet::shielded::{ShieldedActivityEntry, ShieldedActivityStatus, ShieldedStore};
use crate::write_evidence::test_waits::{metadata, waited_at};
use crate::write_evidence::{AbsentWait, WriteEvidence, WriteStep};

const AMOUNT: Credits = 30_000_000;
/// What Platform proves of the identity's balance, before the shield and after it.
const CREDITS_ON_PLATFORM: Credits = 900_000_000_000;
/// The nonce the first transition of [`Fixture`] signs.
const FIRST_NONCE: u64 = NONCE_ON_PLATFORM + 1;

/// The wallet of [`SpendFixture`] bound on a shielded coordinator, over a host that records what
/// it is given.
struct Fixture {
    spend: SpendFixture,
    coordinator: Arc<NetworkShieldedCoordinator>,
    host: Arc<RecordingPersister>,
    /// The shielded account the shields are of.
    account: u32,
    _dir: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Self {
        Self::keeping(Arc::new(InMemoryOutboxStore::new())).await
    }

    /// A wallet whose pending operations are in `operations`.
    async fn keeping(operations: Arc<dyn OutboxStore>) -> Self {
        let fixture = Self::unbound(operations, Vec::new()).await;
        fixture.bind().await;
        fixture
    }

    /// The same before its keys are bound, over a host that kept `rows`.
    async fn unbound(operations: Arc<dyn OutboxStore>, rows: Vec<ShieldedActivityEntry>) -> Self {
        Self::unbound_of(SHIELDED_ACCOUNT, operations, rows).await
    }

    /// The same for the shields, and the `rows`, of the shielded account `account`.
    async fn unbound_of(
        account: u32,
        operations: Arc<dyn OutboxStore>,
        rows: Vec<ShieldedActivityEntry>,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let coordinator = coordinator_at(dir.path());
        let wallet_id = SpendFixture::new().await.wallet.wallet_id();
        let host = Arc::new(
            RecordingPersister::new()
                .attesting(PersistenceCapabilities::SHIELDED_FVK_RESTART)
                .loading(move || {
                    let mut start = ClientStartState::default();
                    start
                        .shielded
                        .per_subwallet
                        .entry(SubwalletId::new(wallet_id, account))
                        .or_default()
                        .activity = rows.clone();
                    start
                }),
        );
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .with_network(Network::Testnet)
            .build()
            .unwrap();
        let identity_id = Identifier::from([5; 32]);
        sdk.mock()
            .expect_fetch::<IdentityBalance, Identifier>(identity_id, Some(CREDITS_ON_PLATFORM))
            .await
            .unwrap();
        let spend = SpendFixture::stored_by(sdk, Arc::clone(&host), operations).await;
        assert_eq!(spend.identity_id, identity_id);
        assert_eq!(spend.wallet.wallet_id(), wallet_id);
        Self {
            spend,
            coordinator,
            host,
            account,
            _dir: dir,
        }
    }

    async fn bind(&self) {
        self.bind_accounts(&[self.account]).await;
    }

    /// The wallet with `accounts` bound, and no other ordinary account.
    async fn bind_accounts(&self, accounts: &[u32]) {
        self.wallet()
            .bind_shielded(&SEED, accounts, &self.coordinator)
            .await
            .unwrap();
        self.host.clear_stored();
    }

    fn wallet(&self) -> &Arc<PlatformWallet> {
        &self.spend.wallet
    }

    fn id(&self) -> SubwalletId {
        SubwalletId::new(self.wallet().wallet_id(), self.account)
    }

    fn request(&self, recipient: Option<PaymentAddress>) -> ShieldRequest<'_> {
        ShieldRequest {
            coordinator: &self.coordinator,
            account: self.account,
            recipient,
            identity_id: self.spend.identity_id,
            amount: AMOUNT,
            memo: [0; 36],
        }
    }

    /// The transition of a shield to `recipient`, signed for real over a bundle that is not
    /// proved.
    async fn signed_shield(
        &self,
        recipient: Option<PaymentAddress>,
        identity: &Identity,
        nonce: IdentityNonce,
        proof_len: usize,
        version: &PlatformVersion,
    ) -> WalletResult<StateTransition> {
        ShieldFromIdentityTransition::try_from_bundle_with_identity_signer(
            identity,
            AMOUNT,
            unproved_actions(self.account, recipient, AMOUNT),
            [7; 32],
            vec![8; proof_len],
            [9; 64],
            0,
            &self.spend.signer,
            None,
            nonce,
            version,
        )
        .await
        .map_err(PlatformWalletError::shielded_build)
    }

    async fn signed(
        &self,
        recipient: Option<PaymentAddress>,
        unsigned: &UnsignedShield,
    ) -> WalletResult<StateTransition> {
        self.signed_shield(
            recipient,
            &unsigned.identity,
            unsigned.nonce,
            7_000,
            unsigned.version,
        )
        .await
    }

    /// A shield to `recipient` with its real steps apart from the proof, the network answering
    /// `answer` and the proved reads answering as `reads`.
    async fn shield(
        &self,
        recipient: Option<PaymentAddress>,
        reads: &ScriptedReads,
        answer: SpendAnswer,
    ) -> WalletResult<Written<Credits>> {
        self.shield_awaited(recipient, reads, answer, async || ())
            .await
    }

    /// The same, `wait` running between the send and the answer.
    async fn shield_awaited(
        &self,
        recipient: Option<PaymentAddress>,
        reads: &ScriptedReads,
        answer: SpendAnswer,
        wait: impl AsyncFnOnce(),
    ) -> WalletResult<Written<Credits>> {
        self.wallet()
            .shield_from_identity_with(
                reads,
                self.request(recipient),
                async |unsigned| self.signed(recipient, &unsigned).await,
                async |signed| {
                    let sent = self
                        .wallet()
                        .identity()
                        .send_signed_credit_spend(self.wallet(), signed)
                        .await?;
                    wait().await;
                    Ok(SentCreditSpend {
                        operation: sent.operation,
                        answer,
                    })
                },
            )
            .await
    }

    /// A shield that was sent, and whose outcome nothing shows yet.
    async fn sent(&self, recipient: Option<PaymentAddress>) -> PendingOperation {
        let error = self
            .shield(
                recipient,
                &ScriptedReads::answering(still_possible()),
                timed_out(),
            )
            .await
            .unwrap_err();
        assert_matches!(
            error,
            PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: "deposit from identity",
                refusal: None,
                ..
            }
        );
        self.wallet().pending_operation()
    }

    /// The user gives up on the wallet's one open operation.
    async fn give_up(&self) -> Result<(), GiveUpError> {
        let id = self.wallet().pending_operation().id;
        self.wallet().outbox().give_up(self.wallet(), id).await
    }

    /// Platform proves which of the nullifiers of `record`'s bundle are recorded.
    async fn expect_nullifiers(&mut self, record: &PendingOperation, recorded: [bool; 2]) {
        let signed = signed_identity_shield(record).expect("the stored bytes are the shield");
        expect_nullifiers(&mut self.spend.sdk, signed.actions(), recorded).await;
    }

    /// The account's activity rows.
    async fn rows(&self) -> Vec<ShieldedActivityEntry> {
        activity_rows(&self.coordinator, self.wallet(), self.account).await
    }

    /// The status of the account's one activity row.
    async fn row_status(&self) -> ShieldedActivityStatus {
        let rows = self.rows().await;
        assert_eq!(rows.len(), 1, "one row: {rows:?}");
        rows[0].status
    }

    /// The statuses the host was given of the account's rows, in order.
    fn host_statuses(&self) -> Vec<ShieldedActivityStatus> {
        statuses_given(&self.host)
    }

    /// No recovery record of an older build's kind is written for a shield.
    async fn assert_no_redrive(&self) {
        let store = self.coordinator.store().read().await;
        assert!(store
            .pending_redrives_for_wallet(self.wallet().wallet_id())
            .unwrap()
            .is_empty());
    }
}

#[test]
fn should_store_a_shield_as_its_identity_and_account_under_its_own_tag() {
    let kind = OperationKind::ShieldFromIdentity(IdentityShield {
        identity_id: Identifier::from([5; 32]),
        shielded_account: Some(0x0506_0708),
    });

    assert_eq!(kind.tag(), 23);
    assert_eq!(
        kind.payload(),
        [vec![2], vec![5; 32], vec![8, 7, 6, 5]].concat()
    );
    assert_eq!(OperationKind::decode(23, &kind.payload()), Some(kind));
    // A payload of another version or length is one this build cannot read.
    for unreadable in [
        [vec![3], vec![5; 32], vec![8, 7, 6, 5]].concat(),
        [vec![2], vec![5; 32], vec![8, 7, 6]].concat(),
        [vec![2], vec![5; 32], vec![8, 7, 6, 5, 0]].concat(),
        [vec![2], vec![5; 32]].concat(),
        [vec![1], vec![5; 31]].concat(),
        [vec![1], vec![5; 33]].concat(),
        vec![],
    ] {
        assert_eq!(OperationKind::decode(23, &unreadable), None);
    }
}

/// The payload an earlier build wrote names no shielded account. It reads as such, and goes back
/// into the store as it was.
#[test]
fn should_read_a_shield_an_earlier_build_stored_and_write_it_back_unchanged() {
    let stored = [vec![1], vec![5; 32]].concat();

    let kind = OperationKind::decode(23, &stored);

    assert_eq!(
        kind,
        Some(OperationKind::ShieldFromIdentity(IdentityShield {
            identity_id: Identifier::from([5; 32]),
            shielded_account: None,
        }))
    );
    assert_eq!(kind.unwrap().payload(), stored);
}

/// A shield that was sent and not confirmed stays recorded with the exact bytes it signed, and
/// only there: no recovery record of an older build's kind is written.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_an_unconfirmed_shield_recorded_with_its_signed_bytes() {
    for recipient in recipients() {
        let fixture = Fixture::new().await;

        let record = fixture.sent(recipient).await;

        let identity_id = fixture.spend.identity_id;
        let shield = IdentityShield {
            identity_id,
            shielded_account: Some(SHIELDED_ACCOUNT),
        };
        assert_eq!(record.kind, OperationKind::ShieldFromIdentity(shield));
        assert_eq!(record.intent_key, CreditSpend::Shield(shield).intent_key());
        assert!(record.gates.is_empty());
        assert_eq!(record.state, OperationState::Dispatched);
        assert_eq!(record.attempts.len(), 1);
        assert_ne!(record.attempts[0].dispatch, DispatchState::NotYet);
        let signed = signed_identity_shield(&record).expect("the stored bytes are the shield");
        assert_eq!(signed.identity_id(), identity_id);
        assert_eq!(signed.nonce(), FIRST_NONCE);
        assert_eq!(signed.amount(), AMOUNT);
        // What a host is shown.
        let shown =
            PendingOperationInfo::of(&OperationSummary::of(&record), &ResumePolicy::DEFAULT).kind;
        assert_eq!(
            shown,
            PendingOperationKind::ShieldFromIdentity { identity_id }
        );
        assert_eq!(shown.stored_tag(), 23);

        fixture.assert_no_redrive().await;
        let rows = fixture.rows().await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, ShieldedActivityStatus::Pending);
        assert_eq!(rows[0].amount, AMOUNT);
        assert_eq!(
            rows[0].kind,
            match recipient {
                None => ShieldedActivityKind::ShieldFromIdentity {
                    identity_id: identity_id.to_buffer()
                },
                Some(_) => ShieldedActivityKind::Sent,
            }
        );
        assert_eq!(fixture.host_statuses(), [ShieldedActivityStatus::Pending]);
    }
}

/// The host gets the pending row once the record outlives a stop and before anything is sent. A
/// stop before that leaves it no row that nothing settles.
#[tokio::test(flavor = "multi_thread")]
async fn should_give_the_host_the_pending_row_between_the_claim_and_the_first_send() {
    let fixture = Fixture::new().await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (host, stages) = (Arc::clone(&fixture.host), Arc::clone(&seen));
    fixture.wallet().outbox().on_stage(move |stage| {
        let given = statuses_given(&host).len();
        stages.lock().unwrap().push((stage, given));
    });

    fixture.sent(None).await;

    let seen = seen.lock().unwrap();
    assert_eq!(
        seen[..4],
        [
            (Stage::Reserved, 0),
            (Stage::BytesStored, 0),
            (Stage::DispatchClaimed, 1),
            (Stage::Dispatched, 1),
        ]
    );
}

/// One shield from an identity is in flight at a time, whoever it pays. Another kind of spend is
/// another payment: it is not held, and signs over the next nonce.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_second_shield_of_the_identity_and_no_withdrawal() {
    let fixture = Fixture::new().await;
    let first = fixture.sent(None).await;
    assert_eq!(fixture.spend.signer.asked().len(), 1);

    for recipient in recipients() {
        let refused = fixture
            .shield(
                recipient,
                &ScriptedReads::answering(still_possible()),
                timed_out(),
            )
            .await
            .unwrap_err();

        assert_matches!(
            &refused,
            PlatformWalletError::PendingOperationInProgress { operation }
                if *operation == first.id.to_string()
        );
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    }
    assert_eq!(fixture.spend.signer.asked().len(), 1);
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Pending);

    fixture.spend.withdraw().await.unwrap_err();
    let mut nonces: Vec<u64> = fixture
        .wallet()
        .open_operations()
        .iter()
        .map(|record| signed_identity_nonce(record).unwrap().1)
        .collect();
    // Both records are of the same second, so they come in either order.
    nonces.sort_unstable();
    assert_eq!(nonces, [FIRST_NONCE, FIRST_NONCE + 1]);
}

/// A second shield does not wait for the call of the first to return: that one can be waiting for
/// its result for minutes, and its record refuses the second at once.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_second_shield_while_the_call_of_the_first_still_runs() {
    let fixture = Fixture::new().await;
    let (sent, answered) = (Notify::new(), Notify::new());
    let reads = ScriptedReads::answering(still_possible());
    let mut first = pin!(fixture.shield_awaited(None, &reads, timed_out(), async || {
        sent.notify_one();
        answered.notified().await;
    }));
    tokio::select! {
        biased;
        ended = first.as_mut() => panic!("ended before its answer: {ended:?}"),
        () = sent.notified() => {}
    }
    let recorded = fixture.wallet().pending_operation();

    for recipient in recipients() {
        let refused = timeout(
            Duration::from_secs(30),
            fixture.shield(recipient, &reads, timed_out()),
        )
        .await
        .expect("does not wait for the first")
        .unwrap_err();

        assert_matches!(
            &refused,
            PlatformWalletError::PendingOperationInProgress { operation }
                if *operation == recorded.id.to_string()
        );
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    }

    answered.notify_one();
    first.await.unwrap_err();
    assert_eq!(fixture.spend.signer.asked().len(), 1);
    assert_eq!(fixture.wallet().pending_operation().id, recorded.id);
}

/// Two shields asked for while another spend of the pool runs. The first executes and is closed
/// before the second gets to look, so no open record is left to refuse it: it is told that the
/// first executed, and nothing more is signed.
#[tokio::test(flavor = "multi_thread")]
async fn should_shield_once_when_two_calls_waited_for_another_spend() {
    let fixture = Fixture::new().await;
    let reads = ScriptedReads::in_block(0, 0);
    let another_spend = fixture.wallet().shielded().funding.lock().await;
    let mut calls = [(); 2].map(|()| Box::pin(fixture.shield(None, &reads, timed_out())));
    for call in &mut calls {
        timeout(Duration::from_millis(300), call)
            .await
            .expect_err("waits for the other spend");
    }
    drop(another_spend);
    let [first, second] = calls;

    first.await.expect("the first shield executed");
    assert!(fixture.wallet().open_operations().is_empty());
    let refused = second.await.unwrap_err();

    assert_matches!(
        &refused,
        PlatformWalletError::EarlierOperationExecuted { .. }
    );
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(fixture.spend.signer.asked().len(), 1);
}

/// The nonce of the first shield is used and its nullifiers cannot be read (the mock expects no
/// such read): the first may have executed, so a second one is refused by its name, not with the
/// read's own error, and nothing is signed.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_second_shield_while_the_nullifiers_of_the_first_cannot_be_read() {
    let fixture = Fixture::new().await;
    let first = fixture.sent(None).await;

    for recipient in recipients() {
        let refused = fixture
            .shield(
                recipient,
                &ScriptedReads::answering(consumed_by(0)),
                timed_out(),
            )
            .await
            .unwrap_err();

        assert_matches!(
            &refused,
            PlatformWalletError::PendingOperationInProgress { operation }
                if *operation == first.id.to_string()
        );
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    }
    assert_eq!(fixture.spend.signer.asked().len(), 1);
    assert_eq!(
        fixture.wallet().pending_operation().state,
        OperationState::Dispatched
    );
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Pending);
}

/// A proved block holding the shield closes it over the identity's proved balance, though its
/// result wait established nothing, which the evidence says. The row gets the fee and waits for the
/// scan, which confirms it with the note's height.
#[tokio::test(flavor = "multi_thread")]
async fn should_succeed_when_a_proved_block_holds_the_shield() {
    let fixture = Fixture::new().await;
    let reads = ScriptedReads::in_block(0, 0).charging(123);

    let shielded = fixture
        .shield(None, &reads, timed_out())
        .await
        .expect("the shield executed");

    assert_eq!(shielded.value, CREDITS_ON_PLATFORM);
    assert_eq!(
        shielded.evidence,
        WriteEvidence::absent(WriteStep::ShieldFromIdentity, AbsentWait::ProvedByLaterRead)
    );
    assert_eq!(fixture.spend.balance().await, CREDITS_ON_PLATFORM);
    assert!(fixture.wallet().open_operations().is_empty());
    assert_eq!(fixture.rows().await[0].fee, Some(123));
    assert_eq!(
        fixture.host_statuses(),
        [ShieldedActivityStatus::Pending; 2],
        "as it is sent, and with its fee"
    );
}

/// The balance the result wait proved is reported with what that wait established, though the
/// wallet's own read of the balance failed and the record stays open for that.
#[tokio::test(flavor = "multi_thread")]
async fn should_report_the_balance_and_the_evidence_of_the_result_wait() {
    let fixture = Fixture::new().await;
    let identity_id = fixture.spend.identity_id;
    let proved = 41_000_000;
    let waited = WaitedResult {
        result: StateTransitionProofResult::VerifiedPartialIdentity(proved_identity(
            identity_id,
            Some(proved),
        )),
        wait: waited_at(metadata(9)),
    };

    // The mock proves the balance at height 0, before the block that holds the shield.
    let shielded = fixture
        .shield(
            None,
            &ScriptedReads::in_block(0, 8),
            SpendAnswer::Waited(Ok(waited)),
        )
        .await
        .expect("the shield executed");

    assert_eq!(shielded.value, proved);
    assert_eq!(
        shielded.evidence,
        WriteEvidence::waited(WriteStep::ShieldFromIdentity, waited_at(metadata(9)))
    );
    assert_eq!(fixture.spend.balance().await, proved);
    assert_eq!(fixture.wallet().open_operations().len(), 1);
}

/// A shield a block holds with an error paid its fee and shielded nothing: the balance is read
/// again, and no scan ever sees its note, so the row is failed here, once.
#[tokio::test(flavor = "multi_thread")]
async fn should_fail_the_row_when_a_proved_block_holds_the_shield_with_an_error() {
    for recipient in recipients() {
        let fixture = Fixture::new().await;

        let error = fixture
            .shield(recipient, &ScriptedReads::in_block(40_000, 0), timed_out())
            .await
            .unwrap_err();

        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::ShieldedBroadcastFailed(reason)
                if reason.contains("its fee was paid and nothing was shielded")
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
        assert_eq!(fixture.spend.balance().await, CREDITS_ON_PLATFORM);
        assert!(fixture.wallet().open_operations().is_empty());
        assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Failed);
        assert_eq!(
            fixture.host_statuses(),
            [
                ShieldedActivityStatus::Pending,
                ShieldedActivityStatus::Failed
            ]
        );
    }
}

/// The nonce is used and the bundle's nullifiers are recorded: the shield executed. A read from
/// before the block that showed the nonce says so as well.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_a_shield_as_landed_when_its_nullifiers_are_recorded() {
    for consumed_by_height in [0, 7] {
        let mut fixture = Fixture::new().await;
        let record = fixture.sent(None).await;
        fixture.expect_nullifiers(&record, [true, true]).await;

        let resolution = fixture
            .spend
            .resolve(
                &record,
                &ScriptedReads::answering(consumed_by(consumed_by_height)),
            )
            .await;

        assert_matches!(
            resolution,
            Resolution::Closed(OperationState::Landed { .. })
        );
        assert_eq!(fixture.spend.balance().await, CREDITS_ON_PLATFORM);
        assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Pending);
    }
}

/// The result wait told nothing, and a later look proves that the shield executed: its row gets the
/// fee the block charged. A look that proves it by the shield's nullifiers looks the block result up
/// once more for it.
#[tokio::test(flavor = "multi_thread")]
async fn should_give_the_row_its_fee_when_a_later_look_proves_the_shield_executed() {
    for (case, reads, lookups) in [
        (
            "by its block result",
            ScriptedReads::in_block(0, 0).charging(123),
            1,
        ),
        (
            "by its nullifiers",
            ScriptedReads::in_block_seen_late(consumed_by(0), 0, 123),
            2,
        ),
    ] {
        let mut fixture = Fixture::new().await;
        let record = fixture.sent(None).await;
        fixture.expect_nullifiers(&record, [true, true]).await;

        let resolution = fixture.spend.resolve(&record, &reads).await;

        assert_matches!(
            resolution,
            Resolution::Closed(OperationState::Landed { .. }),
            "{case}"
        );
        let rows = fixture.rows().await;
        assert_eq!(rows.len(), 1, "{case}");
        assert_eq!(rows[0].fee, Some(123), "{case}");
        assert_eq!(reads.looked_up(), lookups, "{case}");
        assert_eq!(
            rows_on_disk(&fixture.host, fixture.wallet()).last(),
            Some(&rows[0]),
            "{case}"
        );
    }
}

/// The nonce is used and none of the bundle's nullifiers is recorded: another transition used
/// it. Nothing was shielded, the row says so, and the identity can shield again.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_a_shield_as_not_executed_when_its_nullifiers_are_absent() {
    for recipient in recipients() {
        let mut fixture = Fixture::new().await;
        let record = fixture.sent(recipient).await;
        let before = fixture.spend.balance().await;
        fixture.expect_nullifiers(&record, [false, false]).await;

        let resolution = fixture
            .spend
            .resolve(&record, &ScriptedReads::answering(consumed_by(0)))
            .await;

        assert_matches!(
            resolution,
            Resolution::Closed(OperationState::CannotLand {
                reason: CannotLandReason::EffectAbsent,
                ..
            })
        );
        assert_eq!(fixture.spend.balance().await, before);
        assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Failed);
        assert_eq!(
            fixture.host_statuses(),
            [
                ShieldedActivityStatus::Pending,
                ShieldedActivityStatus::Failed
            ]
        );

        fixture
            .shield(recipient, &ScriptedReads::in_block(0, 0), timed_out())
            .await
            .expect("the identity shields again");
        assert_eq!(fixture.rows().await.len(), 2);
    }
}

/// A node behind the block that used the nonce shows the pool from before it, which tells
/// nothing, however old the record is.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_a_shield_open_when_its_nullifiers_are_read_before_the_nonce_was_used() {
    let mut fixture = Fixture::new().await;
    let sent = fixture.sent(None).await;
    let id = fixture
        .wallet()
        .recorded_ago(sent, ATTRIBUTION_WINDOW.as_secs() + 1);
    let record = fixture.wallet().stored_operation(id);
    // The mock proves at height 0.
    fixture.expect_nullifiers(&record, [false, false]).await;

    let resolution = fixture
        .spend
        .resolve(&record, &ScriptedReads::answering(consumed_by(1)))
        .await;

    assert_matches!(
        resolution,
        Resolution::NotYetAttributed {
            consumed_by_height: 1
        }
    );
    assert_eq!(
        fixture.wallet().stored_operation(id).state,
        OperationState::Dispatched
    );
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Pending);
}

/// Nullifiers of which only some are recorded are no bundle's: nothing tells the outcome. The look
/// that first finds the nonce used leaves the record open. One made once the recheck gap has
/// passed closes it, over the identity's balance read again, as the shield may have executed, and
/// the row says that nothing tells the outcome.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_judge_a_shield_only_some_of_whose_nullifiers_are_recorded() {
    let mut fixture = Fixture::new().await;
    let sent = fixture.sent(None).await;
    let id = fixture
        .wallet()
        .recorded_ago(sent, ATTRIBUTION_WINDOW.as_secs() + 1);
    let record = fixture.wallet().stored_operation(id);
    fixture.expect_nullifiers(&record, [true, false]).await;
    let reads = ScriptedReads::answering(consumed_by(0));

    assert_matches!(
        fixture.spend.resolve(&record, &reads).await,
        Resolution::NotYetAttributed {
            consumed_by_height: 0
        }
    );
    assert_eq!(fixture.wallet().pending_operation().id, id);
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Pending);
    assert_ne!(fixture.spend.balance().await, CREDITS_ON_PLATFORM);

    fixture.wallet().pass_the_recheck_gap(id);

    assert_matches!(
        fixture.spend.resolve(&record, &reads).await,
        Resolution::Closed(OperationState::Unattributed { .. })
    );
    assert_eq!(fixture.spend.balance().await, CREDITS_ON_PLATFORM);
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Unknown);
}

/// The caller asks for a shield again without having heard that the first one executed: it is
/// told, once, and nothing is signed.
#[tokio::test(flavor = "multi_thread")]
async fn should_report_an_earlier_shield_that_executed_instead_of_shielding_again() {
    let fixture = Fixture::new().await;
    let first = fixture.sent(None).await;

    let error = fixture
        .shield(None, &ScriptedReads::in_block(0, 0), timed_out())
        .await
        .unwrap_err();

    assert_matches!(
        &error,
        PlatformWalletError::EarlierOperationExecuted { operation }
            if *operation == first.id.to_string()
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(fixture.spend.signer.asked().len(), 1);
    assert!(fixture.wallet().open_operations().is_empty());
}

/// A bundle that is not proved or signed leaves nothing sent: no record, no row, and the
/// identity's next transition gets the nonce.
#[tokio::test(flavor = "multi_thread")]
async fn should_leave_no_trace_of_a_shield_that_is_not_signed() {
    let fixture = Fixture::new().await;

    let error = fixture
        .wallet()
        .shield_from_identity_with(
            &ScriptedReads::unreachable(),
            fixture.request(None),
            async |unsigned| {
                assert_eq!(unsigned.nonce, FIRST_NONCE);
                Err(PlatformWalletError::ShieldedBuildError(
                    "the user declined".to_string(),
                ))
            },
            async |_| unreachable!("nothing is sent"),
        )
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::ShieldedBuildError(_)
    );
    assert!(fixture.wallet().open_operations().is_empty());
    assert!(fixture.rows().await.is_empty());
    assert!(fixture.host_statuses().is_empty());
    assert_eq!(fixture.spend.next_transition_nonce().await, FIRST_NONCE);
}

/// The fee of the bytes that were signed is checked before they are recorded as sent.
#[tokio::test(flavor = "multi_thread")]
async fn should_leave_no_trace_of_a_shield_whose_signed_bytes_cost_too_much() {
    let mut fixture = Fixture::new().await;
    let version = PlatformVersion::latest();
    let least = compute_shielded_identity_balance_write_fee(2, version).unwrap();
    let identity_id = fixture.spend.identity_id;
    let mock_sdk = &mut fixture.spend.sdk;
    mock_sdk
        .mock()
        .remove_fetch_expectation::<IdentityBalance, _>(identity_id)
        .await;
    mock_sdk
        .mock()
        .expect_fetch::<IdentityBalance, Identifier>(identity_id, Some(AMOUNT + least))
        .await
        .unwrap();

    let error = fixture
        .shield(None, &ScriptedReads::unreachable(), timed_out())
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::InsufficientIdentityCredits { available, .. }
            if *available == AMOUNT + least
    );
    assert!(fixture.wallet().open_operations().is_empty());
    assert!(fixture.rows().await.is_empty());
}

/// Neither a removal of the wallet nor a stop waits for a proof, and a bind does: it could change
/// the account's keys. A wallet removed meanwhile sends nothing.
#[tokio::test(flavor = "multi_thread")]
async fn should_send_nothing_for_a_wallet_removed_while_the_shield_was_proved() {
    let fixture = Fixture::new().await;
    let wallet = fixture.wallet();

    let error = wallet
        .shield_from_identity_with(
            &ScriptedReads::unreachable(),
            fixture.request(None),
            async |unsigned| {
                assert!(!removal_waits(wallet).await, "a removal goes on");
                assert!(
                    wallet.shielded().funding.try_lock().is_err(),
                    "a bind waits"
                );
                let signed = fixture.signed(None, &unsigned).await;
                wallet
                    .wallet_manager()
                    .write()
                    .await
                    .info_mut(&wallet.wallet_id())
                    .generation = Arc::new(WalletGeneration::new());
                signed
            },
            async |_| unreachable!("nothing is sent"),
        )
        .await
        .unwrap_err();

    assert_matches!(error, PlatformWalletError::WalletRemovedBeforeSend(_));
    assert!(wallet.open_operations().is_empty());
    assert!(fixture.rows().await.is_empty());
    assert!(fixture.host_statuses().is_empty());
}

/// The same once the shield is signed: its record is withdrawn, and the host never hears of its
/// row, which went with the wallet's.
#[tokio::test(flavor = "multi_thread")]
async fn should_send_nothing_for_a_wallet_removed_once_the_shield_was_signed() {
    let fixture = Fixture::new().await;
    let wallet = fixture.wallet();

    let error = wallet
        .shield_from_identity_with(
            &ScriptedReads::unreachable(),
            fixture.request(None),
            async |unsigned| fixture.signed(None, &unsigned).await,
            async |signed| {
                wallet
                    .wallet_manager()
                    .write()
                    .await
                    .info_mut(&wallet.wallet_id())
                    .generation = Arc::new(WalletGeneration::new());
                wallet
                    .identity()
                    .send_signed_credit_spend(wallet, signed)
                    .await
            },
        )
        .await
        .unwrap_err();

    assert_matches!(error, PlatformWalletError::WalletRemovedBeforeSend(_));
    assert!(wallet.open_operations().is_empty());
    assert!(fixture.host_statuses().is_empty());
}

/// A dispatch the store cannot record is not made: the shield was not sent, its record is
/// withdrawn, and its row never reads pending on the host.
#[tokio::test(flavor = "multi_thread")]
async fn should_fail_the_row_of_a_shield_whose_dispatch_could_not_be_recorded() {
    for step in ["record_attempt", "claim_dispatch"] {
        let operations = ScriptedStore::over(Arc::new(InMemoryOutboxStore::new()));
        let fixture = Fixture::keeping(Arc::clone(&operations) as _).await;
        operations.fail(step);

        let error = fixture
            .shield(None, &ScriptedReads::unreachable(), timed_out())
            .await
            .unwrap_err();

        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{step}: {error:?}"
        );
        operations.heal();
        assert!(fixture.wallet().open_operations().is_empty(), "{step}");
        assert_eq!(
            fixture.row_status().await,
            ShieldedActivityStatus::Failed,
            "{step}"
        );
        assert_eq!(
            fixture.host_statuses(),
            [ShieldedActivityStatus::Failed],
            "{step}"
        );
    }
}

/// The block result proves the fee, and the balance is read from a node behind that block, so the
/// record stays open. The row has the fee already: the look that closes the record may find no
/// block result.
#[tokio::test(flavor = "multi_thread")]
async fn should_give_the_row_its_fee_before_the_balance_of_the_identity_is_stored() {
    let mut fixture = Fixture::new().await;
    let record = fixture.sent(None).await;
    fixture.spend.sdk.mock().set_response_height(8);

    let resolution = fixture
        .spend
        .resolve(&record, &ScriptedReads::in_block(0, 9).charging(123))
        .await;

    assert_matches!(resolution, Resolution::NotApplied { .. });
    let on_disk = rows_on_disk(&fixture.host, fixture.wallet());
    assert_eq!(on_disk.last().and_then(|row| row.fee), Some(123));

    fixture.spend.sdk.mock().set_response_height(9);
    let resolution = fixture
        .spend
        .resolve(&record, &ScriptedReads::unreachable())
        .await;

    assert_matches!(
        resolution,
        Resolution::Closed(OperationState::Landed { .. })
    );
    assert_eq!(fixture.rows().await[0].fee, Some(123));
}

/// No node was there to take the shield, so it was not sent. The host has its row failed by the time
/// the record is gone, so a stop at any moment leaves it no pending row that nothing settles.
#[tokio::test(flavor = "multi_thread")]
async fn should_fail_the_row_before_it_withdraws_a_shield_that_was_never_delivered() {
    let operations = ScriptedStore::over(Arc::new(InMemoryOutboxStore::new()));
    let fixture = Fixture::keeping(Arc::clone(&operations) as _).await;
    let when_withdrawn = Arc::new(Mutex::new(Vec::new()));
    let (host, seen) = (Arc::clone(&fixture.host), Arc::clone(&when_withdrawn));
    operations.after("withdraw", move |_| {
        seen.lock().unwrap().push(statuses_given(&host));
    });
    fixture.wallet().send_with_no_node_there(|_| ());

    let error = fixture
        .shield(None, &ScriptedReads::unreachable(), timed_out())
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(
        *when_withdrawn.lock().unwrap(),
        [[
            ShieldedActivityStatus::Pending,
            ShieldedActivityStatus::Failed
        ]]
    );
    assert!(fixture.wallet().open_operations().is_empty());
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Failed);
}

/// No node was there to take the shield, and the host does not take its failed row. The record
/// stays, so the caller is not told that the shield was not sent, and its outcome settles the row.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_the_record_when_the_row_of_a_never_delivered_shield_could_not_be_failed() {
    let fixture = Fixture::new().await;
    let host = Arc::clone(&fixture.host);
    fixture.wallet().send_with_no_node_there(move |stage| {
        if stage == Stage::DispatchClaimed {
            host.refuse_stores(Some(PersistenceErrorKind::Transient));
        }
    });
    let on_disk = || {
        let rows = rows_on_disk(&fixture.host, fixture.wallet());
        rows.last().map(|row| row.status)
    };

    let error = fixture
        .shield(None, &ScriptedReads::unreachable(), timed_out())
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    let record = fixture.wallet().pending_operation();
    assert_eq!(record.state, OperationState::Dispatched);
    assert_eq!(on_disk(), Some(ShieldedActivityStatus::Pending));

    fixture.host.refuse_stores(None);
    let resolution = fixture
        .spend
        .resolve(
            &record,
            &ScriptedReads::answering(TransitionOutcome::CannotExecute(
                CannotExecuteReason::InputUsed,
            )),
        )
        .await;

    assert_matches!(
        resolution,
        Resolution::Closed(OperationState::CannotLand { .. })
    );
    assert_eq!(on_disk(), Some(ShieldedActivityStatus::Failed));
}

/// A node's refusal is its word, not a proof: the record stays open with its row, and the host is
/// told that the shield may have been sent and why it was refused.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_a_shield_a_node_refused_and_name_the_refusal() {
    let fixture = Fixture::new().await;

    let error = fixture
        .shield(
            None,
            &ScriptedReads::answering(still_possible()),
            SpendAnswer::RefusedOnArrival(insufficient_balance()),
        )
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(
        error.consensus_error(),
        Some(&insufficient_balance_refusal())
    );
    assert_matches!(
        error,
        PlatformWalletError::ShieldedSpendUnconfirmed {
            refusal: Some(_),
            ..
        }
    );
    assert_eq!(fixture.wallet().open_operations().len(), 1);
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Pending);
}

/// A shield the network no longer takes, as when the pool is switched off, is refused unpaid each
/// time it is sent again. Its nonce stays unused, so nothing settles it: the record stays open
/// until the user gives up on it, and then the identity can shield again.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_a_shield_the_network_no_longer_takes_until_the_user_gives_up() {
    let mut fixture = Fixture::new().await;
    let sent = fixture.sent(None).await;
    let id = fixture
        .wallet()
        .recorded_ago(sent, UNADMITTED_SETTLE_TIME.as_secs() + 1);
    let record = fixture.wallet().stored_operation(id);
    refuse_broadcasts_of(
        &mut fixture.spend.sdk,
        &record,
        &insufficient_balance_refusal(),
    );

    let reads = ScriptedReads::answering(still_possible());
    fixture.spend.look_at(&reads, now()).await;

    assert_eq!(fixture.wallet().pending_operation().id, id);
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Pending);

    fixture.give_up().await.unwrap();
    fixture.sent(None).await;
}

/// Nothing looks for the outcome of a shield the user gave up on: its row reads unknown, for the
/// wallet and for the host, as soon as the record is closed.
#[tokio::test(flavor = "multi_thread")]
async fn should_show_a_shield_the_user_gave_up_on_as_unknown() {
    for recipient in recipients() {
        let fixture = Fixture::new().await;
        fixture.sent(recipient).await;

        fixture.give_up().await.unwrap();

        assert!(fixture.wallet().open_operations().is_empty());
        assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Unknown);
        assert_eq!(
            fixture.host_statuses(),
            [
                ShieldedActivityStatus::Pending,
                ShieldedActivityStatus::Unknown
            ]
        );
    }
}

/// The shield executed and the scan saw its note before the user gave up on it: the row stays
/// confirmed, also the one an account's first scan derives, which has neither a height nor a time.
/// The host is handed it as it is before the record goes, as the scan's own write may be refused.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_the_row_of_a_shield_a_scan_confirmed_when_the_user_gives_up() {
    for block_height in [Some(90), None] {
        let fixture = Fixture::new().await;
        fixture.sent(None).await;
        let mut row = fixture.rows().await.remove(0);
        row.status = ShieldedActivityStatus::Confirmed;
        row.block_height = block_height;
        if block_height.is_none() {
            row.created_at_ms = 0;
        }
        let store = fixture.coordinator.store();
        store
            .write()
            .await
            .save_activity(fixture.id(), &row)
            .unwrap();

        fixture.give_up().await.unwrap();

        assert!(fixture.wallet().open_operations().is_empty());
        let on_disk = rows_on_disk(&fixture.host, fixture.wallet());
        assert_eq!(on_disk.last(), Some(&row));
        assert_eq!(fixture.rows().await, [row]);
    }
}

/// The host refuses the row of a shield the user gives up on: the record stays open and the user
/// gives up again, so the host is not left with a pending row that nothing remembers.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_give_up_on_a_shield_until_the_host_has_its_unknown_row() {
    let fixture = Fixture::new().await;
    fixture.sent(None).await;
    fixture
        .host
        .refuse_stores(Some(PersistenceErrorKind::Transient));

    assert_matches!(fixture.give_up().await, Err(GiveUpError::NotWritten(_)));

    assert_eq!(fixture.wallet().open_operations().len(), 1);
    fixture.host.refuse_stores(None);
    fixture.host.clear_stored();

    fixture.give_up().await.unwrap();

    assert!(fixture.wallet().open_operations().is_empty());
    // What the host refused may be handed to it once more, before this.
    assert_eq!(
        fixture.host_statuses().last(),
        Some(&ShieldedActivityStatus::Unknown)
    );
}

/// No node was there to take the shield, and the host refused its failed row, for now or for good.
/// The wallet's own row reads failed, which giving up does not change; the record still stays until
/// the host has that row, or the host would be left with a pending one that nothing remembers.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_give_up_on_a_shield_until_the_host_has_its_failed_row() {
    for refusal in [PersistenceErrorKind::Transient, PersistenceErrorKind::Fatal] {
        let fixture = Fixture::new().await;
        let host = Arc::clone(&fixture.host);
        fixture.wallet().send_with_no_node_there(move |stage| {
            if stage == Stage::DispatchClaimed {
                host.refuse_stores(Some(refusal));
            }
        });
        let on_disk = || {
            let rows = rows_on_disk(&fixture.host, fixture.wallet());
            rows.last().map(|row| row.status)
        };
        fixture
            .shield(None, &ScriptedReads::unreachable(), timed_out())
            .await
            .unwrap_err();
        assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Failed);

        for _ in 0..2 {
            assert_matches!(
                fixture.give_up().await,
                Err(GiveUpError::NotWritten(_)),
                "{refusal:?}"
            );
            assert_eq!(fixture.wallet().open_operations().len(), 1, "{refusal:?}");
            assert_eq!(on_disk(), Some(ShieldedActivityStatus::Pending));
        }

        fixture.host.refuse_stores(None);
        fixture.give_up().await.unwrap();

        assert!(fixture.wallet().open_operations().is_empty());
        assert_eq!(
            on_disk(),
            Some(ShieldedActivityStatus::Failed),
            "{refusal:?}"
        );
    }
}

/// A shield an earlier process sent, given up on before the shielded keys are bound: its row is out
/// of reach, so the record stays open and the row as it is until they are.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_give_up_on_a_shield_whose_row_is_out_of_reach() {
    let operations = Arc::new(InMemoryOutboxStore::new());
    let before = Fixture::keeping(Arc::clone(&operations) as Arc<dyn OutboxStore>).await;
    before.sent(None).await;
    let fixture = Fixture::unbound(operations, before.rows().await).await;

    assert_matches!(
        fixture.give_up().await,
        Err(GiveUpError::NotWritten(
            ApplyError::ShieldedAccountNotBound {
                account: SHIELDED_ACCOUNT
            }
        ))
    );

    assert_eq!(fixture.wallet().open_operations().len(), 1);
    assert!(fixture.host_statuses().is_empty());

    fixture.bind().await;
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Pending);
    fixture.give_up().await.unwrap();

    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Unknown);
    assert_eq!(fixture.host_statuses(), [ShieldedActivityStatus::Unknown]);
}

/// The host refuses the settled row: the record stays open and settles it again, so a restart
/// never leaves the host a pending row that nothing remembers.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_the_record_open_until_the_host_has_the_settled_row() {
    let mut fixture = Fixture::new().await;
    let record = fixture.sent(None).await;
    fixture.expect_nullifiers(&record, [false, false]).await;
    let reads = ScriptedReads::answering(consumed_by(0));
    fixture
        .host
        .refuse_stores(Some(PersistenceErrorKind::Transient));

    let resolution = fixture.spend.resolve(&record, &reads).await;

    assert_matches!(resolution, Resolution::NotApplied { .. });
    assert_eq!(fixture.wallet().open_operations().len(), 1);

    fixture.host.refuse_stores(None);
    let resolution = fixture.spend.resolve(&record, &reads).await;

    assert_matches!(resolution, Resolution::Closed(_));
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Failed);
    assert_eq!(
        fixture.host_statuses().last(),
        Some(&ShieldedActivityStatus::Failed)
    );
}

/// After a restart the record is looked at before the shielded keys are bound: its row is out of
/// reach until then, and the record waits for it.
#[tokio::test(flavor = "multi_thread")]
async fn should_settle_the_row_of_an_earlier_process_once_the_wallet_is_bound() {
    let before = Fixture::new().await;
    let sent = before.sent(None).await;
    let rows = before.rows().await;
    let mut fixture = Fixture::unbound(Arc::new(InMemoryOutboxStore::new()), rows).await;
    let id = fixture.wallet().recorded_ago(sent, 0);
    let record = fixture.wallet().stored_operation(id);
    fixture.expect_nullifiers(&record, [false, false]).await;
    let reads = ScriptedReads::answering(consumed_by(0));

    let resolution = fixture.spend.resolve(&record, &reads).await;

    assert_matches!(resolution, Resolution::NotApplied { .. });
    assert!(fixture.host_statuses().is_empty());

    fixture.bind().await;
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Pending);
    let resolution = fixture.spend.resolve(&record, &reads).await;

    assert_matches!(resolution, Resolution::Closed(_));
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Failed);
    assert_eq!(fixture.host_statuses(), [ShieldedActivityStatus::Failed]);
}

/// The wallet is bound without the account the shield's row is of: the row is out of reach, so the
/// record waits, whatever its outcome, and settles the row once that account is bound again.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_the_record_open_while_the_account_of_its_row_is_not_bound() {
    let operations = Arc::new(InMemoryOutboxStore::new());
    let before = Fixture::unbound_of(
        OTHER_SHIELDED_ACCOUNT,
        Arc::clone(&operations) as Arc<dyn OutboxStore>,
        Vec::new(),
    )
    .await;
    let both = [SHIELDED_ACCOUNT, OTHER_SHIELDED_ACCOUNT];
    before.bind_accounts(&both).await;
    let record = before.sent(None).await;
    let rows = before.rows().await;
    let mut fixture = Fixture::unbound_of(OTHER_SHIELDED_ACCOUNT, operations, rows).await;
    fixture.bind_accounts(&[SHIELDED_ACCOUNT]).await;
    fixture.expect_nullifiers(&record, [false, false]).await;
    let reads = ScriptedReads::answering(consumed_by(0));

    let resolution = fixture.spend.resolve(&record, &reads).await;

    assert_matches!(
        resolution,
        Resolution::NotApplied {
            outcome: OperationState::CannotLand { .. },
            error: ApplyError::ShieldedAccountNotBound {
                account: OTHER_SHIELDED_ACCOUNT
            },
        }
    );
    assert_eq!(fixture.wallet().open_operations().len(), 1);
    assert!(fixture.host_statuses().is_empty());

    fixture.bind_accounts(&both).await;
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Pending);
    let resolution = fixture.spend.resolve(&record, &reads).await;

    assert_matches!(resolution, Resolution::Closed(_));
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Failed);
    assert_eq!(fixture.host_statuses(), [ShieldedActivityStatus::Failed]);
}

/// A row the account no longer has was cleared, and settling the record does not bring it back.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_bring_back_a_cleared_row() {
    let before = Fixture::new().await;
    let sent = before.sent(None).await;
    let mut fixture = Fixture::new().await;
    let id = fixture.wallet().recorded_ago(sent, 0);
    let record = fixture.wallet().stored_operation(id);
    fixture.expect_nullifiers(&record, [false, false]).await;

    let resolution = fixture
        .spend
        .resolve(&record, &ScriptedReads::answering(consumed_by(0)))
        .await;

    assert_matches!(resolution, Resolution::Closed(_));
    assert!(fixture.rows().await.is_empty());
    assert!(fixture.host_statuses().is_empty());
}

/// A shield an older build sent is kept as a recovery record of the shielded store. While it is
/// there a new shield from the identity is refused, before anything is signed or recorded, and
/// once it is settled the identity shields again.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_shield_while_one_an_older_build_sent_is_unresolved() {
    let fixture = Fixture::new().await;
    let identity_id = fixture.spend.identity_id;
    let identity = fixture
        .wallet()
        .identity_to_shield_from(&identity_id)
        .await
        .unwrap();
    let older = fixture
        .signed_shield(None, &identity, 1, 7_000, PlatformVersion::latest())
        .await
        .unwrap();
    let activity_id = [0x77; 32];
    let asked = fixture.spend.signer.asked().len();
    fixture
        .coordinator
        .store()
        .write()
        .await
        .arm_redrive(
            fixture.id(),
            fixtures::redrive(
                activity_id,
                [7; 32],
                vec![],
                older.serialize_to_bytes().unwrap(),
            ),
        )
        .unwrap();
    let error = fixture
        .wallet()
        .shield_from_identity_with(
            &ScriptedReads::unreachable(),
            fixture.request(None),
            async |_| unreachable!("nothing is proved"),
            async |_| unreachable!("nothing is sent"),
        )
        .await
        .unwrap_err();

    assert_matches!(
        error,
        PlatformWalletError::ShieldedIdentityDebitPending { identity_id: of }
            if of == identity_id.to_buffer()
    );
    assert_eq!(fixture.spend.signer.asked().len(), asked);
    assert!(fixture.wallet().open_operations().is_empty());

    fixture
        .coordinator
        .store()
        .write()
        .await
        .clear_redrive(fixture.id(), &activity_id)
        .unwrap();
    fixture.sent(None).await;
    fixture.assert_no_redrive().await;
}
