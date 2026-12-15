//! Persisted deltas of the private key exchanges a wallet's identities are part of
//! ([`KeyExchangeBook`](crate::wallet::identity::KeyExchangeBook)): where each identity's
//! reading of each bucket has got to, the exchanges it opened, and the secrets wrapped again
//! under a new wrapping key.
//!
//! Persistence-only on replay: the sync mutates each identity's book directly as it reads, and
//! a load restores the book from what was persisted (the SQLite store's `key_exchange_cursors`
//! and `key_exchanges` tables, read with the identities). The FFI persister has no slot for it
//! yet, so on iOS and Android hosts the book lives as long as the process: a restart reads the
//! buckets again from position 0, which opens the same exchanges again. Nothing is lost, only
//! read twice.

use dpp::prelude::Identifier;

use crate::changeset::Merge;
use crate::wallet::identity::{StoredKeyExchange, WrappedKeyExchangeSecret};

/// One identity's cursor over one bucket: the position of the next entry to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct KeyExchangeCursorEntry {
    /// The identity reading the bucket.
    pub identity_id: Identifier,
    /// The bucket, 0 to 255.
    pub bucket: u8,
    /// The position of the next entry to read: every entry before it was processed.
    pub next_position: u64,
}

/// An exchange an identity opened and checked.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct KeyExchangeRecord {
    /// The wallet identity that opened it, one of its two parties.
    pub owner_id: Identifier,
    /// The exchange as kept.
    pub exchange: StoredKeyExchange,
}

/// A kept exchange's secret, wrapped again under the wallet's current wrapping key because the
/// wrap kept no longer opened (the host's wrapping key was replaced).
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct KeyExchangeRewrap {
    /// The wallet identity that keeps the exchange.
    pub owner_id: Identifier,
    /// The exchange's initiator.
    pub initiator_id: Identifier,
    /// The exchange's id.
    pub exchange_id: [u8; 32],
    /// The secret, wrapped under the current wrapping key.
    pub wrapped_secret: WrappedKeyExchangeSecret,
}

// The id links every use of the exchange, so it is not printed, nor the wrap bound to it
impl std::fmt::Debug for KeyExchangeRewrap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyExchangeRewrap")
            .field("owner_id", &self.owner_id)
            .field("initiator_id", &self.initiator_id)
            .finish_non_exhaustive()
    }
}

/// Key exchange deltas: cursors that moved, exchanges that were opened, and secrets wrapped
/// again. The first two are append-only; the store keeps the furthest cursor per identity and
/// bucket, and the first exchange per owner, initiator and exchange id. A rewrap replaces the
/// kept exchange's wrapped secret, the last one per exchange winning.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct KeyExchangeChangeSet {
    /// Cursors that moved.
    pub cursors: Vec<KeyExchangeCursorEntry>,
    /// Exchanges opened.
    pub exchanges: Vec<KeyExchangeRecord>,
    /// Secrets of kept exchanges wrapped again.
    #[cfg_attr(feature = "serde", serde(default))]
    pub rewrapped: Vec<KeyExchangeRewrap>,
}

impl Merge for KeyExchangeChangeSet {
    fn merge(&mut self, other: Self) {
        for incoming in other.cursors {
            match self.cursors.iter_mut().find(|kept| {
                kept.identity_id == incoming.identity_id && kept.bucket == incoming.bucket
            }) {
                Some(kept) => kept.next_position = kept.next_position.max(incoming.next_position),
                None => self.cursors.push(incoming),
            }
        }
        for incoming in other.exchanges {
            let kept = self.exchanges.iter().any(|kept| {
                kept.owner_id == incoming.owner_id
                    && kept.exchange.initiator_id == incoming.exchange.initiator_id
                    && kept.exchange.exchange_id == incoming.exchange.exchange_id
            });
            if !kept {
                self.exchanges.push(incoming);
            }
        }
        for incoming in other.rewrapped {
            match self.rewrapped.iter_mut().find(|kept| {
                kept.owner_id == incoming.owner_id
                    && kept.initiator_id == incoming.initiator_id
                    && kept.exchange_id == incoming.exchange_id
            }) {
                Some(kept) => *kept = incoming,
                None => self.rewrapped.push(incoming),
            }
        }
    }

    fn is_empty(&self) -> bool {
        self.cursors.is_empty() && self.exchanges.is_empty() && self.rewrapped.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exchange(exchange_id: u8, position: u64) -> StoredKeyExchange {
        StoredKeyExchange {
            exchange_id: [exchange_id; 32],
            initiator_id: Identifier::new([1; 32]),
            recipient_id: Identifier::new([2; 32]),
            initiator_key_id: 3,
            recipient_key_id: 4,
            bucket: 9,
            position,
            block_height: 10,
            block_time_ms: 11,
            wrapped_secret: WrappedKeyExchangeSecret::from_bytes([position as u8; 61]),
        }
    }

    fn rewrap(exchange_id: u8, byte: u8) -> KeyExchangeRewrap {
        KeyExchangeRewrap {
            owner_id: Identifier::new([7; 32]),
            initiator_id: Identifier::new([1; 32]),
            exchange_id: [exchange_id; 32],
            wrapped_secret: WrappedKeyExchangeSecret::from_bytes([byte; 61]),
        }
    }

    /// A merge keeps the furthest cursor per identity and bucket, the first exchange per owner,
    /// initiator and id, and the last rewrap per exchange.
    #[test]
    fn should_keep_the_furthest_cursor_and_the_first_exchange() {
        let identity_id = Identifier::new([7; 32]);
        let cursor = |bucket, next_position| KeyExchangeCursorEntry {
            identity_id,
            bucket,
            next_position,
        };
        let record = |exchange| KeyExchangeRecord {
            owner_id: identity_id,
            exchange,
        };
        let mut merged = KeyExchangeChangeSet {
            cursors: vec![cursor(1, 5), cursor(2, 3)],
            exchanges: vec![record(exchange(1, 0))],
            rewrapped: vec![rewrap(1, 0xA)],
        };
        merged.merge(KeyExchangeChangeSet {
            cursors: vec![cursor(1, 4), cursor(2, 8), cursor(3, 1)],
            exchanges: vec![record(exchange(1, 6)), record(exchange(2, 7))],
            rewrapped: vec![rewrap(1, 0xB), rewrap(2, 0xC)],
        });

        assert_eq!(
            merged.cursors,
            vec![cursor(1, 5), cursor(2, 8), cursor(3, 1)]
        );
        assert_eq!(
            merged.exchanges,
            vec![record(exchange(1, 0)), record(exchange(2, 7))]
        );
        assert_eq!(merged.rewrapped, vec![rewrap(1, 0xB), rewrap(2, 0xC)]);
        assert!(!merged.is_empty());
        assert!(!KeyExchangeChangeSet {
            rewrapped: vec![rewrap(3, 0xD)],
            ..Default::default()
        }
        .is_empty());
        assert!(KeyExchangeChangeSet::default().is_empty());
    }
}
