use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use crate::smart_contract::receipt::Printable;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// The code of a document's contract refuses a write.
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
#[error("Contract {contract_id} refused to {action} a \"{document_type_name}\" document ({code}): {}", Printable(.message))]
#[platform_serialize(unversioned)]
pub struct DocumentRefusedByContractError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    document_type_name: String,
    action: String,
    code: u32,
    message: String,
}

impl DocumentRefusedByContractError {
    pub fn new(
        contract_id: Identifier,
        document_type_name: String,
        action: String,
        code: u32,
        message: String,
    ) -> Self {
        Self {
            contract_id,
            document_type_name,
            action,
            code,
            message,
        }
    }

    /// The contract.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// The document type.
    pub fn document_type_name(&self) -> &str {
        &self.document_type_name
    }

    /// What was asked for.
    pub fn action(&self) -> &str {
        &self.action
    }

    /// The contract's own error code.
    pub fn code(&self) -> u32 {
        self.code
    }

    /// The contract's own message.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl From<DocumentRefusedByContractError> for ConsensusError {
    fn from(err: DocumentRefusedByContractError) -> Self {
        Self::StateError(StateError::DocumentRefusedByContractError(err))
    }
}
