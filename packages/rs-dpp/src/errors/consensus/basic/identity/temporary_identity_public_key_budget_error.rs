use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use crate::fee::Credits;
use crate::identity::KeyID;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

/// A temporary classical key, a key of a classical type that may be added only because it has
/// an expiry (an ECDSA_P384 key above MEDIUM), added without a total budget or with one above the most such a
/// key may carry (protocol version 16). The budget bounds what whoever breaks the key can take
/// from its identity.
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
#[error("Identity public key {public_key_id} is a temporary classical key and must carry a total budget of at most {max_total_budget} credits, {}", match .total_budget { Some(total_budget) => format!("got {total_budget}"), None => "it has none".to_string() })]
#[platform_serialize(unversioned)]
pub struct TemporaryIdentityPublicKeyBudgetError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    public_key_id: KeyID,
    total_budget: Option<Credits>,
    max_total_budget: Credits,
}

impl TemporaryIdentityPublicKeyBudgetError {
    pub fn new(
        public_key_id: KeyID,
        total_budget: Option<Credits>,
        max_total_budget: Credits,
    ) -> Self {
        Self {
            public_key_id,
            total_budget,
            max_total_budget,
        }
    }

    pub fn public_key_id(&self) -> KeyID {
        self.public_key_id
    }

    /// The total budget the key was added with, `None` when it has none
    pub fn total_budget(&self) -> Option<Credits> {
        self.total_budget
    }

    /// The largest total budget a temporary classical key may carry
    pub fn max_total_budget(&self) -> Credits {
        self.max_total_budget
    }
}

impl From<TemporaryIdentityPublicKeyBudgetError> for ConsensusError {
    fn from(err: TemporaryIdentityPublicKeyBudgetError) -> Self {
        Self::BasicError(BasicError::TemporaryIdentityPublicKeyBudgetError(err))
    }
}
