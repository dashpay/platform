use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

/// The `generatedFrom` properties a document leaves out would take more text than the
/// platform writes into one document (`max_document_generated_bytes`, protocol version 16).
/// Each counts, in UTF-8 bytes, as the larger of its value and the text it is generated
/// from, since generating it reads all of that text: a property whose value is short or
/// empty still counts its source. The total is known before any value is written, so
/// nothing is written. A value the document sends itself is not counted, so shorter source
/// text, or sending some of the values, gets the document through, as long as the
/// transition still fits its own size limit.
///
/// It reads the document alone, so it is a basic error, not a state one.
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
    "Document type \"{document_type_name}\" leaves out generated properties that take more \
     than the {max_bytes} bytes the platform writes into one document, passed at property \
     \"{property}\": each counts, in UTF-8 bytes, as the larger of its value and the text it \
     is generated from"
)]
#[platform_serialize(unversioned)]
pub struct DocumentGeneratedPropertiesTooLargeError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    document_type_name: String,
    /// Dotted path of the first generated property, in the document type's order, whose
    /// value takes the total past the limit.
    property: String,
    /// The most bytes of generated text the platform writes into one document.
    max_bytes: u32,
}

impl DocumentGeneratedPropertiesTooLargeError {
    pub fn new(document_type_name: String, property: String, max_bytes: u32) -> Self {
        Self {
            document_type_name,
            property,
            max_bytes,
        }
    }

    pub fn document_type_name(&self) -> &str {
        &self.document_type_name
    }

    pub fn property(&self) -> &str {
        &self.property
    }

    pub fn max_bytes(&self) -> u32 {
        self.max_bytes
    }
}

impl From<DocumentGeneratedPropertiesTooLargeError> for ConsensusError {
    fn from(err: DocumentGeneratedPropertiesTooLargeError) -> Self {
        Self::BasicError(BasicError::DocumentGeneratedPropertiesTooLargeError(err))
    }
}
