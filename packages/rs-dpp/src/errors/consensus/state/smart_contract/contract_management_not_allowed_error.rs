use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use crate::smart_contract::state::ContractManagementRefusal;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// The signer may not change the code of a contract this way.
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
#[error("The code of contract {contract_id} can not be changed this way: {refusal}")]
#[platform_serialize(unversioned)]
pub struct ContractManagementNotAllowedError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    refusal: ContractManagementRefusal,
}

impl ContractManagementNotAllowedError {
    pub fn new(contract_id: Identifier, refusal: ContractManagementRefusal) -> Self {
        Self {
            contract_id,
            refusal,
        }
    }

    /// The contract.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// Why not.
    pub fn refusal(&self) -> ContractManagementRefusal {
        self.refusal
    }
}

impl From<ContractManagementNotAllowedError> for ConsensusError {
    fn from(err: ContractManagementNotAllowedError) -> Self {
        Self::StateError(StateError::ContractManagementNotAllowedError(err))
    }
}
