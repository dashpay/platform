//! A chain fork for a host's store to follow, and the plan the host asks for.
//!
//! The host reads and writes rows. What becomes of each row is decided by
//! [`ChainForkPlanner`], for every host and the SQLite store alike.

use std::collections::BTreeSet;
use std::slice;

use dashcore::{OutPoint, Txid};
use platform_wallet::changeset::{
    shared_row_keeps_block, ChainForkPlan, ChainForkPlanner, ChainTruncation, PersistenceErrorKind,
    PlatformWalletPersistence, ReplacedTransaction, SharedTransaction, SpenderTransaction,
    StoredContext, StoredLock, StoredSpender, SweepWinner,
};

use crate::check_ptr;
use crate::core_wallet_types::OutPointFFI;
use crate::error::{PlatformWalletFFIResult, PlatformWalletFFIResultCode};
use crate::manager::host_persister;
use crate::persistence::{
    PersistenceCallbacks, PersistenceCallbacksExtension, PersistenceCapabilitiesFFI,
    PLATFORM_WALLET_PERSIST_RC_CONSTRAINT, PLATFORM_WALLET_PERSIST_RC_TRANSIENT,
    TX_CONTEXT_RAW_INSTANT_SEND, TX_CONTEXT_RAW_IN_BLOCK, TX_CONTEXT_RAW_IN_CHAIN_LOCKED_BLOCK,
    TX_CONTEXT_RAW_MEMPOOL,
};
use crate::types::IdentifierArray;

/// What a host needs of a fork to read its rows, delivered through
/// `PersistenceCallbacksExtension::on_persist_chain_truncation_fn`.
///
/// The struct crosses by bare pointer, so its layout is frozen. The list
/// pointer is null when its count is zero, and does not outlive the call.
#[repr(C)]
pub struct ChainTruncationFFI {
    /// The last block the fork keeps.
    pub height: u32,
    /// Coins the wallet holds again. The host needs to read spenders only for
    /// these, and none when there are none.
    pub restored_outpoints: *const OutPointFFI,
    pub restored_outpoints_count: usize,
}

/// A transaction of the wallet the host stores above the fork.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ReplacedTransactionFFI {
    pub txid: [u8; 32],
    /// The host stores an InstantSend lock of it, or a mark of one.
    pub has_instant_lock: bool,
    /// It funds a stored asset lock that is InstantSend-locked or later.
    pub funds_locked_asset_lock: bool,
}

/// What a stored transaction says to one wallet.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedTransactionContextFFI {
    /// 0=mempool, 1=InstantSend, 2=in a block, 3=in a chain-locked block.
    pub context: u32,
    /// The stored block is one the wallet can believe.
    pub in_block: bool,
    /// What the transaction spends is gone for good.
    pub settled: bool,
}

impl From<StoredContext> for SharedTransactionContextFFI {
    fn from(context: StoredContext) -> Self {
        Self {
            context: match context {
                StoredContext::Mempool => TX_CONTEXT_RAW_MEMPOOL,
                StoredContext::InstantSend => TX_CONTEXT_RAW_INSTANT_SEND,
                StoredContext::InBlock => TX_CONTEXT_RAW_IN_BLOCK,
                StoredContext::InChainLockedBlock => TX_CONTEXT_RAW_IN_CHAIN_LOCKED_BLOCK,
            },
            in_block: context.is_in_block(),
            settled: context.is_settled(),
        }
    }
}

/// The context a host stores as `raw`. One this build does not know counts as
/// InstantSend: it is no evidence of a block, and it frees no coin.
fn stored_context(raw: u32) -> StoredContext {
    match raw {
        TX_CONTEXT_RAW_MEMPOOL => StoredContext::Mempool,
        TX_CONTEXT_RAW_IN_BLOCK => StoredContext::InBlock,
        TX_CONTEXT_RAW_IN_CHAIN_LOCKED_BLOCK => StoredContext::InChainLockedBlock,
        _ => StoredContext::InstantSend,
    }
}

/// What a transaction a host stores once for all its wallets says to one of
/// them ([`SharedTransaction::context_for_wallet`]).
///
/// The host asks before it takes the stored block for evidence: a chain fork
/// can have taken that block from this wallet while the row keeps it for
/// another.
///
/// The answer is for judging a block or a spend. A host that hands the record
/// itself back (`on_get_core_tx_record_fn`) reports a row outside every block
/// as it is stored: Rust answers a locked record with a miss.
///
/// - `stored_context`: the raw context on the row. One this build does not
///   know counts as InstantSend, so it shows no block and frees no coin.
/// - `wallet_has_part`: the row holds the wallet's own record, or a coin the
///   wallet created. A coin linked as spent is no part where another wallet's
///   record can set that link.
/// - the lock facts: as in [`ReplacedTransactionFFI`].
///
/// Takes no wallet lock, so a persistence callback can call it.
#[no_mangle]
pub extern "C" fn platform_wallet_shared_transaction_context(
    stored_context: u32,
    wallet_has_part: bool,
    has_instant_lock: bool,
    funds_locked_asset_lock: bool,
) -> SharedTransactionContextFFI {
    SharedTransaction {
        context: self::stored_context(stored_context),
        has_part: wallet_has_part,
        lock: StoredLock {
            recorded: has_instant_lock,
            by_asset_lock: funds_locked_asset_lock,
        },
    }
    .context_for_wallet()
    .into()
}

/// Whether an input of a sweep's loser is gone for one wallet
/// ([`SweepWinner::settles`], which has the table).
///
/// A host that keeps several wallets asks it for every wallet that has a coin
/// or a claim on an input of a loser. When the answer is no, the wallet's coin
/// gets no spent mark and no hold, and its claim stays a claim. The host keeps
/// what that wallet knew of the loser until the wallet sweeps it itself.
///
/// - `own_sweep`: the wallet made this sweep.
/// - `winner_is_mined`: the batch has a `winner_mined_height`.
/// - `took_coin`: the batch does not list the input in `released_outpoints`.
///   True for a stored hold, which only a coin the winner took gets.
/// - `has_row`, `stored_context`, `wallet_has_part`: the winner's row, as for
///   [`platform_wallet_shared_transaction_context`]. A missing one permits
///   nothing.
/// - the lock facts: as in [`ReplacedTransactionFFI`].
///
/// Takes no wallet lock, so a persistence callback can call it.
#[no_mangle]
pub extern "C" fn platform_wallet_sweep_winner_settles(
    own_sweep: bool,
    winner_is_mined: bool,
    took_coin: bool,
    has_row: bool,
    stored_context: u32,
    wallet_has_part: bool,
    has_instant_lock: bool,
    funds_locked_asset_lock: bool,
) -> bool {
    SweepWinner {
        row: has_row.then(|| self::stored_context(stored_context)),
        has_part: wallet_has_part,
        lock: StoredLock {
            recorded: has_instant_lock,
            by_asset_lock: funds_locked_asset_lock,
        },
        mined: winner_is_mined,
        took_coin,
    }
    .settles(own_sweep)
}

/// Whether a stored claim on a coin counts for the coin's wallet when the coin
/// arrives ([`SharedTransaction::claim_counts`]). The facts are those of the
/// transaction that makes the claim, as for
/// [`platform_wallet_shared_transaction_context`]. A sweep's hold is asked for
/// with [`platform_wallet_sweep_winner_settles`] instead.
///
/// Takes no wallet lock, so a persistence callback can call it.
#[no_mangle]
pub extern "C" fn platform_wallet_shared_transaction_claim_counts(
    own_claim: bool,
    stored_context: u32,
    wallet_has_part: bool,
    has_instant_lock: bool,
    funds_locked_asset_lock: bool,
) -> bool {
    SharedTransaction {
        context: self::stored_context(stored_context),
        has_part: wallet_has_part,
        lock: StoredLock {
            recorded: has_instant_lock,
            by_asset_lock: funds_locked_asset_lock,
        },
    }
    .claim_counts(own_claim)
}

/// Whether a shared row keeps its block after a fork at `fork_height` took one
/// wallet's part out of it, while others still have theirs
/// ([`shared_row_keeps_block`]).
///
/// `others_synced_height` is the highest sync height the host stores for one
/// of the others, 0 when it stores none. When the block goes, the row takes
/// the context [`platform_wallet_shared_transaction_context`] gives for a
/// wallet without a part. A store that marks a coin spent by its spender's
/// block also takes that mark back from the other wallets' coins the row
/// spends, unless the row is still settled.
///
/// Takes no wallet lock, so a persistence callback can call it.
#[no_mangle]
pub extern "C" fn platform_wallet_shared_transaction_keeps_block(
    stored_context: u32,
    block_height: u32,
    fork_height: u32,
    others_synced_height: u32,
) -> bool {
    shared_row_keeps_block(
        self::stored_context(stored_context),
        block_height,
        fork_height,
        others_synced_height,
    )
}

/// A stored transaction that may spend a restored coin, whichever wallet it
/// is of. The host states what its row says; whether that settles a spend for
/// the forking wallet is decided here.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct StoredSpenderFFI {
    pub txid: [u8; 32],
    /// The raw context on the row, as for
    /// [`platform_wallet_shared_transaction_context`].
    pub context: u32,
    /// The height on the row, 0 outside a block.
    pub block_height: u32,
    /// The forking wallet has a part in it, as for
    /// [`platform_wallet_shared_transaction_context`].
    pub wallet_has_part: bool,
    /// As in [`ReplacedTransactionFFI`].
    pub has_instant_lock: bool,
    /// As in [`ReplacedTransactionFFI`].
    pub funds_locked_asset_lock: bool,
    /// Restored coins the host itself links to it as their spender. Null at
    /// count 0.
    pub linked_coins: *const OutPointFFI,
    pub linked_coins_count: usize,
    /// Its consensus bytes as stored. Null at length 0, when the host has
    /// none.
    pub tx_bytes: *const u8,
    pub tx_bytes_len: usize,
}

/// What the host writes to follow a fork. Each list pointer is null at count
/// 0. The lists belong to the planner and are valid until the slot returns.
#[repr(C)]
#[derive(Debug)]
pub struct ChainForkPlanFFI {
    /// Transactions that go, with every coin they created. The ones the wallet
    /// named are among them whether or not the host stores them.
    pub removed_txids: *const [u8; 32],
    pub removed_txids_count: usize,
    /// Transactions that stay, as unconfirmed and InstantSend-locked.
    pub unconfirmed_txids: *const [u8; 32],
    pub unconfirmed_txids_count: usize,
    /// Coins that become unspent. No other coin does.
    pub unspent_outpoints: *const OutPointFFI,
    pub unspent_outpoints_count: usize,
}

impl ChainForkPlanFFI {
    fn empty() -> Self {
        Self {
            removed_txids: std::ptr::null(),
            removed_txids_count: 0,
            unconfirmed_txids: std::ptr::null(),
            unconfirmed_txids_count: 0,
            unspent_outpoints: std::ptr::null(),
            unspent_outpoints_count: 0,
        }
    }
}

/// One fork on its way through a host. Opaque to the host, which passes it to
/// [`platform_wallet_plan_chain_fork`] and nowhere else.
pub struct ChainForkPlannerFFI {
    truncation: ChainTruncation,
    restored_outpoints: Vec<OutPointFFI>,
    planned: Option<Planned>,
}

struct Planned {
    plan: ChainForkPlan,
    /// The plan as the host reads it.
    removed: Vec<[u8; 32]>,
    unconfirmed: Vec<[u8; 32]>,
    unspent: Vec<OutPointFFI>,
}

impl ChainForkPlannerFFI {
    pub(crate) fn new(truncation: &ChainTruncation) -> Self {
        Self {
            truncation: truncation.clone(),
            restored_outpoints: truncation
                .restored_outpoints
                .iter()
                .map(OutPointFFI::from)
                .collect(),
            planned: None,
        }
    }

    /// The fork as the host reads it. Borrows from `self`.
    pub(crate) fn truncation(&self) -> ChainTruncationFFI {
        let (restored_outpoints, restored_outpoints_count) = list(&self.restored_outpoints);
        ChainTruncationFFI {
            height: self.truncation.height,
            restored_outpoints,
            restored_outpoints_count,
        }
    }

    pub(crate) fn is_planned(&self) -> bool {
        self.planned.is_some()
    }

    /// The plan the host was given, if it asked for one.
    pub(crate) fn into_plan(self) -> Option<ChainForkPlan> {
        self.planned.map(|planned| planned.plan)
    }
}

fn list<T>(items: &[T]) -> (*const T, usize) {
    if items.is_empty() {
        (std::ptr::null(), 0)
    } else {
        (items.as_ptr(), items.len())
    }
}

/// The host's `count` items at `ptr`, or `None` when it counts items at a null
/// pointer.
///
/// # Safety
/// `ptr` is null or holds `count` readable items for `'a`.
unsafe fn items<'a, T>(ptr: *const T, count: usize) -> Option<&'a [T]> {
    match (ptr.is_null(), count) {
        (_, 0) => Some(&[]),
        (true, _) => None,
        (false, _) => Some(slice::from_raw_parts(ptr, count)),
    }
}

fn null_list(name: &str) -> PlatformWalletFFIResult {
    PlatformWalletFFIResult::err(
        PlatformWalletFFIResultCode::ErrorNullPointer,
        format!("{name} is null with a count above zero"),
    )
}

/// Work out what a host does with its rows to follow a fork.
///
/// The host calls it from inside `on_persist_chain_truncation_fn`, exactly
/// once, with the `planner` it was handed, and does what `out_plan` says
/// before it returns from the slot. A second call for one fork is refused.
///
/// - `replaced`: every transaction of the wallet the host stores above the
///   fork's height.
/// - `spenders`: every transaction the host stores, when the fork has
///   `restored_outpoints`, and none when it has none. Which of them still
///   spend such a coin is not for the host to say.
///
/// A host that stores nothing of the wallet, because it was deleted, passes no
/// rows and still asks: the plan then holds what the wallet named.
///
/// Takes no wallet lock, so the slot's ban on calls into the wallet manager
/// does not cover it.
///
/// # Safety
/// `planner` is the one the running slot was handed. `replaced` and `spenders`
/// hold their counts of rows, whose own pointers are readable, for the call.
/// `out_plan` is writable.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_plan_chain_fork(
    planner: *mut ChainForkPlannerFFI,
    replaced: *const ReplacedTransactionFFI,
    replaced_count: usize,
    spenders: *const StoredSpenderFFI,
    spenders_count: usize,
    out_plan: *mut ChainForkPlanFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_plan);
    out_plan.write(ChainForkPlanFFI::empty());
    check_ptr!(planner);
    let planner = &mut *planner;
    if planner.planned.is_some() {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "this fork is planned already",
        );
    }
    let Some(replaced) = items(replaced, replaced_count) else {
        return null_list("replaced");
    };
    let Some(spenders) = items(spenders, spenders_count) else {
        return null_list("spenders");
    };

    let mut fork = ChainForkPlanner::new(
        &planner.truncation,
        replaced.iter().map(|row| ReplacedTransaction {
            txid: Txid::from_byte_array(row.txid),
            lock: StoredLock {
                recorded: row.has_instant_lock,
                by_asset_lock: row.funds_locked_asset_lock,
            },
        }),
    );
    for row in spenders {
        let Some(linked_coins) = items(row.linked_coins, row.linked_coins_count) else {
            return null_list("linked_coins");
        };
        let Some(tx_bytes) = items(row.tx_bytes, row.tx_bytes_len) else {
            return null_list("tx_bytes");
        };
        let linked_coins: Vec<OutPoint> = linked_coins.iter().map(OutPoint::from).collect();
        let lock = StoredLock {
            recorded: row.has_instant_lock,
            by_asset_lock: row.funds_locked_asset_lock,
        };
        let context = SharedTransaction {
            context: stored_context(row.context),
            has_part: row.wallet_has_part,
            lock,
        }
        .context_for_wallet();
        fork.add_spender(&StoredSpender {
            txid: Txid::from_byte_array(row.txid),
            block_height: context.is_in_block().then_some(row.block_height),
            lock: StoredLock {
                recorded: lock.recorded || context == StoredContext::InstantSend,
                ..lock
            },
            linked_coins: &linked_coins,
            transaction: SpenderTransaction::Encoded(tx_bytes),
        });
    }

    let plan = fork.finish();
    let raw = |txids: &BTreeSet<Txid>| txids.iter().map(|txid| txid.to_byte_array()).collect();
    let planned = planner.planned.insert(Planned {
        removed: raw(&plan.removed),
        unconfirmed: raw(&plan.unconfirmed),
        unspent: plan.unspent.iter().map(OutPointFFI::from).collect(),
        plan,
    });
    let (removed_txids, removed_txids_count) = list(&planned.removed);
    let (unconfirmed_txids, unconfirmed_txids_count) = list(&planned.unconfirmed);
    let (unspent_outpoints, unspent_outpoints_count) = list(&planned.unspent);
    out_plan.write(ChainForkPlanFFI {
        removed_txids,
        removed_txids_count,
        unconfirmed_txids,
        unconfirmed_txids_count,
        unspent_outpoints,
        unspent_outpoints_count,
    });
    PlatformWalletFFIResult::ok()
}

/// Have a host's store follow a chain fork, as a wallet that runs on it does,
/// without a wallet. For the tests of a host's store: they reach its rows the
/// way Rust does, with the plan Rust makes.
///
/// Returns 0 when the round is stored, with the transactions that went in
/// `out_removed`, to be released with `platform_wallet_identifier_array_free`.
/// `out_follows` is false when the callbacks cannot follow forks, which
/// returns 0 as well. A failed round returns
/// `PLATFORM_WALLET_PERSIST_RC_TRANSIENT` or
/// `PLATFORM_WALLET_PERSIST_RC_CONSTRAINT` when it is classified so, and 1
/// otherwise.
///
/// `persistence` is consumed: its `release_fn` runs before this returns.
///
/// # Safety
/// The callback tables are as for
/// `platform_wallet_manager_create_with_persistence_extensions`. `wallet_id`
/// holds 32 readable bytes, each list its count of items, and the out pointers
/// are writable.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_test_host_chain_fork(
    persistence: *const PersistenceCallbacks,
    declared: *const PersistenceCapabilitiesFFI,
    extension: *const PersistenceCallbacksExtension,
    wallet_id: *const u8,
    height: u32,
    txids: *const [u8; 32],
    txids_count: usize,
    unconfirmed_txids: *const [u8; 32],
    unconfirmed_txids_count: usize,
    restored_outpoints: *const OutPointFFI,
    restored_outpoints_count: usize,
    out_follows: *mut bool,
    out_removed: *mut IdentifierArray,
) -> i32 {
    const FAILED: i32 = 1;
    if persistence.is_null()
        || declared.is_null()
        || extension.is_null()
        || wallet_id.is_null()
        || out_follows.is_null()
        || out_removed.is_null()
    {
        return FAILED;
    }
    out_follows.write(false);
    out_removed.write(IdentifierArray::empty());
    let persister = host_persister(std::ptr::read(persistence), &*declared, extension);
    let (Some(txids), Some(unconfirmed_txids), Some(restored_outpoints)) = (
        items(txids, txids_count),
        items(unconfirmed_txids, unconfirmed_txids_count),
        items(restored_outpoints, restored_outpoints_count),
    ) else {
        return FAILED;
    };
    let parse = |raw: &[[u8; 32]]| {
        raw.iter()
            .map(|txid| Txid::from_byte_array(*txid))
            .collect()
    };
    let truncation = ChainTruncation {
        height,
        txids: parse(txids),
        unconfirmed_txids: parse(unconfirmed_txids),
        restored_outpoints: restored_outpoints.iter().map(OutPoint::from).collect(),
    };
    match persister.store_chain_truncation(wallet_id.cast::<[u8; 32]>().read(), &truncation) {
        Ok(removed) => {
            out_follows.write(removed.is_some());
            out_removed.write(IdentifierArray::from_hashes(
                removed
                    .iter()
                    .flatten()
                    .map(|txid| txid.to_byte_array())
                    .collect(),
            ));
            0
        }
        Err(error) => match error.kind() {
            Some(PersistenceErrorKind::Transient) => PLATFORM_WALLET_PERSIST_RC_TRANSIENT,
            Some(PersistenceErrorKind::Constraint) => PLATFORM_WALLET_PERSIST_RC_CONSTRAINT,
            _ => FAILED,
        },
    }
}

#[cfg(test)]
mod tests;
