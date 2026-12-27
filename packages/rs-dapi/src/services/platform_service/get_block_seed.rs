//! `getBlockSeed`: the seed of a committed block.
//!
//! The quorum that commits a block signs its seed right after, so the seed of the latest
//! block is known a moment before the next block. The answer is Tenderdash's; a client checks
//! the signature itself.

use dapi_grpc::platform::v0::get_block_seed_response::{self, GetBlockSeedResponseV0};
use dapi_grpc::platform::v0::{GetBlockSeedRequest, GetBlockSeedResponse, get_block_seed_request};
use dapi_grpc::tonic::{Request, Response};

use crate::clients::tenderdash_client::{
    BLOCK_SEED_NOT_AVAILABLE, MAX_TENDERDASH_HEIGHT, ResultBlockSeed,
};
use crate::error::{DAPIResult, DapiError};
use crate::services::platform_service::PlatformServiceImpl;

impl PlatformServiceImpl {
    /// Read the seed of the block at the requested height from Tenderdash.
    pub(super) async fn get_block_seed_impl(
        &self,
        request: Request<GetBlockSeedRequest>,
    ) -> DAPIResult<Response<GetBlockSeedResponse>> {
        let height = requested_height(request.get_ref())?;
        let seed = self
            .tenderdash_client
            .block_seed(height)
            .await
            .map_err(|error| not_found_if_unknown(height, error))?;
        Ok(Response::new(build_response(height, &seed)?))
    }
}

/// A seed the node does not know, or not yet, is not found: a client asks again and holds
/// nothing against the node.
fn not_found_if_unknown(height: u64, error: DapiError) -> DapiError {
    match error {
        DapiError::TenderdashClientError(status) if status.code == BLOCK_SEED_NOT_AVAILABLE => {
            DapiError::NotFound(format!("no seed known for the block at height {height}"))
        }
        error => error,
    }
}

/// The height the request names, in the range Tenderdash takes.
fn requested_height(request: &GetBlockSeedRequest) -> DAPIResult<u64> {
    let Some(get_block_seed_request::Version::V0(v0)) = &request.version else {
        return Err(DapiError::InvalidArgument(
            "request version is missing".to_string(),
        ));
    };
    if v0.height == 0 || v0.height > MAX_TENDERDASH_HEIGHT {
        return Err(DapiError::InvalidArgument(format!(
            "height must be from 1 to {MAX_TENDERDASH_HEIGHT}"
        )));
    }
    Ok(v0.height)
}

fn build_response(height: u64, seed: &ResultBlockSeed) -> DAPIResult<GetBlockSeedResponse> {
    let bytes = |name: &str, value: &str, length: usize| match hex::decode(value) {
        Ok(bytes) if bytes.len() == length => Ok(bytes),
        _ => Err(DapiError::Client(format!(
            "Tenderdash answered with an invalid {name} for the seed of block {height}"
        ))),
    };
    Ok(GetBlockSeedResponse {
        version: Some(get_block_seed_response::Version::V0(
            GetBlockSeedResponseV0 {
                height,
                quorum_type: seed.quorum_type,
                quorum_hash: bytes("quorum_hash", &seed.quorum_hash, 32)?,
                block_id_hash: bytes("block_id_hash", &seed.block_id_hash, 32)?,
                signature: bytes("signature", &seed.signature, 96)?,
            },
        )),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::platform_service::TenderdashStatus;
    use dapi_grpc::platform::v0::get_block_seed_request::GetBlockSeedRequestV0;

    fn request(height: u64) -> GetBlockSeedRequest {
        GetBlockSeedRequest {
            version: Some(get_block_seed_request::Version::V0(GetBlockSeedRequestV0 {
                height,
            })),
        }
    }

    #[test]
    fn should_take_only_a_height_tenderdash_knows() {
        assert_eq!(requested_height(&request(1)).expect("a height"), 1);
        assert_eq!(
            requested_height(&request(MAX_TENDERDASH_HEIGHT)).expect("a height"),
            MAX_TENDERDASH_HEIGHT
        );
        for refused in [
            request(0),
            request(MAX_TENDERDASH_HEIGHT + 1),
            GetBlockSeedRequest { version: None },
        ] {
            assert!(matches!(
                requested_height(&refused),
                Err(DapiError::InvalidArgument(_))
            ));
        }
    }

    #[test]
    fn should_answer_not_found_only_for_a_seed_the_node_does_not_know() {
        let answer = |code| {
            let status = TenderdashStatus::new(code, None, None);
            not_found_if_unknown(7, DapiError::TenderdashClientError(status))
        };
        assert!(matches!(
            answer(BLOCK_SEED_NOT_AVAILABLE),
            DapiError::NotFound(_)
        ));
        assert!(matches!(
            answer(-32603),
            DapiError::TenderdashClientError(_)
        ));
    }

    #[test]
    fn should_pass_on_the_block_id_hash_that_was_signed() {
        let seed: ResultBlockSeed = serde_json::from_value(serde_json::json!({
            "height": "1000",
            "quorum_type": 4,
            "quorum_hash": "AB".repeat(32),
            "block_id_hash": "CD".repeat(32),
            "signature": "EF".repeat(96),
        }))
        .expect("the answer Tenderdash gives");
        let Some(get_block_seed_response::Version::V0(v0)) =
            build_response(1000, &seed).expect("a response").version
        else {
            panic!("a version 0 response");
        };
        assert_eq!(v0.height, 1000);
        assert_eq!(v0.quorum_type, 4);
        assert_eq!(v0.quorum_hash, [0xAB; 32]);
        assert_eq!(v0.block_id_hash, [0xCD; 32]);
        assert_eq!(v0.signature, [0xEF; 96]);

        let short = ResultBlockSeed {
            signature: "EF".repeat(95),
            ..seed
        };
        assert!(matches!(
            build_response(1000, &short),
            Err(DapiError::Client(_))
        ));
    }
}
