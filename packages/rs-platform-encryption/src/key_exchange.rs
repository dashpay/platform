//! What two identities build on a key exchange document: the key of each use of the secret it
//! establishes, and the field that lets its writer read the secret again.
//!
//! A key exchange document (the `keyExchange` type of the key exchange system contract, from
//! protocol version 16) is written by one identity to another. Its writer encapsulates to the
//! other party's `ML_KEM_768_ECDH_P384` identity key, which gives the 1,137-byte `kemCiphertext`
//! the document carries and a 32-byte shared secret `ss`. The other party decapsulates the
//! ciphertext to the same secret. The document says nothing about what the secret is for.
//!
//! This module holds what is built around the encapsulation and nothing of the encapsulation
//! itself, which comes from `dashcore-crypto` through `dpp::util::ml_kem_768_ecdh_p384`: the
//! caller runs it and hands the ciphertext and the secret in.
//!
//! Every use of the secret has a key of its own. A use is a document type of some contract,
//! written by one of the two identities:
//!
//! ```text
//! key = SHA-256("Dash/KeyExchange/v1/use" || ss || exchange document id || contract id
//!               || u32le(len(document type)) || document type || writer id)
//! ```
//!
//! So one exchange serves both directions and any number of applications, and no two of them
//! share a key: the DashPay contact request Alice writes to Bob, the one Bob writes back, and a
//! document of another contract between the same two each have their own. The length before the
//! document type keeps a type name from running into the writer's id.
//!
//! A key encapsulation gives the writer nothing to compute the secret from again, so the
//! exchange document carries it encrypted to its writer, under a key made from the sender
//! recovery secret, 32 bytes a wallet derives from its seed by hardened derivation:
//!
//! ```text
//! rk             = SHA-256("Dash/KeyExchange/v1/recovery" || recovery secret
//!                          || $ownerId || toUserId)
//! senderRecovery = nonce (12) || ChaCha20-Poly1305(rk, nonce, aad kemCiphertext, ss)
//! ```
//!
//! `rk` is one key for every exchange the writer makes with the same party, so the nonce must
//! never repeat under it: it is 12 fresh random bytes for every exchange built, a retry
//! included. Two fields sealed under one `rk` with one nonce expose both secrets.
//!
//! These constructions are new compositions of standard parts (SHA-256, ChaCha20-Poly1305, the
//! IETF composite ML-KEM). They have not been reviewed by a cryptographer.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use sha2::{Digest, Sha256};

use crate::error::CryptoError;

/// The size of a key exchange document's `kemCiphertext`: the ciphertext of an ML-KEM-768 and
/// ECDH P-384 key encapsulation, the 1,088-byte ML-KEM-768 ciphertext then the 49-byte
/// compressed ephemeral P-384 point.
pub const KEY_EXCHANGE_KEM_CIPHERTEXT_LEN: usize = 1137;

/// The size of the secret a key exchange establishes, and of every key here.
pub const KEY_EXCHANGE_SHARED_SECRET_LEN: usize = 32;

/// The child index of the sender recovery secret under an identity's ECDSA identity
/// authentication path: the secret is the 32-byte private key at
/// `m/9'/coin'/5'/0'/0'/identity_index'/65538'`. The next child after the two DIP-15
/// contactInfo children, 65536 and 65537, far above any id an identity key takes. Every
/// level of the path is hardened and no public key of it is published, so the secret
/// follows from the seed alone.
pub const KEY_EXCHANGE_SENDER_RECOVERY_CHILD: u32 = (1 << 16) + 2;

/// The size of the nonce that leads a `senderRecovery` field.
pub const KEY_EXCHANGE_SENDER_RECOVERY_NONCE_LEN: usize = 12;

/// The size of the ChaCha20-Poly1305 tag that ends a `senderRecovery` field.
const TAG_LEN: usize = 16;

/// The size of a key exchange document's `senderRecovery`: the nonce, the encrypted shared
/// secret and the tag.
pub const KEY_EXCHANGE_SENDER_RECOVERY_LEN: usize =
    KEY_EXCHANGE_SENDER_RECOVERY_NONCE_LEN + KEY_EXCHANGE_SHARED_SECRET_LEN + TAG_LEN;

const _: () = assert!(KEY_EXCHANGE_SENDER_RECOVERY_LEN == 60);

const DOMAIN_USE: &[u8] = b"Dash/KeyExchange/v1/use";
const DOMAIN_RECOVERY: &[u8] = b"Dash/KeyExchange/v1/recovery";

fn hash(parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part);
    }
    hasher.finalize().into()
}

/// The key of one use of a key exchange's secret:
/// `SHA-256("Dash/KeyExchange/v1/use" || ss || exchange document id || contract id
/// || u32le(len(document type)) || document type || writer id)`.
///
/// `shared_secret` is what the encapsulation gave the exchange's writer, what the other
/// party's decapsulation of its `kemCiphertext` gives, or what the writer opens from
/// `senderRecovery` ([`open_key_exchange_sender_recovery`]). `exchange_document_id` is the
/// `$id` of the key exchange document. `contract_id` and `document_type_name` name the
/// document type that uses the key, and `writer_id` is the identity that writes the document
/// encrypted under it, the `$ownerId` of that document.
///
/// Each of the two identities derives the key of what it writes and the key of what the other
/// writes, which differ: the writer's id is the last input. A ciphertext made for another key
/// decapsulates to a secret too, one that matches nobody's, and the key made from it is then
/// not the use's, with no error to say so here: it shows when what the key should decrypt
/// does not decrypt.
///
/// A document type name longer than `u32::MAX` bytes cannot be named by a contract, and is
/// hashed with the length it has modulo 2^32.
pub fn key_exchange_use_key(
    shared_secret: &[u8; KEY_EXCHANGE_SHARED_SECRET_LEN],
    exchange_document_id: &[u8; 32],
    contract_id: &[u8; 32],
    document_type_name: &str,
    writer_id: &[u8; 32],
) -> [u8; 32] {
    let document_type_name = document_type_name.as_bytes();
    hash(&[
        DOMAIN_USE,
        shared_secret,
        exchange_document_id,
        contract_id,
        &(document_type_name.len() as u32).to_le_bytes(),
        document_type_name,
        writer_id,
    ])
}

/// The key that seals the `senderRecovery` field of every key exchange document `owner_id`
/// writes to `to_user_id`:
/// `SHA-256("Dash/KeyExchange/v1/recovery" || recovery secret || $ownerId || toUserId)`.
///
/// `recovery_secret` is the wallet's sender recovery secret. It opens every exchange the
/// wallet wrote, so it is as sensitive as the seed, and it must not come from any key whose
/// public half is published. A wallet that keeps it away from the code building an exchange
/// derives this key itself and hands that over: the key opens the exchanges of one pair only.
pub fn key_exchange_sender_recovery_key(
    recovery_secret: &[u8; 32],
    owner_id: &[u8; 32],
    to_user_id: &[u8; 32],
) -> [u8; 32] {
    hash(&[DOMAIN_RECOVERY, recovery_secret, owner_id, to_user_id])
}

/// A key exchange document's `senderRecovery`: `nonce`, then `shared_secret` under
/// ChaCha20-Poly1305 with `recovery_key` and that nonce, authenticated with `kem_ciphertext`.
///
/// `nonce` must be 12 fresh random bytes for every exchange built, a retry included: one
/// recovery key seals every exchange of a pair, and a nonce used twice under it exposes both
/// secrets. It is taken as an input because this crate draws no randomness.
pub fn seal_key_exchange_sender_recovery(
    recovery_key: &[u8; 32],
    nonce: &[u8; KEY_EXCHANGE_SENDER_RECOVERY_NONCE_LEN],
    kem_ciphertext: &[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
    shared_secret: &[u8; KEY_EXCHANGE_SHARED_SECRET_LEN],
) -> [u8; KEY_EXCHANGE_SENDER_RECOVERY_LEN] {
    let sealed = ChaCha20Poly1305::new(Key::from_slice(recovery_key))
        .encrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: shared_secret,
                aad: kem_ciphertext,
            },
        )
        .expect("ChaCha20-Poly1305 encrypts a 32 byte message");
    let mut field = [0u8; KEY_EXCHANGE_SENDER_RECOVERY_LEN];
    field[..KEY_EXCHANGE_SENDER_RECOVERY_NONCE_LEN].copy_from_slice(nonce);
    field[KEY_EXCHANGE_SENDER_RECOVERY_NONCE_LEN..].copy_from_slice(&sealed);
    field
}

/// Opens a key exchange document's `senderRecovery` to the shared secret of its
/// encapsulation, from which [`key_exchange_use_key`] gives the key of each use again.
///
/// A field of any length but 60 is refused
/// ([`CryptoError::InvalidSenderRecoveryLength`]). A field sealed under another recovery key,
/// one that was altered, and one moved from a document with another `kemCiphertext` all fail
/// the tag check ([`CryptoError::DecryptionFailed`]): a wrong key never opens it to garbage.
pub fn open_key_exchange_sender_recovery(
    recovery_key: &[u8; 32],
    sender_recovery: &[u8],
    kem_ciphertext: &[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
) -> Result<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN], CryptoError> {
    let (nonce, sealed) = sender_recovery
        .split_first_chunk::<KEY_EXCHANGE_SENDER_RECOVERY_NONCE_LEN>()
        .filter(|_| sender_recovery.len() == KEY_EXCHANGE_SENDER_RECOVERY_LEN)
        .ok_or(CryptoError::InvalidSenderRecoveryLength(
            sender_recovery.len(),
        ))?;
    let shared_secret = ChaCha20Poly1305::new(Key::from_slice(recovery_key))
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: sealed,
                aad: kem_ciphertext,
            },
        )
        .map_err(|_| CryptoError::DecryptionFailed)?;
    shared_secret
        .as_slice()
        .try_into()
        .map_err(|_| CryptoError::DecryptionFailed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex<const N: usize>(text: &str) -> [u8; N] {
        let bytes: Vec<u8> = (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("a hex digit pair"))
            .collect();
        bytes.try_into().expect("the expected length")
    }

    // The inputs of the pinned vectors. The expected values were computed outside this crate,
    // with Python's hashlib for SHA-256 and ChaCha20-Poly1305 written from RFC 8439 and checked
    // against that RFC's own vector (section 2.8.2).
    const SHARED_SECRET: [u8; 32] = [0x11; 32];
    const OWNER_ID: [u8; 32] = [0x22; 32];
    const TO_USER_ID: [u8; 32] = [0x33; 32];
    const RECOVERY_SECRET: [u8; 32] = [0x44; 32];
    const EXCHANGE_ID: [u8; 32] = [0x55; 32];
    const CONTRACT_ID: [u8; 32] = [0x66; 32];
    const DOCUMENT_TYPE: &str = "contactRequestV2";
    const NONCE: [u8; 12] = [
        0x50, 0x51, 0x52, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x5b,
    ];

    /// The key of the use written by `OWNER_ID`.
    const USE_KEY: &str = "dd1bee0a28cbe70698220be744d491addf163c2d4731f209dc8436324dd1124c";
    /// The key of the same use written by `TO_USER_ID`: the answer.
    const USE_KEY_OF_THE_OTHER_WRITER: &str =
        "d2bba5d22f7962c6d91e52affc425557403aab63642a1683fccfe58b1943f616";
    const RECOVERY_KEY: &str = "31faddf9c54c2a3b09d6f32440f7ae076b57e113e818c5d58d4c9923ee192a0b";
    const SENDER_RECOVERY: &str =
        "505152535455565758595a5b641fb675cf909793d838025f71521b0646880061\
         96c286cb40578c9d9787876c72332fe6e726341fbc2d9da79ca7ef36";

    /// The ciphertext of the vectors: byte `i` is `7 * i + 3` modulo 256. Its SHA-256 is
    /// `b54b8982…b4b790`.
    fn kem_ciphertext() -> [u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN] {
        std::array::from_fn(|i| (7 * i + 3) as u8)
    }

    fn use_key(writer_id: &[u8; 32]) -> [u8; 32] {
        key_exchange_use_key(
            &SHARED_SECRET,
            &EXCHANGE_ID,
            &CONTRACT_ID,
            DOCUMENT_TYPE,
            writer_id,
        )
    }

    #[test]
    fn should_keep_the_key_of_a_use_of_a_secret() {
        assert_eq!(use_key(&OWNER_ID), hex(USE_KEY));
        assert_eq!(use_key(&TO_USER_ID), hex(USE_KEY_OF_THE_OTHER_WRITER));
    }

    /// The use key is the hash of the label, the secret, the exchange document's id, the
    /// contract's id, the length of the document type as four little-endian bytes, the
    /// document type and the writer's id, in that order and with nothing else between them.
    #[test]
    fn should_hash_the_use_key_from_its_parts_in_order() {
        let mut preimage = b"Dash/KeyExchange/v1/use".to_vec();
        preimage.extend(SHARED_SECRET);
        preimage.extend(EXCHANGE_ID);
        preimage.extend(CONTRACT_ID);
        preimage.extend([16, 0, 0, 0]);
        preimage.extend(b"contactRequestV2");
        preimage.extend(OWNER_ID);
        assert_eq!(preimage.len(), 23 + 32 + 32 + 32 + 4 + 16 + 32);
        let expected: [u8; 32] = Sha256::digest(&preimage).into();
        assert_eq!(use_key(&OWNER_ID), expected);
    }

    /// Every input decides the key: another secret, another exchange, another contract,
    /// another document type and another writer each have their own. The two directions of
    /// one use differ, which is what lets one exchange serve both.
    #[test]
    fn should_give_another_use_key_when_any_input_changes() {
        let key = use_key(&OWNER_ID);
        let with = |secret: &[u8; 32],
                    exchange: &[u8; 32],
                    contract: &[u8; 32],
                    document_type: &str,
                    writer: &[u8; 32]| {
            key_exchange_use_key(secret, exchange, contract, document_type, writer)
        };
        for other in [
            with(
                &[0x12; 32],
                &EXCHANGE_ID,
                &CONTRACT_ID,
                DOCUMENT_TYPE,
                &OWNER_ID,
            ),
            with(
                &SHARED_SECRET,
                &[0x56; 32],
                &CONTRACT_ID,
                DOCUMENT_TYPE,
                &OWNER_ID,
            ),
            with(
                &SHARED_SECRET,
                &EXCHANGE_ID,
                &[0x67; 32],
                DOCUMENT_TYPE,
                &OWNER_ID,
            ),
            with(
                &SHARED_SECRET,
                &EXCHANGE_ID,
                &CONTRACT_ID,
                "contactRequest",
                &OWNER_ID,
            ),
            with(
                &SHARED_SECRET,
                &EXCHANGE_ID,
                &CONTRACT_ID,
                DOCUMENT_TYPE,
                &TO_USER_ID,
            ),
        ] {
            assert_ne!(other, key);
        }
    }

    /// The length before the document type keeps the name apart from the writer's id: a name
    /// that ends where another's writer id begins has another key.
    #[test]
    fn should_keep_a_document_type_from_running_into_the_writer_id() {
        let mut writer = [b'a'; 32];
        let longer_name = "ta";
        let shorter_name = "t";
        // "ta" then a writer of 32 `a`, and "t" then a writer of `a` and 31 `a`, lay out the
        // same bytes after the length; the length tells them apart.
        let first = key_exchange_use_key(
            &SHARED_SECRET,
            &EXCHANGE_ID,
            &CONTRACT_ID,
            shorter_name,
            &writer,
        );
        writer[31] = b'b';
        let second = key_exchange_use_key(
            &SHARED_SECRET,
            &EXCHANGE_ID,
            &CONTRACT_ID,
            longer_name,
            &writer,
        );
        assert_ne!(first, second);
    }

    #[test]
    fn should_keep_the_recovery_key_of_a_secret_and_two_identities() {
        assert_eq!(
            key_exchange_sender_recovery_key(&RECOVERY_SECRET, &OWNER_ID, &TO_USER_ID),
            hex(RECOVERY_KEY)
        );

        let mut preimage = b"Dash/KeyExchange/v1/recovery".to_vec();
        preimage.extend(RECOVERY_SECRET);
        preimage.extend(OWNER_ID);
        preimage.extend(TO_USER_ID);
        let expected: [u8; 32] = Sha256::digest(&preimage).into();
        assert_eq!(
            key_exchange_sender_recovery_key(&RECOVERY_SECRET, &OWNER_ID, &TO_USER_ID),
            expected
        );

        // One key for a pair in one direction: another party, another writer, the pair
        // swapped and another secret each have their own.
        for other in [
            key_exchange_sender_recovery_key(&RECOVERY_SECRET, &OWNER_ID, &[0x34; 32]),
            key_exchange_sender_recovery_key(&RECOVERY_SECRET, &[0x23; 32], &TO_USER_ID),
            key_exchange_sender_recovery_key(&RECOVERY_SECRET, &TO_USER_ID, &OWNER_ID),
            key_exchange_sender_recovery_key(&[0x45; 32], &OWNER_ID, &TO_USER_ID),
        ] {
            assert_ne!(other, hex(RECOVERY_KEY));
        }
    }

    /// The recovery key is not a use key: the two labels differ.
    #[test]
    fn should_separate_the_recovery_key_from_a_use_key() {
        assert_ne!(DOMAIN_USE, DOMAIN_RECOVERY);
        assert_ne!(hex::<32>(RECOVERY_KEY), hex::<32>(USE_KEY));
    }

    #[test]
    fn should_keep_the_sender_recovery_field_of_a_key_a_nonce_a_ciphertext_and_a_secret() {
        assert_eq!(
            hash(&[&kem_ciphertext()]),
            hex("b54b89825c2b2d42dddeec5080d7aaad79d64353b0814eaf5b23016ac3b4b790")
        );
        let field = seal_key_exchange_sender_recovery(
            &hex(RECOVERY_KEY),
            &NONCE,
            &kem_ciphertext(),
            &SHARED_SECRET,
        );
        assert_eq!(field.len(), 60);
        assert_eq!(field, hex::<60>(SENDER_RECOVERY));
        assert_eq!(field[..12], NONCE);
    }

    #[test]
    fn should_open_the_sender_recovery_field_to_the_shared_secret() {
        let recovery_key =
            key_exchange_sender_recovery_key(&RECOVERY_SECRET, &OWNER_ID, &TO_USER_ID);
        let field = seal_key_exchange_sender_recovery(
            &recovery_key,
            &NONCE,
            &kem_ciphertext(),
            &SHARED_SECRET,
        );
        let opened = open_key_exchange_sender_recovery(&recovery_key, &field, &kem_ciphertext())
            .expect("the writer opens its own field");
        assert_eq!(opened, SHARED_SECRET);

        // From the secret the writer has the keys of both directions again, the ones the
        // other party derives.
        assert_eq!(
            key_exchange_use_key(
                &opened,
                &EXCHANGE_ID,
                &CONTRACT_ID,
                DOCUMENT_TYPE,
                &OWNER_ID
            ),
            hex(USE_KEY)
        );
        assert_eq!(
            key_exchange_use_key(
                &opened,
                &EXCHANGE_ID,
                &CONTRACT_ID,
                DOCUMENT_TYPE,
                &TO_USER_ID
            ),
            hex(USE_KEY_OF_THE_OTHER_WRITER)
        );
    }

    /// The field is authenticated: another wallet's secret, the key of another party, a field
    /// moved to a document with another ciphertext, and any changed byte fail to open. A
    /// wrong key never gives a wrong secret.
    #[test]
    fn should_not_open_a_sender_recovery_field_with_another_key_or_ciphertext_or_changed() {
        let recovery_key = hex(RECOVERY_KEY);
        let field = hex::<60>(SENDER_RECOVERY);
        let open = |key: &[u8; 32], field: &[u8], ciphertext: &[u8; 1137]| {
            open_key_exchange_sender_recovery(key, field, ciphertext)
        };
        assert_eq!(
            open(&recovery_key, &field, &kem_ciphertext()).expect("the field opens"),
            SHARED_SECRET
        );

        for other_key in [
            key_exchange_sender_recovery_key(&[0x45; 32], &OWNER_ID, &TO_USER_ID),
            key_exchange_sender_recovery_key(&RECOVERY_SECRET, &OWNER_ID, &[0x34; 32]),
        ] {
            assert!(matches!(
                open(&other_key, &field, &kem_ciphertext()),
                Err(CryptoError::DecryptionFailed)
            ));
        }

        let mut other_ciphertext = kem_ciphertext();
        other_ciphertext[0] ^= 1;
        assert!(matches!(
            open(&recovery_key, &field, &other_ciphertext),
            Err(CryptoError::DecryptionFailed)
        ));

        // The nonce, the encrypted secret and the tag.
        for changed_byte in [0, 11, 12, 43, 44, 59] {
            let mut changed = field;
            changed[changed_byte] ^= 1;
            assert!(
                matches!(
                    open(&recovery_key, &changed, &kem_ciphertext()),
                    Err(CryptoError::DecryptionFailed)
                ),
                "byte {changed_byte}"
            );
        }
    }

    #[test]
    fn should_refuse_a_sender_recovery_field_of_another_length() {
        let field = hex::<60>(SENDER_RECOVERY);
        for length in [0, 11, 12, 28, 44, 59] {
            assert!(
                matches!(
                    open_key_exchange_sender_recovery(
                        &hex(RECOVERY_KEY),
                        &field[..length],
                        &kem_ciphertext()
                    ),
                    Err(CryptoError::InvalidSenderRecoveryLength(found)) if found == length
                ),
                "{length} bytes"
            );
        }
        let mut longer = field.to_vec();
        longer.push(0);
        assert!(matches!(
            open_key_exchange_sender_recovery(&hex(RECOVERY_KEY), &longer, &kem_ciphertext()),
            Err(CryptoError::InvalidSenderRecoveryLength(61))
        ));
    }

    /// A fresh nonce gives another field for the same secret, and both open to it.
    #[test]
    fn should_seal_the_same_secret_differently_under_another_nonce() {
        let recovery_key = hex(RECOVERY_KEY);
        let first = seal_key_exchange_sender_recovery(
            &recovery_key,
            &NONCE,
            &kem_ciphertext(),
            &SHARED_SECRET,
        );
        let second = seal_key_exchange_sender_recovery(
            &recovery_key,
            &[0x60; 12],
            &kem_ciphertext(),
            &SHARED_SECRET,
        );
        assert_ne!(first[12..], second[12..]);
        for field in [first, second] {
            assert_eq!(
                open_key_exchange_sender_recovery(&recovery_key, &field, &kem_ciphertext())
                    .expect("the field opens"),
                SHARED_SECRET
            );
        }
    }
}
