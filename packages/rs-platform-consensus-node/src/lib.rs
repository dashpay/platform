//! Runs the consensus engine as a node.
//!
//! [`Node`] joins the state machine with everything it needs: the application, the signing guard,
//! the stores, the transactions and a log of all inputs and answers. After a crash the log leads
//! it back to the state it was in. Everything outside is behind a trait, so the simulator runs
//! this same code with a disk that forgets and an application that dies at the worst time.

mod ahead;
mod app;
mod archive;
mod block_seed;
mod database;
mod deaths;
mod engine;
mod evidence;
mod files;
mod follower;
mod genesis;
mod gossip;
mod host;
mod inbox;
mod log;
mod mempool;
mod neighbours;
mod news;
mod node;
mod orders;
mod pair;
mod past;
mod pool;
mod recovery;
#[cfg(feature = "rocksdb")]
mod rocks;
mod runner;
mod runs;
mod runtime;
mod seed;
mod services;
mod space;
mod statesync;
mod store;
mod sync;
mod workers;

pub use ahead::{
    adopt_order, completed_mark, learn_keys, order_genesis, order_start, ready_input, AnyOrder,
    Choice, CompletedChain, Earlier, OrderError, OrderRules, OrderStart, OrderedChain, Orderer,
    OtherChain, Picked, RanOrder,
};
pub use app::{AppInfo, Application, Built, Chain, Genesis};
pub use archive::{
    NoSnapshots, SnapshotSource, CHUNK_CHANNEL, LIGHT_BLOCK_CHANNEL, PARAMS_CHANNEL,
    SNAPSHOT_CHANNEL,
};
pub use block_seed::{OpenSeedGuard, SeedGuard, SEED_WINDOW};
pub use database::{Batch, Database, MemoryDatabase, Write};
pub use deaths::Deaths;
pub use evidence::{CommittedEvidence, EvidencePool, Verdict};
pub use files::FileLogs;
pub use follower::{ApplyError, Follower, TrustAnchor};
pub use gossip::{
    Fault, Gossip, GossipSettings, PeerRound, View, Wire, DATA_CHANNEL, STATE_CHANNEL,
    VOTE_CHANNEL, VOTE_SET_CHANNEL,
};
pub use host::Validator;
pub use log::{describe_log, read_log, write_log, LogStore, Logged, MemoryLogs};
pub use mempool::{Admission, Checker, Dropped, Mempool, MempoolSettings, Party, WitnessError};
pub use news::News;
pub use node::{Node, NodeError, Parts};
pub use pair::{OrderPlaces, OrderValidator};
pub use past::{Digests, Past, PastBlock};
pub use pool::{MemoryPool, Transactions};
#[cfg(feature = "rocksdb")]
pub use rocks::RocksDatabase;
pub use runner::{Control, Order as RunOrder, Runner};
pub use runtime::{start, NodeHandle, PeerReport, RuntimeParts};
pub use seed::run_seed;
pub use services::{
    SubmitError, TransactionGate, ADDRESS_CHANNEL, EVIDENCE_CHANNEL, TRANSACTION_CHANNEL,
};
pub use space::{Candidate, Space};
pub use statesync::{QuorumSource, StateSyncSettings};
pub use store::{BlockMeta, KeptTransactions, Store, WitnessBases};
pub use sync::{BlockSync, FetchedBlock, SyncState, SyncWire, BLOCK_CHANNEL};
