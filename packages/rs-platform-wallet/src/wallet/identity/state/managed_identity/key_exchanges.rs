//! The private key exchanges an identity is part of (protocol version 16): where its reading of
//! the key exchange buckets has got to, and the exchanges it has opened.
//!
//! An exchange is an entry of the private `keyExchange` type of the key exchange system
//! contract (`dash_sdk::platform::key_exchange`). The wallet reads the 31 buckets of each of
//! its identities (its column and its private row), opens the entries meant for it, checks
//! them against the identities as the network proves them, and keeps them here.
//!
//! The exchange's secret is kept wrapped: encrypted under the wallet's wrapping key, a random
//! key the host keeps in its secure store (the Keychain, the Android Keystore), so a session
//! reads the store once however many exchanges there are. The entry's bytes are not kept, only
//! where it was read and what it names: the wallet reads the entry again from there when the
//! wrapped secret no longer opens (`IdentityWallet::key_exchange_secret`).
//!
//! The book also keeps what reading the documents written under its exchanges needs, without
//! a secret: per writer of each use of an exchange, its tag key, which recognises that writer's
//! entries and opens none ([`ExchangeWriter`]), and the highest counter opened in each bucket;
//! per private type, a cursor per bucket; the height the identity's exchanges are read to; and
//! the DashPay contact requests opened through them ([`StoredPrivateContactRequestV2`]).

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dash_sdk::platform::dashpay::PrivateContactRequestV2;
use dpp::identity::KeyID;
use dpp::prelude::{Identifier, TimestampMillis};
use platform_encryption::{ContactRequestV2Keys, PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN};

/// The bytes of a wrapped key exchange secret: a format version, a 12-byte nonce, the 32-byte
/// secret encrypted and a 16-byte tag.
pub const WRAPPED_KEY_EXCHANGE_SECRET_LEN: usize = 61;

/// An exchange's secret as the wallet keeps it: ChaCha20-Poly1305 under the wallet's wrapping
/// key, bound to the owner, the initiator and the exchange id. Only the wallet that holds the
/// wrapping key opens it (`IdentityWallet::key_exchange_secret`).
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(try_from = "Vec<u8>", into = "Vec<u8>")
)]
pub struct WrappedKeyExchangeSecret([u8; WRAPPED_KEY_EXCHANGE_SECRET_LEN]);

impl WrappedKeyExchangeSecret {
    /// The wrapped secret of these bytes, as the wallet stored them.
    pub fn from_bytes(bytes: [u8; WRAPPED_KEY_EXCHANGE_SECRET_LEN]) -> Self {
        Self(bytes)
    }

    /// Its bytes, to store.
    pub fn as_bytes(&self) -> &[u8; WRAPPED_KEY_EXCHANGE_SECRET_LEN] {
        &self.0
    }
}

impl TryFrom<&[u8]> for WrappedKeyExchangeSecret {
    type Error = String;

    fn try_from(bytes: &[u8]) -> Result<Self, Self::Error> {
        <[u8; WRAPPED_KEY_EXCHANGE_SECRET_LEN]>::try_from(bytes)
            .map(Self)
            .map_err(|_| {
                format!(
                    "a wrapped key exchange secret is {WRAPPED_KEY_EXCHANGE_SECRET_LEN} bytes, \
                     not {}",
                    bytes.len()
                )
            })
    }
}

impl TryFrom<Vec<u8>> for WrappedKeyExchangeSecret {
    type Error = String;

    fn try_from(bytes: Vec<u8>) -> Result<Self, Self::Error> {
        Self::try_from(bytes.as_slice())
    }
}

impl From<WrappedKeyExchangeSecret> for Vec<u8> {
    fn from(wrapped: WrappedKeyExchangeSecret) -> Self {
        wrapped.0.to_vec()
    }
}

// Ciphertext, but bound to the exchange's id, which links every use of the exchange
impl std::fmt::Debug for WrappedKeyExchangeSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WrappedKeyExchangeSecret(..)")
    }
}

/// An exchange the wallet opened and checked, as it is kept: what its entry names, where the
/// entry is, and its secret, wrapped.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StoredKeyExchange {
    /// The exchange's id, derived from its secret (`platform_encryption::key_exchange_id`). With
    /// the initiator, it identifies the exchange.
    pub exchange_id: [u8; 32],
    /// The identity that wrote the entry.
    pub initiator_id: Identifier,
    /// The identity the entry is for.
    pub recipient_id: Identifier,
    /// The initiator's `ECDSA_P384` key that signed it.
    pub initiator_key_id: KeyID,
    /// The recipient's `ML_KEM_768_ECDH_P384` key the secret was encapsulated to.
    pub recipient_key_id: KeyID,
    /// The bucket it was read from, which it names.
    pub bucket: u8,
    /// Its position in that bucket, from 0 in append order.
    pub position: u64,
    /// The height of the block that appended it, from Drive's proved header.
    pub block_height: u64,
    /// The time of the block that appended it, from Drive's proved header: the time both keys
    /// were judged at.
    pub block_time_ms: TimestampMillis,
    /// The exchange's secret, wrapped under the wallet's wrapping key. Where it no longer opens
    /// (the host's wrapping key was replaced), the entry is read again at `bucket` and
    /// `position` and opened with the seed.
    pub wrapped_secret: WrappedKeyExchangeSecret,
}

impl StoredKeyExchange {
    /// The other party of the exchange, seen from `owner_id`, one of the two.
    pub fn counterparty(&self, owner_id: &Identifier) -> Identifier {
        if self.initiator_id == *owner_id {
            self.recipient_id
        } else {
            self.initiator_id
        }
    }

    /// Whether `owner_id` wrote the exchange, and so opens it with its recovery secret
    /// rather than with its key.
    pub fn is_initiated_by(&self, owner_id: &Identifier) -> bool {
        self.initiator_id == *owner_id
    }
}

// The id links every use of the exchange, so it is not printed, nor the wrapped secret bound
// to it.
impl std::fmt::Debug for StoredKeyExchange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredKeyExchange")
            .field("initiator_id", &self.initiator_id)
            .field("recipient_id", &self.recipient_id)
            .field("initiator_key_id", &self.initiator_key_id)
            .field("recipient_key_id", &self.recipient_key_id)
            .field("bucket", &self.bucket)
            .field("position", &self.position)
            .field("block_height", &self.block_height)
            .field("block_time_ms", &self.block_time_ms)
            .finish_non_exhaustive()
    }
}

/// One writer's documents of one private type under one kept exchange: what its tag key and
/// its counters are kept by. The exchange is named by its initiator and id, as the book keeps it,
/// and the writer is one of its two parties.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ExchangeWriter {
    /// The exchange's initiator.
    pub initiator_id: Identifier,
    /// The exchange's id.
    pub exchange_id: [u8; 32],
    /// The contract declaring the private type.
    pub contract_id: Identifier,
    /// The private type.
    pub document_type_name: String,
    /// The party whose documents these are.
    pub writer_id: Identifier,
}

// The id links every use of the exchange, so it is not printed
impl std::fmt::Debug for ExchangeWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExchangeWriter")
            .field("initiator_id", &self.initiator_id)
            .field("contract_id", &self.contract_id)
            .field("document_type_name", &self.document_type_name)
            .field("writer_id", &self.writer_id)
            .finish_non_exhaustive()
    }
}

/// What an opened `privateContactRequestV2` entry holds.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PrivateContactRequestV2Contents {
    /// A request the type's schema takes.
    Request(
        #[cfg_attr(
            feature = "serde",
            serde(with = "crate::changeset::serde_adapters::private_contact_request_v2")
        )]
        PrivateContactRequestV2,
    ),
    /// The entry opened under its channel, but its bytes are not a request the type takes:
    /// kept as read, so it is not read again, with why. Nothing about the exchange or the
    /// writer is judged from it.
    Rejected(String),
}

// The request's own `Debug` prints only the presence of its payment destinations
impl std::fmt::Debug for PrivateContactRequestV2Contents {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Request(request) => f.debug_tuple("Request").field(request).finish(),
            Self::Rejected(reason) => f.debug_tuple("Rejected").field(reason).finish(),
        }
    }
}

/// A DashPay contact request through a key exchange (`privateContactRequestV2`) that the
/// identity opened: one it sent, when the writer is the identity, or one written to it.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StoredPrivateContactRequestV2 {
    /// The bucket of the type's store it was read from: its exchange's own.
    pub bucket: u16,
    /// Its position in that bucket, from 0 in append order.
    pub position: u64,
    /// The initiator of the exchange it was written under.
    pub initiator_id: Identifier,
    /// The id of the exchange it was written under.
    pub exchange_id: [u8; 32],
    /// The party whose channel it came under: the identity for a request in its own direction,
    /// the counterparty for one written to it. It names the direction, not who wrote it: both
    /// parties hold the exchange's secret, so either can write in either direction.
    pub writer_id: Identifier,
    /// The writer's counter in that bucket.
    pub counter: u64,
    /// The height of the block that appended it, from Drive's proved header.
    pub block_height: u64,
    /// The time of the block that appended it, from Drive's proved header.
    pub block_time_ms: TimestampMillis,
    /// What it holds.
    pub contents: PrivateContactRequestV2Contents,
    /// The SHA-256 of the entry's bytes: a byte-identical copy appended later, at another
    /// position, is the same request and is not kept again.
    pub entry_hash: [u8; 32],
    /// The entry's clear salt. With `payload_hash` it tells an entry the identity wrote from one
    /// the counterparty wrote in its direction (`ContactRequestV2Keys::entry_salt`).
    pub entry_salt: [u8; PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN],
    /// The SHA-256 of what the entry opened to, as it was read: a request encoded again could
    /// differ from it.
    pub payload_hash: [u8; 32],
}

impl StoredPrivateContactRequestV2 {
    /// Whether it came in `owner_id`'s own direction, the one its own requests take. It is not
    /// proof that `owner_id` wrote it ([`Self::writer_id`]): only its salt is
    /// ([`Self::is_written_with`]).
    pub fn is_outgoing(&self, owner_id: &Identifier) -> bool {
        self.writer_id == *owner_id
    }

    /// Where its entry stands among all of an identity's, the one appended last greatest.
    pub(crate) fn appended(&self) -> (u64, u16, u64) {
        (self.block_height, self.bucket, self.position)
    }

    /// Whether the identity whose `keys` these are wrote it: its entry carries the salt only that
    /// identity can compute for its place and contents.
    pub fn is_written_with(&self, keys: &ContactRequestV2Keys) -> bool {
        u8::try_from(self.bucket).is_ok_and(|bucket| {
            let salt = keys.entry_salt(&self.exchange_id, bucket, self.counter, &self.payload_hash);
            salt == self.entry_salt
        })
    }
}

// The exchange id links every use of the exchange, so it is not printed
impl std::fmt::Debug for StoredPrivateContactRequestV2 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredPrivateContactRequestV2")
            .field("bucket", &self.bucket)
            .field("position", &self.position)
            .field("initiator_id", &self.initiator_id)
            .field("writer_id", &self.writer_id)
            .field("block_height", &self.block_height)
            .field("block_time_ms", &self.block_time_ms)
            .field("contents", &self.contents)
            .finish_non_exhaustive()
    }
}

/// Which book a [`KeyExchangeBook`] is. A book made anew, for an identity added or loaded
/// again, is another book; a clone of a book is the same one. A reader takes it when it starts
/// and keeps what it read only for the same book (`IdentityWallet::keep_key_exchange_page`):
/// a book made anew since has not read what the reader skipped on the old one's word.
///
/// It is not content: two books holding the same compare equal, whichever books they are.
#[derive(Clone, Default)]
pub(crate) struct BookIncarnation(Arc<()>);

impl BookIncarnation {
    /// Whether `other` is this book.
    pub(crate) fn is(&self, other: &BookIncarnation) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl PartialEq for BookIncarnation {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for BookIncarnation {}

/// What an identity knows of the key exchanges: where its reading of each bucket has got to,
/// the exchanges it has opened, and what reading the documents written under them needs.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct KeyExchangeBook {
    /// Which book this is (not content).
    incarnation: BookIncarnation,
    /// The position of the next entry to read in each bucket the identity reads. A bucket
    /// absent here starts at 0: nothing proves where the identity's history in it begins, so
    /// none of it is skipped.
    pub(crate) cursors: BTreeMap<u8, u64>,
    /// The exchanges opened and checked, keyed by initiator and exchange id.
    pub(crate) exchanges: BTreeMap<(Identifier, [u8; 32]), StoredKeyExchange>,
    /// The height every exchange of the identity is read to: the proved height of the counts of
    /// the last key exchange sync that read every entry they counted in the identity's buckets.
    /// `None` before one: then no document written under an exchange is judged. Only moves
    /// forward.
    pub(crate) exchanges_read_to: Option<u64>,
    /// The tag key of each writer of each use of a kept exchange: recognises the writer's
    /// entries, opens none.
    pub(crate) tag_keys: BTreeMap<ExchangeWriter, [u8; 32]>,
    /// The highest counter opened of each writer in each bucket.
    pub(crate) channel_counters: BTreeMap<(ExchangeWriter, u8), u64>,
    /// The position of the next entry to read in each bucket of each private type read under
    /// exchanges, by contract, type and bucket.
    pub(crate) document_cursors: BTreeMap<(Identifier, String, u16), u64>,
    /// The DashPay contact requests through a key exchange opened, by bucket and position.
    pub(crate) private_contact_requests_v2: BTreeMap<(u16, u64), StoredPrivateContactRequestV2>,
    /// The entry hashes of those requests, to know a copy.
    private_contact_request_v2_entries: BTreeSet<[u8; 32]>,
}

// The exchanges are keyed by their ids, which link every use of an exchange, so the keys are
// not printed: only the exchanges, whose own `Debug` leaves the id out.
impl std::fmt::Debug for KeyExchangeBook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyExchangeBook")
            .field("cursors", &self.cursors)
            .field("exchanges", &self.exchanges.values().collect::<Vec<_>>())
            .field("exchanges_read_to", &self.exchanges_read_to)
            .field("tag_keys", &self.tag_keys.len())
            .field("document_cursors", &self.document_cursors)
            .field(
                "private_contact_requests_v2",
                &self
                    .private_contact_requests_v2
                    .values()
                    .collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

impl KeyExchangeBook {
    /// Which book this is.
    pub(crate) fn incarnation(&self) -> &BookIncarnation {
        &self.incarnation
    }

    /// The position of the next entry to read in `bucket`.
    pub fn next_position(&self, bucket: u8) -> u64 {
        self.cursors.get(&bucket).copied().unwrap_or(0)
    }

    /// Every bucket's cursor.
    pub fn cursors(&self) -> &BTreeMap<u8, u64> {
        &self.cursors
    }

    /// The exchanges opened, keyed by initiator and exchange id.
    pub fn exchanges(&self) -> &BTreeMap<(Identifier, [u8; 32]), StoredKeyExchange> {
        &self.exchanges
    }

    /// The exchange `exchange_id` of `initiator_id`, if opened.
    pub fn exchange(
        &self,
        initiator_id: &Identifier,
        exchange_id: &[u8; 32],
    ) -> Option<&StoredKeyExchange> {
        self.exchanges.get(&(*initiator_id, *exchange_id))
    }

    /// Moves `bucket`'s cursor to `next_position`. A cursor never moves back.
    pub(crate) fn advance(&mut self, bucket: u8, next_position: u64) {
        let cursor = self.cursors.entry(bucket).or_insert(0);
        if next_position > *cursor {
            *cursor = next_position;
        }
    }

    /// Records `exchange`. An exchange already kept under its initiator and id is left as it
    /// is: the id is derived from the secret, so an entry with the same id, the same one read
    /// again or another, is the same exchange.
    ///
    /// Returns whether it was added.
    pub(crate) fn record(&mut self, exchange: StoredKeyExchange) -> bool {
        match self
            .exchanges
            .entry((exchange.initiator_id, exchange.exchange_id))
        {
            Entry::Vacant(vacant) => {
                vacant.insert(exchange);
                true
            }
            Entry::Occupied(_) => false,
        }
    }

    /// Replaces the wrapped secret of the kept exchange `exchange_id` of `initiator_id` with
    /// `wrapped_secret`, a wrap of the same secret under the wallet's current wrapping key.
    /// Nothing when the exchange is not kept.
    pub(crate) fn rewrap(
        &mut self,
        initiator_id: &Identifier,
        exchange_id: &[u8; 32],
        wrapped_secret: WrappedKeyExchangeSecret,
    ) {
        if let Some(kept) = self.exchanges.get_mut(&(*initiator_id, *exchange_id)) {
            kept.wrapped_secret = wrapped_secret;
        }
    }

    /// Replay surface for load: the cursors and exchanges as persisted.
    pub fn restore(
        &mut self,
        cursors: BTreeMap<u8, u64>,
        exchanges: impl IntoIterator<Item = StoredKeyExchange>,
    ) {
        for (bucket, position) in cursors {
            self.advance(bucket, position);
        }
        for exchange in exchanges {
            self.record(exchange);
        }
    }

    /// Replay surface for load: what reading the documents written under the exchanges has
    /// kept, as persisted.
    pub fn restore_exchange_documents(&mut self, documents: KeyExchangeDocumentsRestore) {
        if let Some(height) = documents.exchanges_read_to {
            self.read_exchanges_to(height);
        }
        for (writer, tag_key) in documents.tag_keys {
            self.keep_tag_key(writer, tag_key);
        }
        for ((writer, bucket), highest_opened) in documents.channel_counters {
            self.open_counter(writer, bucket, highest_opened);
        }
        for ((contract_id, document_type_name, bucket), next_position) in documents.document_cursors
        {
            self.advance_document_cursor(contract_id, document_type_name, bucket, next_position);
        }
        for request in documents.private_contact_requests_v2 {
            self.record_private_contact_request_v2(request);
        }
    }

    /// The height every exchange of the identity is read to, `None` before a key exchange sync
    /// read every entry it counted in the identity's buckets.
    pub fn exchanges_read_to(&self) -> Option<u64> {
        self.exchanges_read_to
    }

    /// Moves the height the exchanges are read to up to `height`. It never moves back.
    pub(crate) fn read_exchanges_to(&mut self, height: u64) {
        if self
            .exchanges_read_to
            .is_none_or(|read_to| height > read_to)
        {
            self.exchanges_read_to = Some(height);
        }
    }

    /// The tag key of `writer`, if kept.
    pub fn tag_key(&self, writer: &ExchangeWriter) -> Option<&[u8; 32]> {
        self.tag_keys.get(writer)
    }

    /// Keeps `tag_key` as `writer`'s. One already kept stays: it is derived from the
    /// exchange's secret, so it is the same.
    pub(crate) fn keep_tag_key(&mut self, writer: ExchangeWriter, tag_key: [u8; 32]) {
        self.tag_keys.entry(writer).or_insert(tag_key);
    }

    /// The highest counter opened of `writer` in `bucket`, `None` before any.
    pub fn highest_opened(&self, writer: &ExchangeWriter, bucket: u8) -> Option<u64> {
        // The key is owned, so the writer is cloned for the lookup
        self.channel_counters
            .get(&(writer.clone(), bucket))
            .copied()
    }

    /// Records that `writer`'s counter `highest_opened` opened in `bucket`. The highest stays.
    pub(crate) fn open_counter(&mut self, writer: ExchangeWriter, bucket: u8, highest_opened: u64) {
        let kept = self
            .channel_counters
            .entry((writer, bucket))
            .or_insert(highest_opened);
        if highest_opened > *kept {
            *kept = highest_opened;
        }
    }

    /// The position of the next entry to read in `bucket` of the private type
    /// `document_type_name` of `contract_id`, read under exchanges: 0 before any.
    pub fn document_next_position(
        &self,
        contract_id: &Identifier,
        document_type_name: &str,
        bucket: u16,
    ) -> u64 {
        self.document_cursors
            .get(&(*contract_id, document_type_name.to_string(), bucket))
            .copied()
            .unwrap_or(0)
    }

    /// Moves the cursor of `bucket` of the private type `document_type_name` of `contract_id`
    /// to `next_position`. A cursor never moves back.
    pub(crate) fn advance_document_cursor(
        &mut self,
        contract_id: Identifier,
        document_type_name: String,
        bucket: u16,
        next_position: u64,
    ) {
        let cursor = self
            .document_cursors
            .entry((contract_id, document_type_name, bucket))
            .or_insert(0);
        if next_position > *cursor {
            *cursor = next_position;
        }
    }

    /// The DashPay contact requests through a key exchange opened, by bucket and position.
    pub fn private_contact_requests_v2(
        &self,
    ) -> &BTreeMap<(u16, u64), StoredPrivateContactRequestV2> {
        &self.private_contact_requests_v2
    }

    /// Whether a request whose entry has `entry_hash` is kept: a byte-identical copy of one
    /// opened before.
    pub fn keeps_private_contact_request_v2_entry(&self, entry_hash: &[u8; 32]) -> bool {
        self.private_contact_request_v2_entries.contains(entry_hash)
    }

    /// Records `request`. One already kept at its bucket and position, or a copy of one kept
    /// (the same entry hash), stays as it is. Returns whether it was added.
    pub(crate) fn record_private_contact_request_v2(
        &mut self,
        request: StoredPrivateContactRequestV2,
    ) -> bool {
        if self
            .private_contact_request_v2_entries
            .contains(&request.entry_hash)
        {
            return false;
        }
        match self
            .private_contact_requests_v2
            .entry((request.bucket, request.position))
        {
            Entry::Vacant(vacant) => {
                self.private_contact_request_v2_entries
                    .insert(request.entry_hash);
                vacant.insert(request);
                true
            }
            Entry::Occupied(_) => false,
        }
    }

    /// The tag key of each writer of each use of a kept exchange.
    pub(crate) fn tag_keys(&self) -> &BTreeMap<ExchangeWriter, [u8; 32]> {
        &self.tag_keys
    }

    /// The highest counter opened of each writer in each bucket.
    pub(crate) fn channel_counters(&self) -> &BTreeMap<(ExchangeWriter, u8), u64> {
        &self.channel_counters
    }

    /// The cursors of the private types read under exchanges, by contract, type and bucket.
    pub(crate) fn document_cursors(&self) -> &BTreeMap<(Identifier, String, u16), u64> {
        &self.document_cursors
    }
}

/// What a load restores of the documents read under one identity's exchanges
/// ([`KeyExchangeBook::restore_exchange_documents`]).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct KeyExchangeDocumentsRestore {
    /// The height the exchanges are read to.
    pub exchanges_read_to: Option<u64>,
    /// The tag key of each writer.
    pub tag_keys: BTreeMap<ExchangeWriter, [u8; 32]>,
    /// The highest counter opened of each writer in each bucket.
    pub channel_counters: BTreeMap<(ExchangeWriter, u8), u64>,
    /// The cursor of each bucket of each private type, by contract, type and bucket.
    pub document_cursors: BTreeMap<(Identifier, String, u16), u64>,
    /// The DashPay contact requests through a key exchange opened.
    pub private_contact_requests_v2: Vec<StoredPrivateContactRequestV2>,
}

// The tag keys link a writer's entries, so only how many there are is printed
impl std::fmt::Debug for KeyExchangeDocumentsRestore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyExchangeDocumentsRestore")
            .field("exchanges_read_to", &self.exchanges_read_to)
            .field("tag_keys", &self.tag_keys.len())
            .field("document_cursors", &self.document_cursors)
            .field(
                "private_contact_requests_v2",
                &self.private_contact_requests_v2,
            )
            .finish_non_exhaustive()
    }
}
