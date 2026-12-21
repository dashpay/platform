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

/// A temporary classical key, an ECDSA_SECP256K1 or ECDSA_P384 key that may be added only
/// because it has an expiry, given a limit above what such a key may carry (protocol version
/// 16): an expiry further from the block time than the longest such a key may last, when the
/// key is added or a key limits update moves the expiry, or, in a key limits update, a total
/// budget above the most such a key may carry. Added with too large a budget, or with none,
/// the key is refused by its structure with `TemporaryIdentityPublicKeyBudgetError`.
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
#[error("Identity public key {public_key_id} is a temporary classical key, whose {limit} may be at most {maximum} in this block, got {value}")]
#[platform_serialize(unversioned)]
pub struct TemporaryIdentityPublicKeyLimitExceededError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    public_key_id: KeyID,
    limit: KeyLimit,
    value: u64,
    maximum: u64,
}

impl TemporaryIdentityPublicKeyLimitExceededError {
    pub fn new(public_key_id: KeyID, limit: KeyLimit, value: u64, maximum: u64) -> Self {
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

    /// The value asked for: credits for a budget, a time in milliseconds for an expiry
    pub fn value(&self) -> u64 {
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
