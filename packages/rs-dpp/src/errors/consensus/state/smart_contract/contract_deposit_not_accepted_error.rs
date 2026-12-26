use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use crate::smart_contract::asset::ContractAsset;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A contract does not take in what it is given.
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
#[error("Contract {contract_id} does not take in {asset} here")]
#[platform_serialize(unversioned)]
pub struct ContractDepositNotAcceptedError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    asset: ContractAsset,
}

impl ContractDepositNotAcceptedError {
    pub fn new(contract_id: Identifier, asset: ContractAsset) -> Self {
        Self { contract_id, asset }
    }

    /// The contract.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// The asset given.
    pub fn asset(&self) -> ContractAsset {
        self.asset
    }
}

impl From<ContractDepositNotAcceptedError> for ConsensusError {
    fn from(err: ContractDepositNotAcceptedError) -> Self {
        Self::StateError(StateError::ContractDepositNotAcceptedError(err))
    }
}
