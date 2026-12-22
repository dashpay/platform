use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A version has no such method, or not for this kind of caller.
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
#[error("Contract {contract_id} has no method \"{method}\" that this caller may call in version {version}")]
#[platform_serialize(unversioned)]
pub struct ContractMethodNotCallableError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    version: u32,
    method: String,
}

impl ContractMethodNotCallableError {
    pub fn new(contract_id: Identifier, version: u32, method: String) -> Self {
        Self {
            contract_id,
            version,
            method,
        }
    }

    /// The contract.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// The version called.
    pub fn version(&self) -> u32 {
        self.version
    }

    /// The method called.
    pub fn method(&self) -> &str {
        &self.method
    }
}

impl From<ContractMethodNotCallableError> for ConsensusError {
    fn from(err: ContractMethodNotCallableError) -> Self {
        Self::StateError(StateError::ContractMethodNotCallableError(err))
    }
}
