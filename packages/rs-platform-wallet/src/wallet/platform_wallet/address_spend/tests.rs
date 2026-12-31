//! Transfers between Platform addresses, sent with their real steps over a mock SDK.

use std::sync::atomic::Ordering;

use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
use dash_sdk::platform::transition::broadcast::default_wait_request;
use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
use dash_sdk::platform::transition::outcome::{CannotExecuteReason, TransitionOutcome};
use dash_sdk::platform::transition::transfer_address_funds::TransferAddressFunds;
use dpp::identity::core_script::CoreScript;
use dpp::state_transition::split_form::RawStateTransition;

use super::fixture::*;
use super::*;
use crate::error::PaymentDelivery;
use crate::outbox::kind::{AddressFundsTransfer, OperationKind};
use crate::outbox::resolve::{Resolution, ATTRIBUTION_WINDOW};
use crate::test_support::outbox::{
    consumed_by, refuse_broadcasts_of, still_possible, ScriptedReads,
};
use crate::test_support::prelude::*;
use crate::wallet::platform_addresses::InputSelection;
use crate::write_evidence::test_waits::full_wait;
use crate::write_evidence::{AbsentWait, WriteEvidence, WriteStep};

fn timed_out() -> dash_sdk::Error {
    dash_sdk::Error::Generic("the wait timed out".to_string())
}

/// The bytes and the witness `record` stores of its last attempt.
fn sent_bytes(record: &PendingOperation) -> RawStateTransition {
    let attempt = record.attempts.last().expect("an attempt");
    RawStateTransition {
        transaction: attempt.bytes.clone(),
        witness: attempt.witness.clone(),
    }
}

/// The nonces the transfer `record` stores signed, by address.
fn signed_nonces(record: &PendingOperation) -> Vec<(PlatformAddress, u32)> {
    let (_, StateTransition::AddressFundsTransfer(transfer), _) =
        latest_transition(record).expect("readable")
    else {
        panic!("not an address transfer");
    };
    transfer
        .inputs()
        .iter()
        .map(|(address, (nonce, _))| (*address, *nonce))
        .collect()
}

#[test]
fn should_store_an_address_transfer_as_its_account_under_its_own_tag() {
    let kind = OperationKind::AddressFundsTransfer(AddressFundsTransfer {
        account_index: 0x0102_0304,
    });

    assert_eq!(kind.tag(), 19);
    assert_eq!(kind.payload(), [1, 4, 3, 2, 1]);
    assert_eq!(OperationKind::decode(19, &kind.payload()), Some(kind));
    // A payload of another version or length is one this build cannot read.
    for unreadable in [
        &[2, 4, 3, 2, 1][..],
        &[1, 4, 3, 2],
        &[1, 4, 3, 2, 1, 0],
        &[],
    ] {
        assert_eq!(OperationKind::decode(19, unreadable), None);
    }
}

/// A transfer no node answered is kept with its signed bytes, holding its input, and the caller
/// is told that it may have been sent.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_an_unconfirmed_transfer_recorded_with_its_signed_bytes() {
    let fixture = Fixture::new().await;

    let error = fixture.transfer().await.unwrap_err();

    assert_matches!(
        &error,
        PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    let record = fixture.wallet.pending_operation();
    assert_eq!(record.state, OperationState::Dispatched);
    assert_eq!(
        record.kind,
        OperationKind::AddressFundsTransfer(AddressFundsTransfer {
            account_index: ACCOUNT
        })
    );
    assert_eq!(
        record.gates,
        [Gate::PlatformAddress(fixture.inputs[0])],
        "an output holds nothing"
    );
    assert_eq!(
        signed_nonces(&record),
        [(fixture.inputs[0], NONCE_ON_PLATFORM + 1)]
    );
    assert_eq!(fixture.signer.asked(), 1);
}

/// The wallet sends the bytes the SDK's own transfer sends for the same inputs, with the
/// signatures in the transaction and no witness beside it.
#[tokio::test(flavor = "multi_thread")]
async fn should_send_the_bytes_the_sdks_own_transfer_sends() {
    let fixture = Fixture::new().await;
    fixture.transfer().await.unwrap_err();
    let sent = sent_bytes(&fixture.wallet.pending_operation());
    assert_eq!(sent.witness, None);
    let broadcast = sent.broadcast_request_for_state_transition().unwrap();

    let sdk = Fixture::new().await.sdk;
    let mock = sdk.clone();
    assert_eq!(mock.clone().mock().request_count(&broadcast).await, 0);
    sdk.transfer_address_funds_with_nonce(
        BTreeMap::from([(fixture.inputs[0], (NONCE_ON_PLATFORM + 1, AMOUNT))]),
        fixture.outputs(),
        FEE_STRATEGY.to_vec(),
        &fixture.signer,
        None,
    )
    .await
    .unwrap_err();

    assert!(mock.clone().mock().request_count(&broadcast).await > 0);
}

/// A proved block holding the transfer closes it, over the proved balances of its addresses.
/// What the result wait established is returned whole, with the balances it proved.
#[tokio::test(flavor = "multi_thread")]
async fn should_return_the_wait_of_a_transfer_a_proved_block_holds() {
    let mut fixture = Fixture::new().await;
    fixture.expect_addresses_after().await;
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
                ..fixture.waited(0)
            }),
        )
        .await
        .expect("the transfer executed");

    assert_eq!(
        transferred.evidence,
        WriteEvidence::waited(WriteStep::AddressFundsTransfer, waited())
    );
    let changes = transferred.value;
    assert_eq!(
        (changes.addresses.len(), changes.p2pqkh_addresses.len()),
        (1, 1)
    );
    assert_eq!(fixture.credits().await, FUNDS_AFTER + AMOUNT);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// The result wait returned nothing verified, or the first node refused the transfer and was not
/// waited on, and a proved block shows that it executed: the call succeeds, returns no change and
/// says that it holds no wait. The balances are in the wallet all the same.
#[tokio::test(flavor = "multi_thread")]
async fn should_say_an_executed_transfer_has_no_wait_when_none_returned_a_result() {
    for refused in [true, false] {
        let mut fixture = Fixture::new().await;
        fixture.expect_addresses_after().await;
        let executed = ScriptedReads::in_block(0, 0);

        let transferred = if refused {
            fixture.transfer_refused(&executed).await
        } else {
            fixture.transfer_with(&executed, Err(timed_out())).await
        }
        .expect("the transfer executed");

        assert_eq!(
            transferred.evidence,
            WriteEvidence::absent(
                WriteStep::AddressFundsTransfer,
                AbsentWait::ProvedByLaterRead
            )
        );
        assert_eq!(transferred.value, PlatformAddressChangeSet::default());
        assert_eq!(fixture.credits().await, FUNDS_AFTER + AMOUNT);
        assert!(fixture.wallet.open_operations().is_empty());
    }
}

/// The result wait can bring the verified block result itself. It is all the proof there is to
/// have: the transfer succeeds though no node answers another read of it.
#[tokio::test(flavor = "multi_thread")]
async fn should_succeed_on_the_receipt_of_the_result_wait_when_no_node_answers_a_lookup() {
    let mut fixture = Fixture::new().await;
    fixture.expect_addresses_after().await;
    let mut waited = fixture.waited(0);
    waited.wait.receipt = Some(VerifiedTransactionReceipt {
        block_height: 0,
        code: 0,
        gas_used: 0,
    });

    fixture
        .transfer_with(&ScriptedReads::unreachable(), Ok(waited))
        .await
        .expect("the transfer executed");

    assert_eq!(fixture.credits().await, FUNDS_AFTER + AMOUNT);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// A proved block holding the transfer with an error fails the call as a paid failure, and
/// closes the record over the balances less the fee.
#[tokio::test(flavor = "multi_thread")]
async fn should_fail_when_a_proved_block_holds_the_transfer_with_an_error() {
    let mut fixture = Fixture::new().await;
    fixture.expect_addresses_after().await;

    let error = fixture
        .transfer_with(&ScriptedReads::in_block(40_000, 0), Err(timed_out()))
        .await
        .unwrap_err();

    let message = error.to_string();
    assert!(
        message.contains("the address transfer was included in block 0 with error code 40000")
            && message.contains("nothing was transferred"),
        "{message}"
    );
    assert_eq!(fixture.credits().await, FUNDS_AFTER + AMOUNT);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// Another transition took one of the transfer's nonces while another was free, so the transfer
/// did not execute and never will. A node's refusal is its reason then, and the account is free.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_a_transfer_that_can_no_longer_execute() {
    let fixture = Fixture::new().await;
    let reads = ScriptedReads::answering(TransitionOutcome::CannotExecute(
        CannotExecuteReason::InputUsed,
    ));

    let refused = fixture.transfer_refused(&reads).await.unwrap_err();
    assert!(refused.is_platform_refusal(), "{refused:?}");
    assert!(fixture.wallet.open_operations().is_empty());

    let unanswered = fixture
        .transfer_with(&reads, Err(timed_out()))
        .await
        .unwrap_err();
    assert!(
        unanswered
            .to_string()
            .contains("the address transfer did not execute and no longer can"),
        "{unanswered}"
    );
    assert!(fixture.wallet.open_operations().is_empty());
}

/// A node refuses the transfer as it arrives. No other node was given it, so its result is not
/// waited for. The node's word is no proof: the caller gets the reason, the record stays open,
/// and the account's next transfer is refused before it is signed.
#[tokio::test(flavor = "multi_thread")]
async fn should_return_a_nodes_refusal_at_once_and_keep_the_transfer_recorded() {
    let expected = {
        let unanswered = Fixture::new().await;
        unanswered.transfer().await.unwrap_err();
        unanswered.wallet.pending_operation()
    };
    let mut fixture = Fixture::new().await;
    refuse_broadcasts_of(&mut fixture.sdk, &expected, &not_enough_funds());

    let error = fixture.transfer().await.unwrap_err();

    assert!(error.is_platform_refusal(), "{error:?}");
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    let record = fixture.wallet.pending_operation();
    assert_eq!(record.attempts[0].bytes, expected.attempts[0].bytes);
    let wait = default_wait_request(sent_bytes(&record).id(), fixture.sdk.version());
    assert_eq!(fixture.sdk.mock().request_count(&wait).await, 0);

    // No nonce it signed is used yet, so it may still execute.
    let next = fixture
        .transfer_with(
            &ScriptedReads::answering(still_possible()),
            Err(timed_out()),
        )
        .await
        .unwrap_err();
    assert_matches!(
        &next,
        PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == record.id.to_string()
    );
    assert_eq!(next.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(fixture.signer.asked(), 1);
}

/// A caller asking again after an earlier transfer that turns out to have executed is told so
/// once, and nothing is signed: asking once more is a new transfer.
#[tokio::test(flavor = "multi_thread")]
async fn should_report_an_earlier_transfer_that_executed_instead_of_transferring_again() {
    let mut fixture = Fixture::new().await;
    fixture.transfer().await.unwrap_err();
    let earlier = fixture.wallet.pending_operation().id;
    fixture.expect_addresses_after().await;
    let executed = ScriptedReads::in_block(0, 0);

    let error = fixture
        .transfer_with(&executed, Err(timed_out()))
        .await
        .unwrap_err();

    assert_matches!(
        &error,
        PlatformWalletError::EarlierOperationExecuted { operation } if *operation == earlier.to_string()
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(fixture.signer.asked(), 1);
    assert_eq!(fixture.credits().await, FUNDS_AFTER + AMOUNT);

    fixture
        .transfer_with(&executed, Err(timed_out()))
        .await
        .expect("a new transfer");
    assert_eq!(fixture.signer.asked(), 2);
}

/// The nonces are used, and no block is found by the transfer's hash: the transfer may be what
/// used them. The proof of the result wait shows balances, which are stored, and does not show
/// what made them. So the caller is told that it may have been sent. Past the window, and a while
/// after a look first found the nonces used, the record closes as one whose outcome is not known.
/// A network below protocol version 15, which serves no lookup by hash, leaves every transfer so.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_call_a_transfer_executed_or_not_when_nothing_tells_what_used_its_nonces() {
    for lookup_served in [true, false] {
        let mut fixture = Fixture::new().await;
        let reads = || {
            let reads = ScriptedReads::answering(consumed_by(9));
            if lookup_served {
                reads
            } else {
                reads.without_lookup_by_hash()
            }
        };

        let error = fixture
            .transfer_with(&reads(), Ok(fixture.waited(9)))
            .await
            .unwrap_err();

        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
        assert_eq!(fixture.credits().await, FUNDS_AFTER + AMOUNT);
        let sent = fixture.wallet.pending_operation();
        assert_matches!(
            fixture.resolve(&sent, &reads()).await,
            Resolution::NotYetAttributed { .. }
        );

        let earlier = fixture
            .wallet
            .recorded_ago(sent, ATTRIBUTION_WINDOW.as_secs() + 1);
        // The first look of this process to find the nonces used does not close it.
        let first_look = fixture.wallet.stored_operation(earlier);
        assert_matches!(
            fixture.resolve(&first_look, &reads()).await,
            Resolution::NotYetAttributed { .. }
        );

        fixture.wallet.pass_the_recheck_gap(earlier);
        fixture.expect_addresses_after().await;
        fixture.sdk.mock().set_response_height(9);
        let told = fixture
            .transfer_with(&reads(), Err(timed_out()))
            .await
            .unwrap_err();
        assert_matches!(
            &told,
            PlatformWalletError::EarlierOperationUnattributed { operation }
                if *operation == earlier.to_string()
        );
        assert_eq!(told.payment_delivery(), PaymentDelivery::NotSent);
        assert_eq!(fixture.signer.asked(), 1);
        assert!(fixture.wallet.open_operations().is_empty());
    }
}

/// The user is told to check the balance before transferring again, so a transfer closes with an
/// unknown outcome only once the addresses it names are read again, from a node that has the block
/// which used its nonces, and stored: it may have executed.
#[tokio::test(flavor = "multi_thread")]
async fn should_store_the_balances_when_a_transfer_closes_with_an_unknown_outcome() {
    let mut fixture = Fixture::new().await;
    fixture.transfer().await.unwrap_err();
    let sent = fixture.wallet.pending_operation();
    let earlier = fixture
        .wallet
        .recorded_ago(sent, ATTRIBUTION_WINDOW.as_secs() + 1);
    fixture.wallet.pass_the_recheck_gap(earlier);
    let reads = ScriptedReads::answering(consumed_by(9));
    let unattributed = OperationState::Unattributed {
        consumed_by_height: 9,
    };
    fixture.expect_addresses_after().await;
    fixture.store.clear_stored();

    fixture.sdk.mock().set_response_height(8);
    let told = fixture
        .transfer_with(&reads, Err(timed_out()))
        .await
        .unwrap_err();

    assert_matches!(told, PlatformWalletError::PendingOperationInProgress { .. });
    let open = fixture.wallet.stored_operation(earlier);
    assert_eq!((open.state, open.applied), (unattributed, false));

    fixture.sdk.mock().set_response_height(9);
    let told = fixture
        .transfer_with(&reads, Err(timed_out()))
        .await
        .unwrap_err();

    assert_matches!(
        told,
        PlatformWalletError::EarlierOperationUnattributed { .. }
    );
    let closed = fixture.wallet.stored_operation(earlier);
    assert_eq!((closed.state, closed.applied), (unattributed, true));
    assert_eq!(fixture.credits().await, FUNDS_AFTER + AMOUNT);
    assert!(fixture
        .store
        .stored_changesets()
        .into_iter()
        .filter_map(|changes| changes.platform_addresses)
        .any(|changes| !changes.addresses.is_empty() && !changes.p2pqkh_addresses.is_empty()));
    assert_eq!(fixture.signer.asked(), 1);
}

/// An open transfer holds the addresses it takes from against every spend of the wallet, and its
/// account against another transfer, whatever that one takes from. A transfer of another account
/// from another address goes out beside it.
#[tokio::test(flavor = "multi_thread")]
async fn should_hold_its_addresses_and_its_account_while_it_may_execute() {
    let fixture = Fixture::new().await;
    fixture.transfer().await.unwrap_err();
    let platform = fixture.wallet.platform();
    let held = fixture.inputs[0];
    let signed = fixture.signer.asked();

    let refusals = [
        (
            "a transfer of the account from another address",
            fixture
                .transfer_of(ACCOUNT, fixture.second_input())
                .await
                .unwrap_err(),
        ),
        (
            "a transfer of another account from the same address",
            fixture
                .transfer_of(ACCOUNT + 1, fixture.first_input())
                .await
                .unwrap_err(),
        ),
        (
            "a withdrawal from the same address",
            platform
                .withdraw(
                    ACCOUNT,
                    fixture.first_input(),
                    CoreScript::new_p2pkh([0x33; 20]),
                    1,
                    FEE_STRATEGY.to_vec(),
                    None,
                    &fixture.signer,
                )
                .await
                .unwrap_err(),
        ),
        (
            "an identity top-up from the same address",
            fixture
                .wallet
                .top_up_identity_from_addresses(
                    &Identifier::from([9; 32]),
                    [(held, AMOUNT)],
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
            PlatformWalletError::PendingOperationInProgress { .. },
            "{case}"
        );
        assert_eq!(
            refusal.payment_delivery(),
            PaymentDelivery::NotSent,
            "{case}"
        );
    }
    assert_eq!(fixture.signer.asked(), signed, "nothing more was signed");

    fixture
        .transfer_of(ACCOUNT + 1, fixture.second_input())
        .await
        .unwrap_err();
    assert_eq!(fixture.signer.asked(), signed + 1);
    assert_eq!(fixture.wallet.open_operations().len(), 2);
}

/// A transfer whose inputs the wallet chooses is refused while an operation holds any address of
/// the account, here one of another account's transfer: the same payment made again would
/// otherwise go out from the addresses that one left. It is refused before the balances are
/// asked for, which this mock does not answer.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_choose_inputs_around_an_address_that_is_held() {
    for post_quantum in [false, true] {
        let fixture = Fixture::new().await;
        let held = if post_quantum {
            InputSelection::ExplicitWithNonces(BTreeMap::from([(fixture.payee, (1, AMOUNT))]))
        } else {
            fixture.second_input()
        };
        let to = PlatformAddress::P2pqkh([0x44; 32]);
        fixture
            .wallet
            .platform()
            .transfer(
                ACCOUNT + 1,
                held,
                BTreeMap::from([(to, AMOUNT)]),
                FEE_STRATEGY.to_vec(),
                None,
                &fixture.signer,
            )
            .await
            .unwrap_err();
        let record = fixture.wallet.pending_operation();

        let refusal = fixture
            .transfer_of(ACCOUNT, InputSelection::Auto)
            .await
            .unwrap_err();

        assert_matches!(
            &refusal,
            PlatformWalletError::PendingOperationInProgress { operation }
                if *operation == record.id.to_string()
        );
        assert_eq!(fixture.signer.asked(), 1);
    }
}

/// An open transfer is found before anything is asked of the network. It refuses the next one also
/// when no node answers what version the network runs, as none does here. And it cannot close
/// while that is asked, which would let the next one pay again without a word of the first.
#[tokio::test(flavor = "multi_thread")]
async fn should_look_for_an_open_transfer_before_it_asks_the_network() {
    let offline = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .expect("mock sdk");
    let fixture = Fixture::on(offline).await;
    let transfer = AddressFundsTransfer {
        account_index: ACCOUNT,
    };
    let outbox = fixture.wallet.outbox();
    let admission = outbox
        .admit(
            fixture.wallet.wallet_id(),
            AddressSpend::Transfer(transfer).intent_key(),
        )
        .await
        .expect("admitted");
    let earlier = outbox
        .reserve_admitted(
            admission,
            OperationKind::AddressFundsTransfer(transfer),
            vec![Gate::PlatformAddress(fixture.inputs[0])],
        )
        .expect("recorded");

    let refusal = fixture.transfer().await.unwrap_err();

    assert_matches!(
        &refusal,
        PlatformWalletError::PendingOperationInProgress { operation }
            if *operation == earlier.id().to_string()
    );
    assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);
}

/// The transfer asks for the nonces of its inputs once the earlier operation is settled: read
/// before that, they could be the ones that operation used.
#[tokio::test(flavor = "multi_thread")]
async fn should_start_a_transfer_only_once_the_earlier_operation_is_settled() {
    let mut fixture = Fixture::new().await;
    fixture.transfer().await.unwrap_err();
    let earlier = fixture.wallet.pending_operation();
    fixture.expect_addresses_after().await;
    let spend = AddressSpend::Transfer(AddressFundsTransfer {
        account_index: ACCOUNT,
    });

    let started = fixture
        .wallet
        .spend_from_addresses_with(
            &ScriptedReads::in_block(40_000, 0),
            spend,
            &earlier.gates,
            async |_| {
                assert!(fixture.wallet.open_operations().is_empty());
                assert_matches!(
                    fixture.wallet.stored_operation(earlier.id).state,
                    OperationState::FailedPaid { .. }
                );
                Err::<(), _>(PlatformWalletError::AddressOperation("started".into()))
            },
            async |()| unreachable!("nothing was signed"),
        )
        .await
        .unwrap_err();

    assert!(started.to_string().contains("started"), "{started}");
    assert_eq!(started.payment_delivery(), PaymentDelivery::NotSent);
}

/// A transfer whose nonces cannot be read, or that the host does not sign, leaves nothing sent
/// and nothing recorded: the next one is free to go.
#[tokio::test(flavor = "multi_thread")]
async fn should_leave_no_record_of_a_transfer_that_was_not_signed() {
    let fixture = Fixture::new().await;
    // Platform's answer for this address is not known to the mock.
    let unanswered = InputSelection::Explicit(BTreeMap::from([(
        PlatformAddress::P2pkh([0x77; 20]),
        AMOUNT,
    )]));

    let unread = fixture.transfer_of(ACCOUNT, unanswered).await.unwrap_err();
    assert_eq!(unread.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(fixture.signer.asked(), 0);
    assert!(fixture.wallet.open_operations().is_empty());

    fixture.signer.declines.store(true, Ordering::SeqCst);
    let unsigned = fixture.transfer().await.unwrap_err();
    assert_eq!(unsigned.payment_delivery(), PaymentDelivery::NotSent);
    assert!(unsigned.to_string().contains("the user declined"));
    assert!(fixture.wallet.open_operations().is_empty());

    fixture.signer.declines.store(false, Ordering::SeqCst);
    fixture.transfer().await.unwrap_err();
    assert_eq!(fixture.wallet.open_operations().len(), 1);
}

/// A wallet removed once the transfer was signed sends nothing.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_send_a_transfer_of_a_wallet_removed_after_it_was_signed() {
    let mut fixture = Fixture::new().await;
    let expected = {
        let unanswered = Fixture::new().await;
        unanswered.transfer().await.unwrap_err();
        sent_bytes(&unanswered.wallet.pending_operation())
    };

    let error = fixture
        .transfer_answered(
            &ScriptedReads::unreachable(),
            SpendAnswer::Waited(Err(timed_out())),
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

/// A transfer proved executed succeeds though its balances did not reach the disk, or were read
/// from a node behind its block. Its record stays open and holds the address until they are
/// stored: closed, nothing would write them again.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_an_executed_transfer_open_until_its_balances_are_stored() {
    for behind in [true, false] {
        let mut fixture = Fixture::new().await;
        fixture.expect_addresses_after().await;
        fixture
            .sdk
            .mock()
            .set_response_height(if behind { 8 } else { 9 });
        let executed = ScriptedReads::in_block(0, 9);
        if !behind {
            fixture
                .store
                .refuse_stores(Some(PersistenceErrorKind::Transient));
        }

        fixture
            .transfer_with(&executed, Err(timed_out()))
            .await
            .expect("the transfer executed");

        let case = format!("read behind the block: {behind}");
        let record = fixture.wallet.pending_operation();
        assert_matches!(
            record.state,
            OperationState::Landed { height: 9, .. },
            "{case}"
        );

        fixture.store.refuse_stores(None);
        fixture.sdk.mock().set_response_height(9);
        fixture.store.clear_stored();
        assert_matches!(
            fixture.resolve(&record, &executed).await,
            Resolution::Closed(OperationState::Landed { height: 9, .. }),
            "{case}"
        );
        let stored: Vec<_> = fixture
            .store
            .stored_changesets()
            .into_iter()
            .filter_map(|changes| changes.platform_addresses)
            .collect();
        assert!(
            stored.iter().any(
                |changes| !changes.addresses.is_empty() && !changes.p2pqkh_addresses.is_empty()
            ),
            "{case}: {stored:?}"
        );
        assert_eq!(fixture.credits().await, FUNDS_AFTER + AMOUNT, "{case}");
        assert!(fixture.wallet.open_operations().is_empty(), "{case}");
    }
}

/// A transfer from a `P2pqkh` address, signed with the wallet's seed, is recorded the same way.
#[tokio::test(flavor = "multi_thread")]
async fn should_record_a_transfer_from_a_p2pqkh_address_signed_with_the_seed() {
    let fixture = Fixture::new().await;
    let platform = fixture.wallet.platform();
    let transfer = async || {
        platform
            .transfer_with_p2pqkh_seed(
                ACCOUNT,
                InputSelection::ExplicitWithNonces(BTreeMap::from([(fixture.payee, (1, AMOUNT))])),
                BTreeMap::from([(PlatformAddress::P2pqkh([0x44; 32]), AMOUNT)]),
                FEE_STRATEGY.to_vec(),
                // The seed `WalletScenario` creates its wallet from.
                Some(zeroize::Zeroizing::new([7; 64])),
                &fixture.signer,
            )
            .await
            .unwrap_err()
    };

    let error = transfer().await;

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
        transfer().await,
        PlatformWalletError::PendingOperationInProgress { .. }
    );
}

/// A record whose stored bytes are no spend from addresses names none to read, so an outcome that
/// changed balances is not taken for one that is stored.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_store_an_outcome_over_bytes_that_are_no_spend_from_addresses() {
    let fixture = Fixture::new().await;
    fixture.transfer().await.unwrap_err();
    let mut record = fixture.wallet.pending_operation();
    record.attempts[0].bytes = vec![0; 8];

    let applied = fixture
        .wallet
        .apply_address_spend_outcome(&record, &OperationState::FailedPaid { height: 0, code: 1 })
        .await;

    assert_matches!(applied, Err(ApplyError::Handler(_)));
}
