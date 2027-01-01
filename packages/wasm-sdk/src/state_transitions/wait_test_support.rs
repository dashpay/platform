//! The wait the SDK sends for a recorded transition, and the recorded answer in its wire
//! version.

use dapi_grpc::platform::v0::wait_for_state_transition_result_request::Version as RequestVersion;
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    wait_for_state_transition_result_response_v0::Result as V0Result,
    wait_for_state_transition_result_response_v1::{Error as V1Error, Result as V1Result},
    Version, WaitForStateTransitionResultResponseV1,
};
use dapi_grpc::platform::v0::{
    WaitForStateTransitionResultRequest, WaitForStateTransitionResultResponse,
};
use dash_sdk::dpp::version::PlatformVersion;
use dash_sdk::platform::transition::broadcast::default_wait_request;

/// The wait the SDK sends at `platform_version` for the transaction `transaction_id` names,
/// and `recorded`, a version 0 answer, in the wire version of that wait. From protocol
/// version 16 the wait is version 1: the answer keeps its proof, metadata and state before
/// the block, and carries no receipt, as a recorded version 0 answer has none.
pub(crate) fn sdk_wait(
    transaction_id: [u8; 32],
    recorded: WaitForStateTransitionResultResponse,
    platform_version: &PlatformVersion,
) -> (
    WaitForStateTransitionResultRequest,
    WaitForStateTransitionResultResponse,
) {
    let request = default_wait_request(transaction_id, platform_version);
    let answer = match (&request.version, recorded.version) {
        (Some(RequestVersion::V1(_)), Some(Version::V0(v0))) => {
            WaitForStateTransitionResultResponse {
                version: Some(Version::V1(WaitForStateTransitionResultResponseV1 {
                    result: v0.result.map(|result| match result {
                        V0Result::Proof(proof) => V1Result::Proof(proof),
                        V0Result::Error(error) => V1Result::Error(V1Error {
                            code: error.code,
                            message: error.message,
                            data: error.data,
                            item_index: None,
                        }),
                        V0Result::SuccessWithOwnerBalance(balance) => {
                            V1Result::SuccessWithOwnerBalance(balance)
                        }
                    }),
                    metadata: v0.metadata,
                    state_before_block: v0.state_before_block,
                    transaction_receipt: None,
                    state_after_block: None,
                })),
            }
        }
        (_, version) => WaitForStateTransitionResultResponse { version },
    };
    (request, answer)
}
