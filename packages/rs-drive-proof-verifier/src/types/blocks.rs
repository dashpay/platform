//! Blocks of the Platform chain and the state transitions in them (`getBlocks`,
//! `getOwnerTransactionsInBlock`).

use dpp::state_transition::StateTransition;

/// The most blocks a node returns for one `getBlocks` request. A node refuses a request
/// for more, and a client spends no more work on one answer than this many blocks need.
pub const MAX_BLOCKS_PER_REQUEST: u32 = 10;

/// A state transition a block holds, with the result of its execution.
#[derive(Debug, Clone, PartialEq)]
pub struct BlockTransaction {
    /// The decoded transition. Split transactions omit the witness, so signature
    /// and proof fields can be empty or contain placeholders.
    pub state_transition: StateTransition,
    /// The SHA-256 of the original transaction bytes. Use this to identify the
    /// transaction since serializing the decoded transition loses the split envelope.
    pub hash: [u8; 32],
    /// 0 if it executed, otherwise the code of the error it paid for.
    pub code: u32,
    /// The data of its execution result.
    pub result_data: Vec<u8>,
    /// The gas of its execution result.
    pub gas_used: i64,
}

impl BlockTransaction {
    /// Whether it executed: its result code is 0. Any other code is an error it paid for.
    pub fn executed(&self) -> bool {
        self.code == 0
    }
}

/// The state transitions one owner has in a block, in block order.
///
/// When proved, every transition is in the block at `height`, with the result it is shown
/// with, and reports the requested owner as its own. The list is not proved complete: a
/// node can leave some of the owner's transitions out. To be sure of having them all, read
/// the whole block ([`Blocks`]).
#[derive(Debug, Clone, PartialEq)]
pub struct OwnerTransactionsInBlock {
    /// The height of the block.
    pub height: u64,
    /// The owner's state transitions.
    pub transactions: Vec<BlockTransaction>,
}

/// A block of the Platform chain with every state transition it holds, in block order.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    /// The block's height.
    pub height: u64,
    /// The block's hash.
    pub hash: [u8; 32],
    /// The block time, in milliseconds since the Unix epoch.
    pub time_ms: u64,
    /// The Core height the block is chain locked at.
    pub core_chain_locked_height: u32,
    /// The root of Platform's state after this block's transitions.
    pub app_hash: [u8; 32],
    /// The masternode that proposed the block.
    pub proposer_pro_tx_hash: [u8; 32],
    /// The block's state transitions, each with its result.
    pub transactions: Vec<BlockTransaction>,
}

/// Consecutive blocks from a start height.
///
/// When proved, each block is one a validator quorum committed at its height, with exactly
/// these state transitions and results. There can be fewer blocks than asked for, and
/// nothing proves that a block left off the end does not exist: the node's chain may end
/// there, or its answer was full. Ask from the height after the last block to continue.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Blocks(pub Vec<Block>);
