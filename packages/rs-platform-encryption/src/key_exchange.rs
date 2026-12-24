//! The private key exchange entry, format version 1, and what two identities build on it.
//!
//! A key exchange is an entry of the private `keyExchange` type of the key exchange system
//! contract (protocol version 16): 1,371 bytes in one of its 256 stores, its buckets, that
//! Platform never reads. One identity, the initiator, writes it to another, the recipient. The
//! initiator encapsulates to the recipient's `ML_KEM_768_ECDH_P384` identity key, which gives a
//! 1,137-byte ciphertext and a 32-byte shared secret `ss`; the recipient decapsulates the
//! ciphertext to the same secret. The entry carries the ciphertext, `ss` sealed to the
//! initiator, and a body sealed under `ss` that names both parties and holds the initiator's
//! `ECDSA_P384` signature. The exchange's id is derived from `ss`
//! ([`key_exchange_id`]) and stored nowhere: either party computes it once it has `ss`.
//!
//! The secret is post-quantum: it comes from the hybrid encapsulation. The signature, which
//! says who wrote the entry, is classical, and 96 bytes where a post-quantum one takes 3,309
//! or more. A signature cannot be forged into the past: an entry carries the time of the block
//! that appended it, which its writer does not choose, so an entry appended while P-384 holds
//! stays proved for good. A post-quantum signature takes a later format version.
//!
//! This module holds the bytes around the encapsulation and the signature, and neither
//! operation: both come from `dashcore-crypto` through `dpp::util` (`ml_kem_768_ecdh_p384`,
//! `ecdsa_p384`), and the caller hands their results in.
//!
//! An entry is (`H` is SHA-256, `||` concatenation, every key 32 bytes):
//!
//! ```text
//! offset  length  field
//! 0       1       format version, 1, in clear
//! 1       1,137   kem_ciphertext, in clear
//! 1,138   48      recovery = ChaCha20-Poly1305(rk, nonce 0, aad entry[0..1,138], ss)
//! 1,186   185     body     = ChaCha20-Poly1305(ek, nonce 0, aad entry[0..1,186], plaintext)
//! ```
//!
//! with
//!
//! ```text
//! rk = H("Dash/KeyExchange/v1/recovery" || recovery secret || version || kem_ciphertext)
//! ek = H("Dash/KeyExchange/v1/entry" || ss || version)
//! ```
//!
//! The recovery secret is 32 bytes a wallet derives from its seed by hardened derivation and
//! publishes nothing of; the initiator opens `recovery` with it alone, without knowing the
//! recipient. The plaintext of the body, 169 bytes, is
//!
//! ```text
//! offset  length  field
//! 0       32      initiator identity id
//! 32      32      recipient identity id
//! 64      4       initiator key id, u32 little endian (its ECDSA_P384 key)
//! 68      4       recipient key id, u32 little endian (its ML_KEM_768_ECDH_P384 key)
//! 72      1       bucket
//! 73      96      signature over m
//! ```
//!
//! The exchange's id is not in the entry. Both parties derive it from the secret:
//!
//! ```text
//! exchangeId = H("Dash/KeyExchange/v1/id" || ss)
//! ```
//!
//! A fresh encapsulation gives a fresh `ss`, so no two exchanges share an id: two entries with
//! the same id share their secret, and so are one exchange. The initiator signs, as an
//! identity key signs data,
//!
//! ```text
//! m = H("Dash/KeyExchange/v1/sign" || version || contract id || u32le(len(type)) || type
//!       || bucket || exchangeId || initiator id || recipient id || u32le(initiator key id)
//!       || u32le(recipient key id) || H(kem_ciphertext) || H(recovery))
//! ```
//!
//! The version is in clear so a reader knows how to parse an entry of a later layout, and is
//! bound twice: as associated data of both seals and inside `m`. `m` also holds the derived
//! `exchangeId`, so the signature commits to the secret and not only to the ciphertext. A zero
//! nonce is safe because
//! each key seals once: `ek` follows from `ss` and `rk` from `kem_ciphertext`, which a fresh
//! encapsulation makes unique, so the encapsulation randomness must be fresh for every entry
//! built, a retry included.
//!
//! Where an entry goes is a convention of the clients, which the chain does not check. The
//! initiator writes it at the intersection of its private row and the recipient's public
//! column:
//!
//! ```text
//! row    = H("Dash/KeyExchange/v1/row" || recovery secret || initiator id)[0] >> 4
//! column = H("Dash/KeyExchange/v1/column" || recipient id)[0] >> 4
//! bucket = (row << 4) | column
//! ```
//!
//! Every use of `ss` has a key of its own. A use is a document type of some contract, written
//! by one of the two parties:
//!
//! ```text
//! key = H("Dash/KeyExchange/v1/use" || ss || exchangeId || contract id
//!         || u32le(len(document type)) || document type || writer id)
//! ```
//!
//! So one exchange serves both directions and any number of applications, and no two of them
//! share a key. Both parties can compute every key, so a document keyed by one does not prove
//! which of the two wrote it. `exchangeId` stays inside the ciphertext of whatever uses it:
//! published, it would link the uses of one exchange.
//!
//! These are client conventions, new compositions of standard parts, and have not been
//! reviewed by a cryptographer.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// The format version this module writes and reads: the first byte of an entry, in clear.
pub const KEY_EXCHANGE_FORMAT_VERSION: u8 = 1;

/// The size of an entry, as the `keyExchange` type declares it (`entrySize`): the sum of its
/// fields, each of one length, with no padding.
pub const KEY_EXCHANGE_ENTRY_LEN: usize = 1371;

/// The size of the ciphertext of an `ML_KEM_768_ECDH_P384` encapsulation.
pub const KEY_EXCHANGE_KEM_CIPHERTEXT_LEN: usize = 1137;

/// The size of the secret an exchange establishes.
pub const KEY_EXCHANGE_SHARED_SECRET_LEN: usize = 32;

/// The size of an `ECDSA_P384` signature (`r || s`, 48 bytes each), the only kind an entry
/// carries.
pub const KEY_EXCHANGE_SIGNATURE_LEN: usize = 96;

/// The number of buckets of the `keyExchange` type.
pub const KEY_EXCHANGE_BUCKETS: usize = 256;

const VERSION_LEN: usize = 1;
const TAG_LEN: usize = 16;
const ID_LEN: usize = 32;

/// The size of the sealed copy of `ss` its initiator opens.
pub const KEY_EXCHANGE_RECOVERY_LEN: usize = KEY_EXCHANGE_SHARED_SECRET_LEN + TAG_LEN;

const KEM_CIPHERTEXT_OFFSET: usize = VERSION_LEN;
const RECOVERY_OFFSET: usize = KEM_CIPHERTEXT_OFFSET + KEY_EXCHANGE_KEM_CIPHERTEXT_LEN;
const BODY_OFFSET: usize = RECOVERY_OFFSET + KEY_EXCHANGE_RECOVERY_LEN;
const BODY_CIPHERTEXT_LEN: usize = KEY_EXCHANGE_ENTRY_LEN - BODY_OFFSET;
const BODY_PLAINTEXT_LEN: usize = BODY_CIPHERTEXT_LEN - TAG_LEN;

const INITIATOR_ID_AT: usize = 0;
const RECIPIENT_ID_AT: usize = INITIATOR_ID_AT + ID_LEN;
const INITIATOR_KEY_ID_AT: usize = RECIPIENT_ID_AT + ID_LEN;
const RECIPIENT_KEY_ID_AT: usize = INITIATOR_KEY_ID_AT + 4;
const BUCKET_AT: usize = RECIPIENT_KEY_ID_AT + 4;
const SIGNATURE_AT: usize = BUCKET_AT + 1;
const SIGNATURE_END: usize = SIGNATURE_AT + KEY_EXCHANGE_SIGNATURE_LEN;

const _: () = assert!(RECOVERY_OFFSET == 1138);
const _: () = assert!(BODY_OFFSET == 1186);
const _: () = assert!(BODY_CIPHERTEXT_LEN == 185);
const _: () = assert!(BODY_PLAINTEXT_LEN == 169);
const _: () = assert!(SIGNATURE_AT == 73);
// The signature is the body's last field: an entry has no padding
const _: () = assert!(SIGNATURE_END == BODY_PLAINTEXT_LEN);

const DOMAIN_ID: &[u8] = b"Dash/KeyExchange/v1/id";
const DOMAIN_RECOVERY: &[u8] = b"Dash/KeyExchange/v1/recovery";
const DOMAIN_ENTRY: &[u8] = b"Dash/KeyExchange/v1/entry";
const DOMAIN_SIGN: &[u8] = b"Dash/KeyExchange/v1/sign";
const DOMAIN_ROW: &[u8] = b"Dash/KeyExchange/v1/row";
const DOMAIN_COLUMN: &[u8] = b"Dash/KeyExchange/v1/column";
const DOMAIN_USE: &[u8] = b"Dash/KeyExchange/v1/use";

/// Why an entry could not be read as a key exchange of this format, or not opened.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum KeyExchangeEnvelopeError {
    #[error("a key exchange entry is {KEY_EXCHANGE_ENTRY_LEN} bytes, not {0}")]
    EntryLength(usize),

    #[error("a key exchange entry of format version {0} is not one this build reads")]
    UnknownFormatVersion(u8),

    #[error("the sealed copy of the secret does not open with this recovery secret")]
    RecoveryDoesNotOpen,

    #[error("the body does not open with this secret")]
    BodyDoesNotOpen,
}

/// What the body of an entry names, besides the signature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyExchangeHeader {
    /// The identity that wrote the entry.
    pub initiator_id: [u8; ID_LEN],
    /// The identity the entry is for.
    pub recipient_id: [u8; ID_LEN],
    /// The initiator's `ECDSA_P384` key that signs.
    pub initiator_key_id: u32,
    /// The recipient's `ML_KEM_768_ECDH_P384` key the ciphertext is for.
    pub recipient_key_id: u32,
    /// The bucket the entry is written to.
    pub bucket: u8,
}

/// The body of an opened entry: what it names, the exchange's id derived from the secret that
/// opened it ([`key_exchange_id`]), and the initiator's signature.
#[derive(Clone, PartialEq, Eq)]
pub struct OpenedKeyExchangeBody {
    pub header: KeyExchangeHeader,
    pub exchange_id: [u8; ID_LEN],
    pub signature: Box<[u8; KEY_EXCHANGE_SIGNATURE_LEN]>,
}

impl std::fmt::Debug for OpenedKeyExchangeBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The id links every use of the exchange, so it is not printed
        f.debug_struct("OpenedKeyExchangeBody")
            .field("header", &self.header)
            .finish_non_exhaustive()
    }
}

/// The parts of an entry that are in clear.
#[derive(Clone, Copy, Debug)]
pub struct KeyExchangeEntryParts<'a> {
    pub kem_ciphertext: &'a [u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
    pub recovery: &'a [u8; KEY_EXCHANGE_RECOVERY_LEN],
}

fn hash(parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part);
    }
    hasher.finalize().into()
}

fn seal(key: &[u8; 32], associated_data: &[u8], plaintext: &[u8]) -> Vec<u8> {
    ChaCha20Poly1305::new(Key::from_slice(key))
        .encrypt(
            Nonce::from_slice(&[0u8; 12]),
            Payload {
                msg: plaintext,
                aad: associated_data,
            },
        )
        // ChaCha20-Poly1305 fails only on a message longer than 2^38 bytes
        .expect("a key exchange seal is far below the AEAD's message limit")
}

fn open(key: &[u8; 32], associated_data: &[u8], ciphertext: &[u8]) -> Option<Vec<u8>> {
    ChaCha20Poly1305::new(Key::from_slice(key))
        .decrypt(
            Nonce::from_slice(&[0u8; 12]),
            Payload {
                msg: ciphertext,
                aad: associated_data,
            },
        )
        .ok()
}

/// The id of the exchange whose secret is `shared_secret`: `H("Dash/KeyExchange/v1/id" || ss)`.
/// Not stored in the entry; each party derives it once it has the secret, so two entries share
/// one only when they share the secret.
pub fn key_exchange_id(shared_secret: &[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]) -> [u8; ID_LEN] {
    hash(&[DOMAIN_ID, shared_secret])
}

/// The key of the sealed copy of `ss` in an entry, for its initiator: from the initiator's
/// recovery secret and the entry's ciphertext.
fn recovery_key(
    recovery_secret: &[u8; 32],
    kem_ciphertext: &[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
) -> [u8; 32] {
    hash(&[
        DOMAIN_RECOVERY,
        recovery_secret,
        &[KEY_EXCHANGE_FORMAT_VERSION],
        kem_ciphertext,
    ])
}

/// The key of an entry's body: from the secret it establishes.
fn entry_key(shared_secret: &[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]) -> [u8; 32] {
    hash(&[DOMAIN_ENTRY, shared_secret, &[KEY_EXCHANGE_FORMAT_VERSION]])
}

/// The clear prefix of an entry up to `end`, as its seals take it for associated data.
fn clear_prefix(
    kem_ciphertext: &[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
    recovery: Option<&[u8; KEY_EXCHANGE_RECOVERY_LEN]>,
) -> Vec<u8> {
    let mut prefix = Vec::with_capacity(BODY_OFFSET);
    prefix.push(KEY_EXCHANGE_FORMAT_VERSION);
    prefix.extend_from_slice(kem_ciphertext);
    if let Some(recovery) = recovery {
        prefix.extend_from_slice(recovery);
    }
    prefix
}

/// The sealed copy of `shared_secret` an entry carries for its initiator, who opens it with
/// `recovery_secret` alone ([`open_key_exchange_recovery`]).
pub fn key_exchange_recovery(
    recovery_secret: &[u8; 32],
    kem_ciphertext: &[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
    shared_secret: &[u8; KEY_EXCHANGE_SHARED_SECRET_LEN],
) -> [u8; KEY_EXCHANGE_RECOVERY_LEN] {
    let sealed = seal(
        &recovery_key(recovery_secret, kem_ciphertext),
        &clear_prefix(kem_ciphertext, None),
        shared_secret,
    );
    sealed
        .try_into()
        .expect("a sealed secret is the secret and a tag")
}

/// The 32-byte message the initiator's `ECDSA_P384` key signs, as an identity key
/// signs data, for an entry of `document_type_name` of the contract `contract_id` (the key
/// exchange contract and `keyExchange`). `exchange_id` is the id derived from the entry's
/// secret ([`key_exchange_id`]), so the signature commits to the secret.
pub fn key_exchange_signing_message(
    contract_id: &[u8; 32],
    document_type_name: &str,
    exchange_id: &[u8; ID_LEN],
    header: &KeyExchangeHeader,
    kem_ciphertext: &[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
    recovery: &[u8; KEY_EXCHANGE_RECOVERY_LEN],
) -> [u8; 32] {
    hash(&[
        DOMAIN_SIGN,
        &[KEY_EXCHANGE_FORMAT_VERSION],
        contract_id,
        &(document_type_name.len() as u32).to_le_bytes(),
        document_type_name.as_bytes(),
        &[header.bucket],
        exchange_id,
        &header.initiator_id,
        &header.recipient_id,
        &header.initiator_key_id.to_le_bytes(),
        &header.recipient_key_id.to_le_bytes(),
        &hash(&[kem_ciphertext]),
        &hash(&[recovery]),
    ])
}

/// The entry, [`KEY_EXCHANGE_ENTRY_LEN`] bytes, from the encapsulation, the sealed copy of the
/// secret ([`key_exchange_recovery`]) and the initiator's signature over
/// [`key_exchange_signing_message`].
pub fn seal_key_exchange_entry(
    header: &KeyExchangeHeader,
    kem_ciphertext: &[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
    recovery: &[u8; KEY_EXCHANGE_RECOVERY_LEN],
    shared_secret: &[u8; KEY_EXCHANGE_SHARED_SECRET_LEN],
    signature: &[u8; KEY_EXCHANGE_SIGNATURE_LEN],
) -> Vec<u8> {
    let mut plaintext = vec![0u8; BODY_PLAINTEXT_LEN];
    plaintext[INITIATOR_ID_AT..RECIPIENT_ID_AT].copy_from_slice(&header.initiator_id);
    plaintext[RECIPIENT_ID_AT..INITIATOR_KEY_ID_AT].copy_from_slice(&header.recipient_id);
    plaintext[INITIATOR_KEY_ID_AT..RECIPIENT_KEY_ID_AT]
        .copy_from_slice(&header.initiator_key_id.to_le_bytes());
    plaintext[RECIPIENT_KEY_ID_AT..BUCKET_AT]
        .copy_from_slice(&header.recipient_key_id.to_le_bytes());
    plaintext[BUCKET_AT] = header.bucket;
    plaintext[SIGNATURE_AT..SIGNATURE_END].copy_from_slice(signature);

    let mut entry = clear_prefix(kem_ciphertext, Some(recovery));
    let body = seal(&entry_key(shared_secret), &entry, &plaintext);
    entry.extend_from_slice(&body);
    debug_assert_eq!(entry.len(), KEY_EXCHANGE_ENTRY_LEN);
    entry
}

/// The parts of `entry` in clear, once its size and format version are checked: an entry of
/// another size, or of a format version this build does not read, is refused.
pub fn key_exchange_entry_parts(
    entry: &[u8],
) -> Result<KeyExchangeEntryParts<'_>, KeyExchangeEnvelopeError> {
    if entry.len() != KEY_EXCHANGE_ENTRY_LEN {
        return Err(KeyExchangeEnvelopeError::EntryLength(entry.len()));
    }
    if entry[0] != KEY_EXCHANGE_FORMAT_VERSION {
        return Err(KeyExchangeEnvelopeError::UnknownFormatVersion(entry[0]));
    }
    Ok(KeyExchangeEntryParts {
        kem_ciphertext: entry[KEM_CIPHERTEXT_OFFSET..RECOVERY_OFFSET]
            .try_into()
            .expect("the ciphertext's range"),
        recovery: entry[RECOVERY_OFFSET..BODY_OFFSET]
            .try_into()
            .expect("the recovery's range"),
    })
}

/// The secret of an entry its initiator wrote, from the initiator's recovery secret alone.
/// An entry another wallet wrote does not open ([`KeyExchangeEnvelopeError::RecoveryDoesNotOpen`]).
pub fn open_key_exchange_recovery(
    entry: &[u8],
    recovery_secret: &[u8; 32],
) -> Result<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN], KeyExchangeEnvelopeError> {
    let parts = key_exchange_entry_parts(entry)?;
    // The decrypted buffer holds the secret: wiped when dropped, whatever the copy returned
    let secret = Zeroizing::new(
        open(
            &recovery_key(recovery_secret, parts.kem_ciphertext),
            &entry[..RECOVERY_OFFSET],
            parts.recovery,
        )
        .ok_or(KeyExchangeEnvelopeError::RecoveryDoesNotOpen)?,
    );
    secret
        .as_slice()
        .try_into()
        .map_err(|_| KeyExchangeEnvelopeError::RecoveryDoesNotOpen)
}

/// The body of `entry`, under the secret `shared_secret` it establishes, with the exchange's
/// id derived from that secret. A secret of another entry, or one a decapsulation with another
/// key gave, does not open it ([`KeyExchangeEnvelopeError::BodyDoesNotOpen`]). The signature
/// is not checked here: its key is the initiator's identity key, which the caller looks up.
pub fn open_key_exchange_body(
    entry: &[u8],
    shared_secret: &[u8; KEY_EXCHANGE_SHARED_SECRET_LEN],
) -> Result<OpenedKeyExchangeBody, KeyExchangeEnvelopeError> {
    key_exchange_entry_parts(entry)?;
    let plaintext = open(
        &entry_key(shared_secret),
        &entry[..BODY_OFFSET],
        &entry[BODY_OFFSET..],
    )
    .ok_or(KeyExchangeEnvelopeError::BodyDoesNotOpen)?;
    let id = |at: usize| -> [u8; ID_LEN] {
        plaintext[at..at + ID_LEN]
            .try_into()
            .expect("an id's range")
    };
    let key_id =
        |at: usize| u32::from_le_bytes(plaintext[at..at + 4].try_into().expect("a key id's range"));
    Ok(OpenedKeyExchangeBody {
        exchange_id: key_exchange_id(shared_secret),
        header: KeyExchangeHeader {
            initiator_id: id(INITIATOR_ID_AT),
            recipient_id: id(RECIPIENT_ID_AT),
            initiator_key_id: key_id(INITIATOR_KEY_ID_AT),
            recipient_key_id: key_id(RECIPIENT_KEY_ID_AT),
            bucket: plaintext[BUCKET_AT],
        },
        signature: Box::new(
            plaintext[SIGNATURE_AT..SIGNATURE_END]
                .try_into()
                .expect("the signature's range"),
        ),
    })
}

/// The row of the initiator `initiator_id`: one only its wallet, which holds
/// `recovery_secret`, can compute.
pub fn key_exchange_row(recovery_secret: &[u8; 32], initiator_id: &[u8; 32]) -> u8 {
    hash(&[DOMAIN_ROW, recovery_secret, initiator_id])[0] >> 4
}

/// The column of the recipient `recipient_id`: public.
pub fn key_exchange_column(recipient_id: &[u8; 32]) -> u8 {
    hash(&[DOMAIN_COLUMN, recipient_id])[0] >> 4
}

/// The bucket at row `row` and column `column`, each below 16.
pub fn key_exchange_bucket(row: u8, column: u8) -> u8 {
    debug_assert!(row < 16 && column < 16);
    (row << 4) | (column & 0x0f)
}

/// The key of one use of an exchange: of the documents of `document_type_name` of the
/// contract `contract_id` that `writer_id`, one of the two parties, writes keyed by the
/// exchange `exchange_id`, whose secret is `shared_secret`.
pub fn key_exchange_use_key(
    shared_secret: &[u8; KEY_EXCHANGE_SHARED_SECRET_LEN],
    exchange_id: &[u8; 32],
    contract_id: &[u8; 32],
    document_type_name: &str,
    writer_id: &[u8; 32],
) -> [u8; 32] {
    hash(&[
        DOMAIN_USE,
        shared_secret,
        exchange_id,
        contract_id,
        &(document_type_name.len() as u32).to_le_bytes(),
        document_type_name.as_bytes(),
        writer_id,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECOVERY_SECRET: [u8; 32] = [0x11; 32];
    const SHARED_SECRET: [u8; 32] = [0x5a; 32];
    const CONTRACT: [u8; 32] = [0x77; 32];

    fn header() -> KeyExchangeHeader {
        KeyExchangeHeader {
            initiator_id: [0x22; 32],
            recipient_id: [0x33; 32],
            initiator_key_id: 2,
            recipient_key_id: 3,
            bucket: 108,
        }
    }

    fn entry() -> (Vec<u8>, [u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN]) {
        let kem_ciphertext = [0x44; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN];
        let recovery = key_exchange_recovery(&RECOVERY_SECRET, &kem_ciphertext, &SHARED_SECRET);
        let signature = [0x99; KEY_EXCHANGE_SIGNATURE_LEN];
        (
            seal_key_exchange_entry(
                &header(),
                &kem_ciphertext,
                &recovery,
                &SHARED_SECRET,
                &signature,
            ),
            kem_ciphertext,
        )
    }

    /// The routing vector of the guide: row 6, column 12, bucket 108.
    #[test]
    fn should_route_the_guide_vector_to_bucket_108() {
        let row = key_exchange_row(&[0x11; 32], &[0x22; 32]);
        let column = key_exchange_column(&[0x33; 32]);
        assert_eq!((row, column), (6, 12));
        assert_eq!(key_exchange_bucket(row, column), 108);
    }

    /// An entry is the size the type declares, its version and ciphertext are in clear, and
    /// both the recipient's secret and the initiator's recovery secret open it to what was
    /// sealed.
    #[test]
    fn should_seal_an_entry_both_parties_open() {
        let (entry, kem_ciphertext) = entry();
        assert_eq!(entry.len(), KEY_EXCHANGE_ENTRY_LEN);
        assert_eq!(entry[0], KEY_EXCHANGE_FORMAT_VERSION);
        assert_eq!(&entry[1..1138], &kem_ciphertext[..]);

        let opened = open_key_exchange_body(&entry, &SHARED_SECRET).expect("it opens");
        assert_eq!(opened.header, header());
        assert_eq!(opened.exchange_id, key_exchange_id(&SHARED_SECRET));
        assert_eq!(*opened.signature, [0x99; KEY_EXCHANGE_SIGNATURE_LEN]);
        // Only the header is printed: not the id, which links every use of the exchange
        assert_eq!(
            format!("{opened:?}"),
            format!("OpenedKeyExchangeBody {{ header: {:?}, .. }}", header())
        );

        assert_eq!(
            open_key_exchange_recovery(&entry, &RECOVERY_SECRET).expect("it opens"),
            SHARED_SECRET
        );
    }

    /// Another secret opens neither part: a decapsulation with the wrong key, or another
    /// wallet's recovery secret.
    #[test]
    fn should_not_open_with_another_secret() {
        let (entry, _) = entry();
        assert_eq!(
            open_key_exchange_body(&entry, &[0x5b; 32]),
            Err(KeyExchangeEnvelopeError::BodyDoesNotOpen)
        );
        assert_eq!(
            open_key_exchange_recovery(&entry, &[0x12; 32]),
            Err(KeyExchangeEnvelopeError::RecoveryDoesNotOpen)
        );
    }

    /// A byte changed anywhere breaks what covers it: the version is refused as unknown, the
    /// ciphertext and the recovery break both seals they are associated with, and the body
    /// breaks its own.
    #[test]
    fn should_refuse_a_tampered_byte_in_each_part() {
        let (entry, _) = entry();
        for at in [1, 600, 1137, 1138, 1185, 1186, 1300, 1370] {
            let mut tampered = entry.clone();
            tampered[at] ^= 1;
            assert!(
                open_key_exchange_body(&tampered, &SHARED_SECRET).is_err(),
                "body, byte {at}"
            );
            if at < BODY_OFFSET {
                assert_eq!(
                    open_key_exchange_recovery(&tampered, &RECOVERY_SECRET),
                    Err(KeyExchangeEnvelopeError::RecoveryDoesNotOpen),
                    "recovery, byte {at}"
                );
            }
        }
        let mut versioned = entry.clone();
        versioned[0] = 2;
        assert_eq!(
            open_key_exchange_body(&versioned, &SHARED_SECRET),
            Err(KeyExchangeEnvelopeError::UnknownFormatVersion(2))
        );
        assert_eq!(
            key_exchange_entry_parts(&entry[..1370]).map(|_| ()),
            Err(KeyExchangeEnvelopeError::EntryLength(1370))
        );
        // An entry of the earlier, padded size is no entry of this format
        assert_eq!(
            key_exchange_entry_parts(&[1u8; 5120]).map(|_| ()),
            Err(KeyExchangeEnvelopeError::EntryLength(5120))
        );
    }

    /// The signed message changes with every field it covers, the bucket among them.
    #[test]
    fn should_sign_every_field_and_the_bucket() {
        let kem_ciphertext = [0x44; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN];
        let recovery = key_exchange_recovery(&RECOVERY_SECRET, &kem_ciphertext, &SHARED_SECRET);
        let id = key_exchange_id(&SHARED_SECRET);
        let message = |header: &KeyExchangeHeader, contract: &[u8; 32], name: &str| {
            key_exchange_signing_message(contract, name, &id, header, &kem_ciphertext, &recovery)
        };
        let base = message(&header(), &CONTRACT, "keyExchange");
        let changed = [
            KeyExchangeHeader {
                bucket: 109,
                ..header()
            },
            KeyExchangeHeader {
                initiator_id: [0x23; 32],
                ..header()
            },
            KeyExchangeHeader {
                recipient_id: [0x34; 32],
                ..header()
            },
            KeyExchangeHeader {
                initiator_key_id: 4,
                ..header()
            },
            KeyExchangeHeader {
                recipient_key_id: 4,
                ..header()
            },
        ];
        for header in changed {
            assert_ne!(
                message(&header, &CONTRACT, "keyExchange"),
                base,
                "{header:?}"
            );
        }
        assert_ne!(message(&header(), &[0x78; 32], "keyExchange"), base);
        assert_ne!(message(&header(), &CONTRACT, "keyExchangf"), base);
        assert_ne!(
            key_exchange_signing_message(
                &CONTRACT,
                "keyExchange",
                &key_exchange_id(&[0x5b; 32]),
                &header(),
                &kem_ciphertext,
                &recovery
            ),
            base,
            "another secret's id"
        );
        let other_recovery = key_exchange_recovery(&[0x12; 32], &kem_ciphertext, &SHARED_SECRET);
        assert_ne!(
            key_exchange_signing_message(
                &CONTRACT,
                "keyExchange",
                &id,
                &header(),
                &kem_ciphertext,
                &other_recovery
            ),
            base
        );
    }

    /// The id is derived from the secret alone: the guide's vector, and another secret gives
    /// another id.
    #[test]
    fn should_derive_the_exchange_id_from_the_secret() {
        assert_eq!(key_exchange_id(&[0x11; 32]), ID_OF_SECRET_0X11);
        assert_ne!(key_exchange_id(&[0x11; 32]), key_exchange_id(&[0x12; 32]));
    }

    /// `exchangeId` for a secret of 32 bytes of 0x11, as the guide gives it:
    /// 78b6c00524c78024e5537b79d584c665292afb2b1338f6ae373f339e42c18bbb.
    const ID_OF_SECRET_0X11: [u8; 32] = [
        0x78, 0xb6, 0xc0, 0x05, 0x24, 0xc7, 0x80, 0x24, 0xe5, 0x53, 0x7b, 0x79, 0xd5, 0x84, 0xc6,
        0x65, 0x29, 0x2a, 0xfb, 0x2b, 0x13, 0x38, 0xf6, 0xae, 0x37, 0x3f, 0x33, 0x9e, 0x42, 0xc1,
        0x8b, 0xbb,
    ];

    /// A use key differs with the secret, the exchange, the contract, the document type and
    /// the writer.
    #[test]
    fn should_give_every_use_of_an_exchange_its_own_key() {
        let key = |secret: u8, exchange: u8, contract: u8, name: &str, writer: u8| {
            key_exchange_use_key(
                &[secret; 32],
                &[exchange; 32],
                &[contract; 32],
                name,
                &[writer; 32],
            )
        };
        let base = key(1, 2, 3, "contactRequest", 4);
        for other in [
            key(9, 2, 3, "contactRequest", 4),
            key(1, 9, 3, "contactRequest", 4),
            key(1, 2, 9, "contactRequest", 4),
            key(1, 2, 3, "contactInfo", 4),
            key(1, 2, 3, "contactRequest", 9),
        ] {
            assert_ne!(other, base);
        }
    }
}
