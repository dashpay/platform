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

/// A bucket of a contract holds less than is taken out of it.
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
    "Bucket \"{bucket}\" of contract {contract_id} holds {balance} of {asset}, {required} required"
)]
#[platform_serialize(unversioned)]
pub struct ContractBucketBalanceTooLowError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    bucket: String,
    asset: ContractAsset,
    balance: u64,
    required: u64,
}

impl ContractBucketBalanceTooLowError {
    pub fn new(
        contract_id: Identifier,
        bucket: String,
        asset: ContractAsset,
        balance: u64,
        required: u64,
    ) -> Self {
        Self {
            contract_id,
            bucket,
            asset,
            balance,
            required,
        }
    }

    /// The contract.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// The bucket.
    pub fn bucket(&self) -> &str {
        &self.bucket
    }

    /// The asset.
    pub fn asset(&self) -> ContractAsset {
        self.asset
    }

    /// What it holds.
    pub fn balance(&self) -> u64 {
        self.balance
    }

    /// What is taken.
    pub fn required(&self) -> u64 {
        self.required
    }
}

impl From<ContractBucketBalanceTooLowError> for ConsensusError {
    fn from(err: ContractBucketBalanceTooLowError) -> Self {
        Self::StateError(StateError::ContractBucketBalanceTooLowError(err))
    }
}
