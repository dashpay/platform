use crate::abci::AbciError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use drive::grovedb::Transaction;
use std::sync::RwLock;

mod check_tx;
mod consensus;
/// Convert state transition execution result into ABCI response
pub mod execution_result;
mod full;

use crate::execution::types::block_execution_context::BlockExecutionContext;
use crate::platform_types::snapshot::SnapshotFetchingSession;
use crate::platform_types::withdrawal::unsigned_withdrawal_txs_by_round::UnsignedWithdrawalTxsByRound;
use crate::rpc::core::DefaultCoreRPC;
#[cfg(test)]
pub(crate) use check_tx::error_into_status;
pub use check_tx::CheckTxAbciApplication;
pub use consensus::ConsensusAbciApplication;
use dpp::version::PlatformVersion;
pub use full::FullAbciApplication;

/// Platform-based ABCI application
pub trait PlatformApplication<C = DefaultCoreRPC> {
    /// Returns Platform
    fn platform(&self) -> &Platform<C>;
}

/// ABCI application that can bootstrap its state via state sync
pub trait StateSyncApplication<'p, C = DefaultCoreRPC> {
    /// Returns the state sync transfer currently in progress, if any
    fn snapshot_fetching_session(&self) -> &RwLock<Option<SnapshotFetchingSession<'p>>>;

    /// Returns Platform with the full `'p` lifetime, so a grovedb state sync session
    /// borrowing the grove can be stored in the snapshot fetching session
    fn platform(&self) -> &'p Platform<C>;

    /// Gives up the state sync restore in progress, if there is one, because the chain is
    /// started from genesis instead: Tenderdash fell back to block sync.
    ///
    /// The session is dropped, which releases its transaction and with it every restored
    /// key and value it held; nothing of it was committed. The restore fence is lifted,
    /// since the empty database and the initial platform state agree again.
    fn abandon_state_sync_restore(&self) -> Result<(), Error>
    where
        C: 'p,
    {
        let abandoned = self
            .snapshot_fetching_session()
            .write()
            .map_err(|_| {
                AbciError::StateSyncInternalError(
                    "unable to lock the state sync session (poisoned)".to_string(),
                )
            })?
            .take();
        if let Some(session) = abandoned {
            tracing::warn!(
                height = session.snapshot.height,
                "[state_sync] the restore in progress is abandoned for a genesis initialization",
            );
        }
        self.platform().restore_fence.lift();
        Ok(())
    }
}

/// Transactional ABCI application
pub trait TransactionalApplication<'a> {
    /// Creates and keeps a new transaction
    fn start_transaction(&self);

    /// Returns the current transaction
    fn transaction(&self) -> &RwLock<Option<Transaction<'a>>>;

    /// Commits created transaction
    fn commit_transaction(&self, platform_version: &PlatformVersion) -> Result<(), Error>;
}

/// Application that executes blocks and need to keep context between handlers
pub trait BlockExecutionApplication {
    /// Returns the current block execution context
    fn block_execution_context(&self) -> &RwLock<Option<BlockExecutionContext>>;

    /// Returns the unsigned withdrawal transactions of every proposal accepted at the current
    /// height, by round, which vote extensions are verified against
    fn unsigned_withdrawal_txs_by_round(&self) -> &RwLock<UnsignedWithdrawalTxsByRound>;
}
