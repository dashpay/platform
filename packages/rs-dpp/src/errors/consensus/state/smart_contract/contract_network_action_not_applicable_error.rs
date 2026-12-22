use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use crate::smart_contract::network_action::ContractActionObstacle;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// An action against a contract that could not be done now is proposed.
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
#[error("The network can not {action} contract {contract_id}: {obstacle}")]
#[platform_serialize(unversioned)]
pub struct ContractNetworkActionNotApplicableError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    action: String,
    obstacle: ContractActionObstacle,
}

impl ContractNetworkActionNotApplicableError {
    pub fn new(contract_id: Identifier, action: String, obstacle: ContractActionObstacle) -> Self {
        Self {
            contract_id,
            action,
            obstacle,
        }
    }

    /// The contract.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// The action.
    pub fn action(&self) -> &str {
        &self.action
    }

    /// Why it could not be done.
    pub fn obstacle(&self) -> ContractActionObstacle {
        self.obstacle
    }
}

impl From<ContractNetworkActionNotApplicableError> for ConsensusError {
    fn from(err: ContractNetworkActionNotApplicableError) -> Self {
        Self::StateError(StateError::ContractNetworkActionNotApplicableError(err))
    }
}
