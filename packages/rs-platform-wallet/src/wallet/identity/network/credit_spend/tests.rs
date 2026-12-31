//! What a sent spend answers when a node refused it.

use dash_sdk::dapi_client::transport::TransportError;
use dash_sdk::dapi_client::DapiClientError;
use dash_sdk::dapi_grpc::tonic::Status;
use dpp::consensus::state::identity::invalid_identity_contract_nonce_error::InvalidIdentityNonceError;
use dpp::consensus::state::state_error::StateError;
use dpp::identity::identity_nonce::MergeIdentityNonceResult;
use dpp::identity::PartialIdentity;
use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use dpp::ProtocolError;

use super::*;
use crate::broadcast_outcome::{track_broadcast, BroadcastDelivery};
use crate::test_support::tracing_capture::{RecordedEvents, RecordingGuard};
use crate::write_evidence::test_waits::waited_at;

const PAYER: Identifier = Identifier::new([5; 32]);
const NONCE: IdentityNonce = 4;
const BALANCE_AFTER: Credits = 41_000_000;

fn transfer() -> StateTransition {
    IdentityCreditTransferTransition::V0(IdentityCreditTransferTransitionV0 {
        identity_id: PAYER,
        nonce: NONCE,
        ..Default::default()
    })
    .into()
}

fn withdrawal() -> StateTransition {
    IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1 {
        identity_id: PAYER,
        nonce: NONCE,
        ..Default::default()
    })
    .into()
}

/// The nonce is used, by an earlier dispatch of the same bytes as likely as by anything else.
fn nonce_used() -> dash_sdk::Error {
    dash_sdk::Error::Protocol(ProtocolError::ConsensusError(Box::new(
        ConsensusError::StateError(StateError::InvalidIdentityNonceError(
            InvalidIdentityNonceError {
                identity_id: PAYER,
                current_identity_nonce: Some(NONCE),
                setting_identity_nonce: NONCE,
                error: MergeIdentityNonceResult::NonceAlreadyPresentAtTip,
            },
        )),
    )))
}

fn no_answer_in_time() -> dash_sdk::Error {
    dash_sdk::Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
        Status::deadline_exceeded("no answer in time"),
    )))
}

/// The first dispatch times out, and may have been delivered. A later one is refused, which can
/// be the effect of the first (the nonce it used), so the refusal is not the answer: the result
/// is waited for, and what it answers stands. Refused by the first node it reaches, the spend is
/// answered by the refusal, which is logged with its code, and nothing is waited for.
#[tokio::test]
async fn should_wait_for_the_result_when_a_refusal_follows_a_dispatch_that_may_have_been_delivered()
{
    for (noun, transition) in [
        ("credit transfer", transfer()),
        ("withdrawal", withdrawal()),
    ] {
        for first_times_out in [true, false] {
            let case = format!("{noun}, first dispatch times out: {first_times_out}");
            let mut dispatches = 0;
            let broadcast = track_broadcast(&transition, 2, || {
                dispatches += 1;
                ready(Err(if first_times_out && dispatches == 1 {
                    no_answer_in_time()
                } else {
                    nonce_used()
                }))
            })
            .await;
            let BroadcastDelivery::MaybeDelivered(last_error) = broadcast.delivery else {
                panic!("{case}: the spend may have been delivered");
            };
            // The last error alone reads as a definite refusal, whatever came before it.
            assert!(last_error.is_definite_consensus_refusal(), "{case}");

            let events = RecordedEvents::default();
            let _recording = RecordingGuard::install(events.clone());
            let mut waited = false;
            let answer = result_unless_refused(
                OperationId([1; 16]),
                noun,
                SentDelivery::MaybeDelivered(last_error),
                broadcast.refusal,
                || {
                    waited = true;
                    ready(Ok(WaitedResult {
                        result: StateTransitionProofResult::VerifiedPartialIdentity(
                            PartialIdentity {
                                id: PAYER,
                                loaded_public_keys: Default::default(),
                                balance: Some(BALANCE_AFTER),
                                revision: None,
                                not_found_public_keys: Default::default(),
                            },
                        ),
                        wait: waited_at(Default::default()),
                    }))
                },
            )
            .await;

            assert_eq!(waited, first_times_out, "{case}");
            let refusal = nonce_used().consensus_error().map(ErrorWithCode::code);
            let logged: Vec<_> = refusal
                .filter(|_| !first_times_out)
                .map(|code| code.to_string())
                .into_iter()
                .collect();
            assert_eq!(events.values_of("code"), logged, "{case}");
            match answer {
                SpendAnswer::Waited(result) => {
                    assert!(first_times_out, "{case}");
                    let balance = result.expect("a result").payer_balance();
                    assert_eq!(balance, Some(BALANCE_AFTER), "{case}");
                }
                SpendAnswer::RefusedOnArrival(error) => {
                    assert!(!first_times_out, "{case}: {error:?}");
                    assert!(error.is_definite_consensus_refusal(), "{case}: {error:?}");
                }
            }
        }
    }
}
