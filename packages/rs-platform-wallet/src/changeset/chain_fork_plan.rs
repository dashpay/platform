//! What a store does with its rows when a chain fork reaches it.
//!
//! Every store follows a fork by the same rule, whatever it is built on, so the rule is here and
//! takes facts: the store reads its rows, asks [`ChainForkPlanner`], and writes the answer.

use std::collections::BTreeSet;

use dashcore::consensus::encode::{deserialize, serialize};
use dashcore::{OutPoint, Transaction, Txid};

use crate::changeset::changeset::ChainTruncation;

/// What a store knows of a transaction's InstantSend lock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StoredLock {
    /// The store holds the lock, or a mark of it.
    pub recorded: bool,
    /// The transaction funds an asset lock that is InstantSend-locked or later. The wallet often
    /// never sees such a transaction itself, so this can be the only sign of its lock.
    pub by_asset_lock: bool,
}

impl StoredLock {
    pub(crate) fn is_known(self) -> bool {
        self.recorded || self.by_asset_lock
    }
}

/// A transaction of the wallet the store has in a block above the fork.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplacedTransaction {
    pub txid: Txid,
    pub lock: StoredLock,
}

/// The inputs of a [`StoredSpender`], as the store has them.
#[derive(Debug, Clone, Copy)]
pub enum SpenderTransaction<'a> {
    Decoded(&'a Transaction),
    /// Consensus bytes, which may be missing or damaged.
    Encoded(&'a [u8]),
}

/// A stored transaction that may spend a coin the wallet holds again.
#[derive(Debug, Clone, Copy)]
pub struct StoredSpender<'a> {
    pub txid: Txid,
    /// The height of the block the store has it in.
    pub block_height: Option<u32>,
    pub lock: StoredLock,
    /// Coins the store itself links to it as their spender. They count beside the inputs, which a
    /// store can lack.
    pub linked_coins: &'a [OutPoint],
    pub transaction: SpenderTransaction<'a>,
}

/// What a store does with its rows to follow a fork.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChainForkPlan {
    /// Transactions that go, with every coin they created. All the wallet named are here, stored or
    /// not.
    pub removed: BTreeSet<Txid>,
    /// Transactions above the fork that stay, as unconfirmed. They are mined again, so what they
    /// spent stays spent.
    pub unconfirmed: BTreeSet<Txid>,
    /// Coins that become unspent. No other coin does.
    pub unspent: BTreeSet<OutPoint>,
}

/// Works out a [`ChainForkPlan`] from what a store holds, without touching the store.
#[derive(Debug, Clone)]
pub struct ChainForkPlanner {
    height: u32,
    removed: BTreeSet<Txid>,
    unconfirmed: BTreeSet<Txid>,
    unspent: BTreeSet<OutPoint>,
}

impl ChainForkPlanner {
    /// `replaced` is every transaction the store has above the fork for the wallet.
    ///
    /// The wallet's own word comes first: one it dropped goes even if the store knows its lock,
    /// because the wallet has taken back the coins it spent. One the wallet does not name, as after
    /// a restart, stays when the store knows its lock: it is mined again.
    pub fn new(
        truncation: &ChainTruncation,
        replaced: impl IntoIterator<Item = ReplacedTransaction>,
    ) -> Self {
        let mut removed: BTreeSet<Txid> = truncation.txids.iter().copied().collect();
        let kept: BTreeSet<Txid> = truncation.unconfirmed_txids.iter().copied().collect();
        let mut unconfirmed = BTreeSet::new();
        for ReplacedTransaction { txid, lock } in replaced {
            if removed.contains(&txid) {
                continue;
            }
            if lock.is_known() || kept.contains(&txid) {
                unconfirmed.insert(txid);
            } else {
                removed.insert(txid);
            }
        }
        // An output of a transaction that goes is no coin any more.
        let unspent = truncation
            .restored_outpoints
            .iter()
            .filter(|coin| !removed.contains(&coin.txid))
            .copied()
            .collect();
        Self {
            height: truncation.height,
            removed,
            unconfirmed,
            unspent,
        }
    }

    /// Whether `txid` goes.
    pub fn removes(&self, txid: &Txid) -> bool {
        self.removed.contains(txid)
    }

    /// Whether a stored spender can still change the plan. When not, the store need not read any.
    pub fn needs_spenders(&self) -> bool {
        !self.unspent.is_empty()
    }

    /// Take out the coins `spender` still spends. The wallet can have forgotten a settled spender,
    /// the store has not, and a coin it consumed must not come back.
    pub fn add_spender(&mut self, spender: &StoredSpender<'_>) {
        if !self.needs_spenders() || !self.is_settled(spender) {
            return;
        }
        for coin in spender.linked_coins {
            self.unspent.remove(coin);
        }
        match spender.transaction {
            SpenderTransaction::Decoded(transaction) => self.keep_inputs_spent(transaction),
            SpenderTransaction::Encoded(bytes) => match deserialize::<Transaction>(bytes) {
                Ok(transaction) => self.keep_inputs_spent(&transaction),
                // Damaged bytes still show which coins they name. Only those stay spent, or one bad
                // row would hold back every coin.
                Err(_) => self.unspent.retain(|coin| {
                    let coin = serialize(coin);
                    !bytes.windows(coin.len()).any(|window| window == coin)
                }),
            },
        }
    }

    pub fn finish(self) -> ChainForkPlan {
        ChainForkPlan {
            removed: self.removed,
            unconfirmed: self.unconfirmed,
            unspent: self.unspent,
        }
    }

    fn keep_inputs_spent(&mut self, transaction: &Transaction) {
        for input in &transaction.input {
            self.unspent.remove(&input.previous_output);
        }
    }

    /// Whether what `spender` spends is gone for good. An unlocked transaction outside every block
    /// can be dead for long, and a block above the fork confirms nothing any more.
    fn is_settled(&self, spender: &StoredSpender<'_>) -> bool {
        !self.removes(&spender.txid)
            && (self.unconfirmed.contains(&spender.txid)
                || spender.lock.is_known()
                || spender
                    .block_height
                    .is_some_and(|height| height <= self.height))
    }
}

#[cfg(test)]
mod tests;
