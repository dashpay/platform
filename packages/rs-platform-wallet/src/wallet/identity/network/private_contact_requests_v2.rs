//! DashPay private contact requests through a key exchange (`privateContactRequestV2`,
//! protocol version 16): reading the ones the wallet's identities sent and those written to
//! them. `dash_sdk::platform::dashpay` owns the type's format and its client conventions; the
//! wallet's part:
//!
//! - **Which buckets.** Each identity reads the 31 buckets of DashPay's store that bear the
//!   numbers of its 31 key exchange buckets (`private_contact_request_v2_buckets_to_read`),
//!   whether or not it keeps an exchange there, so the buckets it asks for do not tell which of
//!   them hold its exchanges. It asks for a page of each of them on every read, where the
//!   exchange reads page only the buckets whose counts moved: the node serving it sees the
//!   identity's bucket numbers on every read, not only when an exchange arrives. The pages are
//!   asked for a group of buckets at a time (`bucket_pages`) and taken in bucket order. An
//!   exchange's requests go to its own bucket, in both directions.
//! - **Recognising.** An identity follows two channels per exchange it keeps, its own requests
//!   and the counterparty's, by the tag keys the key exchange sync kept with the exchange. An
//!   entry is matched by its first bytes, with no secret; only a match takes the exchange's
//!   secret out of its wrap (`IdentityWallet::key_exchange_secret`), to open it.
//! - **Judging.** An identity judges an entry only once its exchanges are read to the entry's
//!   block ([`KeyExchangeBook::exchanges_read_to`]): an entry's exchange is appended no later
//!   than the entry, so one no channel matches by then is not the identity's. An identity whose
//!   exchanges no key exchange sync has read to the end yet reads nothing.
//! - **Keeping.** An entry that opens is kept, by its bucket and position: as the request it
//!   holds, or, when its bytes are not a request the type takes, as rejected, with why. A
//!   byte-identical copy of one kept, appended later at another position, opens as any match
//!   does, so the channel's counters follow it, and is not kept again: a request is kept once
//!   per entry hash. Its
//!   channel's highest counter opened is kept too, which gives the identity's next counter there
//!   and the counters expected next. A cursor per bucket moves only once a page has been
//!   processed and kept.
//!
//! Every outcome falls in one of four classes:
//!
//! | Class | What the reader does | Outcomes |
//! | --- | --- | --- |
//! | Opened | keeps it, its cursor moves past | a request, or a rejected one |
//! | Passed over | its cursor moves past | not a channel's, a copy of one opened or kept, a match that does not open |
//! | Not yet | the identity's cursor stops at it; a later read reads it again | above the height the exchanges are read to; matched while the host's secure store is locked; matched under an exchange whose kept secret does not reopen |
//! | Error | the read ends, no cursor moves past the page | a page or a store that fails |
//!
//! A node behind the one that served a bucket's first page, which serves no further entries, ends
//! that bucket's walk early: its cursor stays where the walk got to, and the entries left are
//! reported ([`PrivateContactRequestV2SyncReport::entries_not_served`]). An identity removed
//! while it is read, or loaded again, stops being read at the next page or bucket: no page is
//! asked for on its account after that, and nothing is taken for it from those asked for before.
//! The others go on.
//!
//! After a read, the newest request each counterparty wrote to an identity is tracked as its
//! contact request (`key_exchange_contacts`), also when the read ended early: what was kept
//! before then does not wait for the next one.
//!
//! Not done here: checking an auto-accept proof. Sending is
//! `private_contact_request_v2_send`'s.

use std::collections::{BTreeMap, BTreeSet};

use dash_sdk::platform::dashpay::{
    private_contact_request_v2_bucket, private_contact_request_v2_buckets_to_read,
    private_contact_request_v2_reader, PrivateContactRequestV2,
    PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
};
use dash_sdk::platform::private_document_entries::PrivateDocumentEntries;
use dash_sdk::platform::private_document_exchange::{
    ExchangeChannelId, ExchangeDocumentReader, ExchangeEntryMatch, ExchangeEntryOutcome,
    ExchangeSecret, ExchangeTagKey,
};
use dpp::dashcore::hashes::sha256;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::prelude::{DataContract, Identifier};
use platform_encryption::{key_exchange_column, private_document_exchange_entry_salt};

use super::bucket_pages::{FirstPages, MAX_BUCKET_PAGES_IN_FLIGHT};
use super::key_exchange_contacts::KeyExchangeContacts;
use super::key_exchanges::{
    identity_buckets, KeyExchangeReadDisposition, KeyExchangeSource, KeyExchangeSyncReport,
    KeyExchangesSynced,
};
use super::{dashpay_contract, ContactCryptoProvider, IdentityWallet, KeyExchangeCryptoProvider};
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{
    ExchangeDocumentCursorEntry, KeyExchangeChangeSet, KeyExchangeChannelCounterEntry,
    PrivateContactRequestV2Record,
};
use crate::error::PlatformWalletError;
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
use crate::wallet::identity::{
    BookIncarnation, ExchangeWriter, ManagedIdentity, PrivateContactRequestV2Contents,
    StoredKeyExchange, StoredPrivateContactRequestV2,
};

/// Where the reader reads DashPay's `privateContactRequestV2` store from: the network, through
/// the SDK, or a test's canned pages.
#[async_trait::async_trait]
pub(crate) trait PrivateContactRequestV2Source: Send + Sync {
    /// A proved page of `bucket` of the store of `contract_id`, from `start_position`, and the
    /// height of the block it is proved at.
    async fn page(
        &self,
        contract_id: Identifier,
        bucket: u16,
        start_position: u64,
    ) -> Result<(PrivateDocumentEntries, u64), PlatformWalletError>;
}

#[async_trait::async_trait]
impl PrivateContactRequestV2Source for dash_sdk::Sdk {
    async fn page(
        &self,
        contract_id: Identifier,
        bucket: u16,
        start_position: u64,
    ) -> Result<(PrivateDocumentEntries, u64), PlatformWalletError> {
        let (page, metadata) = self
            .fetch_private_contact_request_v2_page_with_metadata(
                contract_id,
                bucket,
                start_position,
            )
            .await?;
        Ok((page, metadata.height))
    }
}

/// What one read of the private contact requests through a key exchange found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrivateContactRequestV2SyncReport {
    /// Whether the read is complete, its own key exchange sync and what it tracked included, and
    /// whether the next one can get further.
    pub disposition: KeyExchangeReadDisposition,
    /// The buckets whose pages were read.
    pub buckets_read: Vec<u16>,
    /// Entries read, over all pages.
    pub entries_read: u64,
    /// Requests opened and kept, one per identity that kept one: not a copy of one kept, nor one
    /// for an identity removed meanwhile.
    pub requests_opened: u64,
    /// Entries that opened but are not a request the type takes: kept as rejected, counted as
    /// `requests_opened` is.
    pub requests_rejected: u64,
    /// Entries left for a later read: above the height an identity's exchanges are read to, or
    /// matched while their exchange's secret could not be had (see `wrapping_key_unavailable`).
    /// The identity's cursor of the bucket stops at the first, so the next read reads it again.
    pub entries_not_yet: u64,
    /// Whether an entry, or an exchange one may be under, was left for later because the host's
    /// secure store was locked.
    pub wrapping_key_unavailable: bool,
    /// The wallet's identities that read nothing: no key exchange sync has read every entry it
    /// counted in their buckets yet.
    pub identities_waiting_for_exchanges: Vec<Identifier>,
    /// Per bucket, the entries a page proved the bucket to hold past where its walk ended,
    /// because a later page came from a node behind: the next read reads them. Entries served
    /// and left for later are in `entries_not_yet`, not here.
    pub entries_not_served: BTreeMap<u16, u64>,
    /// The identities removed, or removed and loaded again, while the read read for them: nothing
    /// was read for them after that. One loaded again has a new book, which waits for a key
    /// exchange sync before the next read reads it.
    pub identities_replaced: Vec<Identifier>,
    /// The contact requests now tracked that were not before: from a new sender, or in place of
    /// an older request of theirs.
    pub contact_requests: Vec<ContactRequest>,
    /// The identities with a contact request, or something one carries, that the host did not
    /// store: the next read stores it.
    pub unpersisted_identities: Vec<Identifier>,
}

impl PrivateContactRequestV2SyncReport {
    /// Notes that the read left something.
    fn leaves(&mut self, left: KeyExchangeReadDisposition) {
        self.disposition = self.disposition.max(left);
    }

    /// Whether all it left is entries that arrived while it ran.
    fn left_only_newer_entries(&self) -> bool {
        self.disposition == KeyExchangeReadDisposition::ReadAgain
            && self.entries_not_yet > 0
            && self.entries_not_served.is_empty()
            && self.identities_waiting_for_exchanges.is_empty()
            && self.unpersisted_identities.is_empty()
            && self.identities_replaced.is_empty()
            && !self.wrapping_key_unavailable
    }

    /// Adds what `earlier`, the read right before this one, found. What is left is this one's word.
    fn follow(&mut self, earlier: Self) {
        self.buckets_read.extend(earlier.buckets_read);
        self.buckets_read.sort_unstable();
        self.buckets_read.dedup();
        self.entries_read += earlier.entries_read;
        self.requests_opened += earlier.requests_opened;
        self.requests_rejected += earlier.requests_rejected;
        let mut found = earlier.contact_requests;
        found.retain(|request| {
            // In whose place a newer one is tracked by now
            !self.contact_requests.iter().any(|newer| {
                (newer.sender_id, newer.recipient_id) == (request.sender_id, request.recipient_id)
            })
        });
        found.append(&mut self.contact_requests);
        self.contact_requests = found;
    }
}

/// How far a read got for one identity.
struct ReadFor {
    owner_id: Identifier,
    book: BookIncarnation,
    exchanges_to: u64,
    /// Per bucket read, the block every request in it is read to. `None` where the read saw an
    /// entry it left: one above the height the exchanges are read to, one whose secret was not
    /// had, or one a node behind did not serve.
    buckets_to: BTreeMap<u16, Option<u64>>,
}

/// What a channel of an identity's reader follows.
#[derive(Clone)]
struct Channel {
    exchange: StoredKeyExchange,
    writer: ExchangeWriter,
    bucket: u8,
}

/// One of the wallet's identities as the read reads for it.
struct Reader {
    owner_id: Identifier,
    buckets: BTreeSet<u16>,
    cursors: BTreeMap<u16, u64>,
    reader: ExchangeDocumentReader,
    channels: BTreeMap<ExchangeChannelId, Channel>,
    /// Buckets holding an exchange with no tag key kept: not read for this identity.
    without_tag_keys: BTreeSet<u16>,
    /// The identity was removed and loaded again while the read ran: nothing more is read for
    /// it, and its new book is read from where it stands by the next read.
    replaced: bool,
    /// The book the reader started from: what it reads is kept only for that book.
    book: BookIncarnation,
    /// The height the identity's exchanges are read to: no entry above it is judged.
    exchanges_read_to: u64,
    /// See [`ReadFor::buckets_to`].
    buckets_read_to: BTreeMap<u16, Option<u64>>,
}

impl Reader {
    fn reads(&self, bucket: u16) -> bool {
        !self.replaced && self.buckets.contains(&bucket) && !self.without_tag_keys.contains(&bucket)
    }

    fn next_position(&self, bucket: u16) -> u64 {
        self.cursors.get(&bucket).copied().unwrap_or(0)
    }
}

/// Where the first page of `bucket` starts: at the cursor of the reader furthest behind. `None`
/// when none reads it.
fn first_position(readers: &[Reader], bucket: u16) -> Option<u64> {
    readers
        .iter()
        .filter(|reader| reader.reads(bucket))
        .map(|reader| reader.next_position(bucket))
        .min()
}

/// An identity the read starts from: its id, its identity index, and what reading needs of its
/// book (not the requests it already keeps).
struct Owner {
    id: Identifier,
    identity_index: u32,
    exchanges_read_to: u64,
    book: BookIncarnation,
    exchanges: Vec<StoredKeyExchange>,
    tag_keys: BTreeMap<ExchangeWriter, [u8; 32]>,
    channel_counters: BTreeMap<(ExchangeWriter, u8), u64>,
    cursors: BTreeMap<u16, u64>,
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Reads DashPay's private contact requests through a key exchange for this wallet's
    /// identities and keeps those they sent and those written to them (see the module's
    /// rules): the 31 buckets of each identity, from its cursors, judged up to the height its
    /// exchanges are read to.
    ///
    /// The key exchanges are read first, as [`Self::sync_key_exchanges`] reads them, so a
    /// request under a new exchange needs no call before this one. What that left for later
    /// shows here as the requests it holds back: an identity reads nothing until it has read
    /// every exchange it counted once, and a request appended after the exchanges it has read
    /// is left for a later read. When the key exchange sync fails, the requests up to the height
    /// the exchanges were read to before are still read and tracked, and its error is returned:
    /// below protocol version 16, where nothing was read before, the refusal of a network that
    /// has no key exchanges.
    ///
    /// Refused with [`PlatformWalletError::SeedMismatch`] before any bucket is read when
    /// `crypto` does not resolve this wallet's seed. A page that cannot be read, or a store that
    /// fails, ends the read with its error, and every cursor stays where the last processed
    /// page left it. Each processed page is persisted before the next is processed.
    ///
    /// Where all it left is entries that arrived while it ran, it reads once more before it returns,
    /// and never a third time: on a busy network there may always be some. The report is of both.
    /// Its `disposition` says whether anything is left and whether another call can get further.
    ///
    /// One at a time with [`Self::sync_key_exchanges`] and with itself: each waits for the
    /// other to finish, and nothing runs between the exchanges' read and the requests'.
    pub async fn sync_private_contact_requests_v2<C>(
        &self,
        crypto: &C,
    ) -> Result<PrivateContactRequestV2SyncReport, PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + ContactCryptoProvider + Sync,
    {
        let sdk = std::sync::Arc::clone(&self.core.sdk);
        self.sync_private_contact_requests_v2_reading_on(sdk.as_ref(), sdk.as_ref(), crypto)
            .await
    }

    /// [`Self::sync_private_contact_requests_v2`] over `source` and `exchange_source`.
    pub(crate) async fn sync_private_contact_requests_v2_reading_on<C>(
        &self,
        source: &dyn PrivateContactRequestV2Source,
        exchange_source: &dyn KeyExchangeSource,
        crypto: &C,
    ) -> Result<PrivateContactRequestV2SyncReport, PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + ContactCryptoProvider + Sync,
    {
        let first = self
            .sync_private_contact_requests_v2_from(source, exchange_source, crypto)
            .await?;
        if !first.left_only_newer_entries() {
            return Ok(first);
        }
        let mut report = self
            .sync_private_contact_requests_v2_from(source, exchange_source, crypto)
            .await?;
        report.follow(first);
        Ok(report)
    }

    /// One read of [`Self::sync_private_contact_requests_v2`] over `source` and `exchange_source`,
    /// holding the wallet's key exchange reads for its whole run, as the key exchange sync does. A failed
    /// or dropped read releases them.
    pub(crate) async fn sync_private_contact_requests_v2_from<C>(
        &self,
        source: &dyn PrivateContactRequestV2Source,
        exchange_source: &dyn KeyExchangeSource,
        crypto: &C,
    ) -> Result<PrivateContactRequestV2SyncReport, PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + ContactCryptoProvider + Sync,
    {
        self.sync_private_contact_requests_v2_in_groups(
            source,
            exchange_source,
            crypto,
            MAX_BUCKET_PAGES_IN_FLIGHT,
        )
        .await
    }

    /// [`Self::sync_private_contact_requests_v2_from`], asking for the pages of `pages_in_flight`
    /// buckets at once: what it finds and keeps is the same for any number, one included.
    async fn sync_private_contact_requests_v2_in_groups<C>(
        &self,
        source: &dyn PrivateContactRequestV2Source,
        exchange_source: &dyn KeyExchangeSource,
        crypto: &C,
        pages_in_flight: usize,
    ) -> Result<PrivateContactRequestV2SyncReport, PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + ContactCryptoProvider + Sync,
    {
        let _reads = self.core.generation().lock_key_exchange_reads().await;
        let exchanges = self
            .sync_key_exchanges_unlocked(exchange_source, crypto, pages_in_flight)
            .await;
        // Also when that failed: the requests up to the height the exchanges were read to before
        // do not wait for it
        let read = self
            .sync_private_contact_requests_v2_unlocked(
                source,
                exchange_source,
                exchanges.as_ref().ok(),
                crypto,
                pages_in_flight,
            )
            .await;
        let tracked = self.track_requests_through_key_exchanges(crypto).await;
        let read_for = match (&exchanges, &read) {
            (Ok(exchanges), Ok((_, read_for))) => Some((&exchanges.report, read_for.as_slice())),
            _ => None,
        };
        self.note_key_exchange_requests_read(
            read_for,
            tracked.as_ref().ok().map(|(contacts, _)| contacts),
        )
        .await?;
        let exchanges = exchanges?.report;
        let (mut report, read_for) = read?;
        report.leaves(exchanges.disposition);
        report.wrapping_key_unavailable |= exchanges.wrapping_key_unavailable;
        let (contacts, own_told) = tracked?;
        own_told?;
        let KeyExchangeContacts {
            requests,
            unpersisted_identities,
            identities_replaced,
            own_requests_untold: _,
        } = contacts;
        report.contact_requests = requests;
        report.unpersisted_identities = unpersisted_identities;
        for replaced in identities_replaced {
            if !report.identities_replaced.contains(&replaced) {
                report.identities_replaced.push(replaced);
            }
        }
        if !report.unpersisted_identities.is_empty() || !report.identities_replaced.is_empty() {
            report.leaves(KeyExchangeReadDisposition::ReadAgain);
        }
        // Counts alone, so that a log tells why a read brought nothing and names no one
        tracing::info!(
            disposition = ?report.disposition,
            identities_read = read_for.len(),
            identities_waiting = report.identities_waiting_for_exchanges.len(),
            identities_unpersisted = report.unpersisted_identities.len(),
            identities_replaced = report.identities_replaced.len(),
            exchange_entries_read = exchanges.entries_read,
            exchanges_opened = exchanges.exchanges_opened,
            exchange_entries_left = exchanges.deferred_entries,
            exchange_entries_not_served = exchanges.entries_not_served.values().sum::<u64>(),
            request_entries_read = report.entries_read,
            requests_opened = report.requests_opened,
            requests_rejected = report.requests_rejected,
            requests_tracked = report.contact_requests.len(),
            request_entries_left = report.entries_not_yet,
            request_entries_not_served = report.entries_not_served.values().sum::<u64>(),
            secure_store_locked = report.wrapping_key_unavailable,
            "contact requests through key exchanges read"
        );
        Ok(report)
    }

    async fn sync_private_contact_requests_v2_unlocked<C>(
        &self,
        source: &dyn PrivateContactRequestV2Source,
        exchange_source: &dyn KeyExchangeSource,
        exchanges: Option<&KeyExchangesSynced>,
        crypto: &C,
        pages_in_flight: usize,
    ) -> Result<(PrivateContactRequestV2SyncReport, Vec<ReadFor>), PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + ContactCryptoProvider + Sync,
    {
        let waits_for_exchanges = |read_to: Option<u64>| {
            exchanges.map_or(KeyExchangeReadDisposition::ReadAgain, |exchanges| {
                exchanges.waits_past(read_to)
            })
        };
        let contract = dashpay_contract()?;
        let mut report = PrivateContactRequestV2SyncReport::default();
        let owners = {
            let info = self.core.ledger().read().await?;
            let mut owners = Vec::new();
            for managed in info
                .identity_manager
                .wallet_managed_identities(&self.core.wallet_id)
            {
                let Some(identity_index) = managed.identity_index else {
                    continue;
                };
                let book = managed.key_exchanges();
                let of_type = |contract_id: &Identifier, document_type_name: &str| {
                    *contract_id == contract.id()
                        && document_type_name == PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME
                };
                match book.exchanges_read_to() {
                    Some(exchanges_read_to) => owners.push(Owner {
                        id: managed.identity.id(),
                        identity_index,
                        exchanges_read_to,
                        book: book.incarnation().clone(),
                        exchanges: book.exchanges().values().cloned().collect(),
                        tag_keys: book
                            .tag_keys()
                            .iter()
                            .filter(|(writer, _)| {
                                of_type(&writer.contract_id, &writer.document_type_name)
                            })
                            .map(|(writer, tag_key)| (writer.clone(), *tag_key))
                            .collect(),
                        channel_counters: book
                            .channel_counters()
                            .iter()
                            .filter(|((writer, _), _)| {
                                of_type(&writer.contract_id, &writer.document_type_name)
                            })
                            .map(|(key, highest)| (key.clone(), *highest))
                            .collect(),
                        cursors: book
                            .document_cursors()
                            .iter()
                            .filter(|((contract_id, document_type_name, _), _)| {
                                of_type(contract_id, document_type_name)
                            })
                            .map(|((_, _, bucket), next)| (*bucket, *next))
                            .collect(),
                    }),
                    None => {
                        report
                            .identities_waiting_for_exchanges
                            .push(managed.identity.id());
                        report.leaves(waits_for_exchanges(None));
                    }
                }
            }
            owners
        };
        if owners.is_empty() {
            return Ok((report, Vec::new()));
        }
        self.verify_seed_binds(crypto).await?;
        let mut readers = Vec::with_capacity(owners.len());
        for owner in owners {
            let row = crypto
                .key_exchange_row(owner.identity_index, &owner.id)
                .await?;
            let column = key_exchange_column(owner.id.as_bytes());
            readers.push(request_reader(
                &contract,
                owner,
                identity_buckets(row, column),
            )?);
        }

        let buckets: Vec<u16> = readers
            .iter()
            .flat_map(|reader| reader.buckets.iter().copied())
            .collect::<BTreeSet<u16>>()
            .into_iter()
            .collect();
        let mut first_pages = FirstPages::none();
        for (turn, bucket) in buckets.iter().copied().enumerate() {
            // An identity removed since, or loaded again, is read no further, in this bucket and
            // in those asked for with it
            let read_by: Vec<(Identifier, BookIncarnation)> = readers
                .iter()
                .filter(|reader| !reader.replaced)
                .map(|reader| (reader.owner_id, reader.book.clone()))
                .collect();
            let gone = self.books_gone(&read_by).await?;
            for reader in readers.iter_mut() {
                if gone.contains(&reader.owner_id) {
                    reader.replaced = true;
                }
            }
            if turn.is_multiple_of(pages_in_flight) {
                let group = buckets.iter().skip(turn).take(pages_in_flight);
                let reads = group
                    .filter_map(|bucket| {
                        let position = first_position(&readers, *bucket)?;
                        let page = source.page(contract.id(), *bucket, position);
                        Some((*bucket, position, page))
                    })
                    .collect();
                first_pages = FirstPages::ask(reads).await;
            }
            let reading: Vec<usize> = (0..readers.len())
                .filter(|index| readers[*index].reads(bucket))
                .collect();
            let Some(mut position) = first_position(&readers, bucket) else {
                continue;
            };
            report.buckets_read.push(bucket);
            // Per identity, the position its cursor stops at in this bucket, once it stopped
            let mut stopped: BTreeMap<usize, u64> = BTreeMap::new();
            // The most entries a page of this walk proved the bucket to hold
            let mut proved_count = 0u64;
            let mut proved_at = 0u64;
            loop {
                let (page, page_proved_at) = match first_pages.take(bucket, position) {
                    Some(page) => page?,
                    None => source.page(contract.id(), bucket, position).await?,
                };
                proved_at = proved_at.max(page_proved_at);
                proved_count = proved_count.max(page.total_count);
                if page.entries.is_empty() {
                    if position < proved_count {
                        report
                            .entries_not_served
                            .insert(bucket, proved_count - position);
                    }
                    break;
                }
                if let Some((index, entry)) = page
                    .entries
                    .iter()
                    .enumerate()
                    .find(|(index, entry)| entry.position != position + *index as u64)
                {
                    return Err(PlatformWalletError::InvalidIdentityData(format!(
                        "private contact request bucket {bucket}: entry {index} of a page read \
                         from position {position} is at position {}",
                        entry.position
                    )));
                }
                let page_end = position + page.entries.len() as u64;
                let mut changeset = KeyExchangeChangeSet::default();
                for entry in &page.entries {
                    report.entries_read += 1;
                    for index in &reading {
                        let index = *index;
                        let reader = &mut readers[index];
                        if stopped.contains_key(&index)
                            || entry.position < reader.next_position(bucket)
                        {
                            continue;
                        }
                        let matched =
                            match reader
                                .reader
                                .match_entry(bucket, entry.block_height, &entry.data)
                            {
                                ExchangeEntryMatch::Matched(matched) => matched,
                                ExchangeEntryMatch::Duplicate { .. }
                                | ExchangeEntryMatch::NotMine => continue,
                                ExchangeEntryMatch::NotYet => {
                                    // Every later entry is appended at or above this one's block
                                    stopped.insert(index, entry.position);
                                    report.entries_not_yet += 1;
                                    report.leaves(waits_for_exchanges(Some(
                                        reader.exchanges_read_to,
                                    )));
                                    continue;
                                }
                            };
                        let owner_id = reader.owner_id;
                        // Every match is opened, so the reader's counters follow every entry it
                        // opens: a copy of a request kept already, by an earlier read or one
                        // running alongside, opens too and is not kept again (the book and the
                        // store keep one request per entry hash)
                        let entry_hash = sha256::Hash::hash(&entry.data).to_byte_array();
                        let channel = reader
                            .channels
                            .get(&matched.channel())
                            .cloned()
                            .ok_or_else(|| {
                                PlatformWalletError::InvalidIdentityData(
                                    "a private contact request matched a channel the reader \
                                     does not know"
                                        .to_string(),
                                )
                            })?;
                        let secret = match self
                            .key_exchange_secret_from(
                                exchange_source,
                                &owner_id,
                                &channel.exchange,
                                crypto,
                            )
                            .await
                        {
                            Ok(secret) => secret,
                            Err(PlatformWalletError::WalletLocked) => {
                                stopped.insert(index, entry.position);
                                report.entries_not_yet += 1;
                                report.wrapping_key_unavailable = true;
                                report.leaves(KeyExchangeReadDisposition::Blocked);
                                continue;
                            }
                            Err(e @ PlatformWalletError::KeyExchangeSecretNotReopened { .. }) => {
                                tracing::warn!(error = %e, bucket, position = entry.position,
                                    "a private contact request whose exchange's secret is not \
                                     had; left for a later read");
                                stopped.insert(index, entry.position);
                                report.entries_not_yet += 1;
                                report.leaves(KeyExchangeReadDisposition::Blocked);
                                continue;
                            }
                            // Removed, or removed and loaded again, while it was read: its
                            // book is not the one this reader started from, and nothing more is
                            // read for it
                            Err(
                                PlatformWalletError::IdentityNotFound(id)
                                | PlatformWalletError::KeyExchangeNotKept { owner_id: id, .. },
                            ) if id == owner_id => {
                                readers[index].replaced = true;
                                stopped.insert(index, entry.position);
                                continue;
                            }
                            Err(e) => return Err(e),
                        };
                        let reader = &mut readers[index];
                        let outcome = reader
                            .reader
                            .open_matched(matched, ExchangeSecret::new(&secret), &entry.data)
                            .map_err(|e| {
                                PlatformWalletError::InvalidIdentityData(format!(
                                    "a private contact request's channel does not take its \
                                     exchange: {e}"
                                ))
                            })?;
                        // An entry that opens is long enough to have a salt
                        let (
                            ExchangeEntryOutcome::Opened {
                                channel: opened,
                                counter,
                                payload,
                            },
                            Some(entry_salt),
                        ) = (outcome, private_document_exchange_entry_salt(&entry.data))
                        else {
                            continue;
                        };
                        let contents = match PrivateContactRequestV2::from_payload(
                            &contract,
                            &payload,
                            self.core.sdk.version(),
                        ) {
                            Ok(request) => PrivateContactRequestV2Contents::Request(request),
                            Err(e) => {
                                tracing::debug!(bucket, position = entry.position, error = %e,
                                    "a private contact request that opens but is not one; kept \
                                     as rejected");
                                PrivateContactRequestV2Contents::Rejected(e.to_string())
                            }
                        };
                        changeset
                            .private_contact_requests_v2
                            .push(PrivateContactRequestV2Record {
                                owner_id,
                                request: StoredPrivateContactRequestV2 {
                                    bucket,
                                    position: entry.position,
                                    initiator_id: channel.exchange.initiator_id,
                                    exchange_id: channel.exchange.exchange_id,
                                    writer_id: channel.writer.writer_id,
                                    counter,
                                    block_height: entry.block_height,
                                    block_time_ms: entry.block_time_ms,
                                    contents,
                                    entry_hash,
                                    entry_salt,
                                    payload_hash: sha256::Hash::hash(&payload).to_byte_array(),
                                },
                            });
                        if let Ok(Some(highest_opened)) = reader.reader.highest_opened(opened) {
                            changeset
                                .channel_counters
                                .push(KeyExchangeChannelCounterEntry {
                                    owner_id,
                                    writer: channel.writer.clone(),
                                    bucket: channel.bucket,
                                    highest_opened,
                                });
                        }
                    }
                }
                for index in &reading {
                    let reader = &mut readers[*index];
                    let next = stopped.get(index).copied().unwrap_or(page_end);
                    if reader.next_position(bucket) < next {
                        reader.cursors.insert(bucket, next);
                        changeset
                            .document_cursors
                            .push(ExchangeDocumentCursorEntry {
                                owner_id: reader.owner_id,
                                contract_id: contract.id(),
                                document_type_name: PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME
                                    .to_string(),
                                bucket,
                                next_position: next,
                            });
                    }
                }
                let read_by: Vec<(Identifier, BookIncarnation)> = reading
                    .iter()
                    .map(|index| (readers[*index].owner_id, readers[*index].book.clone()))
                    .collect();
                let kept = self.keep_key_exchange_page(changeset, &read_by).await?;
                report.requests_opened += kept.requests_added;
                report.requests_rejected += kept.rejections_added;
                let replaced = kept.replaced;
                if !replaced.is_empty() {
                    tracing::warn!(
                        identities = replaced.len(),
                        "identities removed and loaded again while their contact requests were \
                         read; the next read reads them from their new books"
                    );
                    for index in &reading {
                        let reader = &mut readers[*index];
                        if replaced.contains(&reader.owner_id) {
                            reader.replaced = true;
                            stopped.entry(*index).or_insert(page_end);
                        }
                    }
                }
                if stopped.len() == reading.len() {
                    break;
                }
                if page_end >= page.total_count {
                    // A page from a node behind an earlier one proved the bucket to hold more
                    if page_end < proved_count {
                        report
                            .entries_not_served
                            .insert(bucket, proved_count - page_end);
                    }
                    break;
                }
                position = page_end;
            }
            let served = !report.entries_not_served.contains_key(&bucket);
            if !served {
                report.leaves(KeyExchangeReadDisposition::Blocked);
            }
            for index in &reading {
                let reader = &mut readers[*index];
                let read_to = proved_at.min(reader.exchanges_read_to);
                let read_to = (served && !stopped.contains_key(index)).then_some(read_to);
                reader.buckets_read_to.insert(bucket, read_to);
            }
        }
        // Also one replaced while the last page was read
        let read_for: Vec<(Identifier, BookIncarnation)> = readers
            .iter()
            .map(|reader| (reader.owner_id, reader.book.clone()))
            .collect();
        report.identities_replaced = self.books_gone(&read_for).await?.into_iter().collect();
        let read_for = readers
            .into_iter()
            .map(|reader| ReadFor {
                owner_id: reader.owner_id,
                book: reader.book,
                exchanges_to: reader.exchanges_read_to,
                buckets_to: reader.buckets_read_to,
            })
            .collect();
        Ok((report, read_for))
    }

    /// Records how far a read got, once what it read is tracked, for the identities still held with
    /// the book it read into ([`requests_read_with`]). A read that saw exchanges it left for later
    /// does not name an identity for them, so no identity's count as read then.
    ///
    /// `read` is absent where the read failed: what was read before stands. An identity `tracked`
    /// holds a request of that is not tracked, as the host did not store it or the signer did not
    /// tell whose it is, counts as not read either way, until a later sync tracks it. Without
    /// `tracked`, that is every identity.
    async fn note_key_exchange_requests_read(
        &self,
        read: Option<(&KeyExchangeSyncReport, &[ReadFor])>,
        tracked: Option<&KeyExchangeContacts>,
    ) -> Result<(), PlatformWalletError> {
        let mut info = self.core.ledger().write().await?;
        let identities = &mut info.identity_manager;
        for id in identities.wallet_identity_ids(&self.core.wallet_id) {
            if tracked.is_none_or(|tracked| tracked.leaves_untracked(&id)) {
                if let Some(managed) = identities.wallet_identity_mut(&self.core.wallet_id, &id) {
                    *managed.key_exchange_requests_read_mut() = Default::default();
                }
            }
        }
        let (Some((exchanges, read_for)), Some(tracked)) = (read, tracked) else {
            return Ok(());
        };
        let exchanges_read =
            exchanges.deferred_entries == 0 && exchanges.entries_not_served.is_empty();
        for read in read_for {
            if tracked.leaves_untracked(&read.owner_id) {
                continue;
            }
            if !info.identity_manager.holds_key_exchange_book(
                &self.core.wallet_id,
                &read.owner_id,
                &read.book,
            ) {
                continue;
            }
            if let Some(managed) = info
                .identity_manager
                .wallet_identity_mut(&self.core.wallet_id, &read.owner_id)
            {
                managed.key_exchange_requests_read_mut().note(
                    exchanges_read.then_some(read.exchanges_to),
                    read.buckets_to.clone(),
                );
            }
        }
        Ok(())
    }
}

/// The bucket of DashPay's store the requests under an exchange of `exchange_bucket` go to.
pub(super) fn request_bucket(exchange_bucket: u8) -> Result<u16, PlatformWalletError> {
    private_contact_request_v2_bucket(&*dashpay_contract()?, exchange_bucket)
        .map_err(PlatformWalletError::Sdk)
}

/// The block this process has read every request through a key exchange between `managed` and
/// `contact` to, in both directions: `None` before it read the identity's exchanges, and the
/// buckets of those the two have, to their end.
pub(super) fn requests_read_with(
    managed: &ManagedIdentity,
    contact: &Identifier,
) -> Result<Option<u64>, PlatformWalletError> {
    let owner_id = managed.id();
    let buckets = managed
        .key_exchanges()
        .exchanges()
        .values()
        .filter(|exchange| exchange.counterparty(&owner_id) == *contact)
        .map(|exchange| request_bucket(exchange.bucket))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(managed
        .dashpay()
        .key_exchange_requests_read()
        .read_to(buckets))
}

/// The reader of `owner`, over the store's buckets of its key exchange buckets
/// `exchange_buckets`: judging up to the height its exchanges are read to, following both
/// directions of every exchange it keeps, each from its highest counter opened, with the tag
/// keys the book keeps. A bucket holding an exchange with no tag key kept is not read for it:
/// its requests would be passed over unread.
fn request_reader(
    contract: &DataContract,
    owner: Owner,
    exchange_buckets: BTreeSet<u8>,
) -> Result<Reader, PlatformWalletError> {
    let contract_id = contract.id();
    let invalid = |e: dash_sdk::Error| PlatformWalletError::Sdk(e);
    let buckets =
        private_contact_request_v2_buckets_to_read(contract, exchange_buckets).map_err(invalid)?;
    let mut reader = private_contact_request_v2_reader(contract);
    reader.set_exchanges_read_to(owner.exchanges_read_to);
    let mut channels = BTreeMap::new();
    let mut without_tag_keys = BTreeSet::new();
    for exchange in &owner.exchanges {
        let bucket =
            private_contact_request_v2_bucket(contract, exchange.bucket).map_err(invalid)?;
        let Ok(channel_bucket) = u8::try_from(bucket) else {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "{PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME} has more than 256 buckets"
            )));
        };
        for writer_id in [owner.id, exchange.counterparty(&owner.id)] {
            let writer = ExchangeWriter {
                initiator_id: exchange.initiator_id,
                exchange_id: exchange.exchange_id,
                contract_id,
                document_type_name: PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME.to_string(),
                writer_id,
            };
            let Some(tag_key) = owner.tag_keys.get(&writer) else {
                tracing::warn!(owner = %owner.id, bucket,
                    "a key exchange kept without its tag keys; its bucket is not read");
                without_tag_keys.insert(bucket);
                continue;
            };
            let channel = reader.add_channel(
                &ExchangeTagKey::from_bytes(*tag_key),
                &writer_id,
                channel_bucket,
                owner
                    .channel_counters
                    .get(&(writer.clone(), channel_bucket))
                    .copied(),
            );
            channels.insert(
                channel,
                Channel {
                    exchange: exchange.clone(),
                    writer,
                    bucket: channel_bucket,
                },
            );
        }
    }
    let cursors = buckets
        .iter()
        .map(|bucket| (*bucket, owner.cursors.get(bucket).copied().unwrap_or(0)))
        .collect();
    Ok(Reader {
        owner_id: owner.id,
        buckets,
        cursors,
        reader,
        channels,
        without_tag_keys,
        replaced: false,
        book: owner.book,
        exchanges_read_to: owner.exchanges_read_to,
        buckets_read_to: BTreeMap::new(),
    })
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Of the identities `read_by` names with the book each reader started from, those this
    /// wallet no longer holds with that book: removed, or removed and loaded again.
    async fn books_gone(
        &self,
        read_by: &[(Identifier, BookIncarnation)],
    ) -> Result<BTreeSet<Identifier>, PlatformWalletError> {
        let info = self.core.ledger().read().await?;
        Ok(read_by
            .iter()
            .filter(|(id, book)| {
                !info
                    .identity_manager
                    .holds_key_exchange_book(&self.core.wallet_id, id, book)
            })
            .map(|(id, _)| *id)
            .collect())
    }
}

#[cfg(test)]
#[path = "private_contact_requests_v2_tests.rs"]
pub(crate) mod tests;
