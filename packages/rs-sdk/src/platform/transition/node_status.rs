//! What one node says of a state transition known by its hash, unproved.
//!
//! [`Sdk::recent_state_transition_status`] asks a node whether a transition is in its chain, in
//! its mempool, or unknown to it (`getRecentStateTransitionStatus`), and returns at once.
//! [`Sdk::wait_for_node_reported_result`] waits until the node has seen the transition executed
//! or refused (`waitForStateTransitionResult`, without a proof). Neither re-broadcasts anything,
//! and both need only the transition's hash.
//!
//! The answer is a hint. Mempools differ between nodes, anyone who saw the signed transition can
//! broadcast it again, and a node can answer anything, so "unknown" from one node does not mean
//! the transition will never land, and "committed" does not prove it did. A client uses it to
//! decide whether waiting longer makes sense, and to show the user something better than
//! "pending". Every decision that frees funds, retries a payment or reveals something private
//! waits for the proven [`TransitionOutcome`](super::outcome::TransitionOutcome) instead.
//!
//! # Privacy
//!
//! For shielded and private document transitions, ask only the node the transition was broadcast
//! to (an [`Sdk`] whose address list holds only that node). Asking several nodes about the same
//! transition spreads the link between the client's network address and the transition.

use crate::platform::ProtocolRequirement;
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::get_recent_state_transition_status_request::{
    GetRecentStateTransitionStatusRequestV0, Version as RequestVersion,
};
use dapi_grpc::platform::v0::get_recent_state_transition_status_response::get_recent_state_transition_status_response_v0::Status;
use dapi_grpc::platform::v0::get_recent_state_transition_status_response::Version as ResponseVersion;
use dapi_grpc::platform::v0::wait_for_state_transition_result_request::{
    Version as WaitRequestVersion, WaitForStateTransitionResultRequestV0,
};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    wait_for_state_transition_result_response_v0::Result as WaitResult,
    Version as WaitResponseVersion,
};
use dapi_grpc::platform::v0::{
    GetRecentStateTransitionStatusRequest, GetRecentStateTransitionStatusResponse,
    StateTransitionBroadcastError as StateTransitionBroadcastErrorProto,
    WaitForStateTransitionResultRequest, WaitForStateTransitionResultResponse,
};
use dpp::consensus::ConsensusError;
use dpp::fee::Credits;
use dpp::serialization::PlatformDeserializableUntrusted;
use dpp::state_transition::StateTransition;
use rs_dapi_client::{DapiRequest, IntoInner, RequestSettings};

/// One node's unproved view of a state transition, from `getRecentStateTransitionStatus`.
///
/// # Never use this to decide anything about funds or privacy
///
/// Nothing here is proved. Do not free a reservation, unlock a held contact pair, retry a
/// payment or mark one failed on any of these answers: an [`NodeTransitionStatus::Unknown`]
/// transition may still land through another node, and a node can report
/// [`NodeTransitionStatus::Committed`] for a transition that is not. Only
/// [`TransitionOutcome`](super::outcome::TransitionOutcome), which
/// [`Sdk::state_transition_outcome`] proves, may drive those decisions. This type is for display
/// and for deciding whether waiting longer makes sense.
#[derive(Debug, Clone, PartialEq)]
pub enum NodeTransitionStatus {
    /// In a block of the node's chain, as its transaction index reports it.
    Committed {
        /// The height of the block the node says holds it.
        height: u64,
        /// The error it failed with, when the node reports a result code other than 0.
        error: Option<NodeReportedError>,
    },
    /// In the node's mempool.
    Pending,
    /// Neither in the node's mempool nor in its chain. It may be in another node's mempool, may
    /// have been dropped, or may never have reached this node; a node that saw it and dropped it
    /// answers this too.
    Unknown,
}

/// What one node says became of a state transition it was asked to wait for.
///
/// Unproved: what [`NodeTransitionStatus`] says of funds and privacy holds here too. For a
/// verified result, wait with the whole transition
/// ([`BroadcastStateTransition`](super::broadcast::BroadcastStateTransition)).
#[derive(Debug, Clone, PartialEq)]
pub enum NodeReportedResult {
    /// The node says it executed.
    Executed {
        /// The credit balance of the transition's owner after it, when the node reports one. It
        /// is asked for only by an SDK that does not verify proofs.
        owner_balance: Option<Credits>,
    },
    /// The node says it failed, or answers the wait with an error.
    Failed(NodeReportedError),
}

/// The error a node reports for a transition, unproved.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeReportedError {
    /// The result code.
    pub code: u32,
    /// The node's message for it.
    pub message: String,
    /// The consensus error the node attached, when it decodes.
    pub cause: Option<Box<ConsensusError>>,
}

/// A node's answer about a transition, with the node's own latest height when it answered.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeTransitionView {
    /// What the node says it saw. Unproved; see [`NodeTransitionStatus`].
    pub status: NodeTransitionStatus,
    /// The node's latest block height when it answered, as the node reports it (unproved), or
    /// `None` when it reported none.
    pub node_height: Option<u64>,
}

impl Sdk {
    /// Ask one node what it knows of the state transition with this hash, without waiting:
    /// committed, pending in its mempool, or unknown to it. Unproved; see
    /// [`NodeTransitionStatus`] for what it must not be used for.
    ///
    /// Nodes serve it from protocol version 15. Before the network is proven to run it, the call
    /// is refused with [`Error::ProtocolVersionNotActive`] without being sent.
    pub async fn recent_state_transition_status(
        &self,
        state_transition_hash: [u8; 32],
        settings: Option<RequestSettings>,
    ) -> Result<NodeTransitionView, Error> {
        let request = GetRecentStateTransitionStatusRequest {
            version: Some(RequestVersion::V0(
                GetRecentStateTransitionStatusRequestV0 {
                    state_transition_hash: state_transition_hash.to_vec(),
                },
            )),
        };
        self.ensure_network_serves(ProtocolRequirement::of_request(&request), settings)
            .await?;
        let settings = self
            .dapi_client_settings
            .override_by(settings.unwrap_or_default());
        let response = request
            .execute(self, settings)
            .await
            .into_inner()
            .map_err(Error::from)?;
        node_view_from_response(response)
    }

    /// [`Sdk::recent_state_transition_status`] for the hash of a legacy-form transition.
    ///
    /// If you retained the SHA-256 of the bytes that were broadcast, pass it to
    /// [`Sdk::recent_state_transition_status`] directly.
    pub async fn recent_state_transition_status_of(
        &self,
        transition: &StateTransition,
        settings: Option<RequestSettings>,
    ) -> Result<NodeTransitionView, Error> {
        let hash = transition.transaction_id()?;
        self.recent_state_transition_status(hash, settings).await
    }

    /// Wait until a node has seen the state transition with this hash executed or refused, and
    /// give what it says. Unproved; see [`NodeReportedResult`].
    ///
    /// It asks for no proof: the hash alone does not say what one would have to show, and a node
    /// refuses a version 0 wait that asks for the proof of a batch of several items, which reads
    /// like the refusal of a batch that executed. Nodes of every protocol version serve it.
    pub async fn wait_for_node_reported_result(
        &self,
        state_transition_hash: [u8; 32],
        settings: Option<RequestSettings>,
    ) -> Result<NodeReportedResult, Error> {
        let request = WaitForStateTransitionResultRequest {
            version: Some(WaitRequestVersion::V0(
                WaitForStateTransitionResultRequestV0 {
                    state_transition_hash: state_transition_hash.to_vec(),
                    prove: false,
                    // An SDK that verifies proofs is not given a balance no proof backs.
                    request_user_balance: !self.prove(),
                    prove_state_before_block: false,
                },
            )),
        };
        let settings = self
            .dapi_client_settings
            .override_by(settings.unwrap_or_default());
        let response = request
            .execute(self, settings)
            .await
            .into_inner()
            .map_err(Error::from)?;
        node_result_from_response(response)
    }
}

/// Read a node's answer to an unproved version 0 wait.
fn node_result_from_response(
    response: WaitForStateTransitionResultResponse,
) -> Result<NodeReportedResult, Error> {
    let Some(WaitResponseVersion::V0(v0)) = response.version else {
        return Err(Error::Generic(
            "the answer to a version 0 wait_for_state_transition_result is not version 0"
                .to_string(),
        ));
    };
    Ok(match v0.result {
        Some(WaitResult::Error(error)) => NodeReportedResult::Failed(node_reported_error(error)),
        Some(WaitResult::SuccessWithOwnerBalance(success)) => NodeReportedResult::Executed {
            owner_balance: Some(success.owner_balance),
        },
        // An unproved wait answers success with no result.
        Some(WaitResult::Proof(_)) | None => NodeReportedResult::Executed {
            owner_balance: None,
        },
    })
}

/// Read a node's answer.
fn node_view_from_response(
    response: GetRecentStateTransitionStatusResponse,
) -> Result<NodeTransitionView, Error> {
    let Some(ResponseVersion::V0(v0)) = response.version else {
        return Err(Error::Generic(
            "get_recent_state_transition_status answer has no version".to_string(),
        ));
    };
    let status = match v0.status {
        Some(Status::Committed(committed)) => NodeTransitionStatus::Committed {
            height: committed.height,
            error: committed.error.map(node_reported_error),
        },
        Some(Status::Pending(_)) => NodeTransitionStatus::Pending,
        Some(Status::Unknown(_)) => NodeTransitionStatus::Unknown,
        None => {
            return Err(Error::Generic(
                "get_recent_state_transition_status answer has no status".to_string(),
            ));
        }
    };
    Ok(NodeTransitionView {
        status,
        node_height: v0.metadata.map(|metadata| metadata.height),
    })
}

fn node_reported_error(error: StateTransitionBroadcastErrorProto) -> NodeReportedError {
    let cause = if error.data.is_empty() {
        None
    } else {
        ConsensusError::deserialize_from_bytes_untrusted(&error.data)
            .ok()
            .map(Box::new)
    };
    NodeReportedError {
        code: error.code,
        message: error.message,
        cause,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dapi_grpc::platform::v0::get_recent_state_transition_status_response::get_recent_state_transition_status_response_v0::{
        Committed, Pending, Unknown,
    };
    use dapi_grpc::platform::v0::get_recent_state_transition_status_response::GetRecentStateTransitionStatusResponseV0;
    use dapi_grpc::platform::v0::ResponseMetadata;

    fn answer(
        status: Option<Status>,
        height: Option<u64>,
    ) -> GetRecentStateTransitionStatusResponse {
        GetRecentStateTransitionStatusResponse {
            version: Some(ResponseVersion::V0(
                GetRecentStateTransitionStatusResponseV0 {
                    status,
                    metadata: height.map(|height| ResponseMetadata {
                        height,
                        ..ResponseMetadata::default()
                    }),
                },
            )),
        }
    }

    #[test]
    fn should_read_a_committed_answer_with_its_height() {
        let view = node_view_from_response(answer(
            Some(Status::Committed(Committed {
                height: 120,
                error: None,
            })),
            Some(125),
        ))
        .expect("answer reads");
        assert_eq!(
            view,
            NodeTransitionView {
                status: NodeTransitionStatus::Committed {
                    height: 120,
                    error: None
                },
                node_height: Some(125),
            }
        );
    }

    #[test]
    fn should_keep_the_code_of_a_committed_transition_that_failed() {
        let view = node_view_from_response(answer(
            Some(Status::Committed(Committed {
                height: 9,
                error: Some(StateTransitionBroadcastErrorProto {
                    code: 40100,
                    message: "nonce already present".to_string(),
                    data: vec![0xff],
                }),
            })),
            None,
        ))
        .expect("answer reads");
        let NodeTransitionStatus::Committed {
            error: Some(error), ..
        } = view.status
        else {
            panic!("expected a committed failure, got {:?}", view.status);
        };
        assert_eq!(error.code, 40100);
        // Bytes that do not decode leave the cause out rather than failing the answer.
        assert_eq!(error.cause, None);
    }

    #[test]
    fn should_read_pending_and_unknown_answers() {
        let pending = node_view_from_response(answer(Some(Status::Pending(Pending {})), None))
            .expect("answer reads");
        assert_eq!(pending.status, NodeTransitionStatus::Pending);
        let unknown = node_view_from_response(answer(Some(Status::Unknown(Unknown {})), None))
            .expect("answer reads");
        assert_eq!(unknown.status, NodeTransitionStatus::Unknown);
    }

    #[test]
    fn should_refuse_an_answer_without_a_status() {
        assert!(node_view_from_response(answer(None, Some(1))).is_err());
        assert!(
            node_view_from_response(GetRecentStateTransitionStatusResponse::default()).is_err()
        );
    }
}

/// The wait by hash against a mock node.
#[cfg(all(test, feature = "mocks"))]
mod wait_tests {
    use super::*;
    use crate::SdkBuilder;
    use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
        SuccessWithOwnerBalance, WaitForStateTransitionResultResponseV0,
    };
    use rs_dapi_client::ExecutionResponse;

    const HASH: [u8; 32] = [7; 32];

    /// What the wait gives when the node answers `result` to the one request it may send: no
    /// proof, and the owner's balance only when the SDK does not verify proofs.
    async fn waited(proofs: bool, result: Option<WaitResult>) -> NodeReportedResult {
        let sdk = SdkBuilder::new_mock()
            .with_proofs(proofs)
            .build()
            .expect("build a mock SDK");
        let request = WaitForStateTransitionResultRequest {
            version: Some(WaitRequestVersion::V0(
                WaitForStateTransitionResultRequestV0 {
                    state_transition_hash: HASH.to_vec(),
                    prove: false,
                    request_user_balance: !proofs,
                    prove_state_before_block: false,
                },
            )),
        };
        let response = WaitForStateTransitionResultResponse {
            version: Some(WaitResponseVersion::V0(
                WaitForStateTransitionResultResponseV0 {
                    result,
                    ..Default::default()
                },
            )),
        };
        sdk.mock_dapi()
            .lock()
            .await
            .expect(
                &request,
                &Ok(ExecutionResponse {
                    inner: response,
                    address: "http://127.0.0.1:9000".parse().expect("mock node address"),
                    retries: 0,
                }),
            )
            .expect("register the wait's answer");
        sdk.wait_for_node_reported_result(HASH, None)
            .await
            .expect("the node answers")
    }

    #[tokio::test]
    async fn should_report_what_the_node_says_of_a_waited_hash_without_a_proof() {
        for proofs in [false, true] {
            assert_eq!(
                waited(proofs, None).await,
                NodeReportedResult::Executed {
                    owner_balance: None
                }
            );
        }
        let with_balance =
            WaitResult::SuccessWithOwnerBalance(SuccessWithOwnerBalance { owner_balance: 5 });
        assert_eq!(
            waited(false, Some(with_balance)).await,
            NodeReportedResult::Executed {
                owner_balance: Some(5)
            }
        );
        let refusal = WaitResult::Error(StateTransitionBroadcastErrorProto {
            code: 40100,
            message: "refused".to_string(),
            data: vec![],
        });
        assert_eq!(
            waited(true, Some(refusal)).await,
            NodeReportedResult::Failed(NodeReportedError {
                code: 40100,
                message: "refused".to_string(),
                cause: None,
            })
        );
    }

    #[test]
    fn should_refuse_a_wait_answer_without_a_version() {
        assert!(
            node_result_from_response(WaitForStateTransitionResultResponse::default()).is_err()
        );
    }
}
