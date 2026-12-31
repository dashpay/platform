use crate::errors::ProtocolError;
use bincode;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};

use crate::consensus::state::state_error::StateError;

use crate::consensus::fee::fee_error::FeeError;
use crate::consensus::signature::SignatureError;

#[cfg(test)]
use crate::consensus::test_consensus_error::TestConsensusError;

use crate::errors::consensus::basic::BasicError;

// TODO It must be versioned as all other serializable types

#[derive(
    thiserror::Error,
    Debug,
    Encode,
    Decode,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    Clone,
    PartialEq,
    DecodeUntrusted,
)]
#[platform_serialize(limit = 2000)]
#[error(transparent)]
#[allow(clippy::large_enum_variant)]
pub enum ConsensusError {
    /*

    DO NOT CHANGE ORDER OF VARIANTS WITHOUT INTRODUCING OF NEW VERSION

    */
    #[error("default error")]
    DefaultError,

    #[error(transparent)]
    BasicError(BasicError),

    #[error(transparent)]
    StateError(StateError),

    #[error(transparent)]
    SignatureError(SignatureError),

    #[error(transparent)]
    FeeError(FeeError),

    #[cfg(test)]
    #[cfg_attr(test, error(transparent))]
    TestConsensusError(TestConsensusError),
}

impl ConsensusError {
    /// Zero-based wire index of the offending batch item, if the error identifies one.
    pub fn batch_item_index(&self) -> Option<u16> {
        let Self::BasicError(error) = self else {
            return None;
        };
        match error {
            BasicError::NonIncreasingBatchNonceError(e) => Some(e.item_index()),
            BasicError::MultipleBatchShieldedBundlesError(e) => Some(e.item_index()),
            BasicError::BatchDocumentEraseError(e) => Some(e.item_index()),
            BasicError::BatchMintMissingRecipientError(e) => Some(e.item_index()),
            _ => None,
        }
    }
}

#[cfg(test)]
impl From<TestConsensusError> for ConsensusError {
    fn from(error: TestConsensusError) -> Self {
        Self::TestConsensusError(error)
    }
}
