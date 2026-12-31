//! Persisted deltas of the private key exchanges a wallet's identities are part of
//! ([`KeyExchangeBook`](crate::wallet::identity::KeyExchangeBook)): where each identity's
//! reading of each bucket has got to, the exchanges it opened, and the secrets wrapped again
//! under a new wrapping key; and of what it reads under them: the height its exchanges are
//! read to, each writer's tag key and highest counter opened, a cursor per bucket of each
//! private type read, and the DashPay contact requests opened.
//!
//! Persistence-only on replay: the sync mutates each identity's book directly as it reads, and
//! a load restores the book from what was persisted (the SQLite store's `key_exchange_cursors`
//! and `key_exchanges` tables, read with the identities). The FFI persister has no slot for it
//! yet, so on iOS and Android hosts the book lives as long as the process: a restart reads the
//! buckets again from position 0, which opens the same exchanges again. Nothing is lost, only
//! read twice.

use dpp::prelude::Identifier;

use crate::changeset::Merge;
use crate::wallet::identity::{
    ExchangeWriter, StoredKeyExchange, StoredPrivateContactRequestV2, WrappedKeyExchangeSecret,
};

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

/// The height an identity's exchanges are read to
/// ([`KeyExchangeBook::exchanges_read_to`](crate::wallet::identity::KeyExchangeBook::exchanges_read_to)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct KeyExchangeReadToEntry {
    /// The identity.
    pub identity_id: Identifier,
    /// The height.
    pub height: u64,
}

/// The tag key of one writer of one use of an exchange an identity keeps.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct KeyExchangeTagKeyEntry {
    /// The wallet identity that keeps the exchange.
    pub owner_id: Identifier,
    /// The writer, of which use of which exchange.
    pub writer: ExchangeWriter,
    /// The tag key: recognises the writer's entries, opens none.
    pub tag_key: [u8; 32],
}

// The tag key links the writer's entries, so it is not printed
impl std::fmt::Debug for KeyExchangeTagKeyEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyExchangeTagKeyEntry")
            .field("owner_id", &self.owner_id)
            .field("writer", &self.writer)
            .finish_non_exhaustive()
    }
}

/// The highest counter of one writer an identity opened in one bucket.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct KeyExchangeChannelCounterEntry {
    /// The wallet identity that keeps the exchange.
    pub owner_id: Identifier,
    /// The writer, of which use of which exchange.
    pub writer: ExchangeWriter,
    /// The bucket.
    pub bucket: u8,
    /// The highest counter opened there.
    pub highest_opened: u64,
}

/// One identity's cursor over one bucket of a private type it reads under its exchanges.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ExchangeDocumentCursorEntry {
    /// The identity reading.
    pub owner_id: Identifier,
    /// The contract declaring the private type.
    pub contract_id: Identifier,
    /// The private type.
    pub document_type_name: String,
    /// The bucket of the type's store.
    pub bucket: u16,
    /// The position of the next entry to read: every entry before it was processed.
    pub next_position: u64,
}

/// A DashPay contact request through a key exchange an identity opened.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PrivateContactRequestV2Record {
    /// The wallet identity that opened it.
    pub owner_id: Identifier,
    /// The request as kept.
    pub request: StoredPrivateContactRequestV2,
}

/// Key exchange deltas: cursors that moved, exchanges that were opened, secrets wrapped again,
/// and what was read under the exchanges. Cursors, the read-to height and counters keep their
/// furthest value per key; exchanges, tag keys and requests the first per key; a rewrap
/// replaces the kept exchange's wrapped secret, the last one per exchange winning.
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
    /// Heights the identities' exchanges are read to, moved forward.
    #[cfg_attr(feature = "serde", serde(default))]
    pub exchanges_read_to: Vec<KeyExchangeReadToEntry>,
    /// Tag keys of the writers of the exchanges opened.
    #[cfg_attr(feature = "serde", serde(default))]
    pub tag_keys: Vec<KeyExchangeTagKeyEntry>,
    /// Highest counters opened that moved.
    #[cfg_attr(feature = "serde", serde(default))]
    pub channel_counters: Vec<KeyExchangeChannelCounterEntry>,
    /// Cursors over the private types read under exchanges that moved.
    #[cfg_attr(feature = "serde", serde(default))]
    pub document_cursors: Vec<ExchangeDocumentCursorEntry>,
    /// DashPay contact requests through a key exchange opened.
    #[cfg_attr(feature = "serde", serde(default))]
    pub private_contact_requests_v2: Vec<PrivateContactRequestV2Record>,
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
        for incoming in other.exchanges_read_to {
            match self
                .exchanges_read_to
                .iter_mut()
                .find(|kept| kept.identity_id == incoming.identity_id)
            {
                Some(kept) => kept.height = kept.height.max(incoming.height),
                None => self.exchanges_read_to.push(incoming),
            }
        }
        for incoming in other.tag_keys {
            let kept = self
                .tag_keys
                .iter()
                .any(|kept| kept.owner_id == incoming.owner_id && kept.writer == incoming.writer);
            if !kept {
                self.tag_keys.push(incoming);
            }
        }
        for incoming in other.channel_counters {
            match self.channel_counters.iter_mut().find(|kept| {
                kept.owner_id == incoming.owner_id
                    && kept.writer == incoming.writer
                    && kept.bucket == incoming.bucket
            }) {
                Some(kept) => {
                    kept.highest_opened = kept.highest_opened.max(incoming.highest_opened)
                }
                None => self.channel_counters.push(incoming),
            }
        }
        for incoming in other.document_cursors {
            match self.document_cursors.iter_mut().find(|kept| {
                kept.owner_id == incoming.owner_id
                    && kept.contract_id == incoming.contract_id
                    && kept.document_type_name == incoming.document_type_name
                    && kept.bucket == incoming.bucket
            }) {
                Some(kept) => kept.next_position = kept.next_position.max(incoming.next_position),
                None => self.document_cursors.push(incoming),
            }
        }
        for incoming in other.private_contact_requests_v2 {
            let kept = self.private_contact_requests_v2.iter().any(|kept| {
                kept.owner_id == incoming.owner_id
                    && ((kept.request.bucket == incoming.request.bucket
                        && kept.request.position == incoming.request.position)
                        || kept.request.entry_hash == incoming.request.entry_hash)
            });
            if !kept {
                self.private_contact_requests_v2.push(incoming);
            }
        }
    }

    fn is_empty(&self) -> bool {
        // Named so a field added here is a compile error rather than one `is_empty` ignores
        let Self {
            cursors,
            exchanges,
            rewrapped,
            exchanges_read_to,
            tag_keys,
            channel_counters,
            document_cursors,
            private_contact_requests_v2,
        } = self;
        cursors.is_empty()
            && exchanges.is_empty()
            && rewrapped.is_empty()
            && exchanges_read_to.is_empty()
            && tag_keys.is_empty()
            && channel_counters.is_empty()
            && document_cursors.is_empty()
            && private_contact_requests_v2.is_empty()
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
            ..Default::default()
        };
        merged.merge(KeyExchangeChangeSet {
            cursors: vec![cursor(1, 4), cursor(2, 8), cursor(3, 1)],
            exchanges: vec![record(exchange(1, 6)), record(exchange(2, 7))],
            rewrapped: vec![rewrap(1, 0xB), rewrap(2, 0xC)],
            ..Default::default()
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

    /// A merge keeps the furthest read height, counter and cursor per key, and the first tag
    /// key and request per key.
    #[test]
    fn should_keep_the_furthest_read_progress_and_the_first_tag_key_and_request() {
        use crate::wallet::identity::PrivateContactRequestV2Contents;

        let owner_id = Identifier::new([7; 32]);
        let writer = ExchangeWriter {
            initiator_id: Identifier::new([1; 32]),
            exchange_id: [9; 32],
            contract_id: Identifier::new([3; 32]),
            document_type_name: "privateContactRequestV2".to_string(),
            writer_id: Identifier::new([1; 32]),
        };
        let read =
            |height, tag_byte, highest_opened, next_position, reason: &str| KeyExchangeChangeSet {
                exchanges_read_to: vec![KeyExchangeReadToEntry {
                    identity_id: owner_id,
                    height,
                }],
                tag_keys: vec![KeyExchangeTagKeyEntry {
                    owner_id,
                    writer: writer.clone(),
                    tag_key: [tag_byte; 32],
                }],
                channel_counters: vec![KeyExchangeChannelCounterEntry {
                    owner_id,
                    writer: writer.clone(),
                    bucket: 4,
                    highest_opened,
                }],
                document_cursors: vec![ExchangeDocumentCursorEntry {
                    owner_id,
                    contract_id: writer.contract_id,
                    document_type_name: writer.document_type_name.clone(),
                    bucket: 4,
                    next_position,
                }],
                private_contact_requests_v2: vec![PrivateContactRequestV2Record {
                    owner_id,
                    request: StoredPrivateContactRequestV2 {
                        bucket: 4,
                        position: 0,
                        initiator_id: writer.initiator_id,
                        exchange_id: writer.exchange_id,
                        writer_id: writer.writer_id,
                        counter: 0,
                        block_height: 10,
                        block_time_ms: 11,
                        contents: PrivateContactRequestV2Contents::Rejected(reason.to_string()),
                        entry_hash: [0xE0; 32],
                        entry_salt: [0x5A; 16],
                        payload_hash: [0xF0; 32],
                    },
                }],
                ..Default::default()
            };
        let mut merged = read(70, 0xA, 3, 9, "first");
        merged.merge(read(50, 0xB, 5, 4, "second"));

        assert_eq!(merged.exchanges_read_to[0].height, 70);
        assert_eq!(merged.tag_keys.len(), 1);
        assert_eq!(merged.tag_keys[0].tag_key, [0xA; 32]);
        assert_eq!(merged.channel_counters[0].highest_opened, 5);
        assert_eq!(merged.document_cursors[0].next_position, 9);
        assert_eq!(merged.private_contact_requests_v2.len(), 1);
        assert_eq!(
            merged.private_contact_requests_v2[0].request.contents,
            PrivateContactRequestV2Contents::Rejected("first".to_string())
        );
        assert!(!merged.is_empty());
    }
}
