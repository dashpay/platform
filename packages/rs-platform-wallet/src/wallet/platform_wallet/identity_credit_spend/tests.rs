//! What a withdrawal and a credit transfer share, sent with their real steps over a mock SDK.

use std::convert::Infallible;
use std::future::{ready, Ready};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};

use dash_sdk::dapi_grpc::platform::v0::{
    wait_for_state_transition_result_response::{
        wait_for_state_transition_result_response_v1::{Error as WaitError, Result as WaitResult},
        Version as WaitVersion, WaitForStateTransitionResultResponseV1,
    },
    WaitForStateTransitionResultResponse,
};
use dash_sdk::dapi_grpc::tonic::{
    body::Body,
    codec::{Codec, EncodeBody, SingleMessageCompressionOverride},
    codegen::{http, Service},
    transport::server::{Server, TcpIncoming},
    Status,
};
use dash_sdk::dapi_grpc::tonic_prost::ProstCodec;
use dash_sdk::platform::transition::broadcast::default_wait_request;
use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::ConsensusError;
use dpp::serialization::PlatformSerializableWithPlatformVersion;
use dpp::state_transition::split_form::RawStateTransition;

use super::fixture::*;
use super::*;
use crate::broadcast_outcome::test_sdks;
use crate::error::PaymentDelivery;
use crate::outbox::crash_point::Stage;
use crate::outbox::now;
use crate::outbox::record::DispatchState;
use crate::test_support::fixtures::core_address;
use crate::test_support::outbox::{refuse_broadcasts_of, still_possible, ScriptedReads};
use crate::test_support::prelude::*;
use crate::test_support::scenario::WalletScenario;
use crate::wallet::identity::network::UNADMITTED_SETTLE_TIME;
use crate::write_evidence::Written;

/// The nonce the spend of [`Fixture`] signs.
const SPEND_NONCE: u64 = NONCE_ON_PLATFORM + 1;

fn is_unconfirmed(error: &PlatformWalletError) -> bool {
    matches!(
        error,
        PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
    )
}

/// Whether `error` is Platform's typed reason. A withdrawal names a balance that is too low by an
/// error of its own.
fn names_platforms_reason(error: &PlatformWalletError) -> bool {
    error.is_platform_refusal()
        || matches!(
            error,
            PlatformWalletError::InsufficientIdentityCredits { .. }
        )
}

/// A loopback node that refuses every spend sent to it for the identity's balance, once
/// it took `lost` broadcasts whose answers never came back. A result wait it answers with that
/// refusal too when `refuses_waits`, and otherwise has no result for. It knows no other method.
#[derive(Clone, Default)]
struct RefusingNode {
    lost: usize,
    refuses_waits: bool,
    broadcasts: Arc<AtomicUsize>,
    waits: Arc<AtomicUsize>,
}

impl Service<http::Request<Body>> for RefusingNode {
    type Response = http::Response<Body>;
    type Error = Infallible;
    type Future = Ready<Result<Self::Response, Infallible>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: http::Request<Body>) -> Self::Future {
        let method = request.uri().path().rsplit('/').next();
        let answer = match method {
            Some("broadcastStateTransition") => {
                if self.broadcasts.fetch_add(1, Ordering::SeqCst) < self.lost {
                    Status::deadline_exceeded("the answer was lost")
                } else {
                    test_sdks::refusal_status(&insufficient_balance_refusal())
                }
            }
            Some("waitForStateTransitionResult") => {
                self.waits.fetch_add(1, Ordering::SeqCst);
                if self.refuses_waits {
                    return ready(Ok(wait_refusal(&insufficient_balance_refusal())));
                }
                Status::not_found("no result")
            }
            _ => Status::unimplemented("no such method"),
        };
        ready(Ok(answer.into_http()))
    }
}

/// The answer to a result wait that reports `refusal`, with no receipt to prove it.
fn wait_refusal(refusal: &ConsensusError) -> http::Response<Body> {
    let answer = WaitForStateTransitionResultResponse {
        version: Some(WaitVersion::V1(WaitForStateTransitionResultResponseV1 {
            result: Some(WaitResult::Error(WaitError {
                code: refusal.code(),
                message: refusal.to_string(),
                data: refusal
                    .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
                    .unwrap(),
                item_index: None,
            })),
            ..Default::default()
        })),
    };
    let encoder = ProstCodec::<_, WaitForStateTransitionResultResponse>::default().encoder();
    let body = EncodeBody::new_server(
        encoder,
        futures::stream::iter([Ok(answer)]),
        None,
        SingleMessageCompressionOverride::default(),
        None,
    );
    http::Response::builder()
        .header(http::header::CONTENT_TYPE, "application/grpc")
        .body(Body::new(body))
        .unwrap()
}

impl RefusingNode {
    /// An SDK that reaches the node at two addresses, so that one is left to ask after an
    /// answer from the other is lost.
    async fn sdk(&self) -> dash_sdk::Sdk {
        let mut addresses = Vec::new();
        for _ in 0..2 {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = format!("http://{}", listener.local_addr().unwrap());
            addresses.push(address.parse::<dash_sdk::sdk::Address>().unwrap());
            tokio::spawn(
                Server::builder().serve_with_incoming(self.clone(), TcpIncoming::from(listener)),
            );
        }
        test_sdks::sdk(addresses.into_iter().collect())
    }

    /// How many broadcasts and how many result waits reached the node.
    fn asked(&self) -> (usize, usize) {
        (
            self.broadcasts.load(Ordering::SeqCst),
            self.waits.load(Ordering::SeqCst),
        )
    }
}

/// The spend with its real steps, sent and waited for by `sender`, and the proved reads
/// answering as `reads`.
async fn spend(
    fixture: &Fixture,
    sender: &PlatformWallet,
    reads: &ScriptedReads,
    transfer: bool,
) -> WalletResult<Written<()>> {
    let identity = fixture.wallet.identity();
    let id = &fixture.identity_id;
    let signer = &fixture.signer;
    let send = async |signed| {
        sender
            .identity()
            .send_signed_credit_spend(sender, signed)
            .await
    };
    if transfer {
        let sign = |admission| {
            identity.sign_credit_transfer(admission, id, &RECIPIENT, AMOUNT, signer, None)
        };
        fixture
            .wallet
            .spend_identity_credits_with(reads, transfer_of(*id), sign, send)
            .await
    } else {
        let address = core_address();
        let sign =
            |admission| identity.sign_withdrawal(admission, id, AMOUNT, &address, signer, None);
        fixture
            .wallet
            .spend_identity_credits_with(reads, withdrawal_of(*id), sign, send)
            .await
    }
}

/// The spend with its real steps, sent to `node` and waited for there.
///
/// The mock cannot answer one request in two ways, so the same wallet over an SDK of the node's
/// sends it, on the same pending operations. The mock still answers the rest: the identity's
/// nonces above all.
async fn spend_through(
    fixture: &Fixture,
    node: &RefusingNode,
    reads: &ScriptedReads,
    transfer: bool,
) -> WalletResult<Written<()>> {
    let sender = WalletScenario::on(node.sdk().await)
        .pending_operations(Arc::clone(fixture.wallet.outbox().store()))
        .wallet()
        .await;
    spend(fixture, &sender, reads, transfer).await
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

            let reads = ScriptedReads::answering(still_possible());
            let error = spend(&fixture, &fixture.wallet, &reads, transfer)
                .await
                .unwrap_err();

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
            assert_eq!(is_unconfirmed(&error), sent_beside, "{case}: {error:?}");
            let next = SPEND_NONCE + u64::from(sent_beside);
            assert_eq!(fixture.next_transition_nonce().await, next, "{case}");
        }
    }
}

/// The first node a spend reaches refuses it as it arrives. No other node was given it, so
/// there is no result to wait for: the refusal comes back at once, and the identity's next
/// transition is given the nonce at once.
#[tokio::test(flavor = "multi_thread")]
async fn should_return_the_refusal_of_a_spends_first_dispatch_without_waiting() {
    for transfer in [true, false] {
        let fixture = Fixture::new().await;
        let node = RefusingNode::default();
        let reads = ScriptedReads::answering(still_possible());

        let error = spend_through(&fixture, &node, &reads, transfer)
            .await
            .unwrap_err();

        let case = format!("transfer {transfer}: {error:?}");
        assert_eq!(node.asked(), (1, 0), "{case}");
        assert!(names_platforms_reason(&error), "{case}");
        assert_eq!(fixture.next_transition_nonce().await, SPEND_NONCE, "{case}");
    }
}

/// The answer to a spend's first dispatch is lost, so a node may hold it, and the next node
/// asked refuses the same bytes. The refusal can be the effect of the first delivery, so it is
/// not what the caller is told: the result is waited for, and stays unconfirmed when nothing
/// proves it.
#[tokio::test(flavor = "multi_thread")]
async fn should_wait_for_a_spends_result_when_a_refusal_follows_a_dispatch_that_may_have_been_delivered(
) {
    for transfer in [true, false] {
        let fixture = Fixture::new().await;
        let node = RefusingNode {
            lost: 1,
            ..Default::default()
        };
        let reads = ScriptedReads::answering(still_possible());

        let error = spend_through(&fixture, &node, &reads, transfer)
            .await
            .unwrap_err();

        let case = format!("transfer {transfer}: {error:?}");
        let (broadcasts, waits) = node.asked();
        assert_eq!(broadcasts, 2, "{case}");
        assert!(waits > 0, "{case}");
        assert!(is_unconfirmed(&error), "{case}");
        assert!(!error.is_platform_refusal(), "{case}");
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::MaybeSent,
            "{case}"
        );
        let record = fixture.wallet.pending_operation();
        assert_eq!(record.state, OperationState::Dispatched, "{case}");
        assert_eq!(
            record.attempts[0].dispatch,
            DispatchState::MaybeSent,
            "{case}"
        );
    }
}

/// The first dispatch is lost, the next one refused, and the node then answers the result wait
/// with the same refusal, unproved. That is still one node's word on a spend another node may
/// hold: it is not the refusal of a spend no node was given before, so the caller is not told it
/// was refused, and its nonce is not given out at once.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_take_a_refusal_the_result_wait_reports_for_one_met_on_arrival() {
    for transfer in [true, false] {
        let fixture = Fixture::new().await;
        let node = RefusingNode {
            lost: 1,
            refuses_waits: true,
            ..Default::default()
        };
        let reads = ScriptedReads::answering(still_possible());

        let error = spend_through(&fixture, &node, &reads, transfer)
            .await
            .unwrap_err();

        let case = format!("transfer {transfer}: {error:?}");
        assert_eq!(node.asked(), (2, 1), "{case}");
        assert!(
            matches!(
                &error,
                PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(reported))
                    if reported.is_definite_consensus_refusal()
            ),
            "{case}"
        );
        assert!(!error.is_platform_refusal(), "{case}");
        let next = fixture.next_transition_nonce().await;
        assert_eq!(next, SPEND_NONCE + 1, "{case}");
    }
}

/// The result wait reports a refusal, and a proved read shows the spend in a block with an error.
/// The spend failed then, so the refusal is its reason, and the caller gets it typed.
#[tokio::test(flavor = "multi_thread")]
async fn should_name_the_refusal_the_result_wait_reported_once_a_block_proves_the_failure() {
    for transfer in [true, false] {
        let mut fixture = Fixture::new().await;
        fixture.expect_balance_on_platform().await;
        let node = RefusingNode {
            lost: 1,
            refuses_waits: true,
            ..Default::default()
        };
        let reads = ScriptedReads::in_block(insufficient_balance_refusal().code(), 0);

        let error = spend_through(&fixture, &node, &reads, transfer)
            .await
            .unwrap_err();

        let case = format!("transfer {transfer}: {error:?}");
        assert_eq!(node.asked(), (2, 1), "{case}");
        assert!(names_platforms_reason(&error), "{case}");
        assert!(fixture.wallet.open_operations().is_empty(), "{case}");
    }
}

/// The nonce of such a spend is left alone for as long as that of any other spend no node is
/// known to have admitted: the node that took the first dispatch may still execute it. The look
/// that finds it unused long enough after gives it away.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_free_the_nonce_at_once_when_a_refusal_follows_a_dispatch_that_may_have_been_delivered(
) {
    for transfer in [true, false] {
        let fixture = Fixture::new().await;
        let node = RefusingNode {
            lost: 1,
            ..Default::default()
        };
        let reads = ScriptedReads::answering(still_possible());

        spend_through(&fixture, &node, &reads, transfer)
            .await
            .unwrap_err();

        let case = format!("transfer {transfer}");
        let next = fixture.next_transition_nonce().await;
        assert_eq!(next, SPEND_NONCE + 1, "{case}");

        let sent = fixture.wallet.pending_operation();
        let settled_at = sent.last_attempt_at.expect("sent") + UNADMITTED_SETTLE_TIME.as_secs();
        fixture.look_at(&reads, settled_at).await;
        assert_eq!(fixture.next_transition_nonce().await, SPEND_NONCE, "{case}");
    }
}
