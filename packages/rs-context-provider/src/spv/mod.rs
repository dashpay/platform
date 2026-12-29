//! Quorum keys from an SPV client.
//!
//! [`SpvContextProvider`] takes quorum keys only from an SPV client and never
//! from a trusted service. The SPV client is not known when the SDK is built:
//! the provider owns an [`SpvSourceSlot`], whoever runs the SPV client claims
//! it with [`SpvSourceSlot::claim`] and publishes an [`SpvQuorumReader`] through the
//! returned [`SpvSourceLease`]. Until then, and once the lease is dropped, a
//! lookup fails with
//! [`ContextProviderError::QuorumSourceUnavailable`](crate::ContextProviderError::QuorumSourceUnavailable).

mod provider;
mod slot;

pub use provider::SpvContextProvider;
pub use slot::{
    SpvQuorumRead, SpvQuorumReader, SpvReadiness, SpvSourceLease, SpvSourceSlot, SpvSourceSlotTaken,
};
pub(crate) use slot::{AUTO_SERVES_STALE_TIP, STRICT_SERVES_STALE_TIP};
