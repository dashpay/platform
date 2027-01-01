use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use crate::identity::{KeyID, KeyType};
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

/// A key added at the MASTER security level whose key type may not be a master key. From protocol
/// version 16 a new post-quantum master key is of a type that holds even if ML-DSA is broken: a
/// composite of ML-DSA-65 and ECDSA P-384, the hash of one, or SLH-DSA. A key of another
/// post-quantum type (ML_DSA_65, ML_DSA_65_HASH256, ML_DSA_44) is refused with this error and may
/// still be added below MASTER. An ECDSA_SECP256K1 master key is still taken for now; a master
/// key of another classical type is refused with `ClassicalIdentityPublicKeyNotAllowedError`.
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
#[error("Identity public key {public_key_id} has the key type {key_type}, which may not be added at the MASTER security level")]
#[platform_serialize(unversioned)]
pub struct IdentityPublicKeyTypeNotAllowedForMasterError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    public_key_id: KeyID,
    key_type: KeyType,
}

impl IdentityPublicKeyTypeNotAllowedForMasterError {
    pub fn new(public_key_id: KeyID, key_type: KeyType) -> Self {
        Self {
            public_key_id,
            key_type,
        }
    }

    pub fn public_key_id(&self) -> KeyID {
        self.public_key_id
    }

    pub fn key_type(&self) -> KeyType {
        self.key_type
    }
}

impl From<IdentityPublicKeyTypeNotAllowedForMasterError> for ConsensusError {
    fn from(err: IdentityPublicKeyTypeNotAllowedForMasterError) -> Self {
        Self::BasicError(BasicError::IdentityPublicKeyTypeNotAllowedForMasterError(
            err,
        ))
    }
}
