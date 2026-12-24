mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use dapi_grpc::platform::v0::{Proof, ResponseMetadata};
use dpp::version::PlatformVersion;
use drive::util::grove_operations::GroveDBToUse;
use std::sync::Arc;

/// Specifies which GroveDB instance was used for a query, along with the associated platform state
#[derive(Debug, Clone)]
pub enum CheckpointUsed {
    /// The current (main) GroveDB was used
    Current,
    /// A checkpoint was used, with the platform state at that checkpoint
    Checkpoint(Arc<PlatformState>),
}

impl<C> Platform<C> {
    /// Wraps a GroveDB proof with the quorum signature and block details of the block it proves.
    ///
    /// # Parameters
    /// - `platform_state`: The platform state the query is answered from.
    /// - `proof`: The GroveDB proof.
    /// - `grovedb_to_use`: The GroveDB `proof` was made from, the current one or a checkpoint.
    /// - `platform_version`: The platform version that selects the generation. A query answered
    ///   from a checkpoint passes the version of the current block, while the metadata's
    ///   `protocol_version`, which clients verify the proof by, is the checkpoint's. Across an
    ///   upgrade the two differ. That is harmless only while every version selects generation 0:
    ///   whoever adds a generation has to decide which of the two selects it for a checkpoint,
    ///   and test it.
    ///
    /// # Returns
    /// - `Ok((CheckpointUsed, Proof))`: The signed proof, and the GroveDB it was made from, which
    ///   the caller passes to [`Self::response_metadata`] so that both describe the same block.
    /// - `Err(Error)`: If the requested checkpoint does not exist, or this build does not know the
    ///   generation.
    pub(crate) fn response_proof(
        &self,
        platform_state: &PlatformState,
        proof: Vec<u8>,
        grovedb_to_use: GroveDBToUse,
        platform_version: &PlatformVersion,
    ) -> Result<(CheckpointUsed, Proof), Error> {
        match platform_version.drive_abci.query.response_metadata {
            0 => self.response_proof_v0(platform_state, proof, grovedb_to_use),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "response_proof".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }

    /// The metadata of the block a query is answered from.
    ///
    /// # Parameters
    /// - `platform_state`: The platform state the query is answered from.
    /// - `grovedb_used`: The GroveDB that was read. For a proved answer, the one
    ///   [`Self::response_proof`] returned.
    /// - `platform_version`: The platform version that selects the generation, the same one
    ///   [`Self::response_proof`] was given. See there for an answer from a checkpoint.
    ///
    /// # Returns
    /// - `Ok(ResponseMetadata)`: The metadata of the last committed block of `platform_state`, or
    ///   of the checkpoint that was read.
    /// - `Err(Error)`: If this build does not know the generation.
    pub(crate) fn response_metadata(
        &self,
        platform_state: &PlatformState,
        grovedb_used: CheckpointUsed,
        platform_version: &PlatformVersion,
    ) -> Result<ResponseMetadata, Error> {
        match platform_version.drive_abci.query.response_metadata {
            0 => Ok(self.response_metadata_v0(platform_state, grovedb_used)),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "response_metadata".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }

    /// `grovedb_proof` signed off with the last committed block of `platform_state`, and that
    /// block's metadata, made by the metadata generation `platform_version` selects. The caller
    /// passes the version of that block, which across an upgrade is not the version of the
    /// block after it.
    pub(crate) fn committed_block_proof_and_metadata(
        &self,
        platform_state: &PlatformState,
        grovedb_proof: Vec<u8>,
        platform_version: &PlatformVersion,
    ) -> Result<(Proof, ResponseMetadata), Error> {
        let (grovedb_used, proof) = self.response_proof(
            platform_state,
            grovedb_proof,
            GroveDBToUse::Current,
            platform_version,
        )?;
        let metadata = self.response_metadata(platform_state, grovedb_used, platform_version)?;

        Ok((proof, metadata))
    }
}

#[cfg(test)]
mod tests {
    use super::CheckpointUsed;
    use crate::error::execution::ExecutionError;
    use crate::error::Error;
    use crate::query::tests::setup_platform;
    use crate::test::helpers::setup::TestPlatformBuilder;
    use dapi_grpc::platform::v0::get_total_credits_in_platform_request::{
        GetTotalCreditsInPlatformRequestV0, Version as RequestVersion,
    };
    use dapi_grpc::platform::v0::GetTotalCreditsInPlatformRequest;
    use dpp::dashcore::Network;
    use dpp::version::PlatformVersion;
    use drive::util::grove_operations::GroveDBToUse;

    /// The latest platform version, with a metadata generation no build has
    fn version_with_unknown_generation() -> PlatformVersion {
        let mut unknown = PlatformVersion::latest().clone();
        unknown.drive_abci.query.response_metadata = u16::MAX;
        unknown
    }

    /// Asserts `result` is the refusal `method` gives an unknown generation
    fn assert_unknown_generation<T>(result: Result<T, Error>, method: &str) {
        match result {
            Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: refused_by,
                known_versions,
                received,
            })) => {
                assert_eq!(refused_by, method);
                assert_eq!(known_versions, vec![0]);
                assert_eq!(received, u16::MAX);
            }
            Err(error) => panic!("expected {method} to refuse the generation, got: {error:?}"),
            Ok(_) => panic!("expected {method} to refuse the generation, got an answer"),
        }
    }

    #[test]
    fn should_refuse_a_metadata_generation_this_build_does_not_have() {
        let platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc();
        let platform_state = platform.state.load();
        let known = PlatformVersion::latest();
        let unknown = version_with_unknown_generation();

        assert!(platform
            .response_proof(&platform_state, vec![], GroveDBToUse::Current, known)
            .is_ok());
        assert_unknown_generation(
            platform.response_proof(&platform_state, vec![], GroveDBToUse::Current, &unknown),
            "response_proof",
        );

        assert!(platform
            .response_metadata(&platform_state, CheckpointUsed::Current, known)
            .is_ok());
        assert_unknown_generation(
            platform.response_metadata(&platform_state, CheckpointUsed::Current, &unknown),
            "response_metadata",
        );

        assert!(platform
            .committed_block_proof_and_metadata(&platform_state, vec![], known)
            .is_ok());
        assert_unknown_generation(
            platform.committed_block_proof_and_metadata(&platform_state, vec![], &unknown),
            "response_proof",
        );
    }

    #[test]
    fn should_choose_the_generation_of_a_query_answer_from_the_version_tables() {
        let (platform, state, version) = setup_platform(Some((1, 1)), Network::Testnet, None);
        let unknown = version_with_unknown_generation();

        // A proved answer is refused where the proof is signed off, a plain one where the
        // metadata is made
        for (prove, refused_by) in [(true, "response_proof"), (false, "response_metadata")] {
            let request = GetTotalCreditsInPlatformRequest {
                version: Some(RequestVersion::V0(GetTotalCreditsInPlatformRequestV0 {
                    prove,
                })),
            };

            let answer = platform
                .query_total_credits_in_platform(request.clone(), &state, version)
                .expect("the generation the tables select answers");
            assert!(answer.is_valid(), "{:?}", answer.errors);

            assert_unknown_generation(
                platform.query_total_credits_in_platform(request, &state, &unknown),
                refused_by,
            );
        }
    }
}
