//! Asking for the pages of a private store's buckets together. A wallet reads every bucket it
//! tracks, most of them to find nothing new, so one page at a time costs a round trip per bucket.
//!
//! The reads go through their buckets in groups: the first page of each bucket of a group is
//! asked for at once, and only when all of them have answered is the first one processed. The
//! pages are then taken in bucket order, and a bucket of more than one page is read on one page
//! at a time, so what is kept, and in which order, is what one page at a time gives.
//!
//! No page is outstanding while another is processed. Opening an entry may wait for the host's
//! secure store, or read newer blocks from the network, and the SDK judges an answer only when it
//! is taken: one left waiting meanwhile could be refused as stale, and its node banned for it.

use std::collections::BTreeMap;
use std::future::Future;

use dash_sdk::platform::private_document_scan::MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES;
use futures::future::join_all;

use crate::error::PlatformWalletError;

/// How many buckets' pages a read of the key exchanges, or of the contact requests written under
/// them, asks for at once: as many as the wallet's reads of the other private stores keep in
/// flight. A page costs its node a proof, and the SDK spreads the reads over the nodes it uses,
/// three or four to each of its usual five, where a node's gateway takes ten at once from a
/// connection. It also bounds the pages held in memory, and those asked for in vain when one
/// fails.
pub(super) const MAX_BUCKET_PAGES_IN_FLIGHT: usize = MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES;

/// The first pages of a group of buckets, answered and not processed yet, each with the position
/// it was asked from.
pub(super) struct FirstPages<B, P>(BTreeMap<B, (u64, Result<P, PlatformWalletError>)>);

impl<B: Copy + Ord, P> FirstPages<B, P> {
    pub(super) fn none() -> Self {
        Self(BTreeMap::new())
    }

    /// For the loop that goes through `buckets`, at its `turn`, before it reads that bucket: where a
    /// group of `pages_in_flight` buckets starts, asks for the first page of each of them at once and
    /// waits for all. `first_page` gives the position a bucket is wanted from and the read of that
    /// page, or `None` for a bucket nothing is wanted of. A page that fails is an answer like any
    /// other: its error counts when the bucket's turn comes.
    ///
    /// With `pages_in_flight` zero no page is asked for ahead, and [`Self::page`] reads each by
    /// itself, as it does with one.
    pub(super) async fn ask_at<F>(
        &mut self,
        turn: usize,
        buckets: &[B],
        pages_in_flight: usize,
        first_page: impl Fn(B) -> Option<(u64, F)>,
    ) where
        F: Future<Output = Result<P, PlatformWalletError>>,
    {
        if !turn.is_multiple_of(pages_in_flight) {
            return;
        }
        let group = buckets.iter().skip(turn).take(pages_in_flight);
        let reads: Vec<_> = group
            .filter_map(|bucket| {
                let (position, page) = first_page(*bucket)?;
                Some(async move { (*bucket, (position, page.await)) })
            })
            .collect();
        self.0 = join_all(reads).await.into_iter().collect();
    }

    /// The page of `bucket` from `position`: the one asked for with its group, the first time it is
    /// wanted, and otherwise what `read` gives. It was not asked for from there when it is a later
    /// page of the bucket, or when the bucket's furthest behind reader was dropped since, which the
    /// readers left read from further on.
    pub(super) async fn page<F>(
        &mut self,
        bucket: B,
        position: u64,
        read: impl FnOnce() -> F,
    ) -> Result<P, PlatformWalletError>
    where
        F: Future<Output = Result<P, PlatformWalletError>>,
    {
        match self.0.remove(&bucket) {
            Some((asked_from, page)) if asked_from == position => page,
            _ => read().await,
        }
    }
}
