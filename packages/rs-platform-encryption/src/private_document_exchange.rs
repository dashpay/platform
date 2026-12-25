//! The standard private document envelope, version 2: entries keyed by a key exchange.
//!
//! Two identities that share a key exchange (`key_exchange`) key every private document they
//! write each other with the exchange's use key for the document's contract, type and writer
//! ([`key_exchange_use_key`](crate::key_exchange_use_key)). No key of either identity is used
//! per entry. An entry of `entry_size` bytes is
//!
//! ```text
//! tag (16) | salt (16) | ct (entry_size - 48) | aead_tag (16)
//! ```
//!
//! where, for the entry's `bucket` (0 for a type without buckets), the writer's `counter` in
//! that bucket (a u64, one per entry the writer writes under that use key to that bucket, from
//! 0), a 16-byte `salt`, `H` being SHA-256 and `||` concatenation:
//!
//! ```text
//! tag_key = H("Dash/PrivDoc/v2/tag-key" || use)
//! tag     = H("Dash/PrivDoc/v2/tag" || tag_key || u8(bucket) || u64le(counter))[..16]
//! k       = H("Dash/PrivDoc/v2/key" || use || u8(bucket) || u64le(counter) || salt)
//! aad     = "Dash/PrivDoc/v2" || u8(bucket) || tag || salt
//! ct || aead_tag = ChaCha20-Poly1305(k, nonce 0, aad, plaintext)
//! plaintext (entry_size - 48) = version (1) = 2 | payload length (u16le) | payload | zero padding
//! ```
//!
//! The use key binds the exchange, the contract, the type and the writer; the bucket and the
//! counter are bound through the tag and the key; the AEAD covers the clear tag, salt and
//! bucket and the whole plaintext. So an entry copied to another bucket, type, contract or
//! exchange does not open. Each bucket is a sequence of its own: a reader reads a type's
//! buckets one at a time, in any order, and the tags of one writer's entries in two buckets
//! have nothing in common.
//! A byte-identical copy appended again to the same bucket does open: telling it apart is the
//! reader's (`dash_sdk::platform::private_document_exchange`), which ignores an entry it has
//! opened before.
//!
//! The tag key recognises entries and opens none ([`private_document_exchange_tag_key`]).
//! Whoever holds it can tell which entries are that writer's under that use key, and compute
//! the tags of its later ones, but cannot open them, cannot write one that opens, and cannot
//! derive the use key or the exchange's secret from it (SHA-256 is one-way). So a reader keeps
//! tag keys with its ordinary data, scans with them, and takes the exchange's secret only for
//! an entry whose tag matches.
//!
//! The reader recognises an entry by its tag: it computes the tags of the counters it expects
//! from each writer ([`PRIVATE_DOCUMENT_EXCHANGE_LOOKAHEAD`] ahead of the highest counter it
//! has opened, [`PRIVATE_DOCUMENT_EXCHANGE_TRAILING`] at and below it, in each bucket it
//! follows) and opens only an entry whose first 16 bytes are one of them, with no trial
//! decryption. An entry of version 1 of the envelope has no tag. The two versions can share a
//! store and neither has an explicit version marker in clear, but their formats are not
//! guaranteed to be indistinguishable to an observer.
//!
//! The salt makes each key used once with the zero nonce, even when two devices of one writer
//! use one counter. It is 16 fresh random bytes, or what the type's own rule computes. Such a rule
//! must take the exchange, the bucket, the counter and the payload under a secret of the writer's,
//! so that two payloads at one counter never share a salt: DashPay's does for its contact requests
//! ([`ContactRequestV2Keys::entry_salt`](crate::ContactRequestV2Keys::entry_salt)).
//! With two devices at one counter, the two entries carry the same clear tag, which shows anyone
//! that they belong together; nothing in either links them to an identity or to other entries.
//! Writers avoid it by reading the bucket they write to, to the current height, before writing
//! and taking the highest counter seen there plus one.
//!
//! There is no forward secrecy: whoever learns the exchange's secret reads every document keyed
//! by it, past and future, of every contract. A new exchange is the remedy; when to write one is
//! the wallet's policy.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// The version byte of an exchange-keyed entry's plaintext.
pub const PRIVATE_DOCUMENT_EXCHANGE_VERSION: u8 = 2;

/// The bytes of an entry's clear tag.
pub const PRIVATE_DOCUMENT_EXCHANGE_TAG_LEN: usize = 16;

/// The bytes of an entry's clear salt.
pub const PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN: usize = 16;

const AEAD_TAG_LEN: usize = 16;
const VERSION_LEN: usize = 1;
const PAYLOAD_LENGTH_LEN: usize = 2;
const CLEAR_LEN: usize = PRIVATE_DOCUMENT_EXCHANGE_TAG_LEN + PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN;

/// The bytes of an entry that are not payload: the tag, the salt, the AEAD tag, the version and
/// the payload length. An entry of `entry_size` bytes holds a payload of up to
/// `entry_size - PRIVATE_DOCUMENT_EXCHANGE_OVERHEAD_LEN` bytes.
pub const PRIVATE_DOCUMENT_EXCHANGE_OVERHEAD_LEN: usize =
    CLEAR_LEN + AEAD_TAG_LEN + VERSION_LEN + PAYLOAD_LENGTH_LEN;

/// The largest entry sealed: one whose payload capacity is the most a two-byte payload length
/// states (65,535 bytes). An entry larger than that could not be filled, and a private type's
/// entries are far smaller (`max_private_document_entry_size`).
pub const PRIVATE_DOCUMENT_EXCHANGE_MAX_ENTRY_LEN: usize =
    PRIVATE_DOCUMENT_EXCHANGE_OVERHEAD_LEN + u16::MAX as usize;

/// How many counters past the highest one a reader has opened from a writer it expects, the
/// next one included, under one use key in one bucket. Part of the interoperable convention: a
/// writer that
/// takes the highest counter it has seen plus one is always inside it, and an entry further
/// ahead is not recognised until the reader opens one closer. Before the reader has opened any
/// entry of the writer, it expects counters 0 to `PRIVATE_DOCUMENT_EXCHANGE_LOOKAHEAD - 1`.
pub const PRIVATE_DOCUMENT_EXCHANGE_LOOKAHEAD: u64 = 32;

/// How many counters up to and including the highest one a reader has opened from a writer it
/// still expects: an entry of a counter it has already opened (another device's, under the same
/// counter) or skipped (one indexed late) is still recognised. An entry further behind is not.
pub const PRIVATE_DOCUMENT_EXCHANGE_TRAILING: u64 = 32;

const DOMAIN_TAG_KEY: &[u8] = b"Dash/PrivDoc/v2/tag-key";
const DOMAIN_TAG: &[u8] = b"Dash/PrivDoc/v2/tag";
const DOMAIN_KEY: &[u8] = b"Dash/PrivDoc/v2/key";
const DOMAIN_AAD: &[u8] = b"Dash/PrivDoc/v2";

/// Why an exchange-keyed entry was not sealed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PrivateDocumentExchangeError {
    /// An entry of `entry_size` bytes is not one this envelope seals: smaller than its overhead
    /// or larger than [`PRIVATE_DOCUMENT_EXCHANGE_MAX_ENTRY_LEN`].
    #[error("an entry of {entry_size} bytes is not sealed: entries take {min} to {max} bytes")]
    UnsupportedEntrySize {
        /// The entry's bytes.
        entry_size: usize,
        /// The fewest bytes of an entry: the overhead.
        min: usize,
        /// The most bytes of an entry.
        max: usize,
    },
    /// The payload does not fit an entry of `entry_size` bytes.
    #[error(
        "a payload of {payload_len} bytes does not fit an entry of {entry_size} bytes, which \
         holds {capacity}"
    )]
    PayloadTooLarge {
        /// The payload's bytes.
        payload_len: usize,
        /// The entry's bytes.
        entry_size: usize,
        /// The most payload bytes such an entry holds.
        capacity: usize,
    },
    /// The AEAD refused to encrypt. It refuses only messages longer than 2^38 bytes, far past
    /// any entry, so this is not expected.
    #[error("the entry's encryption failed")]
    Encryption,
}

fn hash(parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part);
    }
    hasher.finalize().into()
}

/// The tag key of `use_key`: what recognises the entries written under the use key, without
/// opening any. It cannot open an entry or give back the use key, so a reader may keep it with
/// its ordinary data.
pub fn private_document_exchange_tag_key(use_key: &[u8; 32]) -> [u8; 32] {
    hash(&[DOMAIN_TAG_KEY, use_key])
}

/// The clear tag of the entry a writer writes, under the use key whose tag key is `tag_key`
/// ([`private_document_exchange_tag_key`]), to `bucket` (0 for a type without buckets) at its
/// `counter` in that bucket.
pub fn private_document_exchange_tag(
    tag_key: &[u8; 32],
    bucket: u8,
    counter: u64,
) -> [u8; PRIVATE_DOCUMENT_EXCHANGE_TAG_LEN] {
    let digest = hash(&[DOMAIN_TAG, tag_key, &[bucket], &counter.to_le_bytes()]);
    let mut tag = [0u8; PRIVATE_DOCUMENT_EXCHANGE_TAG_LEN];
    tag.copy_from_slice(&digest[..PRIVATE_DOCUMENT_EXCHANGE_TAG_LEN]);
    tag
}

/// The clear tag `entry` starts with, `None` for an entry too short to be one of version 2.
pub fn private_document_exchange_entry_tag(
    entry: &[u8],
) -> Option<[u8; PRIVATE_DOCUMENT_EXCHANGE_TAG_LEN]> {
    if entry.len() < PRIVATE_DOCUMENT_EXCHANGE_OVERHEAD_LEN {
        return None;
    }
    entry[..PRIVATE_DOCUMENT_EXCHANGE_TAG_LEN].try_into().ok()
}

/// The clear salt of `entry`, which follows its tag, `None` for an entry too short to be one of
/// version 2. Anyone can read it: it says nothing by itself of who wrote the entry.
pub fn private_document_exchange_entry_salt(
    entry: &[u8],
) -> Option<[u8; PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN]> {
    if entry.len() < PRIVATE_DOCUMENT_EXCHANGE_OVERHEAD_LEN {
        return None;
    }
    entry[PRIVATE_DOCUMENT_EXCHANGE_TAG_LEN..CLEAR_LEN]
        .try_into()
        .ok()
}

fn entry_key(
    use_key: &[u8; 32],
    bucket: u8,
    counter: u64,
    salt: &[u8; PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN],
) -> Zeroizing<[u8; 32]> {
    Zeroizing::new(hash(&[
        DOMAIN_KEY,
        use_key,
        &[bucket],
        &counter.to_le_bytes(),
        salt,
    ]))
}

fn associated_data(bucket: u8, clear: &[u8]) -> Vec<u8> {
    let mut aad = Vec::with_capacity(DOMAIN_AAD.len() + 1 + clear.len());
    aad.extend_from_slice(DOMAIN_AAD);
    aad.push(bucket);
    aad.extend_from_slice(clear);
    aad
}

/// Seals `payload` into one entry of `entry_size` bytes, written under `use_key` to the
/// store's `bucket` (0 for a type without buckets) at the writer's `counter` in that bucket.
/// `salt` must be 16 fresh random bytes for every entry, a retry included, unless the type has a
/// rule that computes it (the module docs say what such a rule must hold).
pub fn seal_private_document_exchange_entry(
    use_key: &[u8; 32],
    counter: u64,
    salt: &[u8; PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN],
    bucket: u8,
    entry_size: usize,
    payload: &[u8],
) -> Result<Vec<u8>, PrivateDocumentExchangeError> {
    if !(PRIVATE_DOCUMENT_EXCHANGE_OVERHEAD_LEN..=PRIVATE_DOCUMENT_EXCHANGE_MAX_ENTRY_LEN)
        .contains(&entry_size)
    {
        return Err(PrivateDocumentExchangeError::UnsupportedEntrySize {
            entry_size,
            min: PRIVATE_DOCUMENT_EXCHANGE_OVERHEAD_LEN,
            max: PRIVATE_DOCUMENT_EXCHANGE_MAX_ENTRY_LEN,
        });
    }
    // At most u16::MAX, by the bound above
    let capacity = entry_size - PRIVATE_DOCUMENT_EXCHANGE_OVERHEAD_LEN;
    let Ok(payload_len) = u16::try_from(payload.len()) else {
        return Err(PrivateDocumentExchangeError::PayloadTooLarge {
            payload_len: payload.len(),
            entry_size,
            capacity,
        });
    };
    if payload.len() > capacity {
        return Err(PrivateDocumentExchangeError::PayloadTooLarge {
            payload_len: payload.len(),
            entry_size,
            capacity,
        });
    }
    let mut entry = Vec::with_capacity(entry_size);
    entry.extend_from_slice(&private_document_exchange_tag(
        &private_document_exchange_tag_key(use_key),
        bucket,
        counter,
    ));
    entry.extend_from_slice(salt);

    let mut plaintext = Zeroizing::new(vec![0u8; entry_size - CLEAR_LEN - AEAD_TAG_LEN]);
    plaintext[0] = PRIVATE_DOCUMENT_EXCHANGE_VERSION;
    plaintext[VERSION_LEN..VERSION_LEN + PAYLOAD_LENGTH_LEN]
        .copy_from_slice(&payload_len.to_le_bytes());
    let payload_at = VERSION_LEN + PAYLOAD_LENGTH_LEN;
    plaintext[payload_at..payload_at + payload.len()].copy_from_slice(payload);

    let key = entry_key(use_key, bucket, counter, salt);
    let aad = associated_data(bucket, &entry);
    let sealed = ChaCha20Poly1305::new(Key::from_slice(key.as_slice()))
        .encrypt(
            Nonce::from_slice(&[0u8; 12]),
            Payload {
                msg: plaintext.as_slice(),
                aad: &aad,
            },
        )
        .map_err(|_| PrivateDocumentExchangeError::Encryption)?;
    entry.extend_from_slice(&sealed);
    Ok(entry)
}

/// The payload of `entry`, read from the store's `bucket` (0 for a type without buckets), when
/// it was written under `use_key` to that bucket at `counter`: its tag is that counter's in
/// that bucket, it authenticates, its
/// version is 2, its payload length fits and its padding is zero. `None` otherwise: the entry
/// is not that writer's at that counter, or was tampered with, and is passed over. Wiped on drop.
pub fn open_private_document_exchange_entry(
    use_key: &[u8; 32],
    counter: u64,
    bucket: u8,
    entry: &[u8],
) -> Option<Zeroizing<Vec<u8>>> {
    let tag = private_document_exchange_entry_tag(entry)?;
    if tag
        != private_document_exchange_tag(
            &private_document_exchange_tag_key(use_key),
            bucket,
            counter,
        )
    {
        return None;
    }
    let salt = private_document_exchange_entry_salt(entry)?;
    let key = entry_key(use_key, bucket, counter, &salt);
    let aad = associated_data(bucket, &entry[..CLEAR_LEN]);
    let plaintext = Zeroizing::new(
        ChaCha20Poly1305::new(Key::from_slice(key.as_slice()))
            .decrypt(
                Nonce::from_slice(&[0u8; 12]),
                Payload {
                    msg: &entry[CLEAR_LEN..],
                    aad: &aad,
                },
            )
            .ok()?,
    );
    if plaintext.first() != Some(&PRIVATE_DOCUMENT_EXCHANGE_VERSION) {
        return None;
    }
    let payload_at = VERSION_LEN + PAYLOAD_LENGTH_LEN;
    let length = u16::from_le_bytes(plaintext[VERSION_LEN..payload_at].try_into().ok()?);
    let payload_end = payload_at.checked_add(usize::from(length))?;
    if payload_end > plaintext.len() || plaintext[payload_end..].iter().any(|byte| *byte != 0) {
        return None;
    }
    Some(Zeroizing::new(plaintext[payload_at..payload_end].to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{key_exchange_id, key_exchange_use_key};

    const SHARED_SECRET: [u8; 32] = [0x11; 32];
    const CONTRACT: [u8; 32] = [0x77; 32];
    const WRITER: [u8; 32] = [0x22; 32];
    const SALT: [u8; 16] = [0x33; 16];

    fn use_key(document_type_name: &str) -> [u8; 32] {
        key_exchange_use_key(
            &SHARED_SECRET,
            &key_exchange_id(&SHARED_SECRET),
            &CONTRACT,
            document_type_name,
            &WRITER,
        )
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// The layout's figures: 51 bytes of overhead, the tag first, the salt after it.
    #[test]
    fn should_lay_an_entry_out_as_tag_salt_and_sealed_plaintext() {
        assert_eq!(PRIVATE_DOCUMENT_EXCHANGE_OVERHEAD_LEN, 51);
        let key = use_key("note");
        let entry =
            seal_private_document_exchange_entry(&key, 3, &SALT, 0, 128, b"hello").expect("sealed");
        assert_eq!(entry.len(), 128);
        let tag_key = private_document_exchange_tag_key(&key);
        assert_ne!(tag_key, key);
        assert_eq!(entry[..16], private_document_exchange_tag(&tag_key, 0, 3));
        assert_eq!(entry[16..32], SALT);
        assert_eq!(
            private_document_exchange_entry_tag(&entry),
            Some(private_document_exchange_tag(&tag_key, 0, 3))
        );
        assert_eq!(private_document_exchange_entry_salt(&entry), Some(SALT));
        assert_eq!(private_document_exchange_entry_salt(&entry[..50]), None);
        // Each bucket is a sequence of its own: one counter's tags in two buckets differ
        assert_ne!(
            private_document_exchange_tag(&tag_key, 0, 3),
            private_document_exchange_tag(&tag_key, 1, 3)
        );
        assert_eq!(
            open_private_document_exchange_entry(&key, 3, 0, &entry)
                .map(|payload| payload.to_vec())
                .as_deref(),
            Some(b"hello".as_slice())
        );
    }

    /// An entry opens only under its own use key, counter and bucket: another writer, type,
    /// counter or bucket gives nothing, and so does a changed byte anywhere in it.
    #[test]
    fn should_open_an_entry_only_where_it_was_written() {
        let key = use_key("note");
        let entry =
            seal_private_document_exchange_entry(&key, 3, &SALT, 4, 128, b"hello").expect("sealed");
        assert!(open_private_document_exchange_entry(&key, 3, 4, &entry).is_some());
        assert!(open_private_document_exchange_entry(&key, 3, 5, &entry).is_none());
        assert!(open_private_document_exchange_entry(&key, 2, 4, &entry).is_none());
        assert!(open_private_document_exchange_entry(&use_key("other"), 3, 4, &entry).is_none());
        let other_writer = key_exchange_use_key(
            &SHARED_SECRET,
            &key_exchange_id(&SHARED_SECRET),
            &CONTRACT,
            "note",
            &[0x23; 32],
        );
        assert!(open_private_document_exchange_entry(&other_writer, 3, 4, &entry).is_none());
        for at in [0, 16, 32, 64, 127] {
            let mut changed = entry.clone();
            changed[at] ^= 1;
            assert!(
                open_private_document_exchange_entry(&key, 3, 4, &changed).is_none(),
                "byte {at}"
            );
        }
        assert!(open_private_document_exchange_entry(&key, 3, 4, &entry[..127]).is_none());
        assert!(open_private_document_exchange_entry(&key, 3, 4, &entry[..50]).is_none());
    }

    /// Two entries under one counter with different salts carry one tag and both open, each
    /// under its own key: the salt keeps a key from being used twice with the zero nonce.
    #[test]
    fn should_key_two_entries_of_one_counter_apart_by_their_salts() {
        let key = use_key("note");
        let first =
            seal_private_document_exchange_entry(&key, 7, &SALT, 0, 96, b"one").expect("sealed");
        let second = seal_private_document_exchange_entry(&key, 7, &[0x34; 16], 0, 96, b"two")
            .expect("sealed");
        assert_eq!(first[..16], second[..16]);
        assert_ne!(first[32..], second[32..]);
        assert_eq!(
            open_private_document_exchange_entry(&key, 7, 0, &first)
                .map(|payload| payload.to_vec())
                .as_deref(),
            Some(b"one".as_slice())
        );
        assert_eq!(
            open_private_document_exchange_entry(&key, 7, 0, &second)
                .map(|payload| payload.to_vec())
                .as_deref(),
            Some(b"two".as_slice())
        );
    }

    /// A payload fills an entry up to the overhead and no further. An entry smaller than the
    /// overhead, or larger than a two-byte payload length can fill, is not sealed at all.
    #[test]
    fn should_refuse_a_payload_the_entry_does_not_hold() {
        let key = use_key("note");
        let full = vec![5u8; 96 - PRIVATE_DOCUMENT_EXCHANGE_OVERHEAD_LEN];
        let entry = seal_private_document_exchange_entry(&key, 0, &SALT, 0, 96, &full)
            .expect("a full payload fits");
        assert_eq!(
            open_private_document_exchange_entry(&key, 0, 0, &entry)
                .map(|payload| payload.to_vec())
                .as_deref(),
            Some(full.as_slice())
        );
        assert_eq!(
            seal_private_document_exchange_entry(&key, 0, &SALT, 0, 96, &[5u8; 46]),
            Err(PrivateDocumentExchangeError::PayloadTooLarge {
                payload_len: 46,
                entry_size: 96,
                capacity: 45,
            })
        );
        for entry_size in [50, PRIVATE_DOCUMENT_EXCHANGE_MAX_ENTRY_LEN + 1, usize::MAX] {
            assert_eq!(
                seal_private_document_exchange_entry(&key, 0, &SALT, 0, entry_size, b""),
                Err(PrivateDocumentExchangeError::UnsupportedEntrySize {
                    entry_size,
                    min: 51,
                    max: 65_586,
                })
            );
        }
        let largest = seal_private_document_exchange_entry(
            &key,
            0,
            &SALT,
            0,
            PRIVATE_DOCUMENT_EXCHANGE_MAX_ENTRY_LEN,
            &[5u8; u16::MAX as usize],
        )
        .expect("the largest entry, full");
        assert_eq!(
            open_private_document_exchange_entry(&key, 0, 0, &largest).map(|payload| payload.len()),
            Some(usize::from(u16::MAX))
        );
        let empty =
            seal_private_document_exchange_entry(&key, 0, &SALT, 0, 51, b"").expect("no payload");
        assert_eq!(
            open_private_document_exchange_entry(&key, 0, 0, &empty)
                .map(|payload| payload.to_vec())
                .as_deref(),
            Some(b"".as_slice())
        );
    }

    /// The interoperable vectors: a type without buckets (bucket 0) and a bucketed one, with the
    /// use key, the tag key, the tag and the SHA-256 of the whole entry.
    /// `docs/protocol/key-exchange.md` states the same figures.
    #[test]
    fn should_reproduce_the_documented_vectors() {
        let unbucketed = use_key("note");
        let entry = seal_private_document_exchange_entry(&unbucketed, 0, &SALT, 0, 128, b"hello")
            .expect("sealed");
        let bucketed = use_key("mail");
        let bucketed_entry =
            seal_private_document_exchange_entry(&bucketed, 5, &[0x44; 16], 108, 384, &[0x55; 290])
                .expect("sealed");
        let unbucketed_tag_key = private_document_exchange_tag_key(&unbucketed);
        let bucketed_tag_key = private_document_exchange_tag_key(&bucketed);
        let figures = [
            hex(&unbucketed),
            hex(&unbucketed_tag_key),
            hex(&private_document_exchange_tag(&unbucketed_tag_key, 0, 0)),
            hex(&Sha256::digest(&entry)),
            hex(&bucketed),
            hex(&bucketed_tag_key),
            hex(&private_document_exchange_tag(&bucketed_tag_key, 108, 5)),
            hex(&Sha256::digest(&bucketed_entry)),
        ];
        assert_eq!(figures, VECTORS, "{figures:#?}");
    }

    /// The use keys, the tag keys, the tags, and the SHA-256 of each entry, which pins the
    /// AEAD's output.
    const VECTORS: [&str; 8] = [
        "1d116486e5d802e911b7ede2b2cfc627ccfd6d22e5f72d0873c72b559bb2c232",
        "097f8c3d0a9979fd268826d338e8a0debe7165b889826f57652ff134a3860475",
        "645db5e075530067d4f8d9f545082b27",
        "3b2c083d409f20cf1a41ee4df91ef3daf9303d2ea57ac8d499a233d0e5e18cc0",
        "93c71336d62caa428941dc4228b4d5883f5c094d4c7f3189e016cfe4fec8158e",
        "d14d5668b0845842ddbaeb2e711017d6d06442a828910ead062d1938a0c64fec",
        "744054a5685f964461535b221eee08ad",
        "e8cb6cd233f1c2e2926cb26e73a679279f5f5b8bf66f542e574fcb8459d7ff91",
    ];
}
