use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A fee share transition moving shares the release rule of their holder's original
/// allocation still locks. The shares an identity may move are what it holds less what the
/// rule locks. The holder is the signer of a transfer and of an offer of shares for sale, and
/// the seller of a purchase.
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
    "Identity {} holds {} fee shares of contract {}, {} of them not released yet, and the \
     transition needs {}",
    identity_id,
    held,
    contract_id,
    locked,
    required
)]
#[platform_serialize(unversioned)]
pub struct FeeSharesNotReleasedError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    identity_id: Identifier,
    held: u32,
    locked: u32,
    required: u32,
}

impl FeeSharesNotReleasedError {
    pub fn new(
        contract_id: Identifier,
        identity_id: Identifier,
        held: u32,
        locked: u32,
        required: u32,
    ) -> Self {
        Self {
            contract_id,
            identity_id,
            held,
            locked,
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

    /// The shares of its original allocation the release rule still locks.
    pub fn locked(&self) -> u32 {
        self.locked
    }

    /// The shares the transition moves.
    pub fn required(&self) -> u32 {
        self.required
    }
}

impl From<FeeSharesNotReleasedError> for ConsensusError {
    fn from(err: FeeSharesNotReleasedError) -> Self {
        Self::StateError(StateError::FeeSharesNotReleasedError(err))
    }
}
