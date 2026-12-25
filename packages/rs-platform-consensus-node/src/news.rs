//! What a node tells subscribers about itself besides its blocks.

use std::sync::Arc;

use platform_consensus::machine::Output;
use platform_consensus::proto::types::DuplicateVoteEvidence;
use platform_consensus::BlockSeed;
use tokio::sync::broadcast;

/// The news that wait for the slowest subscriber.
const MAX_NEWS: usize = 1024;

/// Something that happened in a node.
#[derive(Debug, Clone)]
pub enum News {
    /// What the state machine did in a step.
    Step(Arc<Vec<Output>>),
    /// New evidence proved to be good.
    Evidence(Arc<DuplicateVoteEvidence>),
    /// The seed of a block is known.
    BlockSeed {
        /// The seed.
        seed: Arc<BlockSeed>,
        /// The quorum that signed it.
        quorum_hash: [u8; 32],
    },
    /// The node began or ended fetching blocks.
    BlockSync {
        /// Whether it ended.
        is_complete: bool,
        /// The last height the node has.
        height: i64,
    },
    /// The node began or ended to look for a state to start from.
    StateSync {
        /// Whether it ended.
        is_complete: bool,
        /// The height of the state, or the chain's first one.
        height: i64,
    },
}

/// Tells the subscribers there are.
#[derive(Clone)]
pub(crate) struct Newsroom(broadcast::Sender<News>);

impl Default for Newsroom {
    fn default() -> Self {
        Self(broadcast::channel(MAX_NEWS).0)
    }
}

impl Newsroom {
    pub(crate) fn subscribe(&self) -> broadcast::Receiver<News> {
        self.0.subscribe()
    }

    pub(crate) fn tell(&self, news: News) {
        // Nobody may be there to hear it.
        let _ = self.0.send(news);
    }

    pub(crate) fn tell_of_evidence(&self, evidence: Vec<DuplicateVoteEvidence>) {
        for piece in evidence {
            self.tell(News::Evidence(Arc::new(piece)));
        }
    }
}
