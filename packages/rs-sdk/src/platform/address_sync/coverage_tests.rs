//! What a pass stands each balance on, and how far its catch-up has to reach back.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use async_trait::async_trait;
use dpp::balances::credits::{BlockAwareCreditOperation, CreditOperation};

use super::{
    apply_block_changes, ask_for_another_scan_after_an_unresolved_one,
    carries_a_balance_past_the_scan, catch_up_start, needs_full_scan, note_addresses_seen_used,
    record_scan_outcome, seed_base_balances, AddressFunds, AddressIndex, AddressProvider,
    AddressSyncConfig, AddressSyncResult, BalanceOp, PlatformAddress,
};

type Key = (u32, PlatformAddress);
type Result = AddressSyncResult<u32, PlatformAddress>;

fn address(index: u32) -> PlatformAddress {
    let mut hash = [0u8; 20];
    hash[..4].copy_from_slice(&index.to_be_bytes());
    PlatformAddress::P2pkh(hash)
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

/// A provider with the given pending addresses, balances and cursors, that keeps nothing of
/// what a pass tells it.
#[derive(Default)]
struct Provider {
    pending: Vec<u32>,
    balances: Vec<(u32, AddressFunds)>,
    sync_height: u64,
    recent_block: u64,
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

    async fn on_address_found(&mut self, _: u32, _: &PlatformAddress, _: AddressFunds) {}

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
/// caller's next pass scans again.
#[test]
fn should_report_the_addresses_a_scan_left_unresolved_and_ask_for_another_scan() {
    let provider = Provider {
        pending: vec![1, 2, 3],
        ..Provider::default()
    };
    let key_to_tag = lookup(&provider);
    let mut result = Result::new();
    result.new_sync_timestamp = 1_700_000_000;
    result.found.insert(key(1), funds(50, 100));
    result.absent.insert(key(2));

    record_scan_outcome(&mut result, &key_to_tag);
    assert!(result.scanned);
    assert_eq!(result.unresolved, BTreeSet::from([key(3)]));
    ask_for_another_scan_after_an_unresolved_one(&mut result);
    assert_eq!(result.new_sync_timestamp, 0);

    // A scan that resolved everything keeps its timestamp.
    let mut complete = Result::new();
    complete.new_sync_timestamp = 1_700_000_000;
    complete.found.insert(key(1), funds(50, 100));
    complete.absent.insert(key(2));
    complete.absent.insert(key(3));
    record_scan_outcome(&mut complete, &key_to_tag);
    assert!(complete.unresolved.is_empty());
    ask_for_another_scan_after_an_unresolved_one(&mut complete);
    assert_eq!(complete.new_sync_timestamp, 1_700_000_000);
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

/// An incremental-only pass starts where the provider left off, with its cursor.
#[test]
fn should_start_an_incremental_pass_where_the_provider_left_off() {
    let mut result = Result::new();
    result.found.insert(key(1), funds(5, 90));
    assert_eq!(catch_up_start(&result, 101, 100), (101, 100));
    assert_eq!(catch_up_start(&result, 101, 0), (101, 0));
}

/// A scan's checkpoint lags the chain's tip, so the cursor of an earlier pass can lie above
/// it. The catch-up then starts at the checkpoint itself and not after the cursor, or the
/// blocks between the two would be skipped.
#[test]
fn should_start_at_the_checkpoint_when_the_recent_cursor_lies_above_it() {
    let mut result = Result::new();
    result.scanned = true;
    result.found.insert(key(1), funds(5, 100));
    assert_eq!(catch_up_start(&result, 100, 105), (100, 0));
    // A cursor at or below the checkpoint reaches back far enough.
    assert_eq!(catch_up_start(&result, 100, 100), (100, 100));
    assert_eq!(catch_up_start(&result, 100, 80), (100, 80));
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
    };
    let key_to_tag = lookup(&provider);
    let mut result = Result::new();
    result.checkpoint_height = 100;
    result.found.insert(key(1), funds(50, 100));
    record_scan_outcome(&mut result, &key_to_tag);
    seed_base_balances(&mut result, &key_to_tag, &provider);

    let (start_height, recent_cursor) = catch_up_start(&result, 100, provider.recent_block);
    assert_eq!((start_height, recent_cursor), (100, 0));

    // What a node returns for a recent query from `start_height` on, with no cursor: every
    // recent block from 100, the one at 103 among them. With the cursor at 105 it would
    // return the blocks after 105 only.
    let payment = CreditOperation::AddToCredits(7);
    let later_payment = CreditOperation::AddToCredits(1);
    let recent_blocks = [(103, &payment), (107, &later_payment)];
    let mut pending_unknown = Vec::new();
    for (height, op) in recent_blocks {
        assert!(height >= start_height, "the node hands this block out");
        let changes = [(address(1), BalanceOp::Recent(op))];
        apply_block_changes(
            &key_to_tag,
            changes.iter().map(|(address, op)| (address, *op)),
            height,
            &mut provider,
            &mut result,
            &mut pending_unknown,
        )
        .await;
    }

    assert_eq!(result.found.get(&key(1)), Some(&funds(58, 107)));
}

/// An address the scan left unresolved keeps the balance the provider handed in, which is
/// current as of its own height. The catch-up starts there, so that balance is brought up to
/// date with the rest.
#[test]
fn should_reach_back_to_the_balance_an_unresolved_address_carries() {
    let mut result = Result::new();
    result.scanned = true;
    result.found.insert(key(1), funds(5, 100));
    result.found.insert(key(2), funds(40, 70));
    result.unresolved.insert(key(2));
    // An unresolved address without a balance has nothing to reach back to.
    result.unresolved.insert(key(3));

    assert_eq!(catch_up_start(&result, 100, 80), (70, 0));
    assert_eq!(catch_up_start(&result, 100, 60), (70, 60));
}

/// A pass whose scan left an address unresolved that carries a balance cannot do without its
/// catch-up: its balances would be current as of different heights.
#[test]
fn should_need_the_catch_up_when_an_unresolved_address_carries_a_balance() {
    let mut result = Result::new();
    result.scanned = true;
    result.found.insert(key(1), funds(5, 100));
    assert!(!carries_a_balance_past_the_scan(&result));
    // Unresolved without a balance: nothing is handed out for it.
    result.unresolved.insert(key(3));
    assert!(!carries_a_balance_past_the_scan(&result));
    result.found.insert(key(2), funds(40, 70));
    result.unresolved.insert(key(2));
    assert!(carries_a_balance_past_the_scan(&result));
}

/// An address the scan left unresolved, for which the provider handed in no balance, gets no
/// balance from a later credit alone: the credit says how the balance moved, not what it was.
/// One that carries a balance has the credit added to it.
#[tokio::test]
async fn should_make_no_balance_for_an_unresolved_address_out_of_a_later_credit() {
    let mut provider = Provider {
        pending: vec![1, 2],
        balances: vec![(2, funds(100, 90))],
        sync_height: 91,
        ..Provider::default()
    };
    let key_to_tag = lookup(&provider);
    let mut result = Result::new();
    record_scan_outcome(&mut result, &key_to_tag);
    seed_base_balances(&mut result, &key_to_tag, &provider);
    assert_eq!(result.unresolved, BTreeSet::from([key(1), key(2)]));

    let credit = CreditOperation::AddToCredits(5);
    let changes = [
        (address(1), BalanceOp::Recent(&credit)),
        (address(2), BalanceOp::Recent(&credit)),
    ];
    let mut pending_unknown = Vec::new();
    apply_block_changes(
        &key_to_tag,
        changes.iter().map(|(address, op)| (address, *op)),
        105,
        &mut provider,
        &mut result,
        &mut pending_unknown,
    )
    .await;

    assert_eq!(result.found.get(&key(1)), None, "no base, no balance");
    assert_eq!(result.found.get(&key(2)), Some(&funds(105, 105)));
    assert!(!result.absent.contains(&key(1)));
}

/// An address funded and emptied again within a pass ends it at zero, and was used.
#[tokio::test]
async fn should_remember_an_address_that_was_funded_and_emptied_within_a_pass() {
    let mut provider = Provider {
        pending: vec![1, 2, 3],
        balances: vec![(3, funds(9, 50))],
        sync_height: 51,
        ..Provider::default()
    };
    let key_to_tag = lookup(&provider);
    let mut result = Result::new();
    seed_base_balances(&mut result, &key_to_tag, &provider);
    note_addresses_seen_used(&mut result);

    let credit = CreditOperation::AddToCredits(5);
    let emptied = CreditOperation::SetCredits(0);
    let mut pending_unknown = Vec::new();
    for (height, op) in [(60, &credit), (61, &emptied)] {
        let changes = [(address(1), BalanceOp::Recent(op))];
        apply_block_changes(
            &key_to_tag,
            changes.iter().map(|(address, op)| (address, *op)),
            height,
            &mut provider,
            &mut result,
            &mut pending_unknown,
        )
        .await;
    }

    assert_eq!(result.found.get(&key(1)), Some(&funds(0, 61)));
    assert_eq!(
        result.seen_used,
        BTreeSet::from([key(1), key(3)]),
        "the address that held credits on the way, and the one the provider knew as funded"
    );
}

// ── Any pass, against the true balances ──────────────────────────────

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

    /// The height of the last change to `index` at or below `height`, if any.
    fn last_change(&self, index: u32, height: u64) -> Option<u64> {
        (1..=height)
            .rev()
            .find(|h| self.blocks[*h as usize].iter().any(|(i, _)| *i == index))
    }

    /// The highest block at or below `height` that changes any address.
    fn last_block_with_changes(&self, height: u64) -> Option<u64> {
        (1..=height)
            .rev()
            .find(|h| !self.blocks[*h as usize].is_empty())
    }

    /// The blocks from `first` to `last` as one compacted range, as a node hands it out: an
    /// address whose balance was set in the range has its final balance, any other the
    /// credits it received with the block of each.
    fn compacted(&self, first: u64, last: u64) -> BTreeMap<u32, BlockAwareCreditOperation> {
        let mut range: BTreeMap<u32, BlockAwareCreditOperation> = BTreeMap::new();
        for height in first..=last {
            for (index, op) in &self.blocks[height as usize] {
                let merged = match (range.remove(index), op) {
                    (_, CreditOperation::SetCredits(_)) => {
                        BlockAwareCreditOperation::SetCredits(self.balance_at(*index, height))
                    }
                    (Some(BlockAwareCreditOperation::SetCredits(_)), _) => {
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

/// One pass over a random chain, from a random earlier state of the provider, with a random
/// scan outcome, answered the way a node answers. Returns a description of the first balance
/// the pass hands out that is not the true one.
async fn pass_against_the_true_balances(seed: u64) -> std::result::Result<(), String> {
    let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let addresses = 2 + random.below(5) as u32;
    let tip = 12 + random.below(30);

    // The chain: each block changes some addresses, by a credit or by setting the balance.
    let mut chain = Chain {
        blocks: vec![Vec::new()],
    };
    for _ in 1..=tip {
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

    // The earlier pass: it ended with the chain at `previous_tip`, and the provider holds the
    // balances as they were then. Its sync height is the block after the last one it
    // applied, or the tip it saw when that is higher.
    let previous_tip = 1 + random.below(tip - 1);
    let last_applied = chain.last_block_with_changes(previous_tip);
    let scans = random.chance(60);
    let mut provider = Provider {
        pending: (0..addresses).collect(),
        sync_height: last_applied.map_or(previous_tip, |h| (h + 1).max(previous_tip)),
        recent_block: match last_applied {
            Some(height) if random.chance(70) => height,
            _ => 0,
        },
        ..Provider::default()
    };
    for index in 0..addresses {
        let last_change = chain.last_change(index, previous_tip);
        // An address with a history is one the provider knows, unless this pass scans: then
        // it may be one the provider has only just derived.
        let known = match last_change {
            Some(_) => !scans || random.chance(75),
            None => random.chance(20),
        };
        if known {
            let as_of_height = match random.below(3) {
                0 => 0,
                1 => last_change.unwrap_or(previous_tip),
                _ => previous_tip,
            };
            provider.balances.push((
                index,
                funds(chain.balance_at(index, previous_tip), as_of_height),
            ));
        }
    }
    let known: BTreeSet<u32> = provider.balances.iter().map(|(index, _)| *index).collect();

    // This pass: a scan at a checkpoint that lags the tip resolves some addresses and leaves
    // others, or no scan at all.
    let key_to_tag = lookup(&provider);
    let mut result = Result::new();
    let base_height = if scans {
        let checkpoint = 1 + random.below(tip);
        result.checkpoint_height = checkpoint;
        for index in 0..addresses {
            if random.chance(70) {
                match chain.last_change(index, checkpoint) {
                    Some(_) => {
                        let balance = chain.balance_at(index, checkpoint);
                        result.found.insert(key(index), funds(balance, checkpoint));
                    }
                    None => {
                        result.absent.insert(key(index));
                    }
                }
            }
        }
        record_scan_outcome(&mut result, &key_to_tag);
        checkpoint
    } else {
        provider.sync_height
    };
    let unresolved = result.unresolved.clone();
    seed_base_balances(&mut result, &key_to_tag, &provider);
    let (start_height, recent_cursor) = catch_up_start(&result, base_height, provider.recent_block);

    // The node: the blocks up to `compacted_to` are compacted into ranges, the later ones
    // are still recent. A recent query after a cursor that is still recent proves that
    // cursor as a boundary; the compacted ranges are asked for unless that boundary reaches
    // back to the checkpoint.
    let compacted_to = random.below(tip);
    let cursor_is_a_boundary = recent_cursor > 0 && recent_cursor > compacted_to;
    let asks_for_compacted = !(cursor_is_a_boundary && recent_cursor >= result.checkpoint_height);
    let mut pending_unknown = Vec::new();
    if asks_for_compacted {
        let mut first = 1;
        while first <= compacted_to {
            let last = (first + random.below(6)).min(compacted_to);
            // A node returns the ranges from the one that holds the start height on.
            if last >= start_height {
                let range = chain.compacted(first, last);
                let changes: Vec<(PlatformAddress, &BlockAwareCreditOperation)> = range
                    .iter()
                    .map(|(index, op)| (address(*index), op))
                    .collect();
                apply_block_changes(
                    &key_to_tag,
                    changes
                        .iter()
                        .map(|(address, op)| (address, BalanceOp::Compacted(op))),
                    last,
                    &mut provider,
                    &mut result,
                    &mut pending_unknown,
                )
                .await;
            }
            first = last + 1;
        }
    }
    for height in (compacted_to + 1)..=tip {
        let asked_for = if recent_cursor > 0 {
            height > recent_cursor
        } else {
            height >= start_height
        };
        if !asked_for {
            continue;
        }
        let changes: Vec<(PlatformAddress, &CreditOperation)> = chain.blocks[height as usize]
            .iter()
            .map(|(index, op)| (address(*index), op))
            .collect();
        apply_block_changes(
            &key_to_tag,
            changes
                .iter()
                .map(|(address, op)| (address, BalanceOp::Recent(op))),
            height,
            &mut provider,
            &mut result,
            &mut pending_unknown,
        )
        .await;
    }

    // Every balance handed out is the true balance at the tip, and an address the pass had
    // nothing to stand a balance on has none.
    let describe = |what: &str, index: u32| {
        format!(
            "seed {seed}: {what} for address {index}; scans {scans}, base height {base_height}, \
             start {start_height}, cursor {recent_cursor} (provider's {}), sync height {}, \
             compacted to {compacted_to}, tip {tip}, found {:?}, unresolved {}",
            provider.recent_block,
            provider.sync_height,
            result.found.get(&key(index)),
            unresolved.contains(&key(index)),
        )
    };
    for index in 0..addresses {
        let truth = chain.balance_at(index, tip);
        let has_a_base = known.contains(&index) || (scans && !unresolved.contains(&key(index)));
        match result.found.get(&key(index)) {
            Some(found) if found.balance != truth => {
                return Err(describe(
                    &format!("{} where the chain holds {truth}", found.balance),
                    index,
                ));
            }
            Some(_) if !has_a_base && scans => {
                return Err(describe("a balance without anything to stand it on", index));
            }
            None if has_a_base && truth != 0 => {
                return Err(describe(
                    &format!("no balance where the chain holds {truth}"),
                    index,
                ));
            }
            _ => {}
        }
        if result.absent.contains(&key(index)) && truth != 0 {
            return Err(describe(
                "proven absent while the chain holds credits",
                index,
            ));
        }
    }
    Ok(())
}

/// Whatever the scan resolved, whatever the provider handed in and wherever its cursors
/// stand, every balance a pass hands out is the true balance at the tip, counted once, and
/// no balance is made up for an address the pass knew nothing of.
#[tokio::test]
async fn should_hand_out_only_true_balances_whatever_the_scan_and_the_provider_knew() {
    for seed in 1..=4_000 {
        if let Err(wrong) = pass_against_the_true_balances(seed).await {
            panic!("{wrong}");
        }
    }
}
