//! A chain fork for a host's store to follow, and the plan the host asks for.
//!
//! The host reads and writes rows. What becomes of each row is decided by
//! [`ChainForkPlanner`], for every host and the SQLite store alike.

use std::collections::BTreeSet;
use std::slice;

use dashcore::{OutPoint, Txid};
use platform_wallet::changeset::{
    ChainForkPlan, ChainForkPlanner, ChainTruncation, PersistenceErrorKind,
    PlatformWalletPersistence, ReplacedTransaction, SpenderTransaction, StoredLock, StoredSpender,
};

use crate::check_ptr;
use crate::core_wallet_types::OutPointFFI;
use crate::error::{PlatformWalletFFIResult, PlatformWalletFFIResultCode};
use crate::manager::host_persister;
use crate::persistence::{
    PersistenceCallbacks, PersistenceCallbacksExtension, PersistenceCapabilitiesFFI,
    PLATFORM_WALLET_PERSIST_RC_CONSTRAINT, PLATFORM_WALLET_PERSIST_RC_TRANSIENT,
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

/// A stored transaction that may spend a restored coin, whichever wallet it
/// is of.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct StoredSpenderFFI {
    pub txid: [u8; 32],
    /// Whether the host stores it in a block, at `block_height`.
    pub has_block: bool,
    pub block_height: u32,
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
        fork.add_spender(&StoredSpender {
            txid: Txid::from_byte_array(row.txid),
            block_height: row.has_block.then_some(row.block_height),
            lock: StoredLock {
                recorded: row.has_instant_lock,
                by_asset_lock: row.funds_locked_asset_lock,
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
