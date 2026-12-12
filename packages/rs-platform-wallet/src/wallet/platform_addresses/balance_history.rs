//! Balance change history of the wallet's own platform payment addresses.
//!
//! Platform keeps two zones of per-address balance changes: the recent zone
//! (one entry per block, not yet compacted) and the compacted zone (ranges of
//! blocks merged into one entry per address, expired by Drive after about a
//! week). Both queries are network-wide; this module pages through them,
//! keeps only the changes that touch an address of this wallet, reconciles
//! the two zones so every block shows exactly once, and orders them newest
//! first so a host can render them as they come.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::future::Future;

use dash_sdk::platform::query::{
    RecentAddressBalanceChangesQuery, RecentCompactedAddressBalanceChangesQuery,
};
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::{
    BlockAddressBalanceChanges, CompactedBlockAddressBalanceChanges, RecentAddressBalanceChanges,
    RecentCompactedAddressBalanceChanges,
};
use dpp::address_funds::PlatformAddress;
use dpp::balances::credits::{BlockAwareCreditOperation, CreditOperation};
use dpp::fee::Credits;
use dpp::prelude::BlockHeight;
use dpp::version::PlatformVersion;
use key_wallet::Network;

use super::saturating_sum_credits;
use super::wallet::{platform_payment_account_candidate_addresses, PlatformAddressWallet};
use crate::error::PlatformWalletError;

/// How one block changed an address's balance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressBalanceChange {
    /// The balance was set to this value.
    Set(Credits),
    /// This amount was added to the balance.
    Added(Credits),
}

/// One balance change of a wallet address in the recent zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressBalanceChangeEntry {
    /// Block whose execution made the change.
    pub block_height: BlockHeight,
    /// The wallet address whose balance changed.
    pub address: PlatformAddress,
    /// What the block did to the balance.
    pub change: AddressBalanceChange,
}

/// How a compacted block range changed an address's balance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompactedAddressBalanceChange {
    /// The range ended with the balance set to this value.
    SetFinal(Credits),
    /// The range only added to the balance: each addition with the block that
    /// made it, newest block first.
    Additions(Vec<(BlockHeight, Credits)>),
}

impl CompactedAddressBalanceChange {
    /// The credits a host shows for the range: the final value for
    /// [`Self::SetFinal`], the sum of the additions for [`Self::Additions`]
    /// (saturating, as for every sum over wallet balances).
    pub fn credits(&self) -> Credits {
        match self {
            Self::SetFinal(credits) => *credits,
            Self::Additions(additions) => {
                saturating_sum_credits(additions.iter().map(|(_, credits)| *credits))
            }
        }
    }
}

/// One compacted balance change of a wallet address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactedAddressBalanceChangeEntry {
    /// First block of the compacted range.
    pub start_block_height: BlockHeight,
    /// Last block of the compacted range.
    pub end_block_height: BlockHeight,
    /// The wallet address whose balance changed.
    pub address: PlatformAddress,
    /// What the range did to the balance.
    pub change: CompactedAddressBalanceChange,
}

/// The balance change history of a wallet's platform addresses, from one
/// [`PlatformAddressWallet::balance_history`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressBalanceHistory {
    /// The wallet's network: the one every address here is displayed on.
    pub network: Network,
    /// Changes in Platform's recent (not yet compacted) zone, newest block
    /// first, then by address. With compacted history, a block that a
    /// compacted range covers is left out here: the range shows it.
    pub recent: Vec<AddressBalanceChangeEntry>,
    /// Compacted changes, newest range first (by range end, then range
    /// start), then by address. Empty unless compacted history was asked for.
    /// No block here is also in `recent`.
    pub compacted: Vec<CompactedAddressBalanceChangeEntry>,
    /// The height floor the read reached: the highest height any page it
    /// used was proved at, and never below the `min_proved_height` it was
    /// given (equal to it when the wallet has no address and nothing was
    /// read). A host that shows this history passes it as the
    /// `min_proved_height` of its next read, so that read never uses a page
    /// older than what is already on screen.
    pub proved_height: BlockHeight,
}

impl PlatformAddressWallet {
    /// Balance changes of this wallet's addresses (every platform payment
    /// account): the recent zone, and the compacted zone too when
    /// `include_compacted` is set.
    ///
    /// Both zones are paged from height 0 (see `fetch_pages_from_genesis`),
    /// so the result is the whole of each zone, not one server page. Every
    /// page must be proved at or above the highest height read so far; a
    /// lagging page is asked for again a bounded number of times, then the
    /// call fails with
    /// [`PlatformWalletError::BalanceHistoryInconsistentHeights`] rather than
    /// return a partial history. With compacted history every compacted
    /// range is kept and a recent block a range covers shows only in that
    /// range (see `wallet_balance_history`). Drive expires compacted ranges
    /// after about a week, so the history is bounded.
    ///
    /// The floor starts at `min_proved_height`: pass 0 for a first read and
    /// the [`AddressBalanceHistory::proved_height`] of the history already
    /// shown for every later one, so a later read (Load older, a refresh)
    /// cannot use a page proved below what is on screen and drop a change
    /// the screen already shows. The page sizes are the query caps of the
    /// SDK's platform version.
    ///
    /// The history covers every platform address of the wallet: the `P2pkh`
    /// addresses of its platform payment accounts and the `P2pqkh` addresses
    /// it holds.
    pub async fn balance_history(
        &self,
        include_compacted: bool,
        min_proved_height: BlockHeight,
    ) -> Result<AddressBalanceHistory, PlatformWalletError> {
        let mut wallet_addresses = self.all_accounts_address_set().await?;
        wallet_addresses.extend(
            self.p2pqkh_addresses()
                .into_iter()
                .map(|record| record.address()),
        );
        self.balance_history_of(wallet_addresses, include_compacted, min_proved_height)
            .await
    }

    /// [`Self::balance_history`] of the wallet's `P2pkh` addresses alone: the
    /// history a caller takes that can only hold an address as a 20 byte
    /// hash, as the C ABI's history entries do.
    pub async fn p2pkh_balance_history(
        &self,
        include_compacted: bool,
        min_proved_height: BlockHeight,
    ) -> Result<AddressBalanceHistory, PlatformWalletError> {
        let wallet_addresses = self.all_accounts_address_set().await?;
        self.balance_history_of(wallet_addresses, include_compacted, min_proved_height)
            .await
    }

    /// The balance history of `wallet_addresses`, read as
    /// [`Self::balance_history`] describes.
    async fn balance_history_of(
        &self,
        wallet_addresses: BTreeSet<PlatformAddress>,
        include_compacted: bool,
        min_proved_height: BlockHeight,
    ) -> Result<AddressBalanceHistory, PlatformWalletError> {
        let network = self.network();
        if wallet_addresses.is_empty() {
            return Ok(AddressBalanceHistory {
                network,
                recent: Vec::new(),
                compacted: Vec::new(),
                proved_height: min_proved_height,
            });
        }
        let sdk = self.sdk.as_ref();
        let read = wallet_balance_history(
            &wallet_addresses,
            include_compacted,
            min_proved_height,
            ZonePageLimits::of(sdk.version()),
            |start_height| async move {
                let (page, metadata) = RecentAddressBalanceChanges::fetch_with_metadata(
                    sdk,
                    RecentAddressBalanceChangesQuery::new(start_height),
                    None,
                )
                .await?;
                Ok(ProvedPage {
                    items: page
                        .map(RecentAddressBalanceChanges::into_inner)
                        .unwrap_or_default(),
                    proved_height: metadata.height,
                })
            },
            |start_block_height| async move {
                let (page, metadata) = RecentCompactedAddressBalanceChanges::fetch_with_metadata(
                    sdk,
                    RecentCompactedAddressBalanceChangesQuery::new(start_block_height),
                    None,
                )
                .await?;
                Ok(ProvedPage {
                    items: page
                        .map(RecentCompactedAddressBalanceChanges::into_inner)
                        .unwrap_or_default(),
                    proved_height: metadata.height,
                })
            },
        )
        .await?;
        Ok(AddressBalanceHistory {
            network,
            recent: read.recent,
            compacted: read.compacted,
            proved_height: read.proved_height,
        })
    }

    /// Every `P2pkh` address of every platform payment account on the wallet: each
    /// account's transient derived pool united with its hydrated
    /// `address_balances` keys, the same per-account set
    /// [`Self::candidate_address_set`] returns for one account. No address is
    /// derived here.
    ///
    /// The wallet-manager read lock is released before returning, so the
    /// network round-trips that follow never block a sync.
    async fn all_accounts_address_set(
        &self,
    ) -> Result<BTreeSet<PlatformAddress>, PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        let info = wm.get_wallet_info(&self.wallet_id).ok_or_else(|| {
            PlatformWalletError::WalletNotFound(format!(
                "Wallet {:?} not found in wallet manager",
                hex::encode(self.wallet_id())
            ))
        })?;

        Ok(info
            .core_wallet
            .all_platform_payment_managed_accounts()
            .into_iter()
            .flat_map(platform_payment_account_candidate_addresses)
            .collect())
    }
}

/// How many times ONE page is requested (at the same cursor) before the
/// read gives up on it being proved at or above the height floor
/// ([`fetch_page_at_floor`]). It counts per page, not per read: each page
/// gets this many attempts, and a page that passes does not spend the next
/// page's attempts. The SDK accepts an answer up to one block behind the
/// newest one it has seen, so a page can come from a node one block behind
/// the floor; asking again usually reaches a node that has caught up (or
/// the same node a block later), so a few attempts suffice while still
/// bounding a read against a lagging network.
const BALANCE_HISTORY_PAGE_ATTEMPTS: usize = 3;

/// One page of a height-keyed query and the block height its proof was
/// verified at.
struct ProvedPage<T> {
    items: Vec<T>,
    proved_height: BlockHeight,
}

/// The most items one page of each zone holds: the query caps of a platform
/// version, the values the query handlers prove and the proof verifier
/// checks against.
#[derive(Debug, Clone, Copy)]
struct ZonePageLimits {
    recent: usize,
    compacted: usize,
}

impl ZonePageLimits {
    fn of(platform_version: &PlatformVersion) -> Self {
        let address_funds = &platform_version.drive_abci.query.address_funds_queries;
        Self {
            recent: usize::from(address_funds.recent_address_balance_changes_max_blocks),
            compacted: usize::from(
                address_funds.recent_compacted_address_balance_changes_max_ranges,
            ),
        }
    }
}

/// What one read of both zones produced.
#[derive(Debug)]
struct ZonesRead {
    recent: Vec<AddressBalanceChangeEntry>,
    compacted: Vec<CompactedAddressBalanceChangeEntry>,
    /// The floor the read reached.
    proved_height: BlockHeight,
}

/// The wallet rows of both zones, reconciled and sorted:
/// `fetch_recent_page` and `fetch_compacted_page` fetch one network-wide
/// page at a start height, with its proved height; `page_limits` are the
/// servers' page caps.
///
/// One height floor is carried across the whole read, starting at
/// `min_proved_height` (the height a host already shows, 0 for a first
/// read): the highest height any page used so far was proved at, never
/// lowered. Every page, empty
/// continuations included, must be proved at or above it before it is used
/// ([`fetch_page_at_floor`]); a page below it is asked for again at the same
/// cursor, and the scan is never restarted. The recent zone is paged first;
/// it is the whole answer unless `include_compacted` is set, in which case
/// the compacted zone is paged next under the same floor.
///
/// Why the floor makes the two zones fit: Drive moves blocks out of the
/// recent zone only by compacting them, in one batch, into a new range that
/// ends at the block being executed (`compact_address_balances_with_current_block_v0`,
/// which also merges that block's own changes straight into the range, so
/// they are never in the recent zone). A block missing from the recent read
/// was compacted at a height no higher than the page that skipped it, hence
/// no higher than the floor, so every compacted page (proved at or above the
/// floor) holds its range. When a compacted page raises the floor past
/// earlier recent pages, any range created in between covers recent blocks
/// that were already read; [`drop_recent_rows_covered_by_ranges`] drops
/// those recent rows and the range shows them, so every block shows once.
async fn wallet_balance_history<RF, RFut, CF, CFut>(
    wallet_addresses: &BTreeSet<PlatformAddress>,
    include_compacted: bool,
    min_proved_height: BlockHeight,
    page_limits: ZonePageLimits,
    fetch_recent_page: RF,
    fetch_compacted_page: CF,
) -> Result<ZonesRead, PlatformWalletError>
where
    RF: FnMut(BlockHeight) -> RFut,
    RFut: Future<Output = Result<ProvedPage<BlockAddressBalanceChanges>, PlatformWalletError>>,
    CF: FnMut(BlockHeight) -> CFut,
    CFut: Future<
        Output = Result<ProvedPage<CompactedBlockAddressBalanceChanges>, PlatformWalletError>,
    >,
{
    let mut floor = min_proved_height;
    let recent_zone = fetch_pages_from_genesis(
        &mut floor,
        page_limits.recent,
        fetch_recent_page,
        |block: &BlockAddressBalanceChanges| (block.block_height, block.block_height),
        |block: BlockAddressBalanceChanges| wallet_rows_of_block(block, wallet_addresses),
    )
    .await?;
    if !include_compacted {
        let mut recent = recent_zone.rows;
        sort_recent_newest_first(&mut recent);
        return Ok(ZonesRead {
            recent,
            compacted: Vec::new(),
            proved_height: floor,
        });
    }

    let compacted_zone = fetch_pages_from_genesis(
        &mut floor,
        page_limits.compacted,
        fetch_compacted_page,
        |range: &CompactedBlockAddressBalanceChanges| {
            (range.start_block_height, range.end_block_height)
        },
        |range: CompactedBlockAddressBalanceChanges| wallet_rows_of_range(range, wallet_addresses),
    )
    .await?;
    let mut recent = drop_recent_rows_covered_by_ranges(recent_zone.rows, compacted_zone.spans);
    sort_recent_newest_first(&mut recent);
    let mut compacted = compacted_zone.rows;
    sort_compacted_newest_first(&mut compacted);
    Ok(ZonesRead {
        recent,
        compacted,
        proved_height: floor,
    })
}

/// What a paged zone kept, and what it saw before the wallet filter.
#[derive(Debug, PartialEq, Eq)]
struct PagedZone<R> {
    rows: Vec<R>,
    /// The first and last block height of every item the zone returned,
    /// network-wide (before the wallet filter).
    spans: Vec<(BlockHeight, BlockHeight)>,
}

/// Fetch every page of a height-keyed query, starting at height 0, keeping
/// only what `keep` returns for each item.
///
/// `fetch_page(start)` returns the items at or after `start`, oldest first,
/// up to `page_limit` (the server's page limit), with the height its proof
/// was verified at; `height_span_of` gives an item's first and last block
/// height. Every page is taken through [`fetch_page_at_floor`], so it is
/// proved at or above `floor` and raises `floor` to its own height. Each
/// page is passed through `keep` as it arrives and dropped before the next
/// one is fetched, so memory holds one page plus the kept rows and the
/// items' height spans. The cursor advances from the full page, kept or
/// not: the next page starts one block after the page's highest last
/// height.
///
/// Paging stops on an empty page; on a short page (fewer than `page_limit`
/// items: at its proved height nothing is left past it, so no further
/// request is made); or when a page would not move the cursor forward (a
/// server that ignores the start height, or a height at `u64::MAX`), whose
/// items hold nothing past what was already read and are dropped.
async fn fetch_pages_from_genesis<T, R, F, Fut>(
    floor: &mut BlockHeight,
    page_limit: usize,
    mut fetch_page: F,
    height_span_of: impl Fn(&T) -> (BlockHeight, BlockHeight),
    mut keep: impl FnMut(T) -> Vec<R>,
) -> Result<PagedZone<R>, PlatformWalletError>
where
    F: FnMut(BlockHeight) -> Fut,
    Fut: Future<Output = Result<ProvedPage<T>, PlatformWalletError>>,
{
    let mut cursor: BlockHeight = 0;
    let mut zone = PagedZone {
        rows: Vec::new(),
        spans: Vec::new(),
    };
    loop {
        let page = fetch_page_at_floor(&mut fetch_page, cursor, floor).await?;
        let item_count = page.len();
        let Some(page_highest) = page.iter().map(|item| height_span_of(item).1).max() else {
            break;
        };
        let next_cursor = page_highest.saturating_add(1);
        if next_cursor <= cursor {
            break;
        }
        for item in page {
            zone.spans.push(height_span_of(&item));
            zone.rows.extend(keep(item));
        }
        if item_count < page_limit {
            break;
        }
        cursor = next_cursor;
    }
    Ok(zone)
}

/// Request the page at `cursor` until it is proved at or above `floor`
/// ([`raised_floor`]), at most [`BALANCE_HISTORY_PAGE_ATTEMPTS`] times, and
/// raise `floor` to its proved height. A page below the floor is never
/// used: when every attempt is below it, the read fails with
/// [`PlatformWalletError::BalanceHistoryInconsistentHeights`] rather than
/// return a partial history.
async fn fetch_page_at_floor<T, F, Fut>(
    fetch_page: &mut F,
    cursor: BlockHeight,
    floor: &mut BlockHeight,
) -> Result<Vec<T>, PlatformWalletError>
where
    F: FnMut(BlockHeight) -> Fut,
    Fut: Future<Output = Result<ProvedPage<T>, PlatformWalletError>>,
{
    let mut proved_height = 0;
    for _ in 0..BALANCE_HISTORY_PAGE_ATTEMPTS {
        let page = fetch_page(cursor).await?;
        if let Some(raised) = raised_floor(*floor, page.proved_height) {
            *floor = raised;
            return Ok(page.items);
        }
        proved_height = page.proved_height;
    }
    Err(PlatformWalletError::BalanceHistoryInconsistentHeights {
        attempts: BALANCE_HISTORY_PAGE_ATTEMPTS,
        required_height: *floor,
        proved_height,
    })
}

/// The floor after a page proved at `proved_height`, or `None` when the
/// page is below `floor` and must not be used. A page at or above the floor
/// raises it to its own height; the floor never goes down.
fn raised_floor(floor: BlockHeight, proved_height: BlockHeight) -> Option<BlockHeight> {
    (proved_height >= floor).then_some(proved_height)
}

/// Drop every recent row whose block lies inside one of `range_spans`, the
/// `[start, end]` spans of every compacted range returned (network-wide,
/// whether or not a range holds a wallet row).
///
/// A block inside a compacted range has all its changes merged into that
/// range, so the range already shows the row (merged with the range's other
/// blocks); keeping it in the recent rows too would show it twice. Every
/// compacted range is kept, so no block is lost, including the block whose
/// execution triggered the compaction, which Drive writes only into the
/// range. The cost is per-block detail for superseded recent blocks.
fn drop_recent_rows_covered_by_ranges(
    recent: Vec<AddressBalanceChangeEntry>,
    mut range_spans: Vec<(BlockHeight, BlockHeight)>,
) -> Vec<AddressBalanceChangeEntry> {
    if range_spans.is_empty() {
        return recent;
    }
    range_spans.sort_unstable();
    // Merge overlapping or touching spans so one lookup decides each row.
    let mut coverage: Vec<(BlockHeight, BlockHeight)> = Vec::with_capacity(range_spans.len());
    for (start, end) in range_spans {
        match coverage.last_mut() {
            Some((_, last_end)) if start <= last_end.saturating_add(1) => {
                *last_end = (*last_end).max(end);
            }
            _ => coverage.push((start, end)),
        }
    }
    recent
        .into_iter()
        .filter(|entry| {
            let height = entry.block_height;
            let after = coverage.partition_point(|(start, _)| *start <= height);
            let covering = after.checked_sub(1).and_then(|index| coverage.get(index));
            !matches!(covering, Some((_, end)) if height <= *end)
        })
        .collect()
}

/// The changes of one recent-zone block that touch `wallet_addresses`.
fn wallet_rows_of_block(
    block: BlockAddressBalanceChanges,
    wallet_addresses: &BTreeSet<PlatformAddress>,
) -> Vec<AddressBalanceChangeEntry> {
    let block_height = block.block_height;
    block
        .changes
        .into_iter()
        .filter(|(address, _)| wallet_addresses.contains(address))
        .map(|(address, operation)| AddressBalanceChangeEntry {
            block_height,
            address,
            change: match operation {
                CreditOperation::SetCredits(credits) => AddressBalanceChange::Set(credits),
                CreditOperation::AddToCredits(credits) => AddressBalanceChange::Added(credits),
            },
        })
        .collect()
}

/// The changes of one compacted range that touch `wallet_addresses`.
fn wallet_rows_of_range(
    range: CompactedBlockAddressBalanceChanges,
    wallet_addresses: &BTreeSet<PlatformAddress>,
) -> Vec<CompactedAddressBalanceChangeEntry> {
    let start_block_height = range.start_block_height;
    let end_block_height = range.end_block_height;
    range
        .changes
        .into_iter()
        .filter(|(address, _)| wallet_addresses.contains(address))
        .map(|(address, operation)| CompactedAddressBalanceChangeEntry {
            start_block_height,
            end_block_height,
            address,
            change: match operation {
                BlockAwareCreditOperation::SetCredits(credits) => {
                    CompactedAddressBalanceChange::SetFinal(credits)
                }
                BlockAwareCreditOperation::AddToCreditsOperations(additions) => {
                    CompactedAddressBalanceChange::Additions(additions.into_iter().rev().collect())
                }
            },
        })
        .collect()
}

/// Newest block first, then by address.
fn sort_recent_newest_first(entries: &mut [AddressBalanceChangeEntry]) {
    entries.sort_by(|a, b| {
        (Reverse(a.block_height), &a.address).cmp(&(Reverse(b.block_height), &b.address))
    });
}

/// Newest range first (by range end, then range start), then by address.
fn sort_compacted_newest_first(entries: &mut [CompactedAddressBalanceChangeEntry]) {
    entries.sort_by(|a, b| {
        (
            Reverse(a.end_block_height),
            Reverse(a.start_block_height),
            &a.address,
        )
            .cmp(&(
                Reverse(b.end_block_height),
                Reverse(b.start_block_height),
                &b.address,
            ))
    });
}

#[cfg(test)]
mod tests;
