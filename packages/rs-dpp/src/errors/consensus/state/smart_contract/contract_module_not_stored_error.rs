use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Bytes32;
use platform_value::Identifier;
use thiserror::Error;

/// A manifest binds a module the contract neither stores nor is given.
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
#[error("Contract {contract_id} does not store module {}", hex::encode(module_hash.as_slice()))]
#[platform_serialize(unversioned)]
pub struct ContractModuleNotStoredError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    module_hash: Bytes32,
}

impl ContractModuleNotStoredError {
    pub fn new(contract_id: Identifier, module_hash: Bytes32) -> Self {
        Self {
            contract_id,
            module_hash,
        }
    }

    /// The contract.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// The SHA-256 of the module.
    pub fn module_hash(&self) -> Bytes32 {
        self.module_hash
    }
}

impl From<ContractModuleNotStoredError> for ConsensusError {
    fn from(err: ContractModuleNotStoredError) -> Self {
        Self::StateError(StateError::ContractModuleNotStoredError(err))
    }
}
