use std::fmt::Display;

use super::v0::{
    wait_for_state_transition_result_response::{
        self, wait_for_state_transition_result_response_v0,
        wait_for_state_transition_result_response_v1,
    },
    Proof, ResponseMetadata, WaitForStateTransitionResultResponse,
};

pub trait VersionedGrpcResponse {
    type Error: Display;
    fn proof(&self) -> Result<&Proof, Self::Error>;

    fn proof_owned(self) -> Result<Proof, Self::Error>;
    fn metadata(&self) -> Result<&ResponseMetadata, Self::Error>;
}

/// A trait for responses that contain merk proof bytes directly instead of a Proof message.
/// Used for branch/chunk state sync responses.
pub trait MerkProofVersionedGrpcResponse {
    type Error: Display;
    fn merk_proof(&self) -> Result<&Vec<u8>, Self::Error>;
    fn merk_proof_owned(self) -> Result<Vec<u8>, Self::Error>;
}

/// A trait representing versioned message with version V.
///
/// Message SomeRequest that supports version 0 should implement VersionedGrpcMessage<SomeRequestV0>.
pub trait VersionedGrpcMessage<V: prost::Message>: From<V> {}

impl VersionedGrpcResponse for WaitForStateTransitionResultResponse {
    type Error = ::platform_version::error::PlatformVersionError;

    fn proof(&self) -> Result<&Proof, Self::Error> {
        match &self.version {
            Some(wait_for_state_transition_result_response::Version::V0(inner)) => {
                match &inner.result {
                    Some(wait_for_state_transition_result_response_v0::Result::Proof(proof)) => {
                        Ok(proof)
                    }
                    _ => Err(
                        ::platform_version::error::PlatformVersionError::UnknownVersionError(
                            "unknown proof version not known".to_string(),
                        ),
                    ),
                }
            }
            Some(wait_for_state_transition_result_response::Version::V1(inner)) => {
                match &inner.result {
                    Some(
                        wait_for_state_transition_result_response_v1::Result::Proof(proof)
                        | wait_for_state_transition_result_response_v1::Result::BatchFinalStateProof(
                            proof,
                        ),
                    ) => Ok(proof),
                    _ => Err(
                        ::platform_version::error::PlatformVersionError::UnknownVersionError(
                            "unknown proof version not known".to_string(),
                        ),
                    ),
                }
            }
            None => Err(
                ::platform_version::error::PlatformVersionError::UnknownVersionError(
                    "result did not have a version".to_string(),
                ),
            ),
        }
    }

    fn proof_owned(self) -> Result<Proof, Self::Error> {
        match self.version {
            Some(wait_for_state_transition_result_response::Version::V0(inner)) => {
                match inner.result {
                    Some(wait_for_state_transition_result_response_v0::Result::Proof(proof)) => {
                        Ok(proof)
                    }
                    _ => Err(
                        ::platform_version::error::PlatformVersionError::UnknownVersionError(
                            "unknown proof version not known".to_string(),
                        ),
                    ),
                }
            }
            Some(wait_for_state_transition_result_response::Version::V1(inner)) => {
                match inner.result {
                    Some(
                        wait_for_state_transition_result_response_v1::Result::Proof(proof)
                        | wait_for_state_transition_result_response_v1::Result::BatchFinalStateProof(
                            proof,
                        ),
                    ) => Ok(proof),
                    _ => Err(
                        ::platform_version::error::PlatformVersionError::UnknownVersionError(
                            "unknown proof version not known".to_string(),
                        ),
                    ),
                }
            }
            None => Err(
                ::platform_version::error::PlatformVersionError::UnknownVersionError(
                    "result did not have a version".to_string(),
                ),
            ),
        }
    }

    fn metadata(&self) -> Result<&ResponseMetadata, Self::Error> {
        match &self.version {
            Some(wait_for_state_transition_result_response::Version::V0(inner)) => {
                inner.metadata.as_ref().ok_or(
                    ::platform_version::error::PlatformVersionError::UnknownVersionError(
                        "result did not have metadata".to_string(),
                    ),
                )
            }
            Some(wait_for_state_transition_result_response::Version::V1(inner)) => {
                inner.metadata.as_ref().ok_or(
                    ::platform_version::error::PlatformVersionError::UnknownVersionError(
                        "result did not have metadata".to_string(),
                    ),
                )
            }
            None => Err(
                ::platform_version::error::PlatformVersionError::UnknownVersionError(
                    "result did not have a version".to_string(),
                ),
            ),
        }
    }
}
