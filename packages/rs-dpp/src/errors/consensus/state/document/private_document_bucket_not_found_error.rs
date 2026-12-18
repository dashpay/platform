use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A `PrivateDocumentCreateFromShieldedPool` names a bucket the private document type does not
/// have: buckets are numbered from 0 to one below the type's `buckets` (protocol version 16).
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
#[error(
    "Private document type \"{document_type_name}\" of data contract {data_contract_id} has \
     {buckets} bucket(s), numbered from 0, but this transition names bucket {bucket}"
)]
#[platform_serialize(unversioned)]
pub struct PrivateDocumentBucketNotFoundError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    data_contract_id: Identifier,
    document_type_name: String,
    buckets: u16,
    bucket: u16,
}

impl PrivateDocumentBucketNotFoundError {
    pub fn new(
        data_contract_id: Identifier,
        document_type_name: String,
        buckets: u16,
        bucket: u16,
    ) -> Self {
        Self {
            data_contract_id,
            document_type_name,
            buckets,
            bucket,
        }
    }

    pub fn data_contract_id(&self) -> Identifier {
        self.data_contract_id
    }

    pub fn document_type_name(&self) -> &str {
        &self.document_type_name
    }

    /// How many buckets the type has.
    pub fn buckets(&self) -> u16 {
        self.buckets
    }

    /// The bucket the transition names.
    pub fn bucket(&self) -> u16 {
        self.bucket
    }
}

impl From<PrivateDocumentBucketNotFoundError> for ConsensusError {
    fn from(err: PrivateDocumentBucketNotFoundError) -> Self {
        Self::StateError(StateError::PrivateDocumentBucketNotFoundError(err))
    }
}
