//! Balance change history of the wallet's platform payment addresses across Platform's
//! recent (per-block) and compacted (merged block-range) zones.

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
    Set(Credits),
    Added(Credits),
}

/// One balance change of a wallet address in the recent zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressBalanceChangeEntry {
    pub block_height: BlockHeight,
    pub address: PlatformAddress,
    pub change: AddressBalanceChange,
}

/// How a compacted block range changed an address's balance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompactedAddressBalanceChange {
    SetFinal(Credits),
    Additions(Vec<(BlockHeight, Credits)>),
}

impl CompactedAddressBalanceChange {
    /// Credits represented by this range (`SetFinal` value, or saturating sum of `Additions`).
    pub fn credits(&self) -> Credits {
        match self {
            Self::SetFinal(credits) => *credits,
            Self::Additions(additions) => saturating_sum_credits(additions.iter().map(|(_, c)| *c)),
        }
    }
}

/// One compacted balance change of a wallet address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactedAddressBalanceChangeEntry {
    pub start_block_height: BlockHeight,
    pub end_block_height: BlockHeight,
    pub address: PlatformAddress,
    pub change: CompactedAddressBalanceChange,
}

/// Balance change history of a wallet's platform addresses from [`PlatformAddressWallet::balance_history`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressBalanceHistory {
    pub network: Network,
    pub recent: Vec<AddressBalanceChangeEntry>,
    pub compacted: Vec<CompactedAddressBalanceChangeEntry>,
    pub proved_height: BlockHeight,
}

impl PlatformAddressWallet {
    /// Fetch balance changes for every platform address of this wallet (`P2pkh` + `P2pqkh`).
    pub async fn balance_history(
        &self,
        include_compacted: bool,
        min_proved_height: BlockHeight,
    ) -> Result<AddressBalanceHistory, PlatformWalletError> {
        let mut addrs = self.all_accounts_address_set().await?;
        addrs.extend(self.p2pqkh_addresses().into_iter().map(|r| r.address()));
        self.balance_history_of(addrs, include_compacted, min_proved_height)
            .await
    }

    /// Fetch [`Self::balance_history`] restricted to the wallet's `P2pkh` addresses (20-byte hashes).
    pub async fn p2pkh_balance_history(
        &self,
        include_compacted: bool,
        min_proved_height: BlockHeight,
    ) -> Result<AddressBalanceHistory, PlatformWalletError> {
        let addrs = self.all_accounts_address_set().await?;
        self.balance_history_of(addrs, include_compacted, min_proved_height)
            .await
    }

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
            |start| async move {
                let (page, meta) = RecentAddressBalanceChanges::fetch_with_metadata(
                    sdk,
                    RecentAddressBalanceChangesQuery::new(start),
                    None,
                )
                .await?;
                Ok(ProvedPage {
                    items: page
                        .map(RecentAddressBalanceChanges::into_inner)
                        .unwrap_or_default(),
                    proved_height: meta.height,
                })
            },
            |start| async move {
                let (page, meta) = RecentCompactedAddressBalanceChanges::fetch_with_metadata(
                    sdk,
                    RecentCompactedAddressBalanceChangesQuery::new(start),
                    None,
                )
                .await?;
                Ok(ProvedPage {
                    items: page
                        .map(RecentCompactedAddressBalanceChanges::into_inner)
                        .unwrap_or_default(),
                    proved_height: meta.height,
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

    async fn all_accounts_address_set(
        &self,
    ) -> Result<BTreeSet<PlatformAddress>, PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        let info = wm.get_wallet_info(&self.wallet_id).ok_or_else(|| {
            PlatformWalletError::WalletNotFound(format!(
                "Wallet {:?} not found in wallet manager",
                hex::encode(self.wallet_id)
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

/// Per-page retry budget for obtaining a proof at or above the monotonic height floor.
const BALANCE_HISTORY_PAGE_ATTEMPTS: usize = 3;

struct ProvedPage<T> {
    items: Vec<T>,
    proved_height: BlockHeight,
}

#[derive(Debug, Clone, Copy)]
struct ZonePageLimits {
    recent: usize,
    compacted: usize,
}

impl ZonePageLimits {
    fn of(pv: &PlatformVersion) -> Self {
        let q = &pv.drive_abci.query.address_funds_queries;
        Self {
            recent: usize::from(q.recent_address_balance_changes_max_blocks),
            compacted: usize::from(q.recent_compacted_address_balance_changes_max_ranges),
        }
    }
}

#[derive(Debug)]
struct ZonesRead {
    recent: Vec<AddressBalanceChangeEntry>,
    compacted: Vec<CompactedAddressBalanceChangeEntry>,
    proved_height: BlockHeight,
}

/// Page the recent zone and (optionally) the compacted zone under a single monotonic height floor,
/// deduplicating recent rows covered by any compacted range and sorting newest first.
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
        |b: &BlockAddressBalanceChanges| (b.block_height, b.block_height),
        |b| wallet_rows_of_block(b, wallet_addresses),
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
        |r: &CompactedBlockAddressBalanceChanges| (r.start_block_height, r.end_block_height),
        |r| wallet_rows_of_range(r, wallet_addresses),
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

#[derive(Debug, PartialEq, Eq)]
struct PagedZone<R> {
    rows: Vec<R>,
    spans: Vec<(BlockHeight, BlockHeight)>,
}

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
        let Some(highest) = page.iter().map(|i| height_span_of(i).1).max() else {
            break;
        };
        let next_cursor = highest.saturating_add(1);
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

fn raised_floor(floor: BlockHeight, proved_height: BlockHeight) -> Option<BlockHeight> {
    (proved_height >= floor).then_some(proved_height)
}

/// Drop recent rows whose block height falls inside any network-wide compacted span.
fn drop_recent_rows_covered_by_ranges(
    recent: Vec<AddressBalanceChangeEntry>,
    mut range_spans: Vec<(BlockHeight, BlockHeight)>,
) -> Vec<AddressBalanceChangeEntry> {
    if range_spans.is_empty() {
        return recent;
    }
    range_spans.sort_unstable();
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
            let h = entry.block_height;
            let after = coverage.partition_point(|(s, _)| *s <= h);
            let cov = after.checked_sub(1).and_then(|i| coverage.get(i));
            !matches!(cov, Some((_, end)) if h <= *end)
        })
        .collect()
}

fn wallet_rows_of_block(
    block: BlockAddressBalanceChanges,
    wallet_addresses: &BTreeSet<PlatformAddress>,
) -> Vec<AddressBalanceChangeEntry> {
    let block_height = block.block_height;
    block
        .changes
        .into_iter()
        .filter(|(a, _)| wallet_addresses.contains(a))
        .map(|(address, op)| AddressBalanceChangeEntry {
            block_height,
            address,
            change: match op {
                CreditOperation::SetCredits(c) => AddressBalanceChange::Set(c),
                CreditOperation::AddToCredits(c) => AddressBalanceChange::Added(c),
            },
        })
        .collect()
}

fn wallet_rows_of_range(
    range: CompactedBlockAddressBalanceChanges,
    wallet_addresses: &BTreeSet<PlatformAddress>,
) -> Vec<CompactedAddressBalanceChangeEntry> {
    let (start_block_height, end_block_height) = (range.start_block_height, range.end_block_height);
    range
        .changes
        .into_iter()
        .filter(|(a, _)| wallet_addresses.contains(a))
        .map(|(address, op)| CompactedAddressBalanceChangeEntry {
            start_block_height,
            end_block_height,
            address,
            change: match op {
                BlockAwareCreditOperation::SetCredits(c) => {
                    CompactedAddressBalanceChange::SetFinal(c)
                }
                BlockAwareCreditOperation::AddToCreditsOperations(adds) => {
                    CompactedAddressBalanceChange::Additions(adds.into_iter().rev().collect())
                }
            },
        })
        .collect()
}

fn sort_recent_newest_first(entries: &mut [AddressBalanceChangeEntry]) {
    entries.sort_by(|a, b| {
        (Reverse(a.block_height), &a.address).cmp(&(Reverse(b.block_height), &b.address))
    });
}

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
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use key_wallet::bip32::ChildIndex;
    use key_wallet::managed_account::managed_platform_account::ManagedPlatformAccount;
    use tokio::sync::RwLock;

    use super::*;
    use crate::test_support::platform_address_wallet_in;
    use crate::wallet::platform_addresses::test_harness::{
        empty_platform_pool, p2pkh, p2pkh_raw, pool_entry_for, wallet_manager_with_empty_wallet,
    };

    type RecentMap = Vec<(BlockHeight, Vec<BlockAddressBalanceChanges>)>;
    type CompactMap = Vec<(BlockHeight, Vec<CompactedBlockAddressBalanceChanges>)>;

    fn add_op(b: u8, c: u64) -> (PlatformAddress, CreditOperation) {
        (p2pkh(b), CreditOperation::AddToCredits(c))
    }

    fn set_op(b: u8, c: u64) -> (PlatformAddress, CreditOperation) {
        (p2pkh(b), CreditOperation::SetCredits(c))
    }

    fn c_set(b: u8, c: u64) -> (PlatformAddress, BlockAwareCreditOperation) {
        (p2pkh(b), BlockAwareCreditOperation::SetCredits(c))
    }

    fn c_adds(b: u8, ops: &[(u64, u64)]) -> (PlatformAddress, BlockAwareCreditOperation) {
        let map: BTreeMap<_, _> = ops.iter().copied().collect();
        (
            p2pkh(b),
            BlockAwareCreditOperation::AddToCreditsOperations(map),
        )
    }

    fn rblock(
        block_height: BlockHeight,
        changes: impl IntoIterator<Item = (PlatformAddress, CreditOperation)>,
    ) -> BlockAddressBalanceChanges {
        BlockAddressBalanceChanges {
            block_height,
            changes: changes.into_iter().collect(),
        }
    }

    fn crange(
        start_block_height: BlockHeight,
        end_block_height: BlockHeight,
        changes: impl IntoIterator<Item = (PlatformAddress, BlockAwareCreditOperation)>,
    ) -> CompactedBlockAddressBalanceChanges {
        CompactedBlockAddressBalanceChanges {
            start_block_height,
            end_block_height,
            changes: changes.into_iter().collect(),
        }
    }

    fn crow(s: BlockHeight, e: BlockHeight, c: u64) -> CompactedAddressBalanceChangeEntry {
        CompactedAddressBalanceChangeEntry {
            start_block_height: s,
            end_block_height: e,
            address: p2pkh(1),
            change: CompactedAddressBalanceChange::SetFinal(c),
        }
    }

    fn rrow(h: BlockHeight, c: u64) -> AddressBalanceChangeEntry {
        AddressBalanceChangeEntry {
            block_height: h,
            address: p2pkh(1),
            change: AddressBalanceChange::Added(c),
        }
    }

    fn limits() -> ZonePageLimits {
        ZonePageLimits::of(PlatformVersion::latest())
    }

    fn proved<T>(items: Vec<T>, proved_height: BlockHeight) -> ProvedPage<T> {
        ProvedPage {
            items,
            proved_height,
        }
    }

    fn page_at<T: Clone>(pages: &[(BlockHeight, Vec<T>)], s: BlockHeight, h: u64) -> ProvedPage<T> {
        let items = pages.iter().find(|(k, _)| *k == s).map(|(_, v)| v.clone());
        proved(items.unwrap_or_default(), h)
    }

    async fn run_pages<T, R>(
        floor: &mut BlockHeight,
        limit: usize,
        mut f: impl FnMut(BlockHeight) -> Result<ProvedPage<T>, PlatformWalletError>,
        span: impl Fn(&T) -> (BlockHeight, BlockHeight),
        keep: impl FnMut(T) -> Vec<R>,
    ) -> Result<PagedZone<R>, PlatformWalletError> {
        let fetch = |s| {
            let r = f(s);
            async move { r }
        };
        fetch_pages_from_genesis(floor, limit, fetch, span, keep).await
    }

    async fn run_u64_pages(
        floor: &mut BlockHeight,
        limit: usize,
        f: impl FnMut(BlockHeight) -> Result<ProvedPage<u64>, PlatformWalletError>,
    ) -> Result<PagedZone<u64>, PlatformWalletError> {
        run_pages(floor, limit, f, |h: &u64| (*h, *h), |h| vec![h]).await
    }

    async fn run_hist(
        wallet: &BTreeSet<PlatformAddress>,
        compacted: bool,
        min_h: BlockHeight,
        mut rf: impl FnMut(BlockHeight) -> ProvedPage<BlockAddressBalanceChanges>,
        mut cf: impl FnMut(BlockHeight) -> ProvedPage<CompactedBlockAddressBalanceChanges>,
    ) -> Result<ZonesRead, PlatformWalletError> {
        let r = |s| {
            let p = rf(s);
            async move { Ok(p) }
        };
        let c = |s| {
            let p = cf(s);
            async move { Ok(p) }
        };
        wallet_balance_history(wallet, compacted, min_h, limits(), r, c).await
    }

    async fn run_maps(
        w: &BTreeSet<PlatformAddress>,
        r: &RecentMap,
        rh: u64,
        c: &CompactMap,
        ch: u64,
    ) -> ZonesRead {
        run_hist(w, true, 0, |s| page_at(r, s, rh), |s| page_at(c, s, ch))
            .await
            .expect("zones")
    }

    #[test]
    fn should_filter_sort_and_drop_covered_rows() {
        let w = BTreeSet::from([p2pkh(1), p2pkh(2)]);
        let recent_in = [
            rblock(10, [set_op(1, 100), add_op(9, 1)]),
            rblock(12, [add_op(2, 3), add_op(1, 4)]),
        ];
        let mut recent: Vec<_> = recent_in
            .into_iter()
            .flat_map(|b| wallet_rows_of_block(b, &w))
            .collect();
        sort_recent_newest_first(&mut recent);
        let order: Vec<_> = recent.iter().map(|e| (e.block_height, e.address)).collect();
        assert_eq!(order, vec![(12, p2pkh(1)), (12, p2pkh(2)), (10, p2pkh(1))]);
        assert_eq!(recent[2].change, AddressBalanceChange::Set(100));

        let w = BTreeSet::from([p2pkh(1), p2pkh(3)]);
        let comp_in = [
            crange(1, 5, [c_set(1, 50), c_set(2, 60)]),
            crange(6, 9, [c_adds(3, &[(6, 10), (8, 20)])]),
        ];
        let mut comp: Vec<_> = comp_in
            .into_iter()
            .flat_map(|r| wallet_rows_of_range(r, &w))
            .collect();
        sort_compacted_newest_first(&mut comp);
        assert_eq!(
            comp,
            vec![
                CompactedAddressBalanceChangeEntry {
                    start_block_height: 6,
                    end_block_height: 9,
                    address: p2pkh(3),
                    change: CompactedAddressBalanceChange::Additions(vec![(8, 20), (6, 10)]),
                },
                crow(1, 5, 50),
            ]
        );
        assert_eq!(comp[0].change.credits(), 30);
        assert_eq!(comp[1].change.credits(), 50);

        let rows = vec![
            rrow(4, 1),
            rrow(5, 2),
            rrow(9, 3),
            rrow(10, 4),
            rrow(13, 5),
            rrow(20, 6),
        ];
        let kept = drop_recent_rows_covered_by_ranges(rows.clone(), vec![(10, 12), (1, 4), (5, 9)]);
        assert_eq!(kept, vec![rrow(13, 5), rrow(20, 6)]);
        assert_eq!(
            drop_recent_rows_covered_by_ranges(rows.clone(), vec![]),
            rows
        );
        assert_eq!(raised_floor(12, 12), Some(12));
        assert_eq!(raised_floor(12, 13), Some(13));
        assert_eq!(raised_floor(12, 11), None);
    }

    #[tokio::test]
    async fn should_page_from_genesis_and_retry_lagging_pages() {
        type PageFixture<'a> = (u64, &'a [u64], u64);
        type PagingCase<'a> = (usize, &'a [PageFixture<'a>], u64, &'a [u64], &'a [u64], u64);

        let cases: &[PagingCase<'_>] = &[
            (
                2,
                &[(0, &[3, 5], 20), (6, &[8, 9], 21)],
                0,
                &[3, 5, 8, 9],
                &[0, 6, 10],
                21,
            ),
            (3, &[(0, &[3, 5], 20)], 0, &[3, 5], &[0], 20),
            (2, &[(0, &[3, 5], 10), (6, &[9], 10)], 9, &[9], &[0, 6], 10),
            (
                1,
                &[(0, &[u64::MAX], 10), (u64::MAX, &[u64::MAX], 10)],
                0,
                &[u64::MAX],
                &[0, u64::MAX],
                10,
            ),
        ];
        for &(lim, pages, only, exp_rows, exp_reqs, exp_floor) in cases {
            let req = RefCell::new(Vec::new());
            let mut floor = 0;
            let fetch = |s| {
                req.borrow_mut().push(s);
                let found = pages.iter().find(|(k, _, _)| *k == s);
                let (it, h) = found
                    .map(|(_, v, h)| (v.to_vec(), *h))
                    .unwrap_or((vec![], exp_floor));
                Ok(proved(it, h))
            };
            let keep = |h| {
                if only == 0 || h == only {
                    vec![h]
                } else {
                    vec![]
                }
            };
            let z = run_pages(&mut floor, lim, fetch, |h: &u64| (*h, *h), keep)
                .await
                .expect("ok");
            assert_eq!(z.rows.as_slice(), exp_rows);
            assert_eq!(req.borrow().as_slice(), exp_reqs);
            assert_eq!(floor, exp_floor);
        }

        // Stuck cursor, range-end advance, and error propagation.
        let req = RefCell::new(Vec::new());
        let z = run_u64_pages(&mut 0, 2, |s| {
            req.borrow_mut().push(s);
            Ok(proved(vec![2, 4], 10))
        })
        .await
        .expect("ok");
        assert_eq!((z.rows, req.into_inner()), (vec![2, 4], vec![0, 5]));

        let req = RefCell::new(Vec::new());
        let fetch_r = |s| {
            req.borrow_mut().push(s);
            Ok(proved(
                if s == 0 {
                    vec![(1u64, 5u64), (6, 9)]
                } else {
                    vec![]
                },
                10,
            ))
        };
        let z = run_pages(&mut 0, 2, fetch_r, |r: &(u64, u64)| *r, |r| vec![r])
            .await
            .expect("ok");
        assert_eq!(z.spans, vec![(1, 5), (6, 9)]);
        assert_eq!(req.into_inner(), vec![0, 10]);

        let err = run_u64_pages(&mut 0, 2, |_| {
            Err(PlatformWalletError::AddressSync("offline".into()))
        })
        .await;
        assert!(matches!(err, Err(PlatformWalletError::AddressSync(_))));

        // Floor retry succeeds on attempt 2; permanent lag fails after BALANCE_HISTORY_PAGE_ATTEMPTS.
        let (req, tries) = (RefCell::new(Vec::new()), Cell::new(0usize));
        let mut floor = 12;
        let z = run_u64_pages(&mut floor, 2, |s| {
            req.borrow_mut().push(s);
            tries.set(tries.get() + 1);
            Ok(proved(vec![3], if tries.get() == 1 { 11 } else { 13 }))
        })
        .await
        .expect("retries");
        assert_eq!((z.rows, req.into_inner(), floor), (vec![3], vec![0, 0], 13));

        let cnt = Cell::new(0usize);
        let mut floor = 12;
        let res = run_u64_pages(&mut floor, 2, |_| {
            cnt.set(cnt.get() + 1);
            Ok(proved(vec![3], 11))
        })
        .await;
        assert_inconsistent(res, 12, 11);
        assert_eq!((cnt.get(), floor), (BALANCE_HISTORY_PAGE_ATTEMPTS, 12));
    }

    fn assert_inconsistent<T: std::fmt::Debug>(
        res: Result<T, PlatformWalletError>,
        req: u64,
        proved_h: u64,
    ) {
        assert!(
            matches!(
                res,
                Err(PlatformWalletError::BalanceHistoryInconsistentHeights {
                    attempts: BALANCE_HISTORY_PAGE_ATTEMPTS,
                    required_height,
                    proved_height,
                }) if required_height == req && proved_height == proved_h
            ),
            "expected BalanceHistoryInconsistentHeights({req}, {proved_h})"
        );
    }

    #[tokio::test]
    async fn should_reconcile_zones_and_enforce_floor_across_continuations_and_seeded_reads() {
        let w = BTreeSet::from([p2pkh(1)]);

        // Compaction-block dedup, disjoint keep, non-wallet range coverage, ordering, skip compacted.
        let r1: RecentMap = vec![(
            0,
            vec![rblock(10, [add_op(1, 5)]), rblock(11, [add_op(2, 9)])],
        )];
        let c1_ops = [c_adds(1, &[(10, 5), (12, 7)]), c_adds(2, &[(11, 9)])];
        let c1: CompactMap = vec![(0, vec![crange(10, 12, c1_ops)])];
        let out = run_maps(&w, &r1, 11, &c1, 12).await;
        assert!(out.recent.is_empty());
        assert_eq!(
            out.compacted[0].change,
            CompactedAddressBalanceChange::Additions(vec![(12, 7), (10, 5)])
        );

        let r2: RecentMap = vec![(
            0,
            vec![rblock(10, [add_op(1, 5)]), rblock(12, [add_op(1, 6)])],
        )];
        let c2: CompactMap = vec![(0, vec![crange(3, 9, [c_set(1, 40)])])];
        let out = run_maps(&w, &r2, 12, &c2, 12).await;
        assert_eq!(out.recent, vec![rrow(12, 6), rrow(10, 5)]);
        assert_eq!(out.compacted, vec![crow(3, 9, 40)]);

        let top: RecentMap = vec![(0, vec![rblock(12, [add_op(1, 6)])])];
        let other_cov: CompactMap = vec![(0, vec![crange(10, 12, [c_set(2, 3)])])];
        let out = run_maps(&w, &top, 12, &other_cov, 12).await;
        assert!(out.recent.is_empty() && out.compacted.is_empty());

        let calls = RefCell::new(Vec::new());
        fn rec_empty<'a, T>(
            calls: &'a RefCell<Vec<(&'static str, BlockHeight)>>,
            tag: &'static str,
        ) -> impl Fn(BlockHeight) -> ProvedPage<T> + 'a {
            move |s| {
                calls.borrow_mut().push((tag, s));
                proved(vec![], 10)
            }
        }
        let (rf, cf) = (rec_empty(&calls, "recent"), rec_empty(&calls, "compacted"));
        run_hist(&w, true, 0, rf, cf).await.expect("order");
        assert_eq!(calls.into_inner(), vec![("recent", 0), ("compacted", 0)]);

        let comp_called = Cell::new(false);
        let rf_top = |s| page_at(&top, s, 12);
        let cf_skip = |_| {
            comp_called.set(true);
            proved(vec![], 12)
        };
        let out = run_hist(&w, false, 0, rf_top, cf_skip).await.expect("skip");
        assert!(!comp_called.get() && out.recent == vec![rrow(12, 6)] && out.compacted.is_empty());

        // Compacted retry catches up; permanent lag does not restart recent; seeded floor works.
        let c_req = RefCell::new(Vec::new());
        let catch: CompactMap = vec![(0, vec![crange(10, 12, [c_adds(1, &[(12, 7)])])])];
        let cf_retry = |s| {
            c_req.borrow_mut().push(s);
            if c_req.borrow().len() == 1 {
                proved(vec![], 11)
            } else {
                page_at(&catch, s, 12)
            }
        };
        fn e12<T>(_: BlockHeight) -> ProvedPage<T> {
            proved(vec![], 12)
        }
        let out = run_hist(&w, true, 0, e12, cf_retry).await.expect("ok");
        assert_eq!((out.compacted.len(), c_req.into_inner()), (1, vec![0, 0]));

        let (r_req, c_cnt) = (RefCell::new(Vec::new()), Cell::new(0usize));
        let rf_rec = |s| {
            r_req.borrow_mut().push(s);
            page_at(&top, s, 12)
        };
        let cf_lag = |_| {
            c_cnt.set(c_cnt.get() + 1);
            proved(vec![], 11)
        };
        assert_inconsistent(run_hist(&w, true, 0, rf_rec, cf_lag).await, 12, 11);
        assert_eq!(r_req.into_inner(), vec![0]);
        assert_eq!(c_cnt.get(), BALANCE_HISTORY_PAGE_ATTEMPTS);

        let first = run_hist(&w, false, 0, rf_top, e12).await.expect("read 1");
        let r_cnt = Cell::new(0usize);
        let rf_seed = |s| {
            r_cnt.set(r_cnt.get() + 1);
            if r_cnt.get() == 1 {
                proved(vec![], 11)
            } else {
                page_at(&top, s, 12)
            }
        };
        let cf2 = |s| page_at(&c2, s, 12);
        let second = run_hist(&w, true, first.proved_height, rf_seed, cf2)
            .await
            .expect("read 2");
        assert_eq!(second.recent, vec![rrow(12, 6)]);
        assert_eq!(second.compacted, vec![crow(3, 9, 40)]);
        assert_eq!(r_cnt.get(), 2);

        let lag = run_hist(&w, false, 50, e12, e12).await;
        assert_inconsistent(lag, 50, 12);

        // Empty continuation after a full compacted page is checked against floor.
        let lim = BlockHeight::try_from(limits().compacted).expect("fits");
        let full: Vec<_> = (1..=lim).map(|h| crange(h, h, [c_set(2, 1)])).collect();
        let cont = lim + 1;
        let tail = crange(cont, cont + 4, [c_set(1, 40)]);
        let c_req = RefCell::new(Vec::new());
        let cf_cont = |s| {
            c_req.borrow_mut().push(s);
            match (s, c_req.borrow().len()) {
                (0, _) => proved(full.clone(), 100),
                (_, 2) => proved(vec![], 99),
                _ => proved(vec![tail.clone()], 100),
            }
        };
        let e100 = |_| proved(vec![], 100);
        let ZonesRead { compacted, .. } = run_hist(&w, true, 0, e100, cf_cont).await.expect("ok");
        assert_eq!(compacted, vec![crow(cont, cont + 4, 40)]);
        assert_eq!(c_req.into_inner(), vec![0, cont, cont]);
    }

    async fn sdk_wallet_with_zones(byte: u8, r_h: u64, c_h: u64) -> PlatformAddressWallet {
        let mut sdk = dash_sdk::Sdk::new_mock();
        let rq = RecentAddressBalanceChangesQuery::new(0);
        let cq = RecentCompactedAddressBalanceChangesQuery::new(0);
        let r_val = RecentAddressBalanceChanges(vec![rblock(12, [add_op(byte, 500)])]);
        let c_val = RecentCompactedAddressBalanceChanges(vec![crange(3, 9, [c_set(byte, 40)])]);
        sdk.mock().expect_fetch(rq, Some(r_val)).await.expect("r");
        sdk.mock().expect_fetch(cq, Some(c_val)).await.expect("c");
        sdk.mock()
            .set_response_height_for::<RecentAddressBalanceChanges, _>(
                RecentAddressBalanceChangesQuery::new(0),
                r_h,
            )
            .set_response_height_for::<RecentCompactedAddressBalanceChanges, _>(
                RecentCompactedAddressBalanceChangesQuery::new(0),
                c_h,
            );
        let (mut wm, wid) = wallet_manager_with_empty_wallet();
        let p = empty_platform_pool(0);
        let mut a = ManagedPlatformAccount::new(ChildIndex::ZERO, ChildIndex::ZERO, p, false);
        a.set_address_credit_balance(p2pkh_raw(byte), 1_000, None);
        wm.get_wallet_info_mut(&wid)
            .expect("i")
            .core_wallet
            .accounts
            .insert_platform_account(a);
        platform_address_wallet_in(Arc::new(sdk), Arc::new(RwLock::new(wm)), wid)
    }

    #[tokio::test]
    async fn should_read_sdk_zones_collect_all_accounts_and_short_circuit_empty_wallet() {
        let hist = sdk_wallet_with_zones(0x42, 12, 13)
            .await
            .balance_history(true, 0)
            .await
            .expect("ok");
        assert_eq!(hist.proved_height, 13);
        assert_eq!(hist.recent[0].change, AddressBalanceChange::Added(500));
        assert_eq!(
            hist.compacted[0].change,
            CompactedAddressBalanceChange::SetFinal(40)
        );

        let lag = sdk_wallet_with_zones(0x42, 12, 11)
            .await
            .balance_history(true, 0)
            .await;
        assert_inconsistent(lag, 12, 11);

        let (mut wm, wid) = wallet_manager_with_empty_wallet();
        let accts = &mut wm
            .get_wallet_info_mut(&wid)
            .expect("i")
            .core_wallet
            .accounts;
        let mut pool = empty_platform_pool(0);
        pool.insert(pool_entry_for(0, 0x41, 0)).expect("row");
        accts.insert_platform_account(ManagedPlatformAccount::new(
            ChildIndex::ZERO,
            ChildIndex::ZERO,
            pool,
            false,
        ));
        let mut a1 = ManagedPlatformAccount::new(
            ChildIndex::new_const(1),
            ChildIndex::ZERO,
            empty_platform_pool(1),
            false,
        );
        a1.set_address_credit_balance(p2pkh_raw(0x42), 1_000, None);
        accts.insert_platform_account(a1);
        let sdk = Arc::new(dash_sdk::Sdk::new_mock());
        let w = platform_address_wallet_in(Arc::clone(&sdk), Arc::new(RwLock::new(wm)), wid);
        assert_eq!(
            w.all_accounts_address_set().await.expect("ok"),
            BTreeSet::from([p2pkh(0x41), p2pkh(0x42)])
        );

        let (ewm, ewid) = wallet_manager_with_empty_wallet();
        let ew = platform_address_wallet_in(sdk, Arc::new(RwLock::new(ewm)), ewid);
        for inc in [false, true] {
            let h = ew.balance_history(inc, 0).await.expect("no fetch");
            assert!(h.network == ew.network() && h.recent.is_empty() && h.compacted.is_empty());
        }
    }
}
