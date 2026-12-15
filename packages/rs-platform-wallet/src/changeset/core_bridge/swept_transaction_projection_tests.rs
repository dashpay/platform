//! Coverage for the one subtractive arm of [`build_core_changeset`].
//!
//! A sweep carries txids and no records, so it has to survive the
//! `is_empty_no_records` filter on the strength of the txids alone —
//! that filter is what decides whether the persister is called at all,
//! and a sweep that never reaches it leaves the dead rows on disk.

use super::*;
use dashcore::{BlockHash, Txid};
use key_wallet::bip32::ChildIndex;
use key_wallet::transaction_checking::BlockInfo;
use key_wallet::WalletCoreBalance;
use key_wallet_manager::WalletManager;

const WALLET_ID: WalletId = [7u8; 32];

fn test_manager() -> Arc<RwLock<WalletManager<PlatformWalletInfo>>> {
    Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
        dashcore::Network::Testnet,
    )))
}

fn txid(byte: u8) -> Txid {
    Txid::from_byte_array([byte; 32])
}

fn outpoint(byte: u8, vout: u32) -> OutPoint {
    OutPoint {
        txid: txid(byte),
        vout,
    }
}

/// A minimal record for `txid` — only its identity matters here, since
/// the merge keys reinstatement on the txid alone.
fn record_for(txid: Txid) -> TransactionRecord {
    let tx = dashcore::Transaction {
        version: 2,
        lock_time: 0,
        input: vec![],
        output: vec![],
        special_transaction_payload: None,
    };
    let mut record = TransactionRecord::new(
        tx,
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: key_wallet::account::StandardAccountType::BIP44Account,
        },
        TransactionContext::Mempool,
        key_wallet::transaction_checking::transaction_router::TransactionType::Standard,
        key_wallet::managed_account::transaction_record::TransactionDirection::Outgoing,
        Vec::new(),
        Vec::new(),
        0,
    );
    record.txid = txid;
    record
}

/// Mined height every block-context sweep event in these tests carries.
const WINNER_HEIGHT: u32 = 700;

fn swept(txids: Vec<Txid>) -> WalletEvent {
    swept_releasing(txids, vec![])
}

fn swept_releasing(txids: Vec<Txid>, released_outpoints: Vec<OutPoint>) -> WalletEvent {
    WalletEvent::TransactionsSwept {
        wallet_id: WALLET_ID,
        txids,
        superseded_by: txid(0xff),
        winner_block: Some(BlockInfo::new(WINNER_HEIGHT, BlockHash::all_zeros(), 0)),
        released_outpoints,
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
    }
}

/// Pins the gap tracked in #5380: a truncation reaches the bridge but
/// produces no persistable change, least of all a sweep (it has no
/// winning transaction) or a height (heights only move up on merge).
#[tokio::test]
async fn should_persist_nothing_for_a_chain_truncation() {
    let event = WalletEvent::ChainTruncated {
        wallet_id: WALLET_ID,
        height: WINNER_HEIGHT,
        txids: vec![txid(1)],
        unconfirmed_txids: vec![txid(2)],
        restored_outpoints: Vec::new(),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
    };

    let cs = build_core_changeset(&test_manager(), &event).await;

    assert!(cs.is_empty(), "a truncation is not mirrored yet");
}

#[tokio::test]
async fn sweep_names_the_dead_transactions_and_nothing_else() {
    let cs = build_core_changeset(&test_manager(), &swept(vec![txid(1), txid(2)])).await;

    assert_eq!(
        cs.sweeps,
        vec![SweepBatch {
            txids: vec![txid(1), txid(2)],
            superseded_by: txid(0xff),
            winner_mined_height: Some(WINNER_HEIGHT),
            released_outpoints: vec![],
        }]
    );
    // A wallet-relevant winner claims the inputs through its own
    // record; this arm must not invent UTXO deltas of its own.
    assert!(cs.records.is_empty(), "a sweep carries no records");
    assert!(cs.spent_utxos.is_empty(), "a sweep spends nothing");
    assert!(cs.new_utxos.is_empty(), "a sweep creates nothing");
}

/// An IS-locked winner's sweep carries `winner_mined_height: None`
/// through to the batch untouched. Every persister keys the lifetime of
/// a held-but-unfunded placeholder on this field — a bridge that
/// fabricated a height here would hand the placeholder a finality
/// horizon the winner does not have, and one that dropped the `Some`
/// leg would make block-context holds uncollectible.
#[tokio::test]
async fn sweep_carries_the_winners_finality_context_verbatim() {
    let event = WalletEvent::TransactionsSwept {
        wallet_id: WALLET_ID,
        txids: vec![txid(1)],
        superseded_by: txid(0xff),
        winner_block: None,
        released_outpoints: vec![],
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
    };
    let cs = build_core_changeset(&test_manager(), &event).await;
    assert_eq!(
        cs.sweeps[0].winner_mined_height, None,
        "an unmined IS-locked winner must cross the bridge with no mined height"
    );
}

#[tokio::test]
async fn sweep_reaches_the_persister() {
    let cs = build_core_changeset(&test_manager(), &swept(vec![txid(1)])).await;

    assert!(
        !cs.is_empty_no_records(),
        "a sweep-only round must not be filtered out as empty — that \
             filter decides whether the persister is called at all"
    );
    assert!(!Merge::is_empty(&cs));
}

/// The released set is what a persister acts on, so it has to survive
/// the projection intact — it cannot be recovered from the txids, since
/// the transaction that took the remaining inputs may never appear here.
#[tokio::test]
async fn sweep_carries_the_outpoints_it_released() {
    let cs = build_core_changeset(
        &test_manager(),
        &swept_releasing(vec![txid(1)], vec![outpoint(9, 1)]),
    )
    .await;

    assert_eq!(cs.sweeps[0].released_outpoints, vec![outpoint(9, 1)]);
}

/// An ordinary resend frees nothing: the winner took every input the
/// removed transaction named.
#[tokio::test]
async fn a_sweep_that_freed_nothing_releases_nothing() {
    let cs = build_core_changeset(&test_manager(), &swept(vec![txid(1)])).await;

    assert!(cs.sweeps[0].released_outpoints.is_empty());
}

/// Merging keeps every sweep as its own batch, in arrival order.
///
/// Folding them would lose the only thing that makes a later sweep able
/// to correct an earlier one — see the ordering test below, which is the
/// case that actually breaks.
#[tokio::test]
async fn merged_sweeps_stay_separate_and_ordered() {
    let mut cs = build_core_changeset(&test_manager(), &swept(vec![txid(1), txid(2)])).await;
    let second = build_core_changeset(&test_manager(), &swept(vec![txid(3)])).await;

    cs.merge(second);

    assert_eq!(cs.sweeps.len(), 2);
    assert_eq!(cs.sweeps[0].txids, vec![txid(1), txid(2)]);
    assert_eq!(cs.sweeps[1].txids, vec![txid(3)]);
}

/// A record arriving after a sweep of the same transaction reinstates
/// it. Every persister writes records before replaying sweeps, so a
/// buffered sweep would otherwise delete a row the wallet has since
/// brought back.
///
/// Reachable through IS-lock precedence: an unconfirmed transaction is
/// swept when an IS-locked conflict arrives, then returns chainlocked
/// and sweeps that conflict in turn — leaving one round holding both
/// removals plus the reinstating record.
#[tokio::test]
async fn a_record_arriving_after_its_sweep_survives_the_round() {
    let reinstated = txid(1);

    let mut cs = build_core_changeset(
        &test_manager(),
        &swept_releasing(vec![reinstated], vec![outpoint(9, 1)]),
    )
    .await;
    assert_eq!(
        cs.sweeps.len(),
        1,
        "sanity: the sweep is there to begin with"
    );

    // The wallet records it again, which is the newer fact.
    let mut later = CoreChangeSet::default();
    later.records.push(record_for(reinstated));
    cs.merge(later);

    assert!(
        cs.sweeps.is_empty(),
        "the sweep must not delete a transaction the wallet brought back"
    );
    assert_eq!(cs.records.len(), 1);
}

/// Only the reinstated transaction leaves the batch; anything else it
/// removed still goes — and so does everything that batch freed.
///
/// `released_outpoints` is the aggregate for every loser in the batch, so
/// dropping it would discard coins freed by the losers still going. The
/// entries belonging to the reinstated transaction do no harm: every
/// backend either scopes its release to the remaining losers' own inputs
/// or withholds an outpoint a surviving record claims, and the
/// reinstating record is exactly such a claim.
#[tokio::test]
async fn a_reinstated_record_only_rescues_its_own_transaction() {
    let reinstated = txid(1);
    let still_dead = txid(2);
    let freed_by_the_survivor = outpoint(9, 2);

    let mut cs = build_core_changeset(
        &test_manager(),
        &swept_releasing(vec![reinstated, still_dead], vec![freed_by_the_survivor]),
    )
    .await;
    let mut later = CoreChangeSet::default();
    later.records.push(record_for(reinstated));
    cs.merge(later);

    assert_eq!(cs.sweeps.len(), 1);
    assert_eq!(cs.sweeps[0].txids, vec![still_dead]);
    assert_eq!(
        cs.sweeps[0].released_outpoints,
        vec![freed_by_the_survivor],
        "a coin the still-swept loser freed must survive the reinstatement"
    );
}

/// A release is only true of the wallet the sweep that made it saw. A
/// later sweep can remove the transaction that re-spent the freed coin
/// while keeping the coin spent, because its own winner took it — and
/// that answer has to win, since it is the later one.
///
/// Unioning the release sets loses exactly this: the earlier "B is free"
/// outlives the later "B is spent", and every backend then persists a
/// coin the chain consumed as spendable.
#[tokio::test]
async fn a_later_sweep_that_keeps_a_coin_spent_outlives_an_earlier_release() {
    let freed = outpoint(9, 1);

    let mut cs = build_core_changeset(
        &test_manager(),
        &swept_releasing(vec![txid(1)], vec![freed]),
    )
    .await;
    // The second sweep removes the transaction that took `freed` and
    // releases nothing: its own winner consumed that coin.
    let second =
        build_core_changeset(&test_manager(), &swept_releasing(vec![txid(2)], vec![])).await;

    cs.merge(second);

    assert_eq!(
        cs.sweeps.len(),
        2,
        "the two answers must stay distinguishable"
    );
    assert_eq!(cs.sweeps[0].released_outpoints, vec![freed]);
    assert!(
        cs.sweeps[1].released_outpoints.is_empty(),
        "the later sweep kept the coin spent, and applying it after the \
             first is what makes that stick"
    );
}
