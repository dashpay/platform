//! Private documents keyed by a key exchange: version 2 of the private document envelope
//! (`platform_encryption`'s `private_document_exchange`).
//!
//! Two identities that share a key exchange write each other private documents of any private
//! type under the exchange's use key for that contract, type and writer. One exchange serves a
//! pair in both directions and for every type; no identity key is used per entry, and the
//! caller hands over the exchange's secret ([`ExchangeSecret`]), never a private key, and only
//! to seal an entry or to open one that matched.
//!
//! - Writing: [`seal_private_document_with_exchange`] checks the properties against the type and
//!   seals one entry for one bucket of its store, at the writer's next counter in that bucket
//!   ([`ExchangeDocumentReader::next_counter`] of the writer's own channel there).
//! - Reading: an [`ExchangeDocumentReader`] holds, for each writer it follows under each
//!   exchange in each bucket (a channel), the channel's tag key ([`ExchangeTagKey`]) and the
//!   tags of the counters it expects, and no secret that opens an entry. It matches an entry by
//!   its first bytes, with no secret and no trial decryption
//!   ([`ExchangeDocumentReader::match_entry`]), and only an entry that matched is opened, with
//!   its channel's exchange ([`ExchangeDocumentReader::open_matched`]). So a wallet scans with
//!   tag keys kept in its ordinary data and takes an exchange's secret out of its secure store
//!   only for an entry that matched. An entry that does not match or open is not the reader's
//!   and is passed over ([`ExchangeEntryMatch::NotMine`], [`ExchangeEntryOutcome::NotMine`]),
//!   never an error.
//!
//! The reader's rules:
//! - Each bucket is a sequence of its own: a writer's counters run per bucket, and the bucket
//!   is an input of every tag. So the buckets of a type are read one at a time, in any order,
//!   each from its own cursor, and what is read in one changes nothing in another.
//! - It expects, per channel, [`PRIVATE_DOCUMENT_EXCHANGE_LOOKAHEAD`] counters past the highest
//!   it has opened (from 0 before any) and [`PRIVATE_DOCUMENT_EXCHANGE_TRAILING`] up to and
//!   including it. An entry outside that range is not recognised: one behind it is from a writer
//!   that did not read the bucket before writing, one ahead of it from a writer that skipped
//!   counters, and neither happens to a writer that takes the highest counter it has seen plus
//!   one after reading the bucket it writes to, to the current height.
//! - A counter moves only on an entry that opens. An entry that copies a tag but does not open
//!   changes nothing: the tag stays expected.
//! - A tag stays expected after it is matched, as long as its counter is in range: a second
//!   entry under one counter (another device of the writer, which used it too, with another
//!   salt) opens as well, before or after the range has moved past it.
//! - A byte-identical entry the reader has opened before is a copy, appended again by anyone
//!   who read the first one, and is ignored, before any secret is taken
//!   ([`ExchangeEntryMatch::Duplicate`]). A copy into
//!   another bucket does not open: the bucket is authenticated. The reader knows the entries
//!   it opened only while it runs: one restored from each channel's highest counter reads each
//!   bucket on from the caller's cursor, so it is not handed an entry it read before, and the
//!   caller keeps what it reads by the entry's bucket and position, so a page read twice
//!   changes nothing.
//! - It judges an entry only once every exchange appended up to the entry's block is read
//!   ([`ExchangeDocumentReader::set_exchanges_read_to`]). A writer seals under an exchange only
//!   once a proof shows it appended, so an entry's exchange is appended no later than the
//!   entry: read to that height, an entry no channel opens is not the reader's. One above it
//!   is not judged yet ([`ExchangeEntryMatch::NotYet`]): the bucket's cursor stops there and
//!   the entry is read again once the exchanges are read further. No entry is kept unmatched.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

use dpp::dashcore::hashes::sha256;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::document_type::encode_private_document_payload;
use dpp::data_contract::DataContract;
use dpp::platform_value::{BinaryData, Identifier, Value};
use dpp::version::PlatformVersion;
use platform_encryption::{
    key_exchange_id, key_exchange_use_key, open_private_document_exchange_entry,
    private_document_exchange_entry_tag, private_document_exchange_tag,
    private_document_exchange_tag_key, seal_private_document_exchange_entry,
    PrivateDocumentExchangeError, KEY_EXCHANGE_SHARED_SECRET_LEN,
    PRIVATE_DOCUMENT_EXCHANGE_LOOKAHEAD, PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN,
    PRIVATE_DOCUMENT_EXCHANGE_TAG_LEN, PRIVATE_DOCUMENT_EXCHANGE_TRAILING,
};
use zeroize::Zeroizing;

#[cfg(feature = "key-exchange-contract")]
use crate::platform::key_exchange::KeyExchange;
use crate::platform::private_document_scan::validate_private_document_properties;
use crate::platform::private_document_seal::PrivateDocumentSealError;

/// A key exchange's secret, borrowed from the caller, which opened the exchange, with the
/// exchange's id derived from it: all a document keyed by it needs. Neither is printed: the
/// secret reads every document of the exchange, and the id links them.
#[derive(Clone, Copy)]
pub struct ExchangeSecret<'a> {
    shared_secret: &'a [u8; KEY_EXCHANGE_SHARED_SECRET_LEN],
    exchange_id: [u8; 32],
}

impl<'a> ExchangeSecret<'a> {
    /// The exchange whose shared secret is `shared_secret`. Its id is derived from the secret
    /// (`platform_encryption::key_exchange_id`), so the two always belong together.
    pub fn new(shared_secret: &'a [u8; KEY_EXCHANGE_SHARED_SECRET_LEN]) -> Self {
        Self {
            shared_secret,
            exchange_id: key_exchange_id(shared_secret),
        }
    }
}

impl fmt::Debug for ExchangeSecret<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExchangeSecret").finish_non_exhaustive()
    }
}

#[cfg(feature = "key-exchange-contract")]
impl<'a> From<&'a KeyExchange> for ExchangeSecret<'a> {
    fn from(exchange: &'a KeyExchange) -> Self {
        Self::new(&exchange.shared_secret)
    }
}

/// The use key of `exchange` for the documents of `document_type_name` of `contract_id` that
/// `writer_id` writes (`platform_encryption::key_exchange_use_key`). Wiped on drop.
fn use_key(
    exchange: ExchangeSecret,
    contract_id: &[u8; 32],
    document_type_name: &str,
    writer_id: &Identifier,
) -> Zeroizing<[u8; 32]> {
    Zeroizing::new(key_exchange_use_key(
        exchange.shared_secret,
        &exchange.exchange_id,
        contract_id,
        document_type_name,
        writer_id.as_bytes(),
    ))
}

/// One entry to write under an exchange.
pub struct ExchangeDocumentRequest<'a> {
    /// The contract declaring the private type.
    pub contract: &'a DataContract,
    /// The private type's name.
    pub document_type_name: &'a str,
    /// The bucket of the type's store the entry is appended to: 0 for a type without buckets.
    pub bucket: u16,
    /// The writing identity, one of the exchange's two parties.
    pub writer_id: Identifier,
    /// The writer's counter for this entry in its bucket: the highest it has seen of its own
    /// under this exchange, type and contract in that bucket, plus one, after reading the
    /// bucket to the current height (0 for its first there).
    pub counter: u64,
    /// The entry's properties, checked against the type's schema.
    pub properties: &'a BTreeMap<String, Value>,
}

impl fmt::Debug for ExchangeDocumentRequest<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExchangeDocumentRequest")
            .field("contract_id", &self.contract.id())
            .field("document_type_name", &self.document_type_name)
            .field("bucket", &self.bucket)
            .field("writer_id", &self.writer_id)
            .finish_non_exhaustive()
    }
}

/// Why an entry under an exchange was not sealed.
#[derive(Debug, thiserror::Error)]
pub enum ExchangeDocumentSealError {
    /// The type or the properties, refused as a version 1 entry's are: an unknown type, a type
    /// that is not private, properties the schema refuses or a payload the entry does not hold.
    #[error(transparent)]
    Request(#[from] PrivateDocumentSealError),
    /// The bucket is not one of the type's store.
    #[error(
        "bucket {bucket} is not one of the {buckets} buckets of private type \
         \"{document_type_name}\""
    )]
    BucketOutOfRange {
        /// The type.
        document_type_name: String,
        /// The bucket asked for.
        bucket: u16,
        /// How many buckets the type has.
        buckets: u16,
    },
    /// The envelope does not seal entries of the type's size (smaller than its 51 bytes of
    /// overhead), or its encryption failed, which is not expected.
    #[error(transparent)]
    Envelope(PrivateDocumentExchangeError),
}

/// Seals `request` into one entry of its type's store, of the type's entry size, keyed by
/// `exchange` (the exchange's use key for the type and the writer, at the request's counter in
/// its bucket). `salt` must be 16 fresh random bytes for every entry, never reused, not even on
/// a retry. The one exception is a type with its own rule that computes the salt from the
/// entry's place and payload under a secret of the writer's, as DashPay's contact requests have
/// (`platform_encryption::ContactRequestV2Keys::entry_salt`): the same entry sealed again is then
/// the same bytes, which a reader ignores as a copy, and another payload gets another salt.
///
/// Seal under an exchange only once a proof shows it appended. An entry appended in a block
/// before its exchange's may be passed over: a reader judges an entry once it has read the
/// exchanges up to the entry's block, and this one's exchange is not among them yet.
pub fn seal_private_document_with_exchange(
    request: &ExchangeDocumentRequest,
    exchange: ExchangeSecret,
    salt: &[u8; PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN],
    platform_version: &PlatformVersion,
) -> Result<BinaryData, ExchangeDocumentSealError> {
    let contract_id = request.contract.id();
    let document_type_name = || request.document_type_name.to_string();
    let document_type = request
        .contract
        .document_type_for_name(request.document_type_name)
        .map_err(|error| PrivateDocumentSealError::UnknownDocumentType {
            contract_id,
            document_type_name: document_type_name(),
            reason: error.to_string(),
        })?;
    let config =
        document_type
            .private_document()
            .ok_or_else(|| PrivateDocumentSealError::NotPrivate {
                contract_id,
                document_type_name: document_type_name(),
            })?;
    let entry_size = config.entry_size() as usize;
    // The type's buckets are the type's rule; the envelope binds a bucket in one byte
    let bucket = u8::try_from(request.bucket)
        .ok()
        .filter(|_| config.has_bucket(request.bucket))
        .ok_or_else(|| ExchangeDocumentSealError::BucketOutOfRange {
            document_type_name: document_type_name(),
            bucket: request.bucket,
            buckets: config.buckets(),
        })?;
    validate_private_document_properties(
        request.contract,
        request.document_type_name,
        request.properties,
        platform_version,
    )
    .map_err(|reason| PrivateDocumentSealError::InvalidProperties {
        document_type_name: document_type_name(),
        reason,
    })?;
    let payload = Zeroizing::new(
        encode_private_document_payload(document_type, request.properties.clone()).map_err(
            |source| PrivateDocumentSealError::PayloadEncoding {
                document_type_name: document_type_name(),
                source: Box::new(source),
            },
        )?,
    );
    let key = use_key(
        exchange,
        contract_id.as_bytes(),
        request.document_type_name,
        &request.writer_id,
    );
    let entry = seal_private_document_exchange_entry(
        &key,
        request.counter,
        salt,
        bucket,
        entry_size,
        &payload,
    )
    .map_err(|error| match error {
        PrivateDocumentExchangeError::PayloadTooLarge {
            payload_len,
            entry_size,
            capacity,
        } => ExchangeDocumentSealError::Request(PrivateDocumentSealError::PayloadTooLarge {
            document_type_name: document_type_name(),
            payload_len,
            entry_size,
            capacity,
        }),
        other => ExchangeDocumentSealError::Envelope(other),
    })?;
    Ok(BinaryData::new(entry))
}

/// What recognises one writer's entries under one exchange, of one contract and type, without
/// opening any (`platform_encryption::private_document_exchange_tag_key` of the use key).
/// Whoever holds it can tell which entries are that writer's and compute the tags of its later
/// ones, but cannot open them, write one that opens, or derive the use key or the exchange's
/// secret from it. So a wallet keeps it with its ordinary data, builds an
/// [`ExchangeDocumentReader`] from it, and takes the exchange's secret out of its secure store
/// only for an entry whose tag matches. It links the writer's entries, so it is not printed.
#[derive(Clone, PartialEq, Eq)]
pub struct ExchangeTagKey(Zeroizing<[u8; 32]>);

impl ExchangeTagKey {
    /// The tag key of the entries `writer_id` writes under `exchange` to the private type
    /// `document_type_name` of `contract_id`.
    pub fn derive(
        exchange: ExchangeSecret,
        contract_id: &Identifier,
        document_type_name: &str,
        writer_id: &Identifier,
    ) -> Self {
        Self::of_use_key(&use_key(
            exchange,
            contract_id.as_bytes(),
            document_type_name,
            writer_id,
        ))
    }

    fn of_use_key(use_key: &[u8; 32]) -> Self {
        Self(Zeroizing::new(private_document_exchange_tag_key(use_key)))
    }

    /// A tag key as kept ([`Self::to_bytes`]).
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    /// The tag key's bytes, to keep.
    pub fn to_bytes(&self) -> [u8; 32] {
        *self.0
    }
}

impl fmt::Debug for ExchangeTagKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExchangeTagKey").finish_non_exhaustive()
    }
}

/// A writer an [`ExchangeDocumentReader`] follows under one exchange in one bucket: an id of
/// the reader that gave it, which no other reader takes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ExchangeChannelId {
    reader: u64,
    index: usize,
}

impl fmt::Debug for ExchangeChannelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ExchangeChannelId({})", self.index)
    }
}

/// Why a reader refused a call about one of its channels. Both are the caller's own mistake.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ExchangeChannelError {
    /// The channel id is not one this reader gave.
    #[error("the channel is not one this reader follows")]
    UnknownChannel,
    /// The exchange handed over to open an entry is not the channel's: the tag key it gives
    /// for the channel's writer is another. Nothing changed.
    #[error("the exchange handed over is not the channel's")]
    WrongExchange,
}

/// Each reader's number, which its channel ids carry.
static NEXT_READER: AtomicU64 = AtomicU64::new(0);

/// An entry whose tag is one a channel expects ([`ExchangeDocumentReader::match_entry`]), to
/// open with that channel's exchange ([`ExchangeDocumentReader::open_matched`]).
#[derive(Clone, Copy)]
pub struct MatchedExchangeEntry {
    channel: ExchangeChannelId,
    bucket: u8,
    counter: u64,
}

impl MatchedExchangeEntry {
    /// The channel whose tag the entry carries: open it with that channel's exchange.
    pub fn channel(&self) -> ExchangeChannelId {
        self.channel
    }
}

impl fmt::Debug for MatchedExchangeEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The counter is an input of the entry's tag, so it is no more printed than the key
        f.debug_struct("MatchedExchangeEntry")
            .field("channel", &self.channel)
            .finish_non_exhaustive()
    }
}

/// What matching an entry by its tag gave ([`ExchangeDocumentReader::match_entry`]), with no
/// secret.
#[derive(Debug)]
pub enum ExchangeEntryMatch {
    /// Its tag is one a channel expects: open it with the channel's exchange
    /// ([`ExchangeDocumentReader::open_matched`]).
    Matched(MatchedExchangeEntry),
    /// A byte-identical copy of an entry the reader has opened, appended again: ignored.
    Duplicate {
        /// The channel the original was written in.
        channel: ExchangeChannelId,
    },
    /// Not an entry of a channel the reader follows, at a counter it expects: passed over.
    /// Nothing changed.
    NotMine,
    /// Appended in a block above the height the reader's exchanges are read to
    /// ([`ExchangeDocumentReader::set_exchanges_read_to`]), so it may be under an exchange not
    /// read yet: nothing is judged and nothing changed. Stop the bucket's cursor at this entry
    /// and read it again once the exchanges are read further; every later entry of the bucket
    /// is appended at or above its block, so the rest of the page waits too.
    NotYet,
}

/// What opening a matched entry gave ([`ExchangeDocumentReader::open_matched`]).
pub enum ExchangeEntryOutcome {
    /// The entry opened: written by the channel's writer at `counter`. Its payload is the
    /// type's properties, encoded (`private_document_scan::read_private_document_payload`
    /// decodes and checks them). Wiped on drop.
    Opened {
        /// The channel it was written in.
        channel: ExchangeChannelId,
        /// The writer's counter.
        counter: u64,
        /// The payload.
        payload: Zeroizing<Vec<u8>>,
    },
    /// A byte-identical copy of an entry the reader has opened, appended again: ignored.
    Duplicate {
        /// The channel the original was written in.
        channel: ExchangeChannelId,
    },
    /// It carries the channel's tag but does not open: passed over. Nothing changed, and the
    /// tag stays expected.
    NotMine,
}

impl fmt::Debug for ExchangeEntryOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The counter is an input of the entry's tag, so it is no more printed than the key
        match self {
            Self::Opened { channel, .. } => f
                .debug_struct("Opened")
                .field("channel", channel)
                .finish_non_exhaustive(),
            Self::Duplicate { channel } => f
                .debug_struct("Duplicate")
                .field("channel", channel)
                .finish(),
            Self::NotMine => f.write_str("NotMine"),
        }
    }
}

/// One writer's entries under one exchange in one bucket, as a reader follows them.
struct Channel {
    tag_key: ExchangeTagKey,
    writer_id: Identifier,
    bucket: u8,
    highest_opened: Option<u64>,
    /// The SHA-256 of each entry opened, by counter, for the counters still expected.
    opened: BTreeMap<u64, BTreeSet<[u8; 32]>>,
}

impl Channel {
    /// The counters expected: [`PRIVATE_DOCUMENT_EXCHANGE_LOOKAHEAD`] past the highest opened
    /// (from 0 before any) and [`PRIVATE_DOCUMENT_EXCHANGE_TRAILING`] up to and including it.
    fn expected(&self) -> Range<u64> {
        match self.highest_opened {
            None => 0..PRIVATE_DOCUMENT_EXCHANGE_LOOKAHEAD,
            Some(highest) => {
                let next = highest.saturating_add(1);
                next.saturating_sub(PRIVATE_DOCUMENT_EXCHANGE_TRAILING)
                    ..next.saturating_add(PRIVATE_DOCUMENT_EXCHANGE_LOOKAHEAD)
            }
        }
    }
}

/// Reads the entries of one private type, of one contract, that the writers it follows wrote
/// under their exchanges, by their tags (see the module's rules). It holds only tag keys
/// ([`ExchangeTagKey`]), never a secret that opens an entry: [`Self::match_entry`] recognises
/// an entry with no secret, and [`Self::open_matched`] opens one that matched with its
/// channel's exchange. A reader restored from what a wallet kept is given each channel's
/// highest counter opened again ([`Self::add_channel`]); a reader that starts over reads each
/// bucket from its start.
pub struct ExchangeDocumentReader {
    id: u64,
    contract_id: [u8; 32],
    document_type_name: String,
    channels: Vec<Channel>,
    tags: HashMap<[u8; PRIVATE_DOCUMENT_EXCHANGE_TAG_LEN], (usize, u64)>,
    exchanges_read_to: u64,
}

impl fmt::Debug for ExchangeDocumentReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExchangeDocumentReader")
            .field("document_type_name", &self.document_type_name)
            .field("channels", &self.channels.len())
            .finish_non_exhaustive()
    }
}

impl ExchangeDocumentReader {
    /// A reader of the private type `document_type_name` of `contract_id`, following no writer
    /// yet.
    pub fn new(contract_id: Identifier, document_type_name: &str) -> Self {
        Self {
            id: NEXT_READER.fetch_add(1, Ordering::Relaxed),
            contract_id: contract_id.to_buffer(),
            document_type_name: document_type_name.to_string(),
            channels: Vec::new(),
            tags: HashMap::new(),
            exchanges_read_to: 0,
        }
    }

    /// Sets the height the exchanges of the reader's identity are read to: the lowest height to
    /// which every `keyExchange` bucket the identity reads (its column and its row) is read.
    /// A bucket is read to the height its count was proved at once its cursor reaches that
    /// count, and to the block before an entry its cursor stopped at. Add the channels of every
    /// exchange appended up to it ([`Self::add_channel`]) first. Entries appended above it are
    /// not judged ([`ExchangeEntryMatch::NotYet`]); a new reader is at 0, which judges none.
    pub fn set_exchanges_read_to(&mut self, height: u64) {
        self.exchanges_read_to = height;
    }

    /// The height the exchanges are read to ([`Self::set_exchanges_read_to`]), 0 before any.
    pub fn exchanges_read_to(&self) -> u64 {
        self.exchanges_read_to
    }

    /// Follows the entries `writer_id` writes to `bucket` (0 for a type without buckets) under
    /// the exchange whose tag key for this contract, type and writer is `tag_key`
    /// ([`ExchangeTagKey::derive`]): the counterparty's to read them, the reader's own
    /// identity's to find its own (and its next counter there). `highest_opened` is the highest
    /// counter of them already opened in that bucket, as kept from an earlier read, `None` for
    /// none. No secret is needed.
    ///
    /// A tag key already followed in that bucket keeps its channel: its id is returned, and its
    /// state, `highest_opened` included, stays as it is.
    pub fn add_channel(
        &mut self,
        tag_key: &ExchangeTagKey,
        writer_id: &Identifier,
        bucket: u8,
        highest_opened: Option<u64>,
    ) -> ExchangeChannelId {
        if let Some(index) = self
            .channels
            .iter()
            .position(|channel| channel.bucket == bucket && channel.tag_key == *tag_key)
        {
            return self.channel_id(index);
        }
        let index = self.channels.len();
        self.channels.push(Channel {
            tag_key: tag_key.clone(),
            writer_id: *writer_id,
            bucket,
            highest_opened,
            opened: BTreeMap::new(),
        });
        self.expect(index, 0..0);
        self.channel_id(index)
    }

    fn channel_id(&self, index: usize) -> ExchangeChannelId {
        ExchangeChannelId {
            reader: self.id,
            index,
        }
    }

    fn channel(&self, channel: ExchangeChannelId) -> Result<&Channel, ExchangeChannelError> {
        if channel.reader != self.id {
            return Err(ExchangeChannelError::UnknownChannel);
        }
        self.channels
            .get(channel.index)
            .ok_or(ExchangeChannelError::UnknownChannel)
    }

    /// The highest counter opened in `channel`, `None` before any. Refused for a channel this
    /// reader did not give.
    pub fn highest_opened(
        &self,
        channel: ExchangeChannelId,
    ) -> Result<Option<u64>, ExchangeChannelError> {
        self.channel(channel).map(|channel| channel.highest_opened)
    }

    /// The counter the writer of `channel` takes for its next entry in the channel's bucket:
    /// the highest opened plus one, 0 before any. Right only once the bucket has been read to
    /// the current height. Refused for a channel this reader did not give.
    pub fn next_counter(&self, channel: ExchangeChannelId) -> Result<u64, ExchangeChannelError> {
        self.highest_opened(channel)
            .map(|highest| highest.map_or(0, |highest| highest.saturating_add(1)))
    }

    /// Updates the tags of the channel at `index` from the counters `before` to those it
    /// expects now, and drops the record of entries opened at counters no longer expected.
    fn expect(&mut self, index: usize, before: Range<u64>) {
        let Some(channel) = self.channels.get_mut(index) else {
            return;
        };
        let now = channel.expected();
        for counter in before.clone().filter(|counter| !now.contains(counter)) {
            self.tags.remove(&private_document_exchange_tag(
                &channel.tag_key.0,
                channel.bucket,
                counter,
            ));
        }
        for counter in now.clone().filter(|counter| !before.contains(counter)) {
            self.tags.insert(
                private_document_exchange_tag(&channel.tag_key.0, channel.bucket, counter),
                (index, counter),
            );
        }
        channel.opened.retain(|counter, _| now.contains(counter));
    }

    /// Matches `entry`, read from the type's store at `bucket` (0 for a type without buckets)
    /// and appended in the block at `block_height`, by its tag, with no secret.
    ///
    /// Take a bucket's entries in append order, and open each match
    /// ([`Self::open_matched`]) before matching the entries after it: only an opened entry
    /// moves its channel's expected counters, so an entry matched ahead of an unopened match
    /// may be `NotMine` only because the range has not moved yet. A caller that matches ahead
    /// matches those entries again once the pending matches are opened. A match that cannot be
    /// opened yet (its exchange's secret is out of reach) holds the bucket's cursor at it.
    pub fn match_entry(&self, bucket: u16, block_height: u64, entry: &[u8]) -> ExchangeEntryMatch {
        if block_height > self.exchanges_read_to {
            return ExchangeEntryMatch::NotYet;
        }
        let Ok(bucket) = u8::try_from(bucket) else {
            return ExchangeEntryMatch::NotMine;
        };
        let Some(tag) = private_document_exchange_entry_tag(entry) else {
            return ExchangeEntryMatch::NotMine;
        };
        let Some(&(index, counter)) = self.tags.get(&tag) else {
            return ExchangeEntryMatch::NotMine;
        };
        let Some(channel) = self.channels.get(index) else {
            return ExchangeEntryMatch::NotMine;
        };
        // The tag is of one bucket: the same bytes in another bucket are a copy, which does not
        // open there, since the bucket is authenticated
        if channel.bucket != bucket {
            return ExchangeEntryMatch::NotMine;
        }
        let channel_id = self.channel_id(index);
        if channel
            .opened
            .get(&counter)
            .is_some_and(|opened| opened.contains(&sha256::Hash::hash(entry).to_byte_array()))
        {
            return ExchangeEntryMatch::Duplicate {
                channel: channel_id,
            };
        }
        ExchangeEntryMatch::Matched(MatchedExchangeEntry {
            channel: channel_id,
            bucket,
            counter,
        })
    }

    /// Opens `entry`, which [`Self::match_entry`] matched as `matched`, with the exchange of its
    /// channel. The counter moves only when the entry opens. Refused, with nothing changed, for
    /// a match of another reader or an exchange that is not the channel's.
    ///
    /// A match is judged as the reader stands when it is opened: one whose counter the channel
    /// no longer expects, because entries opened since moved the range past it, is
    /// [`ExchangeEntryOutcome::NotMine`], as a fresh match of the entry would be.
    pub fn open_matched(
        &mut self,
        matched: MatchedExchangeEntry,
        exchange: ExchangeSecret,
        entry: &[u8],
    ) -> Result<ExchangeEntryOutcome, ExchangeChannelError> {
        self.channel(matched.channel)?;
        let index = matched.channel.index;
        let contract_id = self.contract_id;
        let Some(channel) = self.channels.get_mut(index) else {
            return Err(ExchangeChannelError::UnknownChannel);
        };
        let use_key = use_key(
            exchange,
            &contract_id,
            &self.document_type_name,
            &channel.writer_id,
        );
        if ExchangeTagKey::of_use_key(&use_key) != channel.tag_key {
            return Err(ExchangeChannelError::WrongExchange);
        }
        // Past the range, the record of what was opened at the counter is gone too
        if !channel.expected().contains(&matched.counter) {
            return Ok(ExchangeEntryOutcome::NotMine);
        }
        let digest = sha256::Hash::hash(entry).to_byte_array();
        if channel
            .opened
            .get(&matched.counter)
            .is_some_and(|opened| opened.contains(&digest))
        {
            return Ok(ExchangeEntryOutcome::Duplicate {
                channel: matched.channel,
            });
        }
        let Some(payload) =
            open_private_document_exchange_entry(&use_key, matched.counter, matched.bucket, entry)
        else {
            return Ok(ExchangeEntryOutcome::NotMine);
        };
        channel
            .opened
            .entry(matched.counter)
            .or_default()
            .insert(digest);
        if channel
            .highest_opened
            .is_none_or(|highest| matched.counter > highest)
        {
            let before = channel.expected();
            channel.highest_opened = Some(matched.counter);
            self.expect(index, before);
        }
        Ok(ExchangeEntryOutcome::Opened {
            channel: matched.channel,
            counter: matched.counter,
            payload,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::private_document_scan::read_private_document_payload;
    use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use dpp::platform_value::platform_value;
    use dpp::platform_value::string_encoding::Encoding;

    const CONTRACT_ID: [u8; 32] = [7; 32];
    const SECRET: [u8; 32] = [0x11; 32];
    const ALICE: [u8; 32] = [0xA1; 32];
    const BOB: [u8; 32] = [0xB2; 32];
    /// The block the test entries are appended in, and the height the exchanges are read to.
    const AT: u64 = 50;

    /// A contract with the private type `note` (no buckets), the bucketed private type `mail`
    /// (4 buckets) and the public type `post`, each holding a required `text` of at most 80
    /// characters.
    fn contract() -> DataContract {
        let note = |private: Value| {
            platform_value!({
                "type": "object",
                "private": private,
                "documentsMutable": false,
                "canBeDeleted": false,
                "properties": {
                    "text": { "type": "string", "minLength": 1, "maxLength": 80, "position": 0 }
                },
                "required": ["text"],
                "additionalProperties": false
            })
        };
        DataContract::from_value(
            platform_value!({
                "$formatVersion": "1",
                "id": Identifier::from(CONTRACT_ID).to_string(Encoding::Base58),
                "ownerId": Identifier::from([8; 32]).to_string(Encoding::Base58),
                "version": 1,
                "documentSchemas": {
                    "note": note(platform_value!({ "entrySize": 160 })),
                    "mail": note(platform_value!({ "entrySize": 160, "buckets": 4 })),
                    "post": {
                        "type": "object",
                        "properties": {
                            "text": { "type": "string", "maxLength": 80, "position": 0 }
                        },
                        "additionalProperties": false
                    },
                }
            }),
            true,
            PlatformVersion::latest(),
        )
        .expect("the contract registers")
    }

    fn text(value: &str) -> BTreeMap<String, Value> {
        BTreeMap::from([("text".to_string(), Value::Text(value.to_string()))])
    }

    fn seal(
        contract: &DataContract,
        type_name: &str,
        bucket: u16,
        writer: [u8; 32],
        counter: u64,
        salt: u8,
        value: &str,
    ) -> Vec<u8> {
        seal_private_document_with_exchange(
            &ExchangeDocumentRequest {
                contract,
                document_type_name: type_name,
                bucket,
                writer_id: Identifier::new(writer),
                counter,
                properties: &text(value),
            },
            ExchangeSecret::new(&SECRET),
            &[salt; 16],
            PlatformVersion::latest(),
        )
        .expect("sealed")
        .to_vec()
    }

    /// The tag key of `writer`'s entries of `type_name` under the test exchange.
    fn tag_key(contract: &DataContract, type_name: &str, writer: [u8; 32]) -> ExchangeTagKey {
        ExchangeTagKey::derive(
            ExchangeSecret::new(&SECRET),
            &contract.id(),
            type_name,
            &Identifier::new(writer),
        )
    }

    /// A reader of `type_name` following Alice's entries in `bucket`, as Bob does.
    fn bobs_reader(
        contract: &DataContract,
        type_name: &str,
        bucket: u8,
    ) -> (ExchangeDocumentReader, ExchangeChannelId) {
        let mut reader = ExchangeDocumentReader::new(contract.id(), type_name);
        let alice = reader.add_channel(
            &tag_key(contract, type_name, ALICE),
            &Identifier::new(ALICE),
            bucket,
            None,
        );
        reader.set_exchanges_read_to(AT);
        (reader, alice)
    }

    /// How [`read`] came out: the match, then the opening of an entry that matched.
    #[derive(Debug)]
    enum Read {
        Opened {
            channel: ExchangeChannelId,
            counter: u64,
            payload: Zeroizing<Vec<u8>>,
        },
        Duplicate {
            channel: ExchangeChannelId,
        },
        NotMine,
        NotYet,
    }

    /// Matches `entry`, then opens it with the test exchange when it matched, as a wallet does.
    fn read(reader: &mut ExchangeDocumentReader, bucket: u16, height: u64, entry: &[u8]) -> Read {
        match reader.match_entry(bucket, height, entry) {
            ExchangeEntryMatch::NotYet => Read::NotYet,
            ExchangeEntryMatch::NotMine => Read::NotMine,
            ExchangeEntryMatch::Duplicate { channel } => Read::Duplicate { channel },
            ExchangeEntryMatch::Matched(matched) => match reader
                .open_matched(matched, ExchangeSecret::new(&SECRET), entry)
                .expect("the channel's exchange")
            {
                ExchangeEntryOutcome::Opened {
                    channel,
                    counter,
                    payload,
                } => Read::Opened {
                    channel,
                    counter,
                    payload,
                },
                ExchangeEntryOutcome::Duplicate { channel } => Read::Duplicate { channel },
                ExchangeEntryOutcome::NotMine => Read::NotMine,
            },
        }
    }

    fn opened(outcome: Read) -> (u64, String) {
        let Read::Opened {
            counter, payload, ..
        } = outcome
        else {
            panic!("expected the entry to open, got {outcome:?}");
        };
        let properties =
            read_private_document_payload(&contract(), "note", &payload, PlatformVersion::latest())
                .expect("the type's properties");
        let Some(Value::Text(text)) = properties.get("text") else {
            panic!("a text");
        };
        (counter, text.clone())
    }

    /// An entry Alice seals under the exchange opens for Bob's reader, in a type without
    /// buckets and in a bucketed one, and only from the bucket it was sealed for.
    #[test]
    fn should_seal_and_open_an_entry_through_an_exchange() {
        let contract = contract();
        let entry = seal(&contract, "note", 0, ALICE, 0, 1, "hello");
        assert_eq!(entry.len(), 160);
        let (mut reader, alice) = bobs_reader(&contract, "note", 0);
        let outcome = read(&mut reader, 0, AT, &entry);
        assert!(matches!(&outcome, Read::Opened { channel, .. } if *channel == alice));
        assert_eq!(opened(outcome), (0, "hello".to_string()));
        assert_eq!(reader.next_counter(alice), Ok(1));

        let mail = seal(&contract, "mail", 3, ALICE, 0, 1, "hello");
        let (mut reader, _) = bobs_reader(&contract, "mail", 3);
        assert!(matches!(read(&mut reader, 2, AT, &mail), Read::NotMine));
        assert!(matches!(
            read(&mut reader, 3, AT, &mail),
            Read::Opened { counter: 0, .. }
        ));
    }

    /// A bucket the type does not have is refused before anything is sealed, and so are
    /// properties its schema refuses, a type that is not private and an unknown type.
    #[test]
    fn should_refuse_a_bucket_or_properties_the_type_does_not_take() {
        let contract = contract();
        let exchange = ExchangeSecret::new(&SECRET);
        let request = |type_name, bucket, properties| ExchangeDocumentRequest {
            contract: &contract,
            document_type_name: type_name,
            bucket,
            writer_id: Identifier::new(ALICE),
            counter: 0,
            properties,
        };
        let seal = |request: &ExchangeDocumentRequest| {
            seal_private_document_with_exchange(
                request,
                exchange,
                &[1; 16],
                PlatformVersion::latest(),
            )
        };
        let hello = text("hello");
        let too_long = text(&"x".repeat(81));
        assert!(matches!(
            seal(&request("mail", 4, &hello)),
            Err(ExchangeDocumentSealError::BucketOutOfRange {
                bucket: 4,
                buckets: 4,
                ..
            })
        ));
        assert!(matches!(
            seal(&request("note", 1, &hello)),
            Err(ExchangeDocumentSealError::BucketOutOfRange {
                bucket: 1,
                buckets: 1,
                ..
            })
        ));
        assert!(matches!(
            seal(&request("note", 0, &too_long)),
            Err(ExchangeDocumentSealError::Request(
                PrivateDocumentSealError::InvalidProperties { .. }
            ))
        ));
        assert!(matches!(
            seal(&request("missing", 0, &hello)),
            Err(ExchangeDocumentSealError::Request(
                PrivateDocumentSealError::UnknownDocumentType { .. }
            ))
        ));
        assert!(matches!(
            seal(&request("post", 0, &hello)),
            Err(ExchangeDocumentSealError::Request(
                PrivateDocumentSealError::NotPrivate { .. }
            ))
        ));
    }

    /// A byte-identical copy of an entry, appended again to the same bucket by anyone, is a
    /// duplicate and changes nothing; a copy into another bucket does not open.
    #[test]
    fn should_ignore_a_copy_of_an_entry_already_opened() {
        let contract = contract();
        let entry = seal(&contract, "mail", 1, ALICE, 0, 1, "hello");
        let (mut reader, alice) = bobs_reader(&contract, "mail", 1);
        assert!(matches!(
            read(&mut reader, 1, AT, &entry),
            Read::Opened { .. }
        ));
        assert!(matches!(
            read(&mut reader, 1, AT, &entry),
            Read::Duplicate { channel } if channel == alice
        ));
        assert!(matches!(read(&mut reader, 2, AT, &entry), Read::NotMine));
        assert_eq!(reader.highest_opened(alice), Ok(Some(0)));
    }

    /// Two entries under one counter with different salts (two devices of Alice) both open, in
    /// either order, and the second still opens after the expected range has moved past the
    /// counter, while it trails within the trailing range.
    #[test]
    fn should_open_two_entries_of_one_counter_in_either_order_and_after_the_window_moved() {
        let contract = contract();
        let first = seal(&contract, "note", 0, ALICE, 4, 1, "first");
        let second = seal(&contract, "note", 0, ALICE, 4, 2, "second");
        for order in [[&first, &second], [&second, &first]] {
            let (mut reader, _) = bobs_reader(&contract, "note", 0);
            assert!(matches!(
                read(&mut reader, 0, AT, order[0]),
                Read::Opened { counter: 4, .. }
            ));
            assert!(matches!(
                read(&mut reader, 0, AT, order[1]),
                Read::Opened { counter: 4, .. }
            ));
        }

        let (mut reader, alice) = bobs_reader(&contract, "note", 0);
        assert!(matches!(
            read(&mut reader, 0, AT, &first),
            Read::Opened { .. }
        ));
        let later = seal(&contract, "note", 0, ALICE, 20, 3, "later");
        assert!(matches!(
            read(&mut reader, 0, AT, &later),
            Read::Opened { counter: 20, .. }
        ));
        assert_eq!(reader.highest_opened(alice), Ok(Some(20)));
        assert!(matches!(
            read(&mut reader, 0, AT, &second),
            Read::Opened { counter: 4, .. }
        ));
        // Neither moves the highest counter back
        assert_eq!(reader.highest_opened(alice), Ok(Some(20)));
    }

    /// The expected range: before any entry, counters 0 to LOOKAHEAD - 1; after counter c,
    /// c + 1 - TRAILING to c + LOOKAHEAD. An entry past the range, or behind it, is not
    /// recognised.
    #[test]
    fn should_expect_the_lookahead_past_the_highest_counter_and_the_trailing_range() {
        let contract = contract();
        let (mut reader, alice) = bobs_reader(&contract, "note", 0);
        let too_far = seal(
            &contract,
            "note",
            0,
            ALICE,
            PRIVATE_DOCUMENT_EXCHANGE_LOOKAHEAD,
            1,
            "far",
        );
        assert!(matches!(read(&mut reader, 0, AT, &too_far), Read::NotMine));
        let last_expected = seal(
            &contract,
            "note",
            0,
            ALICE,
            PRIVATE_DOCUMENT_EXCHANGE_LOOKAHEAD - 1,
            1,
            "edge",
        );
        assert!(matches!(
            read(&mut reader, 0, AT, &last_expected),
            Read::Opened { .. }
        ));
        // Now the one that was too far is next
        assert!(matches!(
            read(&mut reader, 0, AT, &too_far),
            Read::Opened { .. }
        ));
        let highest = PRIVATE_DOCUMENT_EXCHANGE_LOOKAHEAD;
        assert_eq!(reader.highest_opened(alice), Ok(Some(highest)));
        let behind = seal(
            &contract,
            "note",
            0,
            ALICE,
            highest + 1 - PRIVATE_DOCUMENT_EXCHANGE_TRAILING - 1,
            1,
            "behind",
        );
        assert!(matches!(read(&mut reader, 0, AT, &behind), Read::NotMine));
        let trailing = seal(
            &contract,
            "note",
            0,
            ALICE,
            highest + 1 - PRIVATE_DOCUMENT_EXCHANGE_TRAILING,
            1,
            "trailing",
        );
        assert!(matches!(
            read(&mut reader, 0, AT, &trailing),
            Read::Opened { .. }
        ));
    }

    /// An entry that copies an expected tag but does not authenticate changes nothing: it is
    /// passed over, no counter moves and the tag stays expected, so the real entry still opens.
    #[test]
    fn should_move_no_counter_on_an_entry_that_does_not_authenticate() {
        let contract = contract();
        let real = seal(&contract, "note", 0, ALICE, 0, 1, "real");
        let mut forged = real.clone();
        let last = forged.len() - 1;
        forged[last] ^= 1;
        let (mut reader, alice) = bobs_reader(&contract, "note", 0);
        assert!(matches!(read(&mut reader, 0, AT, &forged), Read::NotMine));
        assert_eq!(reader.highest_opened(alice), Ok(None));
        assert_eq!(reader.next_counter(alice), Ok(0));
        assert!(matches!(
            read(&mut reader, 0, AT, &real),
            Read::Opened { counter: 0, .. }
        ));
        // An entry of another writer, or of no writer at all, is passed over too
        let bobs = seal(&contract, "note", 0, BOB, 0, 1, "bob's");
        assert!(matches!(read(&mut reader, 0, AT, &bobs), Read::NotMine));
        assert!(matches!(
            read(&mut reader, 0, AT, &[0u8; 160]),
            Read::NotMine
        ));
        assert!(matches!(
            read(&mut reader, 0, AT, &[0u8; 10]),
            Read::NotMine
        ));
    }

    /// An entry appended above the height the exchanges are read to is not judged, before any
    /// height is set too: nothing changes, and once the exchanges are read to its block, it
    /// opens. One appended at that height is judged.
    #[test]
    fn should_judge_no_entry_above_the_height_the_exchanges_are_read_to() {
        let contract = contract();
        let entry = seal(&contract, "note", 0, ALICE, 0, 1, "hello");
        let mut reader = ExchangeDocumentReader::new(contract.id(), "note");
        let alice = reader.add_channel(
            &tag_key(&contract, "note", ALICE),
            &Identifier::new(ALICE),
            0,
            None,
        );
        assert_eq!(reader.exchanges_read_to(), 0);
        assert!(matches!(read(&mut reader, 0, 1, &entry), Read::NotYet));
        reader.set_exchanges_read_to(AT - 1);
        assert!(matches!(read(&mut reader, 0, AT, &entry), Read::NotYet));
        // A forged entry above the height is not judged either: nothing is read from it
        assert!(matches!(
            read(&mut reader, 0, AT, &[0u8; 160]),
            Read::NotYet
        ));
        assert_eq!(reader.highest_opened(alice), Ok(None));
        reader.set_exchanges_read_to(AT);
        assert!(matches!(
            read(&mut reader, 0, AT, &entry),
            Read::Opened { counter: 0, .. }
        ));
        assert_eq!(reader.next_counter(alice), Ok(1));
    }

    /// Each bucket is a sequence of its own. Alice writes counters 0 to 39 to bucket 0, past
    /// one expected range, and her first entry to bucket 1; Bob follows her in both and reads
    /// one bucket after the other, in either order, and opens all 41.
    #[test]
    fn should_read_each_bucket_on_its_own_in_either_order() {
        let contract = contract();
        let in_zero: Vec<Vec<u8>> = (0..40)
            .map(|counter| seal(&contract, "mail", 0, ALICE, counter, 1, "zero"))
            .collect();
        let in_one = seal(&contract, "mail", 1, ALICE, 0, 1, "one");
        for zero_first in [true, false] {
            let mut reader = ExchangeDocumentReader::new(contract.id(), "mail");
            reader.set_exchanges_read_to(AT);
            let zero = reader.add_channel(
                &tag_key(&contract, "mail", ALICE),
                &Identifier::new(ALICE),
                0,
                None,
            );
            let one = reader.add_channel(
                &tag_key(&contract, "mail", ALICE),
                &Identifier::new(ALICE),
                1,
                None,
            );
            let read_zero = |reader: &mut ExchangeDocumentReader| {
                for entry in &in_zero {
                    assert!(matches!(
                        read(reader, 0, AT, entry),
                        Read::Opened { channel, .. } if channel == zero
                    ));
                }
            };
            if zero_first {
                read_zero(&mut reader);
            }
            assert!(matches!(
                read(&mut reader, 1, AT, &in_one),
                Read::Opened { channel, counter: 0, .. } if channel == one
            ));
            if !zero_first {
                read_zero(&mut reader);
            }
            assert_eq!(reader.next_counter(zero), Ok(40));
            assert_eq!(reader.next_counter(one), Ok(1));
            // An entry read from a bucket it was not sealed for is a copy and does not open
            assert!(matches!(
                read(&mut reader, 1, AT, &in_zero[39]),
                Read::NotMine
            ));
        }
    }

    /// Following a writer again under the same exchange in the same bucket keeps its channel
    /// and its state: the same id, the counter it reached, and a copy still a duplicate. The
    /// same writer in another bucket is another channel.
    #[test]
    fn should_keep_one_channel_per_writer_exchange_and_bucket() {
        let contract = contract();
        let entry = seal(&contract, "mail", 2, ALICE, 0, 1, "hello");
        let (mut reader, alice) = bobs_reader(&contract, "mail", 2);
        assert!(matches!(
            read(&mut reader, 2, AT, &entry),
            Read::Opened { .. }
        ));
        let again = reader.add_channel(
            &tag_key(&contract, "mail", ALICE),
            &Identifier::new(ALICE),
            2,
            Some(7),
        );
        assert_eq!(again, alice);
        assert_eq!(reader.highest_opened(alice), Ok(Some(0)));
        assert!(matches!(
            read(&mut reader, 2, AT, &entry),
            Read::Duplicate { channel } if channel == alice
        ));
        let elsewhere = reader.add_channel(
            &tag_key(&contract, "mail", ALICE),
            &Identifier::new(ALICE),
            3,
            None,
        );
        assert_ne!(elsewhere, alice);
        assert_eq!(reader.highest_opened(elsewhere), Ok(None));
    }

    /// A channel id is its reader's: another reader refuses it, even one with a channel at the
    /// same place, and tells it apart from a channel with nothing opened.
    #[test]
    fn should_refuse_a_channel_id_another_reader_gave() {
        let contract = contract();
        let (mut first, alice) = bobs_reader(&contract, "note", 0);
        let (second, _) = bobs_reader(&contract, "note", 0);
        let entry = seal(&contract, "note", 0, ALICE, 0, 1, "hello");
        assert!(matches!(
            read(&mut first, 0, AT, &entry),
            Read::Opened { .. }
        ));
        assert_eq!(first.next_counter(alice), Ok(1));
        assert_eq!(
            second.next_counter(alice),
            Err(ExchangeChannelError::UnknownChannel)
        );
        assert_eq!(
            second.highest_opened(alice),
            Err(ExchangeChannelError::UnknownChannel)
        );
        // A match of one reader does not open in another
        let next = seal(&contract, "note", 0, ALICE, 1, 1, "next");
        let ExchangeEntryMatch::Matched(matched) = first.match_entry(0, AT, &next) else {
            panic!("matched");
        };
        let (mut second, _) = bobs_reader(&contract, "note", 0);
        assert!(matches!(
            second.open_matched(matched, ExchangeSecret::new(&SECRET), &next),
            Err(ExchangeChannelError::UnknownChannel)
        ));
    }

    /// A reader built from tag keys alone matches an entry with no secret, and opens it only
    /// with the channel's exchange: another exchange is refused and changes nothing. A tag key
    /// kept as bytes and read back follows the same channel.
    #[test]
    fn should_match_with_tag_keys_alone_and_open_only_with_the_channels_exchange() {
        let contract = contract();
        let kept = tag_key(&contract, "note", ALICE).to_bytes();
        let mut reader = ExchangeDocumentReader::new(contract.id(), "note");
        reader.set_exchanges_read_to(AT);
        let alice = reader.add_channel(
            &ExchangeTagKey::from_bytes(kept),
            &Identifier::new(ALICE),
            0,
            None,
        );
        // The tag key is not the use key, and another writer's or type's is another
        assert_ne!(
            tag_key(&contract, "note", BOB),
            tag_key(&contract, "note", ALICE)
        );
        assert_ne!(
            tag_key(&contract, "mail", ALICE),
            tag_key(&contract, "note", ALICE)
        );

        let entry = seal(&contract, "note", 0, ALICE, 0, 1, "hello");
        let ExchangeEntryMatch::Matched(matched) = reader.match_entry(0, AT, &entry) else {
            panic!("an entry of the channel matches by its tag alone");
        };
        assert_eq!(matched.channel(), alice);
        let other_secret = [0x12; 32];
        assert!(matches!(
            reader.open_matched(matched, ExchangeSecret::new(&other_secret), &entry),
            Err(ExchangeChannelError::WrongExchange)
        ));
        assert_eq!(reader.highest_opened(alice), Ok(None));
        let outcome = reader
            .open_matched(matched, ExchangeSecret::new(&SECRET), &entry)
            .expect("the channel's exchange");
        assert!(matches!(
            outcome,
            ExchangeEntryOutcome::Opened { channel, counter: 0, .. } if channel == alice
        ));
        assert_eq!(reader.next_counter(alice), Ok(1));
        // An entry that matched but does not open, as a forged one with a copied tag, moves
        // nothing
        let mut forged = seal(&contract, "note", 0, ALICE, 1, 2, "forged");
        let last = forged.len() - 1;
        forged[last] ^= 1;
        let ExchangeEntryMatch::Matched(matched) = reader.match_entry(0, AT, &forged) else {
            panic!("the forged entry carries an expected tag");
        };
        assert!(matches!(
            reader.open_matched(matched, ExchangeSecret::new(&SECRET), &forged),
            Ok(ExchangeEntryOutcome::NotMine)
        ));
        assert_eq!(reader.next_counter(alice), Ok(1));
    }

    /// A match is judged when it is opened. Two matches of one entry: the first opens; once
    /// entries opened since have moved the range past its counter, the second is `NotMine`, as
    /// a fresh match is, never a second `Opened`. Two entries under one counter matched before
    /// either is opened both open while the counter is in range.
    #[test]
    fn should_judge_a_match_as_the_reader_stands_when_it_is_opened() {
        let contract = contract();
        let (mut reader, alice) = bobs_reader(&contract, "note", 0);
        let first = seal(&contract, "note", 0, ALICE, 0, 1, "first");
        let matched = |reader: &ExchangeDocumentReader, entry: &[u8]| {
            let ExchangeEntryMatch::Matched(matched) = reader.match_entry(0, AT, entry) else {
                panic!("matched");
            };
            matched
        };
        let early = matched(&reader, &first);
        let late = matched(&reader, &first);
        assert!(matches!(
            reader.open_matched(early, ExchangeSecret::new(&SECRET), &first),
            Ok(ExchangeEntryOutcome::Opened { counter: 0, .. })
        ));
        for counter in 1..=PRIVATE_DOCUMENT_EXCHANGE_TRAILING {
            let entry = seal(&contract, "note", 0, ALICE, counter, 1, "next");
            assert!(matches!(
                read(&mut reader, 0, AT, &entry),
                Read::Opened { .. }
            ));
        }
        assert!(matches!(
            reader.match_entry(0, AT, &first),
            ExchangeEntryMatch::NotMine
        ));
        assert!(matches!(
            reader.open_matched(late, ExchangeSecret::new(&SECRET), &first),
            Ok(ExchangeEntryOutcome::NotMine)
        ));
        assert_eq!(
            reader.highest_opened(alice),
            Ok(Some(PRIVATE_DOCUMENT_EXCHANGE_TRAILING))
        );

        // Two devices' entries under one counter, matched before either is opened
        let (mut reader, _) = bobs_reader(&contract, "note", 0);
        let one = seal(&contract, "note", 0, ALICE, 4, 1, "one");
        let two = seal(&contract, "note", 0, ALICE, 4, 2, "two");
        let (one_match, two_match) = (matched(&reader, &one), matched(&reader, &two));
        for (matched, entry) in [(one_match, &one), (two_match, &two)] {
            assert!(matches!(
                reader.open_matched(matched, ExchangeSecret::new(&SECRET), entry),
                Ok(ExchangeEntryOutcome::Opened { counter: 4, .. })
            ));
        }
    }

    /// A reader restored with a channel's highest counter expects from there on, and gives the
    /// writer's next counter from it.
    #[test]
    fn should_restore_a_channel_from_its_highest_counter() {
        let contract = contract();
        let mut reader = ExchangeDocumentReader::new(contract.id(), "note");
        let alice = reader.add_channel(
            &tag_key(&contract, "note", ALICE),
            &Identifier::new(ALICE),
            0,
            Some(40),
        );
        reader.set_exchanges_read_to(AT);
        assert_eq!(reader.next_counter(alice), Ok(41));
        let next = seal(&contract, "note", 0, ALICE, 41, 1, "next");
        assert!(matches!(
            read(&mut reader, 0, AT, &next),
            Read::Opened { counter: 41, .. }
        ));
        let first = seal(&contract, "note", 0, ALICE, 0, 1, "first");
        assert!(matches!(read(&mut reader, 0, AT, &first), Read::NotMine));
    }

    /// No secret, use key, tag input or exchange id is printed.
    #[test]
    fn should_print_no_secret_key_counter_or_exchange_id() {
        let contract = contract();
        let exchange = ExchangeSecret::new(&SECRET);
        assert_eq!(format!("{exchange:?}"), "ExchangeSecret { .. }");
        let (mut reader, _) = bobs_reader(&contract, "note", 0);
        assert_eq!(
            format!("{reader:?}"),
            "ExchangeDocumentReader { document_type_name: \"note\", channels: 1, .. }"
        );
        assert_eq!(
            format!("{:?}", tag_key(&contract, "note", ALICE)),
            "ExchangeTagKey { .. }"
        );
        let entry = seal(&contract, "note", 0, ALICE, 7, 1, "hello");
        let matched = reader.match_entry(0, AT, &entry);
        assert_eq!(
            format!("{matched:?}"),
            "Matched(MatchedExchangeEntry { channel: ExchangeChannelId(0), .. })"
        );
        let ExchangeEntryMatch::Matched(matched) = matched else {
            panic!("matched");
        };
        let outcome = reader
            .open_matched(matched, exchange, &entry)
            .expect("the channel's exchange");
        assert_eq!(
            format!("{outcome:?}"),
            "Opened { channel: ExchangeChannelId(0), .. }"
        );
        assert_eq!(
            format!("{:?}", reader.match_entry(0, AT, &entry)),
            "Duplicate { channel: ExchangeChannelId(0) }"
        );
        assert_eq!(format!("{:?}", ExchangeEntryOutcome::NotMine), "NotMine");
        assert_eq!(format!("{:?}", ExchangeEntryMatch::NotMine), "NotMine");
        assert_eq!(format!("{:?}", ExchangeEntryMatch::NotYet), "NotYet");
        let properties = text("hello");
        let request = ExchangeDocumentRequest {
            contract: &contract,
            document_type_name: "note",
            bucket: 0,
            writer_id: Identifier::new(ALICE),
            counter: 7,
            properties: &properties,
        };
        let printed = format!("{request:?}");
        assert!(
            !printed.contains("counter") && !printed.contains("hello"),
            "{printed}"
        );
    }
}
