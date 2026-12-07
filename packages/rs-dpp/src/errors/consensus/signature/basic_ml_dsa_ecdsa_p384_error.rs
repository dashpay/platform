use crate::consensus::signature::signature_error::SignatureError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

use bincode::{Decode, DecodeUntrusted, Encode};

/// An ML_DSA_65_ECDSA_P384 key's proof of possession does not verify: the key or the signature
/// has the wrong size, the P-384 half of the key is not a compressed point of the curve, or
/// either half of the signature is malformed or is not that half's signature over the
/// transition. The message names the half that failed.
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
#[error("ml-dsa-65 + ecdsa p-384 signing error {message}")]
#[platform_serialize(unversioned)]
pub struct BasicMLDSAECDSAP384Error {
    message: String,
}

/*

DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

*/

impl BasicMLDSAECDSAP384Error {
    pub fn new(message: String) -> Self {
        Self { message }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl From<BasicMLDSAECDSAP384Error> for ConsensusError {
    fn from(err: BasicMLDSAECDSAP384Error) -> Self {
        Self::SignatureError(SignatureError::BasicMLDSAECDSAP384Error(err))
    }
}
