//! Withdrawals from Platform addresses to Core, sent with their real steps over a mock SDK.
//!
//! What becomes of a spend once it is sent is shared with the transfer, whose tests cover each
//! outcome. These cover what a withdrawal adds: its request, its bytes, what it holds, and the
//! addresses its outcome is read for.

use std::sync::atomic::Ordering;

use dash_sdk::platform::transition::address_credit_withdrawal::WithdrawAddressFunds;
use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
use dpp::identity::core_script::CoreScript;
use dpp::state_transition::address_credit_withdrawal_transition::AddressCreditWithdrawalTransition;
use dpp::withdrawal::Pooling;

use super::fixture::*;
use super::tests::{sent_bytes, timed_out};
use super::*;
use crate::error::PaymentDelivery;
use crate::outbox::kind::{AddressCreditWithdrawal, OperationKind};
use crate::outbox::resolve::{Resolution, ATTRIBUTION_WINDOW};
use crate::outbox::view::PendingOperationKind;
use crate::test_support::outbox::{consumed_by, ScriptedReads};
use crate::test_support::prelude::*;
use crate::wallet::platform_addresses::InputSelection;
use crate::write_evidence::test_waits::full_wait;
use crate::write_evidence::{AbsentWait, WriteEvidence, WriteStep};

/// The withdrawal `record` stores signed.
fn signed_withdrawal(record: &PendingOperation) -> AddressCreditWithdrawalTransition {
    let (_, StateTransition::AddressCreditWithdrawal(withdrawal), _) =
        latest_transition(record).expect("readable")
    else {
        panic!("not a withdrawal from addresses");
    };
    withdrawal
}

/// The nonces the withdrawal `record` stores signed, by address.
fn signed_nonces(record: &PendingOperation) -> Vec<(PlatformAddress, u32)> {
    signed_withdrawal(record)
        .inputs()
        .iter()
        .map(|(address, (nonce, _))| (*address, *nonce))
        .collect()
}

#[test]
fn should_store_an_address_withdrawal_as_its_account_under_its_own_tag() {
    let kind = OperationKind::AddressCreditWithdrawal(AddressCreditWithdrawal {
        account_index: 0x0102_0304,
    });

    assert_eq!(kind.tag(), 20);
    assert_eq!(kind.payload(), [1, 4, 3, 2, 1]);
    assert_eq!(OperationKind::decode(20, &kind.payload()), Some(kind));
    // A payload of another version or length is one this build cannot read.
    for unreadable in [
        &[2, 4, 3, 2, 1][..],
        &[1, 4, 3, 2],
        &[1, 4, 3, 2, 1, 0],
        &[],
    ] {
        assert_eq!(OperationKind::decode(20, unreadable), None);
    }
}

/// A withdrawal no node answered is kept with its signed bytes, holding its input, and the caller
/// is told that it may have been sent. The host sees it as a withdrawal of its account.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_an_unconfirmed_withdrawal_recorded_with_its_signed_bytes() {
    let fixture = Fixture::new().await;

    let error = fixture.withdraw().await.unwrap_err();

    assert_matches!(
        &error,
        PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    let record = fixture.wallet.pending_operation();
    assert_eq!(record.state, OperationState::Dispatched);
    assert_eq!(
        record.kind,
        OperationKind::AddressCreditWithdrawal(AddressCreditWithdrawal {
            account_index: ACCOUNT
        })
    );
    assert_eq!(record.gates, [Gate::PlatformAddress(fixture.inputs[0])]);
    assert_eq!(
        signed_nonces(&record),
        [(fixture.inputs[0], NONCE_ON_PLATFORM + 1)]
    );
    assert_eq!(fixture.signer.asked(), 1);
    let listed = fixture
        .manager
        .pending_operations(&fixture.wallet.wallet_id())
        .expect("listed");
    assert_eq!(listed.len(), 1);
    assert_eq!(
        listed[0].kind,
        PendingOperationKind::AddressCreditWithdrawal {
            account_index: ACCOUNT
        }
    );
}

/// The wallet sends the bytes the SDK's own withdrawal sends for the same inputs, with the
/// signatures in the transaction and no witness beside it.
#[tokio::test(flavor = "multi_thread")]
async fn should_send_the_bytes_the_sdks_own_withdrawal_sends() {
    let fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let sent = sent_bytes(&fixture.wallet.pending_operation());
    assert_eq!(sent.witness, None);
    let broadcast = sent.broadcast_request_for_state_transition().unwrap();

    let sdk = Fixture::new().await.sdk;
    let mock = sdk.clone();
    assert_eq!(mock.clone().mock().request_count(&broadcast).await, 0);
    sdk.withdraw_address_funds_with_nonce(
        BTreeMap::from([(fixture.inputs[0], (NONCE_ON_PLATFORM + 1, AMOUNT))]),
        None,
        FEE_STRATEGY.to_vec(),
        CORE_FEE_PER_BYTE,
        Pooling::Never,
        Fixture::core_script(),
        &fixture.signer,
        None,
    )
    .await
    .unwrap_err();

    assert!(mock.clone().mock().request_count(&broadcast).await > 0);
}

/// A proved block holding the withdrawal closes it over the proved balance of its input. What the
/// result wait established is returned whole; without a result, the call says that it holds none.
#[tokio::test(flavor = "multi_thread")]
async fn should_succeed_with_its_evidence_once_a_proved_block_holds_the_withdrawal() {
    for waits in [true, false] {
        let mut fixture = Fixture::new().await;
        fixture.expect_input_after().await;
        let wait = || {
            let mut wait = full_wait(());
            wait.receipt = Some(VerifiedTransactionReceipt {
                block_height: 0,
                code: 0,
                gas_used: 123,
            });
            wait
        };
        let answer = if waits {
            Ok(WaitedResult {
                wait: wait(),
                ..fixture.waited_withdrawal(0)
            })
        } else {
            Err(timed_out())
        };

        let withdrawn = fixture
            .withdraw_with(&ScriptedReads::in_block(0, 0), answer)
            .await
            .expect("the withdrawal executed");

        let step = WriteStep::AddressCreditWithdrawal;
        let (evidence, changed) = if waits {
            (WriteEvidence::waited(step, wait()), 1)
        } else {
            (
                WriteEvidence::absent(step, AbsentWait::ProvedByLaterRead),
                0,
            )
        };
        assert_eq!(withdrawn.evidence, evidence);
        assert_eq!(withdrawn.value.addresses.len(), changed);
        assert_eq!(fixture.credits().await, FUNDS_AFTER);
        assert!(fixture.wallet.open_operations().is_empty());
    }
}

/// A proved block holding the withdrawal with an error fails the call as a paid failure, and
/// closes the record over the balance less the fee.
#[tokio::test(flavor = "multi_thread")]
async fn should_fail_when_a_proved_block_holds_the_withdrawal_with_an_error() {
    let mut fixture = Fixture::new().await;
    fixture.expect_input_after().await;

    let error = fixture
        .withdraw_with(&ScriptedReads::in_block(40_000, 0), Err(timed_out()))
        .await
        .unwrap_err();

    let message = error.to_string();
    assert!(
        message.contains("the address withdrawal was included in block 0 with error code 40000")
            && message.contains("nothing was withdrawn"),
        "{message}"
    );
    assert_eq!(fixture.credits().await, FUNDS_AFTER);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// A caller asking again after an earlier withdrawal that turns out to have executed is told so
/// once, and nothing is signed: asking once more is a new withdrawal, over the next nonce.
#[tokio::test(flavor = "multi_thread")]
async fn should_report_an_earlier_withdrawal_that_executed_instead_of_withdrawing_again() {
    let mut fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let earlier = fixture.wallet.pending_operation().id;
    fixture.expect_input_after().await;

    let error = fixture
        .withdraw_with(&ScriptedReads::in_block(0, 0), Err(timed_out()))
        .await
        .unwrap_err();

    assert_matches!(
        &error,
        PlatformWalletError::EarlierOperationExecuted { operation } if *operation == earlier.to_string()
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(fixture.signer.asked(), 1);
    assert_eq!(fixture.credits().await, FUNDS_AFTER);

    fixture.withdraw().await.unwrap_err();
    assert_eq!(
        signed_nonces(&fixture.wallet.pending_operation()),
        [(fixture.inputs[0], NONCE_ON_PLATFORM + 2)]
    );
}

/// The nonces are used and no block is found by the withdrawal's hash, so nothing tells whether
/// it was the withdrawal that used them: it is not called executed on the balance alone. Past the
/// window it closes as one whose outcome is not known, over the balance read again, and the
/// caller asking again is told to check it.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_call_a_withdrawal_executed_or_not_when_nothing_tells_what_used_its_nonces() {
    let mut fixture = Fixture::new().await;
    let reads = ScriptedReads::answering(consumed_by(9));

    let error = fixture
        .withdraw_with(&reads, Ok(fixture.waited_withdrawal(9)))
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    let sent = fixture.wallet.pending_operation();
    let earlier = fixture
        .wallet
        .recorded_ago(sent, ATTRIBUTION_WINDOW.as_secs() + 1);
    let first_look = fixture.wallet.stored_operation(earlier);
    assert_matches!(
        fixture.resolve(&first_look, &reads).await,
        Resolution::NotYetAttributed { .. }
    );

    fixture.wallet.pass_the_recheck_gap(earlier);
    fixture.expect_input_after().await;
    fixture.sdk.mock().set_response_height(9);
    let told = fixture
        .withdraw_with(&reads, Err(timed_out()))
        .await
        .unwrap_err();

    assert_matches!(
        &told,
        PlatformWalletError::EarlierOperationUnattributed { operation }
            if *operation == earlier.to_string()
    );
    assert_eq!(told.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(fixture.signer.asked(), 1);
    assert_eq!(fixture.credits().await, FUNDS_AFTER);
    let closed = fixture.wallet.stored_operation(earlier);
    assert_eq!(
        (closed.state, closed.applied),
        (
            OperationState::Unattributed {
                consumed_by_height: 9
            },
            true
        )
    );
}

/// An open withdrawal holds the addresses it takes from against every spend of the wallet, and
/// its account against another withdrawal, whatever that one takes from. A transfer of the
/// account from another address goes out beside it.
#[tokio::test(flavor = "multi_thread")]
async fn should_hold_its_addresses_and_its_account_while_it_may_execute() {
    let fixture = Fixture::new().await;
    fixture.withdraw().await.unwrap_err();
    let earlier = fixture.wallet.pending_operation().id;

    let refusals = [
        (
            "a withdrawal of the account from another address",
            fixture
                .withdraw_of(ACCOUNT, fixture.second_input())
                .await
                .unwrap_err(),
        ),
        (
            "a withdrawal of another account from the same address",
            fixture
                .withdraw_of(ACCOUNT + 1, fixture.first_input())
                .await
                .unwrap_err(),
        ),
        (
            "a withdrawal of the account that chooses its inputs",
            fixture
                .withdraw_of(ACCOUNT, InputSelection::Auto)
                .await
                .unwrap_err(),
        ),
        (
            "a transfer from the same address",
            fixture.transfer().await.unwrap_err(),
        ),
        (
            "an identity top-up from the same address",
            fixture
                .wallet
                .top_up_identity_from_addresses(
                    &Identifier::from([9; 32]),
                    [(fixture.inputs[0], AMOUNT)],
                    &fixture.signer,
                    None,
                )
                .await
                .unwrap_err(),
        ),
    ];
    for (case, refusal) in refusals {
        assert_matches!(
            &refusal,
            PlatformWalletError::PendingOperationInProgress { operation }
                if *operation == earlier.to_string(),
            "{case}"
        );
        assert_eq!(
            refusal.payment_delivery(),
            PaymentDelivery::NotSent,
            "{case}"
        );
    }
    assert_eq!(fixture.signer.asked(), 1, "nothing more was signed");

    fixture
        .transfer_of(ACCOUNT, fixture.second_input())
        .await
        .unwrap_err();
    assert_eq!(fixture.signer.asked(), 2);
    assert_eq!(fixture.wallet.open_operations().len(), 2);
}

/// A withdrawal whose inputs the wallet chooses is refused while an operation holds any address
/// of the account, here one of another account's transfer: the same withdrawal made again would
/// otherwise go out from the addresses that one left. It is refused before the balances are asked
/// for, which this mock does not answer.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_choose_inputs_around_an_address_that_is_held() {
    let fixture = Fixture::new().await;
    fixture
        .transfer_of(ACCOUNT + 1, fixture.second_input())
        .await
        .unwrap_err();
    let record = fixture.wallet.pending_operation();

    for chosen in [InputSelection::Auto, InputSelection::AutoForAmount(AMOUNT)] {
        let refusal = fixture.withdraw_of(ACCOUNT, chosen).await.unwrap_err();

        assert_matches!(
            &refusal,
            PlatformWalletError::PendingOperationInProgress { operation }
                if *operation == record.id.to_string()
        );
    }
    assert_eq!(fixture.signer.asked(), 1);
}

/// A withdrawal that is not well formed, whose nonces cannot be read, or that the host does not
/// sign leaves nothing sent and nothing recorded: the next one is free to go.
#[tokio::test(flavor = "multi_thread")]
async fn should_leave_no_record_of_a_withdrawal_that_was_not_signed() {
    let fixture = Fixture::new().await;
    let platform = fixture.wallet.platform();
    // Platform's answer for this address is not known to the mock.
    let unanswered = InputSelection::Explicit(BTreeMap::from([(
        PlatformAddress::P2pkh([0x77; 20]),
        AMOUNT,
    )]));
    let to_no_address = platform
        .withdraw(
            ACCOUNT,
            fixture.first_input(),
            CoreScript::from_bytes(vec![0x6a]),
            CORE_FEE_PER_BYTE,
            FEE_STRATEGY.to_vec(),
            None,
            &fixture.signer,
        )
        .await
        .unwrap_err();
    let from_none = fixture
        .withdraw_of(ACCOUNT, InputSelection::Explicit(BTreeMap::new()))
        .await
        .unwrap_err();
    let unread = fixture.withdraw_of(ACCOUNT, unanswered).await.unwrap_err();
    assert_eq!(fixture.signer.asked(), 0);
    fixture.signer.declines.store(true, Ordering::SeqCst);
    let unsigned = fixture.withdraw().await.unwrap_err();

    assert!(to_no_address.to_string().contains("P2PKH or P2SH"));
    assert!(from_none.to_string().contains("at least one input"));
    assert!(unsigned.to_string().contains("the user declined"));
    for refusal in [to_no_address, from_none, unread, unsigned] {
        assert_eq!(
            refusal.payment_delivery(),
            PaymentDelivery::NotSent,
            "{refusal:?}"
        );
    }
    assert!(fixture.wallet.open_operations().is_empty());

    fixture.signer.declines.store(false, Ordering::SeqCst);
    fixture.withdraw().await.unwrap_err();
    assert_eq!(fixture.wallet.open_operations().len(), 1);
}

/// A wallet removed once the withdrawal was signed sends nothing.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_send_a_withdrawal_of_a_wallet_removed_after_it_was_signed() {
    let mut fixture = Fixture::new().await;
    let expected = {
        let unanswered = Fixture::new().await;
        unanswered.withdraw().await.unwrap_err();
        sent_bytes(&unanswered.wallet.pending_operation())
    };

    let error = fixture
        .withdraw_paused(
            &ScriptedReads::unreachable(),
            SpendAnswer::Waited(Err(timed_out())),
            async || Ok(()),
            async || {
                fixture
                    .manager
                    .remove_wallet(&fixture.wallet.wallet_id())
                    .await
                    .expect("removed");
            },
        )
        .await
        .unwrap_err();

    assert_matches!(error, PlatformWalletError::WalletRemovedBeforeSend(_));
    assert_eq!(fixture.signer.asked(), 1);
    let broadcast = expected.broadcast_request_for_state_transition().unwrap();
    assert_eq!(fixture.sdk.mock().request_count(&broadcast).await, 0);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// A wallet removed while its withdrawal waits stores nothing, and the caller is told that the
/// withdrawal may have been sent: its record, which would show the outcome, went with the wallet.
#[tokio::test(flavor = "multi_thread")]
async fn should_say_a_withdrawal_may_have_been_sent_when_its_wallet_is_removed_meanwhile() {
    let fixture = Fixture::new().await;
    let spend = AddressSpend::Withdrawal(AddressCreditWithdrawal {
        account_index: ACCOUNT,
    });

    let error = fixture
        .wallet
        .spend_from_addresses_with(
            &ScriptedReads::in_block(0, 0),
            spend,
            &[Gate::PlatformAddress(fixture.inputs[0])],
            async |admission| {
                fixture
                    .wallet
                    .platform()
                    .sign_withdrawal(
                        admission,
                        ACCOUNT,
                        fixture.first_input(),
                        Fixture::core_script(),
                        CORE_FEE_PER_BYTE,
                        FEE_STRATEGY.to_vec(),
                        None,
                        None,
                        &fixture.signer,
                    )
                    .await
            },
            async |signed| {
                let sent = fixture
                    .wallet
                    .send_signed_address_spend(spend, signed)
                    .await?;
                fixture
                    .manager
                    .remove_wallet(&fixture.wallet.wallet_id())
                    .await
                    .expect("removed");
                fixture.store.clear_stored();
                Ok((
                    sent.0,
                    SpendAnswer::Waited(Ok(fixture.waited_withdrawal(0))),
                ))
            },
        )
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert!(fixture.store.stored_changesets().is_empty());
    assert!(fixture.wallet.open_operations().is_empty());
}

/// A withdrawal proved executed succeeds though its input's balance did not reach the disk. Its
/// record stays open and holds the address until it is stored: closed, nothing would write it
/// again.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_an_executed_withdrawal_open_until_its_balance_is_stored() {
    let mut fixture = Fixture::new().await;
    fixture.expect_input_after().await;
    let executed = ScriptedReads::in_block(0, 0);
    fixture
        .store
        .refuse_stores(Some(PersistenceErrorKind::Transient));

    fixture
        .withdraw_with(&executed, Err(timed_out()))
        .await
        .expect("the withdrawal executed");

    let record = fixture.wallet.pending_operation();
    assert_matches!(record.state, OperationState::Landed { height: 0, .. });

    fixture.store.refuse_stores(None);
    fixture.store.clear_stored();
    assert_matches!(
        fixture.resolve(&record, &executed).await,
        Resolution::Closed(OperationState::Landed { height: 0, .. })
    );
    assert!(fixture
        .store
        .stored_changesets()
        .into_iter()
        .filter_map(|changes| changes.platform_addresses)
        .any(|changes| !changes.addresses.is_empty()));
    assert_eq!(fixture.credits().await, FUNDS_AFTER);
}

/// A withdrawal from a `P2pqkh` address, signed with the wallet's seed, is recorded the same way.
#[tokio::test(flavor = "multi_thread")]
async fn should_record_a_withdrawal_from_a_p2pqkh_address_signed_with_the_seed() {
    let fixture = Fixture::new().await;
    let platform = fixture.wallet.platform();
    let withdraw = async || {
        platform
            .withdraw_with_p2pqkh_seed(
                ACCOUNT,
                InputSelection::ExplicitWithNonces(BTreeMap::from([(fixture.payee, (1, AMOUNT))])),
                Fixture::core_script(),
                CORE_FEE_PER_BYTE,
                FEE_STRATEGY.to_vec(),
                // The seed `WalletScenario` creates its wallet from.
                Some(zeroize::Zeroizing::new([7; 64])),
                &fixture.signer,
            )
            .await
            .unwrap_err()
    };

    let error = withdraw().await;

    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    let record = fixture.wallet.pending_operation();
    assert_eq!(record.gates, [Gate::PlatformAddress(fixture.payee)]);
    assert_eq!(signed_nonces(&record), [(fixture.payee, 1)]);
    assert_eq!(
        fixture.signer.asked(),
        0,
        "the seed signs, and not the host"
    );
    assert_matches!(
        withdraw().await,
        PlatformWalletError::PendingOperationInProgress { .. }
    );
}
