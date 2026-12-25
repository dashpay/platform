use crate::balances::credits::TokenAmount;
use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// The distribution pays a different amount than the claimant proved.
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
#[error("Claim to pool for token {token_id} states {stated_amount}, but the distribution pays {resolved_amount}")]
#[platform_serialize(unversioned)]
pub struct TokenClaimToPoolAmountMismatchError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    token_id: Identifier,
    stated_amount: TokenAmount,
    resolved_amount: TokenAmount,
}

impl TokenClaimToPoolAmountMismatchError {
    pub fn new(
        token_id: Identifier,
        stated_amount: TokenAmount,
        resolved_amount: TokenAmount,
    ) -> Self {
        Self {
            token_id,
            stated_amount,
            resolved_amount,
        }
    }

    pub fn token_id(&self) -> &Identifier {
        &self.token_id
    }

    pub fn stated_amount(&self) -> TokenAmount {
        self.stated_amount
    }

    pub fn resolved_amount(&self) -> TokenAmount {
        self.resolved_amount
    }
}

impl From<TokenClaimToPoolAmountMismatchError> for ConsensusError {
    fn from(err: TokenClaimToPoolAmountMismatchError) -> Self {
        Self::StateError(StateError::TokenClaimToPoolAmountMismatchError(err))
    }
}
