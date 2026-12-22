//! Runs the consensus engine as a node.
//!
//! [`Node`] joins the state machine with everything it needs: the application, the signing guard,
//! the stores, the transactions and a log of all inputs and answers. After a crash the log leads
//! it back to the state it was in. Everything outside is behind a trait, so the simulator runs
//! this same code with a disk that forgets and an application that dies at the worst time.

mod app;
mod database;
mod evidence;
mod files;
mod follower;
mod gossip;
mod host;
mod log;
mod node;
mod pool;
mod recovery;
mod store;

pub use app::{AppInfo, Application, Chain, Genesis};
pub use database::{Batch, Database, MemoryDatabase, Write};
pub use evidence::EvidencePool;
pub use files::FileLogs;
pub use follower::{ApplyError, Follower};
pub use gossip::{
    Fault, Gossip, GossipSettings, View, Wire, DATA_CHANNEL, STATE_CHANNEL, VOTE_CHANNEL,
    VOTE_SET_CHANNEL,
};
pub use host::Validator;
pub use log::{describe_log, LogStore, MemoryLogs};
pub use node::{Node, NodeError, Parts};
pub use pool::{MemoryPool, Transactions};
pub use store::{BlockMeta, Store};
