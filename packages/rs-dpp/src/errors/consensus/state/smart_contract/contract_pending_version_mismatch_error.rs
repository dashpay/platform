use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// The version to cancel is not the one waiting to activate.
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
#[error("Version {version} of contract {contract_id} does not wait to activate")]
#[platform_serialize(unversioned)]
pub struct ContractPendingVersionMismatchError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    version: u32,
}

impl ContractPendingVersionMismatchError {
    pub fn new(contract_id: Identifier, version: u32) -> Self {
        Self {
            contract_id,
            version,
        }
    }

    /// The contract.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// The version named.
    pub fn version(&self) -> u32 {
        self.version
    }
}

impl From<ContractPendingVersionMismatchError> for ConsensusError {
    fn from(err: ContractPendingVersionMismatchError) -> Self {
        Self::StateError(StateError::ContractPendingVersionMismatchError(err))
    }
}
