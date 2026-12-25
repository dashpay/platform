use std::collections::{BTreeSet, VecDeque};

use platform_consensus::machine::Witnessed;
use platform_consensus::proto::abci::ExecTxResult;
use platform_consensus::{witness_size, ConsensusParams};
use sha2::{Digest, Sha256};

/// The transactions that wait for a block.
pub trait Transactions: Send {
    /// Transactions for a block: no more than `max_bytes` in the size they take in the block, and
    /// no more than `max_gas`, unless that is negative, with witnesses that take no more than
    /// `max_witness_bytes`.
    fn take(&mut self, max_bytes: i64, max_gas: i64, max_witness_bytes: i64) -> Vec<Witnessed>;

    /// Forgets a transaction the application does not want.
    fn remove(&mut self, transaction: &[u8]);

    /// Forgets the transactions of a decided block.
    fn decided(&mut self, height: i64, transactions: &[Vec<u8>], results: &[ExecTxResult]);

    /// Forgets the transactions that an order holds, whose block is to run now.
    fn ordered(&mut self, height: i64, transactions: &[Vec<u8>]) {
        let _ = height;
        for transaction in transactions {
            self.remove(transaction);
        }
    }

    /// Takes back transactions of an order that their block left out. They are checked as if they
    /// were new.
    fn came_back(&mut self, _: Vec<Witnessed>) {}

    /// Follows the parameters that hold for the next block.
    fn follow_params(&mut self, _: &ConsensusParams) {}
}

/// Transactions in memory, in the order they came. It knows nothing of their gas, so a limit on
/// that does not hold.
#[derive(Debug, Default)]
pub struct MemoryPool {
    transactions: VecDeque<Witnessed>,
    known: BTreeSet<[u8; 32]>,
}

fn hash(transaction: &[u8]) -> [u8; 32] {
    Sha256::digest(transaction).into()
}

/// The bytes a transaction adds to an encoded block: itself, its length and a tag.
pub(crate) fn encoded_size(transaction: &[u8]) -> i64 {
    let length = transaction.len();
    (1 + prost::length_delimiter_len(length) + length) as i64
}

impl MemoryPool {
    /// Adds a transaction, unless it is there already.
    pub fn add(&mut self, offered: impl Into<Witnessed>) -> bool {
        let offered = offered.into();
        let is_new = self.known.insert(hash(&offered.transaction));
        if is_new {
            self.transactions.push_back(offered);
        }
        is_new
    }

    /// Whether no transaction waits.
    pub fn is_empty(&self) -> bool {
        self.transactions.is_empty()
    }
}

impl Transactions for MemoryPool {
    fn take(&mut self, max_bytes: i64, _: i64, max_witness_bytes: i64) -> Vec<Witnessed> {
        let (mut size, mut witnesses) = (0, 0);
        self.transactions
            .iter()
            .filter(|offered| max_witness_bytes > 0 || offered.witness.is_empty())
            .take_while(|offered| {
                size += encoded_size(&offered.transaction);
                witnesses += witness_size(&offered.witness);
                size <= max_bytes && (max_witness_bytes == 0 || witnesses <= max_witness_bytes)
            })
            .cloned()
            .collect()
    }

    fn remove(&mut self, transaction: &[u8]) {
        if self.known.remove(&hash(transaction)) {
            self.transactions
                .retain(|other| other.transaction != transaction);
        }
    }

    fn decided(&mut self, _: i64, transactions: &[Vec<u8>], _: &[ExecTxResult]) {
        for transaction in transactions {
            self.remove(transaction);
        }
    }
}
