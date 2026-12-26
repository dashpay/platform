use std::sync::Arc;

use platform_consensus::proto::types::DuplicateVoteEvidence;
use platform_consensus::{
    Block, ChainState, ConsensusError, PartSet, SignatureScheme, VerifiedBlock, Witnesses,
};

use crate::app::{Application, Genesis};
use crate::evidence::{height_of, EvidencePool};
use crate::node::{halt, NodeError};
use crate::recovery::{run, synchronize, LastAnswer, Stored};
use crate::store::Store;

/// Why a block was not applied.
#[derive(Debug, thiserror::Error)]
pub enum ApplyError {
    /// The chain does not go on with this block. Another one may do.
    #[error(transparent)]
    Refused(#[from] ConsensusError),
    /// The block is good, and comes with witnesses that are not here.
    #[error("the witnesses of the block are missing")]
    NeedsWitnesses,
    /// The block has evidence that refers to headers which are still to be fetched.
    #[error("older headers are missing")]
    NeedsHeaders,
    /// The block is good, and the witnesses are not its own.
    #[error("the witnesses are not those of the block")]
    WrongWitnesses,
    /// The node cannot go on.
    #[error(transparent)]
    Stopped(#[from] NodeError),
}

/// A block that whoever runs the node trusts. The witnesses up to it are not needed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustAnchor {
    /// The height of the block.
    pub height: i64,
    /// The hash of its header.
    pub hash: Vec<u8>,
}

fn untrusted(anchor: &TrustAnchor) -> NodeError {
    halt(format!(
        "the chain has another block at height {} than the one this node is told to trust. Check \
         that one, and start over without any data if it is right",
        anchor.height
    ))
}

/// Follows a chain by its decided blocks, without a say in it. This is how a node catches up
/// before it takes part.
pub struct Follower {
    app: Box<dyn Application>,
    store: Store,
    bls: Arc<dyn SignatureScheme>,
    chain: Arc<ChainState>,
    evidence: EvidencePool,
    anchor: Option<TrustAnchor>,
    last_answer: LastAnswer,
}

impl Follower {
    /// Brings the application, the blocks and the state to the same height, and goes on there.
    pub fn open(
        mut app: Box<dyn Application>,
        store: Store,
        bls: Arc<dyn SignatureScheme>,
        genesis: &Genesis,
    ) -> Result<Self, NodeError> {
        let chain = synchronize(app.as_mut(), &store, bls.as_ref(), genesis)?;
        let mut evidence = EvidencePool::new(store.clone(), bls.clone(), chain.clone());
        evidence.follow_last_block().map_err(halt)?;
        Ok(Self {
            evidence,
            app,
            store,
            bls,
            chain,
            anchor: None,
            last_answer: None,
        })
    }

    /// Runs the blocks up to a trusted one without their witnesses.
    pub fn trusting(mut self, anchor: TrustAnchor) -> Result<Self, NodeError> {
        if anchor.height < self.chain.initial_height {
            return Err(halt(
                "the block to trust is before the first one of the chain",
            ));
        }
        if anchor.height <= self.chain.last_height {
            let meta = self.store.meta(anchor.height).map_err(halt)?;
            let known = meta.and_then(|meta| meta.block_id);
            if known.is_some_and(|known| known.hash != anchor.hash) {
                return Err(untrusted(&anchor));
            }
        }
        self.anchor = Some(anchor);
        Ok(self)
    }

    /// Whether to run the next block without its witnesses.
    fn omits_witnesses(&self) -> bool {
        self.anchor
            .as_ref()
            .is_some_and(|anchor| self.chain.next_height() <= anchor.height)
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

    /// Checks the next block and the commit for it, and has the application run it. The block
    /// needs its witnesses, encoded as the block commits to them, unless it has none. Gives the
    /// block.
    pub fn apply(
        &mut self,
        block: &[u8],
        commit: &[u8],
        witnesses: Option<&[u8]>,
    ) -> Result<Arc<Block>, ApplyError> {
        let parts = PartSet::from_bytes(block);
        let VerifiedBlock { block, commit } =
            self.chain.verify(self.bls.as_ref(), block, commit)?;
        // From consensus version 5 on the quorum judged it, and others may lack the keys for that.
        let judges_evidence = !self.chain.params.fixes_validators();
        if judges_evidence && !self.evidence.check(&block.evidence).map_err(halt)? {
            let missing = self.store.missing_headers().map_err(halt)?;
            let is_missing = |evidence| {
                missing
                    .as_ref()
                    .is_some_and(|missing| height_of(evidence) < missing.oldest)
            };
            if block.evidence.iter().any(is_missing) {
                return Err(ApplyError::NeedsHeaders);
            }
            return Err(ConsensusError::Refused("block", "its evidence is not good").into());
        }
        if let Some(anchor) = &self.anchor {
            if anchor.height == block.height() && anchor.hash != block.id.hash {
                return Err(untrusted(anchor).into());
            }
        }
        let mut witness_parts = None;
        let witnesses = match (&block.witnesses, witnesses) {
            (None, _) => Witnesses::None,
            _ if self.omits_witnesses() => Witnesses::Omitted,
            (Some(_), None) => return Err(ApplyError::NeedsWitnesses),
            (Some(header), Some(bytes)) => {
                let parts = PartSet::from_bytes(bytes);
                if parts.header() != header {
                    return Err(ApplyError::WrongWitnesses);
                }
                let read = block.read_witnesses(&parts, &self.chain.params);
                witness_parts = Some(parts);
                Witnesses::Held(read.map_err(|error| {
                    halt(format!("the validators decided on a bad block: {error}"))
                })?)
            }
        };
        let stored = Stored {
            block: Arc::new(block),
            commit,
            witnesses,
        };
        let next = run(
            self.app.as_mut(),
            &self.store,
            self.bls.as_ref(),
            &self.chain,
            &stored,
            &parts,
            witness_parts.as_ref(),
            &mut self.last_answer,
        )
        .map_err(NodeError)?;
        let next = next.ok_or(ConsensusError::Refused(
            "commit",
            "its extensions are not those of the block",
        ))?;
        self.chain = Arc::new(next);
        self.evidence
            .follow(self.chain.clone(), &stored.block.evidence)
            .map_err(halt)?;
        Ok(stored.block)
    }

    /// Gives the application back, for a node that takes part from here on.
    pub fn into_app(self) -> Box<dyn Application> {
        self.app
    }
}
