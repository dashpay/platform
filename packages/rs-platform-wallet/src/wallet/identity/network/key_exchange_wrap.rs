//! How the wallet wraps the secret of each key exchange it keeps, with ChaCha20-Poly1305
//! (RFC 8439) under the wallet's wrapping key, a random 32-byte key the host keeps in its
//! secure store.
//!
//! ```text
//! wrapped = 0x01 | nonce (12, random) | secret encrypted (32) | tag (16)       61 bytes
//! aad     = "Dash/KeyExchange/StoredSecret/v1" || owner_id || initiator_id || exchange_id
//! ```
//!
//! A local format, never sent. The AAD binds a wrapped secret to the exchange it belongs to and
//! the identity that keeps it, so one moved to another row does not open there. After opening,
//! the secret is also checked to be the exchange's: its id is derived from it
//! (`platform_encryption::key_exchange_id`). Each secret is wrapped once per wrapping key (again
//! only when that key is replaced), far below the 2^32 wraps per key where random 96-bit nonces
//! stop being safe.

use chacha20poly1305::aead::AeadInPlace;
use chacha20poly1305::{ChaCha20Poly1305, Key, KeyInit, Nonce, Tag};
use dpp::dashcore::key::rand::rngs::OsRng;
use dpp::dashcore::key::rand::TryRngCore;
use dpp::prelude::Identifier;
use platform_encryption::{key_exchange_id, KEY_EXCHANGE_SHARED_SECRET_LEN};
use zeroize::Zeroizing;

use crate::error::PlatformWalletError;
use crate::wallet::identity::{WrappedKeyExchangeSecret, WRAPPED_KEY_EXCHANGE_SECRET_LEN};

/// The format version a wrapped secret starts with.
const WRAP_VERSION: u8 = 1;
/// The domain of the additional data a wrap binds.
const WRAP_DOMAIN: &[u8] = b"Dash/KeyExchange/StoredSecret/v1";
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

/// The bytes of a wrapping key.
pub(crate) const KEY_EXCHANGE_WRAPPING_KEY_LEN: usize = 32;

/// `bytes` filled from the operating system's random number generator.
fn fill_random(bytes: &mut [u8]) -> Result<(), PlatformWalletError> {
    OsRng.try_fill_bytes(bytes).map_err(|e| {
        PlatformWalletError::KeyDerivation(format!(
            "the operating system's random number generator failed: {e}"
        ))
    })
}

/// A new wrapping key, from the operating system's random number generator: never derived from
/// the seed, so the wrapped secrets do not open for whoever holds only the seed.
pub(crate) fn new_key_exchange_wrapping_key(
) -> Result<Zeroizing<[u8; KEY_EXCHANGE_WRAPPING_KEY_LEN]>, PlatformWalletError> {
    let mut key = Zeroizing::new([0u8; KEY_EXCHANGE_WRAPPING_KEY_LEN]);
    fill_random(key.as_mut())?;
    Ok(key)
}

fn additional_data(
    owner_id: &Identifier,
    initiator_id: &Identifier,
    exchange_id: &[u8; 32],
) -> Vec<u8> {
    [
        WRAP_DOMAIN,
        owner_id.as_bytes().as_slice(),
        initiator_id.as_bytes().as_slice(),
        exchange_id.as_slice(),
    ]
    .concat()
}

/// `secret`, the secret of the exchange `exchange_id` of `initiator_id` that `owner_id` keeps,
/// wrapped under `wrapping_key` with a fresh random nonce.
pub(crate) fn wrap_key_exchange_secret(
    wrapping_key: &[u8; KEY_EXCHANGE_WRAPPING_KEY_LEN],
    owner_id: &Identifier,
    initiator_id: &Identifier,
    exchange_id: &[u8; 32],
    secret: &[u8; KEY_EXCHANGE_SHARED_SECRET_LEN],
) -> Result<WrappedKeyExchangeSecret, PlatformWalletError> {
    let mut nonce = [0u8; NONCE_LEN];
    fill_random(&mut nonce)?;
    let mut encrypted = Zeroizing::new(*secret);
    let tag = ChaCha20Poly1305::new(Key::from_slice(wrapping_key))
        .encrypt_in_place_detached(
            Nonce::from_slice(&nonce),
            &additional_data(owner_id, initiator_id, exchange_id),
            encrypted.as_mut(),
        )
        .map_err(|_| {
            PlatformWalletError::KeyDerivation("could not wrap a key exchange secret".to_string())
        })?;
    let mut wrapped = [0u8; WRAPPED_KEY_EXCHANGE_SECRET_LEN];
    wrapped[0] = WRAP_VERSION;
    wrapped[1..1 + NONCE_LEN].copy_from_slice(&nonce);
    wrapped[1 + NONCE_LEN..1 + NONCE_LEN + KEY_EXCHANGE_SHARED_SECRET_LEN]
        .copy_from_slice(encrypted.as_ref());
    wrapped[1 + NONCE_LEN + KEY_EXCHANGE_SHARED_SECRET_LEN..].copy_from_slice(tag.as_slice());
    Ok(WrappedKeyExchangeSecret::from_bytes(wrapped))
}

/// The secret `wrapped` holds, if `wrapping_key` opens it for the exchange `exchange_id` of
/// `initiator_id` that `owner_id` keeps and the secret is that exchange's. `None` otherwise:
/// another wrapping key, another exchange or owner, another format version, changed bytes.
pub(crate) fn unwrap_key_exchange_secret(
    wrapping_key: &[u8; KEY_EXCHANGE_WRAPPING_KEY_LEN],
    owner_id: &Identifier,
    initiator_id: &Identifier,
    exchange_id: &[u8; 32],
    wrapped: &WrappedKeyExchangeSecret,
) -> Option<Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>> {
    let bytes = wrapped.as_bytes();
    if bytes[0] != WRAP_VERSION {
        return None;
    }
    let nonce = &bytes[1..1 + NONCE_LEN];
    let mut secret = Zeroizing::new([0u8; KEY_EXCHANGE_SHARED_SECRET_LEN]);
    secret.copy_from_slice(&bytes[1 + NONCE_LEN..1 + NONCE_LEN + KEY_EXCHANGE_SHARED_SECRET_LEN]);
    let tag = &bytes[1 + NONCE_LEN + KEY_EXCHANGE_SHARED_SECRET_LEN..];
    debug_assert_eq!(tag.len(), TAG_LEN);
    ChaCha20Poly1305::new(Key::from_slice(wrapping_key))
        .decrypt_in_place_detached(
            Nonce::from_slice(nonce),
            &additional_data(owner_id, initiator_id, exchange_id),
            secret.as_mut(),
            Tag::from_slice(tag),
        )
        .ok()?;
    (key_exchange_id(&secret) == *exchange_id).then_some(secret)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: Identifier = Identifier::new([1; 32]);
    const INITIATOR: Identifier = Identifier::new([2; 32]);
    const SECRET: [u8; 32] = [3; 32];

    fn exchange_id() -> [u8; 32] {
        key_exchange_id(&SECRET)
    }

    /// A wrapped secret opens under its key for its owner and exchange, and under nothing else:
    /// another key, owner, initiator or exchange id, a changed byte or another format version.
    #[test]
    fn should_open_a_wrapped_secret_only_where_it_was_wrapped() {
        let key = new_key_exchange_wrapping_key().expect("a key");
        let wrapped = wrap_key_exchange_secret(&key, &OWNER, &INITIATOR, &exchange_id(), &SECRET)
            .expect("wrapped");
        assert_eq!(wrapped.as_bytes().len(), WRAPPED_KEY_EXCHANGE_SECRET_LEN);
        assert_eq!(wrapped.as_bytes()[0], WRAP_VERSION);
        assert_eq!(
            unwrap_key_exchange_secret(&key, &OWNER, &INITIATOR, &exchange_id(), &wrapped)
                .as_deref(),
            Some(&SECRET)
        );

        let other_key = new_key_exchange_wrapping_key().expect("a key");
        assert!(unwrap_key_exchange_secret(
            &other_key,
            &OWNER,
            &INITIATOR,
            &exchange_id(),
            &wrapped
        )
        .is_none());
        assert!(
            unwrap_key_exchange_secret(&key, &INITIATOR, &INITIATOR, &exchange_id(), &wrapped)
                .is_none()
        );
        assert!(
            unwrap_key_exchange_secret(&key, &OWNER, &OWNER, &exchange_id(), &wrapped).is_none()
        );
        assert!(unwrap_key_exchange_secret(&key, &OWNER, &INITIATOR, &[9; 32], &wrapped).is_none());
        for index in [0, 1, 20, WRAPPED_KEY_EXCHANGE_SECRET_LEN - 1] {
            let mut bytes = *wrapped.as_bytes();
            bytes[index] ^= 1;
            assert!(
                unwrap_key_exchange_secret(
                    &key,
                    &OWNER,
                    &INITIATOR,
                    &exchange_id(),
                    &WrappedKeyExchangeSecret::from_bytes(bytes)
                )
                .is_none(),
                "byte {index} changed"
            );
        }
    }

    /// A secret that is not the exchange's, though wrapped under the right key for the right
    /// row, does not open: the exchange's id is derived from its secret.
    #[test]
    fn should_not_open_a_secret_that_is_not_the_exchanges() {
        let key = new_key_exchange_wrapping_key().expect("a key");
        let wrapped = wrap_key_exchange_secret(&key, &OWNER, &INITIATOR, &exchange_id(), &[4; 32])
            .expect("wrapped");
        assert!(
            unwrap_key_exchange_secret(&key, &OWNER, &INITIATOR, &exchange_id(), &wrapped)
                .is_none()
        );
    }

    /// Two wraps of the same secret differ (fresh nonces), and two new wrapping keys differ.
    #[test]
    fn should_wrap_with_a_fresh_nonce_and_make_fresh_keys() {
        let key = new_key_exchange_wrapping_key().expect("a key");
        let first = wrap_key_exchange_secret(&key, &OWNER, &INITIATOR, &exchange_id(), &SECRET)
            .expect("wrapped");
        let second = wrap_key_exchange_secret(&key, &OWNER, &INITIATOR, &exchange_id(), &SECRET)
            .expect("wrapped");
        assert_ne!(first.as_bytes(), second.as_bytes());
        assert_ne!(*key, *new_key_exchange_wrapping_key().expect("a key"));
    }
}
