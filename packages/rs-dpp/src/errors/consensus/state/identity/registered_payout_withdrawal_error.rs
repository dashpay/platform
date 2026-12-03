use crate::consensus::{state::state_error::StateError, ConsensusError};
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// The state-dependent reason a registered payout withdrawal was refused.
#[derive(Error, Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
pub enum RegisteredPayoutWithdrawalRefusal {
    #[error("masternode owner is not enrolled")]
    NotEnrolled,
    #[error("signed payout commitment differs from the current policy")]
    StalePolicy,
    #[error("Core fee of {fee_duffs} duffs consumes the gross amount")]
    FeeConsumesGross { fee_duffs: u32 },
    #[error("output {index} is below the minimum of {min_duffs} duffs")]
    OutputBelowMinimum { index: u8, min_duffs: u64 },
}

#[derive(
    Error,
    Debug,
    Clone,
    PartialEq,
    Eq,
    Encode,
    Decode,
    DecodeUntrusted,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
)]
#[error("Registered payout withdrawal for {identity_id} refused: {reason}")]
#[platform_serialize(unversioned)]
pub struct RegisteredPayoutWithdrawalError {
    // DO NOT CHANGE ORDER WITHOUT A NEW VERSION.
    identity_id: Identifier,
    reason: RegisteredPayoutWithdrawalRefusal,
}

impl RegisteredPayoutWithdrawalError {
    pub fn new(identity_id: Identifier, reason: RegisteredPayoutWithdrawalRefusal) -> Self {
        Self {
            identity_id,
            reason,
        }
    }

    pub fn identity_id(&self) -> &Identifier {
        &self.identity_id
    }

    pub fn reason(&self) -> &RegisteredPayoutWithdrawalRefusal {
        &self.reason
    }
}

impl From<RegisteredPayoutWithdrawalError> for ConsensusError {
    fn from(error: RegisteredPayoutWithdrawalError) -> Self {
        Self::StateError(StateError::RegisteredPayoutWithdrawalError(error))
    }
}
