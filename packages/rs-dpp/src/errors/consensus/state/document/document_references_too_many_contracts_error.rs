use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

/// The references of one document write reach more different contracts than one write reads
/// (`max_referenced_contracts_per_document`, protocol version 16). Each contract counts once,
/// however many references name it, and a contract that does not exist counts too. A document
/// naming fewer contracts gets through.
///
/// Which references a write reads depends on what the earlier ones found, so it is a state
/// error.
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
#[error("the references of a document of type {document_type_name} name more than {max_contracts} different contracts, passed by the reference at path {path}")]
#[platform_serialize(unversioned)]
pub struct DocumentReferencesTooManyContractsError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    document_type_name: String,
    /// Path of the first reference whose contract is one more than a write reads.
    path: String,
    /// The most different contracts the references of one write read.
    max_contracts: u16,
}

impl DocumentReferencesTooManyContractsError {
    pub fn new(document_type_name: String, path: String, max_contracts: u16) -> Self {
        Self {
            document_type_name,
            path,
            max_contracts,
        }
    }

    pub fn document_type_name(&self) -> &str {
        &self.document_type_name
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn max_contracts(&self) -> u16 {
        self.max_contracts
    }
}

impl From<DocumentReferencesTooManyContractsError> for ConsensusError {
    fn from(err: DocumentReferencesTooManyContractsError) -> Self {
        Self::StateError(StateError::DocumentReferencesTooManyContractsError(err))
    }
}
