//! The key of a hybrid DashPay contact request and its `senderRecovery` field.
//!
//! A hybrid contact request (a `contactRequestV2` document of DashPay v4, from protocol version
//! 16) is encrypted to the recipient's `ML_KEM_768_ECDH_P384` identity key. The sender encapsulates to that key, which gives the
//! 1,137-byte `kemCiphertext` the request carries and a 32-byte shared secret `ss`. This module
//! holds what is built around the encapsulation and nothing of the encapsulation itself, which
//! comes from `dashcore-crypto` through `dpp::util::ml_kem_768_ecdh_p384`: the caller runs it and
//! hands the ciphertext and the secret in.
//!
//! The request key, used wherever DIP-15 uses the shared key of its secp256k1 key exchange
//! (`encryptedPublicKey`, `encryptedAccountLabel` and `encryptedShieldedAddress`, whose formats
//! do not change):
//!
//! ```text
//! key = SHA-256("DashPay/contact-request/v2/key" || ss || kemCiphertext || $ownerId || toUserId)
//! ```
//!
//! A key encapsulation gives the sender nothing to compute the secret from again, so the
//! request carries it encrypted to the sender, under a key made from the sender recovery
//! secret, 32 bytes a wallet derives from its seed by hardened derivation:
//!
//! ```text
//! rk             = SHA-256("DashPay/contact-request/v2/recovery" || recovery secret
//!                          || $ownerId || toUserId)
//! senderRecovery = nonce (12) || ChaCha20-Poly1305(rk, nonce, aad kemCiphertext, ss)
//! ```
//!
//! `rk` is one key for every request the sender writes to the same recipient, so the nonce
//! must never repeat under it: it is 12 fresh random bytes for every request built, a retry
//! included. Two fields sealed under one `rk` with one nonce expose both secrets.
//!
//! The shared secret of the encapsulation is bound to the recipient's key and the ciphertext
//! only. The request key binds it to the two identities and to this use, and the recovery key
//! binds the recovery field to the pair.
//!
//! These two constructions are new compositions of standard parts (SHA-256, ChaCha20-Poly1305,
//! the IETF composite ML-KEM). They have not been reviewed by a cryptographer.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use sha2::{Digest, Sha256};

use crate::error::CryptoError;

/// The size of a hybrid contact request's `kemCiphertext`: the ciphertext of an ML-KEM-768 and
/// ECDH P-384 key encapsulation, the 1,088-byte ML-KEM-768 ciphertext then the 49-byte
/// compressed ephemeral P-384 point.
pub const CONTACT_REQUEST_KEM_CIPHERTEXT_LEN: usize = 1137;

/// The size of the secret the encapsulation shares, and of every key here.
pub const CONTACT_REQUEST_KEM_SHARED_SECRET_LEN: usize = 32;

/// The child index of the sender recovery secret under an identity's ECDSA identity
/// authentication path: the secret is the 32-byte private key at
/// `m/9'/coin'/5'/0'/0'/identity_index'/65538'`. The next child after the two DIP-15
/// contactInfo children, 65536 and 65537, far above any id an identity key takes. Every
/// level of the path is hardened and no public key of it is published, so the secret
/// follows from the seed alone.
pub const DASHPAY_SENDER_RECOVERY_CHILD: u32 = (1 << 16) + 2;

/// The size of the nonce that leads a `senderRecovery` field.
pub const CONTACT_REQUEST_SENDER_RECOVERY_NONCE_LEN: usize = 12;

/// The size of the ChaCha20-Poly1305 tag that ends a `senderRecovery` field.
const TAG_LEN: usize = 16;

/// The size of a hybrid contact request's `senderRecovery`: the nonce, the encrypted shared
/// secret and the tag.
pub const CONTACT_REQUEST_SENDER_RECOVERY_LEN: usize =
    CONTACT_REQUEST_SENDER_RECOVERY_NONCE_LEN + CONTACT_REQUEST_KEM_SHARED_SECRET_LEN + TAG_LEN;

const _: () = assert!(CONTACT_REQUEST_SENDER_RECOVERY_LEN == 60);

const DOMAIN_KEY: &[u8] = b"DashPay/contact-request/v2/key";
const DOMAIN_RECOVERY: &[u8] = b"DashPay/contact-request/v2/recovery";

fn hash(parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part);
    }
    hasher.finalize().into()
}

/// The key of a hybrid contact request, which encrypts its `encryptedPublicKey`,
/// `encryptedAccountLabel` and `encryptedShieldedAddress` as the DIP-15 shared key encrypts
/// those of a classical request:
/// `SHA-256("DashPay/contact-request/v2/key" || ss || kemCiphertext || $ownerId || toUserId)`.
///
/// `shared_secret` is what the encapsulation to the recipient's key gave with
/// `kem_ciphertext`, or what the recipient's decapsulation of it gives, or what the sender
/// opens from `senderRecovery` ([`open_contact_request_sender_recovery`]). `owner_id` is the
/// request's `$ownerId`, the sender, and `to_user_id` its recipient.
///
/// A ciphertext made for another key, or an altered one, decapsulates to a secret too, one
/// that matches nobody's. The key made from it is then not the request's, with no error to say
/// so here: it shows when the request's fields do not decrypt.
pub fn hybrid_contact_request_key(
    shared_secret: &[u8; CONTACT_REQUEST_KEM_SHARED_SECRET_LEN],
    kem_ciphertext: &[u8; CONTACT_REQUEST_KEM_CIPHERTEXT_LEN],
    owner_id: &[u8; 32],
    to_user_id: &[u8; 32],
) -> [u8; 32] {
    hash(&[
        DOMAIN_KEY,
        shared_secret,
        kem_ciphertext,
        owner_id,
        to_user_id,
    ])
}

/// The key that seals the `senderRecovery` field of every hybrid contact request `owner_id`
/// writes to `to_user_id`:
/// `SHA-256("DashPay/contact-request/v2/recovery" || recovery secret || $ownerId || toUserId)`.
///
/// `recovery_secret` is the wallet's sender recovery secret. It opens every request the wallet
/// sent, so it is as sensitive as the seed, and it must not come from any key whose public
/// half is published. A wallet that keeps it away from the code building a request derives
/// this key itself and hands that over: the key opens the requests of one pair only.
pub fn contact_request_sender_recovery_key(
    recovery_secret: &[u8; 32],
    owner_id: &[u8; 32],
    to_user_id: &[u8; 32],
) -> [u8; 32] {
    hash(&[DOMAIN_RECOVERY, recovery_secret, owner_id, to_user_id])
}

/// A hybrid contact request's `senderRecovery`: `nonce`, then `shared_secret` under
/// ChaCha20-Poly1305 with `recovery_key` and that nonce, authenticated with `kem_ciphertext`.
///
/// `nonce` must be 12 fresh random bytes for every request built, a retry included: one
/// recovery key seals every request of a pair, and a nonce used twice under it exposes both
/// secrets. It is taken as an input because this crate draws no randomness.
pub fn seal_contact_request_sender_recovery(
    recovery_key: &[u8; 32],
    nonce: &[u8; CONTACT_REQUEST_SENDER_RECOVERY_NONCE_LEN],
    kem_ciphertext: &[u8; CONTACT_REQUEST_KEM_CIPHERTEXT_LEN],
    shared_secret: &[u8; CONTACT_REQUEST_KEM_SHARED_SECRET_LEN],
) -> [u8; CONTACT_REQUEST_SENDER_RECOVERY_LEN] {
    let sealed = ChaCha20Poly1305::new(Key::from_slice(recovery_key))
        .encrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: shared_secret,
                aad: kem_ciphertext,
            },
        )
        .expect("ChaCha20-Poly1305 encrypts a 32 byte message");
    let mut field = [0u8; CONTACT_REQUEST_SENDER_RECOVERY_LEN];
    field[..CONTACT_REQUEST_SENDER_RECOVERY_NONCE_LEN].copy_from_slice(nonce);
    field[CONTACT_REQUEST_SENDER_RECOVERY_NONCE_LEN..].copy_from_slice(&sealed);
    field
}

/// Opens a hybrid contact request's `senderRecovery` to the shared secret of its
/// encapsulation, from which [`hybrid_contact_request_key`] gives the request key again.
///
/// A field of any length but 60 is refused
/// ([`CryptoError::InvalidSenderRecoveryLength`]). A field sealed under another recovery key,
/// one that was altered, and one moved from a request with another `kemCiphertext` all fail
/// the tag check ([`CryptoError::DecryptionFailed`]): unlike the request's AES-256-CBC fields,
/// a wrong key never opens it to garbage.
pub fn open_contact_request_sender_recovery(
    recovery_key: &[u8; 32],
    sender_recovery: &[u8],
    kem_ciphertext: &[u8; CONTACT_REQUEST_KEM_CIPHERTEXT_LEN],
) -> Result<[u8; CONTACT_REQUEST_KEM_SHARED_SECRET_LEN], CryptoError> {
    let (nonce, sealed) = sender_recovery
        .split_first_chunk::<CONTACT_REQUEST_SENDER_RECOVERY_NONCE_LEN>()
        .filter(|_| sender_recovery.len() == CONTACT_REQUEST_SENDER_RECOVERY_LEN)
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
    const NONCE: [u8; 12] = [
        0x50, 0x51, 0x52, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x5b,
    ];

    const REQUEST_KEY: &str = "07132fa70605ea2bef7772becaa6a7b7b198cbc4fce7cff417cff24172f60e65";
    const RECOVERY_KEY: &str = "31761007bfb7f4b8865d6b83020c5b82315b636c1b07e80a671ddde4b7747c31";
    const SENDER_RECOVERY: &str =
        "505152535455565758595a5b76510c4af9bacf4aa82b4171354c12c48a57710f\
                                   f71fa6987de7999b9ea1a4e7e84fa18b17388a4ad6650d37d4bd6468";

    /// The ciphertext of the vectors: byte `i` is `7 * i + 3` modulo 256. Its SHA-256 is
    /// `b54b8982…b4b790`.
    fn kem_ciphertext() -> [u8; CONTACT_REQUEST_KEM_CIPHERTEXT_LEN] {
        std::array::from_fn(|i| (7 * i + 3) as u8)
    }

    #[test]
    fn should_keep_the_request_key_of_a_secret_a_ciphertext_and_two_identities() {
        assert_eq!(
            hash(&[&kem_ciphertext()]),
            hex("b54b89825c2b2d42dddeec5080d7aaad79d64353b0814eaf5b23016ac3b4b790")
        );
        assert_eq!(
            hybrid_contact_request_key(&SHARED_SECRET, &kem_ciphertext(), &OWNER_ID, &TO_USER_ID),
            hex(REQUEST_KEY)
        );
    }

    /// The request key is the hash of the label, the secret, the ciphertext and the two ids,
    /// in that order and with nothing between them.
    #[test]
    fn should_hash_the_request_key_from_its_parts_in_order() {
        let mut preimage = b"DashPay/contact-request/v2/key".to_vec();
        preimage.extend(SHARED_SECRET);
        preimage.extend(kem_ciphertext());
        preimage.extend(OWNER_ID);
        preimage.extend(TO_USER_ID);
        assert_eq!(preimage.len(), 30 + 32 + 1137 + 32 + 32);
        let expected: [u8; 32] = Sha256::digest(&preimage).into();
        assert_eq!(
            hybrid_contact_request_key(&SHARED_SECRET, &kem_ciphertext(), &OWNER_ID, &TO_USER_ID),
            expected
        );
    }

    /// Every input decides the key: a request to another identity, from another identity, with
    /// another ciphertext or another secret has another key, and the two identities do not
    /// swap.
    #[test]
    fn should_give_another_request_key_when_any_input_changes() {
        let key =
            hybrid_contact_request_key(&SHARED_SECRET, &kem_ciphertext(), &OWNER_ID, &TO_USER_ID);
        let mut other_ciphertext = kem_ciphertext();
        other_ciphertext[CONTACT_REQUEST_KEM_CIPHERTEXT_LEN - 1] ^= 1;

        for other in [
            hybrid_contact_request_key(&[0x12; 32], &kem_ciphertext(), &OWNER_ID, &TO_USER_ID),
            hybrid_contact_request_key(&SHARED_SECRET, &other_ciphertext, &OWNER_ID, &TO_USER_ID),
            hybrid_contact_request_key(&SHARED_SECRET, &kem_ciphertext(), &[0x23; 32], &TO_USER_ID),
            hybrid_contact_request_key(&SHARED_SECRET, &kem_ciphertext(), &OWNER_ID, &[0x34; 32]),
            hybrid_contact_request_key(&SHARED_SECRET, &kem_ciphertext(), &TO_USER_ID, &OWNER_ID),
        ] {
            assert_ne!(other, key);
        }
    }

    #[test]
    fn should_keep_the_recovery_key_of_a_secret_and_two_identities() {
        assert_eq!(
            contact_request_sender_recovery_key(&RECOVERY_SECRET, &OWNER_ID, &TO_USER_ID),
            hex(RECOVERY_KEY)
        );

        let mut preimage = b"DashPay/contact-request/v2/recovery".to_vec();
        preimage.extend(RECOVERY_SECRET);
        preimage.extend(OWNER_ID);
        preimage.extend(TO_USER_ID);
        let expected: [u8; 32] = Sha256::digest(&preimage).into();
        assert_eq!(
            contact_request_sender_recovery_key(&RECOVERY_SECRET, &OWNER_ID, &TO_USER_ID),
            expected
        );

        // One key for a pair in one direction: another recipient, another sender, the pair
        // swapped and another secret each have their own.
        for other in [
            contact_request_sender_recovery_key(&RECOVERY_SECRET, &OWNER_ID, &[0x34; 32]),
            contact_request_sender_recovery_key(&RECOVERY_SECRET, &[0x23; 32], &TO_USER_ID),
            contact_request_sender_recovery_key(&RECOVERY_SECRET, &TO_USER_ID, &OWNER_ID),
            contact_request_sender_recovery_key(&[0x45; 32], &OWNER_ID, &TO_USER_ID),
        ] {
            assert_ne!(other, hex(RECOVERY_KEY));
        }
    }

    /// The recovery key is not the request key of the same inputs: the two labels differ.
    #[test]
    fn should_separate_the_recovery_key_from_the_request_key() {
        assert_ne!(DOMAIN_KEY, DOMAIN_RECOVERY);
        assert_ne!(hex::<32>(RECOVERY_KEY), hex::<32>(REQUEST_KEY));
    }

    #[test]
    fn should_keep_the_sender_recovery_field_of_a_key_a_nonce_a_ciphertext_and_a_secret() {
        let field = seal_contact_request_sender_recovery(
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
            contact_request_sender_recovery_key(&RECOVERY_SECRET, &OWNER_ID, &TO_USER_ID);
        let field = seal_contact_request_sender_recovery(
            &recovery_key,
            &NONCE,
            &kem_ciphertext(),
            &SHARED_SECRET,
        );
        let opened = open_contact_request_sender_recovery(&recovery_key, &field, &kem_ciphertext())
            .expect("the sender opens its own field");
        assert_eq!(opened, SHARED_SECRET);

        // From the secret the sender has the request key again, the one the recipient derives.
        assert_eq!(
            hybrid_contact_request_key(&opened, &kem_ciphertext(), &OWNER_ID, &TO_USER_ID),
            hex(REQUEST_KEY)
        );
    }

    /// The field is authenticated: another wallet's secret, the key of another recipient, a
    /// field moved to a request with another ciphertext, and any changed byte fail to open. A
    /// wrong key never gives a wrong secret.
    #[test]
    fn should_not_open_a_sender_recovery_field_with_another_key_or_ciphertext_or_changed() {
        let recovery_key = hex(RECOVERY_KEY);
        let field = hex::<60>(SENDER_RECOVERY);
        let open = |key: &[u8; 32], field: &[u8], ciphertext: &[u8; 1137]| {
            open_contact_request_sender_recovery(key, field, ciphertext)
        };
        assert_eq!(
            open(&recovery_key, &field, &kem_ciphertext()).expect("the field opens"),
            SHARED_SECRET
        );

        for other_key in [
            contact_request_sender_recovery_key(&[0x45; 32], &OWNER_ID, &TO_USER_ID),
            contact_request_sender_recovery_key(&RECOVERY_SECRET, &OWNER_ID, &[0x34; 32]),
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
                    open_contact_request_sender_recovery(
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
            open_contact_request_sender_recovery(&hex(RECOVERY_KEY), &longer, &kem_ciphertext()),
            Err(CryptoError::InvalidSenderRecoveryLength(61))
        ));
    }

    /// A fresh nonce gives another field for the same secret, and both open to it.
    #[test]
    fn should_seal_the_same_secret_differently_under_another_nonce() {
        let recovery_key = hex(RECOVERY_KEY);
        let first = seal_contact_request_sender_recovery(
            &recovery_key,
            &NONCE,
            &kem_ciphertext(),
            &SHARED_SECRET,
        );
        let second = seal_contact_request_sender_recovery(
            &recovery_key,
            &[0x60; 12],
            &kem_ciphertext(),
            &SHARED_SECRET,
        );
        assert_ne!(first[12..], second[12..]);
        for field in [first, second] {
            assert_eq!(
                open_contact_request_sender_recovery(&recovery_key, &field, &kem_ciphertext())
                    .expect("the field opens"),
                SHARED_SECRET
            );
        }
    }
}
