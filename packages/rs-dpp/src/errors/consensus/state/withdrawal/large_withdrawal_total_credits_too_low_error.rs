use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use crate::fee::Credits;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

/// A withdrawal reserves more than the Core-anchored withdrawal limit admits whatever Core's
/// credit pool holds, and Platform holds fewer total credits than such a withdrawal needs to
/// be accepted (protocol version 16). A withdrawal of `largest_unconditional_amount` or less
/// is accepted whatever Platform holds.
#[derive(
    Error,
    Debug,
    Clone,
    PartialEq,
    Encode,
    Decode,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    DecodeUntrusted,
)]
#[error("Withdrawal of {amount} credits is refused: a withdrawal above {largest_unconditional_amount} credits is accepted only while Platform holds at least {min_total_credits} credits, and it holds {total_credits}")]
#[platform_serialize(unversioned)]
pub struct LargeWithdrawalTotalCreditsTooLowError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    amount: Credits,
    largest_unconditional_amount: Credits,
    total_credits: Credits,
    min_total_credits: Credits,
}

impl LargeWithdrawalTotalCreditsTooLowError {
    pub fn new(
        amount: Credits,
        largest_unconditional_amount: Credits,
        total_credits: Credits,
        min_total_credits: Credits,
    ) -> Self {
        Self {
            amount,
            largest_unconditional_amount,
            total_credits,
            min_total_credits,
        }
    }

    /// The amount the withdrawal reserves for Core, its Core fee included.
    pub fn amount(&self) -> Credits {
        self.amount
    }

    /// The largest amount a withdrawal may reserve whatever Platform holds.
    pub fn largest_unconditional_amount(&self) -> Credits {
        self.largest_unconditional_amount
    }

    /// The total credits Platform held when the withdrawal was validated.
    pub fn total_credits(&self) -> Credits {
        self.total_credits
    }

    /// The total credits Platform must hold for the withdrawal to be accepted.
    pub fn min_total_credits(&self) -> Credits {
        self.min_total_credits
    }
}

impl From<LargeWithdrawalTotalCreditsTooLowError> for ConsensusError {
    fn from(err: LargeWithdrawalTotalCreditsTooLowError) -> Self {
        Self::StateError(StateError::LargeWithdrawalTotalCreditsTooLowError(err))
    }
}
