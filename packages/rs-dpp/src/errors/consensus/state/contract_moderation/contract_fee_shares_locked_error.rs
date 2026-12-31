use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A fee share transition moving shares of a contract before the time its declaration locks
/// every share until (`feeShares.lockedUntil`).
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
    "The fee shares of contract {} are locked until {} and the block time is {}",
    contract_id,
    locked_until,
    block_time
)]
#[platform_serialize(unversioned)]
pub struct ContractFeeSharesLockedError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    locked_until: u64,
    block_time: u64,
}

impl ContractFeeSharesLockedError {
    pub fn new(contract_id: Identifier, locked_until: u64, block_time: u64) -> Self {
        Self {
            contract_id,
            locked_until,
            block_time,
        }
    }

    /// The contract whose fee shares are locked.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// The time, in milliseconds, before which no share of the contract moves.
    pub fn locked_until(&self) -> u64 {
        self.locked_until
    }

    /// The time of the block, in milliseconds.
    pub fn block_time(&self) -> u64 {
        self.block_time
    }
}

impl From<ContractFeeSharesLockedError> for ConsensusError {
    fn from(err: ContractFeeSharesLockedError) -> Self {
        Self::StateError(StateError::ContractFeeSharesLockedError(err))
    }
}
