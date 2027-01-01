//! A shield from Platform addresses as a pending operation, against a mock SDK, scripted proved
//! reads and bundles made without a proof. What it shares with the other spends from Platform
//! addresses is tested there, and the settling of its row with the shield from an identity.

use std::pin::pin;
use std::sync::atomic::Ordering;
use std::sync::Mutex;

use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
use dash_sdk::platform::transition::outcome::{CannotExecuteReason, TransitionOutcome};
use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dpp::address_funds::{AddressFundsFeeStrategyStep, AddressWitness};
use dpp::state_transition::shield_transition::methods::ShieldTransitionMethodsV0;
use dpp::state_transition::shield_transition::v0::ShieldTransitionV0;

use super::*;
use crate::broadcast_outcome::BroadcastDelivery;
use crate::outbox::crash_point::Stage;
use crate::outbox::kind::OperationKind;
use crate::outbox::now;
use crate::outbox::policy::ResumePolicy;
use crate::outbox::record::{CannotLandReason, DispatchState, Gate, OperationSummary};
use crate::outbox::resolve::{Resolution, ATTRIBUTION_WINDOW};
use crate::outbox::store::{InMemoryOutboxStore, OutboxStore};
use crate::outbox::tests::ScriptedStore;
use crate::outbox::view::{PendingOperationInfo, PendingOperationKind};
use crate::test_support::outbox::{
    admit_broadcasts_of, consumed_by, still_possible, ScriptedReads,
};
use crate::test_support::overlap::{assert_waits, Pause};
use crate::test_support::prelude::*;
use crate::test_support::{removal_waits, RecordingPersister, UnreachableProver};
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::network::WaitedResult;
use crate::wallet::platform_wallet::address_spend::fixture::{
    not_enough_funds, Fixture as SpendFixture, ACCOUNT, AMOUNT, FUNDS, FUNDS_AFTER,
    NONCE_ON_PLATFORM,
};
use crate::wallet::platform_wallet::recorded_shield::fixture::{
    activity_rows, expect_nullifiers, recipients, rows_on_disk, statuses_given, timed_out,
    unproved_actions, OTHER_SHIELDED_ACCOUNT, SEED, SHIELDED_ACCOUNT,
};
use crate::wallet::shielded::viewing_key_bind_tests::coordinator_at;
use crate::wallet::shielded::{ShieldedActivityEntry, ShieldedActivityStatus};
use crate::write_evidence::{AbsentWait, WriteEvidence, WriteStep};

/// The wallet of [`SpendFixture`], bound on a shielded coordinator and holding the credits of its
/// two inputs.
struct Fixture {
    spend: SpendFixture,
    coordinator: Arc<NetworkShieldedCoordinator>,
    _dir: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Self {
        Self::keeping(Arc::new(InMemoryOutboxStore::new())).await
    }

    /// A wallet whose pending operations are in `operations`.
    async fn keeping(operations: Arc<dyn OutboxStore>) -> Self {
        let fixture = Self::unfunded(PlatformVersion::latest(), operations).await;
        fixture.hold_the_inputs().await;
        fixture
    }

    /// The same on a network at `version`, with no address that holds credits yet.
    async fn unfunded(version: &'static PlatformVersion, operations: Arc<dyn OutboxStore>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let coordinator = coordinator_at(dir.path());
        let host = RecordingPersister::new().attesting(
            PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES
                .union(PersistenceCapabilities::SHIELDED_FVK_RESTART),
        );
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(dashcore::Network::Testnet)
            .with_version(version)
            .build()
            .unwrap();
        sdk.mock_verified_protocol_version(version.protocol_version)
            .unwrap();
        let spend = SpendFixture::stored_by(sdk, Arc::new(host), operations).await;
        let fixture = Self {
            spend,
            coordinator,
            _dir: dir,
        };
        fixture.bind_account(SHIELDED_ACCOUNT).await;
        fixture
    }

    /// The wallet with the shielded account `account` bound, and no other ordinary one.
    async fn bind_account(&self, account: u32) {
        self.wallet()
            .bind_shielded(&SEED, &[account], &self.coordinator)
            .await
            .unwrap();
        self.spend.store.clear_stored();
    }

    async fn hold_the_inputs(&self) {
        self.hold(&self.spend.inputs).await;
        self.spend.store.clear_stored();
    }

    /// The wallet was shown that Platform holds [`FUNDS`] for each of `addresses`.
    async fn hold(&self, addresses: &[PlatformAddress]) {
        let infos = AddressInfos::from_iter(addresses.iter().map(|&address| {
            (
                address,
                Some(AddressInfo {
                    address,
                    nonce: NONCE_ON_PLATFORM,
                    balance: FUNDS,
                }),
            )
        }));
        self.wallet()
            .platform()
            .reconcile_address_infos(&infos, 0, "test")
            .await;
    }

    fn wallet(&self) -> &Arc<PlatformWallet> {
        &self.spend.wallet
    }

    fn request(recipient: Option<PaymentAddress>) -> ShieldRequest {
        ShieldRequest {
            shielded_account: SHIELDED_ACCOUNT,
            recipient,
            amount: AMOUNT,
            memo: [0; 36],
            max_fee_credits: None,
        }
    }

    fn begin(&self) -> BegunAddressSpend {
        self.wallet()
            .begin_address_spend(AddressSpend::Shield(AddressShield {
                account_index: ACCOUNT,
                shielded_account: Some(SHIELDED_ACCOUNT),
            }))
            .expect("begun")
    }

    /// The transition of `unsigned`, signed over a bundle that is not proved.
    async fn signed<S: Signer<PlatformAddress>>(
        recipient: Option<PaymentAddress>,
        unsigned: UnsignedShield,
        signer: &S,
    ) -> WalletResult<StateTransition> {
        ShieldTransition::try_from_bundle_with_signer(
            unsigned.inputs,
            unproved_actions(SHIELDED_ACCOUNT, recipient, AMOUNT),
            AMOUNT,
            [7; 32],
            vec![8; 7_000],
            [9; 64],
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            signer,
            0,
            unsigned.version,
        )
        .await
        .map_err(PlatformWalletError::shielded_build)
    }

    /// A shield to `recipient` with its real steps apart from the proof, the network answering
    /// `answer` and the proved reads answering as `reads`.
    async fn shield(
        &self,
        recipient: Option<PaymentAddress>,
        reads: &ScriptedReads,
        answer: SpendAnswer,
    ) -> WalletResult<Written<()>> {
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
    ) -> WalletResult<Written<()>> {
        self.shield_from(
            ShieldInputKinds::P2pkhOnly,
            &self.spend.signer,
            recipient,
            reads,
            answer,
            wait,
        )
        .await
    }

    /// The same from the addresses of `kinds`, which `signer` signs for.
    async fn shield_from<S: Signer<PlatformAddress>>(
        &self,
        kinds: ShieldInputKinds,
        signer: &S,
        recipient: Option<PaymentAddress>,
        reads: &ScriptedReads,
        answer: SpendAnswer,
        wait: impl AsyncFnOnce(),
    ) -> WalletResult<Written<()>> {
        let begun = self.begin();
        let spend = begun.spend();
        self.wallet()
            .shield_from_addresses_with(
                reads,
                &self.coordinator,
                begun,
                Self::request(recipient),
                kinds,
                &|address| signer.can_sign_with(address),
                async |unsigned| Self::signed(recipient, unsigned, signer).await,
                async |signed| {
                    let (operation, _) = self
                        .wallet()
                        .send_signed_address_spend(spend, signed)
                        .await?;
                    wait().await;
                    Ok((operation, answer))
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
                operation: SHIELD_FROM_ADDRESSES,
                refusal: None,
                ..
            }
        );
        self.wallet().pending_operation()
    }

    /// Platform proves which of the nullifiers of `record`'s bundle are recorded.
    async fn expect_nullifiers(&mut self, record: &PendingOperation, recorded: [bool; 2]) {
        let (actions, _) = signed_shield(record).expect("the stored bytes are the shield");
        expect_nullifiers(&mut self.spend.sdk, &actions, recorded).await;
    }

    async fn rows(&self) -> Vec<ShieldedActivityEntry> {
        activity_rows(&self.coordinator, self.wallet(), SHIELDED_ACCOUNT).await
    }

    /// The status of the account's one activity row.
    async fn row_status(&self) -> ShieldedActivityStatus {
        let rows = self.rows().await;
        assert_eq!(rows.len(), 1, "one row: {rows:?}");
        rows[0].status
    }

    /// The statuses the host was given of the account's rows, in order.
    fn host_statuses(&self) -> Vec<ShieldedActivityStatus> {
        statuses_given(&self.spend.store)
    }

    /// The wallet's handle no longer names the wallet registered under its id.
    async fn remove_the_wallet(&self) {
        let wallet = self.wallet();
        wallet
            .wallet_manager()
            .write()
            .await
            .info_mut(&wallet.wallet_id())
            .generation = Arc::new(WalletGeneration::new());
    }
}

/// What the shield `record` holds was signed with.
fn shield_of(record: &PendingOperation) -> ShieldTransitionV0 {
    match latest_transition(record).expect("readable") {
        (_, StateTransition::Shield(ShieldTransition::V0(shield)), _) => shield,
        (_, other, _) => panic!("not a shield: {other:?}"),
    }
}

#[track_caller]
fn assert_in_progress(refused: &PlatformWalletError, earlier: &PendingOperation) {
    assert_matches!(
        refused,
        PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == earlier.id.to_string()
    );
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
}

#[test]
fn should_store_a_shield_as_its_accounts_under_its_own_tag() {
    let kind = OperationKind::ShieldFromAddresses(AddressShield {
        account_index: 0x0102_0304,
        shielded_account: Some(0x0506_0708),
    });

    assert_eq!(kind.tag(), 21);
    assert_eq!(kind.payload(), [2, 4, 3, 2, 1, 8, 7, 6, 5]);
    assert_eq!(OperationKind::decode(21, &kind.payload()), Some(kind));
    // A payload of another version or length is one this build cannot read.
    for unreadable in [
        &[3, 4, 3, 2, 1, 8, 7, 6, 5][..],
        &[2, 4, 3, 2, 1, 8, 7, 6],
        &[2, 4, 3, 2, 1, 8, 7, 6, 5, 0],
        &[2, 4, 3, 2, 1],
        &[2, 4, 3, 2],
        &[2],
        &[1, 4, 3, 2],
        &[1, 4, 3, 2, 1, 0],
        &[],
    ] {
        assert_eq!(OperationKind::decode(21, unreadable), None);
    }
}

/// The payload an earlier build wrote names no shielded account. It reads as such, and goes back
/// into the store as it was.
#[test]
fn should_read_a_shield_an_earlier_build_stored_and_write_it_back_unchanged() {
    let stored = [1, 4, 3, 2, 1];

    let kind = OperationKind::decode(21, &stored);

    assert_eq!(
        kind,
        Some(OperationKind::ShieldFromAddresses(AddressShield {
            account_index: 0x0102_0304,
            shielded_account: None,
        }))
    );
    assert_eq!(kind.unwrap().payload(), stored);
}

/// A shield that was sent and not confirmed stays recorded with the exact bytes it signed, and
/// holds the address it takes from.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_an_unconfirmed_shield_recorded_with_its_signed_bytes() {
    for recipient in recipients() {
        let fixture = Fixture::new().await;

        let record = fixture.sent(recipient).await;

        let shield = AddressShield {
            account_index: ACCOUNT,
            shielded_account: Some(SHIELDED_ACCOUNT),
        };
        assert_eq!(record.kind, OperationKind::ShieldFromAddresses(shield));
        assert_eq!(record.intent_key, AddressSpend::Shield(shield).intent_key());
        let [input, _] = fixture.spend.inputs;
        assert_eq!(record.gates, [Gate::PlatformAddress(input)]);
        assert_eq!(record.state, OperationState::Dispatched);
        assert_eq!(record.attempts.len(), 1);
        assert_ne!(record.attempts[0].dispatch, DispatchState::NotYet);
        let signed = shield_of(&record);
        assert_eq!(signed.amount, AMOUNT);
        assert_eq!(
            signed.inputs.keys().copied().collect::<Vec<_>>(),
            [input],
            "one address covers it"
        );
        let (nonce, claimed) = signed.inputs[&input];
        assert_eq!(nonce, NONCE_ON_PLATFORM + 1);
        assert!(claimed > AMOUNT, "it covers the fee as well");
        // What a host is shown.
        let shown =
            PendingOperationInfo::of(&OperationSummary::of(&record), &ResumePolicy::DEFAULT).kind;
        assert_eq!(
            shown,
            PendingOperationKind::ShieldFromAddresses {
                account_index: ACCOUNT
            }
        );
        assert_eq!(shown.stored_tag(), 21);

        let rows = fixture.rows().await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, ShieldedActivityStatus::Pending);
        assert_eq!(rows[0].amount, AMOUNT);
        assert_eq!(rows[0].fee, None);
        assert_eq!(
            rows[0].kind,
            match recipient {
                None => ShieldedActivityKind::Shield,
                Some(_) => ShieldedActivityKind::Sent,
            }
        );
        assert_eq!(fixture.host_statuses(), [ShieldedActivityStatus::Pending]);
    }
}

/// No nonce is used yet: the shield can still execute, and what is sent again are the very bytes
/// that were signed first.
#[tokio::test(flavor = "multi_thread")]
async fn should_send_the_same_bytes_again_while_the_shield_can_execute() {
    let fixture = Fixture::new().await;
    let record = fixture.sent(None).await;

    let resolution = fixture
        .spend
        .resolve(&record, &ScriptedReads::answering(still_possible()))
        .await;
    assert_matches!(resolution, Resolution::StillPossible);

    // This network admits the bytes of the record, and no others.
    let mut network = dash_sdk::Sdk::new_mock();
    admit_broadcasts_of(&mut network, &record);
    let delivery = fixture
        .wallet()
        .outbox()
        .rebroadcast_once(&network, fixture.wallet(), record.id)
        .await
        .expect("sent again");

    assert_matches!(delivery, BroadcastDelivery::Admitted);
    let kept = fixture.wallet().pending_operation();
    assert_eq!((kept.id, kept.rebroadcasts), (record.id, 1));
    assert_eq!(kept.attempts.len(), 1);
    assert_eq!(fixture.spend.signer.asked(), 1);
}

/// The host gets the pending row once the record outlives a stop and before anything is sent. A
/// stop before that leaves it no row that nothing settles.
#[tokio::test(flavor = "multi_thread")]
async fn should_give_the_host_the_pending_row_between_the_claim_and_the_first_send() {
    let fixture = Fixture::new().await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (host, stages) = (Arc::clone(&fixture.spend.store), Arc::clone(&seen));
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

/// One shield of the account is in flight at a time, whoever it pays, and it holds the address it
/// takes from against every other spend. A shield from another account is another payment.
#[tokio::test(flavor = "multi_thread")]
async fn should_hold_its_account_and_its_address_while_it_may_execute() {
    let fixture = Fixture::new().await;
    let first = fixture.sent(None).await;
    let signed = fixture.spend.signer.asked();
    let reads = ScriptedReads::answering(still_possible());

    for recipient in recipients() {
        let refused = fixture
            .shield(recipient, &reads, timed_out())
            .await
            .unwrap_err();
        assert_in_progress(&refused, &first);
    }
    let [held, _] = fixture.spend.inputs;
    for (case, refused) in [
        ("a transfer", fixture.spend.transfer().await.unwrap_err()),
        ("a withdrawal", fixture.spend.withdraw().await.unwrap_err()),
        (
            "an identity top-up",
            fixture
                .wallet()
                .top_up_identity_from_addresses(
                    &Identifier::from([9; 32]),
                    [(held, AMOUNT)],
                    &fixture.spend.signer,
                    None,
                )
                .await
                .unwrap_err(),
        ),
    ] {
        assert_matches!(
            refused,
            PlatformWalletError::PendingOperationInProgress { .. },
            "{case}"
        );
        assert_eq!(
            refused.payment_delivery(),
            PaymentDelivery::NotSent,
            "{case}"
        );
    }
    assert_eq!(fixture.spend.signer.asked(), signed);
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Pending);

    let of_another_account = AddressSpend::Shield(AddressShield {
        account_index: ACCOUNT + 1,
        shielded_account: Some(SHIELDED_ACCOUNT),
    });
    fixture
        .wallet()
        .settle_before_a_request(&reads, of_another_account.intent_key(), &[])
        .await
        .expect("not held");
}

/// The wallet chooses the inputs, so a shield is refused while another operation holds any address
/// of the account: made again, it would otherwise go out from the addresses that one left.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_shield_around_an_address_that_is_held() {
    let fixture = Fixture::new().await;
    fixture
        .spend
        .withdraw_of(ACCOUNT, fixture.spend.second_input())
        .await
        .unwrap_err();
    let withdrawal = fixture.wallet().pending_operation();

    let refused = fixture
        .shield(
            None,
            &ScriptedReads::answering(still_possible()),
            timed_out(),
        )
        .await
        .unwrap_err();

    assert_in_progress(&refused, &withdrawal);
    assert!(fixture.rows().await.is_empty());
}

/// A second shield does not wait for the call of the first to return: that one can be waiting for
/// its result for minutes, and its record refuses the second at once.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_second_shield_while_the_call_of_the_first_still_runs() {
    let fixture = Fixture::new().await;
    let answer = Pause::default();
    let reads = ScriptedReads::answering(still_possible());
    let mut first =
        pin!(fixture.shield_awaited(None, &reads, timed_out(), async || answer.hold().await));
    answer.reached_by(first.as_mut()).await;
    let recorded = fixture.wallet().pending_operation();

    let refused = tokio::time::timeout(
        Duration::from_secs(30),
        fixture.shield(None, &reads, timed_out()),
    )
    .await
    .expect("does not wait for the first")
    .unwrap_err();

    assert_in_progress(&refused, &recorded);
    answer.release();
    first.await.unwrap_err();
    assert_eq!(fixture.spend.signer.asked(), 1);
}

/// Two shields asked for while another spend of the pool runs. The first executes and is closed
/// before the second gets to look, so no open record is left to refuse it: it is told that the
/// first executed, and nothing more is signed.
#[tokio::test(flavor = "multi_thread")]
async fn should_shield_once_when_two_calls_waited_for_another_spend() {
    let mut fixture = Fixture::new().await;
    fixture.spend.expect_input_after().await;
    // The nonces are read from the same answer, which holds enough for the shield.
    let reads = ScriptedReads::in_block(0, 0);
    let another_spend = fixture.wallet().shielded().funding.lock().await;
    let mut calls = [(); 2].map(|()| Box::pin(fixture.shield(None, &reads, timed_out())));
    for call in &mut calls {
        assert_waits(call.as_mut()).await;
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
    assert_eq!(fixture.spend.signer.asked(), 1);
}

/// A shield that was begun counts one that is recorded, executes and is closed before it is sent:
/// it is told, once, and its signer is not asked.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_begun_shield_that_another_overtook() {
    let fixture = Fixture::new().await;
    let begin = |recipient: Option<PaymentAddress>| {
        fixture
            .wallet()
            .begin_shield_from_account(
                SHIELDED_ACCOUNT,
                ACCOUNT,
                recipient
                    .map(|address| address.to_raw_address_bytes())
                    .as_ref(),
                AMOUNT,
                [0; 36],
                None,
            )
            .expect("begun")
    };
    for recipient in recipients() {
        for seed in [None, Some(Zeroizing::new(SEED))] {
            let overtaken = begin(recipient);
            begin(None).execute_for_test().await;

            let refused = overtaken
                .send_with_p2pqkh_seed(
                    &fixture.coordinator,
                    seed,
                    &fixture.spend.signer,
                    UnreachableProver,
                )
                .await
                .unwrap_err();

            assert_matches!(
                &refused,
                PlatformWalletError::EarlierOperationExecuted { .. }
            );
            assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
        }
    }
    assert_eq!(fixture.spend.signer.asked(), 0);
    assert!(fixture.rows().await.is_empty());
}

/// A proved block holding the shield closes it over the proved balance of its address, though its
/// result wait established nothing, which the evidence says. The row gets the fee and waits for the
/// scan, which confirms it with the note's height.
#[tokio::test(flavor = "multi_thread")]
async fn should_succeed_when_a_proved_block_holds_the_shield() {
    let mut fixture = Fixture::new().await;
    fixture.spend.expect_input_after().await;
    let reads = ScriptedReads::in_block(0, 0).charging(123);

    let shielded = fixture
        .shield(None, &reads, timed_out())
        .await
        .expect("the shield executed");

    assert_eq!(
        shielded.evidence,
        WriteEvidence::absent(WriteStep::Shield, AbsentWait::ProvedByLaterRead)
    );
    assert_eq!(fixture.spend.credits().await, FUNDS_AFTER + FUNDS);
    assert!(fixture.wallet().open_operations().is_empty());
    assert_eq!(fixture.rows().await[0].fee, Some(123));
    assert_eq!(
        fixture.host_statuses(),
        [ShieldedActivityStatus::Pending; 2],
        "as it is sent, and with its fee"
    );
}

/// The result wait established nothing and no block is found to hold the shield: its nonces are
/// used and the pool records the nullifiers of its bundle, which is its effect in proved state.
/// The shield succeeds, and its evidence names the reason for an effect that is proved, not
/// the one for a transition a proved block holds.
#[tokio::test(flavor = "multi_thread")]
async fn should_say_a_later_read_proved_the_effect_of_a_shield_its_nullifiers_show() {
    let mut fixture = Fixture::new().await;
    fixture.spend.expect_input_after().await;
    let mut platform = fixture.spend.sdk.clone();

    let shielded = fixture
        .shield_awaited(
            None,
            &ScriptedReads::answering(consumed_by(0)),
            timed_out(),
            async || {
                let sent = fixture.wallet().pending_operation();
                let (actions, _) = signed_shield(&sent).expect("the stored bytes are the shield");
                expect_nullifiers(&mut platform, &actions, [true, true]).await;
            },
        )
        .await
        .expect("the shield executed");

    assert_eq!(
        shielded.evidence,
        WriteEvidence::absent(WriteStep::Shield, AbsentWait::EffectProvedByLaterRead)
    );
    assert_eq!(fixture.spend.credits().await, FUNDS_AFTER + FUNDS);
    assert!(fixture.wallet().open_operations().is_empty());
}

/// The receipt of the result wait proves that the shield executed and what it was charged: the
/// row gets the fee, and the caller the whole wait. Nothing is looked up for it.
#[tokio::test(flavor = "multi_thread")]
async fn should_give_the_row_the_fee_the_receipt_of_the_result_wait_proves() {
    let mut fixture = Fixture::new().await;
    fixture.spend.expect_input_after().await;
    let answered = || {
        let WaitedResult { result, mut wait } = fixture.spend.waited_withdrawal(0);
        wait.receipt = Some(VerifiedTransactionReceipt {
            block_height: 0,
            code: 0,
            gas_used: 123,
        });
        WaitedResult { result, wait }
    };
    let reads = ScriptedReads::unreachable();

    let shielded = fixture
        .shield(None, &reads, SpendAnswer::Waited(Ok(answered())))
        .await
        .expect("the shield executed");

    assert_eq!(
        shielded.evidence,
        WriteEvidence::waited(WriteStep::Shield, answered().wait)
    );
    let rows = fixture.rows().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].fee, Some(123));
    assert_eq!(reads.looked_up(), 0);
    assert_eq!(fixture.spend.credits().await, FUNDS_AFTER + FUNDS);
    assert!(fixture.wallet().open_operations().is_empty());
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
        fixture.spend.expect_input_after().await;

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
            rows_on_disk(&fixture.spend.store, fixture.wallet()).last(),
            Some(&rows[0]),
            "{case}"
        );
    }
}

/// A shield that executed does not wait for the account of its row: the record closes while that
/// account is not bound, and only the fee is lost.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_an_executed_shield_while_the_account_of_its_row_is_not_bound() {
    let mut fixture = Fixture::new().await;
    let record = fixture.sent(None).await;
    fixture.spend.expect_input_after().await;
    fixture.bind_account(OTHER_SHIELDED_ACCOUNT).await;

    let resolution = fixture
        .spend
        .resolve(&record, &ScriptedReads::in_block(0, 0).charging(123))
        .await;

    assert_matches!(
        resolution,
        Resolution::Closed(OperationState::Landed { .. })
    );
    assert!(fixture.host_statuses().is_empty());
}

/// Before protocol version 16 the result wait brings no receipt, and its proof shows the balances
/// alone. The used nonces and the recorded nullifiers prove that the shield executed, and the call
/// that sent it returns so, with the whole wait.
#[tokio::test(flavor = "multi_thread")]
async fn should_succeed_in_the_same_call_when_the_wait_brings_no_receipt() {
    for version in [14, 15] {
        let version = PlatformVersion::get(version).unwrap();
        let mut fixture = Fixture::unfunded(version, Arc::new(InMemoryOutboxStore::new())).await;
        fixture.hold_the_inputs().await;
        fixture.spend.expect_input_after().await;
        let answered = || fixture.spend.waited_withdrawal(0);
        let mut platform = fixture.spend.sdk.clone();

        let shielded = fixture
            .shield_awaited(
                None,
                &ScriptedReads::answering(consumed_by(0)),
                SpendAnswer::Waited(Ok(answered())),
                async || {
                    let sent = fixture.wallet().pending_operation();
                    let (actions, _) =
                        signed_shield(&sent).expect("the stored bytes are the shield");
                    expect_nullifiers(&mut platform, &actions, [true, true]).await;
                },
            )
            .await
            .expect("the shield executed");

        assert_eq!(
            shielded.evidence,
            WriteEvidence::waited(WriteStep::Shield, answered().wait)
        );
        assert_eq!(fixture.spend.credits().await, FUNDS_AFTER + FUNDS);
        assert!(fixture.wallet().open_operations().is_empty());
    }
}

/// The proof of a result that came without a receipt does not show that the shield executed. While
/// the nonces do not read used yet, or the nullifiers do not read recorded, the caller is told that
/// it may have been sent, and the account's next shield is refused.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_call_a_shield_executed_before_its_nonces_and_nullifiers_show_it() {
    for lagging in [still_possible(), consumed_by(9)] {
        let fixture = Fixture::new().await;
        let reads = ScriptedReads::answering(lagging);

        let error = fixture
            .shield(
                None,
                &reads,
                SpendAnswer::Waited(Ok(fixture.spend.waited_withdrawal(9))),
            )
            .await
            .unwrap_err();

        assert_matches!(
            &error,
            PlatformWalletError::ShieldedSpendUnconfirmed { refusal: None, .. }
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
        let open = fixture.wallet().pending_operation();
        assert_eq!(open.state, OperationState::Dispatched);
        assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Pending);
        let next = fixture.shield(None, &reads, timed_out()).await.unwrap_err();
        assert_in_progress(&next, &open);
    }
}

/// The nonces are used and the bundle's nullifiers are recorded: the shield executed.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_a_shield_as_landed_when_its_nullifiers_are_recorded() {
    let mut fixture = Fixture::new().await;
    let record = fixture.sent(None).await;
    fixture.expect_nullifiers(&record, [true, true]).await;
    fixture.spend.expect_input_after().await;

    let resolution = fixture
        .spend
        .resolve(&record, &ScriptedReads::answering(consumed_by(0)))
        .await;

    assert_matches!(
        resolution,
        Resolution::Closed(OperationState::Landed { .. })
    );
    assert_eq!(fixture.spend.credits().await, FUNDS_AFTER + FUNDS);
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Pending);
}

/// The nonces are used and none of the bundle's nullifiers is recorded: another transition used
/// them. Nothing was shielded, the row says so, and the account can shield again.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_a_shield_as_not_executed_when_its_nullifiers_are_absent() {
    for recipient in recipients() {
        let mut fixture = Fixture::new().await;
        let record = fixture.sent(recipient).await;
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
        assert_eq!(
            fixture.host_statuses(),
            [
                ShieldedActivityStatus::Pending,
                ShieldedActivityStatus::Failed
            ]
        );
        fixture.sent(recipient).await;
        assert_eq!(fixture.rows().await.len(), 2);
    }
}

/// Before protocol version 14 Platform records no nullifiers of a shield, so their absence shows
/// nothing: the shield may be what used the nonces, and its record closes with an unknown outcome.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_judge_a_shield_by_nullifiers_platform_does_not_record() {
    let version = PlatformVersion::get(13).unwrap();
    let mut fixture = Fixture::unfunded(version, Arc::new(InMemoryOutboxStore::new())).await;
    fixture.hold_the_inputs().await;
    let sent = fixture.sent(None).await;
    let id = fixture
        .wallet()
        .recorded_ago(sent, ATTRIBUTION_WINDOW.as_secs() + 1);
    let record = fixture.wallet().stored_operation(id);
    fixture.expect_nullifiers(&record, [false, false]).await;
    fixture.spend.expect_input_after().await;
    let reads = ScriptedReads::answering(consumed_by(0)).without_lookup_by_hash();

    assert_matches!(
        fixture.spend.resolve(&record, &reads).await,
        Resolution::NotYetAttributed { .. }
    );
    fixture.wallet().pass_the_recheck_gap(id);

    assert_matches!(
        fixture.spend.resolve(&record, &reads).await,
        Resolution::Closed(OperationState::Unattributed { .. })
    );
    assert_eq!(fixture.spend.credits().await, FUNDS_AFTER + FUNDS);
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Unknown);
}

#[test]
fn should_judge_a_shield_by_its_nullifiers_from_protocol_version_14_on() {
    for version in 1..=PlatformVersion::latest().protocol_version {
        assert_eq!(
            records_the_nullifiers_of_a_shield(PlatformVersion::get(version).unwrap()),
            version >= 14,
            "{version}"
        );
    }
}

/// Another transition took one of the shield's nonces while another was free, so it did not
/// execute and never will: a node's refusal is its reason then, the row has failed, and the
/// account is free.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_a_shield_that_can_no_longer_execute() {
    let fixture = Fixture::new().await;
    let reads = ScriptedReads::answering(TransitionOutcome::CannotExecute(
        CannotExecuteReason::InputUsed,
    ));
    let refusal = dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
        not_enough_funds(),
    )));

    let refused = fixture
        .shield(None, &reads, SpendAnswer::RefusedOnArrival(refusal))
        .await
        .unwrap_err();

    assert_eq!(refused.consensus_error(), Some(&not_enough_funds()));
    assert!(fixture.wallet().open_operations().is_empty());
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Failed);

    let unanswered = fixture.shield(None, &reads, timed_out()).await.unwrap_err();
    assert_matches!(
        unanswered.dispatched_source(),
        PlatformWalletError::ShieldedBroadcastFailed(reason)
            if reason.contains("the address shield did not execute and no longer can")
    );
    assert!(fixture.wallet().open_operations().is_empty());
}

/// A shield a block holds with an error paid its fee and shielded nothing: the balance is read
/// again, and no scan ever sees its note, so the row is failed here.
#[tokio::test(flavor = "multi_thread")]
async fn should_fail_the_row_when_a_proved_block_holds_the_shield_with_an_error() {
    let mut fixture = Fixture::new().await;
    fixture.spend.expect_input_after().await;

    let error = fixture
        .shield(None, &ScriptedReads::in_block(40_000, 0), timed_out())
        .await
        .unwrap_err();

    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::ShieldedBroadcastFailed(reason)
            if reason.contains("its fee was paid and nothing was shielded")
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(fixture.spend.credits().await, FUNDS_AFTER + FUNDS);
    assert!(fixture.wallet().open_operations().is_empty());
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Failed);
}

/// The caller asks for a shield again without having heard that the first one executed: it is
/// told, once, and nothing is signed.
#[tokio::test(flavor = "multi_thread")]
async fn should_report_an_earlier_shield_that_executed_instead_of_shielding_again() {
    let mut fixture = Fixture::new().await;
    let first = fixture.sent(None).await;
    fixture.spend.expect_input_after().await;
    let executed = ScriptedReads::in_block(0, 0);

    let error = fixture
        .shield(None, &executed, timed_out())
        .await
        .unwrap_err();

    assert_matches!(
        &error,
        PlatformWalletError::EarlierOperationExecuted { operation }
            if *operation == first.id.to_string()
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(fixture.spend.signer.asked(), 1);

    fixture
        .shield(None, &executed, timed_out())
        .await
        .expect("a new shield");
}

/// A shield proved executed succeeds though the balance of its address did not reach the disk, or
/// was read from a node behind its block. Its record stays open until it is stored.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_an_executed_shield_open_until_its_balance_is_stored() {
    for behind in [true, false] {
        let mut fixture = Fixture::new().await;
        fixture.spend.expect_input_after().await;
        let height = if behind { 8 } else { 9 };
        fixture.spend.sdk.mock().set_response_height(height);
        let executed = ScriptedReads::in_block(0, 9).charging(123);
        if !behind {
            fixture
                .spend
                .store
                .refuse_stores(Some(PersistenceErrorKind::Transient));
        }

        fixture
            .shield(None, &executed, timed_out())
            .await
            .expect("the shield executed");

        let record = fixture.wallet().pending_operation();
        assert_matches!(record.state, OperationState::Landed { height: 9, .. });

        fixture.spend.store.refuse_stores(None);
        fixture.spend.sdk.mock().set_response_height(9);
        assert_matches!(
            fixture.spend.resolve(&record, &executed).await,
            Resolution::Closed(OperationState::Landed { .. }),
            "read behind the block: {behind}"
        );
        assert_eq!(fixture.spend.credits().await, FUNDS_AFTER + FUNDS);
        assert_eq!(fixture.rows().await[0].fee, Some(123));
    }
}

/// The block result proves the fee, and the balances are read from a node behind that block, so the
/// record stays open. The row has the fee already: the look that closes the record may find no
/// block result.
#[tokio::test(flavor = "multi_thread")]
async fn should_give_the_row_its_fee_before_the_balances_of_the_addresses_are_stored() {
    let mut fixture = Fixture::new().await;
    let record = fixture.sent(None).await;
    fixture.spend.expect_input_after().await;
    fixture.spend.sdk.mock().set_response_height(8);

    let resolution = fixture
        .spend
        .resolve(&record, &ScriptedReads::in_block(0, 9).charging(123))
        .await;

    assert_matches!(resolution, Resolution::NotApplied { .. });
    let on_disk = rows_on_disk(&fixture.spend.store, fixture.wallet());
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

/// A shield whose nonces cannot be read, or that is not signed, leaves nothing sent: no record
/// and no row.
#[tokio::test(flavor = "multi_thread")]
async fn should_leave_no_trace_of_a_shield_that_is_not_signed() {
    let fixture = Fixture::new().await;
    let reads = ScriptedReads::answering(still_possible());

    fixture.spend.signer.declines.store(true, Ordering::SeqCst);
    let unsigned = fixture.shield(None, &reads, timed_out()).await.unwrap_err();
    assert!(unsigned.to_string().contains("the user declined"));
    fixture.spend.signer.declines.store(false, Ordering::SeqCst);

    let mut offline = Fixture::new().await;
    let [input, _] = offline.spend.inputs;
    offline
        .spend
        .sdk
        .mock()
        .remove_fetch_many_expectation::<PlatformAddress, AddressInfo, _, AddressInfos>(
            BTreeSet::from([input]),
        )
        .await;
    let unread = offline.shield(None, &reads, timed_out()).await.unwrap_err();
    assert!(
        unread.to_string().contains("fetch input nonces"),
        "{unread}"
    );
    assert_eq!(offline.spend.signer.asked(), 0);

    for (fixture, error) in [(fixture, unsigned), (offline, unread)] {
        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::ShieldedBuildError(_)
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert!(fixture.wallet().open_operations().is_empty());
        assert!(fixture.rows().await.is_empty());
        assert!(fixture.host_statuses().is_empty());
        fixture.spend.withdraw().await.unwrap_err();
    }
}

/// The addresses are held from before the proof, so no other spend races for their nonces while it
/// is made. Neither a removal of the wallet nor a stop waits for the proof, and a bind does: it
/// could change the account's keys. A wallet removed meanwhile sends nothing.
#[tokio::test(flavor = "multi_thread")]
async fn should_send_nothing_for_a_wallet_removed_while_the_shield_was_proved() {
    let fixture = Fixture::new().await;
    let wallet = fixture.wallet();

    let error = wallet
        .shield_from_addresses_with(
            &ScriptedReads::unreachable(),
            &fixture.coordinator,
            fixture.begin(),
            Fixture::request(None),
            ShieldInputKinds::P2pkhOnly,
            &|_| true,
            async |unsigned| {
                let held = wallet.pending_operation();
                assert_eq!(held.state, OperationState::Recorded);
                assert_eq!(held.gates, [Gate::PlatformAddress(fixture.spend.inputs[0])]);
                assert!(!removal_waits(wallet).await, "a removal goes on");
                assert!(
                    wallet.shielded().funding.try_lock().is_err(),
                    "a bind waits"
                );
                let signed = Fixture::signed(None, unsigned, &fixture.spend.signer).await;
                fixture.remove_the_wallet().await;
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
    let begun = fixture.begin();
    let spend = begun.spend();

    let error = wallet
        .shield_from_addresses_with(
            &ScriptedReads::unreachable(),
            &fixture.coordinator,
            begun,
            Fixture::request(None),
            ShieldInputKinds::P2pkhOnly,
            &|_| true,
            async |unsigned| Fixture::signed(None, unsigned, &fixture.spend.signer).await,
            async |signed| {
                fixture.remove_the_wallet().await;
                wallet.send_signed_address_spend(spend, signed).await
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
            fixture.host_statuses(),
            [ShieldedActivityStatus::Failed],
            "{step}"
        );
    }
}

/// No node was there to take the shield, so it was not sent. The host has its row failed by the time
/// the record is gone, so a stop at any moment leaves it no pending row that nothing settles.
#[tokio::test(flavor = "multi_thread")]
async fn should_fail_the_row_before_it_withdraws_a_shield_that_was_never_delivered() {
    let operations = ScriptedStore::over(Arc::new(InMemoryOutboxStore::new()));
    let fixture = Fixture::keeping(Arc::clone(&operations) as _).await;
    let when_withdrawn = Arc::new(Mutex::new(Vec::new()));
    let (host, seen) = (
        Arc::clone(&fixture.spend.store),
        Arc::clone(&when_withdrawn),
    );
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

/// The record of a shield that was not sent cannot be withdrawn, so its bytes may be sent later: the
/// caller is not told that it was not sent. The row reads failed until the scan sees the note, and
/// has its fee as soon as a block is proved to hold the shield.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_a_failed_row_and_its_record_when_an_unsent_shield_cannot_be_withdrawn() {
    let operations = ScriptedStore::over(Arc::new(InMemoryOutboxStore::new()));
    let mut fixture = Fixture::keeping(Arc::clone(&operations) as _).await;
    fixture.wallet().send_with_no_node_there(|_| ());
    operations.fail("withdraw");

    let error = fixture
        .shield(None, &ScriptedReads::unreachable(), timed_out())
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    let record = fixture.wallet().pending_operation();
    assert_eq!(record.state, OperationState::Dispatched);
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Failed);

    fixture.spend.expect_input_after().await;
    let resolution = fixture
        .spend
        .resolve(&record, &ScriptedReads::in_block(0, 0).charging(123))
        .await;

    assert_matches!(
        resolution,
        Resolution::Closed(OperationState::Landed { .. })
    );
    assert_eq!(fixture.rows().await[0].fee, Some(123));
}

/// A rebroadcast ran beside a first send that found no node, and may have delivered the shield: the
/// record stays, and the row is not failed.
#[tokio::test(flavor = "multi_thread")]
async fn should_leave_the_row_pending_when_a_rebroadcast_ran_beside_a_send_that_found_no_node() {
    let fixture = Fixture::new().await;
    let store = Arc::clone(fixture.wallet().outbox().store());
    let wallet_id = fixture.wallet().wallet_id();
    fixture.wallet().send_with_no_node_there(move |stage| {
        if stage == Stage::DispatchClaimed {
            let open = store.open_operations(wallet_id).unwrap();
            store.note_rebroadcast(open[0].id, now()).unwrap();
        }
    });

    let error = fixture
        .shield(None, &ScriptedReads::unreachable(), timed_out())
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(fixture.wallet().pending_operation().rebroadcasts, 1);
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Pending);
    assert_eq!(fixture.host_statuses(), [ShieldedActivityStatus::Pending]);
}

/// A node's refusal is its word, not a proof: the record stays open with its row, and the host is
/// told that the shield may have been sent and why it was refused.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_a_shield_a_node_refused_and_name_the_refusal() {
    let fixture = Fixture::new().await;
    let refusal = dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
        not_enough_funds(),
    )));

    let error = fixture
        .shield(
            None,
            &ScriptedReads::answering(still_possible()),
            SpendAnswer::RefusedOnArrival(refusal),
        )
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(error.consensus_error(), Some(&not_enough_funds()));
    assert_matches!(
        error,
        PlatformWalletError::ShieldedSpendUnconfirmed {
            operation: SHIELD_FROM_ADDRESSES,
            refusal: Some(_),
            ..
        }
    );
    assert_eq!(fixture.wallet().open_operations().len(), 1);
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Pending);
}

/// The user gives up on a shield: its row reads unknown, for the wallet and for the host, and the
/// account can shield again.
#[tokio::test(flavor = "multi_thread")]
async fn should_show_a_shield_the_user_gave_up_on_as_unknown() {
    for recipient in recipients() {
        let fixture = Fixture::new().await;
        let record = fixture.sent(recipient).await;

        fixture
            .wallet()
            .outbox()
            .give_up(fixture.wallet(), record.id)
            .await
            .unwrap();

        assert!(fixture.wallet().open_operations().is_empty());
        assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Unknown);
        assert_eq!(
            fixture.host_statuses(),
            [
                ShieldedActivityStatus::Pending,
                ShieldedActivityStatus::Unknown
            ]
        );
        fixture.sent(recipient).await;
    }
}

/// While the wallet is bound without the shielded account the row is of, the row is out of reach and
/// the record waits for it. The user who stops the shield is told which account to bind.
#[tokio::test(flavor = "multi_thread")]
async fn should_name_the_account_to_bind_when_a_shield_cannot_be_given_up_on() {
    let fixture = Fixture::new().await;
    let record = fixture.sent(None).await;
    let give_up = async || {
        fixture
            .spend
            .manager
            .abandon_pending_operation(&fixture.wallet().wallet_id(), record.id.0, true)
            .await
    };
    fixture.bind_account(OTHER_SHIELDED_ACCOUNT).await;

    let refused = give_up().await.unwrap_err();

    assert_matches!(
        refused,
        PlatformWalletError::PendingOperationNotAbandoned { reason, .. }
            if reason
                == "its shielded account 0 is not loaded; bind that account and stop it again"
    );
    assert_eq!(fixture.wallet().open_operations().len(), 1);

    fixture.bind_account(SHIELDED_ACCOUNT).await;
    give_up().await.expect("given up on");

    assert!(fixture.wallet().open_operations().is_empty());
}

/// The record of an earlier build does not name the account of its row: the row is looked for in
/// every bound account that sees the shield, as that build did.
#[tokio::test(flavor = "multi_thread")]
async fn should_settle_the_row_of_a_shield_an_earlier_build_recorded() {
    let fixture = Fixture::new().await;
    let mut sent = fixture.sent(None).await;
    sent.kind = OperationKind::ShieldFromAddresses(AddressShield {
        account_index: ACCOUNT,
        shielded_account: None,
    });
    let id = fixture.wallet().recorded_ago(sent, 0);
    let record = fixture.wallet().stored_operation(id);
    assert_eq!(record.kind.payload().first(), Some(&1));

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
    assert_eq!(fixture.row_status().await, ShieldedActivityStatus::Failed);
}

/// On a network with post-quantum addresses that is where the wallet's credits are. The seed signs
/// for one of them, and the shield is recorded the same way, its signature with its bytes.
#[tokio::test(flavor = "multi_thread")]
async fn should_record_a_shield_from_a_p2pqkh_address_signed_with_the_seed() {
    let store = Arc::new(InMemoryOutboxStore::new());
    let mut fixture = Fixture::unfunded(PlatformVersion::latest(), store).await;
    let payee = fixture.spend.payee;
    fixture.hold(&[payee]).await;
    fixture.spend.expect_nonces(&[payee]).await;
    let platform = fixture.wallet().platform();
    let p2pqkh = platform.p2pqkh_signer(&SEED).await.expect("its seed");
    let signer = WithP2pqkhSigner {
        p2pqkh: &p2pqkh,
        other: &fixture.spend.signer,
    };

    let error = fixture
        .shield_from(
            ShieldInputKinds::WithHeldP2pqkh,
            &signer,
            None,
            &ScriptedReads::answering(still_possible()),
            timed_out(),
            async || (),
        )
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    let record = fixture.wallet().pending_operation();
    assert_eq!(record.gates, [Gate::PlatformAddress(payee)]);
    let signed = shield_of(&record);
    assert_eq!(signed.inputs[&payee].0, NONCE_ON_PLATFORM + 1);
    assert_matches!(signed.input_witnesses[..], [AddressWitness::P2pqkh { .. }]);
    assert_eq!(fixture.spend.signer.asked(), 0, "the host signs nothing");
}
