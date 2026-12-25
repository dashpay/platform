//! What a pass stands each balance on, and what it hands back for the next pass.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use async_trait::async_trait;
use dpp::balances::credits::{BlockAwareCreditOperation, CreditOperation};
use drive::grovedb::{Element, GroveTrunkQueryResult, MerkProofNode};

use super::trunk_branch_sync::KeyLeafTracker;
use super::{
    apply_block_changes, finish_pass, needs_full_scan, note_addresses_seen_used,
    note_addresses_the_scan_was_not_asked_for, place_pending_addresses,
    recent_cursor_reaching_back_to, record_scan_outcome, seed_base_balances, AddressFunds,
    AddressIndex, AddressProvider, AddressSyncConfig, AddressSyncContext, AddressSyncResult,
    BalanceOp, PlatformAddress,
};

type Key = (u32, PlatformAddress);
type Result = AddressSyncResult<u32, PlatformAddress>;

/// The address a test names `index`: a `P2pkh` address (a 21 byte key in the address tree)
/// for an even index and a `P2pqkh` one (33 bytes) for an odd one, so every test of this
/// file that names more than one address runs over keys of both lengths.
fn address(index: u32) -> PlatformAddress {
    if index.is_multiple_of(2) {
        let mut hash = [0u8; 20];
        hash[..4].copy_from_slice(&index.to_be_bytes());
        PlatformAddress::P2pkh(hash)
    } else {
        let mut hash = [0u8; 32];
        hash[..4].copy_from_slice(&index.to_be_bytes());
        PlatformAddress::P2pqkh(hash)
    }
}

fn key(index: u32) -> Key {
    (index, address(index))
}

fn funds(balance: u64, as_of_height: u64) -> AddressFunds {
    AddressFunds {
        nonce: 0,
        balance,
        as_of_height,
    }
}

/// A provider with the given pending addresses, balances and cursors. A found address makes
/// it derive the ones `derives_on_find` lists for it; nothing else of a pass is kept.
#[derive(Default)]
struct Provider {
    pending: Vec<u32>,
    balances: Vec<(u32, AddressFunds)>,
    sync_height: u64,
    recent_block: u64,
    derives_on_find: BTreeMap<u32, Vec<u32>>,
}

#[async_trait]
impl AddressProvider for Provider {
    type Tag = u32;
    type Address = PlatformAddress;

    fn gap_limit(&self) -> AddressIndex {
        0
    }

    fn pending_addresses(&self) -> impl Iterator<Item = Key> + '_ {
        self.pending.iter().map(|index| key(*index))
    }

    async fn on_address_found(&mut self, tag: u32, _: &PlatformAddress, _: AddressFunds) {
        for derived in self.derives_on_find.remove(&tag).unwrap_or_default() {
            if !self.pending.contains(&derived) {
                self.pending.push(derived);
            }
        }
    }

    async fn on_address_absent(&mut self, _: u32, _: &PlatformAddress) {}

    fn current_balances(&self) -> impl Iterator<Item = (u32, PlatformAddress, AddressFunds)> + '_ {
        self.balances
            .iter()
            .map(|(index, funds)| (*index, address(*index), *funds))
    }

    fn last_sync_height(&self) -> u64 {
        self.sync_height
    }

    fn last_known_recent_block_height(&self) -> u64 {
        self.recent_block
    }
}

fn lookup(provider: &Provider) -> HashMap<Vec<u8>, Key> {
    provider
        .pending_addresses()
        .map(|(tag, address)| (address.to_bytes(), (tag, address)))
        .collect()
}

/// Applies `op` at `height` to the addresses `indexes`, as one block of the catch-up.
async fn apply(
    provider: &mut Provider,
    key_to_tag: &HashMap<Vec<u8>, Key>,
    result: &mut Result,
    height: u64,
    indexes: &[u32],
    op: BalanceOp<'_>,
) {
    let changes: Vec<(PlatformAddress, BalanceOp<'_>)> =
        indexes.iter().map(|index| (address(*index), op)).collect();
    let mut pending_unknown = Vec::new();
    apply_block_changes(
        key_to_tag,
        changes.iter().map(|(address, op)| (address, *op)),
        height,
        provider,
        result,
        &mut pending_unknown,
    )
    .await;
}

#[test]
fn should_scan_when_asked_to_whatever_the_timestamp_says() {
    let now = 1_000_000;
    let recent = Some(now - 10);
    let config = AddressSyncConfig::default();
    assert!(!needs_full_scan(&config, recent, now));
    assert!(needs_full_scan(&config, None, now));
    assert!(needs_full_scan(
        &config,
        Some(now - config.full_rescan_after_time_s),
        now
    ));

    let forced = AddressSyncConfig {
        force_full_scan: true,
        ..AddressSyncConfig::default()
    };
    assert!(needs_full_scan(&forced, recent, now));
}

/// A scan resolves an address by finding it or by proving it absent. An address it was asked
/// for and resolved neither way is reported, and the pass hands back no timestamp, so the
/// caller's next pass scans again. An address the provider only handed a balance in for was
/// not asked of the scan.
#[test]
fn should_report_the_addresses_a_scan_left_unresolved_and_ask_for_another_scan() {
    let provider = Provider {
        pending: vec![1, 2, 3],
        balances: vec![(9, funds(40, 80))],
        sync_height: 81,
        ..Provider::default()
    };
    let mut result = Result::new();
    result.checkpoint_height = 100;
    result.new_sync_height = 120;
    result.new_sync_timestamp = 1_700_000_000;
    result.found.insert(key(1), funds(50, 100));
    result.absent.insert(key(2));

    record_scan_outcome(&mut result, provider.pending_addresses());
    assert!(result.scanned);
    assert_eq!(result.unresolved, BTreeSet::from([key(3)]));
    finish_pass(&mut result);
    assert_eq!(result.new_sync_timestamp, 0);
    assert_eq!(result.new_sync_height, 120);

    // A scan that resolved everything keeps its timestamp.
    let mut complete = Result::new();
    complete.new_sync_timestamp = 1_700_000_000;
    complete.found.insert(key(1), funds(50, 100));
    complete.absent.insert(key(2));
    complete.absent.insert(key(3));
    record_scan_outcome(&mut complete, provider.pending_addresses());
    assert!(complete.unresolved.is_empty());
    finish_pass(&mut complete);
    assert_eq!(complete.new_sync_timestamp, 1_700_000_000);
}

/// The balances of a scan include the checkpoint's own block. A pass whose catch-up found
/// nothing newer resumes after that block, not at it: a caller that keeps no height per
/// balance would otherwise have the block's changes applied again.
#[test]
fn should_resume_after_the_checkpoint_block_of_a_scan() {
    let mut scanned = Result::new();
    scanned.scanned = true;
    scanned.checkpoint_height = 100;
    scanned.new_sync_height = 100;
    finish_pass(&mut scanned);
    assert_eq!(scanned.new_sync_height, 101);

    // A catch-up that went further stands.
    scanned.new_sync_height = 140;
    finish_pass(&mut scanned);
    assert_eq!(scanned.new_sync_height, 140);

    // A pass that did not scan resumes where its catch-up ended.
    let mut incremental = Result::new();
    incremental.new_sync_height = 100;
    finish_pass(&mut incremental);
    assert_eq!(incremental.new_sync_height, 100);
}

/// The whole case for a caller that keeps no height per balance. A scan at checkpoint 100
/// reads 50 credits, which include a payment of 7 in block 100 itself, and its catch-up finds
/// nothing newer (or cannot run). The caller hands the 50 back with the height the pass gave
/// it. The next pass takes that balance as current through block 100, so when the node hands
/// block 100 out again the payment is not added a second time.
#[tokio::test]
async fn should_not_count_the_checkpoint_block_twice_for_a_caller_without_heights() {
    let mut first = Result::new();
    first.scanned = true;
    first.checkpoint_height = 100;
    first.found.insert(key(1), funds(50, 100));
    // The catch-up applied nothing: the pass would resume at the checkpoint.
    first.new_sync_height = 100;
    finish_pass(&mut first);

    let mut provider = Provider {
        pending: vec![1],
        balances: vec![(1, funds(50, 0))],
        sync_height: first.new_sync_height,
        ..Provider::default()
    };
    let key_to_tag = lookup(&provider);
    let mut second = Result::new();
    seed_base_balances(&mut second, &key_to_tag, &provider);
    let payment_in_the_checkpoint_block = CreditOperation::AddToCredits(7);
    apply(
        &mut provider,
        &key_to_tag,
        &mut second,
        100,
        &[1],
        BalanceOp::Recent(&payment_in_the_checkpoint_block),
    )
    .await;

    assert_eq!(second.found.get(&key(1)).map(|held| held.balance), Some(50));
}

/// A balance handed in without a height is current up to the block before the provider's
/// sync height, which can be the next block to fetch. A balance with a height keeps it.
#[test]
fn should_take_a_balance_without_a_height_as_current_up_to_the_providers_sync_height() {
    let provider = Provider {
        pending: vec![1, 2],
        balances: vec![(1, funds(500, 0)), (2, funds(70, 40))],
        sync_height: 101,
        ..Provider::default()
    };
    let mut result = Result::new();
    seed_base_balances(&mut result, &lookup(&provider), &provider);
    assert_eq!(result.found.get(&key(1)), Some(&funds(500, 100)));
    assert_eq!(result.found.get(&key(2)), Some(&funds(70, 40)));

    // A provider that never synced has no height to go by.
    let never_synced = Provider {
        pending: vec![1],
        balances: vec![(1, funds(500, 0))],
        ..Provider::default()
    };
    let mut result = Result::new();
    seed_base_balances(&mut result, &lookup(&never_synced), &never_synced);
    assert_eq!(result.found.get(&key(1)), Some(&funds(500, 0)));
}

/// The provider's recent cursor is used when it is not above where the catch-up starts. A
/// scan's checkpoint lags the chain's tip, so the cursor of an earlier pass can lie above
/// it; the catch-up then starts at the checkpoint itself.
#[test]
fn should_use_the_recent_cursor_only_when_it_reaches_back_to_the_start() {
    // An incremental pass: the cursor is at or below the provider's sync height.
    assert_eq!(recent_cursor_reaching_back_to(101, 100), 100);
    assert_eq!(recent_cursor_reaching_back_to(101, 0), 0);
    // A scan at checkpoint 100.
    assert_eq!(recent_cursor_reaching_back_to(100, 105), 0);
    assert_eq!(recent_cursor_reaching_back_to(100, 100), 100);
    assert_eq!(recent_cursor_reaching_back_to(100, 80), 80);
}

/// The case end to end: a scan reads an address at checkpoint 100, the previous pass left
/// the recent cursor at 105, and the address was paid in block 103. A recent query after 105
/// does not return block 103, and the compacted query has nothing for a block that is still
/// recent, so the payment was applied by neither. Starting at the checkpoint, the node hands
/// block 103 out and the payment is counted, once.
#[tokio::test]
async fn should_count_a_payment_between_the_checkpoint_and_the_recent_cursor() {
    let mut provider = Provider {
        pending: vec![1],
        balances: vec![(1, funds(50, 99))],
        sync_height: 106,
        recent_block: 105,
        ..Provider::default()
    };
    let key_to_tag = lookup(&provider);
    let mut result = Result::new();
    result.checkpoint_height = 100;
    result.found.insert(key(1), funds(50, 100));
    record_scan_outcome(&mut result, provider.pending_addresses());
    seed_base_balances(&mut result, &key_to_tag, &provider);

    let start_height = result.checkpoint_height;
    assert_eq!(
        recent_cursor_reaching_back_to(start_height, provider.recent_block),
        0,
        "the recent query starts at the checkpoint, not after the cursor"
    );

    // What a node returns for a recent query from the checkpoint on: every recent block
    // from 100, the one at 103 among them. With the cursor at 105 it would return the
    // blocks after 105 only.
    let payment = CreditOperation::AddToCredits(7);
    let later_payment = CreditOperation::AddToCredits(1);
    for (height, op) in [(103, &payment), (107, &later_payment)] {
        assert!(height >= start_height, "the node hands this block out");
        apply(
            &mut provider,
            &key_to_tag,
            &mut result,
            height,
            &[1],
            BalanceOp::Recent(op),
        )
        .await;
    }

    assert_eq!(result.found.get(&key(1)), Some(&funds(58, 107)));
}

/// An address the scan left unresolved gets no balance from the pass: not from a later
/// credit alone, which says how the balance moved and not what it was, and not the one the
/// provider handed in, which nothing proves is still right. The caller keeps what it had.
#[tokio::test]
async fn should_give_an_address_the_scan_left_unresolved_no_balance() {
    let mut provider = Provider {
        pending: vec![1, 2, 3],
        balances: vec![(2, funds(100, 90)), (3, funds(8, 90))],
        sync_height: 91,
        ..Provider::default()
    };
    let key_to_tag = lookup(&provider);
    let mut result = Result::new();
    result.checkpoint_height = 100;
    result.found.insert(key(3), funds(9, 100));
    record_scan_outcome(&mut result, provider.pending_addresses());
    seed_base_balances(&mut result, &key_to_tag, &provider);
    assert_eq!(result.unresolved, BTreeSet::from([key(1), key(2)]));
    assert_eq!(
        result.found.get(&key(2)),
        None,
        "the provider's balance is not echoed"
    );

    let credit = CreditOperation::AddToCredits(5);
    apply(
        &mut provider,
        &key_to_tag,
        &mut result,
        105,
        &[1, 2, 3],
        BalanceOp::Recent(&credit),
    )
    .await;

    assert_eq!(result.found.get(&key(1)), None);
    assert_eq!(result.found.get(&key(2)), None);
    assert_eq!(result.found.get(&key(3)), Some(&funds(14, 105)));
    assert!(!result.absent.contains(&key(1)) && !result.absent.contains(&key(2)));
}

/// On a pass that scanned, an address the provider comes by only after the scan was not
/// asked of it. It is reported as unresolved, so the next pass scans for it.
#[test]
fn should_report_an_address_the_provider_derived_after_the_scan() {
    let mut provider = Provider {
        pending: vec![1, 2],
        ..Provider::default()
    };
    let key_to_tag = lookup(&provider);
    let mut result = Result::new();
    result.found.insert(key(1), funds(5, 100));
    result.absent.insert(key(2));
    record_scan_outcome(&mut result, provider.pending_addresses());
    assert!(result.unresolved.is_empty());

    provider.pending.push(3);
    note_addresses_the_scan_was_not_asked_for(&mut result, &key_to_tag, &provider);
    assert_eq!(result.unresolved, BTreeSet::from([key(3)]));
}

/// Finding an address can make the provider derive further ones. The scan places those too,
/// also when the trunk answers for every address and no branch is ever asked for: here the
/// find of 1 exposes 2, whose find exposes 3, which the trunk proves absent.
#[tokio::test]
async fn should_place_the_addresses_a_find_exposes_in_the_same_scan() {
    let funded = |balance: i64| Element::ItemWithSumItem(vec![0, 0, 0, 0], balance, None);
    let trunk = GroveTrunkQueryResult {
        elements: BTreeMap::from([
            (address(1).to_bytes(), funded(50)),
            (address(2).to_bytes(), funded(7)),
        ]),
        leaf_keys: BTreeMap::new(),
        chunk_depths: vec![],
        max_tree_depth: 1,
        tree: MerkProofNode::Hash([0; 32]).into(),
    };
    let mut provider = Provider {
        pending: vec![1],
        derives_on_find: BTreeMap::from([(1, vec![2]), (2, vec![3])]),
        ..Provider::default()
    };
    let mut key_to_tag = lookup(&provider);
    let mut result = Result::new();
    result.checkpoint_height = 100;
    let mut tracker = KeyLeafTracker::new();
    let mut context = AddressSyncContext {
        provider: &mut provider,
        key_to_tag: &mut key_to_tag,
        result: &mut result,
    };

    place_pending_addresses(&trunk, &mut context, &mut tracker)
        .await
        .expect("places");

    assert!(tracker.is_empty());
    assert_eq!(result.found.get(&key(1)), Some(&funds(50, 100)));
    assert_eq!(result.found.get(&key(2)), Some(&funds(7, 100)));
    assert_eq!(result.absent, BTreeSet::from([key(3)]));
    record_scan_outcome(&mut result, provider.pending_addresses());
    assert!(result.unresolved.is_empty(), "every address was placed");
    assert_eq!(key_to_tag.len(), 3, "the catch-up knows all three");
}

/// An address is seen used when the provider knew it as funded, when the scan found it
/// funded, and when any balance change names it, whatever balance that leaves: funded and
/// emptied again within the pass, a compacted range that sums to zero, a provider-known
/// address the scan proves gone, an unresolved address a change names.
#[tokio::test]
async fn should_remember_every_address_the_pass_saw_used() {
    let mut provider = Provider {
        pending: vec![1, 2, 3, 4, 5, 6],
        balances: vec![(3, funds(9, 50)), (4, funds(2, 50))],
        sync_height: 51,
        ..Provider::default()
    };
    let key_to_tag = lookup(&provider);
    let mut result = Result::new();
    result.checkpoint_height = 55;
    result.found.insert(key(3), funds(9, 55));
    // The scan proves 4 gone, though the provider knew it as funded.
    result.absent.insert(key(4));
    result.absent.insert(key(1));
    result.absent.insert(key(2));
    result.absent.insert(key(6));
    // 5 is left unresolved.
    record_scan_outcome(&mut result, provider.pending_addresses());
    seed_base_balances(&mut result, &key_to_tag, &provider);
    note_addresses_seen_used(&mut result);
    assert_eq!(result.seen_used, BTreeSet::from([key(3), key(4)]));

    let credit = CreditOperation::AddToCredits(5);
    let emptied = CreditOperation::SetCredits(0);
    apply(
        &mut provider,
        &key_to_tag,
        &mut result,
        60,
        &[1, 5],
        BalanceOp::Recent(&credit),
    )
    .await;
    apply(
        &mut provider,
        &key_to_tag,
        &mut result,
        61,
        &[1],
        BalanceOp::Recent(&emptied),
    )
    .await;
    // A compacted range in which 2 was credited and then spent in full.
    let summed_to_zero = BlockAwareCreditOperation::SetCredits(0);
    apply(
        &mut provider,
        &key_to_tag,
        &mut result,
        59,
        &[2],
        BalanceOp::Compacted(&summed_to_zero),
    )
    .await;

    assert_eq!(result.found.get(&key(1)), Some(&funds(0, 61)));
    assert_eq!(result.found.get(&key(5)), None, "unresolved: no balance");
    assert_eq!(
        result.seen_used,
        BTreeSet::from([key(1), key(2), key(3), key(4), key(5)]),
        "every address but 6, which nothing touched"
    );
}

// ── Passes in a row, against the true balances ───────────────────────

/// A small deterministic random number generator, so a failing case is found again by its
/// seed.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// A number in `0..bound`.
    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

/// The balance changes of a chain, block by block, and what each address truly holds.
struct Chain {
    /// The changes of each block, by height (index 0 is unused).
    blocks: Vec<Vec<(u32, CreditOperation)>>,
}

impl Chain {
    /// What `index` holds once the block at `height` is applied.
    fn balance_at(&self, index: u32, height: u64) -> u64 {
        let mut balance = 0u64;
        for block in &self.blocks[1..=height as usize] {
            for (changed, op) in block {
                if *changed == index {
                    balance = match op {
                        CreditOperation::SetCredits(credits) => *credits,
                        CreditOperation::AddToCredits(credits) => balance + credits,
                    };
                }
            }
        }
        balance
    }

    /// Whether any block at or below `height` changes `index`.
    fn has_history(&self, index: u32, height: u64) -> bool {
        self.blocks[1..=height as usize]
            .iter()
            .any(|block| block.iter().any(|(changed, _)| *changed == index))
    }

    /// The blocks from `first` to `last` as one compacted range, as a node hands it out: an
    /// address whose balance was set in the range has its final balance, any other the
    /// credits it received with the block of each.
    fn compacted(&self, first: u64, last: u64) -> BTreeMap<u32, BlockAwareCreditOperation> {
        let mut range: BTreeMap<u32, BlockAwareCreditOperation> = BTreeMap::new();
        for height in first..=last {
            for (index, op) in &self.blocks[height as usize] {
                let merged = match (range.remove(index), op) {
                    (_, CreditOperation::SetCredits(_))
                    | (Some(BlockAwareCreditOperation::SetCredits(_)), _) => {
                        BlockAwareCreditOperation::SetCredits(self.balance_at(*index, height))
                    }
                    (
                        Some(BlockAwareCreditOperation::AddToCreditsOperations(mut credits)),
                        CreditOperation::AddToCredits(credit),
                    ) => {
                        *credits.entry(height).or_insert(0) += credit;
                        BlockAwareCreditOperation::AddToCreditsOperations(credits)
                    }
                    (None, CreditOperation::AddToCredits(credit)) => {
                        BlockAwareCreditOperation::AddToCreditsOperations(BTreeMap::from([(
                            height, *credit,
                        )]))
                    }
                };
                range.insert(*index, merged);
            }
        }
        range
    }
}

/// What a caller keeps between passes: the balances it was handed, the cursors, and whether
/// its last result asked for another scan. One that keeps no height per balance hands them
/// back without one, as the batch FFI caller does.
#[derive(Default)]
struct Caller {
    balances: BTreeMap<u32, AddressFunds>,
    sync_height: u64,
    recent_block: u64,
    has_synced: bool,
    must_scan: bool,
    keeps_heights: bool,
}

/// Passes in a row over a random chain, each answered the way a node answers and each
/// starting from what the previous one handed back. Returns a description of the first
/// balance a pass hands out that is not the true one.
async fn passes_against_the_true_balances(seed: u64) -> std::result::Result<(), String> {
    let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let addresses = 2 + random.below(5) as u32;
    let length = 30 + random.below(40);

    // The chain: each block changes some addresses, by a credit or by setting the balance.
    let mut chain = Chain {
        blocks: vec![Vec::new()],
    };
    for _ in 1..=length {
        let mut block = Vec::new();
        for index in 0..addresses {
            if random.chance(12) {
                let op = if random.chance(70) {
                    CreditOperation::AddToCredits(1 + random.below(50))
                } else {
                    CreditOperation::SetCredits(random.below(40))
                };
                block.push((index, op));
            }
        }
        chain.blocks.push(block);
    }

    let mut caller = Caller {
        keeps_heights: random.chance(50),
        ..Caller::default()
    };
    let mut tip = 0;
    let mut compacted_to = 0;
    for pass in 1..=4 {
        // The chain has moved on, or not: a pass can follow another within one block. The
        // node has compacted more of it.
        tip = (tip + random.below(16)).clamp(1, length);
        compacted_to = compacted_to.max(random.below(tip));

        let mut provider = Provider {
            pending: (0..addresses).collect(),
            balances: caller
                .balances
                .iter()
                .map(|(index, held)| {
                    let as_of_height = if caller.keeps_heights {
                        held.as_of_height
                    } else {
                        0
                    };
                    (*index, funds(held.balance, as_of_height))
                })
                .collect(),
            sync_height: caller.sync_height,
            recent_block: caller.recent_block,
            ..Provider::default()
        };
        let key_to_tag = lookup(&provider);
        let mut result = Result::new();

        // A scan at a checkpoint that lags the tip resolves some addresses and leaves
        // others, or the pass only follows the changes.
        let scans = !caller.has_synced || caller.must_scan || random.chance(35);
        let start_height = if scans {
            let checkpoint = tip - random.below(tip.min(8));
            result.checkpoint_height = checkpoint;
            for index in 0..addresses {
                if random.chance(75) {
                    if chain.has_history(index, checkpoint) {
                        let balance = chain.balance_at(index, checkpoint);
                        result.found.insert(key(index), funds(balance, checkpoint));
                    } else {
                        result.absent.insert(key(index));
                    }
                }
            }
            record_scan_outcome(&mut result, provider.pending_addresses());
            checkpoint
        } else {
            provider.sync_height
        };
        seed_base_balances(&mut result, &key_to_tag, &provider);
        note_addresses_seen_used(&mut result);
        let recent_cursor = recent_cursor_reaching_back_to(start_height, provider.recent_block);

        // The node: the blocks up to `compacted_to` are compacted into ranges, the later
        // ones are still recent. A recent query after a cursor that is still recent proves
        // that cursor as a boundary; the compacted ranges are asked for unless that boundary
        // reaches back to the checkpoint.
        let cursor_is_a_boundary = recent_cursor > 0 && recent_cursor > compacted_to;
        let asks_for_compacted =
            !(cursor_is_a_boundary && recent_cursor >= result.checkpoint_height);
        let mut resume_at = start_height;
        if asks_for_compacted {
            let mut first = 1;
            while first <= compacted_to {
                let last = (first + random.below(6)).min(compacted_to);
                // A node returns the ranges from the one that holds the start height on.
                if last >= start_height {
                    for (index, op) in &chain.compacted(first, last) {
                        apply(
                            &mut provider,
                            &key_to_tag,
                            &mut result,
                            last,
                            &[*index],
                            BalanceOp::Compacted(op),
                        )
                        .await;
                    }
                    resume_at = resume_at.max(last + 1);
                }
                first = last + 1;
            }
        }
        let mut highest_recent_block = 0;
        for height in (compacted_to + 1)..=tip {
            let asked_for = if recent_cursor > 0 {
                height > recent_cursor
            } else {
                height >= start_height
            };
            // The recent tree holds an entry only for a block that changed a balance.
            if !asked_for || chain.blocks[height as usize].is_empty() {
                continue;
            }
            for (index, op) in &chain.blocks[height as usize] {
                apply(
                    &mut provider,
                    &key_to_tag,
                    &mut result,
                    height,
                    &[*index],
                    BalanceOp::Recent(op),
                )
                .await;
            }
            highest_recent_block = height;
            resume_at = resume_at.max(height + 1);
        }
        // What the catch-up hands back: the block after the last one it applied, or the tip
        // the recent query was answered at when that is higher.
        result.new_sync_height = resume_at.max(tip);
        result.last_known_recent_block = highest_recent_block;
        result.new_sync_timestamp = 1;
        if scans {
            note_addresses_the_scan_was_not_asked_for(&mut result, &key_to_tag, &provider);
        }
        finish_pass(&mut result);

        // Every balance handed out is the true balance at the tip, and an address the pass
        // could not stand a balance on has none.
        let describe = |what: String, index: u32| {
            format!(
                "seed {seed}, pass {pass}: {what} for address {index}; scans {scans}, start \
                 {start_height}, cursor {recent_cursor} (caller's {}), caller's sync height {}, \
                 keeps heights {}, compacted to {compacted_to}, tip {tip}, found {:?}, \
                 unresolved {}",
                caller.recent_block,
                caller.sync_height,
                caller.keeps_heights,
                result.found.get(&key(index)),
                result.unresolved.contains(&key(index)),
            )
        };
        for index in 0..addresses {
            let truth = chain.balance_at(index, tip);
            let unresolved = result.unresolved.contains(&key(index));
            match result.found.get(&key(index)) {
                Some(found) if found.balance != truth => {
                    return Err(describe(
                        format!("{} where the chain holds {truth}", found.balance),
                        index,
                    ));
                }
                Some(_) if unresolved => {
                    return Err(describe(
                        "a balance for an address the scan left unresolved".to_string(),
                        index,
                    ));
                }
                None if !unresolved && truth != 0 => {
                    return Err(describe(
                        format!("no balance where the chain holds {truth}"),
                        index,
                    ));
                }
                _ => {}
            }
            if result.absent.contains(&key(index)) && truth != 0 {
                return Err(describe(
                    "proven absent while the chain holds credits".to_string(),
                    index,
                ));
            }
            if truth != 0 && !unresolved && !result.seen_used.contains(&key(index)) {
                return Err(describe("funded and not seen used".to_string(), index));
            }
        }

        // The caller stores what it was handed. For an address the pass has no balance for
        // it keeps what it had, unless the scan proved the address gone.
        for index in 0..addresses {
            if let Some(found) = result.found.get(&key(index)) {
                caller.balances.insert(index, *found);
            } else if result.absent.contains(&key(index)) {
                caller.balances.remove(&index);
            }
        }
        caller.sync_height = result.new_sync_height;
        caller.recent_block = result.last_known_recent_block;
        caller.has_synced = true;
        caller.must_scan = result.new_sync_timestamp == 0;
    }
    Ok(())
}

/// Whatever each scan resolved and wherever the cursors stand, every balance a pass hands
/// out is the true balance at the tip, counted once, an address a scan left unresolved gets
/// none, and what a pass hands back is a sound start for the next: for a caller that keeps a
/// height with each balance, and for one that keeps none.
#[tokio::test]
async fn should_hand_out_only_true_balances_pass_after_pass() {
    for seed in 1..=3_000 {
        if let Err(wrong) = passes_against_the_true_balances(seed).await {
            panic!("{wrong}");
        }
    }
}
