use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A fee share transition moving more shares than their holder holds. An identity without a
/// holding holds none. The holder is the signer of a transfer and of an offer of shares for
/// sale, and the seller of a purchase.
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
    "Identity {} holds {} fee shares of contract {} and the transition needs {}",
    identity_id,
    held,
    contract_id,
    required
)]
#[platform_serialize(unversioned)]
pub struct FeeShareHoldingInsufficientError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    identity_id: Identifier,
    held: u32,
    required: u32,
}

impl FeeShareHoldingInsufficientError {
    pub fn new(contract_id: Identifier, identity_id: Identifier, held: u32, required: u32) -> Self {
        Self {
            contract_id,
            identity_id,
            held,
            required,
        }
    }

    /// The contract whose fee shares the transition acts on.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// The identity whose shares the transition moves: the signer of a transfer and of an
    /// offer, the seller of a purchase.
    pub fn identity_id(&self) -> Identifier {
        self.identity_id
    }

    /// The shares the identity holds.
    pub fn held(&self) -> u32 {
        self.held
    }

    /// The shares the transition moves.
    pub fn required(&self) -> u32 {
        self.required
    }
}

impl From<FeeShareHoldingInsufficientError> for ConsensusError {
    fn from(err: FeeShareHoldingInsufficientError) -> Self {
        Self::StateError(StateError::FeeShareHoldingInsufficientError(err))
    }
}
