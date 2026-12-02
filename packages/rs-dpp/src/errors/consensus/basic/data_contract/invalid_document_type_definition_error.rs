use crate::consensus::basic::BasicError;
use crate::errors::ProtocolError;
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

use crate::consensus::ConsensusError;

use bincode::{Decode, DecodeUntrusted, Encode};

/// A document type's typed definition (protocol version 16) that breaks a rule of
/// registration: what the definition holds at `path` is not what a document type may declare
/// there.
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
    "The definition of document type \"{document_type_name}\" is not valid at `{path}`: {message}"
)]
#[platform_serialize(unversioned)]
pub struct InvalidDocumentTypeDefinitionError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    document_type_name: String,
    path: String,
    message: String,
}

impl InvalidDocumentTypeDefinitionError {
    pub fn new(document_type_name: String, path: String, message: String) -> Self {
        Self {
            document_type_name,
            path,
            message,
        }
    }

    /// The name of the document type the definition is of.
    pub fn document_type_name(&self) -> &str {
        &self.document_type_name
    }

    /// Where in the definition the rule is broken: the keywords down to the value, joined by
    /// dots, as an author writes them. Empty at the definition's root.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The rule the value breaks.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl From<InvalidDocumentTypeDefinitionError> for ConsensusError {
    fn from(err: InvalidDocumentTypeDefinitionError) -> Self {
        Self::BasicError(BasicError::InvalidDocumentTypeDefinitionError(err))
    }
}
