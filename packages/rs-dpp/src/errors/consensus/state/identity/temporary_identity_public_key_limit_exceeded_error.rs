use crate::consensus::state::identity::identity_public_key_limit_not_set_error::KeyLimit;
use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use crate::identity::KeyID;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

/// A temporary classical key, a key of a classical type that may be added only because it has
/// an expiry (an ECDSA_P384 key above MEDIUM), with a limit outside what such a key may carry (protocol version
/// 16): an expiry further from the block time than the longest such a key may last, when the
/// key is added, or, after a key limits update, an expiry that far or a total budget that is
/// missing or above the most such a key may carry. A key stored before protocol version 16
/// can be outside them; it keeps its limits but an update cannot raise them. Added with too
/// large a budget, or with none, the key is refused by its structure with
/// `TemporaryIdentityPublicKeyBudgetError`.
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
#[error("Identity public key {public_key_id} is a temporary classical key, whose {limit} must be at most {maximum} in this block, {}", match .value { Some(value) => format!("got {value}"), None => "it has none".to_string() })]
#[platform_serialize(unversioned)]
pub struct TemporaryIdentityPublicKeyLimitExceededError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    public_key_id: KeyID,
    limit: KeyLimit,
    value: Option<u64>,
    maximum: u64,
}

impl TemporaryIdentityPublicKeyLimitExceededError {
    pub fn new(public_key_id: KeyID, limit: KeyLimit, value: Option<u64>, maximum: u64) -> Self {
        Self {
            public_key_id,
            limit,
            value,
            maximum,
        }
    }

    pub fn public_key_id(&self) -> KeyID {
        self.public_key_id
    }

    pub fn limit(&self) -> KeyLimit {
        self.limit
    }

    /// The value the key would have: credits for a budget, a time in milliseconds for an
    /// expiry. `None` when the key has no such limit, which only a key stored before protocol
    /// version 16 can lack.
    pub fn value(&self) -> Option<u64> {
        self.value
    }

    /// The largest value allowed in this block: credits for a budget, and for an expiry the
    /// block time plus the longest a temporary classical key may last, in milliseconds
    pub fn maximum(&self) -> u64 {
        self.maximum
    }
}

impl From<TemporaryIdentityPublicKeyLimitExceededError> for ConsensusError {
    fn from(err: TemporaryIdentityPublicKeyLimitExceededError) -> Self {
        Self::StateError(StateError::TemporaryIdentityPublicKeyLimitExceededError(
            err,
        ))
    }
}
