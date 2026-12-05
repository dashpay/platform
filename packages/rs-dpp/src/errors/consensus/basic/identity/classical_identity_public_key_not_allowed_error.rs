use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use crate::identity::{KeyID, KeyType, Purpose, SecurityLevel};
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

/// A key of a classical key type, one a quantum computer breaks, registered where its type is
/// not allowed. An ECDSA_P384 key is registered for AUTHENTICATION only: at the MEDIUM
/// security level, or as a temporary key, one with an expiry, at a security level below MASTER.
/// From protocol version 16 no other classical key may be added either, but an ECDSA_SECP256K1
/// key with an expiry or for ENCRYPTION or DECRYPTION.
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
#[error("Identity public key {public_key_id} has the classical key type {key_type}, which may not be added for the purpose {purpose} at the security level {security_level} without an expiry")]
#[platform_serialize(unversioned)]
pub struct ClassicalIdentityPublicKeyNotAllowedError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    public_key_id: KeyID,
    key_type: KeyType,
    purpose: Purpose,
    security_level: SecurityLevel,
}

impl ClassicalIdentityPublicKeyNotAllowedError {
    pub fn new(
        public_key_id: KeyID,
        key_type: KeyType,
        purpose: Purpose,
        security_level: SecurityLevel,
    ) -> Self {
        Self {
            public_key_id,
            key_type,
            purpose,
            security_level,
        }
    }

    pub fn public_key_id(&self) -> KeyID {
        self.public_key_id
    }

    pub fn key_type(&self) -> KeyType {
        self.key_type
    }

    pub fn purpose(&self) -> Purpose {
        self.purpose
    }

    pub fn security_level(&self) -> SecurityLevel {
        self.security_level
    }
}

impl From<ClassicalIdentityPublicKeyNotAllowedError> for ConsensusError {
    fn from(err: ClassicalIdentityPublicKeyNotAllowedError) -> Self {
        Self::BasicError(BasicError::ClassicalIdentityPublicKeyNotAllowedError(err))
    }
}
