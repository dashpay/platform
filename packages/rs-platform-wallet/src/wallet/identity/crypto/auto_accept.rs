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
//!
//! # Requests through a key exchange
//!
//! All of the above is for DashPay's older request types. A request through a key exchange has a
//! code and a proof of its own, both 38 bytes that start with `0x80`: a key derived from the private
//! key at the hardened child `0'` of that path ([`contact_code_key_derivation_path`]) for the one
//! identity that shows the code, and an HMAC keyed with it (`platform_encryption::AutoAcceptKey`). A
//! code holds one kind of key ([`ContactCodeKind`]), and neither kind of proof is taken on the other
//! kind of request.

use crate::WalletResult;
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
use platform_encryption::{AutoAcceptKey, AUTO_ACCEPT_KEY_CHILD, AUTO_ACCEPT_KEY_TYPE};

use crate::error::PlatformWalletError;

/// Default lifetime of a generated auto-accept QR, in seconds (1 hour).
///
/// DIP-15 mandates only that the proof's 4-byte timestamp *is* an expiry (and the hardened
/// derivation index); it does not prescribe a value. We pick a short default because the QR carries
/// a usable (bearer) private key and auto-accept is always-on (no off-switch). The key in the QR is
/// intrinsic to DIP-15 (the scanner must sign, and the owner cannot pre-sign without the scanner's
/// id); it only authorizes auto-accept, so a leaked QR can at worst produce unwanted contact
/// requests (removable with ignore) until it expires, and the short expiry is the mitigation.
pub const AUTO_ACCEPT_TTL_SECS: u32 = 3600;

const KEY_TYPE_ECDSA: u8 = 0x00;
const ECDSA_KEY_SIZE: u8 = 0x20;
const ECDSA_SIG_SIZE: u8 = 0x40;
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
pub fn auto_accept_derivation_path(network: Network, expiry: u32) -> WalletResult<DerivationPath> {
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

/// The path of the private key that the key of a contact code for requests through a key exchange is
/// made from: `m/9'/coin'/16'/expiry'/0'`, the hardened child [`AUTO_ACCEPT_KEY_CHILD`] of
/// [`auto_accept_derivation_path`].
///
/// An older code of the same wallet and expiry gives away the private key one step above. That does not
/// lead here: a hardened child needs the chain code of its parent too, which no code holds and the
/// wallet gives nobody.
pub fn contact_code_key_derivation_path(
    network: Network,
    expiry: u32,
) -> WalletResult<DerivationPath> {
    let child = ChildNumber::Hardened(ChildIndex::new_const(AUTO_ACCEPT_KEY_CHILD));
    Ok(auto_accept_derivation_path(network, expiry)?.into_child(child))
}

/// Derive the auto-accept private key at `m/9'/coin'/16'/timestamp'`.
pub fn derive_auto_accept_private_key(
    wallet: &Wallet,
    network: Network,
    timestamp: u32,
) -> WalletResult<SecretKey> {
    let path = auto_accept_derivation_path(network, timestamp)?;

    let ext_priv = wallet.derive_extended_private_key(&path).map_err(
        PlatformWalletError::identity_failure("Failed to derive auto-accept key"),
    )?;

    let secret_bytes = ext_priv.private_key.to_bytes();

    SecretKey::from_bytes(&secret_bytes).map_err(PlatformWalletError::identity_failure(
        "Invalid derived auto-accept private key",
    ))
}

/// Sign an auto-accept proof with the `secret_key` handed out in the QR.
///
/// This is the **scanner's** side: the scanner decodes the owner's auto-accept private key from the
/// `dapk` blob and signs `SHA256(sender_id || recipient_id || account_reference)` (compact ECDSA),
/// binding the proof to *this* sender so a leaked key can't be replayed by a different sender.
/// `timestamp` is the expiry from the key blob, written into the proof header so the owner can
/// re-derive the key to verify.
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
) -> WalletResult<Vec<u8>> {
    let secret_key = derive_auto_accept_private_key(wallet, network, timestamp)?;
    Ok(sign_auto_accept_proof(
        &secret_key,
        sender_id,
        recipient_id,
        account_reference,
        timestamp,
    ))
}

/// The expiry timestamp embedded in a proof header (the `key index` field), or `None` if the proof
/// is too short. This is the *same* value that selects the derivation index used to verify, so a
/// forged future expiry derives a different key and fails the signature check — the expiry can't be
/// lied about independently of the signature.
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

/// [`auto_accept_proof_expiry`] of bytes that have the form of a proof: its key type, the size of its
/// signature and at least that many bytes. `None` for any others, the proof of a contact code for
/// requests through a key exchange among them.
///
/// Every release signs exactly 70 bytes. [`verify_auto_accept_proof_with_pubkey`] takes bytes after the
/// signature too, so they do not count against a proof here either.
pub(crate) fn formed_auto_accept_proof_expiry(proof_bytes: &[u8]) -> Option<u32> {
    let formed = proof_bytes.len() >= 6 + usize::from(ECDSA_SIG_SIZE)
        && proof_bytes[0] == KEY_TYPE_ECDSA
        && proof_bytes[5] == ECDSA_SIG_SIZE;
    formed
        .then(|| auto_accept_proof_expiry(proof_bytes))
        .flatten()
}

/// Verify an auto-accept proof against a known auto-accept **public** key.
///
/// This is the seedless verify path: the owner (recipient) re-derives its own auto-accept public
/// key at `m/9'/coin'/16'/expiry'` — through the Keychain resolver, never a resident seed — and
/// passes it here. Pure: parses the proof, reconstructs `SHA256(sender_id || recipient_id ||
/// account_reference)`, and checks the compact ECDSA signature. Returns `false` (never errors) on
/// any malformed input.
///
/// Does **not** check expiry — callers acting on the proof MUST also compare
/// [`auto_accept_proof_expiry`] against the current time. (Keeping the crypto check clock-free
/// makes it deterministically testable; the acceptance path pairs the two.)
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
    if !signature.is_low_s() {
        return false;
    }

    pubkey.verify(&msg_hash, signature).is_ok()
}

/// Verify an auto-accept proof by re-deriving the expected key from `wallet`.
pub fn verify_auto_accept_proof(
    wallet: &Wallet,
    network: Network,
    proof_bytes: &[u8],
    sender_id: &Identifier,
    recipient_id: &Identifier,
    account_reference: u32,
) -> WalletResult<bool> {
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

fn invalid(msg: impl Into<String>) -> PlatformWalletError {
    PlatformWalletError::InvalidIdentityData(msg.into())
}

/// Encode the DIP-15 `dapk` key blob:
/// `key_type(1) | expiry(4 BE) | key_size(1) | key(32)` (38 bytes for ECDSA).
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
pub fn decode_auto_accept_key_blob(blob: &[u8]) -> WalletResult<(SecretKey, u32)> {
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
pub fn parse_dashpay_contact_uri(uri: &str) -> WalletResult<(String, Vec<u8>)> {
    let rest = uri
        .strip_prefix("dash:")
        .ok_or_else(|| invalid("not a dash: URI"))?;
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

/// Which kind of contact request a contact code holds a key for. A request of that kind, sent from
/// the code, carries a proof made with the key. One of the other kind carries none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactCodeKind {
    /// One of DashPay's older types: the key is DIP-15's, a private key.
    OlderRequest,
    /// One through a key exchange: the key is a `platform_encryption::AutoAcceptKey`.
    KeyExchangeRequest,
}

/// The key of a contact code for requests through a key exchange, with the expiry it is for. Only a
/// build that can pay for such a request makes a proof with it.
#[cfg_attr(not(feature = "shielded"), allow(dead_code))]
pub(crate) struct KeyExchangeCodeKey {
    key: AutoAcceptKey,
    expiry: u32,
}

impl KeyExchangeCodeKey {
    /// The proof for the request of `account_reference` from `sender_id`, who scanned the code, to
    /// `recipient_id`, who showed it.
    #[cfg(feature = "shielded")]
    pub(crate) fn proof(
        &self,
        sender_id: &Identifier,
        recipient_id: &Identifier,
        account_reference: u32,
    ) -> Vec<u8> {
        self.key
            .proof(
                self.expiry,
                sender_id.as_bytes(),
                recipient_id.as_bytes(),
                account_reference,
            )
            .to_vec()
    }
}

/// The key a contact code holds.
pub(crate) enum ContactCodeKey {
    /// DIP-15's, for DashPay's older request types.
    Older {
        /// The private key a proof is signed with.
        secret_key: SecretKey,
        /// Its expiry, in Unix seconds.
        expiry: u32,
    },
    /// For requests through a key exchange.
    KeyExchange(#[cfg_attr(not(feature = "shielded"), allow(dead_code))] KeyExchangeCodeKey),
}

impl ContactCodeKey {
    /// Reads the `dapk` bytes of a code. Their first byte says which kind they are.
    ///
    /// # Errors
    /// Those of [`decode_auto_accept_key_blob`], also for a type that is of neither kind.
    fn decode(blob: &[u8]) -> WalletResult<Self> {
        if blob.first() == Some(&AUTO_ACCEPT_KEY_TYPE) {
            let (key, expiry) = AutoAcceptKey::from_code(blob).ok_or_else(|| {
                invalid("the auto-accept key for requests through a key exchange is malformed")
            })?;
            return Ok(Self::KeyExchange(KeyExchangeCodeKey { key, expiry }));
        }
        let (secret_key, expiry) = decode_auto_accept_key_blob(blob)?;
        Ok(Self::Older { secret_key, expiry })
    }

    fn kind(&self) -> ContactCodeKind {
        match self {
            Self::Older { .. } => ContactCodeKind::OlderRequest,
            Self::KeyExchange(_) => ContactCodeKind::KeyExchangeRequest,
        }
    }
}

/// What a scanned contact code holds: the username it names, and the key a request to them is
/// proved with. The one parser of a code, whichever kind it is.
///
/// # Errors
/// Those of [`parse_dashpay_contact_uri`] and [`decode_auto_accept_key_blob`], and an empty username.
pub(crate) fn read_contact_code(code: &str) -> WalletResult<(String, ContactCodeKey)> {
    let (username, key_blob) = parse_dashpay_contact_uri(code)?;
    if username.is_empty() {
        return Err(invalid("contact URI has an empty username"));
    }
    Ok((username, ContactCodeKey::decode(&key_blob)?))
}

/// The username a scanned contact code names, for a host to show and look up before anything is
/// sent. Signs, sends and looks up nothing, and tells nothing of the key the code holds. It reads
/// the code as the sends from it do (`DashPayView::send_contact_request_from_qr`), so a code
/// refused here is one they refuse.
///
/// # Errors
/// [`PlatformWalletError::InvalidIdentityData`] for a text that is no contact code, or one whose
/// key does not read.
pub fn contact_code_username(code: &str) -> WalletResult<String> {
    read_contact_code(code).map(|(username, _)| username)
}

/// Which kind of request a scanned contact code holds a key for. Read as
/// [`contact_code_username`] reads it, with the same errors.
///
/// It says nothing of the kind a request to them is sent as: that is
/// `IdentityWallet::contact_request_route`'s to say, and where the two differ the request goes
/// without a proof.
pub fn contact_code_kind(code: &str) -> WalletResult<ContactCodeKind> {
    read_contact_code(code).map(|(_, key)| key.kind())
}

#[cfg(test)]
mod tests;
