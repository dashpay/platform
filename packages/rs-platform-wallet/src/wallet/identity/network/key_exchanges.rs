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
//!   cursor, a group of buckets at a time (`bucket_pages`).
//! - **Opening.** An entry in an identity's column is tried with each of its keys an exchange
//!   could have been written to at the entry's append time; one in its row is opened with its
//!   recovery secret. Both happen in the signer ([`KeyExchangeCryptoProvider`]): the recovery
//!   secret and the private keys never leave it, only the secret of one exchange does.
//! - **Checking.** An opened entry is checked against the two identities as the network proves
//!   them, at the entry's proved append time (`UnverifiedKeyExchange::verify`). An exchange's
//!   id is derived from its secret, so an entry with an id already kept is the same exchange,
//!   and is kept once.
//! - **Keeping.** An identity keeps the exchanges it opened, each with its secret wrapped under
//!   the wallet's wrapping key, and a cursor per bucket
//!   ([`KeyExchangeBook`](crate::wallet::identity::KeyExchangeBook)). A cursor moves only once
//!   a verified page has been processed, and a bucket without one starts at 0: nothing proves
//!   yet where an identity's history begins, so none of it is skipped.
//! - **The wrapping key.** A random 32-byte key the host keeps in its secure store, read once
//!   per session through the provider ([`KeyExchangeCryptoProvider::key_exchange_wrapping_key`])
//!   and held zeroized until the host locks the wallet
//!   ([`IdentityWallet::forget_key_exchange_wrapping_key`]). Where the store has none, the
//!   wallet makes one from the operating system's random number generator, never from the
//!   seed, and has the store keep it before wrapping anything with it.
//!
//! - **Reading under it.** Keeping an exchange keeps, for each use the wallet reads (DashPay's
//!   `privateContactRequestV2`), the tag key of each of its two writers, which recognises their
//!   entries and opens none. A sync that read every entry it counted in an identity's buckets
//!   records the height its counts were proved at as the height that identity's exchanges are
//!   read to: a document written under an exchange is judged only up to it
//!   (`private_contact_requests_v2`).
//!
//! Writing an exchange is the sibling module's (`key_exchange_send`): the initiator signs with
//! an `ECDSA_P384` key and pays from shielded notes
//! (`PlatformWallet::send_key_exchange`). A written exchange enters the book here, read back
//! from its bucket like any other.

use std::collections::{BTreeMap, BTreeSet};

use dash_sdk::platform::dashpay::PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME;
use dash_sdk::platform::key_exchange::{
    key_exchange_buckets_of, key_exchange_recipient_key, open_key_exchange_as_recipient_with,
    open_key_exchange_with_secret, KeyExchangeCheck, KeyExchangeCounts, KeyExchangeEntry,
    KeyExchangePage, KeyExchangeSigningCutOff, ProvedKeys, RecipientDecapsulation,
    RecipientOpening, UnverifiedKeyExchange,
};
use dash_sdk::platform::private_document_exchange::{ExchangeSecret, ExchangeTagKey};
use dash_sdk::platform::proved_identity::ProvedIdentity;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::dashpay_address_roots::DASHPAY_ADDRESS_ROOTS_PER_REQUEST;
use dpp::identity::{Identity, IdentityPublicKey, KeyID};
use dpp::prelude::{Identifier, TimestampMillis};
use platform_encryption::{
    key_exchange_column, key_exchange_entry_parts, key_exchange_id, ContactRequestV2Keys,
    KEY_EXCHANGE_BUCKETS, KEY_EXCHANGE_KEM_CIPHERTEXT_LEN, KEY_EXCHANGE_SHARED_SECRET_LEN,
};
use zeroize::Zeroizing;

use super::bucket_pages::{FirstPages, MAX_BUCKET_PAGES_IN_FLIGHT};
use super::key_exchange_wrap::{
    new_key_exchange_wrapping_key, unwrap_key_exchange_secret, wrap_key_exchange_secret,
    KEY_EXCHANGE_WRAPPING_KEY_LEN,
};
use super::{dashpay_contract, ContactCryptoProvider, IdentityWallet};
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{
    KeyExchangeChangeSet, KeyExchangeCursorEntry, KeyExchangeReadToEntry, KeyExchangeRecord,
    KeyExchangeRewrap, KeyExchangeTagKeyEntry, Merge, PlatformWalletChangeSet,
};
use crate::error::PlatformWalletError;
use crate::wallet::identity::state::managed_identity::{ReadNote, ReadOf};
use crate::wallet::identity::{
    BookIncarnation, ExchangeWriter, IdentityManager, PrivateContactRequestV2Contents,
    StoredKeyExchange,
};
use crate::wallet::platform_wallet::WalletId;

/// What a recipient's key gave for an entry's ciphertext.
pub enum KeyExchangeDecapsulation {
    /// The secret the ciphertext carries for that key.
    Secret(Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>),
    /// The seed does not derive the key the identity registered there: an identity whose key
    /// came from another source. Not a fault of the entry: try the next key. Final for that
    /// key, because the sync answers it only once the provider is proved to hold this wallet's
    /// seed (`verify_seed_binds`): another wallet's provider would answer it for every key, and
    /// is refused before any entry is read.
    KeyNotHeld,
    /// The ciphertext does not decapsulate (an invalid P-384 point, for one): no key opens
    /// this entry.
    InvalidCiphertext,
}

/// What the host's secure store holds for the wallet's key exchange wrapping key
/// ([`KeyExchangeCryptoProvider::key_exchange_wrapping_key`]).
pub enum KeyExchangeWrappingKey {
    /// The key.
    Key(Zeroizing<[u8; KEY_EXCHANGE_WRAPPING_KEY_LEN]>),
    /// The store holds none: the wallet makes one and has the store keep it.
    NotFound,
    /// The store cannot be read now (a locked device). Nothing is wrapped or unwrapped: the
    /// sync leaves the entries it would keep for later, and a use of a secret is refused as
    /// [`PlatformWalletError::WalletLocked`].
    Locked,
}

// The key is secret, so only the answer's kind is printed
impl std::fmt::Debug for KeyExchangeWrappingKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Key(_) => "Key(..)",
            Self::NotFound => "NotFound",
            Self::Locked => "Locked",
        })
    }
}

/// What the wallet needs of an identity's seed for its key exchanges, answered in the signer
/// that holds the seed, and of the host's secure store, which keeps the key the exchanges'
/// secrets are wrapped under. Neither the sender recovery secret nor a private key crosses this
/// boundary: only an identity's row, the secret of one exchange, the two keys derived from the
/// recovery secret that an identity makes its contact requests with, and the roots of the addresses
/// a request gives its contact.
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

    /// The keys the identity at `identity_index` makes its contact requests through key exchanges
    /// with, and knows them by: `platform_encryption::ContactRequestV2Keys` of its sender recovery
    /// secret.
    async fn contact_request_v2_keys(
        &self,
        identity_index: u32,
    ) -> Result<ContactRequestV2Keys, PlatformWalletError>;

    /// The script tree roots of the 16 Core addresses the identity `own_id` gives `contact_id` in
    /// its contact request of `version`, for its DashPay account `account`:
    /// `dpp::identity::dashpay_address_roots::derive_dashpay_address_roots` of the seed. The path
    /// names both identities by their ids, so no identity index is needed. Only the roots leave the
    /// signer. They take some 0.2 seconds of processor time: an implementation keeps that off the
    /// threads the wallet's tasks run on.
    async fn contact_request_v2_address_roots(
        &self,
        account: u32,
        own_id: &Identifier,
        contact_id: &Identifier,
        version: u32,
    ) -> Result<[[u8; 32]; DASHPAY_ADDRESS_ROOTS_PER_REQUEST], PlatformWalletError>;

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

    /// The wallet's key exchange wrapping key, from the host's secure store: the key,
    /// [`KeyExchangeWrappingKey::NotFound`] when the store holds none, or
    /// [`KeyExchangeWrappingKey::Locked`] when it cannot be read now. An error for any other
    /// failure of the store, which the sync and `key_exchange_secret` return as it is.
    async fn key_exchange_wrapping_key(
        &self,
    ) -> Result<KeyExchangeWrappingKey, PlatformWalletError>;

    /// Has the host's secure store keep `key` as the wallet's key exchange wrapping key, a new
    /// random key the wallet made because the store held none. An error when the store did not
    /// keep it, then nothing is wrapped with it: [`PlatformWalletError::WalletLocked`] when the
    /// store is locked (the sync leaves the entry for later), any other its own failure (the
    /// sync and `key_exchange_secret` return it).
    async fn store_key_exchange_wrapping_key(
        &self,
        key: &[u8; KEY_EXCHANGE_WRAPPING_KEY_LEN],
    ) -> Result<(), PlatformWalletError>;
}

/// Where the sync reads from: the network, through the SDK, or a test's canned answers.
#[async_trait::async_trait]
pub(crate) trait KeyExchangeSource: Send + Sync {
    /// The number of entries in every bucket, proved, with the height they were proved at.
    async fn counts(&self) -> Result<KeyExchangeCounts, PlatformWalletError>;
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
    /// When a P-384 signature stopped proving who wrote an exchange, as the network proves it
    /// now (`Sdk::fetch_key_exchange_signing_cut_off`): one proved read, which a node may serve
    /// from the block before the latest. Any failure is an error, to read again on a later
    /// sync.
    async fn signing_cut_off(&self) -> Result<KeyExchangeSigningCutOff, PlatformWalletError>;
}

#[async_trait::async_trait]
impl KeyExchangeSource for dash_sdk::Sdk {
    async fn counts(&self) -> Result<KeyExchangeCounts, PlatformWalletError> {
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

    async fn signing_cut_off(&self) -> Result<KeyExchangeSigningCutOff, PlatformWalletError> {
        Ok(self.fetch_key_exchange_signing_cut_off().await?)
    }
}

/// Whether a read of key exchanges, or of what is written under them, is complete, and whether
/// reading again can get further. Whoever asks for the read decides from this alone what to do next:
/// the counts beside it in a report say why, and do not decide.
///
/// It is of every identity of the wallet and all of their contacts, so one entry of one contact is
/// enough for a read not to be complete. A host says then that some requests may not be shown yet, and
/// goes on: what can be sent to a contact is decided for each contact, and one that something is open
/// with refuses by itself. The wallet's debug log names the identity and what holds it back.
///
/// In order of what they ask for: a read that left one thing of each kind is the greater of the two.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum KeyExchangeReadDisposition {
    /// Everything the network held for the wallet's identities when the read asked is read, and
    /// kept. Nothing to do until something new is written.
    #[default]
    Complete,
    /// Something is left that another read right now would stop at again. Something else has to change
    /// first: the host's secure store is unlocked (`wrapping_key_unavailable`), a node that was
    /// behind catches up (`entries_not_served`), the secret of an exchange, which the wallet could
    /// not open again, can be opened, or the wallet is bound to its shielded store, which notes a
    /// rotation of a contact request before it is tracked.
    Blocked,
    /// Something is left that another read may reach.
    ReadAgain,
}

/// What one sync found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyExchangeSyncReport {
    /// Whether the sync read every exchange, and whether the next one can get further.
    pub disposition: KeyExchangeReadDisposition,
    /// The buckets whose pages were read: those with entries past a cursor.
    pub buckets_read: Vec<u8>,
    /// Entries processed, over all pages. A page with an entry left for later is processed up
    /// to and including that entry (also counted in `deferred_entries`); the entries after it
    /// are not counted here, and the next sync reads them again.
    pub entries_read: u64,
    /// Exchanges this sync added to a book, one per identity that is a party to one: an exchange
    /// a book already kept, or one kept for an identity removed meanwhile, is not counted.
    pub exchanges_opened: u64,
    /// Entries left for a later sync because an identity they are checked against, or the
    /// signing cut-off, was proved
    /// only at a block before the one that appended them, or because the exchange they hold
    /// could not be wrapped (see `wrapping_key_unavailable`). Their bucket's cursor stops at
    /// the first such entry, so the next sync reads it again.
    pub deferred_entries: u64,
    /// Whether an exchange was left for later because the host's secure store was locked: it
    /// answered locked to reading the wrapping key or to keeping a new one, or the host locked
    /// the wallet while it answered. Any other failure of the store, a new key it failed to
    /// keep among them, ends the sync with that error instead, and no cursor moves past the
    /// entries it could not keep.
    pub wrapping_key_unavailable: bool,
    /// Per bucket, the entries this sync's proved count holds past where the bucket's cursor
    /// ended because a page came back empty below that count: a node behind the one that
    /// counted. The next sync reads them. Entries served and left for later are in
    /// `deferred_entries`, not here, so a sync saw every entry it counted when this is empty,
    /// `deferred_entries` is 0 and `identities_replaced` is empty.
    pub entries_not_served: BTreeMap<u8, u64>,
    /// The identities removed, or removed and loaded again, while the sync read for them:
    /// nothing read for them after that was kept, and the sync stopped reading for them. The
    /// next sync reads a book loaded again from where it stands.
    pub identities_replaced: Vec<Identifier>,
}

impl KeyExchangeSyncReport {
    /// Notes that the sync left something.
    fn leaves(&mut self, left: KeyExchangeReadDisposition) {
        self.disposition = self.disposition.max(left);
    }
}

/// What a key exchange sync found, with the height its counts were proved at. `None` when the wallet
/// holds no identity that reads.
pub(super) struct KeyExchangesSynced {
    pub(super) report: KeyExchangeSyncReport,
    counted_at: Option<u64>,
}

impl KeyExchangesSynced {
    /// What an entry that waits for an identity's exchanges to be read past `read_to` asks for. While
    /// something keeps them from being read to where this sync counted them, reading again does not
    /// help. Otherwise the next sync counts further.
    pub(super) fn waits_past(&self, read_to: Option<u64>) -> KeyExchangeReadDisposition {
        match self.report.disposition {
            KeyExchangeReadDisposition::Blocked if read_to < self.counted_at => {
                KeyExchangeReadDisposition::Blocked
            }
            _ => KeyExchangeReadDisposition::ReadAgain,
        }
    }
}

/// An exchange the identity is a party to, opened and checked, with its secret: what is kept of
/// it once the secret is wrapped.
struct OpenedExchange {
    exchange_id: [u8; 32],
    initiator_id: Identifier,
    recipient_id: Identifier,
    initiator_key_id: KeyID,
    recipient_key_id: KeyID,
    bucket: u8,
    position: u64,
    block_height: u64,
    block_time_ms: TimestampMillis,
    shared_secret: Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>,
}

impl OpenedExchange {
    /// The tag keys `owner_id` keeps of the exchange: those of both its writers, for each use
    /// in `uses` (a contract and a private type).
    fn tag_keys(
        &self,
        owner_id: &Identifier,
        uses: &[(Identifier, &str)],
    ) -> Vec<KeyExchangeTagKeyEntry> {
        let exchange = ExchangeSecret::new(&self.shared_secret);
        uses.iter()
            .flat_map(|(contract_id, document_type_name)| {
                [self.initiator_id, self.recipient_id].map(|writer_id| KeyExchangeTagKeyEntry {
                    owner_id: *owner_id,
                    writer: ExchangeWriter {
                        initiator_id: self.initiator_id,
                        exchange_id: self.exchange_id,
                        contract_id: *contract_id,
                        document_type_name: document_type_name.to_string(),
                        writer_id,
                    },
                    tag_key: ExchangeTagKey::derive(
                        exchange,
                        contract_id,
                        document_type_name,
                        &writer_id,
                    )
                    .to_bytes(),
                })
            })
            .collect()
    }

    /// The exchange as `owner_id` keeps it, its secret wrapped under `wrapping_key`.
    fn wrapped(
        self,
        owner_id: &Identifier,
        wrapping_key: &[u8; KEY_EXCHANGE_WRAPPING_KEY_LEN],
    ) -> Result<StoredKeyExchange, PlatformWalletError> {
        let wrapped_secret = wrap_key_exchange_secret(
            wrapping_key,
            owner_id,
            &self.initiator_id,
            &self.exchange_id,
            &self.shared_secret,
        )?;
        Ok(StoredKeyExchange {
            exchange_id: self.exchange_id,
            initiator_id: self.initiator_id,
            recipient_id: self.recipient_id,
            initiator_key_id: self.initiator_key_id,
            recipient_key_id: self.recipient_key_id,
            bucket: self.bucket,
            position: self.position,
            block_height: self.block_height,
            block_time_ms: self.block_time_ms,
            wrapped_secret,
        })
    }
}

/// What reading one entry for one of the wallet's identities gave.
enum OpenedEntry {
    /// An exchange the identity is a party to, checked.
    Exchange(Box<OpenedExchange>),
    /// Not an exchange the identity is a party to, or one that does not check: passed over.
    PassedOver,
    /// An identity it is checked against was proved before the block that appended it: to be
    /// read again by a later sync, never refused.
    NotYetProvable,
}

/// A key exchange one of the wallet's identities wrote and spent notes for, as
/// `PlatformWallet::send_key_exchange` returns it, proved appended or not yet
/// (`KeyExchangeSendOutcome`).
#[derive(Clone, PartialEq, Eq)]
pub struct KeyExchangeSent {
    /// The exchange's id, derived from its secret (`platform_encryption::key_exchange_id`).
    pub exchange_id: [u8; 32],
    /// The bucket it was appended to.
    pub bucket: u8,
    /// The initiator's `ECDSA_P384` key that signed it.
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

/// What keeping a page did (`IdentityWallet::keep_key_exchange_page`).
pub(crate) struct KeptPage {
    /// Identities no longer held with the book their reader started from (removed, or loaded
    /// again): nothing was kept for them.
    pub(crate) replaced: BTreeSet<Identifier>,
    /// Exchanges the page added to a book: none already kept there.
    pub(crate) exchanges_added: u64,
    /// Contact requests through a key exchange the page added to a book, as requests.
    pub(crate) requests_added: u64,
    /// Contact requests through a key exchange the page added to a book, as rejected.
    pub(crate) rejections_added: u64,
}

/// What the readers owe that are not at `counts` in every bucket they read: the exchanges read to where
/// they were counted, `counted_at`.
fn owed_exchanges(
    readers: &[Reader],
    counts: &[u64],
    counted_at: u64,
) -> Vec<(Identifier, ReadNote)> {
    readers
        .iter()
        .filter(|reader| !reader.is_at(counts))
        .map(|reader| (reader.id, ReadNote::Owes(ReadOf::Exchanges, counted_at)))
        .collect()
}

fn note_read(
    identities: &mut IdentityManager,
    wallet_id: &WalletId,
    owner_id: &Identifier,
    note: ReadNote,
) {
    if let Some(managed) = identities.wallet_identity_mut(wallet_id, owner_id) {
        managed.key_exchange_requests_read_mut().note(note);
    }
}

fn books_of(readers: &[Reader]) -> Vec<(Identifier, BookIncarnation)> {
    readers
        .iter()
        .map(|reader| (reader.id, reader.book.clone()))
        .collect()
}

/// One of the wallet's identities as the sync reads for it.
struct Reader {
    id: Identifier,
    identity_index: u32,
    row: u8,
    column: u8,
    buckets: BTreeSet<u8>,
    cursors: BTreeMap<u8, u64>,
    /// The book the reader started from: what it reads is kept only for that book.
    book: BookIncarnation,
}

impl Reader {
    /// Whether it read every entry `counts` has, in each bucket it reads.
    fn is_at(&self, counts: &[u64]) -> bool {
        self.buckets
            .iter()
            .all(|bucket| self.next_position(*bucket) >= counts[*bucket as usize])
    }

    fn reads(&self, bucket: u8) -> bool {
        self.buckets.contains(&bucket)
    }

    fn next_position(&self, bucket: u8) -> u64 {
        self.cursors.get(&bucket).copied().unwrap_or(0)
    }
}

/// Where the first page of `bucket` starts: at the cursor of the reader furthest behind. `None`
/// when none reads it, or none has an entry of the `counts` left to read there.
fn first_page_wanted(
    readers: &[Reader],
    bucket: u8,
    counts: &[u64; KEY_EXCHANGE_BUCKETS],
) -> Option<u64> {
    readers
        .iter()
        .filter(|reader| reader.reads(bucket))
        .map(|reader| reader.next_position(bucket))
        .min()
        .filter(|position| *position < counts[bucket as usize])
}

/// The buckets an identity reads: its column (16 buckets) and its row (16), 31 in all, the
/// SDK's rule (`key_exchange_buckets_of`) for the row the signer computed.
pub(crate) fn identity_buckets(row: u8, column: u8) -> BTreeSet<u8> {
    key_exchange_buckets_of(row, column).into_iter().collect()
}

/// The uses of an exchange the wallet reads documents of: each a contract and its private type
/// written under exchanges. An exchange kept keeps the tag keys of both its writers for each.
pub(crate) fn exchange_document_types(
) -> Result<Vec<(Identifier, &'static str)>, PlatformWalletError> {
    Ok(vec![(
        dashpay_contract()?.id(),
        PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
    )])
}

/// The one order of an identity's kept exchanges, newest first: by the block that appended the
/// entry, then its position and bucket. The exchange a document is keyed by
/// (`IdentityWallet::find_key_exchange`) and the list a host is shown
/// (`IdentityWallet::kept_key_exchanges`) both sort by it.
fn newest_first(
    exchange: &impl std::borrow::Borrow<StoredKeyExchange>,
) -> std::cmp::Reverse<(u64, u64, u8)> {
    let exchange = exchange.borrow();
    std::cmp::Reverse((exchange.block_height, exchange.position, exchange.bucket))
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
    /// One sync runs at a time per wallet: a second one waits for the first. A secret's use, a
    /// find, and an identity's removal or load do not wait.
    ///
    /// Refused with [`PlatformWalletError::SeedMismatch`] before any row is computed or bucket
    /// read when `crypto` does not resolve this wallet's seed (`verify_seed_binds`): another
    /// seed's keys open nothing, so every entry written to the wallet would be passed over and
    /// the cursors would move past it for good. No cursor moves.
    ///
    /// A page or an identity that cannot be read ends the sync with its error, and every cursor
    /// stays where the last processed page left it. Each processed page is persisted before the
    /// next is processed. An entry that is not an exchange for any identity, or does not check,
    /// is passed over. An exchange already kept, read again from the same entry or from another
    /// with the same id (and so the same secret), is kept once, as it was first kept.
    pub async fn sync_key_exchanges<C>(
        &self,
        crypto: &C,
    ) -> Result<KeyExchangeSyncReport, PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + ContactCryptoProvider + Sync,
    {
        let sdk = std::sync::Arc::clone(&self.core.sdk);
        self.sync_key_exchanges_from(sdk.as_ref(), crypto).await
    }

    /// [`Self::sync_key_exchanges`] over `source`, holding the wallet's key exchange reads for
    /// its whole run, so no other key exchange sync, nor a read of the private contact requests
    /// written under exchanges, interleaves with it. A failed or dropped sync releases them.
    pub(crate) async fn sync_key_exchanges_from<C>(
        &self,
        source: &dyn KeyExchangeSource,
        crypto: &C,
    ) -> Result<KeyExchangeSyncReport, PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + ContactCryptoProvider + Sync,
    {
        let _reads = self.core.generation().lock_key_exchange_reads().await;
        let synced = self
            .sync_key_exchanges_unlocked(source, crypto, MAX_BUCKET_PAGES_IN_FLIGHT)
            .await?;
        Ok(synced.report)
    }

    /// The key exchange sync itself, for a caller that holds the wallet's key exchange reads
    /// (`lock_key_exchange_reads`). It asks for the pages of `pages_in_flight` buckets at once:
    /// what it finds and keeps is the same for any number. One and zero read a page at a time.
    pub(super) async fn sync_key_exchanges_unlocked<C>(
        &self,
        source: &dyn KeyExchangeSource,
        crypto: &C,
        pages_in_flight: usize,
    ) -> Result<KeyExchangesSynced, PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + ContactCryptoProvider + Sync,
    {
        let mut readers = self.key_exchange_readers(crypto).await?;
        let mut report = KeyExchangeSyncReport::default();
        if readers.is_empty() {
            return Ok(KeyExchangesSynced {
                report,
                counted_at: None,
            });
        }
        let uses = exchange_document_types()?;
        let KeyExchangeCounts {
            counts,
            proved_at_height,
            ..
        } = source.counts().await?;
        // The buckets with entries to read. Readers are only dropped while the sync runs, which
        // moves no bucket's start back, so no other bucket gets entries to read
        let buckets: Vec<u8> = readers
            .iter()
            .flat_map(|reader| reader.buckets.iter().copied())
            .collect::<BTreeSet<u8>>()
            .into_iter()
            .filter(|bucket| first_page_wanted(&readers, *bucket, &counts).is_some())
            .collect();
        let mut identities = ReadIdentities::default();

        let mut first_pages = FirstPages::none();
        for (turn, bucket) in buckets.iter().copied().enumerate() {
            // A reader whose identity was removed, or loaded again, while an earlier bucket was
            // read reads no further bucket
            self.drop_readers_of_replaced_books(&mut readers, &mut report)
                .await?;
            first_pages
                .ask_at(turn, &buckets, pages_in_flight, |bucket| {
                    let position = first_page_wanted(&readers, bucket, &counts)?;
                    Some((position, source.page(bucket, position)))
                })
                .await;
            let count = counts[bucket as usize];
            let Some(mut position) = first_page_wanted(&readers, bucket, &counts) else {
                continue;
            };
            report.buckets_read.push(bucket);
            while position < count {
                let page = first_pages
                    .page(bucket, position, || source.page(bucket, position))
                    .await?;
                if page.entries.is_empty() {
                    // A node behind the one that counted: the next sync reads on.
                    report.entries_not_served.insert(bucket, count - position);
                    report.leaves(KeyExchangeReadDisposition::Blocked);
                    let owed = owed_exchanges(&readers, &counts, proved_at_height);
                    self.keep_key_exchange_page(Default::default(), &books_of(&readers), &owed)
                        .await?;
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
                // The block of an exchange of the reader's that arrived after the counts and is left
                let mut left_past_count = None;
                let mut changeset = KeyExchangeChangeSet::default();
                'entries: for entry in &page.entries {
                    report.entries_read += 1;
                    for reader in readers.iter() {
                        if !reader.reads(bucket) || entry.position < reader.next_position(bucket) {
                            continue;
                        }
                        let opened = match self
                            .open_entry(source, crypto, reader, entry, &mut identities)
                            .await?
                        {
                            OpenedEntry::Exchange(opened) => *opened,
                            OpenedEntry::PassedOver => continue,
                            OpenedEntry::NotYetProvable => {
                                // Nothing past this entry is kept as read: the cursor stops
                                // here and a later sync reads the entry again
                                next = entry.position;
                                deferred = true;
                                // What a read owes is what the proof of its counts shows, and it
                                // covers no block past that proof. An entry past the count arrived
                                // after it: the next read takes it. The exchange left further down
                                // was proved, and only its secret could not be wrapped
                                if entry.position < count {
                                    report.deferred_entries += 1;
                                    report.leaves(KeyExchangeReadDisposition::ReadAgain);
                                }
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
                                && record.exchange.initiator_id == opened.initiator_id
                                && record.exchange.exchange_id == opened.exchange_id
                        });
                        if in_this_page
                            || self
                                .keeps_exchange(
                                    &reader.id,
                                    &opened.initiator_id,
                                    &opened.exchange_id,
                                )
                                .await?
                        {
                            continue;
                        }
                        let Some(wrapping_key) =
                            self.key_exchange_wrapping_key_from(crypto).await?
                        else {
                            // The exchange is never kept unwrapped: the cursor stops here and a
                            // later sync, with the store readable, opens the entry again
                            next = entry.position;
                            deferred = true;
                            report.deferred_entries += 1;
                            report.wrapping_key_unavailable = true;
                            report.leaves(KeyExchangeReadDisposition::Blocked);
                            left_past_count = Some((
                                reader.id,
                                ReadNote::Owes(ReadOf::Exchanges, entry.block_height),
                            ));
                            tracing::debug!(
                                bucket,
                                position = entry.position,
                                "key exchange whose secret cannot be wrapped now; left for a \
                                 later sync"
                            );
                            break 'entries;
                        };
                        changeset
                            .tag_keys
                            .extend(opened.tag_keys(&reader.id, &uses));
                        changeset.exchanges.push(KeyExchangeRecord {
                            owner_id: reader.id,
                            exchange: opened.wrapped(&reader.id, &wrapping_key)?,
                        });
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
                let mut owed = owed_exchanges(&readers, &counts, proved_at_height);
                owed.extend(left_past_count);
                let kept = self
                    .keep_key_exchange_page(changeset, &books_of(&readers), &owed)
                    .await?;
                report.exchanges_opened += kept.exchanges_added;
                let replaced = kept.replaced;
                if !replaced.is_empty() {
                    tracing::warn!(
                        identities = replaced.len(),
                        "identities removed and loaded again while their key exchanges were \
                         read; the next sync reads them from their new books"
                    );
                    report.identities_replaced.extend(replaced.iter().copied());
                    readers.retain(|reader| !replaced.contains(&reader.id));
                }
                if deferred {
                    break;
                }
                // From the readers left: one dropped above may have been the furthest behind
                match readers
                    .iter()
                    .filter(|reader| reader.reads(bucket))
                    .map(|reader| reader.next_position(bucket))
                    .min()
                {
                    Some(start) => position = start,
                    None => break,
                }
            }
        }
        // An identity whose cursor reached its count in every bucket it reads has read every
        // exchange appended to them up to the height the counts were proved at, whatever another
        // identity reading the same bucket left for later: kept only for the book its reader
        // started from, as every page is
        let exchanges_read_to: Vec<KeyExchangeReadToEntry> = readers
            .iter()
            .filter(|reader| reader.is_at(&counts))
            .map(|reader| KeyExchangeReadToEntry {
                identity_id: reader.id,
                height: proved_at_height,
            })
            .collect();
        let covered: Vec<(Identifier, ReadNote)> = exchanges_read_to
            .iter()
            .map(|read_to| {
                let covers = ReadNote::Covers(ReadOf::Exchanges, read_to.height);
                (read_to.identity_id, covers)
            })
            .collect();
        let kept = self
            .keep_key_exchange_page(
                KeyExchangeChangeSet {
                    exchanges_read_to,
                    ..Default::default()
                },
                &books_of(&readers),
                &covered,
            )
            .await?;
        report.identities_replaced.extend(kept.replaced);
        if !report.identities_replaced.is_empty() {
            report.leaves(KeyExchangeReadDisposition::ReadAgain);
        }
        Ok(KeyExchangesSynced {
            report,
            counted_at: Some(proved_at_height),
        })
    }

    /// Drops from `readers` each one whose identity the wallet no longer holds with the book the
    /// reader started from (removed, or removed and loaded again), naming it in `report`.
    async fn drop_readers_of_replaced_books(
        &self,
        readers: &mut Vec<Reader>,
        report: &mut KeyExchangeSyncReport,
    ) -> Result<(), PlatformWalletError> {
        let replaced: BTreeSet<Identifier> = {
            let info = self.core.ledger().read().await?;
            let identities = &info.identity_manager;
            readers
                .iter()
                .filter(|reader| {
                    !identities.holds_key_exchange_book(
                        &self.core.wallet_id,
                        &reader.id,
                        &reader.book,
                    )
                })
                .map(|reader| reader.id)
                .collect()
        };
        if !replaced.is_empty() {
            report.identities_replaced.extend(replaced.iter().copied());
            readers.retain(|reader| !replaced.contains(&reader.id));
        }
        Ok(())
    }

    /// The wallet's identities that read key exchange buckets: those with an identity index,
    /// each with its row (computed in `crypto`), its column and its cursors. When there is one,
    /// `crypto` is first checked to resolve this wallet's seed, before anything is derived
    /// through it.
    async fn key_exchange_readers<C>(&self, crypto: &C) -> Result<Vec<Reader>, PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + ContactCryptoProvider + Sync,
    {
        let identities: Vec<(Identifier, u32, BTreeMap<u8, u64>, BookIncarnation)> = {
            let info = self.core.ledger().read().await?;
            info.identity_manager
                .wallet_managed_identities(&self.core.wallet_id)
                .filter_map(|managed| {
                    managed.identity_index.map(|index| {
                        let book = managed.key_exchanges();
                        (
                            managed.identity.id(),
                            index,
                            book.cursors().clone(),
                            book.incarnation().clone(),
                        )
                    })
                })
                .collect()
        };
        if identities.is_empty() {
            return Ok(Vec::new());
        }
        self.verify_seed_binds(crypto).await?;
        let mut readers = Vec::with_capacity(identities.len());
        for (id, identity_index, cursors, book) in identities {
            let row = crypto.key_exchange_row(identity_index, &id).await?;
            let column = key_exchange_column(id.as_bytes());
            readers.push(Reader {
                id,
                identity_index,
                row,
                column,
                buckets: identity_buckets(row, column),
                cursors,
                book,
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
        // The signing cut-off is read once per sync, and again for an entry of a later block
        // while ECDSA P-384 is not off. The SDK holds the rule: an entry appended once it is
        // off is refused, and a failed read stops the sync
        let cut_off = read_again_if_behind(
            &mut identities.cut_off,
            (),
            entry.block_height,
            |cut_off: &KeyExchangeSigningCutOff| cut_off.decides_up_to_height(),
            || source.signing_cut_off(),
        )
        .await?;
        // What the cut-off settles is settled here, before the parties are read: such an
        // entry costs no identity read, and a party's read that fails cannot hold it up
        match unverified.check_signing_cut_off(&cut_off) {
            Ok(None) => {}
            Ok(Some(_)) => return Ok(OpenedEntry::NotYetProvable),
            Err(e) => {
                tracing::debug!(bucket, position = entry.position, error = %e,
                    "key exchange entry appended once ECDSA P-384 was off; passed over");
                return Ok(OpenedEntry::PassedOver);
            }
        }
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
        match unverified.verify_fetched(&parties, &cut_off) {
            Ok(KeyExchangeCheck::Verified(exchange)) => {
                Ok(OpenedEntry::Exchange(Box::new(OpenedExchange {
                    exchange_id: exchange.exchange_id,
                    initiator_id: exchange.initiator_id,
                    recipient_id: exchange.recipient_id,
                    initiator_key_id: exchange.initiator_key_id,
                    recipient_key_id: exchange.recipient_key_id,
                    bucket: exchange.bucket,
                    position: entry.position,
                    block_height: entry.block_height,
                    block_time_ms: entry.block_time_ms,
                    shared_secret: exchange.shared_secret,
                })))
            }
            Ok(
                KeyExchangeCheck::NotYetProvable { .. }
                | KeyExchangeCheck::SigningCutOffNotYetProvable { .. },
            ) => Ok(OpenedEntry::NotYetProvable),
            Err(e) if e.is_callers_own_failure() => Err(PlatformWalletError::Sdk(e.into())),
            Err(e) => {
                tracing::debug!(bucket, position = entry.position, error = %e,
                    "key exchange entry does not check; passed over");
                Ok(OpenedEntry::PassedOver)
            }
        }
    }

    /// Whether `owner_id` already keeps the exchange `exchange_id` of `initiator_id`.
    async fn keeps_exchange(
        &self,
        owner_id: &Identifier,
        initiator_id: &Identifier,
        exchange_id: &[u8; 32],
    ) -> Result<bool, PlatformWalletError> {
        let info = self.core.ledger().read().await?;
        let Some(book) = info
            .identity_manager
            .wallet_identity(&self.core.wallet_id, owner_id)
            .map(|managed| managed.key_exchanges())
        else {
            return Ok(false);
        };
        Ok(book.exchange(initiator_id, exchange_id).is_some())
    }

    /// Persists one processed page, then applies it to the identities' books: what it holds of
    /// identities this wallet still holds, under the manager's lock, so an identity removed while
    /// the page was read takes nothing and its removal is ordered against the store. The page
    /// is known to be on the host before any cursor moves, so a cursor never runs ahead of the
    /// exchanges kept behind it, after a restart included. When it is not, the error is
    /// returned and nothing moves: the next sync reads the page again.
    ///
    /// `read_by` names, per identity, the book its reader started from. An identity the wallet
    /// no longer holds, or holds with another book (`BookIncarnation`), was removed, or removed
    /// and loaded again, while the page was read: a new book has not read what the reader read,
    /// or skipped, on the old book's word. Nothing of the page is kept for it, and it is
    /// returned, for the caller to stop reading for it.
    ///
    /// `notes` say what the page tells of how far each identity is read (`KeyExchangeRequestsRead`).
    /// They are noted with the page, in one update: a read dropped right after leaves what it did not
    /// finish as open as it is.
    pub(crate) async fn keep_key_exchange_page(
        &self,
        changeset: KeyExchangeChangeSet,
        read_by: &[(Identifier, BookIncarnation)],
        notes: &[(Identifier, ReadNote)],
    ) -> Result<KeptPage, PlatformWalletError> {
        let mut info = self.core.ledger().write().await?;
        let identities = &info.identity_manager;
        let replaced: BTreeSet<Identifier> = read_by
            .iter()
            .filter(|(id, book)| {
                !identities.holds_key_exchange_book(&self.core.wallet_id, id, book)
            })
            .map(|(id, _)| *id)
            .collect();
        let held = |id: &Identifier| {
            !replaced.contains(id)
                && identities
                    .wallet_identity(&self.core.wallet_id, id)
                    .is_some()
        };
        // Named so a field added to the changeset is a compile error here rather than one kept
        // for an identity the wallet no longer holds
        let KeyExchangeChangeSet {
            cursors,
            exchanges,
            rewrapped,
            exchanges_read_to,
            tag_keys,
            channel_counters,
            document_cursors,
            private_contact_requests_v2,
        } = changeset;
        let changeset = KeyExchangeChangeSet {
            cursors: cursors
                .into_iter()
                .filter(|cursor| held(&cursor.identity_id))
                .collect(),
            exchanges: exchanges
                .into_iter()
                .filter(|record| held(&record.owner_id))
                .collect(),
            rewrapped: rewrapped
                .into_iter()
                .filter(|rewrap| held(&rewrap.owner_id))
                .collect(),
            exchanges_read_to: exchanges_read_to
                .into_iter()
                .filter(|read_to| held(&read_to.identity_id))
                .collect(),
            tag_keys: tag_keys
                .into_iter()
                .filter(|tag_key| held(&tag_key.owner_id))
                .collect(),
            channel_counters: channel_counters
                .into_iter()
                .filter(|counter| held(&counter.owner_id))
                .collect(),
            document_cursors: document_cursors
                .into_iter()
                .filter(|cursor| held(&cursor.owner_id))
                .collect(),
            private_contact_requests_v2: private_contact_requests_v2
                .into_iter()
                .filter(|record| held(&record.owner_id))
                .collect(),
        };
        let mut kept = KeptPage {
            replaced,
            exchanges_added: 0,
            requests_added: 0,
            rejections_added: 0,
        };
        if !changeset.is_empty() {
            let stored = self.persister.store(PlatformWalletChangeSet {
                key_exchanges: Some(changeset.clone()),
                ..Default::default()
            });
            if let Err(error) = stored {
                // Nothing kept tells of what the page held of an identity's: it is owed instead
                let exchanges = changeset.exchanges.iter().map(|record| {
                    let owed = ReadNote::Owes(ReadOf::Exchanges, record.exchange.block_height);
                    (record.owner_id, owed)
                });
                let requests = changeset.private_contact_requests_v2.iter().map(|record| {
                    let of = ReadOf::Requests(record.request.bucket);
                    (
                        record.owner_id,
                        ReadNote::Owes(of, record.request.block_height),
                    )
                });
                let owed = exchanges.chain(requests);
                for (id, note) in owed.chain(notes.iter().copied()) {
                    if !kept.replaced.contains(&id) && matches!(note, ReadNote::Owes(..)) {
                        note_read(&mut info.identity_manager, &self.core.wallet_id, &id, note);
                    }
                }
                return Err(PlatformWalletError::from_store_failure(error));
            }
        }
        for (id, note) in notes.iter().filter(|(id, _)| !kept.replaced.contains(id)) {
            note_read(&mut info.identity_manager, &self.core.wallet_id, id, *note);
        }
        for cursor in &changeset.cursors {
            if let Some(managed) = info
                .identity_manager
                .wallet_identity_mut(&self.core.wallet_id, &cursor.identity_id)
            {
                managed
                    .key_exchanges_mut()
                    .advance(cursor.bucket, cursor.next_position);
            }
        }
        for record in &changeset.exchanges {
            if let Some(managed) = info
                .identity_manager
                .wallet_identity_mut(&self.core.wallet_id, &record.owner_id)
            {
                if managed.key_exchanges_mut().record(record.exchange.clone()) {
                    kept.exchanges_added += 1;
                }
            }
        }
        for rewrap in &changeset.rewrapped {
            if let Some(managed) = info
                .identity_manager
                .wallet_identity_mut(&self.core.wallet_id, &rewrap.owner_id)
            {
                managed.key_exchanges_mut().rewrap(
                    &rewrap.initiator_id,
                    &rewrap.exchange_id,
                    rewrap.wrapped_secret.clone(),
                );
            }
        }
        let wallet_id = self.core.wallet_id;
        let identities = &mut info.identity_manager;
        for read_to in &changeset.exchanges_read_to {
            if let Some(managed) = identities.wallet_identity_mut(&wallet_id, &read_to.identity_id)
            {
                managed
                    .key_exchanges_mut()
                    .read_exchanges_to(read_to.height);
            }
        }
        for tag_key in &changeset.tag_keys {
            if let Some(managed) = identities.wallet_identity_mut(&wallet_id, &tag_key.owner_id) {
                managed
                    .key_exchanges_mut()
                    .keep_tag_key(tag_key.writer.clone(), tag_key.tag_key);
            }
        }
        for counter in &changeset.channel_counters {
            if let Some(managed) = identities.wallet_identity_mut(&wallet_id, &counter.owner_id) {
                managed.key_exchanges_mut().open_counter(
                    counter.writer.clone(),
                    counter.bucket,
                    counter.highest_opened,
                );
            }
        }
        for cursor in &changeset.document_cursors {
            if let Some(managed) = identities.wallet_identity_mut(&wallet_id, &cursor.owner_id) {
                managed.key_exchanges_mut().advance_document_cursor(
                    cursor.contract_id,
                    cursor.document_type_name.clone(),
                    cursor.bucket,
                    cursor.next_position,
                );
            }
        }
        for record in &changeset.private_contact_requests_v2 {
            if let Some(managed) = identities.wallet_identity_mut(&wallet_id, &record.owner_id) {
                if managed
                    .key_exchanges_mut()
                    .record_private_contact_request_v2(record.request.clone())
                {
                    match record.request.contents {
                        PrivateContactRequestV2Contents::Request(_) => kept.requests_added += 1,
                        PrivateContactRequestV2Contents::Rejected(_) => kept.rejections_added += 1,
                    }
                }
            }
        }
        Ok(kept)
    }

    /// The newest exchange `owner_id` keeps with `counterparty`, as it is now, that a new
    /// document can still be keyed by at `at_ms`: one whose recipient still holds the key it
    /// was written to as one an exchange can be written to. The recipient is `owner_id` itself
    /// when the counterparty wrote the exchange, and `counterparty` when the owner did. `None`
    /// when there is none, and a new exchange is needed.
    ///
    /// `counterparty` is judged as given; `owner_id` as this wallet caches it, which a load,
    /// `refresh_identity` and the wallet's own identity updates bring up to date. A key of the
    /// owner disabled from another device since counts as held until then.
    ///
    /// The exchange returned is the book's row as it is now. [`Self::key_exchange_secret`]
    /// answers for it only while the owner's book keeps it: an identity removed and loaded again
    /// since has a new book, which keeps it again once a sync has read it.
    pub async fn find_key_exchange(
        &self,
        owner_id: &Identifier,
        counterparty: &Identity,
        at_ms: TimestampMillis,
    ) -> Result<Option<StoredKeyExchange>, PlatformWalletError> {
        let info = self.core.ledger().read().await?;
        let owner = info
            .identity_manager
            .wallet_identity(&self.core.wallet_id, owner_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*owner_id))?;
        let counterparty_id = counterparty.id();
        let mut candidates: Vec<&StoredKeyExchange> = owner
            .key_exchanges()
            .exchanges()
            .values()
            .filter(|exchange| exchange.counterparty(owner_id) == counterparty_id)
            .collect();
        candidates.sort_by_key(newest_first);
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

    /// Every exchange `owner_id` keeps, as its book has them now, newest first (by the block
    /// that appended it, then its position and bucket): what a host lists. Whether one still
    /// takes new documents is [`Self::find_key_exchange`]'s to say, which reads the counterparty.
    /// [`PlatformWalletError::IdentityNotFound`] when the wallet does not hold `owner_id`.
    pub async fn kept_key_exchanges(
        &self,
        owner_id: &Identifier,
    ) -> Result<Vec<StoredKeyExchange>, PlatformWalletError> {
        let info = self.core.ledger().read().await?;
        let owner = info
            .identity_manager
            .wallet_identity(&self.core.wallet_id, owner_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*owner_id))?;
        let mut kept: Vec<StoredKeyExchange> = owner
            .key_exchanges()
            .exchanges()
            .values()
            .cloned()
            .collect();
        kept.sort_by_key(newest_first);
        Ok(kept)
    }

    /// The secret of `exchange`, one `owner_id` keeps, unwrapped with the wallet's wrapping key.
    ///
    /// Refused as [`PlatformWalletError::WalletLocked`] when the host's secure store cannot give
    /// the wrapping key now (a locked device), or did not keep a new one. Refused as
    /// [`PlatformWalletError::SeedMismatch`] when `crypto` does not resolve this wallet's seed,
    /// checked before the store is first asked for the key and before anything is derived
    /// through `crypto`.
    ///
    /// A wrapped secret the wrapping key does not open (the host's wrapping key was replaced,
    /// say) is a lost copy, never a lost exchange: the entry is read again at the bucket and
    /// position the exchange was kept with (one proved page read, which names that bucket and
    /// position to the node serving it, as any page read does), opened in `crypto` with the
    /// owner's recovery secret when it wrote the exchange and with its key when the exchange
    /// was written to it, checked to be the exchange by its id, and wrapped again under the
    /// current key. When that entry does not reopen to the exchange, the exchange is reported as
    /// [`PlatformWalletError::KeyExchangeSecretNotReopened`] and kept as it is. When the entry
    /// cannot be read again yet (a node behind its block, or the owner's identity proved below
    /// it), the call ends as [`PlatformWalletError::KeyExchangeSecretNotYetReopened`], to call
    /// again later.
    ///
    /// The exchange is opened as the owner's book keeps it now, so a copy of it read before a
    /// rewrap opens without reading the entry again, and only an exchange the book keeps is
    /// answered for: a copy handed out from a book replaced since, the identity removed and
    /// loaded again, is refused as [`PlatformWalletError::KeyExchangeNotKept`], to find again
    /// once a sync has read the new book. A secret is returned only while this handle's
    /// wallet and `owner_id` are still held, with the book the call started from: removed while
    /// the store or the network answered (and loaded again since, included), the call ends as
    /// [`PlatformWalletError::WalletNotFound`] or [`PlatformWalletError::IdentityNotFound`].
    pub async fn key_exchange_secret<C>(
        &self,
        owner_id: &Identifier,
        exchange: &StoredKeyExchange,
        crypto: &C,
    ) -> Result<Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>, PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + ContactCryptoProvider + Sync,
    {
        let sdk = std::sync::Arc::clone(&self.core.sdk);
        self.key_exchange_secret_from(sdk.as_ref(), owner_id, exchange, crypto)
            .await
    }

    pub(crate) async fn key_exchange_secret_from<C>(
        &self,
        source: &dyn KeyExchangeSource,
        owner_id: &Identifier,
        exchange: &StoredKeyExchange,
        crypto: &C,
    ) -> Result<Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>, PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + ContactCryptoProvider + Sync,
    {
        let (identity_index, key, kept, book) = {
            let info = self.core.ledger().read().await?;
            let owner = info
                .identity_manager
                .wallet_identity(&self.core.wallet_id, owner_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*owner_id))?;
            let identity_index = owner
                .identity_index
                .ok_or(PlatformWalletError::IdentityIndexNotSet(*owner_id))?;
            // The exchange as the owner's book keeps it now, and only an exchange it keeps: a copy
            // handed out from a book replaced since is not answered for. A wrap made again since
            // the caller read it opens without reading the entry again, and the key it was
            // written to is the row's
            let kept = owner
                .key_exchanges()
                .exchange(&exchange.initiator_id, &exchange.exchange_id)
                .cloned()
                .ok_or(PlatformWalletError::KeyExchangeNotKept {
                    owner_id: *owner_id,
                    bucket: exchange.bucket,
                    position: exchange.position,
                })?;
            let key = owner
                .identity
                .public_keys()
                .get(&kept.recipient_key_id)
                .cloned();
            let book = owner.key_exchanges().incarnation().clone();
            (identity_index, key, kept, book)
        };
        let exchange = &kept;
        if self.core.generation().key_exchange_wrapping_key().is_none() {
            self.verify_seed_binds(crypto).await?;
        }
        let wrapping_key = self
            .key_exchange_wrapping_key_from(crypto)
            .await?
            .ok_or(PlatformWalletError::WalletLocked)?;
        if let Some(secret) = unwrap_key_exchange_secret(
            &wrapping_key,
            owner_id,
            &exchange.initiator_id,
            &exchange.exchange_id,
            &exchange.wrapped_secret,
        ) {
            self.still_holds(owner_id, &book).await?;
            return Ok(secret);
        }

        // A lost copy: read the entry again where it was kept, and open it with the seed. The
        // exchange is named by where its entry is, never by its id, which links every use of it
        let not_reopened = || PlatformWalletError::KeyExchangeSecretNotReopened {
            owner_id: *owner_id,
            bucket: exchange.bucket,
            position: exchange.position,
        };
        // Not knowing is never a failure to reopen: a node behind the exchange's block, or a key
        // this wallet has not read yet, is read again later, as the sync reads it again
        let read_later =
            |proved_at_height: Option<u64>| PlatformWalletError::KeyExchangeSecretNotYetReopened {
                owner_id: *owner_id,
                bucket: exchange.bucket,
                position: exchange.position,
                block_height: exchange.block_height,
                proved_at_height,
            };
        self.verify_seed_binds(crypto).await?;
        let page = source.page(exchange.bucket, exchange.position).await?;
        let entry = match page.entries.first() {
            Some(entry) if entry.position == exchange.position => entry,
            Some(_) => return Err(not_reopened()),
            None => return Err(read_later(None)),
        };
        let secret = if exchange.is_initiated_by(owner_id) {
            crypto
                .open_key_exchange_recovery(identity_index, &entry.data)
                .await?
        } else {
            // A key registered from another device since the wallet last read the identity: the
            // sync opened the exchange with the identity as proved, so it is read that way too
            let key = match key {
                Some(key) => key,
                None => {
                    let proved = source.identity(*owner_id).await?;
                    if proved.proved_at_height < exchange.block_height {
                        return Err(read_later(Some(proved.proved_at_height)));
                    }
                    proved
                        .identity
                        .and_then(|identity| {
                            identity
                                .public_keys()
                                .get(&exchange.recipient_key_id)
                                .cloned()
                        })
                        .ok_or_else(not_reopened)?
                }
            };
            let kem_ciphertext = *key_exchange_entry_parts(&entry.data)
                .map_err(|_| not_reopened())?
                .kem_ciphertext;
            match crypto
                .key_exchange_decapsulate(identity_index, &key, &kem_ciphertext)
                .await?
            {
                KeyExchangeDecapsulation::Secret(secret) => Some(secret),
                KeyExchangeDecapsulation::KeyNotHeld
                | KeyExchangeDecapsulation::InvalidCiphertext => None,
            }
        };
        let secret = secret
            .filter(|secret| key_exchange_id(secret) == exchange.exchange_id)
            .ok_or_else(not_reopened)?;
        let wrapped_secret = wrap_key_exchange_secret(
            &wrapping_key,
            owner_id,
            &exchange.initiator_id,
            &exchange.exchange_id,
            &secret,
        )?;
        // The rewrap is a copy: one not stored is made again by the next use
        if let Err(e) = self
            .keep_key_exchange_page(
                KeyExchangeChangeSet {
                    rewrapped: vec![KeyExchangeRewrap {
                        owner_id: *owner_id,
                        initiator_id: exchange.initiator_id,
                        exchange_id: exchange.exchange_id,
                        wrapped_secret,
                    }],
                    ..Default::default()
                },
                &[(*owner_id, book.clone())],
                &[],
            )
            .await
        {
            tracing::warn!(error = %e, "a key exchange secret wrapped again was not stored");
        }
        self.still_holds(owner_id, &book).await?;
        Ok(secret)
    }

    /// Whether this handle's wallet and `owner_id` are still held, with the book `book` the
    /// call started from, after a wait: a secret is handed out only for the identity the call
    /// read. [`PlatformWalletError::WalletNotFound`] when the wallet left this handle's
    /// generation, [`PlatformWalletError::IdentityNotFound`] when the identity was removed,
    /// loaded again since included.
    async fn still_holds(
        &self,
        owner_id: &Identifier,
        book: &BookIncarnation,
    ) -> Result<(), PlatformWalletError> {
        let info = self.core.ledger().read().await?;
        if info
            .identity_manager
            .holds_key_exchange_book(&self.core.wallet_id, owner_id, book)
        {
            Ok(())
        } else {
            Err(PlatformWalletError::IdentityNotFound(*owner_id))
        }
    }

    /// Drops the key exchange wrapping key this session holds, zeroized: for the host to call
    /// when it locks the wallet. The next sync or use of a secret asks the host's secure store
    /// for it again.
    pub fn forget_key_exchange_wrapping_key(&self) {
        self.core.generation().forget_key_exchange_wrapping_key();
    }

    /// The wrapping key for this session: the one held, or the one the host's secure store
    /// gives through `crypto`, or, when the store holds none, a new random one the store has
    /// kept. `None` when the store is locked (it answers locked to the read or to keeping a new
    /// key), or when the host locked the wallet while the store answered: then nothing is
    /// wrapped or unwrapped. Any other failure of the store is its error. One caller asks the
    /// store at a time, so two first uses never make two keys. The caller has checked that
    /// `crypto` resolves this wallet's seed.
    async fn key_exchange_wrapping_key_from<C>(
        &self,
        crypto: &C,
    ) -> Result<Option<Zeroizing<[u8; KEY_EXCHANGE_WRAPPING_KEY_LEN]>>, PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + Sync,
    {
        if let Some(key) = self.core.generation().key_exchange_wrapping_key() {
            return Ok(Some(key));
        }
        let _acquiring = self
            .core
            .generation()
            .acquire_key_exchange_wrapping_key()
            .await;
        if let Some(key) = self.core.generation().key_exchange_wrapping_key() {
            return Ok(Some(key));
        }
        let epoch = self.core.generation().key_exchange_wrapping_key_epoch();
        let key = match crypto.key_exchange_wrapping_key().await? {
            KeyExchangeWrappingKey::Key(key) => key,
            KeyExchangeWrappingKey::Locked => return Ok(None),
            KeyExchangeWrappingKey::NotFound => {
                let key = new_key_exchange_wrapping_key()?;
                match crypto.store_key_exchange_wrapping_key(&key).await {
                    Ok(()) => key,
                    Err(PlatformWalletError::WalletLocked) => return Ok(None),
                    Err(e) => return Err(e),
                }
            }
        };
        if !self
            .core
            .generation()
            .keep_key_exchange_wrapping_key(key.clone(), epoch)
        {
            return Ok(None);
        }
        Ok(Some(key))
    }
}

/// What one sync has read: the wallet's own identities whole, to try their keys, the keys
/// entries name of their parties, and the signing cut-off (one value, under the unit key, so
/// that it is read again as the others are).
#[derive(Default)]
struct ReadIdentities {
    own: BTreeMap<Identifier, ProvedIdentity>,
    keys: BTreeMap<(Identifier, BTreeSet<KeyID>), ProvedKeys>,
    cut_off: BTreeMap<(), KeyExchangeSigningCutOff>,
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
pub(crate) mod tests;
