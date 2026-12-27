use crate::consensus::signature::signature_error::SignatureError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

use bincode::{Decode, DecodeUntrusted, Encode};

/// An ECDSA_P384 key's proof of possession does not verify: the key is not a compressed point
/// of the curve, the signature has the wrong size, is malformed or has its `s` in the upper
/// half of the range, or the signature is not the key's signature over the transition.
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
#[error("ecdsa p-384 signing error {message}")]
#[platform_serialize(unversioned)]
pub struct BasicECDSAP384Error {
    message: String,
}

/*

DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

*/

impl BasicECDSAP384Error {
    pub fn new(message: String) -> Self {
        Self { message }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl From<BasicECDSAP384Error> for ConsensusError {
    fn from(err: BasicECDSAP384Error) -> Self {
        Self::SignatureError(SignatureError::BasicECDSAP384Error(err))
    }
}
