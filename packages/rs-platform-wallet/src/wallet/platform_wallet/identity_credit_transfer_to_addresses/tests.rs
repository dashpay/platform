//! A credit transfer to Platform addresses as a pending operation, against a mock SDK and
//! scripted proved reads. What it shares with a withdrawal and with a transfer to an identity is
//! tested there.

use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
use dash_sdk::platform::transition::transfer_to_addresses::TransferToAddresses;
use dpp::consensus::codes::ErrorWithCode;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::accessors::IdentityCreditTransferToAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_credit_transfer_transition::accessors::IdentityCreditTransferTransitionAccessorsV0;
use dpp::state_transition::identity_credit_withdrawal_transition::accessors::IdentityCreditWithdrawalTransitionAccessorsV0;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::split_form::RawStateTransition;

use super::*;
use crate::error::{PaymentDelivery, PlatformWalletError};
use crate::outbox::kind::OperationKind;
use crate::outbox::policy::ResumePolicy;
use crate::outbox::record::{
    CannotLandReason, OperationId, OperationState, OperationSummary, PendingOperation,
};
use crate::outbox::resolve::{Resolution, ATTRIBUTION_WINDOW};
use crate::outbox::store::InMemoryOutboxStore;
use crate::outbox::view::{PendingOperationInfo, PendingOperationKind};
use crate::test_support::fixtures::{latest_sdk, network_at_the_latest_protocol_version};
use crate::test_support::outbox::{consumed_by, still_possible, ScriptedReads};
use crate::test_support::prelude::*;
use crate::test_support::RecordingPersister;
use crate::wallet::identity::network::{
    signed_credit_transfer, signed_credit_transfer_to_addresses, signed_withdrawal, WaitedResult,
};
use crate::wallet::platform_wallet::identity_credit_spend::fixture::*;
use crate::write_evidence::test_waits::{full_wait_in, metadata, waited_at};
use crate::write_evidence::{AbsentWait, WriteEvidence, WriteStep};

/// The nonce the first transition of [`Fixture`] signs.
const FIRST_NONCE: u64 = NONCE_ON_PLATFORM + 1;
/// An address outside the wallet, of a type the latest protocol version credits.
const PAYEE: PlatformAddress = PlatformAddress::P2pqkh([8; 32]);

fn to_payee() -> BTreeMap<PlatformAddress, Credits> {
    BTreeMap::from([(PAYEE, AMOUNT)])
}

fn timed_out() -> SpendAnswer {
    SpendAnswer::Waited(Err(dash_sdk::Error::Generic(
        "the wait timed out".to_string(),
    )))
}

/// The wallet of [`Fixture`] on a network at the latest protocol version, which credits post-quantum
/// addresses, over a host that stores such addresses of the wallet's own.
async fn fixture() -> Fixture {
    let sdk = latest_sdk();
    network_at_the_latest_protocol_version(&sdk).await;
    Fixture::stored_by(
        sdk,
        Arc::new(
            RecordingPersister::new().attesting(PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES),
        ),
        Arc::new(InMemoryOutboxStore::new()),
    )
    .await
}

impl Fixture {
    /// The transfer as a host asks for it. The mock answers neither the broadcast nor the result
    /// wait, so it is sent and left unconfirmed.
    async fn pay(
        &self,
        recipients: BTreeMap<PlatformAddress, Credits>,
    ) -> WalletResult<Written<Credits>> {
        self.wallet
            .transfer_identity_credits_to_addresses(
                &self.identity_id,
                recipients,
                &self.signer,
                None,
            )
            .await
    }

    /// The transfer to `recipients` with its real steps, the network answering `answer` and the
    /// proved reads answering as `reads`.
    async fn pay_with(
        &self,
        recipients: BTreeMap<PlatformAddress, Credits>,
        reads: &ScriptedReads,
        answer: SpendAnswer,
    ) -> WalletResult<Written<Credits>> {
        let identity = self.wallet.identity();
        self.wallet
            .transfer_identity_credits_to_addresses_with(
                reads,
                &self.identity_id,
                &recipients,
                async |admission| {
                    identity
                        .sign_credit_transfer_to_addresses(
                            admission,
                            &self.identity_id,
                            &recipients,
                            &self.signer,
                            None,
                        )
                        .await
                },
                async |signed| {
                    let sent = identity
                        .send_signed_credit_spend(&self.wallet, signed)
                        .await?;
                    Ok(SentCreditSpend {
                        operation: sent.operation,
                        answer,
                    })
                },
            )
            .await
    }

    /// The result wait answering with `balance` for `payer` and with what `held` holds.
    fn waited_for_payment(
        payer: Identifier,
        balance: Credits,
        held: &BTreeMap<PlatformAddress, Credits>,
        height: u64,
    ) -> WaitedResult {
        WaitedResult {
            result: StateTransitionProofResult::VerifiedIdentityWithAddressInfos(
                proved_identity(payer, Some(balance)),
                held.iter()
                    .map(|(address, credits)| (*address, Some((0, *credits))))
                    .collect(),
            ),
            wait: waited_at(metadata(height)),
        }
    }

    /// The open operation of the wallet that is not `other`.
    fn open_beside(&self, other: OperationId) -> PendingOperation {
        self.wallet
            .open_operations()
            .into_iter()
            .find(|open| open.id != other)
            .expect("another open operation")
    }
}

#[test]
fn should_store_a_transfer_to_addresses_as_its_sender_under_its_own_tag() {
    let kind =
        OperationKind::IdentityCreditTransferToAddresses(IdentityCreditTransferToAddresses {
            identity_id: Identifier::from([5; 32]),
        });

    assert_eq!(kind.tag(), 17);
    assert_eq!(kind.payload(), [vec![1], vec![5; 32]].concat());
    assert_eq!(OperationKind::decode(17, &kind.payload()), Some(kind));
    // A payload of another version or length is one this build cannot read.
    for unreadable in [
        [vec![2], vec![5; 32]].concat(),
        [vec![1], vec![5; 31]].concat(),
        [vec![1], vec![5; 33]].concat(),
        vec![],
    ] {
        assert_eq!(OperationKind::decode(17, &unreadable), None);
    }
}

/// A transfer every node refuses for its structure is refused by the same rules before anything
/// is recorded or signed: a record of it would hold the sender's next transfer.
#[tokio::test]
async fn should_leave_no_record_of_a_transfer_the_network_refuses_for_its_structure() {
    let fixture = fixture().await;
    fixture
        .wallet
        .outbox()
        .on_stage(|stage| panic!("unexpected outbox stage {stage:?}"));

    for (recipients, code) in [
        // No recipient.
        (BTreeMap::new(), 10_804),
        // Less than an output may hold.
        (BTreeMap::from([(PAYEE, 1)]), 10_810),
        // A type of address this protocol version no longer credits.
        (
            BTreeMap::from([(PlatformAddress::P2pkh([1; 20]), AMOUNT)]),
            10_830,
        ),
    ] {
        let error = fixture.pay(recipients).await.unwrap_err();

        assert_eq!(
            error.consensus_error().map(ErrorWithCode::code),
            Some(code),
            "{error:?}"
        );
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{error:?}"
        );
    }
    assert!(fixture.signer.asked().is_empty());
    assert!(fixture.wallet.open_operations().is_empty());
    assert_eq!(fixture.next_transition_nonce().await, FIRST_NONCE);
}

/// A signer that does not sign leaves nothing sent, and its record is withdrawn: the next
/// transfer is free to go, on the same nonce, so a refusal leaves no gap.
#[tokio::test(flavor = "multi_thread")]
async fn should_leave_no_record_when_the_signer_does_not_sign() {
    let fixture = fixture().await;

    let error = fixture
        .wallet
        .transfer_identity_credits_to_addresses(
            &fixture.identity_id,
            to_payee(),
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

/// A transfer that was sent and not confirmed stays recorded with the exact bytes it signed,
/// under the sender's intent key.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_an_unconfirmed_transfer_recorded_with_its_signed_bytes() {
    let fixture = fixture().await;

    let error = fixture.pay(to_payee()).await.unwrap_err();

    assert_matches!(
        &error,
        PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(fixture.signer.asked().len(), 1);
    let record = fixture.wallet.pending_operation();
    let sender = IdentityCreditTransferToAddresses {
        identity_id: fixture.identity_id,
    };
    assert_eq!(
        record.kind,
        OperationKind::IdentityCreditTransferToAddresses(sender)
    );
    assert_eq!(
        record.intent_key,
        CreditSpend::TransferToAddresses(sender).intent_key()
    );
    assert!(record.gates.is_empty());
    assert_eq!(record.state, OperationState::Dispatched);
    let signed =
        signed_credit_transfer_to_addresses(&record).expect("the stored bytes are the transfer");
    assert_eq!(signed.identity_id(), fixture.identity_id);
    assert_eq!(signed.recipient_addresses(), &to_payee());
    assert_eq!(signed.nonce(), FIRST_NONCE);
    // What a host is shown.
    let shown =
        PendingOperationInfo::of(&OperationSummary::of(&record), &ResumePolicy::DEFAULT).kind;
    assert_eq!(
        shown,
        PendingOperationKind::IdentityCreditTransferToAddresses {
            identity_id: fixture.identity_id
        }
    );
    assert_eq!(shown.stored_tag(), 17);
}

/// The wallet sends the bytes the SDK's own transfer sends for the same recipients, with the
/// signature in the transaction and no witness beside it.
#[tokio::test(flavor = "multi_thread")]
async fn should_send_the_bytes_the_sdks_own_transfer_sends() {
    let wallets = fixture().await;
    wallets.pay(to_payee()).await.unwrap_err();
    let record = wallets.wallet.pending_operation();
    let [attempt] = record.attempts.as_slice() else {
        panic!("one attempt: {:?}", record.attempts);
    };
    assert_eq!(attempt.witness, None);
    let sent = RawStateTransition {
        transaction: attempt.bytes.clone(),
        witness: None,
    };
    let broadcast = sent.broadcast_request_for_state_transition().unwrap();

    let mut sdks = fixture().await;
    assert_eq!(sdks.sdk.mock().request_count(&broadcast).await, 0);
    let identity = sdks
        .wallet
        .ledger()
        .read()
        .await
        .unwrap()
        .identity_manager
        .identity(&sdks.identity_id)
        .expect("managed")
        .identity
        .clone();
    identity
        .transfer_credits_to_addresses(&sdks.sdk, to_payee(), None, &sdks.signer, None)
        .await
        .unwrap_err();

    assert!(sdks.sdk.mock().request_count(&broadcast).await > 0);
}

/// One transfer to addresses of a sender is in flight at a time, whichever addresses it pays. A
/// transfer to an identity and a withdrawal are other payments: they are not held, and each signs
/// its own nonce.
#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_second_transfer_to_addresses_and_no_other_payment() {
    let fixture = fixture().await;
    fixture.pay(to_payee()).await.unwrap_err();
    let first = fixture.wallet.pending_operation();

    for recipients in [
        to_payee(),
        BTreeMap::from([(PlatformAddress::P2pqsh([9; 32]), 2 * AMOUNT)]),
    ] {
        let refused = fixture.pay(recipients).await.unwrap_err();

        assert_matches!(
            &refused,
            PlatformWalletError::PendingOperationInProgress { operation } if *operation == first.id.to_string()
        );
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    }
    assert_eq!(fixture.signer.asked().len(), 1);

    for other in [
        fixture.transfer().await.unwrap_err(),
        fixture.withdraw().await.unwrap_err(),
    ] {
        assert_eq!(other.payment_delivery(), PaymentDelivery::MaybeSent);
    }
    let mut nonces: Vec<_> = fixture
        .wallet
        .open_operations()
        .iter()
        .map(|open| match open.kind {
            OperationKind::IdentityCreditTransfer(_) => {
                signed_credit_transfer(open).unwrap().nonce()
            }
            OperationKind::IdentityCreditWithdrawal(_) => signed_withdrawal(open).unwrap().nonce(),
            _ => signed_credit_transfer_to_addresses(open).unwrap().nonce(),
        })
        .collect();
    nonces.sort_unstable();
    assert_eq!(nonces, [FIRST_NONCE, FIRST_NONCE + 1, FIRST_NONCE + 2]);
}

/// The result wait brings the verified block result and the balances after the transfer. They are
/// all there is to have: the transfer succeeds though no node answers another lookup, the caller
/// gets the sender's balance and the whole evidence, and the wallet's own recipient shows its
/// credits at once.
#[tokio::test(flavor = "multi_thread")]
async fn should_credit_the_wallets_own_recipient_from_the_proof_of_the_result_wait() {
    let mut fixture = fixture().await;
    fixture.expect_balance_on_platform().await;
    let own = fixture.wallet.platform().p2pqkh_addresses()[0].address();
    let recipients = BTreeMap::from([(own, AMOUNT), (PAYEE, 2 * AMOUNT)]);
    let executed = || {
        let mut wait = full_wait_in((), metadata(0));
        wait.receipt = Some(VerifiedTransactionReceipt {
            block_height: 0,
            code: 0,
            gas_used: 123,
        });
        wait
    };
    let waited = WaitedResult {
        wait: executed(),
        ..Fixture::waited_for_payment(fixture.identity_id, BALANCE_AFTER, &recipients, 0)
    };
    assert_eq!(fixture.wallet.platform().total_credits().await, 0);

    let paid = fixture
        .pay_with(
            recipients,
            &ScriptedReads::unreachable(),
            SpendAnswer::Waited(Ok(waited)),
        )
        .await
        .expect("the transfer executed");

    assert_eq!(paid.value, BALANCE_AFTER);
    assert_eq!(
        paid.evidence,
        WriteEvidence::waited(WriteStep::IdentityCreditTransferToAddresses, executed())
    );
    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert_eq!(fixture.wallet.platform().total_credits().await, AMOUNT);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// The balance the result wait proved is returned, though the wallet's own read of it failed and
/// the record stays open for that.
#[tokio::test(flavor = "multi_thread")]
async fn should_return_the_balance_of_the_result_wait_when_the_wallets_read_of_it_failed() {
    let fixture = fixture().await;
    let waited = Fixture::waited_for_payment(fixture.identity_id, BALANCE_AFTER, &to_payee(), 9);

    let paid = fixture
        .pay_with(
            to_payee(),
            &ScriptedReads::in_block(0, 8),
            SpendAnswer::Waited(Ok(waited)),
        )
        .await
        .expect("the transfer executed");

    assert_eq!(paid.value, BALANCE_AFTER);
    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert_eq!(fixture.wallet.open_operations().len(), 1);
}

/// No result wait returned a proof, and a proved block shows the transfer executed: the call
/// succeeds, returns the balance the wallet read and says that it holds no wait. The wallet's own
/// recipient waits for the address sync, which does not keep the record open.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_a_transfer_with_no_proof_of_its_recipients() {
    for answer in [
        timed_out(),
        SpendAnswer::RefusedOnArrival(insufficient_balance()),
    ] {
        let mut fixture = fixture().await;
        fixture.expect_balance_on_platform().await;
        let own = fixture.wallet.platform().p2pqkh_addresses()[0].address();

        let paid = fixture
            .pay_with(
                BTreeMap::from([(own, AMOUNT)]),
                &ScriptedReads::in_block(0, 0),
                answer,
            )
            .await
            .expect("the transfer executed");

        assert_eq!(paid.value, BALANCE_AFTER);
        assert_eq!(
            paid.evidence,
            WriteEvidence::absent(
                WriteStep::IdentityCreditTransferToAddresses,
                AbsentWait::ProvedByLaterRead
            )
        );
        assert_eq!(fixture.wallet.platform().total_credits().await, 0);
        assert!(fixture.wallet.open_operations().is_empty());
    }
}

/// A verified result about another identity, or about other addresses, is no proof of what this
/// transfer's sender and recipients hold: nothing of it is stored or returned.
#[tokio::test(flavor = "multi_thread")]
async fn should_store_nothing_from_a_proof_that_is_not_about_the_transfer() {
    for of_another_sender in [true, false] {
        let mut fixture = fixture().await;
        fixture.expect_balance_on_platform().await;
        let own = fixture.wallet.platform().p2pqkh_addresses()[0].address();
        let recipients = BTreeMap::from([(own, AMOUNT)]);
        let (payer, held) = if of_another_sender {
            (RECIPIENT, recipients.clone())
        } else {
            (
                fixture.identity_id,
                BTreeMap::from([(own, AMOUNT), (PAYEE, AMOUNT)]),
            )
        };

        let paid = fixture
            .pay_with(
                recipients,
                &ScriptedReads::in_block(0, 0),
                SpendAnswer::Waited(Ok(Fixture::waited_for_payment(payer, 1, &held, 0))),
            )
            .await
            .expect("the transfer executed");

        assert_eq!(paid.value, BALANCE_AFTER);
        assert_eq!(fixture.balance().await, BALANCE_AFTER);
        assert_eq!(fixture.wallet.platform().total_credits().await, 0);
    }
}

/// A proved block holding the transfer with an error fails the call as a paid failure, and closes
/// the record over the balance less the fee.
#[tokio::test(flavor = "multi_thread")]
async fn should_fail_when_a_proved_block_holds_the_transfer_with_an_error() {
    let mut fixture = fixture().await;
    fixture.expect_balance_on_platform().await;

    let error = fixture
        .pay_with(to_payee(), &ScriptedReads::in_block(40_000, 0), timed_out())
        .await
        .unwrap_err();

    let message = error.to_string();
    assert!(
        message.contains(
            "the credit transfer to addresses was included in block 0 with error code 40000"
        ) && message.contains("nothing was transferred"),
        "{message}"
    );
    assert_eq!(fixture.balance().await, BALANCE_AFTER);
    assert!(fixture.wallet.open_operations().is_empty());
}

/// A node refuses the transfer as it arrives and no proof shows that it cannot execute: the
/// caller gets Platform's reason, and the record keeps its hold.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_a_transfer_a_node_refused_and_name_the_refusal() {
    let fixture = fixture().await;

    let error = fixture
        .pay_with(
            to_payee(),
            &ScriptedReads::answering(still_possible()),
            SpendAnswer::RefusedOnArrival(insufficient_balance()),
        )
        .await
        .unwrap_err();

    assert_matches!(
        &error,
        PlatformWalletError::InsufficientIdentityCredits {
            required: AMOUNT,
            ..
        },
        "{error:?}"
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert_eq!(fixture.wallet.open_operations().len(), 1);
    // The identity's next transition is offered the nonce.
    assert_eq!(fixture.next_transition_nonce().await, FIRST_NONCE);
}

/// A caller asking again after an earlier transfer that turns out to have executed is told so
/// once, and nothing is signed: asking once more is a new transfer.
#[tokio::test(flavor = "multi_thread")]
async fn should_report_an_earlier_transfer_that_executed_instead_of_transferring_again() {
    let mut fixture = fixture().await;
    fixture.pay(to_payee()).await.unwrap_err();
    let earlier = fixture.wallet.pending_operation().id;
    fixture.expect_balance_on_platform().await;
    let executed = ScriptedReads::in_block(0, 0);

    let error = fixture
        .pay_with(to_payee(), &executed, timed_out())
        .await
        .unwrap_err();

    assert_matches!(
        error,
        PlatformWalletError::EarlierOperationExecuted { operation, .. } if operation == earlier.to_string()
    );
    assert_eq!(fixture.signer.asked().len(), 1);
    assert_eq!(fixture.balance().await, BALANCE_AFTER);

    fixture
        .pay_with(to_payee(), &executed, timed_out())
        .await
        .expect("a new transfer");
    assert_eq!(fixture.signer.asked().len(), 2);
}

/// The nonce is used, no block is found by the transfer's hash, and no record tells what used it.
/// The transfer may be what did: the record stays open, and past the window it closes as one
/// whose outcome is not known.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_call_a_transfer_executed_or_not_when_nothing_tells_what_used_its_nonce() {
    let mut fixture = fixture().await;
    fixture.pay(to_payee()).await.unwrap_err();
    let sent = fixture.wallet.pending_operation();
    fixture.expect_balance_on_platform().await;
    let reads = ScriptedReads::answering(consumed_by(0));

    assert_matches!(
        fixture.resolve(&sent, &reads).await,
        Resolution::NotYetAttributed { .. }
    );
    assert_eq!(fixture.wallet.open_operations().len(), 1);

    let id = fixture
        .wallet
        .recorded_ago(sent, ATTRIBUTION_WINDOW.as_secs() + 1);
    fixture.wallet.pass_the_recheck_gap(id);
    let old = fixture.wallet.stored_operation(id);
    assert_matches!(
        fixture.resolve(&old, &reads).await,
        Resolution::Closed(OperationState::Unattributed { .. })
    );
    assert_eq!(fixture.balance().await, BALANCE_AFTER);
}

/// A node refuses the transfer, and the identity's withdrawal or transfer to an identity signs
/// over its nonce and executes. The nonce is used once, so the transfer to addresses did not
/// execute and never will: its record closes.
#[tokio::test(flavor = "multi_thread")]
async fn should_close_a_refused_transfer_whose_nonce_another_payment_of_the_wallet_used() {
    for by_withdrawal in [true, false] {
        let mut fixture = fixture().await;
        fixture
            .pay_with(
                to_payee(),
                &ScriptedReads::answering(still_possible()),
                SpendAnswer::RefusedOnArrival(insufficient_balance()),
            )
            .await
            .unwrap_err();
        let refused = fixture.wallet.pending_operation();
        let nonce = if by_withdrawal {
            fixture.withdraw().await.unwrap_err();
            signed_withdrawal(&fixture.open_beside(refused.id))
                .unwrap()
                .nonce()
        } else {
            fixture.transfer().await.unwrap_err();
            signed_credit_transfer(&fixture.open_beside(refused.id))
                .unwrap()
                .nonce()
        };
        assert_eq!(nonce, FIRST_NONCE);
        fixture.expect_balance_on_platform().await;
        assert_matches!(
            fixture
                .resolve(
                    &fixture.open_beside(refused.id),
                    &ScriptedReads::in_block(0, 0)
                )
                .await,
            Resolution::Closed(OperationState::Landed { .. })
        );

        assert_matches!(
            fixture
                .resolve(&refused, &ScriptedReads::answering(consumed_by(0)))
                .await,
            Resolution::Closed(OperationState::CannotLand {
                reason: CannotLandReason::EffectAbsent
            }),
            "by withdrawal {by_withdrawal}"
        );
        assert!(fixture.wallet.open_operations().is_empty());
    }
}

/// After a restart the SDK hands out the nonce the open transfer was signed with. The next
/// transition passes it over: on the same nonce only one of the two would execute.
#[tokio::test(flavor = "multi_thread")]
async fn should_pass_over_the_nonce_of_an_open_transfer_after_a_restart() {
    let before = fixture().await;
    before.pay(to_payee()).await.unwrap_err();
    let sent = before.wallet.pending_operation();
    let after = fixture().await;
    assert_eq!(sent.wallet_id, after.wallet.wallet_id());
    // The store mints the restored transfer an id of its own.
    let restored = after.wallet.recorded_ago(sent, 0);

    after.withdraw().await.unwrap_err();

    let withdrawal = after.open_beside(restored);
    assert_eq!(
        signed_withdrawal(&withdrawal).unwrap().nonce(),
        FIRST_NONCE + 1
    );
}
