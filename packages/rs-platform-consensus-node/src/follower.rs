use std::sync::Arc;

use platform_consensus::machine::Halt;
use platform_consensus::proto::types::DuplicateVoteEvidence;
use platform_consensus::{ChainState, ConsensusError, PartSet, SignatureScheme, VerifiedBlock};

use crate::app::{Application, Genesis};
use crate::database::Database;
use crate::evidence::EvidencePool;
use crate::node::NodeError;
use crate::recovery::{finish, synchronize, Stored};
use crate::store::Store;

/// Why a block was not applied.
#[derive(Debug, thiserror::Error)]
pub enum ApplyError {
    /// The chain does not go on with this block. Another one may do.
    #[error(transparent)]
    Refused(#[from] ConsensusError),
    /// The node cannot go on.
    #[error(transparent)]
    Stopped(#[from] NodeError),
}

/// Follows a chain by its decided blocks, without a say in it. This is how a node catches up
/// before it takes part.
pub struct Follower {
    app: Box<dyn Application>,
    store: Store,
    bls: Arc<dyn SignatureScheme>,
    chain: Arc<ChainState>,
    evidence: EvidencePool,
}

impl Follower {
    /// Brings the application, the blocks and the state to the same height, and goes on there.
    pub fn open(
        mut app: Box<dyn Application>,
        database: Arc<dyn Database>,
        bls: Arc<dyn SignatureScheme>,
        genesis: &Genesis,
    ) -> Result<Self, NodeError> {
        let store = Store::new(database);
        let chain = synchronize(app.as_mut(), &store, bls.as_ref(), genesis)?;
        Ok(Self {
            evidence: EvidencePool::new(store.clone(), bls.clone(), chain.clone()),
            app,
            store,
            bls,
            chain,
        })
    }

    /// The chain up to the last block.
    pub fn chain(&self) -> &Arc<ChainState> {
        &self.chain
    }

    /// The blocks.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// The evidence that proved to be good since the last time.
    pub(crate) fn take_validated(&mut self) -> Vec<DuplicateVoteEvidence> {
        self.evidence.take_validated()
    }

    /// Checks the next block and the commit for it, and has the application run it.
    pub fn apply(&mut self, block: &[u8], commit: &[u8]) -> Result<(), ApplyError> {
        let parts = PartSet::from_bytes(block);
        let VerifiedBlock { block, commit } =
            self.chain.verify(self.bls.as_ref(), block, commit)?;
        let halt = |error: std::io::Error| NodeError(Halt(error.to_string()));
        if !self.evidence.check(&block.evidence).map_err(halt)? {
            return Err(ConsensusError::Refused("block", "its evidence is not good").into());
        }
        self.store
            .save_block(&block, &parts, &commit)
            .map_err(halt)?;
        let stored = Stored {
            block: Arc::new(block),
            commit,
        };
        let next = finish(
            self.app.as_mut(),
            &self.store,
            self.bls.as_ref(),
            &self.chain,
            &stored,
            None,
        )
        .map_err(NodeError)?;
        self.chain = Arc::new(next);
        self.evidence
            .follow(self.chain.clone(), &stored.block.evidence)
            .map_err(halt)?;
        Ok(())
    }

    /// Gives the application back, for a node that takes part from here on.
    pub fn into_app(self) -> Box<dyn Application> {
        self.app
    }
}
