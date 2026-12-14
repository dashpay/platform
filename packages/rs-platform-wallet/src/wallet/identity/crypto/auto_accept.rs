//! Auto-accept proof generation and verification for DashPay QR-based contact
//! requests (DIP-15).
//!
//! An auto-accept proof allows the recipient of a QR code to automatically
//! send and accept a contact request without requiring manual approval from the
//! QR creator.
//!
//! # Proof format
//!
//! ```text
//! key_type  (1 byte)  — 0x00 for ECDSA_SECP256K1
//! timestamp (4 bytes) — big-endian u32, derivation index / expiry
//! sig_size  (1 byte)  — 0x40 (64 bytes for compact ECDSA)
//! signature (64 bytes) — compact ECDSA signature
//! ```
//!
//! # Signed message
//!
//! ```text
//! SHA256(sender_id(32B) || recipient_id(32B) || account_ref(4B LE))
//! ```
//!
//! # Derivation path
//!
//! `m/9'/coin'/16'/timestamp'` (all segments hardened)

use dashcore::crypto::ecdsa::{
    EcdsaError, EcdsaPublicKey, EcdsaSecretKey as SecretKey, EcdsaSignature,
};
use dashcore::hashes::{sha256, HashEngine};
use dpp::prelude::Identifier;
use key_wallet::bip32::{ChildIndex, ChildNumber, DerivationPath};
use key_wallet::dip9::{
    DASH_COIN_TYPE, DASH_TESTNET_COIN_TYPE, FEATURE_PURPOSE, FEATURE_PURPOSE_DASHPAY_AUTO_ACCEPT,
};
use key_wallet::wallet::Wallet;
use key_wallet::Network;

use crate::error::PlatformWalletError;

/// Default lifetime of a generated auto-accept QR, in seconds (1 hour).
///
/// DIP-15 mandates only that the proof's 4-byte timestamp *is* an expiry (and the
/// hardened derivation index); it does not prescribe a value. We pick a short
/// default because the QR carries a usable (bearer) private key and auto-accept
/// is always-on (no off-switch). The key in the QR is intrinsic to DIP-15 (the
/// scanner must sign, and the owner cannot pre-sign without the scanner's id); it
/// only authorizes auto-accept, so a leaked QR can at worst produce unwanted
/// contact requests (removable with ignore) until it expires, and the short expiry
/// is the mitigation.
pub const AUTO_ACCEPT_TTL_SECS: u32 = 3600;

/// `key type` byte for an ECDSA_SECP256K1 auto-accept key/proof (DIP-15).
const KEY_TYPE_ECDSA: u8 = 0x00;
/// `key size` byte for a 32-byte secp256k1 private key in the `dapk` blob.
const ECDSA_KEY_SIZE: u8 = 0x20;
/// `signature size` byte for a 64-byte compact ECDSA signature in the proof.
const ECDSA_SIG_SIZE: u8 = 0x40;
/// Length of the ECDSA `dapk` key blob: `type(1)+timestamp(4)+size(1)+key(32)`.
const KEY_BLOB_LEN: usize = 38;

// ---------------------------------------------------------------------------
// Helpers
//
// Role mapping (DIP-15): throughout this module `sender_id` is the contact
// request's `$ownerId` — i.e. the **scanner** who sends the request — and
// `recipient_id` is `toUserId`, the **QR owner** who auto-accepts. The scanner
// signs with the owner's handed-out key; the owner verifies against its own
// re-derived key. Inverting these silently breaks verification.
// ---------------------------------------------------------------------------

/// Build the SHA-256 message that is signed / verified.
///
/// `SHA256(sender_id(32B) || recipient_id(32B) || account_reference(4B LE))`
fn build_message_hash(
    sender_id: &Identifier,
    recipient_id: &Identifier,
    account_reference: u32,
) -> [u8; 32] {
    let mut engine = sha256::Hash::engine();
    engine.input(&sender_id.to_buffer());
    engine.input(&recipient_id.to_buffer());
    engine.input(&account_reference.to_le_bytes());
    sha256::Hash::from_engine(engine).to_byte_array()
}

/// The DIP-15 auto-accept derivation path `m/9'/coin'/16'/expiry'` (all
/// hardened). The owner derives the key here (for the QR / verify); `expiry`
/// is the hardened leaf, so it must be ≤ 2^31−1 (rejected otherwise).
pub fn auto_accept_derivation_path(
    network: Network,
    expiry: u32,
) -> Result<DerivationPath, PlatformWalletError> {
    let coin_type = ChildIndex::new_const(match network {
        Network::Mainnet => DASH_COIN_TYPE,
        _ => DASH_TESTNET_COIN_TYPE,
    });
    Ok(DerivationPath::from(vec![
        ChildNumber::Hardened(ChildIndex::new_const(FEATURE_PURPOSE)),
        ChildNumber::Hardened(coin_type),
        ChildNumber::Hardened(ChildIndex::new_const(FEATURE_PURPOSE_DASHPAY_AUTO_ACCEPT)),
        ChildIndex::new(expiry)
            .map(ChildNumber::Hardened)
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!("Invalid expiry index: {}", e))
            })?,
    ]))
}

/// Derive the auto-accept private key at `m/9'/coin'/16'/timestamp'`.
pub fn derive_auto_accept_private_key(
    wallet: &Wallet,
    network: Network,
    timestamp: u32,
) -> Result<SecretKey, PlatformWalletError> {
    let path = auto_accept_derivation_path(network, timestamp)?;

    let ext_priv = wallet.derive_extended_private_key(&path).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!("Failed to derive auto-accept key: {}", e))
    })?;

    let secret_bytes = ext_priv.private_key.to_bytes();

    SecretKey::from_bytes(&secret_bytes).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!(
            "Invalid derived auto-accept private key: {}",
            e
        ))
    })
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Sign an auto-accept proof with the `secret_key` handed out in the QR.
///
/// This is the **scanner's** side: the scanner decodes the owner's auto-accept
/// private key from the `dapk` blob and signs
/// `SHA256(sender_id || recipient_id || account_reference)` (compact ECDSA),
/// binding the proof to *this* sender so a leaked key can't be replayed by a
/// different sender. `timestamp` is the expiry from the key blob, written into
/// the proof header so the owner can re-derive the key to verify.
///
/// # Returns
/// A 70-byte proof: `key_type(1) + timestamp(4 BE) + sig_size(1) + signature(64)`.
pub fn sign_auto_accept_proof(
    secret_key: &SecretKey,
    sender_id: &Identifier,
    recipient_id: &Identifier,
    account_reference: u32,
    timestamp: u32,
) -> Vec<u8> {
    let msg_hash = build_message_hash(sender_id, recipient_id, account_reference);

    // Recoverable signing preserves RFC 6979 bytes without low-R grinding.
    let signature = secret_key.sign_recoverable(&msg_hash);
    let compact = signature.to_bytes();
    let sig_bytes = &compact[1..];

    let mut proof = Vec::with_capacity(1 + 4 + 1 + 64);
    proof.push(KEY_TYPE_ECDSA);
    proof.extend_from_slice(&timestamp.to_be_bytes()); // 4 bytes BE
    proof.push(ECDSA_SIG_SIZE);
    proof.extend_from_slice(sig_bytes); // 64 bytes compact ECDSA
    proof
}

/// Generate an auto-accept proof by deriving the owner's key from `wallet` and
/// signing — i.e. `derive_auto_accept_private_key` + [`sign_auto_accept_proof`].
///
/// In the real QR flow the owner does *not* call this (it doesn't know the
/// scanner's id at QR-create time); it derives the key for the `dapk` blob and
/// the scanner signs. This helper is kept for owner-side tests / a self-check.
///
/// # Returns
/// A 70-byte proof: `key_type(1) + timestamp(4 BE) + sig_size(1) + signature(64)`.
pub fn generate_auto_accept_proof(
    wallet: &Wallet,
    network: Network,
    sender_id: &Identifier,
    recipient_id: &Identifier,
    account_reference: u32,
    timestamp: u32,
) -> Result<Vec<u8>, PlatformWalletError> {
    let secret_key = derive_auto_accept_private_key(wallet, network, timestamp)?;
    Ok(sign_auto_accept_proof(
        &secret_key,
        sender_id,
        recipient_id,
        account_reference,
        timestamp,
    ))
}

/// The expiry timestamp embedded in a proof header (the `key index` field), or
/// `None` if the proof is too short. This is the *same* value that selects the
/// derivation index used to verify, so a forged future expiry derives a
/// different key and fails the signature check — the expiry can't be lied about
/// independently of the signature.
pub fn auto_accept_proof_expiry(proof_bytes: &[u8]) -> Option<u32> {
    if proof_bytes.len() < 6 {
        return None;
    }
    Some(u32::from_be_bytes([
        proof_bytes[1],
        proof_bytes[2],
        proof_bytes[3],
        proof_bytes[4],
    ]))
}

/// Verify an auto-accept proof against a known auto-accept **public** key.
///
/// This is the seedless verify path: the owner (recipient) re-derives its own
/// auto-accept public key at `m/9'/coin'/16'/expiry'` — through the Keychain
/// resolver, never a resident seed — and passes it here. Pure: parses the proof,
/// reconstructs `SHA256(sender_id || recipient_id || account_reference)`, and
/// checks the compact ECDSA signature. Returns `false` (never errors) on any
/// malformed input.
///
/// Does **not** check expiry — callers acting on the proof MUST also compare
/// [`auto_accept_proof_expiry`] against the current time. (Keeping the crypto
/// check clock-free makes it deterministically testable; the acceptance path
/// pairs the two.)
pub fn verify_auto_accept_proof_with_pubkey(
    pubkey: &EcdsaPublicKey,
    proof_bytes: &[u8],
    sender_id: &Identifier,
    recipient_id: &Identifier,
    account_reference: u32,
) -> bool {
    if proof_bytes.len() < 6 {
        return false;
    }
    let sig_len = proof_bytes[5] as usize;
    if sig_len != 64 || proof_bytes.len() < 6 + sig_len {
        return false;
    }
    let Ok(signature_bytes) = <&[u8; 64]>::try_from(&proof_bytes[6..6 + sig_len]) else {
        return false;
    };

    let msg_hash = build_message_hash(sender_id, recipient_id, account_reference);

    let signature = match EcdsaSignature::from_bytes(signature_bytes) {
        Ok(s) => s,
        Err(_) => return false,
    };
    // Core's `verify` accepts a high-S signature like its low-S twin; refuse it.
    if !signature.is_low_s() {
        return false;
    }

    pubkey.verify(&msg_hash, signature).is_ok()
}

/// Verify an auto-accept proof by re-deriving the expected key from `wallet`.
///
/// Owner-side convenience that derives the auto-accept key at
/// `m/9'/coin'/16'/expiry'` from a resident `Wallet` and delegates to
/// [`verify_auto_accept_proof_with_pubkey`]. **Seedless wallets cannot use this**
/// (there is no resident `Wallet`); the drain derives the public key via the
/// `ContactCryptoProvider` and calls the pubkey variant directly. Kept for
/// owner-side tests. Does not check expiry.
pub fn verify_auto_accept_proof(
    wallet: &Wallet,
    network: Network,
    proof_bytes: &[u8],
    sender_id: &Identifier,
    recipient_id: &Identifier,
    account_reference: u32,
) -> Result<bool, PlatformWalletError> {
    let Some(timestamp) = auto_accept_proof_expiry(proof_bytes) else {
        return Ok(false);
    };
    let secret_key = derive_auto_accept_private_key(wallet, network, timestamp)?;
    let pubkey = secret_key.public_key();
    Ok(verify_auto_accept_proof_with_pubkey(
        &pubkey,
        proof_bytes,
        sender_id,
        recipient_id,
        account_reference,
    ))
}

// ---------------------------------------------------------------------------
// QR `dapk` key blob + `dash:?du=…&dapk=…` URI codecs
// ---------------------------------------------------------------------------

fn invalid(msg: impl Into<String>) -> PlatformWalletError {
    PlatformWalletError::InvalidIdentityData(msg.into())
}

/// Encode the DIP-15 `dapk` key blob:
/// `key_type(1) | expiry(4 BE) | key_size(1) | key(32)` (38 bytes for ECDSA).
///
/// The blob carries the auto-accept **private** key — a deliberate, expiry-
/// bounded bearer credential the owner shares in the QR so any scanner can
/// produce a per-sender-bound proof (DIP-15). Scoped to auto-accept only.
pub fn encode_auto_accept_key_blob(secret_key: &SecretKey, expiry: u32) -> Vec<u8> {
    let mut blob = Vec::with_capacity(KEY_BLOB_LEN);
    blob.push(KEY_TYPE_ECDSA);
    blob.extend_from_slice(&expiry.to_be_bytes());
    blob.push(ECDSA_KEY_SIZE);
    blob.extend_from_slice(secret_key.to_bytes().as_ref());
    blob
}

/// Decode a DIP-15 ECDSA `dapk` key blob into `(private key, expiry)`.
///
/// # Errors
/// Rejects a blob that is not exactly 38 bytes, has a non-ECDSA key type,
/// a key size other than 32, or an invalid scalar.
pub fn decode_auto_accept_key_blob(blob: &[u8]) -> Result<(SecretKey, u32), PlatformWalletError> {
    if blob.len() != KEY_BLOB_LEN {
        return Err(invalid(format!(
            "auto-accept key blob must be {KEY_BLOB_LEN} bytes, got {}",
            blob.len()
        )));
    }
    if blob[0] != KEY_TYPE_ECDSA {
        return Err(invalid("unsupported auto-accept key type (expected ECDSA)"));
    }
    let expiry = u32::from_be_bytes([blob[1], blob[2], blob[3], blob[4]]);
    if blob[5] != ECDSA_KEY_SIZE {
        return Err(invalid("auto-accept key size must be 32"));
    }
    let secret_key = <[u8; 32]>::try_from(&blob[6..KEY_BLOB_LEN])
        .map_err(|_| EcdsaError::InvalidSecretKey)
        .and_then(|bytes| SecretKey::from_bytes(&bytes))
        .map_err(|e| invalid(format!("invalid auto-accept private key: {e}")))?;
    Ok((secret_key, expiry))
}

/// Build a DIP-15 contact URI: `dash:?du=<username>&dapk=<base58(key_blob)>`.
pub fn encode_dashpay_contact_uri(username: &str, key_blob: &[u8]) -> String {
    format!(
        "dash:?du={}&dapk={}",
        username,
        bs58::encode(key_blob).into_string()
    )
}

/// Parse a DIP-15 contact URI into `(username, key_blob)`.
///
/// Accepts the contact-only form `dash:?du=…&dapk=…` (and tolerates a leading
/// address before the `?`, per the merchant variant — ignored here). Both
/// `du` and `dapk` are required; `dapk` is base58.
///
/// # Errors
/// Rejects a non-`dash:` scheme or a URI missing either parameter / with a
/// non-base58 `dapk`.
pub fn parse_dashpay_contact_uri(uri: &str) -> Result<(String, Vec<u8>), PlatformWalletError> {
    let rest = uri
        .strip_prefix("dash:")
        .ok_or_else(|| invalid("not a dash: URI"))?;
    // Query is everything after the first '?'; an address may precede it.
    let query = rest.split_once('?').map(|(_, q)| q).unwrap_or(rest);

    let mut username: Option<String> = None;
    let mut dapk: Option<String> = None;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            match k {
                "du" => username = Some(v.to_string()),
                "dapk" => dapk = Some(v.to_string()),
                _ => {}
            }
        }
    }

    let username = username.ok_or_else(|| invalid("contact URI missing du (username)"))?;
    let dapk = dapk.ok_or_else(|| invalid("contact URI missing dapk (key)"))?;
    // Bound the base58 work an unauthenticated QR / deep link can force. A
    // valid `KEY_BLOB_LEN`-byte DIP-15 blob base58-encodes to ~52 chars, and
    // `decode_auto_accept_key_blob` rejects wrong-length blobs anyway — but
    // only after `bs58::decode` allocates ~0.73 × len bytes. Cap the input so
    // a hostile multi-megabyte `dapk` value can't force a large allocation
    // per scan/paste before any structural validation runs.
    const MAX_DAPK_BASE58_LEN: usize = 128;
    if dapk.len() > MAX_DAPK_BASE58_LEN {
        return Err(invalid(format!(
            "dapk too long ({} chars; max {MAX_DAPK_BASE58_LEN})",
            dapk.len()
        )));
    }
    let key_blob = bs58::decode(&dapk)
        .into_vec()
        .map_err(|e| invalid(format!("dapk is not valid base58: {e}")))?;
    Ok((username, key_blob))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;
