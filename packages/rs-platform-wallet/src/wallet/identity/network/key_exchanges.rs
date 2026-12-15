//! Private key exchanges (protocol version 16) for the wallet's identities: finding the ones
//! written to them or by them, keeping them, and opening their secret when a use needs it.
//!
//! An exchange is an entry of the private `keyExchange` type of the key exchange system
//! contract, in one of its 256 buckets; `dash_sdk::platform::key_exchange` owns its format
//! and its rules. The wallet's part:
//!
//! - **Finding.** Each identity reads 31 buckets: its column, where exchanges written to it are,
//!   and its private row, where those it wrote are (the row takes its sender recovery secret,
//!   so only this wallet computes it). The wallet reads the union of its identities' buckets
//!   ([`IdentityWallet::sync_key_exchanges`]): every bucket's count first, proved, in four
//!   reads that name all 256 buckets, then pages only of the buckets whose count passed a
//!   cursor.
//! - **Opening.** An entry in an identity's column is tried with each of its keys an exchange
//!   could have been written to at the entry's append time; one in its row is opened with its
//!   recovery secret. Both happen in the signer ([`KeyExchangeCryptoProvider`]): the recovery
//!   secret and the private keys never leave it, only the secret of one exchange does.
//! - **Checking.** An opened entry is checked against the two identities as the network proves
//!   them, at the entry's proved append time (`UnverifiedKeyExchange::verify`). An exchange's
//!   id is derived from its secret, so an entry with an id already kept is the same exchange,
//!   and is kept once.
//! - **Keeping.** An identity keeps the entries it opened and a cursor per bucket
//!   ([`KeyExchangeBook`](crate::wallet::identity::KeyExchangeBook)). A cursor moves only once
//!   a verified page has been processed, and a bucket without one starts at 0: nothing proves
//!   yet where an identity's history begins, so none of it is skipped.
//!
//! Writing an exchange is the sibling module's (`key_exchange_send`): the initiator signs with
//! an `ML_DSA_65_ECDSA_P384` key and pays from shielded notes
//! (`PlatformWallet::send_key_exchange`). A written exchange enters the book here, read back
//! from its bucket like any other.
//!
//! DashPay's private hybrid contact requests are not wired to exchanges here: where they live
//! (a new private DashPay document type, or `privateContactRequest` extended) is an open
//! decision. A request would name an exchange inside its own encrypted payload and be keyed by
//! `platform_encryption::key_exchange_use_key` over the exchange's secret.

use std::collections::{BTreeMap, BTreeSet};

use dash_sdk::platform::key_exchange::{
    key_exchange_recipient_key, open_key_exchange_as_recipient_with, open_key_exchange_with_secret,
    KeyExchangeCheck, KeyExchangeEntry, KeyExchangePage, ProvedKeys, RecipientDecapsulation,
    RecipientOpening, UnverifiedKeyExchange,
};
use dash_sdk::platform::proved_identity::ProvedIdentity;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyID};
use dpp::prelude::{Identifier, TimestampMillis};
use platform_encryption::{
    key_exchange_bucket, key_exchange_column, key_exchange_entry_parts, KEY_EXCHANGE_BUCKETS,
    KEY_EXCHANGE_KEM_CIPHERTEXT_LEN, KEY_EXCHANGE_SHARED_SECRET_LEN,
};
use zeroize::Zeroizing;

use super::IdentityWallet;
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{
    KeyExchangeChangeSet, KeyExchangeCursorEntry, KeyExchangeRecord, Merge, PlatformWalletChangeSet,
};
use crate::error::PlatformWalletError;
use crate::wallet::identity::StoredKeyExchange;

/// What a recipient's key gave for an entry's ciphertext.
pub enum KeyExchangeDecapsulation {
    /// The secret the ciphertext carries for that key.
    Secret(Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>),
    /// The seed does not derive the key the identity registered there: an identity whose key
    /// came from another source. Not a fault of the entry: try the next key.
    KeyNotHeld,
    /// The ciphertext does not decapsulate (an invalid P-384 point, for one): no key opens
    /// this entry.
    InvalidCiphertext,
}

/// What the wallet needs of an identity's seed for its key exchanges, answered in the signer
/// that holds the seed. Neither the sender recovery secret nor a private key crosses this
/// boundary: only an identity's row, and the secret of one exchange.
///
/// The glue crate implements it over the resolver-backed signer, which derives the secret at
/// the SDK's one sender recovery path (`dash_sdk::platform::identity_keys::sender_recovery_path`)
/// from the identity index, and the `ML_KEM_768_ECDH_P384` key in the hardened tree.
#[async_trait::async_trait]
pub trait KeyExchangeCryptoProvider {
    /// The private row of the identity at `identity_index` in the grid of key exchange
    /// buckets: `platform_encryption::key_exchange_row` of its sender recovery secret and its
    /// id.
    async fn key_exchange_row(
        &self,
        identity_index: u32,
        identity_id: &Identifier,
    ) -> Result<u8, PlatformWalletError>;

    /// The secret of `entry` if the identity at `identity_index` wrote it: its recovery block,
    /// opened with the identity's sender recovery secret. `None` for any other entry.
    async fn open_key_exchange_recovery(
        &self,
        identity_index: u32,
        entry: &[u8],
    ) -> Result<Option<Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>>, PlatformWalletError>;

    /// `kem_ciphertext` decapsulated with the private key of `key`, the identity's
    /// `ML_KEM_768_ECDH_P384` key, once the private key the seed derives at that key id is
    /// checked to be `key`'s: a ciphertext made for another key decapsulates too, to a secret
    /// that is nobody's.
    async fn key_exchange_decapsulate(
        &self,
        identity_index: u32,
        key: &IdentityPublicKey,
        kem_ciphertext: &[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
    ) -> Result<KeyExchangeDecapsulation, PlatformWalletError>;
}

/// Where the sync reads from: the network, through the SDK, or a test's canned answers.
#[async_trait::async_trait]
pub(crate) trait KeyExchangeSource: Send + Sync {
    /// The number of entries in every bucket, proved.
    async fn counts(&self) -> Result<[u64; KEY_EXCHANGE_BUCKETS], PlatformWalletError>;
    /// A proved page of `bucket` from `start_position`.
    async fn page(
        &self,
        bucket: u8,
        start_position: u64,
    ) -> Result<KeyExchangePage, PlatformWalletError>;
    /// The identity `id` whole, as the network proves it, with the height of the block its
    /// proof is of: one proved fetch, which a node may serve from the block before the latest.
    /// Only the wallet's own identities are read whole, to try their keys.
    async fn identity(&self, id: Identifier) -> Result<ProvedIdentity, PlatformWalletError>;
    /// The keys `key_ids` of the identity `id`, as the network proves them: a key it does not
    /// hold is proved absent. An entry's parties are read this way, however many keys they
    /// hold. Any failure is an error, to read again on a later sync.
    async fn identity_keys(
        &self,
        id: Identifier,
        key_ids: &BTreeSet<KeyID>,
    ) -> Result<ProvedKeys, PlatformWalletError>;
}

#[async_trait::async_trait]
impl KeyExchangeSource for dash_sdk::Sdk {
    async fn counts(&self) -> Result<[u64; KEY_EXCHANGE_BUCKETS], PlatformWalletError> {
        Ok(self.fetch_key_exchange_counts().await?)
    }

    async fn page(
        &self,
        bucket: u8,
        start_position: u64,
    ) -> Result<KeyExchangePage, PlatformWalletError> {
        Ok(self.fetch_key_exchange_page(bucket, start_position).await?)
    }

    async fn identity(&self, id: Identifier) -> Result<ProvedIdentity, PlatformWalletError> {
        Ok(self.fetch_key_exchange_own_identity(id).await?)
    }

    async fn identity_keys(
        &self,
        id: Identifier,
        key_ids: &BTreeSet<KeyID>,
    ) -> Result<ProvedKeys, PlatformWalletError> {
        Ok(self.fetch_key_exchange_identity_keys(id, key_ids).await?)
    }
}

/// What one sync found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyExchangeSyncReport {
    /// The buckets whose pages were read: those with entries past a cursor.
    pub buckets_read: Vec<u8>,
    /// Entries read, over all pages.
    pub entries_read: u64,
    /// Exchanges opened and kept, one per identity that is a party to one.
    pub exchanges_opened: u64,
    /// Entries left for a later sync because an identity they are checked against was proved
    /// only at a block before the one that appended them. Their bucket's cursor stops at the
    /// first such entry, so the next sync reads it again.
    pub deferred_entries: u64,
}

/// What reading one entry for one of the wallet's identities gave.
enum OpenedEntry {
    /// An exchange the identity is a party to, checked.
    Exchange(Box<StoredKeyExchange>),
    /// Not an exchange the identity is a party to, or one that does not check: passed over.
    PassedOver,
    /// An identity it is checked against was proved before the block that appended it: to be
    /// read again by a later sync, never refused.
    NotYetProvable,
}

/// A key exchange one of the wallet's identities wrote and paid for, as
/// `PlatformWallet::send_key_exchange` returns it, proved appended or not yet
/// (`KeyExchangeSendOutcome`).
#[derive(Clone, PartialEq, Eq)]
pub struct KeyExchangeSent {
    /// The exchange's id, derived from its secret (`platform_encryption::key_exchange_id`).
    pub exchange_id: [u8; 32],
    /// The bucket it was appended to.
    pub bucket: u8,
    /// The initiator's `ML_DSA_65_ECDSA_P384` key that signed it.
    pub initiator_key_id: KeyID,
    /// The recipient's `ML_KEM_768_ECDH_P384` key it was written to.
    pub recipient_key_id: KeyID,
}

// The id links every use of the exchange, so it is not printed
impl std::fmt::Debug for KeyExchangeSent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyExchangeSent")
            .field("bucket", &self.bucket)
            .field("initiator_key_id", &self.initiator_key_id)
            .field("recipient_key_id", &self.recipient_key_id)
            .finish_non_exhaustive()
    }
}

/// One of the wallet's identities as the sync reads for it.
struct Reader {
    id: Identifier,
    identity_index: u32,
    row: u8,
    column: u8,
    buckets: BTreeSet<u8>,
    cursors: BTreeMap<u8, u64>,
}

impl Reader {
    fn reads(&self, bucket: u8) -> bool {
        self.buckets.contains(&bucket)
    }

    fn next_position(&self, bucket: u8) -> u64 {
        self.cursors.get(&bucket).copied().unwrap_or(0)
    }
}

/// The buckets an identity reads: its column (16 buckets) and its row (16), 31 in all, as
/// `dash_sdk::platform::key_exchange::key_exchange_buckets_to_scan` gives them, from the row
/// the signer computed.
pub(crate) fn identity_buckets(row: u8, column: u8) -> BTreeSet<u8> {
    (0..16u8)
        .map(|other_row| key_exchange_bucket(other_row, column))
        .chain((0..16u8).map(|other_column| key_exchange_bucket(row, other_column)))
        .collect()
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Reads the key exchange buckets of this wallet's identities and keeps the exchanges
    /// written to them or by them ([`KeyExchangeBook`](crate::wallet::identity::KeyExchangeBook)):
    /// counts of all 256 buckets first, proved, then pages only of the buckets whose count
    /// passed a cursor of an identity that reads it. The private row of each identity, the
    /// recovery of its own entries and the decapsulation of those written to it run in
    /// `crypto`.
    ///
    /// Only identities with an identity index read: the row takes the sender recovery secret
    /// at that index. Each starts every bucket at its kept cursor, and at 0 for a bucket it has
    /// none for (a new or restored identity): nothing proves yet where an identity's history
    /// in a bucket begins, so none of it is skipped.
    ///
    /// A page or an identity that cannot be read ends the sync with its error, and every cursor
    /// stays where the last processed page left it. Each processed page is persisted before the
    /// next is read. An entry that is not an exchange for any identity, or does not check, is
    /// passed over. An exchange already kept, read again from the same entry or from another
    /// with the same id (and so the same secret), is kept once, as it was first kept.
    pub async fn sync_key_exchanges<C>(
        &self,
        crypto: &C,
    ) -> Result<KeyExchangeSyncReport, PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + Sync,
    {
        let sdk = std::sync::Arc::clone(&self.sdk);
        self.sync_key_exchanges_from(sdk.as_ref(), crypto).await
    }

    pub(crate) async fn sync_key_exchanges_from<C>(
        &self,
        source: &dyn KeyExchangeSource,
        crypto: &C,
    ) -> Result<KeyExchangeSyncReport, PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + Sync,
    {
        let mut readers = self.key_exchange_readers(crypto).await?;
        let mut report = KeyExchangeSyncReport::default();
        if readers.is_empty() {
            return Ok(report);
        }
        let counts = source.counts().await?;
        let buckets: BTreeSet<u8> = readers
            .iter()
            .flat_map(|reader| reader.buckets.iter().copied())
            .collect();
        let mut identities = ReadIdentities::default();

        for bucket in buckets {
            let count = counts[bucket as usize];
            let mut position = readers
                .iter()
                .filter(|reader| reader.reads(bucket))
                .map(|reader| reader.next_position(bucket))
                .min()
                .unwrap_or(0);
            if count <= position {
                continue;
            }
            report.buckets_read.push(bucket);
            while position < count {
                let page = source.page(bucket, position).await?;
                if page.entries.is_empty() {
                    // A node behind the one that counted: the next sync reads on.
                    break;
                }
                if let Some((index, entry)) = page
                    .entries
                    .iter()
                    .enumerate()
                    .find(|(index, entry)| entry.position != position + *index as u64)
                {
                    return Err(PlatformWalletError::InvalidIdentityData(format!(
                        "key exchange bucket {bucket}: entry {index} of a page read from \
                         position {position} is at position {}",
                        entry.position
                    )));
                }
                let mut next = position + page.entries.len() as u64;
                let mut deferred = false;
                let mut changeset = KeyExchangeChangeSet::default();
                'entries: for entry in &page.entries {
                    report.entries_read += 1;
                    for reader in readers.iter() {
                        if !reader.reads(bucket) || entry.position < reader.next_position(bucket) {
                            continue;
                        }
                        let exchange = match self
                            .open_entry(source, crypto, reader, entry, &mut identities)
                            .await?
                        {
                            OpenedEntry::Exchange(exchange) => *exchange,
                            OpenedEntry::PassedOver => continue,
                            OpenedEntry::NotYetProvable => {
                                // Nothing past this entry is kept as read: the cursor stops
                                // here and a later sync reads the entry again
                                next = entry.position;
                                deferred = true;
                                report.deferred_entries += 1;
                                tracing::debug!(
                                    bucket,
                                    position = entry.position,
                                    block_height = entry.block_height,
                                    "key exchange entry whose identities are not proved at its \
                                     block yet; left for a later sync"
                                );
                                break 'entries;
                            }
                        };
                        let in_this_page = changeset.exchanges.iter().any(|record| {
                            record.owner_id == reader.id
                                && record.exchange.initiator_id == exchange.initiator_id
                                && record.exchange.exchange_id == exchange.exchange_id
                        });
                        if !in_this_page && !self.keeps_exchange(&reader.id, &exchange).await? {
                            report.exchanges_opened += 1;
                            changeset.exchanges.push(KeyExchangeRecord {
                                owner_id: reader.id,
                                exchange,
                            });
                        }
                    }
                }
                for reader in readers.iter_mut() {
                    if reader.reads(bucket) && reader.next_position(bucket) < next {
                        reader.cursors.insert(bucket, next);
                        changeset.cursors.push(KeyExchangeCursorEntry {
                            identity_id: reader.id,
                            bucket,
                            next_position: next,
                        });
                    }
                }
                self.keep_key_exchange_page(changeset).await?;
                if deferred {
                    break;
                }
                position = next;
            }
        }
        Ok(report)
    }

    /// The wallet's identities that read key exchange buckets: those with an identity index,
    /// each with its row (computed in `crypto`), its column and its cursors.
    async fn key_exchange_readers<C>(&self, crypto: &C) -> Result<Vec<Reader>, PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + Sync,
    {
        let identities: Vec<(Identifier, u32, BTreeMap<u8, u64>)> = {
            let wm = self.wallet_manager.read().await;
            let info = self.current_wallet_info(&wm)?;
            info.identity_manager
                .managed_identities()
                .filter_map(|managed| {
                    managed.identity_index.map(|index| {
                        (
                            managed.identity.id(),
                            index,
                            managed.key_exchanges().cursors().clone(),
                        )
                    })
                })
                .collect()
        };
        let mut readers = Vec::with_capacity(identities.len());
        for (id, identity_index, cursors) in identities {
            let row = crypto.key_exchange_row(identity_index, &id).await?;
            let column = key_exchange_column(id.as_bytes());
            readers.push(Reader {
                id,
                identity_index,
                row,
                column,
                buckets: identity_buckets(row, column),
                cursors,
            });
        }
        Ok(readers)
    }

    /// `entry`, of the bucket its page was proved for, opened and checked for `reader`, `None`
    /// when it is not an exchange the reader is a party to, or does not check: in the reader's row, one its recovery
    /// secret opens and that names it as initiator; in its column, one a key it could have been
    /// written to at the entry's append time opens and that names it as recipient. Both are
    /// then checked against the two identities as the network proves them, at that time.
    async fn open_entry<C>(
        &self,
        source: &dyn KeyExchangeSource,
        crypto: &C,
        reader: &Reader,
        entry: &KeyExchangeEntry,
        identities: &mut ReadIdentities,
    ) -> Result<OpenedEntry, PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + Sync,
    {
        let bucket = entry.bucket;
        if let Err(e) = key_exchange_entry_parts(&entry.data) {
            tracing::debug!(bucket, position = entry.position, error = %e,
                "key exchange entry of another format; passed over");
            return Ok(OpenedEntry::PassedOver);
        }
        let mut opened: Option<UnverifiedKeyExchange> = None;
        if bucket >> 4 == reader.row {
            if let Some(secret) = crypto
                .open_key_exchange_recovery(reader.identity_index, &entry.data)
                .await?
            {
                opened = open_key_exchange_with_secret(entry, secret, None)
                    .ok()
                    .filter(|unverified| unverified.initiator_id() == reader.id);
            }
        }
        if opened.is_none() && bucket & 0x0F == reader.column {
            // The keys are the reader's as the network proves them, at or after the entry's
            // block, so a key added since the wallet last read the identity is tried too, and
            // one disabled in that block shows as disabled. Every key of the identity is gone
            // through, not the one the contract keys query names.
            let proved_own = read_again_if_behind(
                &mut identities.own,
                reader.id,
                entry.block_height,
                |proved: &ProvedIdentity| proved.proved_at_height,
                || source.identity(reader.id),
            )
            .await?;
            // The SDK holds the recipient's opening rules: the proof's height, the keys tried,
            // a ciphertext that is not one, and the recipient the entry names. The private keys
            // stay in `crypto`, which decapsulates.
            let identity_index = reader.identity_index;
            let opening =
                open_key_exchange_as_recipient_with(entry, &proved_own, |key, kem_ciphertext| {
                    let key = key.clone();
                    let kem_ciphertext = *kem_ciphertext;
                    async move {
                        Ok::<_, PlatformWalletError>(
                            match crypto
                                .key_exchange_decapsulate(identity_index, &key, &kem_ciphertext)
                                .await?
                            {
                                KeyExchangeDecapsulation::Secret(secret) => {
                                    RecipientDecapsulation::Secret(secret)
                                }
                                KeyExchangeDecapsulation::KeyNotHeld => {
                                    RecipientDecapsulation::NotHeld
                                }
                                KeyExchangeDecapsulation::InvalidCiphertext => {
                                    RecipientDecapsulation::InvalidCiphertext
                                }
                            },
                        )
                    }
                })
                .await?;
            match opening {
                Ok(RecipientOpening::Opened(unverified)) => opened = Some(*unverified),
                Ok(
                    RecipientOpening::NotYetProvable { .. }
                    | RecipientOpening::KeyUnavailable { .. },
                ) => return Ok(OpenedEntry::NotYetProvable),
                Err(e) if e.is_callers_own_failure() => {
                    return Err(PlatformWalletError::Sdk(e.into()))
                }
                // Not an exchange written to the reader: passed over below
                Err(_) => {}
            }
        }
        let Some(unverified) = opened else {
            return Ok(OpenedEntry::PassedOver);
        };
        // Each party is read for the key the entry names of it only, however many keys it
        // holds: a key proved absent refuses the entry, and a failed read stops the sync
        let mut needed = BTreeMap::new();
        unverified.add_needed(&mut needed);
        let mut parties = BTreeMap::new();
        for (id, needs) in &needed {
            let fetched = read_again_if_behind(
                &mut identities.keys,
                (*id, needs.key_ids.clone()),
                needs.at_least_height,
                |proved: &ProvedKeys| proved.proved_at_height(),
                || source.identity_keys(*id, &needs.key_ids),
            )
            .await?;
            parties.insert(*id, fetched);
        }
        match unverified.verify_fetched(&parties) {
            Ok(KeyExchangeCheck::Verified(exchange)) => {
                Ok(OpenedEntry::Exchange(Box::new(StoredKeyExchange {
                    exchange_id: exchange.exchange_id,
                    initiator_id: exchange.initiator_id,
                    recipient_id: exchange.recipient_id,
                    initiator_key_id: exchange.initiator_key_id,
                    recipient_key_id: exchange.recipient_key_id,
                    bucket: exchange.bucket,
                    position: entry.position,
                    block_height: entry.block_height,
                    block_time_ms: entry.block_time_ms,
                    entry: entry.data.clone(),
                })))
            }
            Ok(KeyExchangeCheck::NotYetProvable { .. }) => Ok(OpenedEntry::NotYetProvable),
            Err(e) if e.is_callers_own_failure() => Err(PlatformWalletError::Sdk(e.into())),
            Err(e) => {
                tracing::debug!(bucket, position = entry.position, error = %e,
                    "key exchange entry does not check; passed over");
                Ok(OpenedEntry::PassedOver)
            }
        }
    }

    /// Whether `owner_id` already keeps an exchange under `exchange`'s initiator and id.
    async fn keeps_exchange(
        &self,
        owner_id: &Identifier,
        exchange: &StoredKeyExchange,
    ) -> Result<bool, PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        let info = self.current_wallet_info(&wm)?;
        let Some(book) = info
            .identity_manager
            .managed_identity(owner_id)
            .map(|managed| managed.key_exchanges())
        else {
            return Ok(false);
        };
        Ok(book
            .exchange(&exchange.initiator_id, &exchange.exchange_id)
            .is_some())
    }

    /// Applies one processed page to the identities' books and persists it.
    async fn keep_key_exchange_page(
        &self,
        changeset: KeyExchangeChangeSet,
    ) -> Result<(), PlatformWalletError> {
        {
            let mut wm = self.wallet_manager.write().await;
            let info = self.current_wallet_info_mut(&mut wm)?;
            for cursor in &changeset.cursors {
                if let Some(managed) = info
                    .identity_manager
                    .managed_identity_mut(&cursor.identity_id)
                {
                    managed
                        .key_exchanges_mut()
                        .advance(cursor.bucket, cursor.next_position);
                }
            }
            for record in &changeset.exchanges {
                if let Some(managed) = info.identity_manager.managed_identity_mut(&record.owner_id)
                {
                    managed.key_exchanges_mut().record(record.exchange.clone());
                }
            }
        }
        if changeset.is_empty() {
            return Ok(());
        }
        if let Err(e) = self.persister.store(PlatformWalletChangeSet {
            key_exchanges: Some(changeset),
            ..Default::default()
        }) {
            // The book moved in memory; a restart reads these pages again and opens the same
            // exchanges, so nothing is lost.
            tracing::warn!(error = %e, "failed to persist key exchanges; they are read again");
        }
        Ok(())
    }

    /// The newest exchange `owner_id` keeps with `counterparty`, as it is now, that a new
    /// document can still be keyed by at `at_ms`: one whose recipient still holds the key it
    /// was written to as one an exchange can be written to. The recipient is `owner_id` itself
    /// when the counterparty wrote the exchange, and `counterparty` when the owner did. `None`
    /// when there is none, and a new exchange is needed.
    pub async fn find_key_exchange(
        &self,
        owner_id: &Identifier,
        counterparty: &Identity,
        at_ms: TimestampMillis,
    ) -> Result<Option<StoredKeyExchange>, PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        let info = self.current_wallet_info(&wm)?;
        let owner = info
            .identity_manager
            .managed_identity(owner_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*owner_id))?;
        let counterparty_id = counterparty.id();
        let mut candidates: Vec<&StoredKeyExchange> = owner
            .key_exchanges()
            .exchanges()
            .values()
            .filter(|exchange| exchange.counterparty(owner_id) == counterparty_id)
            .collect();
        candidates.sort_by_key(|exchange| {
            std::cmp::Reverse((exchange.block_height, exchange.position, exchange.bucket))
        });
        Ok(candidates
            .into_iter()
            .find(|exchange| {
                let recipient = if exchange.recipient_id == *owner_id {
                    &owner.identity
                } else {
                    counterparty
                };
                key_exchange_recipient_key(recipient, exchange.recipient_key_id, at_ms).is_ok()
            })
            .cloned())
    }

    /// The secret of `exchange`, one `owner_id` keeps, opened again from its entry in `crypto`:
    /// with the owner's recovery secret when it wrote the exchange, with its key when the
    /// exchange was written to it.
    pub async fn key_exchange_secret<C>(
        &self,
        owner_id: &Identifier,
        exchange: &StoredKeyExchange,
        crypto: &C,
    ) -> Result<Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>, PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + Sync,
    {
        let (identity_index, key) = {
            let wm = self.wallet_manager.read().await;
            let info = self.current_wallet_info(&wm)?;
            let owner = info
                .identity_manager
                .managed_identity(owner_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*owner_id))?;
            let identity_index = owner
                .identity_index
                .ok_or(PlatformWalletError::IdentityIndexNotSet(*owner_id))?;
            let key = owner
                .identity
                .public_keys()
                .get(&exchange.recipient_key_id)
                .cloned();
            (identity_index, key)
        };
        // The exchange is named by where its entry is, never by its id, which links every use
        // of the exchange
        let unopened = || {
            PlatformWalletError::KeyDerivation(format!(
                "the key exchange of {} at position {} of bucket {} does not open with this \
                 wallet's keys",
                exchange.initiator_id, exchange.position, exchange.bucket
            ))
        };
        if exchange.is_initiated_by(owner_id) {
            return crypto
                .open_key_exchange_recovery(identity_index, &exchange.entry)
                .await?
                .ok_or_else(unopened);
        }
        let key = key.ok_or_else(unopened)?;
        let kem_ciphertext = *key_exchange_entry_parts(&exchange.entry)
            .map_err(|_| unopened())?
            .kem_ciphertext;
        match crypto
            .key_exchange_decapsulate(identity_index, &key, &kem_ciphertext)
            .await?
        {
            KeyExchangeDecapsulation::Secret(secret) => Ok(secret),
            KeyExchangeDecapsulation::KeyNotHeld | KeyExchangeDecapsulation::InvalidCiphertext => {
                Err(unopened())
            }
        }
    }
}

/// What one sync has read: the wallet's own identities whole, to try their keys, and the keys
/// entries name of their parties.
#[derive(Default)]
struct ReadIdentities {
    own: BTreeMap<Identifier, ProvedIdentity>,
    keys: BTreeMap<(Identifier, BTreeSet<KeyID>), ProvedKeys>,
}

/// What `read` proves, kept in `kept` under `key` and read once per sync, unless an entry of a
/// later block needs a newer proof than the one kept (`height_of` gives a proof's height). A
/// node may serve the block before the latest: it is asked once more, then the check defers.
async fn read_again_if_behind<K, T, Fut>(
    kept: &mut BTreeMap<K, T>,
    key: K,
    at_least_height: u64,
    height_of: impl Fn(&T) -> u64,
    read: impl Fn() -> Fut,
) -> Result<T, PlatformWalletError>
where
    K: Ord,
    T: Clone,
    Fut: std::future::Future<Output = Result<T, PlatformWalletError>>,
{
    if let Some(proved) = kept.get(&key) {
        if height_of(proved) >= at_least_height {
            return Ok(proved.clone());
        }
    }
    let mut proved = read().await?;
    if height_of(&proved) < at_least_height {
        proved = read().await?;
    }
    kept.insert(key, proved.clone());
    Ok(proved)
}

#[cfg(test)]
#[path = "key_exchanges_tests.rs"]
mod tests;
