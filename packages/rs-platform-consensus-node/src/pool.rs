use std::collections::{BTreeSet, VecDeque};

use platform_consensus::proto::abci::ExecTxResult;
use sha2::{Digest, Sha256};

/// The transactions that wait for a block.
pub trait Transactions: Send {
    /// Transactions for a block: no more than `max_bytes` in the size they take in the block, and
    /// no more than `max_gas`, unless that is negative.
    fn take(&mut self, max_bytes: i64, max_gas: i64) -> Vec<Vec<u8>>;

    /// Forgets a transaction the application does not want.
    fn remove(&mut self, transaction: &[u8]);

    /// Forgets the transactions of a decided block.
    fn decided(&mut self, height: i64, transactions: &[Vec<u8>], results: &[ExecTxResult]);
}

/// Transactions in memory, in the order they came. It knows nothing of their gas, so a limit on
/// that does not hold.
#[derive(Debug, Default)]
pub struct MemoryPool {
    transactions: VecDeque<Vec<u8>>,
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
    pub fn add(&mut self, transaction: Vec<u8>) -> bool {
        let is_new = self.known.insert(hash(&transaction));
        if is_new {
            self.transactions.push_back(transaction);
        }
        is_new
    }

    /// Whether no transaction waits.
    pub fn is_empty(&self) -> bool {
        self.transactions.is_empty()
    }
}

impl Transactions for MemoryPool {
    fn take(&mut self, max_bytes: i64, _: i64) -> Vec<Vec<u8>> {
        let mut size = 0;
        self.transactions
            .iter()
            .take_while(|transaction| {
                size += encoded_size(transaction);
                size <= max_bytes
            })
            .cloned()
            .collect()
    }

    fn remove(&mut self, transaction: &[u8]) {
        if self.known.remove(&hash(transaction)) {
            self.transactions.retain(|other| other != transaction);
        }
    }

    fn decided(&mut self, _: i64, transactions: &[Vec<u8>], _: &[ExecTxResult]) {
        for transaction in transactions {
            self.remove(transaction);
        }
    }
}
