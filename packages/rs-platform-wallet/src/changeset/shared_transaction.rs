//! What a stored transaction says to one of the wallets that share its row.
//!
//! A store can keep one row per transaction for all its wallets, while each wallet follows a chain
//! fork in a write of its own. Until the last has, the row's block is gone for some and not yet for
//! others. The rules are here, for every such store, and take facts the store reads off its rows.

use crate::changeset::chain_fork_plan::StoredLock;

/// How far a transaction got, as a store records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StoredContext {
    Mempool,
    InstantSend,
    InBlock,
    InChainLockedBlock,
}

impl StoredContext {
    pub fn is_in_block(self) -> bool {
        self >= Self::InBlock
    }

    /// Whether what the transaction spends is gone for good. An unlocked transaction outside every
    /// block can be dead for long.
    pub fn is_settled(self) -> bool {
        self >= Self::InstantSend
    }
}

/// A stored transaction as one wallet finds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedTransaction {
    pub context: StoredContext,
    /// The store has it from the wallet itself: the wallet's own record of it, or a coin it
    /// created there. A spend link is none, where another wallet's record can set it.
    pub has_part: bool,
    pub lock: StoredLock,
}

impl SharedTransaction {
    /// The context the transaction has for the wallet.
    ///
    /// A fork takes the wallet's part away, and the wallet gets one back only with a new record,
    /// which replaces the block too. So a block says something to the wallets with a part alone. A
    /// lock says the same to every wallet, and so does a chain-locked block, which no fork
    /// replaces.
    pub fn context_for_wallet(self) -> StoredContext {
        match self.context {
            StoredContext::InChainLockedBlock => self.context,
            StoredContext::InBlock if self.has_part => self.context,
            StoredContext::InstantSend => self.context,
            _ if self.lock.is_known() => StoredContext::InstantSend,
            _ => StoredContext::Mempool,
        }
    }

    /// Whether a claim on a coin, made by this transaction, counts for the wallet when the coin
    /// arrives. A claim of the wallet's own always does. Another wallet's does unless it stands on
    /// a block that says nothing to this one.
    pub fn claim_counts(self, own_claim: bool) -> bool {
        own_claim || !self.context.is_in_block() || self.context_for_wallet().is_settled()
    }
}

/// The transaction that beat the losers of a sweep, as one wallet finds it, asked about one input
/// of a loser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SweepWinner {
    /// The context on its row, if the store has one.
    pub row: Option<StoredContext>,
    /// As in [`SharedTransaction::has_part`].
    pub has_part: bool,
    pub lock: StoredLock,
    /// The sweep names a block for it. Without one it is InstantSend-locked: nothing else sweeps.
    pub mined: bool,
    /// It took this input. False when the sweep lists the input as released.
    pub took_coin: bool,
}

impl SweepWinner {
    /// Whether the input is gone for the wallet. `own_sweep`: the wallet swept the losers itself.
    /// What that sweep releases is the store's to free.
    ///
    /// A sweep speaks for the wallet that made it. For any other only a fact that is true for all
    /// counts, or a block that wallet has recorded:
    ///
    /// | the winner                                  | the sweeping wallet | another wallet |
    /// |---------------------------------------------|---------------------|----------------|
    /// | InstantSend-locked, or a lock is known      | gone                | gone           |
    /// | in a chain-locked block                     | gone                | gone           |
    /// | in a block the other wallet recorded too    | gone                | gone           |
    /// | in a block it did not record                | gone                | not yet        |
    /// | mined, with no row                          | gone                | not yet        |
    /// | any, but it did not take this coin          | its release decides | not yet        |
    ///
    /// The winner is no reason to hold a coin it left. Nor is that coin free for the other wallet,
    /// which can know another spender. Only its own round tells.
    ///
    /// A missing row is no permission. A winner that pays none of the wallets has none, and its
    /// block can still be ahead of the other wallet, or be replaced before that wallet gets there.
    /// Nor will that wallet record the winner later: once it recorded the loser, a winner that
    /// only spends its coin is nothing to it but the reason for its own sweep. So what it needs to
    /// understand that sweep has to stay in the store until then.
    pub fn settles(self, own_sweep: bool) -> bool {
        own_sweep || self.took_coin && self.is_settled_for_wallet()
    }

    fn is_settled_for_wallet(self) -> bool {
        !self.mined
            || self.lock.is_known()
            || self.row.is_some_and(|context| {
                SharedTransaction {
                    context,
                    has_part: self.has_part,
                    lock: self.lock,
                }
                .context_for_wallet()
                .is_settled()
            })
    }
}

/// Whether a row keeps its block once a fork at `fork_height` took one wallet's part out of it and
/// others still have theirs.
///
/// `others_synced_height` is the highest sync height stored for one of the others, 0 when none is.
/// Above the fork, that wallet has yet to follow and finds the transaction by its block. At or
/// below it no fork is coming for them, and a block left on the row would confirm the transaction
/// to them for good.
pub fn shared_row_keeps_block(
    context: StoredContext,
    block_height: u32,
    fork_height: u32,
    others_synced_height: u32,
) -> bool {
    context == StoredContext::InChainLockedBlock
        || block_height <= fork_height
        || others_synced_height > fork_height
}

#[cfg(test)]
mod tests {
    use super::*;
    use StoredContext::{InBlock, InChainLockedBlock, InstantSend, Mempool};

    #[test]
    fn should_give_each_wallet_the_context_it_can_believe() {
        // The stored context, and what it is with a part, without one, and without one but locked.
        for (stored, with_part, without, locked) in [
            (Mempool, Mempool, Mempool, InstantSend),
            (InstantSend, InstantSend, InstantSend, InstantSend),
            (InBlock, InBlock, Mempool, InstantSend),
            (
                InChainLockedBlock,
                InChainLockedBlock,
                InChainLockedBlock,
                InChainLockedBlock,
            ),
        ] {
            let context = |has_part, lock| {
                SharedTransaction {
                    context: stored,
                    has_part,
                    lock,
                }
                .context_for_wallet()
            };
            let unknown = StoredLock::default();
            assert_eq!(context(true, unknown), with_part, "{stored:?}");
            assert_eq!(context(false, unknown), without, "{stored:?}");
            for lock in [
                StoredLock {
                    recorded: true,
                    ..unknown
                },
                StoredLock {
                    by_asset_lock: true,
                    ..unknown
                },
            ] {
                assert_eq!(context(false, lock), locked, "{stored:?} {lock:?}");
                // A lock never hides a block the wallet can believe.
                assert_eq!(
                    context(true, lock),
                    with_part.max(InstantSend),
                    "{stored:?}"
                );
            }
        }
    }

    #[test]
    fn should_let_a_mined_winner_settle_only_for_a_wallet_that_knows_its_block() {
        let unlocked = StoredLock::default();
        let locked = StoredLock {
            recorded: true,
            ..unlocked
        };
        // The row's context, the other wallet's part in it, a lock, mined, and the other's answer.
        for (row, has_part, lock, mined, settles) in [
            (None, false, unlocked, false, true),
            (None, false, unlocked, true, false),
            (None, false, locked, true, true),
            (Some(Mempool), false, unlocked, true, false),
            (Some(InstantSend), false, unlocked, true, true),
            (Some(InBlock), false, unlocked, true, false),
            (Some(InBlock), false, locked, true, true),
            (Some(InBlock), false, unlocked, false, true),
            (Some(InBlock), true, unlocked, true, true),
            (Some(InChainLockedBlock), false, unlocked, true, true),
        ] {
            let winner = SweepWinner {
                row,
                has_part,
                lock,
                mined,
                took_coin: true,
            };
            assert_eq!(winner.settles(false), settles, "{winner:?}");
            assert!(winner.settles(true), "{winner:?}");
            let left_it = SweepWinner {
                took_coin: false,
                ..winner
            };
            assert!(!left_it.settles(false), "{left_it:?}");
            assert!(left_it.settles(true), "{left_it:?}");
        }
    }

    #[test]
    fn should_not_count_another_wallets_claim_on_a_block_only_that_one_knows() {
        for (context, has_part, recorded, counts) in [
            (Mempool, false, false, true),
            (InstantSend, false, false, true),
            (InBlock, false, false, false),
            (InBlock, false, true, true),
            (InBlock, true, false, true),
            (InChainLockedBlock, false, false, true),
        ] {
            let spender = SharedTransaction {
                context,
                has_part,
                lock: StoredLock {
                    recorded,
                    by_asset_lock: false,
                },
            };
            assert_eq!(spender.claim_counts(false), counts, "{spender:?}");
            assert!(spender.claim_counts(true), "{spender:?}");
        }
    }

    #[test]
    fn should_call_a_locked_or_mined_transaction_settled() {
        let facts = [Mempool, InstantSend, InBlock, InChainLockedBlock]
            .map(|context| (context.is_settled(), context.is_in_block()));
        assert_eq!(
            facts,
            [(false, false), (true, false), (true, true), (true, true)]
        );
    }

    #[test]
    fn should_keep_a_replaced_block_only_for_a_wallet_a_fork_is_coming_for() {
        for (context, block, others, keeps) in [
            (InBlock, 101, 101, true),
            (InBlock, 101, 100, false),
            (InBlock, 101, 0, false),
            (InBlock, 100, 0, true),
            (InChainLockedBlock, 101, 0, true),
            (Mempool, 0, 0, true),
        ] {
            assert_eq!(
                shared_row_keeps_block(context, block, 100, others),
                keeps,
                "{context:?} at {block}, others at {others}"
            );
        }
    }
}
