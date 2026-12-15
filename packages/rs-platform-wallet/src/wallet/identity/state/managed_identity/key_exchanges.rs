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

use std::collections::btree_map::Entry;
use std::collections::BTreeMap;
use std::sync::Arc;

use dpp::identity::KeyID;
use dpp::prelude::{Identifier, TimestampMillis};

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
    /// The initiator's `ML_DSA_65_ECDSA_P384` key that signed it.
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
/// and the exchanges it has opened.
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
}

// The exchanges are keyed by their ids, which link every use of an exchange, so the keys are
// not printed: only the exchanges, whose own `Debug` leaves the id out.
impl std::fmt::Debug for KeyExchangeBook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyExchangeBook")
            .field("cursors", &self.cursors)
            .field("exchanges", &self.exchanges.values().collect::<Vec<_>>())
            .finish()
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
}
