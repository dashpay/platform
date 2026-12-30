//! A credit transfer to another identity as a pending operation, against a mock SDK and
//! scripted proved reads. What it shares with a withdrawal is tested there.

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
use dpp::state_transition::identity_credit_transfer_transition::accessors::IdentityCreditTransferTransitionAccessorsV0;
use dpp::state_transition::identity_credit_withdrawal_transition::accessors::IdentityCreditWithdrawalTransitionAccessorsV0;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::version::v15::PROTOCOL_VERSION_15;

use super::*;
use crate::error::PaymentDelivery;
use crate::outbox::kind::OperationKind;
use crate::outbox::now;
use crate::outbox::policy::{ResumePolicy, ResumeSchedule};
use crate::outbox::record::{
    CannotLandReason, DispatchState, OperationId, OperationState, OperationSummary,
};
use crate::outbox::resolve::{Resolution, ATTRIBUTION_WINDOW};
use crate::outbox::view::{PendingOperationInfo, PendingOperationKind};
use crate::test_support::outbox::{consumed_by, still_possible, ScriptedReads};
use crate::test_support::prelude::*;
use crate::wallet::identity::network::{
    signed_credit_transfer, signed_withdrawal, WaitedResult, UNADMITTED_SETTLE_TIME,
};
use crate::wallet::platform_wallet::identity_credit_spend::fixture::*;
use crate::write_evidence::test_waits::{full_wait, waited_at};
use crate::write_evidence::{AbsentWait, WriteEvidence, WriteStep};

/// The nonce the first transition of [`Fixture`] signs.
const FIRST_NONCE: u64 = NONCE_ON_PLATFORM + 1;

/// The result wait answering with the balances of the sender and of the recipient, in a block
/// of a network at `protocol_version`.
fn waited_for_transfer(fixture: &Fixture, protocol_version: u32) -> WaitedResult {
    WaitedResult {
        result: StateTransitionProofResult::VerifiedBalanceTransfer(
            proved_identity(fixture.identity_id, Some(BALANCE_AFTER)),
            proved_identity(RECIPIENT, Some(AMOUNT)),
        ),
        wait: waited_at(ResponseMetadata {
            protocol_version,
            ..Default::default()
        }),
    }
}

fn timed_out() -> dash_sdk::Error {
    dash_sdk::Error::Generic("the wait timed out".to_string())
}

/// A wallet started again: the SDK has forgotten every nonce it handed out, and `sent` is what
/// the store kept.
async fn restarted_with(sent: PendingOperation) -> (Fixture, OperationId) {
    let fixture = Fixture::new().await;
    assert_eq!(sent.wallet_id, fixture.wallet.wallet_id());
    let id = fixture.wallet.recorded_ago(sent, 0);
    (fixture, id)
}

#[test]
fn should_store_a_credit_transfer_as_its_sender_and_recipient_under_its_own_tag() {
    let kind = OperationKind::IdentityCreditTransfer(IdentityCreditTransfer {
        identity_id: Identifier::from([5; 32]),
        recipient_id: Identifier::from([6; 32]),
    });

    assert_eq!(kind.tag(), 16);
    assert_eq!(kind.payload(), [vec![1], vec![5; 32], vec![6; 32]].concat());
    assert_eq!(OperationKind::decode(16, &kind.payload()), Some(kind));
    // A payload of another version or length is one this build cannot read.
    for unreadable in [
        [vec![2], vec![5; 64]].concat(),
        [vec![1], vec![5; 63]].concat(),
        [vec![1], vec![5; 65]].concat(),
        [vec![1], vec![5; 31]].concat(),
        vec![],
    ] {
        assert_eq!(OperationKind::decode(16, &unreadable), None);
    }
}

/// A transfer every node refuses for its structure is refused by the same rules before
/// anything is recorded: a record of it would hold the sender's next transfer.
#[tokio::test]
async fn should_leave_no_record_of_a_transfer_the_network_refuses_for_its_structure() {
    let fixture = Fixture::new().await;
    fixture
        .wallet
        .outbox()
        .on_stage(|stage| panic!("unexpected outbox stage {stage:?}"));

    for (recipient, amount) in [(RECIPIENT, 99_999), (fixture.identity_id, AMOUNT)] {
        let error = fixture
            .wallet
            .transfer_identity_credits(
                &fixture.identity_id,
                &recipient,
                amount,
                &fixture.signer,
                None,
            )
            .await
            .unwrap_err();

        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{error:?}"
        );
    }
    assert!(fixture.signer.asked().is_empty());
    assert!(fixture.wallet.open_operations().is_empty());
}

/// A transfer that was sent and not confirmed stays recorded with the exact bytes it signed,
/// under the sender's intent key.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_an_unconfirmed_transfer_recorded_with_its_signed_bytes() {
    let fixture = Fixture::new().await;

    let error = fixture.transfer().await.unwrap_err();

    assert_matches!(
        &error,
        PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(fixture.signer.asked().len(), 1);
    let record = fixture.wallet.pending_operation();
    assert_eq!(
        record.kind,
        OperationKind::IdentityCreditTransfer(IdentityCreditTransfer {
            identity_id: fixture.identity_id,
            recipient_id: RECIPIENT,
        })
    );
    assert_eq!(
        record.intent_key,
        transfer_of(fixture.identity_id).intent_key()
    );
    assert!(record.gates.is_empty());
    assert_eq!(record.state, OperationState::Dispatched);
    assert_eq!(record.attempts.len(), 1);
    assert_ne!(record.attempts[0].dispatch, DispatchState::NotYet);
    let signed = signed_credit_transfer(&record).expect("the stored bytes are the transfer");
    assert_eq!(signed.identity_id(), fixture.identity_id);
    assert_eq!(signed.recipient_id(), RECIPIENT);
    assert_eq!(signed.nonce(), FIRST_NONCE);
    assert_eq!(signed.amount(), AMOUNT);
    // What a host is shown.
    let shown =
        PendingOperationInfo::of(&OperationSummary::of(&record), &ResumePolicy::DEFAULT).kind;
    assert_eq!(
        shown,
        PendingOperationKind::IdentityCreditTransfer {
            identity_id: fixture.identity_id,
            recipient_id: RECIPIENT,
        }
    );
    assert_eq!(shown.stored_tag(), 16);
}

/// Where the protocol has a separate witness, the signature is there and not in the
/// transaction, which makes the transfer cheaper to send. Below it the signature is in the
/// transaction. Either way the stored bytes are the transfer, signed once.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_the_signature_out_of_the_transaction_where_the_protocol_has_a_witness() {
    let rates = &PlatformVersion::latest().fee_version.archive;
    let mut archive_fees = Vec::new();
    for (protocol_version, separate) in [
        (PROTOCOL_VERSION_15, false),
        (PlatformVersion::latest().protocol_version, true),
    ] {
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::get(protocol_version).expect("a version"))
            .build()
            .expect("a mock sdk");
        let fixture = Fixture::on(sdk).await;

        fixture.transfer().await.unwrap_err();

        let record = fixture.wallet.pending_operation();
        let [attempt] = record.attempts.as_slice() else {
            panic!("one attempt: {:?}", record.attempts);
        };
        assert_eq!(attempt.witness.is_some(), separate);
        assert_eq!(fixture.signer.asked().len(), 1);
        let signed = signed_credit_transfer(&record).expect("the stored bytes are the transfer");
        assert_eq!(signed.recipient_id(), RECIPIENT);
        assert_eq!(signed.nonce(), FIRST_NONCE);
        assert_eq!(signed.amount(), AMOUNT);
        let witness_bytes = attempt.witness.as_ref().map_or(0, Vec::len);
        archive_fees.push(
            attempt.bytes.len() as u64 * rates.transaction_credit_per_byte
                + witness_bytes as u64 * rates.witness_credit_per_byte,
        );
    }
    assert!(archive_fees[1] < archive_fees[0], "{archive_fees:?}");
}

/// One transfer of a sender is in flight at a time, whoever it is to. A withdrawal of the same
/// identity is another payment, and is not held.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_second_transfer_of_the_sender_and_no_withdrawal() {
    let fixture = Fixture::new().await;
    fixture.transfer().await.unwrap_err();
    let first = fixture.wallet.pending_operation().id;

    for recipient in [RECIPIENT, Identifier::from([7; 32])] {
        let refused = fixture
            .wallet
            .transfer_identity_credits(
                &fixture.identity_id,
                &recipient,
                AMOUNT,
                &fixture.signer,
                None,
            )
            .await
            .unwrap_err();

        assert_matches!(
            &refused,
            PlatformWalletError::PendingOperationInProgress { operation } if *operation == first.to_string()
        );
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    }
    assert_eq!(fixture.signer.asked().len(), 1);

    let withdrawal = fixture.withdraw().await.unwrap_err();
    assert_eq!(withdrawal.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(fixture.signer.asked().len(), 2);
    assert_eq!(fixture.wallet.open_operations().len(), 2);
}

/// A proved block holding the transfer closes it, over the sender's proved balance.
#[tokio::test(flavor = "multi_thread")]
async fn should_succeed_when_a_proved_block_holds_the_transfer() {
    let mut fixture = Fixture::new().await;
    fixture.expect_balance_on_platform().await;

    fixture
        .transfer_with(&ScriptedReads::in_block(0, 0), Err(timed_out()))
        .await
        .expect("the transfer executed");

    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// A transfer proved executed hands back what its result wait established, whole: the proof
/// guarantee, the owner's balance, the metadata, the receipt and the state before its block.
#[tokio::test(flavor = "multi_thread")]
async fn should_return_the_evidence_of_an_executed_transfers_wait() {
    let mut fixture = Fixture::new().await;
    fixture.expect_balance_on_platform().await;
    let latest = PlatformVersion::latest().protocol_version;

    // The receipt names the block the proved reads name, which the mock's balance read is at.
    let waited = || {
        let mut wait = full_wait(());
        wait.receipt = Some(VerifiedTransactionReceipt {
            block_height: 0,
            code: 0,
            gas_used: 123,
        });
        wait
    };

    let transferred = fixture
        .transfer_with(
            &ScriptedReads::in_block(0, 0),
            Ok(WaitedResult {
                wait: waited(),
                ..waited_for_transfer(&fixture, latest)
            }),
        )
        .await
        .expect("the transfer executed");

    assert_eq!(
        transferred.evidence,
        WriteEvidence::waited(WriteStep::IdentityCreditTransfer, waited())
    );
    assert!(transferred
        .evidence
        .wait_of(WriteStep::IdentityCreditTransfer)
        .is_some_and(|wait| wait.verified_state_before_block().is_some()));
    // What the write stores is what it stored before.
    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// The result wait returned nothing verified, and a proved block shows the transfer executed:
/// the call succeeds, and says that it holds no wait. It makes none up.
#[tokio::test(flavor = "multi_thread")]
async fn should_say_an_executed_transfer_has_no_wait_when_its_wait_failed() {
    let mut fixture = Fixture::new().await;
    fixture.expect_balance_on_platform().await;

    let transferred = fixture
        .transfer_with(&ScriptedReads::in_block(0, 0), Err(timed_out()))
        .await
        .expect("the transfer executed");

    assert_eq!(
        transferred.evidence,
        WriteEvidence::absent(
            WriteStep::IdentityCreditTransfer,
            AbsentWait::ProvedByLaterRead
        )
    );
}

/// A node that refuses the transfer as it arrives is not waited on. When a proved block shows
/// that it executed all the same, the call succeeds and says that it holds no wait.
#[tokio::test(flavor = "multi_thread")]
async fn should_say_an_executed_transfer_has_no_wait_when_its_node_refused_it() {
    let mut fixture = Fixture::new().await;
    fixture.expect_balance_on_platform().await;

    let transferred = fixture
        .transfer_refused(&ScriptedReads::in_block(0, 0))
        .await
        .expect("the transfer executed");

    assert_eq!(
        transferred.evidence,
        WriteEvidence::absent(
            WriteStep::IdentityCreditTransfer,
            AbsentWait::ProvedByLaterRead
        )
    );
}

/// The result wait can bring the verified block result itself. It is all the proof there is to
/// have: the transfer succeeds though no node answers another read of it.
#[tokio::test(flavor = "multi_thread")]
async fn should_succeed_on_the_receipt_of_the_result_wait_when_no_node_answers_a_lookup() {
    let mut fixture = Fixture::new().await;
    fixture.expect_balance_on_platform().await;
    let latest = PlatformVersion::latest().protocol_version;

    let mut waited = waited_for_transfer(&fixture, latest);
    waited.wait.receipt = Some(VerifiedTransactionReceipt {
        block_height: 0,
        code: 0,
        gas_used: 0,
    });
    fixture
        .transfer_with(&ScriptedReads::unreachable(), Ok(waited))
        .await
        .expect("the transfer executed");

    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// A proved block holding the transfer with an error fails the call as a paid failure, and
/// closes the record over the balance less the fee.
#[tokio::test(flavor = "multi_thread")]
async fn should_fail_when_a_proved_block_holds_the_transfer_with_an_error() {
    let mut fixture = Fixture::new().await;
    fixture.expect_balance_on_platform().await;

    let error = fixture
        .transfer_with(&ScriptedReads::in_block(40_000, 0), Err(timed_out()))
        .await
        .unwrap_err();

    let message = error.to_string();
    assert!(
        message.contains("the credit transfer was included in block 0 with error code 40000")
            && message.contains("nothing was transferred"),
        "{message}"
    );
    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// A caller asking again after an earlier transfer that turns out to have executed is told so
/// once, and nothing is signed: asking once more is a new transfer.
#[tokio::test(flavor = "multi_thread")]
async fn should_report_an_earlier_transfer_that_executed_instead_of_transferring_again() {
    let mut fixture = Fixture::new().await;
    fixture.transfer().await.unwrap_err();
    let earlier = fixture.wallet.pending_operation().id;
    fixture.expect_balance_on_platform().await;

    let error = fixture
        .transfer_with(&ScriptedReads::in_block(0, 0), Err(timed_out()))
        .await
        .unwrap_err();

    assert_matches!(
        error,
        PlatformWalletError::EarlierOperationExecuted { operation, .. } if operation == earlier.to_string()
    );
    assert_eq!(fixture.signer.asked().len(), 1);
    assert_eq!(fixture.balance().await, BALANCE_AFTER);

    fixture
        .transfer_with(&ScriptedReads::in_block(0, 0), Err(timed_out()))
        .await
        .expect("a new transfer");
    assert_eq!(fixture.signer.asked().len(), 2);
}

/// The nonce is used, no block is found by the transfer's hash, and no record tells what used
/// it. The transfer may be what did: the record stays open, and past the window it closes as
/// one whose outcome is not known, which is not the same as not executed. The user is told to
/// check the balance, so the one after the nonce was used is stored first.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_call_a_transfer_executed_or_not_when_nothing_tells_what_used_its_nonce() {
    let mut fixture = Fixture::new().await;
    fixture.transfer().await.unwrap_err();
    let sent = fixture.wallet.pending_operation();

    assert_matches!(
        fixture
            .resolve(&sent, &ScriptedReads::answering(consumed_by(9)))
            .await,
        Resolution::NotYetAttributed {
            consumed_by_height: 9
        }
    );
    assert_eq!(fixture.wallet.open_operations().len(), 1);

    let id = fixture
        .wallet
        .recorded_ago(sent, ATTRIBUTION_WINDOW.as_secs() + 1);
    fixture.wallet.pass_the_recheck_gap(id);
    let old = fixture.wallet.stored_operation(id);
    fixture.expect_balance_on_platform().await;
    assert_ne!(fixture.balance().await, BALANCE_AFTER);
    // The mock proves at height 0: a balance from before the nonce was used is not stored, and
    // the record stays open.
    assert_matches!(
        fixture
            .resolve(&old, &ScriptedReads::answering(consumed_by(9)))
            .await,
        Resolution::NotApplied {
            outcome: OperationState::Unattributed { .. },
            ..
        }
    );
    assert_ne!(fixture.balance().await, BALANCE_AFTER);
    assert_eq!(fixture.wallet.open_operations().len(), 1);

    let id = fixture
        .wallet
        .recorded_ago(old, ATTRIBUTION_WINDOW.as_secs() + 1);
    fixture.wallet.pass_the_recheck_gap(id);
    let old = fixture.wallet.stored_operation(id);
    assert_matches!(
        fixture
            .resolve(&old, &ScriptedReads::answering(consumed_by(0)))
            .await,
        Resolution::Closed(OperationState::Unattributed { .. })
    );
    assert_eq!(fixture.balance().await, BALANCE_AFTER);
}

/// The bytes of a transfer recorded a day ago are sent again and execute only now, and the node
/// asked for their hash is behind the block. The user asking again must not pay twice: the
/// request is refused with nothing signed, also when it is made again at once, and the record
/// stays open. A later look finds the block, and the transfer is reported as executed.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_pay_twice_when_an_old_transfer_executes_and_the_node_asked_is_behind() {
    let mut fixture = Fixture::new().await;
    fixture.transfer().await.unwrap_err();
    let earlier = fixture.wallet.recorded_ago(
        fixture.wallet.pending_operation(),
        ATTRIBUTION_WINDOW.as_secs() + 1,
    );
    fixture.expect_balance_on_platform().await;
    let behind = ScriptedReads::answering(consumed_by(0));

    for _ in 0..2 {
        assert_matches!(
            fixture
                .transfer_with(&behind, Err(timed_out()))
                .await
                .unwrap_err(),
            PlatformWalletError::PendingOperationInProgress { operation } if operation == earlier.to_string()
        );
    }
    assert_eq!(fixture.signer.asked().len(), 1);
    assert_eq!(fixture.wallet.pending_operation().id, earlier);

    fixture.wallet.pass_the_recheck_gap(earlier);
    assert_matches!(
        fixture
            .transfer_with(&ScriptedReads::in_block(0, 0), Err(timed_out()))
            .await
            .unwrap_err(),
        PlatformWalletError::EarlierOperationExecuted { operation, .. } if operation == earlier.to_string()
    );
    assert_eq!(fixture.signer.asked().len(), 1);
    assert_eq!(fixture.balance().await, BALANCE_AFTER);
}

/// Asking for a transfer again can be what ends the wait for an earlier one that nothing tells
/// the outcome of. That one may have executed, so the caller is told once and nothing is signed:
/// asking once more is a new transfer.
#[tokio::test(flavor = "multi_thread")]
async fn should_stop_a_repeated_transfer_once_when_the_earlier_one_closes_unattributed() {
    let mut fixture = Fixture::new().await;
    fixture.transfer().await.unwrap_err();
    let earlier = fixture.wallet.recorded_ago(
        fixture.wallet.pending_operation(),
        ATTRIBUTION_WINDOW.as_secs() + 1,
    );

    fixture.wallet.pass_the_recheck_gap(earlier);
    fixture.expect_balance_on_platform().await;

    let error = fixture
        .transfer_with(&ScriptedReads::answering(consumed_by(0)), Err(timed_out()))
        .await
        .unwrap_err();

    assert_matches!(
        &error,
        PlatformWalletError::EarlierOperationUnattributed { operation } if *operation == earlier.to_string()
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(fixture.signer.asked().len(), 1);
    assert!(fixture.wallet.open_operations().is_empty());

    fixture
        .transfer_with(&ScriptedReads::in_block(0, 0), Err(timed_out()))
        .await
        .expect("a new transfer");
    assert_eq!(fixture.signer.asked().len(), 2);
}

/// A node refuses a transfer, the identity's withdrawal signs over its nonce, and a proved read
/// shows the withdrawal in a block, executed or failed and paid. The nonce is used once, so the
/// transfer did not execute and never will: its record closes, and the sender is free at once.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_a_refused_transfer_whose_nonce_the_wallets_withdrawal_used() {
    for code in [0, 40_000] {
        let mut fixture = Fixture::new().await;
        fixture
            .transfer_refused(&ScriptedReads::answering(still_possible()))
            .await
            .unwrap_err();
        let refused = fixture.wallet.pending_operation();
        fixture.withdraw().await.unwrap_err();
        let withdrawal = fixture
            .wallet
            .open_operations()
            .into_iter()
            .find(|open| open.id != refused.id)
            .expect("the withdrawal");
        assert_eq!(signed_withdrawal(&withdrawal).unwrap().nonce(), FIRST_NONCE);

        // The nonce is used, and the withdrawal is not known yet to be what used it.
        let reads = ScriptedReads::answering(consumed_by(0));
        assert_matches!(
            fixture.resolve(&refused, &reads).await,
            Resolution::NotYetAttributed { .. }
        );

        fixture.expect_balance_on_platform().await;
        assert_matches!(
            fixture
                .resolve(&withdrawal, &ScriptedReads::in_block(code, 0))
                .await,
            Resolution::Closed(_)
        );
        assert_matches!(
            fixture.resolve(&refused, &reads).await,
            Resolution::Closed(OperationState::CannotLand {
                reason: CannotLandReason::EffectAbsent
            }),
            "withdrawal result {code}"
        );
        assert!(fixture.wallet.open_operations().is_empty());
    }
}

/// The same after a restart, more than a day after the transfer was refused: the resume loop
/// looks at the oldest record first, so it judges the transfer before the withdrawal is known to
/// have used the nonce. That look does not close the transfer, and the next one, after the
/// withdrawal is settled, finds that it did not execute.
#[tokio::test(flavor = "multi_thread")]
async fn should_end_an_old_refused_transfer_as_not_executed_when_judged_before_the_withdrawal() {
    let mut fixture = Fixture::new().await;
    fixture
        .transfer_refused(&ScriptedReads::answering(still_possible()))
        .await
        .unwrap_err();
    let refused = fixture.wallet.pending_operation();
    fixture.withdraw().await.unwrap_err();
    let withdrawal = fixture
        .wallet
        .open_operations()
        .into_iter()
        .find(|open| open.id != refused.id)
        .expect("the withdrawal");
    assert_eq!(signed_withdrawal(&withdrawal).unwrap().nonce(), FIRST_NONCE);
    let refused = fixture
        .wallet
        .recorded_ago(refused, ATTRIBUTION_WINDOW.as_secs() + 1);
    let withdrawal = fixture.wallet.recorded_beside(withdrawal, 60);
    fixture.expect_withdrawal_document(Some(AMOUNT)).await;
    fixture.expect_balance_on_platform().await;
    let reads = ScriptedReads::answering(consumed_by(0));
    let look = async || {
        fixture
            .wallet
            .settle_due_operations_from(
                &reads,
                &ResumePolicy::DEFAULT,
                &ResumeSchedule::looking_at_once(),
                now(),
            )
            .await
            .expect("listed")
    };

    assert_eq!(look().await, [refused]);
    assert_matches!(
        fixture.wallet.stored_operation(withdrawal).state,
        OperationState::Landed { .. }
    );
    assert_eq!(look().await, []);

    assert_eq!(
        fixture.wallet.stored_operation(refused).state,
        OperationState::CannotLand {
            reason: CannotLandReason::EffectAbsent
        }
    );
}

/// An operation on another nonce says nothing of the transfer's.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_take_an_operation_on_another_nonce_for_what_used_the_transfers() {
    let mut fixture = Fixture::new().await;
    fixture.transfer().await.unwrap_err();
    let transfer = fixture.wallet.pending_operation();
    fixture.expect_balance_on_platform().await;

    fixture
        .withdraw_with(&ScriptedReads::in_block(0, 0), Ok(None))
        .await
        .expect("the withdrawal executed");

    assert_matches!(
        fixture
            .resolve(&transfer, &ScriptedReads::answering(consumed_by(0)))
            .await,
        Resolution::NotYetAttributed { .. }
    );
}

/// The proof of the result wait shows balances, not that the transfer executed. Where the
/// network serves the lookup by hash, it decides nothing.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_take_the_result_wait_for_a_proof_where_the_lookup_by_hash_is_served() {
    for protocol_version in [
        PROTOCOL_VERSION_15,
        PlatformVersion::latest().protocol_version,
    ] {
        let fixture = Fixture::new().await;

        let error = fixture
            .transfer_with(
                &ScriptedReads::answering(consumed_by(0)),
                Ok(waited_for_transfer(&fixture, protocol_version)),
            )
            .await
            .unwrap_err();

        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
        // The balance it proves is stored all the same.
        assert_eq!(fixture.balance().await, BALANCE_AFTER);
        assert_eq!(fixture.wallet.open_operations().len(), 1);
    }
}

/// A network below protocol version 15 serves no lookup by hash, so nothing proves that a
/// transfer executed, the balances of the result wait included. It stays open and holds the
/// sender's next one, and past the window it closes as one whose outcome is not known.
#[tokio::test(flavor = "multi_thread")]
async fn should_end_an_answered_transfer_as_not_known_below_protocol_version_15() {
    let mut fixture = Fixture::new().await;
    fixture.expect_balance_on_platform().await;
    let reads = ScriptedReads::answering(consumed_by(0)).without_lookup_by_hash();
    let waited = || Ok(waited_for_transfer(&fixture, PROTOCOL_VERSION_15 - 1));

    let error = fixture.transfer_with(&reads, waited()).await.unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    let sent = fixture.wallet.pending_operation();
    assert_matches!(
        fixture.transfer_with(&reads, waited()).await.unwrap_err(),
        PlatformWalletError::PendingOperationInProgress { .. }
    );
    assert_eq!(fixture.signer.asked().len(), 1);

    let id = fixture
        .wallet
        .recorded_ago(sent, ATTRIBUTION_WINDOW.as_secs() + 1);
    fixture.wallet.pass_the_recheck_gap(id);
    let old = fixture.wallet.stored_operation(id);
    assert_matches!(
        fixture.resolve(&old, &reads).await,
        Resolution::Closed(OperationState::Unattributed { .. })
    );
}

/// A signer that does not sign leaves nothing sent, and its record is withdrawn: the next
/// transfer is free to go, on the same nonce, so a refusal leaves no gap.
#[tokio::test(flavor = "multi_thread")]
async fn should_leave_no_record_when_the_signer_does_not_sign() {
    let fixture = Fixture::new().await;

    let error = fixture
        .wallet
        .transfer_identity_credits(
            &fixture.identity_id,
            &RECIPIENT,
            AMOUNT,
            &DecliningSigner,
            None,
        )
        .await
        .unwrap_err();

    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::NotSent,
        "{error:?}"
    );
    assert!(fixture.wallet.open_operations().is_empty());
    assert_eq!(fixture.next_transition_nonce().await, FIRST_NONCE);
}

/// After a restart the SDK hands out the nonce the open transfer was signed with. The next
/// transition passes it over: on the same nonce only one of the two would execute.
#[tokio::test(flavor = "multi_thread")]
async fn should_pass_over_the_nonce_of_an_open_transfer_after_a_restart() {
    let before = Fixture::new().await;
    before.transfer().await.unwrap_err();
    let (after, transfer) = restarted_with(before.wallet.pending_operation()).await;

    after.withdraw().await.unwrap_err();

    let withdrawal = after
        .wallet
        .open_operations()
        .into_iter()
        .find(|open| open.id != transfer)
        .expect("the withdrawal");
    assert_eq!(
        signed_withdrawal(&withdrawal).unwrap().nonce(),
        FIRST_NONCE + 1
    );
}

/// The same with a transfer no node admitted, long after its last send: the wallet offers its
/// nonce to the identity's next transition, and that one signs over it.
#[tokio::test(flavor = "multi_thread")]
async fn should_sign_over_the_nonce_of_a_transfer_no_node_admitted() {
    let before = Fixture::new().await;
    before.transfer().await.unwrap_err();
    let (after, transfer) = restarted_with(before.wallet.pending_operation()).await;
    after
        .look_at(
            &ScriptedReads::answering(still_possible()),
            now() + UNADMITTED_SETTLE_TIME.as_secs(),
        )
        .await;

    after.withdraw().await.unwrap_err();

    let withdrawal = after
        .wallet
        .open_operations()
        .into_iter()
        .find(|open| open.id != transfer)
        .expect("the withdrawal");
    assert_eq!(signed_withdrawal(&withdrawal).unwrap().nonce(), FIRST_NONCE);
}
