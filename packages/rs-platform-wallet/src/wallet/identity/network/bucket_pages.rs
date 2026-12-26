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

impl<B: Ord, P> FirstPages<B, P> {
    pub(super) fn none() -> Self {
        Self(BTreeMap::new())
    }

    /// Runs `reads`, each the page of a bucket from a position, at once, and waits for all of
    /// them. A page that fails is an answer like any other: its error counts when the bucket's
    /// turn comes.
    pub(super) async fn ask<F>(reads: Vec<(B, u64, F)>) -> Self
    where
        F: Future<Output = Result<P, PlatformWalletError>>,
    {
        let pages = reads
            .into_iter()
            .map(|(bucket, position, page)| async move { (bucket, (position, page.await)) });
        Self(join_all(pages).await.into_iter().collect())
    }

    /// The page of `bucket` from `position`, the first time it is wanted. `None` when it was not
    /// asked for from there: a later page of the bucket, or a bucket whose furthest behind reader
    /// was dropped since, which the readers left read from further on.
    pub(super) fn take(
        &mut self,
        bucket: B,
        position: u64,
    ) -> Option<Result<P, PlatformWalletError>> {
        let (asked_from, page) = self.0.remove(&bucket)?;
        (asked_from == position).then_some(page)
    }
}
