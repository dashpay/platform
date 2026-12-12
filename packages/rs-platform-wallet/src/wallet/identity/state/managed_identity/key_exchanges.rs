//! The private key exchanges an identity is part of (protocol version 16): where its reading of
//! the key exchange buckets has got to, and the exchanges it has opened.
//!
//! An exchange is an entry of the private `keyExchange` type of the key exchange system
//! contract (`dash_sdk::platform::key_exchange`). The wallet reads the 31 buckets of each of
//! its identities (its column and its private row), opens the entries meant for it, checks
//! them against the identities as the network proves them, and keeps them here.
//!
//! The exchange's secret is not kept. The entry is: its bytes, where it was read and what it
//! names. The secret is opened from the entry again when a use needs it, through the signer
//! (`KeyExchangeCryptoProvider`), as the wallet derives private keys from their paths when it
//! signs rather than keeping them.

use std::collections::BTreeMap;

use dpp::identity::KeyID;
use dpp::prelude::{Identifier, TimestampMillis};

/// An exchange the wallet opened and checked, as it is kept: the entry and what it names.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StoredKeyExchange {
    /// The 32 random bytes the initiator chose for the exchange. With the initiator, it
    /// identifies the exchange: another initiator may choose the same bytes.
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
    /// The entry's 5,120 bytes, which the secret is opened from again.
    pub entry: Vec<u8>,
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

// The entry's bytes are not secret, but 5,120 of them help no log.
impl std::fmt::Debug for StoredKeyExchange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredKeyExchange")
            .field("exchange_id", &hex::encode(self.exchange_id))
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

/// What an identity knows of the key exchanges: where its reading of each bucket has got to,
/// and the exchanges it has opened.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyExchangeBook {
    /// The position of the next entry to read in each bucket the identity reads. A bucket
    /// absent here starts at 0: nothing proves where the identity's history in it begins, so
    /// none of it is skipped.
    pub(crate) cursors: BTreeMap<u8, u64>,
    /// The exchanges opened and checked, keyed by initiator and exchange id.
    pub(crate) exchanges: BTreeMap<(Identifier, [u8; 32]), StoredKeyExchange>,
}

impl KeyExchangeBook {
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
    /// is: the same entry read again changes nothing, and another entry reusing the id is
    /// refused before this is reached ([`Self::conflicts_with`]).
    pub(crate) fn record(&mut self, exchange: StoredKeyExchange) {
        self.exchanges
            .entry((exchange.initiator_id, exchange.exchange_id))
            .or_insert(exchange);
    }

    /// Whether `exchange` reuses the id of an exchange kept from the same initiator in
    /// another entry: an initiator chooses the id afresh for every exchange, so a second
    /// entry under it is refused, whichever of the two is genuine.
    pub fn conflicts_with(&self, exchange: &StoredKeyExchange) -> bool {
        self.exchange(&exchange.initiator_id, &exchange.exchange_id)
            .is_some_and(|kept| {
                (kept.bucket, kept.position) != (exchange.bucket, exchange.position)
                    || kept.entry != exchange.entry
            })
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
