use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A contract's fee shares declaration (`config.feeShares`) allocates shares to an identity
/// that does not exist. A share pays its holder out of the contract's owner fee pot, and a
/// payout to an identity that does not exist cannot be written, so every identity that gets
/// shares is looked up when the declaration is stored.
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
    "Identity {} allocated fee shares of contract {} does not exist",
    identity_id,
    contract_id
)]
#[platform_serialize(unversioned)]
pub struct ContractFeeShareIdentityNotFoundError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    identity_id: Identifier,
}

impl ContractFeeShareIdentityNotFoundError {
    pub fn new(contract_id: Identifier, identity_id: Identifier) -> Self {
        Self {
            contract_id,
            identity_id,
        }
    }

    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    pub fn identity_id(&self) -> Identifier {
        self.identity_id
    }
}

impl From<ContractFeeShareIdentityNotFoundError> for ConsensusError {
    fn from(err: ContractFeeShareIdentityNotFoundError) -> Self {
        Self::StateError(StateError::ContractFeeShareIdentityNotFoundError(err))
    }
}
