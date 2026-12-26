use crate::abci::app::{BlockExecutionApplication, PlatformApplication, TransactionalApplication};
use crate::abci::handler;
use crate::abci::handler::error::{error_into_exception, HandlerError};
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::block_execution_context::BlockExecutionContext;
use crate::platform_types::block_proposal::OrderedRun;
use crate::platform_types::platform::Platform;
use crate::platform_types::withdrawal::unsigned_withdrawal_txs_by_round::UnsignedWithdrawalTxsByRound;
use crate::rpc::core::CoreRPCLike;
use dpp::dashcore::ChainLock;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;
use std::fmt::Debug;
use std::sync::RwLock;
use tenderdash_abci::proto::abci as proto;

/// AbciApp is an implementation of ABCI Application, as defined by Tenderdash.
///
/// AbciApp implements logic that should be triggered when Tenderdash performs various operations, like
/// creating new proposal or finalizing new block.
pub struct ConsensusAbciApplication<'a, C> {
    /// Platform
    platform: &'a Platform<C>,
    /// The current GroveDb transaction
    transaction: RwLock<Option<Transaction<'a>>>,
    /// The current block execution context
    block_execution_context: RwLock<Option<BlockExecutionContext>>,
    /// The unsigned withdrawal transactions of every proposal accepted at the current height
    unsigned_withdrawal_txs_by_round: RwLock<UnsignedWithdrawalTxsByRound>,
}

impl<'a, C> ConsensusAbciApplication<'a, C> {
    /// Create new ABCI app
    pub fn new(platform: &'a Platform<C>) -> Self {
        Self {
            platform,
            transaction: Default::default(),
            block_execution_context: Default::default(),
            unsigned_withdrawal_txs_by_round: Default::default(),
        }
    }
}

/// What a consensus engine asks for that orders blocks before they run.
impl<C: CoreRPCLike> ConsensusAbciApplication<'_, C> {
    /// Builds the block of an order, see [`handler::complete_order`].
    pub fn complete_order(
        &self,
        request: proto::RequestPrepareProposal,
        core_chain_lock_update: Option<ChainLock>,
        run: OrderedRun<'_>,
    ) -> Result<proto::ResponsePrepareProposal, Error> {
        handler::complete_order(self, request, core_chain_lock_update, run)
    }

    /// Runs a block that others built from its order, see [`handler::check_ordered_block`].
    pub fn check_ordered_block(
        &self,
        request: proto::RequestProcessProposal,
        run: OrderedRun<'_>,
    ) -> Result<proto::ResponseProcessProposal, Error> {
        handler::check_ordered_block(self, request, run)
    }

    /// Has the block that ran last count for a round, see [`handler::adopt_block`].
    pub fn adopt_block(&self, request: &proto::RequestProcessProposal) -> Result<(), Error> {
        handler::adopt_block(self, request)
    }
}

impl<C> PlatformApplication<C> for ConsensusAbciApplication<'_, C> {
    fn platform(&self) -> &Platform<C> {
        self.platform
    }
}

impl<C> BlockExecutionApplication for ConsensusAbciApplication<'_, C> {
    fn block_execution_context(&self) -> &RwLock<Option<BlockExecutionContext>> {
        &self.block_execution_context
    }

    fn unsigned_withdrawal_txs_by_round(&self) -> &RwLock<UnsignedWithdrawalTxsByRound> {
        &self.unsigned_withdrawal_txs_by_round
    }
}

impl<'a, C> TransactionalApplication<'a> for ConsensusAbciApplication<'a, C> {
    /// create and store a new transaction
    fn start_transaction(&self) {
        let transaction = self.platform.drive.grove.start_transaction();
        self.transaction
            .write()
            .expect("poisoned only after a panic, which stops the node")
            .replace(transaction);
    }

    fn transaction(&self) -> &RwLock<Option<Transaction<'a>>> {
        &self.transaction
    }

    /// Commit a transaction
    fn commit_transaction(&self, platform_version: &PlatformVersion) -> Result<(), Error> {
        let transaction = self
            .transaction
            .write()
            .expect("poisoned only after a panic, which stops the node")
            .take()
            .ok_or(Error::Execution(ExecutionError::NotInTransaction(
                "trying to commit a transaction, but we are not in one",
            )))?;

        self.platform
            .drive
            .commit_transaction(transaction, &platform_version.drive)
            .map_err(Error::Drive)
    }
}

impl<C> Debug for ConsensusAbciApplication<'_, C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "<ConsensusAbciApplication>")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::core::MockCoreRPCLike;

    #[test]
    fn consensus_abci_application_debug_format() {
        let platform =
            crate::test::helpers::setup::TestPlatformBuilder::new().build_with_mock_rpc();

        let app = ConsensusAbciApplication::new(&platform.platform);

        let debug_str = format!("{:?}", app);
        assert_eq!(debug_str, "<ConsensusAbciApplication>");
    }

    #[test]
    fn consensus_abci_application_platform_returns_reference() {
        let platform =
            crate::test::helpers::setup::TestPlatformBuilder::new().build_with_mock_rpc();

        let app = ConsensusAbciApplication::<MockCoreRPCLike>::new(&platform.platform);
        let _platform_ref = app.platform();
    }

    #[test]
    fn consensus_abci_application_block_execution_context_is_initially_none() {
        let platform =
            crate::test::helpers::setup::TestPlatformBuilder::new().build_with_mock_rpc();

        let app = ConsensusAbciApplication::<MockCoreRPCLike>::new(&platform.platform);

        let ctx = app.block_execution_context().read().unwrap();
        assert!(ctx.is_none());
    }

    #[test]
    fn consensus_abci_application_transaction_is_initially_none() {
        let platform =
            crate::test::helpers::setup::TestPlatformBuilder::new().build_with_mock_rpc();

        let app = ConsensusAbciApplication::<MockCoreRPCLike>::new(&platform.platform);

        let tx = app.transaction().read().unwrap();
        assert!(tx.is_none());
    }

    #[test]
    fn consensus_abci_application_start_transaction_creates_transaction() {
        let platform =
            crate::test::helpers::setup::TestPlatformBuilder::new().build_with_mock_rpc();

        let app = ConsensusAbciApplication::<MockCoreRPCLike>::new(&platform.platform);

        app.start_transaction();

        let tx = app.transaction().read().unwrap();
        assert!(tx.is_some());
    }

    #[test]
    fn consensus_abci_application_commit_without_transaction_fails() {
        let platform =
            crate::test::helpers::setup::TestPlatformBuilder::new().build_with_mock_rpc();

        let app = ConsensusAbciApplication::<MockCoreRPCLike>::new(&platform.platform);
        let platform_version = PlatformVersion::latest();

        let result = app.commit_transaction(platform_version);
        assert!(result.is_err());
    }
}

impl<C> tenderdash_abci::Application for ConsensusAbciApplication<'_, C>
where
    C: CoreRPCLike,
{
    fn info(
        &self,
        request: proto::RequestInfo,
    ) -> Result<proto::ResponseInfo, proto::ResponseException> {
        handler::info(self, request).map_err(error_into_exception)
    }

    fn init_chain(
        &self,
        request: proto::RequestInitChain,
    ) -> Result<proto::ResponseInitChain, proto::ResponseException> {
        handler::init_chain(self, request).map_err(error_into_exception)
    }

    fn query(
        &self,
        _request: proto::RequestQuery,
    ) -> Result<proto::ResponseQuery, proto::ResponseException> {
        let error = HandlerError::Unimplemented(
            "query is not supported by the consensus ABCI application".to_string(),
        );

        Ok(proto::ResponseQuery {
            code: error.code(),
            log: error.message(),
            ..Default::default()
        })
    }

    fn check_tx(
        &self,
        _request: proto::RequestCheckTx,
    ) -> Result<proto::ResponseCheckTx, proto::ResponseException> {
        let error = HandlerError::Unimplemented(
            "check_tx is not supported by the consensus ABCI application".to_string(),
        );

        Ok(proto::ResponseCheckTx {
            code: error.code(),
            info: error.response_info().map_err(error_into_exception)?,
            ..Default::default()
        })
    }

    fn extend_vote(
        &self,
        request: proto::RequestExtendVote,
    ) -> Result<proto::ResponseExtendVote, proto::ResponseException> {
        handler::extend_vote(self, request).map_err(error_into_exception)
    }

    fn finalize_block(
        &self,
        request: proto::RequestFinalizeBlock,
    ) -> Result<proto::ResponseFinalizeBlock, proto::ResponseException> {
        handler::finalize_block(self, request).map_err(error_into_exception)
    }

    fn prepare_proposal(
        &self,
        request: proto::RequestPrepareProposal,
    ) -> Result<proto::ResponsePrepareProposal, proto::ResponseException> {
        handler::prepare_proposal(self, request).map_err(error_into_exception)
    }

    fn process_proposal(
        &self,
        request: proto::RequestProcessProposal,
    ) -> Result<proto::ResponseProcessProposal, proto::ResponseException> {
        handler::process_proposal(self, request).map_err(error_into_exception)
    }

    fn verify_vote_extension(
        &self,
        request: proto::RequestVerifyVoteExtension,
    ) -> Result<proto::ResponseVerifyVoteExtension, proto::ResponseException> {
        handler::verify_vote_extension(self, request).map_err(error_into_exception)
    }
}
