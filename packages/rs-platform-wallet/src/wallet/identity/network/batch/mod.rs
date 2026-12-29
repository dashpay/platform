//! Atomic batches of several document and token items, signed by one identity.

mod attached;
mod nonce_source;
mod pending;
mod submit;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) use tests::expect_inclusion;

pub(crate) use attached::AttachedBatchStore;
#[cfg(feature = "shielded")]
pub(crate) use attached::ConfiguredBatchStore;
pub(crate) use nonce_source::StoreBatchNonces;
#[cfg(feature = "shielded")]
pub(crate) use pending::is_pool_deposit;
pub use pending::{
    InMemoryPendingBatchStore, PendingBatch, PendingBatchAttempt, PendingBatchRecoveryError,
    PendingBatchState, PendingBatchStore, ReservedNonces, MAX_BATCH_ATTEMPTS,
};
pub use submit::{
    BatchSubmitOptions, SplitBatchRelay, WalletBatch, WalletBatchError, WalletBatchOutcome,
    BATCH_SIGNING_PURPOSES, MIN_BATCH_ITEMS,
};
