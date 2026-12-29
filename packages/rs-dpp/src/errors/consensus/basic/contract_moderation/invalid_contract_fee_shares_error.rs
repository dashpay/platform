use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

#[derive(
    Error,
    Debug,
    Clone,
    PartialEq,
    Eq,
    Encode,
    Decode,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    DecodeUntrusted,
)]
#[error("Invalid contract fee shares: {}", reason)]
#[platform_serialize(unversioned)]
pub struct InvalidContractFeeSharesError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    reason: String,
}

impl InvalidContractFeeSharesError {
    pub fn new(reason: String) -> Self {
        Self { reason }
    }

    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl From<InvalidContractFeeSharesError> for ConsensusError {
    fn from(err: InvalidContractFeeSharesError) -> Self {
        Self::BasicError(BasicError::InvalidContractFeeSharesError(err))
    }
}
