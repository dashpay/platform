use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

/// The documents of a state transition would be charged more for matching their texts
/// against the patterns of their document types than one transition may be
/// (`max_state_transition_pattern_match_fee`, protocol version 16). The charge is the bytes
/// of each text times the size of the `pattern`, or of a contested index's `regexPattern`,
/// it is matched against, and it is known before a document is matched, so the one that
/// passes the limit is not. Shorter texts, or fewer documents in a batch, get the transition
/// through. So does a document type whose patterns repeat
/// fewer parts: one that bounds a length with `maxLength` in place of a counted repetition
/// is charged for a fraction of the size.
///
/// It reads the documents and their types alone, so it is a basic error, not a state one.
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
    "Matching the texts of the transition's documents against the patterns of their \
     document types would be charged more than the {max_fee} credits one transition may \
     be, passed at a document of type \"{document_type_name}\": the charge is the bytes of \
     each text times the size of the pattern it is matched against"
)]
#[platform_serialize(unversioned)]
pub struct DocumentPatternMatchFeeLimitExceededError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    /// The document type of the first document, in the transition's order, whose texts
    /// take the total past the limit.
    document_type_name: String,
    /// The most credits one transition may be charged for matching the texts of its
    /// documents.
    max_fee: u64,
}

impl DocumentPatternMatchFeeLimitExceededError {
    pub fn new(document_type_name: String, max_fee: u64) -> Self {
        Self {
            document_type_name,
            max_fee,
        }
    }

    pub fn document_type_name(&self) -> &str {
        &self.document_type_name
    }

    pub fn max_fee(&self) -> u64 {
        self.max_fee
    }
}

impl From<DocumentPatternMatchFeeLimitExceededError> for ConsensusError {
    fn from(err: DocumentPatternMatchFeeLimitExceededError) -> Self {
        Self::BasicError(BasicError::DocumentPatternMatchFeeLimitExceededError(err))
    }
}
