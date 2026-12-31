//! A withdrawal of identity credits as a pending operation, against a mock SDK and scripted
//! proved reads.

use dash_sdk::platform::transition::DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE;
use dash_sdk::platform::DataContract;
use dpp::document::DocumentV0;
use dpp::platform_value::{platform_value, Value};
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};

use super::*;
use crate::error::PaymentDelivery;
use crate::outbox::kind::OperationKind;
use crate::outbox::now;
use crate::outbox::policy::ResumePolicy;
use crate::outbox::record::{CannotLandReason, DispatchState, OperationState, OperationSummary};
use crate::outbox::resolve::{Resolution, ATTRIBUTION_WINDOW};
use crate::outbox::view::{PendingOperationInfo, PendingOperationKind};
use crate::test_support::fixtures::core_address;
use crate::test_support::outbox::{
    admit_broadcasts_of, consumed_by, still_possible, ScriptedReads,
};
use crate::test_support::prelude::*;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::network::{
    SentCreditSpend, SpendAnswer, WaitedResult, UNADMITTED_SETTLE_TIME,
};
use crate::wallet::platform_wallet::identity_credit_spend::fixture::*;
use crate::write_evidence::test_waits::{full_wait, identity_with_balance};
use crate::write_evidence::{AbsentWait, WriteEvidence, WriteStep};

/// The nonce the withdrawal of [`Fixture`] signs.
const WITHDRAWAL_NONCE: u64 = NONCE_ON_PLATFORM + 1;

/// When the block that executed the withdrawal of [`expect_withdrawal_document`] was made.
pub(crate) const WITHDRAWN_AT_MS: u64 = 1_700_000_000_000;

/// `sdk` proves the document of the withdrawal of `identity_id` with `nonce` that paid
/// `output_script`, with `amount`, or that there is none.
pub(crate) async fn expect_withdrawal_document(
    sdk: &mut dash_sdk::Sdk,
    identity_id: Identifier,
    nonce: u64,
    output_script: &CoreScript,
    amount: Option<u64>,
) {
    let contract =
        load_system_data_contract(SystemDataContract::Withdrawals, PlatformVersion::latest())
            .unwrap();
    sdk.mock()
        .expect_fetch::<DataContract, Identifier>(withdrawals_contract::ID, Some(contract.clone()))
        .await
        .unwrap();
    let id = withdrawal_document_id(&identity_id, nonce, output_script);
    let document = amount.map(|amount| {
        Document::from(DocumentV0 {
            id,
            owner_id: identity_id,
            properties: platform_value!({
                "amount": amount,
                "coreFeePerByte": DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE,
                "pooling": 0u8,
                "outputScript": Value::Bytes(output_script.to_bytes()),
                "status": 0u8,
            })
            .into_btree_string_map()
            .expect("a map"),
            revision: Some(1),
            created_at: Some(WITHDRAWN_AT_MS),
            updated_at: Some(WITHDRAWN_AT_MS),
            ..Default::default()
        })
    });
    let query = DocumentQuery::new(contract, withdrawal::NAME)
        .unwrap()
        .with_document_id(&id);
    sdk.mock()
        .expect_fetch::<Document, DocumentQuery>(query, document)
        .await
        .unwrap();
}

#[test]
fn should_store_a_withdrawal_as_its_identity_under_its_own_tag() {
    let kind = OperationKind::IdentityCreditWithdrawal(IdentityWithdrawal {
        identity_id: Identifier::from([5; 32]),
    });

    assert_eq!(kind.tag(), 2);
    assert_eq!(kind.payload(), [vec![1], vec![5; 32]].concat());
    assert_eq!(OperationKind::decode(2, &kind.payload()), Some(kind));
    // A payload of another version or length is one this build cannot read.
    assert_eq!(
        OperationKind::decode(2, &[vec![2], vec![5; 32]].concat()),
        None
    );
    assert_eq!(
        OperationKind::decode(2, &[vec![1], vec![5; 31]].concat()),
        None
    );
}

#[test]
fn should_derive_the_withdrawal_document_id_from_the_nonce_and_the_output_script() {
    let identity_id = Identifier::from([5; 32]);
    let id = withdrawal_document_id(&identity_id, 4, &output_script());

    // What Drive stores a withdrawal under: the entropy is the nonce in big-endian bytes
    // followed by the script.
    let mut entropy = 4u64.to_be_bytes().to_vec();
    entropy.extend_from_slice(output_script().as_bytes());
    assert_eq!(
        id,
        Document::generate_document_id_v0(
            &withdrawals_contract::ID,
            &identity_id,
            "withdrawal",
            &entropy
        )
    );
    assert_ne!(
        id,
        withdrawal_document_id(&identity_id, 5, &output_script())
    );
    assert_ne!(
        id,
        withdrawal_document_id(&Identifier::from([6; 32]), 4, &output_script())
    );
}

#[tokio::test]
async fn should_leave_no_outbox_record_for_a_refused_withdrawal() {
    let fixture = Fixture::new().await;
    fixture
        .wallet
        .outbox()
        .on_stage(|stage| panic!("unexpected outbox stage {stage:?}"));
    let error = fixture
        .wallet
        .withdraw_identity_credits(
            &fixture.identity_id,
            1,
            &core_address(),
            &fixture.signer,
            None,
        )
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(
        error.to_string().contains("withdrawal amount 1"),
        "{error:?}"
    );
    assert!(fixture.signer.asked().is_empty());
    assert!(fixture.wallet.open_operations().is_empty());
}

/// The nonce read can teach the SDK a newer protocol version than the withdrawal was checked
/// at. Its rules answer before anything is signed or recorded as signed.
#[tokio::test]
async fn should_refuse_a_withdrawal_the_version_learned_with_the_nonce_refuses() {
    // The bare minimum passes at protocol version 13; from 14 it must also cover the Core fee.
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_initial_version(PlatformVersion::get(13).unwrap())
        .build()
        .unwrap();
    sdk.mock()
        .set_response_protocol_version(PlatformVersion::latest().protocol_version);
    let fixture = Fixture::on(sdk).await;
    let minimum = PlatformVersion::latest()
        .system_limits
        .min_withdrawal_amount;

    let error = fixture
        .wallet
        .withdraw_identity_credits(
            &fixture.identity_id,
            minimum,
            &core_address(),
            &fixture.signer,
            None,
        )
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(fixture.signer.asked().is_empty(), "{error:?}");
    assert!(fixture.wallet.open_operations().is_empty());
}

/// The SDK can still be at an older protocol version than the network runs, before its first
/// answer or when it is pinned. An amount the older version refuses and the network's takes
/// (the maximum grew at protocol version 16) is not refused on the older one's word.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_refuse_a_withdrawal_only_an_older_version_than_the_networks_refuses() {
    let older = PlatformVersion::get(15).unwrap();
    let latest = PlatformVersion::latest();
    let amount = older.system_limits.max_withdrawal_amount + 1;
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_initial_version(older)
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(latest.protocol_version)
        .unwrap();
    let fixture = Fixture::on(sdk).await;

    let error = fixture
        .wallet
        .withdraw_identity_credits(
            &fixture.identity_id,
            amount,
            &core_address(),
            &fixture.signer,
            None,
        )
        .await
        .unwrap_err();

    // Signed and sent: the mock answers no broadcast, so it is unconfirmed, not refused.
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(fixture.signer.asked().len(), 1, "{error:?}");
    assert_eq!(fixture.wallet.open_operations().len(), 1);
}

/// A refusal stands once the network's own version agrees with it.
#[tokio::test]
async fn should_refuse_a_withdrawal_the_networks_version_refuses_too() {
    let sdk = fixtures::latest_sdk();
    sdk.mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
        .unwrap();
    let fixture = Fixture::on(sdk).await;

    let error = fixture
        .wallet
        .withdraw_identity_credits(
            &fixture.identity_id,
            1,
            &core_address(),
            &fixture.signer,
            None,
        )
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(fixture.signer.asked().is_empty());
    assert!(fixture.wallet.open_operations().is_empty());
}

/// A withdrawal that was sent and not confirmed stays recorded with the exact bytes it
/// signed, under the identity's intent key.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_an_unconfirmed_withdrawal_recorded_with_its_signed_bytes() {
    let fixture = Fixture::new().await;

    let error = fixture.withdraw().await.unwrap_err();

    assert_matches!(
        &error,
        PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(fixture.signer.asked().len(), 1);
    let record = fixture.wallet.pending_operation();
    assert_eq!(
        record.kind,
        OperationKind::IdentityCreditWithdrawal(IdentityWithdrawal {
            identity_id: fixture.identity_id
        })
    );
    assert_eq!(
        record.intent_key,
        withdrawal_of(fixture.identity_id).intent_key()
    );
    assert!(record.gates.is_empty());
    assert_eq!(record.state, OperationState::Dispatched);
    assert_eq!(record.attempts.len(), 1);
    assert_ne!(record.attempts[0].dispatch, DispatchState::NotYet);
    let signed = signed_withdrawal(&record).expect("the stored bytes are the withdrawal");
    assert_eq!(signed.identity_id(), fixture.identity_id);
    assert_eq!(signed.nonce(), NONCE_ON_PLATFORM + 1);
    assert_eq!(signed.amount(), AMOUNT);
    // What a host is shown.
    let shown =
        PendingOperationInfo::of(&OperationSummary::of(&record), &ResumePolicy::DEFAULT).kind;
    assert_eq!(
        shown,
        PendingOperationKind::IdentityCreditWithdrawal {
            identity_id: fixture.identity_id
        }
    );
}

/// A record whose nonce was used and whose document is absent closes as not executed, without
/// reading the balance again. That is right only while a withdrawal cannot fail at a fee: Drive
/// charges for refusing one only when it names no output script, because it then reads the
/// identity's TRANSFER keys. A withdrawal signed without a script could pay that fee, and the
/// wallet would show it as not executed over a balance that is too high.
#[tokio::test(flavor = "multi_thread")]
async fn should_name_the_output_script_in_the_withdrawal_it_signs() {
    let fixture = Fixture::new().await;

    fixture.withdraw().await.unwrap_err();

    let record = fixture.wallet.pending_operation();
    let signed = signed_withdrawal(&record).expect("the stored bytes are the withdrawal");
    assert_eq!(signed.output_script(), Some(output_script()));
}

/// While the first withdrawal may still execute, a second one of the same identity is
/// refused before anything is signed.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_second_withdrawal_while_the_first_may_still_execute() {
    let fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();

    let refused = fixture
        .withdraw_with(&ScriptedReads::answering(still_possible()), Ok(None))
        .await
        .unwrap_err();

    assert_matches!(
        refused,
        PlatformWalletError::PendingOperationInProgress { .. }
    );
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(fixture.signer.asked().len(), 1);
    assert_eq!(fixture.wallet.open_operations().len(), 1);
}

/// The nonce of the first withdrawal is used and its document cannot be read (the mock expects no
/// such read): the first may have executed, so a second one is refused by its name, not with the
/// read's own error.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_second_withdrawal_while_the_document_of_the_first_cannot_be_read() {
    let fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let first = fixture.wallet.pending_operation();

    let refused = fixture
        .withdraw_with(&ScriptedReads::answering(consumed_by(0)), Ok(None))
        .await
        .unwrap_err();

    assert_matches!(
        &refused,
        PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == first.id.to_string()
    );
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(fixture.signer.asked().len(), 1);
    assert_eq!(
        fixture.wallet.pending_operation().state,
        OperationState::Dispatched
    );
}

/// The nonce is used and the withdrawal's document is on Platform with the signed amount: the
/// withdrawal executed, and the identity's proved balance is stored before the record closes.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_a_withdrawal_as_landed_when_its_document_is_proved() {
    let mut fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let record = fixture.wallet.pending_operation();
    fixture.expect_withdrawal_document(Some(AMOUNT)).await;
    fixture.expect_balance_on_platform().await;

    let resolution = fixture
        .resolve(&record, &ScriptedReads::answering(consumed_by(0)))
        .await;

    assert_matches!(
        resolution,
        Resolution::Closed(OperationState::Landed { .. })
    );
    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// The nonce is used and Platform holds no such document, or one of another amount (another
/// withdrawal signed on the same nonce to the same address): this withdrawal did not execute.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_a_withdrawal_as_not_executed_when_its_document_is_not_its_own() {
    for on_platform in [None, Some(AMOUNT + 1)] {
        let mut fixture = Fixture::new().await;
        fixture.withdraw().await.unwrap_err();
        let record = fixture.wallet.pending_operation();
        let before = fixture.balance().await;
        fixture.expect_withdrawal_document(on_platform).await;

        let resolution = fixture
            .resolve(&record, &ScriptedReads::answering(consumed_by(0)))
            .await;

        assert_matches!(
            resolution,
            Resolution::Closed(OperationState::CannotLand {
                reason: CannotLandReason::EffectAbsent,
                ..
            }),
            "document amount {on_platform:?}"
        );
        assert_eq!(fixture.balance().await, before);
        assert!(fixture.wallet.open_operations().is_empty());
    }
}

/// A node behind the block that used the nonce proves the documents from before it. That
/// tells nothing, so the record stays open and keeps the identity held.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_a_withdrawal_open_when_its_document_is_read_before_the_nonce_was_used() {
    let mut fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let record = fixture.wallet.pending_operation();
    fixture.expect_withdrawal_document(None).await;

    let resolution = fixture
        .resolve(&record, &ScriptedReads::answering(consumed_by(7)))
        .await;

    assert_matches!(
        resolution,
        Resolution::NotYetAttributed {
            consumed_by_height: 7
        }
    );
    assert_eq!(
        fixture.wallet.stored_operation(record.id).state,
        OperationState::Dispatched
    );
}

/// The same a day after the withdrawal was recorded, as when the app was closed after sending
/// and opened the next day: the wait for an attribution is over at the first look. A node one
/// block behind the block that used the nonce still tells nothing, so that look does not end
/// the wait. The record stays open, and the next look, answered by a node at the block, finds
/// the withdrawal's document and closes it as executed.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_an_old_withdrawal_open_when_its_document_is_read_one_block_behind() {
    let mut fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let sent = fixture.wallet.pending_operation();
    let id = fixture
        .wallet
        .recorded_ago(sent, ATTRIBUTION_WINDOW.as_secs() + 1);
    let record = fixture.wallet.stored_operation(id);
    // The mock proves at height 0.
    fixture.expect_withdrawal_document(Some(AMOUNT)).await;
    fixture.expect_balance_on_platform().await;

    let resolution = fixture
        .resolve(&record, &ScriptedReads::answering(consumed_by(1)))
        .await;

    assert_matches!(
        resolution,
        Resolution::NotYetAttributed {
            consumed_by_height: 1
        }
    );
    assert_eq!(
        fixture.wallet.stored_operation(id).state,
        OperationState::Dispatched
    );
    assert_eq!(fixture.wallet.open_operations().len(), 1);

    let resolution = fixture
        .resolve(&record, &ScriptedReads::answering(consumed_by(0)))
        .await;

    assert_matches!(
        resolution,
        Resolution::Closed(OperationState::Landed { .. })
    );
    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// A proved block holding the transition with an error closes the record as paid and failed,
/// once the identity's balance, less the fee, is read again and stored.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_a_withdrawal_included_with_an_error_as_failed_and_paid() {
    let mut fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let record = fixture.wallet.pending_operation();
    fixture.expect_balance_on_platform().await;

    let resolution = fixture
        .resolve(&record, &ScriptedReads::in_block(40_000, 0))
        .await;

    assert_matches!(
        resolution,
        Resolution::Closed(OperationState::FailedPaid {
            height: 0,
            code: 40_000
        })
    );
    // The fee it paid is in the stored balance.
    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// A caller asking again after an earlier withdrawal that turns out to have executed is told
/// so, and nothing is signed: asking once more is a new withdrawal.
#[tokio::test(flavor = "multi_thread")]
async fn should_report_an_earlier_withdrawal_that_executed_instead_of_withdrawing_again() {
    let mut fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    fixture.expect_withdrawal_document(Some(AMOUNT)).await;
    fixture.expect_balance_on_platform().await;

    let error = fixture
        .withdraw_with(&ScriptedReads::answering(consumed_by(0)), Ok(None))
        .await
        .unwrap_err();

    assert_matches!(error, PlatformWalletError::EarlierOperationExecuted { .. });
    assert_eq!(fixture.signer.asked().len(), 1);
    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// The proved reads show the withdrawal executed in the same call: it succeeds and the record
/// is closed over the proved balance.
#[tokio::test(flavor = "multi_thread")]
async fn should_succeed_when_proved_reads_show_the_withdrawal_executed() {
    let mut fixture = Fixture::new().await;
    fixture.expect_withdrawal_document(Some(AMOUNT)).await;
    fixture.expect_balance_on_platform().await;

    fixture
        .withdraw_with(&ScriptedReads::answering(consumed_by(0)), Ok(None))
        .await
        .expect("the withdrawal executed");

    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// The proved reads decide that the withdrawal executed; what its result wait established
/// comes back beside that, whole.
#[tokio::test(flavor = "multi_thread")]
async fn should_return_the_evidence_of_an_executed_withdrawals_wait() {
    let mut fixture = Fixture::new().await;
    fixture.expect_withdrawal_document(Some(AMOUNT)).await;
    fixture.expect_balance_on_platform().await;

    let withdrawn = fixture
        .withdraw_answered(
            &ScriptedReads::answering(consumed_by(0)),
            SpendAnswer::Waited(Ok(WaitedResult {
                result: identity_with_balance(BALANCE_AFTER),
                wait: full_wait(()),
            })),
        )
        .await
        .expect("the withdrawal executed");

    assert_eq!(
        withdrawn.evidence,
        WriteEvidence::waited(WriteStep::IdentityCreditWithdrawal, full_wait(()))
    );
}

/// A node that refuses the withdrawal as it arrives is not waited on. When proved reads show
/// that it executed all the same, the call succeeds and says that it holds no wait. No block
/// was found to hold the withdrawal: its nonce is used and Platform stores its withdrawal
/// document, which is its effect, so the step carries the weaker reason.
#[tokio::test(flavor = "multi_thread")]
async fn should_say_an_executed_withdrawal_has_no_wait_when_its_node_refused_it() {
    let mut fixture = Fixture::new().await;
    fixture.expect_withdrawal_document(Some(AMOUNT)).await;
    fixture.expect_balance_on_platform().await;

    let withdrawn = fixture
        .withdraw_refused(&ScriptedReads::answering(consumed_by(0)))
        .await
        .expect("the withdrawal executed");

    assert_eq!(
        withdrawn.evidence,
        WriteEvidence::absent(
            WriteStep::IdentityCreditWithdrawal,
            AbsentWait::EffectProvedByLaterRead
        )
    );
}

/// The result wait returned nothing verified, and a proved block holds the withdrawal's own
/// transition: the read pins this call's transition, and the step carries the strong reason.
#[tokio::test(flavor = "multi_thread")]
async fn should_say_a_proved_block_holds_a_withdrawal_whose_wait_failed() {
    let mut fixture = Fixture::new().await;
    fixture.expect_balance_on_platform().await;

    let withdrawn = fixture
        .withdraw_with(
            &ScriptedReads::in_block(0, 0),
            Err(dash_sdk::Error::Generic("the wait timed out".to_string())),
        )
        .await
        .expect("the withdrawal executed");

    assert_eq!(
        withdrawn.evidence,
        WriteEvidence::absent(
            WriteStep::IdentityCreditWithdrawal,
            AbsentWait::ProvedByLaterRead
        )
    );
}

/// The node answered the result wait and no proved read shows the withdrawal yet. The wait
/// proves the balance, which is stored, and not the execution: the call is unconfirmed and
/// the record stays open to be resolved later.
#[tokio::test(flavor = "multi_thread")]
async fn should_stay_unconfirmed_when_only_the_result_wait_answers() {
    let fixture = Fixture::new().await;

    let error = fixture
        .withdraw_with(
            &ScriptedReads::answering(still_possible()),
            Ok(Some((BALANCE_AFTER, ResponseMetadata::default()))),
        )
        .await
        .unwrap_err();

    assert_matches!(
        &error,
        PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert_eq!(
        fixture.wallet.pending_operation().state,
        OperationState::Dispatched
    );
}

/// Proved executed while the balance cannot be read yet: the withdrawal executed, so the call
/// succeeds, and the record stays open until the balance is stored.
#[tokio::test(flavor = "multi_thread")]
async fn should_succeed_when_the_withdrawal_is_proved_and_its_balance_is_not_stored_yet() {
    let mut fixture = Fixture::new().await;
    fixture.expect_withdrawal_document(Some(AMOUNT)).await;

    let withdrawn = fixture
        .withdraw_with(
            &ScriptedReads::answering(consumed_by(0)),
            Err(dash_sdk::Error::Generic("the wait timed out".to_string())),
        )
        .await
        .expect("the withdrawal is proved executed");

    // The wait returned nothing verified, so there is no evidence of it, and none is made up.
    // What proved the withdrawal is its document in proved state, its effect.
    assert_eq!(
        withdrawn.evidence,
        WriteEvidence::absent(
            WriteStep::IdentityCreditWithdrawal,
            AbsentWait::EffectProvedByLaterRead
        )
    );
    assert_matches!(
        fixture.wallet.pending_operation().state,
        OperationState::Landed { .. }
    );
}

/// A node's own refusal is returned as the failure it names. It is not proved, so the record
/// stays open and a second withdrawal is refused until proved reads settle the first.
#[tokio::test(flavor = "multi_thread")]
async fn should_return_a_nodes_refusal_and_keep_the_withdrawal_recorded() {
    let fixture = Fixture::new().await;

    let error = fixture
        .withdraw_refused(&ScriptedReads::answering(still_possible()))
        .await
        .unwrap_err();

    assert_matches!(
        error,
        PlatformWalletError::InsufficientIdentityCredits { .. }
    );
    // Not a refusal before anything was sent: the bytes reached a node.
    assert_ne!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(
        fixture.wallet.pending_operation().state,
        OperationState::Dispatched
    );
    let second = fixture
        .withdraw_with(&ScriptedReads::answering(still_possible()), Ok(None))
        .await
        .unwrap_err();
    assert_matches!(
        second,
        PlatformWalletError::PendingOperationInProgress { .. }
    );
    assert_eq!(fixture.signer.asked().len(), 1);
}

/// A proved block holding the withdrawal with an error fails the call with the refusal the
/// wait reported, and closes the record: the next withdrawal is free to go.
#[tokio::test(flavor = "multi_thread")]
async fn should_fail_and_close_when_a_proved_block_holds_the_withdrawal_with_an_error() {
    let mut fixture = Fixture::new().await;
    fixture.expect_balance_on_platform().await;

    let error = fixture
        .withdraw_with(
            &ScriptedReads::in_block(40_000, 0),
            Err(insufficient_balance()),
        )
        .await
        .unwrap_err();

    assert_matches!(
        error,
        PlatformWalletError::InsufficientIdentityCredits { .. }
    );
    assert!(fixture.wallet.open_operations().is_empty());
}

/// Proved included with an error while the balance cannot be read yet: the call reports the
/// paid failure, not an unconfirmed result, and the record stays open until the balance is stored.
#[tokio::test(flavor = "multi_thread")]
async fn should_report_a_proved_paid_failure_whose_balance_is_not_stored_yet() {
    let fixture = Fixture::new().await;

    let error = fixture
        .withdraw_with(
            &ScriptedReads::in_block(40_000, 0),
            Err(dash_sdk::Error::Generic("the wait timed out".to_string())),
        )
        .await
        .unwrap_err();

    // What the proof shows, with the wait's own error only as a detail.
    assert_matches!(&error, PlatformWalletError::InvalidIdentityData(message)
        if message.contains("with error code 40000")
            && message.contains("its fee was paid")
            && message.contains("the wait timed out"));
    assert_matches!(
        fixture.wallet.pending_operation().state,
        OperationState::FailedPaid { code: 40_000, .. }
    );
}

/// A signer that does not sign leaves nothing sent, and its record is withdrawn: the next
/// withdrawal is free to go.
#[tokio::test(flavor = "multi_thread")]
async fn should_leave_no_record_when_the_signer_does_not_sign() {
    let fixture = Fixture::new().await;

    let error = fixture
        .wallet
        .withdraw_identity_credits(
            &fixture.identity_id,
            AMOUNT,
            &core_address(),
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
}

/// A wallet removed and imported again is another generation: the old handle signs nothing.
#[tokio::test(flavor = "multi_thread")]
async fn should_sign_nothing_once_the_wallet_was_removed() {
    let fixture = Fixture::new().await;
    fixture
        .wallet
        .wallet_manager()
        .write()
        .await
        .info_mut(&fixture.wallet.wallet_id())
        .generation = Arc::new(WalletGeneration::new());

    let error = fixture.withdraw().await.unwrap_err();

    assert_matches!(error, PlatformWalletError::WalletRemovedBeforeSend(_));
    assert_eq!(fixture.signer.asked().len(), 0);
}

/// #7700: a node refuses a withdrawal when it arrives. The refusal is no proof, so the record
/// keeps its hold. What ends the hold is the nonce being used, so the identity's next
/// transition is given the withdrawal's nonce, not the one after it. Once that transition
/// executed, proved reads show the withdrawal can no longer execute, and the identity
/// withdraws again.
#[tokio::test(flavor = "multi_thread")]
async fn should_withdraw_again_once_the_next_transition_took_a_refused_withdrawals_nonce() {
    let mut fixture = Fixture::new().await;
    fixture
        .withdraw_refused(&ScriptedReads::answering(still_possible()))
        .await
        .unwrap_err();
    let refused = fixture.wallet.pending_operation();
    assert_eq!(
        signed_withdrawal(&refused).unwrap().nonce(),
        WITHDRAWAL_NONCE
    );

    // A credit transfer, say, signs over the refused withdrawal's nonce.
    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE);
    // Until proved reads show the nonce used, the hold stays and nothing is signed.
    let held = fixture
        .withdraw_with(&ScriptedReads::answering(still_possible()), Ok(None))
        .await
        .unwrap_err();
    assert_matches!(held, PlatformWalletError::PendingOperationInProgress { .. });
    assert_eq!(fixture.signer.asked().len(), 1);
    // The transition after that one does not sign over the nonce a second time.
    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE + 1);

    // The transfer executed: the nonce is used, and Platform holds no withdrawal document.
    fixture.expect_withdrawal_document(None).await;
    let again = fixture
        .withdraw_with(&ScriptedReads::answering(consumed_by(0)), Ok(None))
        .await
        .unwrap_err();

    // Signed and sent: the mock answers no broadcast, so it is unconfirmed, not refused.
    assert_eq!(again.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(fixture.signer.asked().len(), 2);
    assert_eq!(
        fixture.wallet.stored_operation(refused.id).state,
        OperationState::CannotLand {
            reason: CannotLandReason::EffectAbsent
        }
    );
    let second = fixture.wallet.pending_operation();
    assert_ne!(second.id, refused.id);
    assert_eq!(
        signed_withdrawal(&second).unwrap().nonce(),
        WITHDRAWAL_NONCE + 2
    );
}

/// A refusal comes back with no proved read showing the nonce unused (no node answered the
/// reads): the nonce is not given out again.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_a_refused_withdrawals_nonce_when_no_read_shows_it_unused() {
    let fixture = Fixture::new().await;

    fixture
        .withdraw_refused(&ScriptedReads::unreachable())
        .await
        .unwrap_err();

    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE + 1);
}

/// A withdrawal a node admitted is expected to execute, whatever another node answers of it
/// later: no other transition is signed over its nonce.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_the_nonce_of_a_withdrawal_a_node_admitted() {
    let fixture = Fixture::new().await;
    let identity = fixture.wallet.identity();
    let address = core_address();
    let reads = ScriptedReads::answering(still_possible());

    let error = fixture
        .wallet
        .spend_identity_credits_with(
            &reads,
            withdrawal_of(fixture.identity_id),
            |admission| {
                identity.sign_withdrawal(
                    admission,
                    &fixture.identity_id,
                    AMOUNT,
                    &address,
                    &fixture.signer,
                    None,
                )
            },
            async |signed| {
                let sent = identity
                    .send_signed_credit_spend(&fixture.wallet, signed)
                    .await?;
                fixture
                    .wallet
                    .outbox()
                    .store()
                    .note_delivery(sent.operation, DispatchState::Admitted)
                    .expect("noted");
                Ok(SentCreditSpend {
                    operation: sent.operation,
                    answer: SpendAnswer::Waited(Err(insufficient_balance())),
                })
            },
        )
        .await
        .unwrap_err();
    assert!(!error.is_platform_refusal(), "{error:?}");
    fixture.look_at(&reads, now() + 3_600).await;

    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE + 1);
}

/// The first send of a withdrawal ends with no node known to have taken it, and a node admits
/// the same bytes when the resume loop sends them again. From then on it is a withdrawal a
/// node admitted: however long ago that was, and whatever a later read shows, no other
/// transition is signed over its nonce.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_the_nonce_of_a_withdrawal_a_node_admitted_on_a_rebroadcast() {
    let mut fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let reads = ScriptedReads::answering(still_possible());
    let sent = fixture.wallet.pending_operation();
    assert_eq!(sent.attempts[0].dispatch, DispatchState::MaybeSent);
    let sent_at = sent.last_attempt_at.expect("sent");
    admit_broadcasts_of(&mut fixture.sdk, &sent);

    // Due to be sent again, and sent too recently for its nonce to be given away.
    fixture
        .look_at(&reads, sent_at + ResumePolicy::DEFAULT.rebroadcast_base)
        .await;
    let resent = fixture.wallet.pending_operation();
    assert_eq!(resent.rebroadcasts, 1);
    assert_eq!(resent.state, OperationState::Dispatched);

    fixture.look_at(&reads, now() + 3_600).await;

    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE + 1);
}

/// The first send of a withdrawal ends with no node known to have taken it, and the wallet
/// next looks at it long after (the app was closed). That pass finds the nonce free by when
/// the bytes were last sent, sends them again, and a node admits them: the withdrawal is
/// expected to execute, so the pass gives its nonce to nobody.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_the_nonce_of_a_withdrawal_whose_resend_in_the_same_pass_was_admitted() {
    let mut fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let reads = ScriptedReads::answering(still_possible());
    let sent = fixture.wallet.pending_operation();
    assert_eq!(sent.attempts[0].dispatch, DispatchState::MaybeSent);
    let sent_at = sent.last_attempt_at.expect("sent");
    admit_broadcasts_of(&mut fixture.sdk, &sent);

    fixture
        .look_at(&reads, sent_at + UNADMITTED_SETTLE_TIME.as_secs())
        .await;

    let resent = fixture.wallet.pending_operation();
    assert_eq!(resent.rebroadcasts, 1);
    assert_eq!(resent.attempts[0].dispatch, DispatchState::Admitted);
    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE + 1);
}

/// A pass that sends the bytes again and hears of no node taking them gives the nonce away
/// all the same. It is judged by when the bytes were last sent before the pass: the pass's
/// own resend, a moment ago, does not hold the nonce back.
#[tokio::test(flavor = "multi_thread")]
async fn should_give_the_nonce_of_a_withdrawal_whose_resend_in_the_same_pass_no_node_admitted() {
    let fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let reads = ScriptedReads::answering(still_possible());
    let id = fixture.wallet.pending_operation().id;
    // Sent again long enough ago, with no node known to have taken it.
    let settle_time = UNADMITTED_SETTLE_TIME.as_secs();
    fixture
        .wallet
        .outbox()
        .store()
        .note_rebroadcast(id, now() - 2 * settle_time)
        .expect("an earlier resend");

    fixture.look_at(&reads, now()).await;

    let resent = fixture.wallet.pending_operation();
    assert_eq!(resent.rebroadcasts, 2);
    assert_eq!(resent.attempts[0].dispatch, DispatchState::MaybeSent);
    // The pass's resend is the last send now, and it was a moment ago.
    assert!(now() - resent.last_attempt_at.expect("sent") < settle_time);
    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE);
}

/// #7700, a record from before the fix: the withdrawal was refused, the identity went on to
/// other transitions, and the record is all that is left of it after a restart (an iOS wallet
/// stores it). Platform's nonce is past the withdrawal's and lists it as not seen. A look
/// that finds the withdrawal still possible gives its nonce to the identity's next
/// transition, but not while its bytes may still be on their way from the last send. The
/// look sends the bytes again afterwards, as before: a node that takes them after all
/// executes the withdrawal, and then refuses the transition on its nonce.
#[tokio::test(flavor = "multi_thread")]
async fn should_give_the_nonce_of_a_stored_withdrawal_no_node_admitted_to_the_next_transition() {
    let mut fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let reads = ScriptedReads::answering(still_possible());
    let sent_at = fixture
        .wallet
        .pending_operation()
        .last_attempt_at
        .expect("sent");
    // Two transitions of the identity executed since.
    let tip = WITHDRAWAL_NONCE + 2;
    fixture
        .store_nonce_on_platform(tip_not_having_seen(tip, WITHDRAWAL_NONCE))
        .await;

    // Sent a moment ago: its nonce is left alone, and the SDK counts on from Platform's.
    fixture.look_at(&reads, sent_at + 20).await;
    assert_eq!(fixture.wallet.pending_operation().rebroadcasts, 0);
    assert_eq!(fixture.next_transition_nonce().await, tip + 1);

    fixture
        .look_at(&reads, sent_at + UNADMITTED_SETTLE_TIME.as_secs())
        .await;
    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE);
    // The hold is unchanged: only proved reads end it.
    assert_eq!(
        fixture.wallet.pending_operation().state,
        OperationState::Dispatched
    );
    assert_eq!(fixture.next_transition_nonce().await, tip + 2);
}

/// A look that does not find the withdrawal still possible (no node answers) gives its nonce
/// to nobody.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_the_nonce_of_a_stored_withdrawal_no_read_shows_unused() {
    let fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();

    fixture
        .look_at(&ScriptedReads::unreachable(), now() + 3_600)
        .await;

    assert_eq!(fixture.next_transition_nonce().await, WITHDRAWAL_NONCE + 1);
}
