use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use crate::smart_contract::state::ContractStop;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// The code of a contract may not run.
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
#[error("The code of contract {contract_id} does not run: it is {stop}")]
#[platform_serialize(unversioned)]
pub struct SmartContractStoppedError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    stop: ContractStop,
}

impl SmartContractStoppedError {
    pub fn new(contract_id: Identifier, stop: ContractStop) -> Self {
        Self { contract_id, stop }
    }

    /// The contract.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// What stops it.
    pub fn stop(&self) -> ContractStop {
        self.stop
    }
}

impl From<SmartContractStoppedError> for ConsensusError {
    fn from(err: SmartContractStoppedError) -> Self {
        Self::StateError(StateError::SmartContractStoppedError(err))
    }
}
