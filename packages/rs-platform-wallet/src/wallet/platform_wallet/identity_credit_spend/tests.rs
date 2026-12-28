//! What a withdrawal and a credit transfer share, sent with their real steps over a mock SDK.

use dash_sdk::platform::transition::broadcast::default_wait_request;
use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
use dpp::state_transition::split_form::RawStateTransition;

use super::fixture::*;
use super::*;
use crate::error::PaymentDelivery;
use crate::outbox::crash_point::Stage;
use crate::outbox::now;
use crate::test_support::fixtures::core_address;
use crate::test_support::outbox::{refuse_broadcasts_of, still_possible, ScriptedReads};
use crate::test_support::prelude::*;

/// The spend with its real steps, and proved reads that show its nonce unused.
async fn spend(fixture: &Fixture, transfer: bool) -> WalletResult<()> {
    let identity = fixture.wallet.identity();
    let reads = ScriptedReads::answering(still_possible());
    let id = &fixture.identity_id;
    let signer = &fixture.signer;
    let send = async |signed| {
        identity
            .send_signed_credit_spend(&fixture.wallet, signed)
            .await
    };
    if transfer {
        let sign = identity.sign_credit_transfer(id, &RECIPIENT, AMOUNT, signer, None);
        fixture
            .wallet
            .spend_identity_credits_with(&reads, transfer_of(*id), sign, send)
            .await
    } else {
        let address = core_address();
        let sign = identity.sign_withdrawal(id, AMOUNT, &address, signer, None);
        fixture
            .wallet
            .spend_identity_credits_with(&reads, withdrawal_of(*id), sign, send)
            .await
    }
}

/// A node refuses the spend as it arrives. When it is the only node the bytes reached, its
/// refusal is the answer: nothing is waited for, and the identity's next transition is offered
/// the nonce. When the resume pass sent the same bytes beside it, a node may hold them and the
/// refusal can be the effect of that: the result is waited for, an unproved one is unconfirmed,
/// and the nonce stays with the spend.
#[tokio::test(flavor = "multi_thread")]
async fn should_answer_with_a_refusal_only_when_no_other_send_may_have_been_delivered() {
    for transfer in [true, false] {
        for sent_beside in [false, true] {
            let mut fixture = Fixture::new().await;
            let store = Arc::clone(fixture.wallet.outbox().store());
            let wallet_id = fixture.wallet.wallet_id();
            let sdk = fixture.sdk.clone();
            fixture.wallet.outbox().on_stage(move |stage| {
                let record = || store.open_operations(wallet_id).unwrap().remove(0);
                if stage == Stage::DispatchClaimed {
                    let refusal = insufficient_balance_refusal();
                    refuse_broadcasts_of(&mut sdk.clone(), &record(), &refusal);
                }
                if stage == Stage::Dispatched && sent_beside {
                    store.note_rebroadcast(record().id, now()).unwrap();
                }
            });

            let error = spend(&fixture, transfer).await.unwrap_err();

            let case = format!("transfer {transfer}, sent beside {sent_beside}");
            let record = fixture.wallet.pending_operation();
            assert_eq!(record.state, OperationState::Dispatched, "{case}");
            let sent = RawStateTransition {
                transaction: record.attempts[0].bytes.clone(),
                witness: record.attempts[0].witness.clone(),
            };
            let broadcast = sent.broadcast_request_for_state_transition().unwrap();
            let wait = default_wait_request(sent.id(), fixture.sdk.version());
            let broadcasts = fixture.sdk.mock().request_count(&broadcast).await;
            let waits = fixture.sdk.mock().request_count(&wait).await;
            assert_eq!(
                (broadcasts, waits),
                (1, usize::from(sent_beside)),
                "{case}: {error:?}"
            );
            assert_eq!(
                error.payment_delivery(),
                PaymentDelivery::MaybeSent,
                "{case}"
            );
            assert_eq!(
                matches!(
                    &error,
                    PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
                ),
                sent_beside,
                "{case}: {error:?}"
            );
            let next = NONCE_ON_PLATFORM + 1 + u64::from(sent_beside);
            assert_eq!(fixture.next_transition_nonce().await, next, "{case}");
        }
    }
}
