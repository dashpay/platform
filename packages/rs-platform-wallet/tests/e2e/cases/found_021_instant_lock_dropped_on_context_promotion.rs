//! Found-021 — `TransactionRecord::update_context` silently drops the
//! `InstantLock` when a transaction is promoted from `InstantSend` to `InBlock`.
//!
//! **Spec**: `tests/e2e/TEST_SPEC.md` (§ Found bugs → Found-021).
//! **Upstream defect site**: `key-wallet/src/managed_account/transaction_record.rs:220-222`
//! at rust-dashcore `aca0202` (`TransactionRecord::update_context`: `self.context = context;`).
//! **Tracking issue**: dashpay/rust-dashcore#763.
//! **Pinned status**: RED-BY-DESIGN — pure unit test; pins upstream bug until fix lands.
//! `#[ignore]`d as a known failure so the default run stays green; run it
//! with `--ignored`.
//!
//! ## Scope
//!
//! The pin covers key-wallet's in-memory `TransactionRecord` only. Since
//! dashpay/platform#5393, platform-wallet's own persistence path keeps the
//! lock: on `TransactionInstantLocked` it re-emits the locked record and
//! carries the lock in `CoreChangeSet::instant_locks_for_non_final_records`,
//! so a persister stores it independently of the record's later context.
//!
//! ## Bug shape
//!
//! `update_context` is a naive replacement:
//!
//! ```text
//! pub fn update_context(&mut self, context: TransactionContext) {
//!     self.context = context;
//! }
//! ```
//!
//! When a transaction is first seen with `TransactionContext::InstantSend(lock)`
//! and later promoted with `TransactionContext::InBlock(info)`, the IS-lock is
//! unconditionally overwritten. Any downstream consumer that reads the record
//! after block confirmation to use the lock as proof material (e.g. to construct
//! an `InstantAssetLockProof`) finds no lock.
//!
//! ## Related amplifier
//!
//! The production transition `InBlock(info)` → `InChainLockedBlock(info)` lives at
//! `key-wallet/src/managed_account/managed_core_keys_account.rs:129-139`. By the
//! time a record reaches that path, the IS-lock is already gone — it was dropped
//! at the prior IS → InBlock hop pinned by this test. Two compounding lossy hops
//! to chain-lock proof, both caused by `update_context`'s naive replace.
//!
//! ## What this test pins
//!
//! The merging invariant:
//!
//!   * A `TransactionRecord` first updated with `InstantSend(lock)` carries that
//!     lock in `record.context`.
//!   * A subsequent `update_context(InBlock(info))` call MUST NOT silently discard
//!     the lock. After promotion the record EITHER (a) has a dedicated `instant_lock`
//!     field that still holds the original lock, OR (b) its `context` is a merged
//!     variant (`InBlockWithInstantLock { info, lock }`) that preserves both.
//!   * The promotion must still record the block: `record.context.block_info()`
//!     equals the promoted `BlockInfo`, so a no-op `update_context` cannot pass.
//!   * Today's buggy behaviour: `record.context` is exactly `InBlock(info)` with
//!     no lock accessible — the IS-lock is gone.
//!
//! The test reconstructs the exact call sequence production code uses:
//! two `update_context` calls in order, then inspects the record. No SPV
//! harness or network connection is required.
//!
//! ## Test lifecycle
//!
//! **Today (bug present)**: the block assertion passes and the lock assertion
//! fires — `record.context` is `InBlock(info)` with no lock accessible. This
//! is the bug-pin's success condition (red).
//!
//! **After upstream fix**: `update_context` merges context on IS → InBlock
//! promotion. Either a new `instant_lock` field on `TransactionRecord` persists
//! the lock independently, or a new `TransactionContext::InBlockWithInstantLock`
//! variant carries both. This test must be updated alongside the fix to assert
//! the lock is recoverable.
//!
//! ## Why no SPV harness
//!
//! Constructing a BLS-signed, quorum-validated `InstantLock` for injection
//! through the real SPV pipeline requires a live masternode quorum — that is an
//! e2e infrastructure dependency orthogonal to the defect. The bug lives
//! entirely in `update_context`'s naive field assignment, which this test drives
//! directly through the public `TransactionRecord` API.

use key_wallet::account::{
    AccountType, StandardAccountType, TransactionDirection, TransactionRecord,
};
use key_wallet::dashcore::blockdata::transaction::Transaction;
use key_wallet::dashcore::ephemerealdata::instant_lock::InstantLock;
use key_wallet::dashcore::hashes::Hash;
use key_wallet::dashcore::BlockHash;
use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};
use key_wallet::ChildIndex;

/// Build a minimal, structurally valid (non-special) `Transaction` for use as a
/// fixture. Real on-chain shape is irrelevant to this bug pin.
fn dummy_tx() -> Transaction {
    Transaction {
        version: 2,
        lock_time: 0,
        input: vec![],
        output: vec![],
        special_transaction_payload: None,
    }
}

/// Build a `TransactionRecord` in the `InstantSend` context — analogous to
/// the wallet's first observation of an asset-lock tx after IS-lock receipt.
fn record_with_instant_send(lock: InstantLock) -> TransactionRecord {
    TransactionRecord::new(
        dummy_tx(),
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
        TransactionContext::InstantSend(lock),
        TransactionType::AssetLock,
        TransactionDirection::Outgoing,
        vec![],
        vec![],
        -100_000, // net outgoing amount in duffs
    )
}

/// The `InstantLock` the record still carries, if any. Today only
/// `InstantSend(lock)` holds one; the upstream fix must extend this to the
/// field or merged variant it introduces.
fn retained_instant_lock(record: &TransactionRecord) -> Option<&InstantLock> {
    match &record.context {
        TransactionContext::InstantSend(lock) => Some(lock),
        _ => None,
    }
}

/// A lock distinguishable from `InstantLock::default()`, so retaining some
/// other lock cannot satisfy the pin.
fn distinct_lock() -> InstantLock {
    InstantLock {
        txid: dummy_tx().txid(),
        ..InstantLock::default()
    }
}

/// Bug-pin for Found-021.
///
/// **RED today**: after `update_context(InBlock(..))` the IS-lock is silently
/// dropped — `retained_instant_lock` returns `None`.
///
/// **GREEN after fix**: `update_context` records the block and retains the
/// original lock; `retained_instant_lock` must be extended to the new field
/// or variant alongside the fix.
#[test]
#[ignore = "known failure: pins upstream key-wallet defect dashpay/rust-dashcore#763; run with --ignored"]
fn found_021_instant_lock_dropped_on_context_promotion() {
    // ── 1. Construct a synthetic InstantLock ────────────────────────────
    //
    // Structurally valid for this pin; BLS signature verification is not
    // exercised here.
    let lock = distinct_lock();

    // ── 2. Build a record in InstantSend state ──────────────────────────
    let mut record = record_with_instant_send(lock.clone());

    // Pre-condition: record must start in InstantSend state.
    assert_eq!(
        retained_instant_lock(&record),
        Some(&lock),
        "pre-condition: record.context must be InstantSend after construction"
    );

    // ── 3. Promote to InBlock — the operation that drops the lock ───────
    //
    // This is the call sequence the wallet's sync path uses when a block
    // confirmation event arrives for an already-IS-locked transaction.
    let block_info = BlockInfo::new(
        100_000,                // height
        BlockHash::all_zeros(), // block_hash (synthetic)
        1_700_000_000,          // timestamp
    );
    record.update_context(TransactionContext::InBlock(block_info));

    // ── 4. The promotion must apply the block AND keep the original lock ─
    //
    // The block assertion holds today; it fails if `update_context`
    // regresses to a no-op. The lock assertion FAILS today (bug present).
    assert_eq!(
        record.context.block_info(),
        Some(&block_info),
        "update_context(InBlock(..)) must record the block confirmation; context is {:?}",
        record.context
    );
    assert_eq!(
        retained_instant_lock(&record),
        Some(&lock),
        "Found-021 (RED-by-design): InstantLock was silently dropped on InBlock promotion. \
         record.context after update_context(InBlock(..)) is {:?} — the IS-lock is gone. \
         update_context at key-wallet/src/managed_account/transaction_record.rs \
         does `self.context = context;` unconditionally, overwriting the InstantSend(lock). \
         Fix: merge context on IS→InBlock: retain the lock in a dedicated field or a \
         new InBlockWithInstantLock variant. \
         See TEST_SPEC.md Found-021.",
        record.context
    );
}
