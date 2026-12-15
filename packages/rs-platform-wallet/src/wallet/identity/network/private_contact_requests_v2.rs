//! DashPay private contact requests through a key exchange (`privateContactRequestV2`,
//! protocol version 16): reading the ones the wallet's identities sent and those written to
//! them. `dash_sdk::platform::dashpay` owns the type's format and its client conventions; the
//! wallet's part:
//!
//! - **Which buckets.** Each identity reads the 31 buckets of DashPay's store that bear the
//!   numbers of its 31 key exchange buckets (`private_contact_request_v2_buckets_to_read`),
//!   whether or not it keeps an exchange there, so its reads show the serving node no more than
//!   its exchange reads do. An exchange's requests go to its own bucket, in both directions.
//! - **Recognising.** An identity follows two channels per exchange it keeps, its own requests
//!   and the counterparty's, by the tag keys the key exchange sync kept with the exchange. An
//!   entry is matched by its first bytes, with no secret; only a match takes the exchange's
//!   secret out of its wrap (`IdentityWallet::key_exchange_secret`), to open it.
//! - **Judging.** An identity judges an entry only once its exchanges are read to the entry's
//!   block ([`KeyExchangeBook::exchanges_read_to`]): an entry's exchange is appended no later
//!   than the entry, so one no channel matches by then is not the identity's. An identity whose
//!   exchanges no key exchange sync has read to the end yet reads nothing.
//! - **Keeping.** An entry that opens is kept, by its bucket and position: as the request it
//!   holds, or, when its bytes are not a request the type takes, as rejected, with why. Its
//!   channel's highest counter opened is kept too, which gives the identity's next counter there
//!   and the counters expected next. A cursor per bucket moves only once a page has been
//!   processed and kept.
//!
//! Every outcome falls in one of four classes:
//!
//! | Class | What the reader does | Outcomes |
//! | --- | --- | --- |
//! | Opened | keeps it, its cursor moves past | a request, or a rejected one |
//! | Passed over | its cursor moves past | not a channel's, a copy of one opened, a match that does not open |
//! | Not yet | the identity's cursor stops at it; a later read reads it again | above the height the exchanges are read to; matched while the host's secure store is locked; matched under an exchange whose kept secret does not reopen |
//! | Error | the read ends, no cursor moves past the page | a page or a store that fails |
//!
//! Not done here: sending a request, establishing a contact from one, paying it, and checking
//! an auto-accept proof.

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
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::prelude::{DataContract, Identifier};
use platform_encryption::key_exchange_column;

use super::key_exchanges::{identity_buckets, KeyExchangeSource, ReadFrom};
use super::{dashpay_contract, ContactCryptoProvider, IdentityWallet, KeyExchangeCryptoProvider};
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{
    ExchangeDocumentCursorEntry, KeyExchangeChangeSet, KeyExchangeChannelCounterEntry,
    PrivateContactRequestV2Record,
};
use crate::error::PlatformWalletError;
use crate::wallet::identity::{
    ExchangeWriter, KeyExchangeBook, PrivateContactRequestV2Contents, StoredKeyExchange,
    StoredPrivateContactRequestV2,
};

/// Where the reader reads DashPay's `privateContactRequestV2` store from: the network, through
/// the SDK, or a test's canned pages.
#[async_trait::async_trait]
pub(crate) trait PrivateContactRequestV2Source: Send + Sync {
    /// A proved page of `bucket` of the store of `contract_id`, from `start_position`.
    async fn page(
        &self,
        contract_id: Identifier,
        bucket: u16,
        start_position: u64,
    ) -> Result<PrivateDocumentEntries, PlatformWalletError>;
}

#[async_trait::async_trait]
impl PrivateContactRequestV2Source for dash_sdk::Sdk {
    async fn page(
        &self,
        contract_id: Identifier,
        bucket: u16,
        start_position: u64,
    ) -> Result<PrivateDocumentEntries, PlatformWalletError> {
        Ok(self
            .fetch_private_contact_request_v2_page(contract_id, bucket, start_position)
            .await?)
    }
}

/// What one read of the private contact requests through a key exchange found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrivateContactRequestV2SyncReport {
    /// The buckets whose pages were read.
    pub buckets_read: Vec<u16>,
    /// Entries read, over all pages.
    pub entries_read: u64,
    /// Requests opened and kept, one per identity that opened one.
    pub requests_opened: u64,
    /// Entries that opened but are not a request the type takes: kept as rejected, one per
    /// identity that opened one.
    pub requests_rejected: u64,
    /// Entries left for a later read: above the height an identity's exchanges are read to, or
    /// matched while their exchange's secret could not be had (see `wrapping_key_unavailable`).
    /// The identity's cursor of the bucket stops at the first, so the next read reads it again.
    pub entries_not_yet: u64,
    /// Whether an entry was left for later because the host's secure store was locked.
    pub wrapping_key_unavailable: bool,
    /// The wallet's identities that read nothing: no key exchange sync has read every entry it
    /// counted in their buckets yet.
    pub identities_waiting_for_exchanges: Vec<Identifier>,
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
}

impl Reader {
    fn reads(&self, bucket: u16) -> bool {
        !self.replaced && self.buckets.contains(&bucket) && !self.without_tag_keys.contains(&bucket)
    }

    fn next_position(&self, bucket: u16) -> u64 {
        self.cursors.get(&bucket).copied().unwrap_or(0)
    }
}

/// An identity the read starts from: its id, its identity index and its book.
struct Owner {
    id: Identifier,
    identity_index: u32,
    exchanges_read_to: u64,
    book: KeyExchangeBook,
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Reads DashPay's private contact requests through a key exchange for this wallet's
    /// identities and keeps those they sent and those written to them (see the module's
    /// rules): the 31 buckets of each identity, from its cursors, judged up to the height its
    /// exchanges are read to. Run the key exchange sync first
    /// ([`Self::sync_key_exchanges`]): an identity reads nothing until it has read every
    /// exchange it counted, and an exchange it has not kept yet leaves its requests unread.
    ///
    /// Refused with [`PlatformWalletError::SeedMismatch`] before any bucket is read when
    /// `crypto` does not resolve this wallet's seed. A page that cannot be read, or a store that
    /// fails, ends the read with its error, and every cursor stays where the last processed
    /// page left it. Each processed page is persisted before the next is read.
    pub async fn sync_private_contact_requests_v2<C>(
        &self,
        crypto: &C,
    ) -> Result<PrivateContactRequestV2SyncReport, PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + ContactCryptoProvider + Sync,
    {
        let sdk = std::sync::Arc::clone(&self.sdk);
        self.sync_private_contact_requests_v2_from(sdk.as_ref(), sdk.as_ref(), crypto)
            .await
    }

    pub(crate) async fn sync_private_contact_requests_v2_from<C>(
        &self,
        source: &dyn PrivateContactRequestV2Source,
        exchange_source: &dyn KeyExchangeSource,
        crypto: &C,
    ) -> Result<PrivateContactRequestV2SyncReport, PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + ContactCryptoProvider + Sync,
    {
        let contract = dashpay_contract()?;
        let mut report = PrivateContactRequestV2SyncReport::default();
        let owners = {
            let wm = self.wallet_manager.read().await;
            let info = self.current_wallet_info(&wm)?;
            let mut owners = Vec::new();
            for managed in info
                .identity_manager
                .wallet_managed_identities(&self.wallet_id)
            {
                let Some(identity_index) = managed.identity_index else {
                    continue;
                };
                let book = managed.key_exchanges();
                match book.exchanges_read_to() {
                    Some(exchanges_read_to) => owners.push(Owner {
                        id: managed.identity.id(),
                        identity_index,
                        exchanges_read_to,
                        book: book.clone(),
                    }),
                    None => report
                        .identities_waiting_for_exchanges
                        .push(managed.identity.id()),
                }
            }
            owners
        };
        if owners.is_empty() {
            return Ok(report);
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

        let buckets: BTreeSet<u16> = readers
            .iter()
            .flat_map(|reader| reader.buckets.iter().copied())
            .collect();
        for bucket in buckets {
            let reading: Vec<usize> = (0..readers.len())
                .filter(|index| readers[*index].reads(bucket))
                .collect();
            let Some(mut position) = reading
                .iter()
                .map(|index| readers[*index].next_position(bucket))
                .min()
            else {
                continue;
            };
            report.buckets_read.push(bucket);
            // Per identity, the position its cursor stops at in this bucket, once it stopped
            let mut stopped: BTreeMap<usize, u64> = BTreeMap::new();
            loop {
                let page = source.page(contract.id(), bucket, position).await?;
                if page.entries.is_empty() {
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
                                    continue;
                                }
                            };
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
                        let owner_id = reader.owner_id;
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
                                continue;
                            }
                            Err(e @ PlatformWalletError::KeyExchangeSecretNotReopened { .. }) => {
                                tracing::warn!(error = %e, bucket, position = entry.position,
                                    "a private contact request whose exchange's secret is not \
                                     had; left for a later read");
                                stopped.insert(index, entry.position);
                                report.entries_not_yet += 1;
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
                        let ExchangeEntryOutcome::Opened {
                            channel: opened,
                            counter,
                            payload,
                        } = outcome
                        else {
                            continue;
                        };
                        let contents = match PrivateContactRequestV2::from_payload(
                            &contract,
                            &payload,
                            self.sdk.version(),
                        ) {
                            Ok(request) => {
                                report.requests_opened += 1;
                                PrivateContactRequestV2Contents::Request(request)
                            }
                            Err(e) => {
                                report.requests_rejected += 1;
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
                // Where each identity's cursor stood when the page was read for it
                let read_from: Vec<ReadFrom> = reading
                    .iter()
                    .map(|index| ReadFrom::DocumentBucket {
                        identity_id: readers[*index].owner_id,
                        contract_id: contract.id(),
                        document_type_name: PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
                        bucket,
                        position: readers[*index].next_position(bucket),
                    })
                    .collect();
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
                let replaced = self.keep_key_exchange_page(changeset, &read_from).await?;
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
                if stopped.len() == reading.len() || page_end >= page.total_count {
                    break;
                }
                position = page_end;
            }
        }
        Ok(report)
    }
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
    for exchange in owner.book.exchanges().values() {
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
            let Some(tag_key) = owner.book.tag_key(&writer) else {
                tracing::warn!(owner = %owner.id, bucket,
                    "a key exchange kept without its tag keys; its bucket is not read");
                without_tag_keys.insert(bucket);
                continue;
            };
            let channel = reader.add_channel(
                &ExchangeTagKey::from_bytes(*tag_key),
                &writer_id,
                channel_bucket,
                owner.book.highest_opened(&writer, channel_bucket),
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
        .map(|bucket| {
            (
                *bucket,
                owner.book.document_next_position(
                    &contract_id,
                    PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
                    *bucket,
                ),
            )
        })
        .collect();
    Ok(Reader {
        owner_id: owner.id,
        buckets,
        cursors,
        reader,
        channels,
        without_tag_keys,
        replaced: false,
    })
}

#[cfg(test)]
#[path = "private_contact_requests_v2_tests.rs"]
mod tests;
