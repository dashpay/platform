use crate::consensus::signature::signature_error::SignatureError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

use bincode::{Decode, DecodeUntrusted, Encode};

/// An SLH_DSA_SHA2_128S key's proof of possession does not verify: the key or the signature
/// has the wrong size, or the signature is not the key's signature over the transition.
#[derive(
    Error,
    Debug,
    Clone,
    PartialEq,
    Eq,
    Default,
    Encode,
    Decode,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    DecodeUntrusted,
)]
#[error("slh-dsa signing error {message}")]
#[platform_serialize(unversioned)]
pub struct BasicSLHDSAError {
    message: String,
}

/*

DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

*/

impl BasicSLHDSAError {
    pub fn new(message: String) -> Self {
        Self { message }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl From<BasicSLHDSAError> for ConsensusError {
    fn from(err: BasicSLHDSAError) -> Self {
        Self::SignatureError(SignatureError::BasicSLHDSAError(err))
    }
}
