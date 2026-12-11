//! Pre-send validation for DashPay contact requests.
//!
//! Validates that the sender and recipient identities have the correct key
//! types and purposes before a contact request is submitted to the platform.

use dash_sdk::platform::dashpay::{
    recipient_key_purpose_is_acceptable_on_receive, sender_key_purpose_is_acceptable_on_receive,
};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, KeyType};
use dpp::prelude::TimestampMillis;

/// Result of validating a contact request before it is sent.
#[derive(Debug, Clone)]
pub struct ContactRequestValidation {
    /// Whether the contact request is valid and safe to send.
    pub is_valid: bool,
    /// Hard errors that prevent the request from being sent.
    pub errors: Vec<String>,
    /// Non-fatal warnings the caller may want to surface.
    pub warnings: Vec<String>,
    /// `true` when a key-PURPOSE mismatch was seen (e.g. a legacy 2024 doc
    /// referencing an AUTHENTICATION key).
    ///
    /// This classification is load-bearing for the sync sweep / accept paths:
    /// a purpose mismatch must NOT mark the payment channel
    /// **permanently** broken — on-chain history demonstrably contains
    /// nonconforming-but-honest documents, and our acceptance policy (not the
    /// immutable request) is what might change. A purpose-only failure is a
    /// non-permanent skip (log + retry next sweep); a key-TYPE / missing-key /
    /// disabled-key failure stays permanent.
    ///
    /// **Read [`is_purpose_only`](Self::is_purpose_only), not this field, to
    /// decide skip-vs-break.** This flag alone is `true` even when a hard
    /// (non-purpose) error is *also* present; downgrading to a skip in that
    /// case would mask a genuinely permanent failure (a disabled / wrong-type
    /// key) into a retry-forever loop.
    pub purpose_mismatch: bool,
    /// `true` when at least one *non-purpose* hard error was recorded (missing
    /// key, wrong key type, disabled key). Distinguishes "purpose mismatch is
    /// the sole cause" (downgradable to a skip) from "purpose mismatch plus a
    /// genuinely permanent fault" (must stay permanent). See
    /// [`is_purpose_only`](Self::is_purpose_only).
    pub hard_error: bool,
}

impl Default for ContactRequestValidation {
    fn default() -> Self {
        Self {
            is_valid: true,
            errors: Vec::new(),
            warnings: Vec::new(),
            purpose_mismatch: false,
            hard_error: false,
        }
    }
}

impl ContactRequestValidation {
    /// Create a new, initially-valid validation result.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a hard (non-purpose) error: sets `is_valid = false` AND flags
    /// `hard_error` so a co-occurring purpose mismatch can't downgrade this
    /// genuinely-permanent fault to a skip.
    pub fn add_error(&mut self, error: String) {
        self.errors.push(error);
        self.is_valid = false;
        self.hard_error = true;
    }

    /// Add an ABSENT-KEY error: the referenced key id does not exist on the
    /// identity *today*. Sets `is_valid = false` but NOT `hard_error`, because
    /// identities gain keys — see [`is_permanent`](Self::is_permanent).
    pub fn add_absent_key_error(&mut self, error: String) {
        self.errors.push(error);
        self.is_valid = false;
    }

    /// Add a key-PURPOSE error: sets `is_valid = false` AND flags
    /// `purpose_mismatch` so callers can downgrade a *purpose-only* failure
    /// to a non-permanent skip rather than a permanent broken-channel mark.
    /// Does NOT set `hard_error`.
    pub fn add_purpose_error(&mut self, error: String) {
        self.errors.push(error);
        self.is_valid = false;
        self.purpose_mismatch = true;
    }

    /// Add a non-fatal warning.
    pub fn add_warning(&mut self, warning: String) {
        self.warnings.push(warning);
    }

    /// Whether the *sole* cause of invalidity is a key-purpose mismatch —
    /// the only case that may be downgraded to a non-permanent skip.
    /// A purpose mismatch that co-occurs with a hard error (disabled /
    /// wrong-type key) is NOT purpose-only and must stay permanent.
    pub fn is_purpose_only(&self) -> bool {
        self.purpose_mismatch && !self.hard_error
    }

    /// Whether this failure can never resolve on its own — the only kind that
    /// may permanently break a contact's payment channel.
    ///
    /// The distinction is not "did validation fail" but "can the world change
    /// such that it stops failing". A `contactRequest` clears consensus without
    /// consensus checking anything about the keys it names, so a document can
    /// reference a key id our identity does not have *yet*: identities gain
    /// keys (that is what the DashPay enablement flow does, and what
    /// dashwallet-ios#981 exists to notice when it happened on another device).
    /// Recording that as permanent turns a temporary gap into a relationship
    /// the user cannot repair — only a fresh request from the CONTACT clears
    /// the flag.
    ///
    /// So an absent key is retryable, alongside a purpose mismatch. What stays
    /// permanent is what immutable facts make impossible: a key whose *type*
    /// cannot do ECDH, and a key we have deliberately disabled.
    pub fn is_permanent(&self) -> bool {
        self.hard_error
    }

    /// Merge another validation result into this one.
    pub fn merge(&mut self, other: ContactRequestValidation) {
        self.errors.extend(other.errors);
        self.warnings.extend(other.warnings);
        if !other.is_valid {
            self.is_valid = false;
        }
        if other.purpose_mismatch {
            self.purpose_mismatch = true;
        }
        if other.hard_error {
            self.hard_error = true;
        }
    }
}

/// Validate a contact request against the verified on-chain envelope.
///
/// Consensus enforces neither purpose nor boundedness on `senderKeyIndex` /
/// `recipientKeyIndex`, and a `contactRequest` document is immutable — so this
/// validator is *liberal on receive* by necessity. Rejecting a document is not
/// a retry, it is a permanent sentence on a contact relationship the user
/// cannot renegotiate. What it keeps strict is what actually carries weight:
/// the ECDSA key-*type* gate (ECDH needs the full secp256k1 key) and the
/// disabled-key check.
///
/// Three live cohorts are known:
/// - **Newest** — bound `ENCRYPTION(sender)` / `DECRYPTION(recipient)`, our
///   original convention.
/// - **Mobile** — an unbound `ENCRYPTION` key for BOTH indices; these
///   identities carry no DECRYPTION key at all. (Both of the above come from
///   a 368-document *testnet* census.)
/// - **Legacy Android/dashj** — references the recipient's `AUTHENTICATION`
///   (key ids 0-2) or `TRANSFER` (key id 3) key, sometimes pairing it with an
///   `AUTHENTICATION` sender key. Absent from the testnet census and
///   discovered only from **mainnet** device logs (2026-08): 27 of one
///   wallet's 29 contacts, every one of them established before the iOS
///   client existed. Under the previous, testnet-calibrated policy all 27
///   were permanently unpayable.
///
/// # Checks performed
///
/// **Sender key:**
/// - Key at `sender_key_index` exists on the sender identity.
/// - Key type is `ECDSA_SECP256K1` (required for ECDH).
/// - Key purpose is `ENCRYPTION` or `AUTHENTICATION` (bound or unbound) —
///   anything else is flagged as a `purpose_mismatch` (non-permanent).
/// - Key is not disabled.
///
/// **Recipient key (our key):**
/// - Key at `recipient_key_index` exists on the recipient identity.
/// - Key type is compatible (`ECDSA_SECP256K1` or `ECDSA_HASH160`).
/// - Key purpose is `DECRYPTION`, `ENCRYPTION`, `AUTHENTICATION` or
///   `TRANSFER` — the node-operational purposes (`SYSTEM`, `VOTING`,
///   `OWNER`) are flagged as a `purpose_mismatch`.
/// - Key is not disabled.
///
/// The accepted sets live in `dash_sdk::platform::dashpay` as
/// `*_key_purpose_is_acceptable_on_receive`, deliberately separate from the
/// stricter `recipient_key_purpose_is_valid` that governs the requests we
/// *mint*: accepting history is not the same decision as choosing a key for a
/// new document, and only the latter can still practice key separation.
///
/// A failure whose *only* cause is a purpose mismatch sets
/// [`ContactRequestValidation::purpose_mismatch`], signalling callers to skip
/// (and retry) rather than permanently break the channel.
pub fn validate_contact_request(
    sender_identity: &Identity,
    sender_key_index: u32,
    recipient_identity: &Identity,
    recipient_key_index: u32,
) -> ContactRequestValidation {
    let mut validation = validate_sender_key(sender_identity, sender_key_index);
    validation.merge(validate_recipient_key(
        recipient_identity,
        recipient_key_index,
    ));
    validation
}

/// Validate the key of `identity` a key exchange was written to: the key its
/// `recipientKeyIndex` names, which opens its ciphertext. What a wallet checks before it
/// opens an exchange another identity wrote to it, as it does when it reads a contact request
/// that names the exchange (a `contactRequestV2` document, protocol version 16).
/// `written_at` is the exchange's `$createdAt`.
///
/// - the key exists on the identity (an absent key is retryable: identities gain keys),
/// - its type is `ML_KEM_768_ECDH_P384` (a hard error: no other type opens the ciphertext,
///   and consensus does not check the type),
/// - it was not disabled when the exchange was written (a hard error).
///
/// A key disabled after the exchange was written still opens it, and what the exchange
/// keyed stays readable: a wallet restored after its owner rotated the key reads the requests
/// confirmed before. Only a new write avoids such an exchange
/// (`KeyExchange::is_usable_for_new_documents_in`). Consensus refuses an exchange to a key
/// already disabled, so that error is a defense against a document that should not exist; an
/// exchange without a `$createdAt` is read as written before the key was disabled.
///
/// Its purpose and its bounds are not checked: consensus stores an exchange only to a
/// DECRYPTION key bound to the `keyExchange` document type.
pub(crate) fn validate_key_exchange_key(
    identity: &Identity,
    key_index: u32,
    written_at: Option<TimestampMillis>,
) -> ContactRequestValidation {
    let mut validation = ContactRequestValidation::new();
    match identity.get_public_key_by_id(key_index) {
        Some(key) => {
            if key.key_type() != KeyType::ML_KEM_768_ECDH_P384 {
                validation.add_error(format!(
                    "Key {key_index} has type {:?}, but a key exchange is written to an \
                     ML_KEM_768_ECDH_P384 key",
                    key.key_type(),
                ));
            }
            if let Some(disabled_at) = key.disabled_at() {
                match written_at {
                    Some(written_at) if disabled_at <= written_at => {
                        validation.add_error(format!(
                            "Key {key_index} was disabled (at timestamp {disabled_at}) before \
                             the key exchange was written (at {written_at})",
                        ));
                    }
                    _ => validation.add_warning(format!(
                        "Key {key_index} has been disabled (at timestamp {disabled_at}) since \
                         the key exchange was written: read as history",
                    )),
                }
            }
        }
        None => {
            validation.add_absent_key_error(format!(
                "Key index {key_index} was not found on identity {}",
                identity.id(),
            ));
        }
    }
    validation
}

/// The sender half of [`validate_contact_request`] — the checks that need the
/// **counterparty's** identity.
///
/// Crate-private: external callers go through the complete
/// [`validate_contact_request`] contract. Split out so the deferred-crypto
/// drain can run the recipient half first — see [`validate_recipient_key`] for
/// why that ordering matters, and what it changes for a mixed failure.
pub(crate) fn validate_sender_key(
    sender_identity: &Identity,
    sender_key_index: u32,
) -> ContactRequestValidation {
    let mut validation = ContactRequestValidation::new();

    match sender_identity.get_public_key_by_id(sender_key_index) {
        Some(key) => {
            // Must be ECDSA_SECP256K1 for ECDH.
            if key.key_type() != KeyType::ECDSA_SECP256K1 {
                validation.add_error(format!(
                    "Sender key {} has type {:?}, but ECDSA_SECP256K1 is required for ECDH",
                    sender_key_index,
                    key.key_type(),
                ));
            }

            // ENCRYPTION is the modern convention; legacy dashj documents
            // reference an AUTHENTICATION key. Both are accepted on receive —
            // the document is immutable, so rejecting it is a permanent
            // sentence on a contact the user cannot appeal. Anything else is
            // still a non-permanent purpose mismatch (skip and retry).
            if !sender_key_purpose_is_acceptable_on_receive(key.purpose()) {
                validation.add_purpose_error(format!(
                    "Sender key {} has purpose {:?}, but ENCRYPTION or AUTHENTICATION is \
                     required for contact requests",
                    sender_key_index,
                    key.purpose(),
                ));
            }

            // Must not be disabled.
            if let Some(disabled_at) = key.disabled_at() {
                validation.add_error(format!(
                    "Sender key {} is disabled (at timestamp {})",
                    sender_key_index, disabled_at,
                ));
            }
        }
        None => {
            validation.add_absent_key_error(format!(
                "Sender key index {} not found on identity {}",
                sender_key_index,
                sender_identity.id(),
            ));
        }
    }

    validation
}

/// The recipient half of [`validate_contact_request`] — the checks that need
/// only **our own** identity, which is always already resident.
///
/// Split out because the deferred-crypto drain would otherwise pay a Platform
/// round trip (`Identity::fetch` of the contact) before it could discover that
/// the request is unusable for a reason it could have known locally. A
/// purpose-rejected entry stays queued by design — the policy, not the
/// immutable document, is what might change — so that fetch was repeating on
/// every sweep, forever. Mainnet logs from one wallet show 27 contacts and 396
/// such fetch-then-reject cycles in a single session. Running this half first
/// costs nothing and removes the network entirely from that loop.
///
/// # What this changes for a MIXED failure
///
/// Deciding on this half alone is a real policy change, not just a reordering.
/// When our key is purpose-rejected AND the sender's key carries a hard fault
/// (missing / disabled / wrong type), the composed [`validate_contact_request`]
/// would merge both, see `hard_error`, and mark the channel permanently
/// broken. Stopping here classifies it purpose-only and leaves it queued.
///
/// That is the intended outcome. The `hard_error` precedence exists to stop a
/// genuinely permanent fault from becoming a retry-forever loop — but the
/// forever-loop it guards against was expensive precisely because each retry
/// fetched. With the fetch gone, a purpose-rejected entry costs a map lookup
/// per sweep, while marking the channel broken is unappealable by the user:
/// only a fresh request from the CONTACT clears it. Deferring the broken mark
/// until the fault is one we can see locally trades a cheap retry for an
/// irreversible one. A sender-side hard fault still marks the channel broken
/// the moment our own key stops being the blocker.
pub(crate) fn validate_recipient_key(
    recipient_identity: &Identity,
    recipient_key_index: u32,
) -> ContactRequestValidation {
    let mut validation = ContactRequestValidation::new();

    match recipient_identity.get_public_key_by_id(recipient_key_index) {
        Some(key) => {
            // Must be an ECDSA variant for ECDH compatibility.
            match key.key_type() {
                KeyType::ECDSA_SECP256K1 => {
                    // Ideal type for contact requests.
                }
                KeyType::ECDSA_HASH160 => {
                    validation.add_warning(format!(
                        "Recipient key {} is ECDSA_HASH160; full public key is needed for ECDH — \
                         ensure the full key is available",
                        recipient_key_index,
                    ));
                }
                other => {
                    validation.add_error(format!(
                        "Recipient key {} has type {:?}, which is not compatible with ECDH",
                        recipient_key_index, other,
                    ));
                }
            }

            // Four honest cohorts reach this point: the newest references our
            // DECRYPTION key, the mobile population our ENCRYPTION key, and
            // the legacy Android/dashj population our AUTHENTICATION (key ids
            // 0-2) or TRANSFER (key id 3) key. Purpose is not a security
            // boundary here — ECDH is defined over the secp256k1 keypair and
            // DIP-9 indexes the identity-key tree by type and id, never by
            // purpose — so the type and disabled-key gates around this block
            // are what actually protect the derivation. The node-operational
            // purposes (SYSTEM/VOTING/OWNER) stay out — nothing on chain
            // references them for DashPay — and remain a non-permanent purpose
            // mismatch: skip and retry, never break the channel, so a later
            // evidence-driven widening can still pick those contacts up.
            if !recipient_key_purpose_is_acceptable_on_receive(key.purpose()) {
                validation.add_purpose_error(format!(
                    "Recipient key {} has purpose {:?}, which is not accepted for contact \
                     requests",
                    recipient_key_index,
                    key.purpose(),
                ));
            }

            // Must not be disabled.
            if let Some(disabled_at) = key.disabled_at() {
                validation.add_error(format!(
                    "Recipient key {} is disabled (at timestamp {})",
                    recipient_key_index, disabled_at,
                ));
            }
        }
        None => {
            validation.add_absent_key_error(format!(
                "Recipient key index {} not found on identity {}",
                recipient_key_index,
                recipient_identity.id(),
            ));
        }
    }

    validation
}

/// Legacy: whether a derived compressed secp256k1 public key binds to the on-chain key data
/// `expected_key_data`, decided from its length alone. Kept unchanged for Rust callers that hold
/// only the derived public key; nothing in the workspace calls it any more, and it is not the
/// rule the wallet applies now.
///
/// `derived_pubkey` is the 33-byte compressed pubkey re-derived at a breadcrumb path
/// (`ExtendedPubKey::from_priv(..).public_key.to_compressed()`). `expected_key_data` is
/// discriminated by length:
///
/// - **33 bytes** (an `ECDSA_SECP256K1` key stored compressed): binds iff the two byte strings
///   are equal;
/// - **20 bytes** (an `ECDSA_HASH160` key): binds iff `ripemd160_sha256` of the compressed
///   pubkey equals them;
/// - **any other length**, including an `ECDSA_SECP256K1` key stored uncompressed (65 bytes),
///   which dpp's ownership checks accept: `false`.
///
/// Migrating, by the on-chain key's type:
///
/// - with the private key, for either type:
///   `KeyType::private_key_matches_public_key_data`, the rule the resolver's binding applies;
/// - with only the public point, for `ECDSA_SECP256K1`:
///   `dpp::identity::identity_public_key::ecdsa_secp256k1_point_matches_key_data`, which also
///   accepts the uncompressed encoding;
/// - with only the public point, for `ECDSA_HASH160`: compare `expected_key_data` with
///   `dpp::util::hash::ripemd160_sha256` of the compressed pubkey, as this function does.
#[deprecated(
    since = "5.2.0",
    note = "decides from the length of `expected_key_data` alone, without the key type, and \
            refuses an uncompressed (65-byte) ECDSA_SECP256K1 key; use \
            `KeyType::private_key_matches_public_key_data` with the private key, or, with the \
            public point, `dpp::identity::identity_public_key::ecdsa_secp256k1_point_matches_key_data` \
            for ECDSA_SECP256K1 and `ripemd160_sha256` of the compressed point for ECDSA_HASH160"
)]
pub fn pubkey_binds_expected_key_data(derived_pubkey: &[u8; 33], expected_key_data: &[u8]) -> bool {
    use dpp::util::hash::ripemd160_sha256;
    match expected_key_data.len() {
        33 => derived_pubkey.as_slice() == expected_key_data,
        20 => ripemd160_sha256(derived_pubkey.as_slice()).as_slice() == expected_key_data,
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{IdentityPublicKey, IdentityV0, KeyType, Purpose, SecurityLevel};
    use dpp::prelude::Identifier;
    use std::collections::BTreeMap;

    fn make_key(id: u32, key_type: KeyType, purpose: Purpose) -> IdentityPublicKey {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            key_type,
            purpose,
            security_level: SecurityLevel::MEDIUM,
            contract_bounds: None,
            read_only: false,
            data: dpp::platform_value::BinaryData::new(vec![0x02; 33]),
            disabled_at: None,
        })
    }

    fn make_identity(keys: Vec<IdentityPublicKey>) -> Identity {
        let mut key_map = BTreeMap::new();
        for k in keys {
            key_map.insert(k.id(), k);
        }
        Identity::V0(IdentityV0 {
            id: Identifier::from([0xAA; 32]),
            public_keys: key_map,
            balance: 0,
            revision: 0,
        })
    }

    /// The key a key exchange was written to is an `ML_KEM_768_ECDH_P384` key, whatever
    /// its purpose: consensus holds the purpose, and the private key opens the ciphertext.
    #[test]
    fn should_accept_an_enabled_ml_kem_key_for_a_key_exchange() {
        for purpose in [Purpose::DECRYPTION, Purpose::ENCRYPTION] {
            let identity = make_identity(vec![make_key(8, KeyType::ML_KEM_768_ECDH_P384, purpose)]);
            let result = validate_key_exchange_key(&identity, 8, Some(1_700_000_000_000));
            assert!(result.is_valid, "errors: {:?}", result.errors);
        }
    }

    /// A key of another type cannot open the ciphertext, and a disabled key is one its owner
    /// took out of use: both are permanent. A key the identity does not have yet is not,
    /// since identities gain keys.
    #[test]
    fn should_refuse_a_key_exchange_written_to_a_key_that_cannot_open_it() {
        let classical = make_identity(vec![make_key(
            8,
            KeyType::ECDSA_SECP256K1,
            Purpose::DECRYPTION,
        )]);
        let wrong_type = validate_key_exchange_key(&classical, 8, None);
        assert!(!wrong_type.is_valid);
        assert!(wrong_type.is_permanent());
        assert!(!wrong_type.is_purpose_only());

        let mut disabled_key = make_key(8, KeyType::ML_KEM_768_ECDH_P384, Purpose::DECRYPTION);
        if let IdentityPublicKey::V0(key) = &mut disabled_key {
            key.disabled_at = Some(1_700_000_000_000);
        }
        let disabled_identity = make_identity(vec![disabled_key]);
        let disabled_before =
            validate_key_exchange_key(&disabled_identity, 8, Some(1_700_000_000_001));
        assert!(!disabled_before.is_valid);
        assert!(disabled_before.is_permanent());

        let ml_kem = make_identity(vec![make_key(
            8,
            KeyType::ML_KEM_768_ECDH_P384,
            Purpose::DECRYPTION,
        )]);
        let absent = validate_key_exchange_key(&ml_kem, 9, None);
        assert!(!absent.is_valid);
        assert!(
            !absent.is_permanent(),
            "a key the identity may still gain is retried"
        );
    }

    /// A key disabled after the exchange was written still opens it: a wallet restored after
    /// its owner rotated the key reads the requests confirmed before, with a warning. An
    /// exchange without a `$createdAt` is read the same way.
    #[test]
    fn should_read_a_key_exchange_whose_key_was_disabled_after_it_was_written() {
        let mut disabled_key = make_key(8, KeyType::ML_KEM_768_ECDH_P384, Purpose::DECRYPTION);
        if let IdentityPublicKey::V0(key) = &mut disabled_key {
            key.disabled_at = Some(1_700_000_000_000);
        }
        let identity = make_identity(vec![disabled_key]);
        for written_at in [Some(1_699_999_999_999), None] {
            let result = validate_key_exchange_key(&identity, 8, written_at);
            assert!(result.is_valid, "{written_at:?}: {:?}", result.errors);
            assert_eq!(result.warnings.len(), 1, "{written_at:?}");
        }
    }

    #[test]
    fn test_valid_request() {
        let sender = make_identity(vec![make_key(
            0,
            KeyType::ECDSA_SECP256K1,
            Purpose::ENCRYPTION,
        )]);
        let recipient = make_identity(vec![make_key(
            0,
            KeyType::ECDSA_SECP256K1,
            Purpose::DECRYPTION,
        )]);

        let result = validate_contact_request(&sender, 0, &recipient, 0);
        assert!(result.is_valid, "errors: {:?}", result.errors);
        assert!(result.errors.is_empty());
    }

    #[test]
    fn test_sender_key_missing() {
        let sender = make_identity(vec![]);
        let recipient = make_identity(vec![make_key(
            0,
            KeyType::ECDSA_SECP256K1,
            Purpose::DECRYPTION,
        )]);

        let result = validate_contact_request(&sender, 0, &recipient, 0);
        assert!(!result.is_valid);
        assert!(result.errors.iter().any(|e| e.contains("not found")));
    }

    #[test]
    fn test_sender_wrong_key_type() {
        let sender = make_identity(vec![make_key(0, KeyType::BLS12_381, Purpose::ENCRYPTION)]);
        let recipient = make_identity(vec![make_key(
            0,
            KeyType::ECDSA_SECP256K1,
            Purpose::DECRYPTION,
        )]);

        let result = validate_contact_request(&sender, 0, &recipient, 0);
        assert!(!result.is_valid);
        assert!(result.errors.iter().any(|e| e.contains("ECDSA_SECP256K1")));
    }

    #[test]
    fn test_sender_wrong_purpose() {
        // VOTING, not AUTHENTICATION: the legacy dashj cohort pairs an
        // AUTHENTICATION sender key with an AUTHENTICATION recipient key and
        // is accepted on receive, so AUTHENTICATION does not exercise
        // the sender-side rejection this test is about.
        let sender = make_identity(vec![make_key(0, KeyType::ECDSA_SECP256K1, Purpose::VOTING)]);
        let recipient = make_identity(vec![make_key(
            0,
            KeyType::ECDSA_SECP256K1,
            Purpose::DECRYPTION,
        )]);

        let result = validate_contact_request(&sender, 0, &recipient, 0);
        assert!(!result.is_valid);
        assert!(result.errors.iter().any(|e| e.contains("ENCRYPTION")));
    }

    #[test]
    fn test_recipient_key_missing() {
        let sender = make_identity(vec![make_key(
            0,
            KeyType::ECDSA_SECP256K1,
            Purpose::ENCRYPTION,
        )]);
        let recipient = make_identity(vec![]);

        let result = validate_contact_request(&sender, 0, &recipient, 5);
        assert!(!result.is_valid);
        assert!(result
            .errors
            .iter()
            .any(|e| e.contains("Recipient key index 5")));
    }

    #[test]
    fn test_recipient_incompatible_key_type() {
        let sender = make_identity(vec![make_key(
            0,
            KeyType::ECDSA_SECP256K1,
            Purpose::ENCRYPTION,
        )]);
        let recipient = make_identity(vec![make_key(0, KeyType::BLS12_381, Purpose::DECRYPTION)]);

        let result = validate_contact_request(&sender, 0, &recipient, 0);
        assert!(!result.is_valid);
        assert!(result
            .errors
            .iter()
            .any(|e| e.contains("not compatible with ECDH")));
    }

    #[test]
    fn test_disabled_sender_key() {
        let mut key = make_key(0, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION);
        key.set_disabled_at(12345);
        let sender = make_identity(vec![key]);
        let recipient = make_identity(vec![make_key(
            0,
            KeyType::ECDSA_SECP256K1,
            Purpose::DECRYPTION,
        )]);

        let result = validate_contact_request(&sender, 0, &recipient, 0);
        assert!(!result.is_valid);
        assert!(result.errors.iter().any(|e| e.contains("disabled")));
    }

    #[test]
    fn test_merge() {
        let mut a = ContactRequestValidation::new();
        a.add_warning("warn1".to_string());

        let mut b = ContactRequestValidation::new();
        b.add_error("err1".to_string());

        a.merge(b);
        assert!(!a.is_valid);
        assert_eq!(a.errors.len(), 1);
        assert_eq!(a.warnings.len(), 1);
    }

    // -----------------------------------------------------------------------
    // Key-purpose alignment. The verified testnet reality
    // (368 on-chain docs): the dominant mobile cohort
    // references an UNBOUND ENCRYPTION key for BOTH senderKeyIndex and
    // recipientKeyIndex (mobile identities carry no DECRYPTION key); the
    // newest cohort uses bound ENCRYPTION(sender)/DECRYPTION(recipient).
    // Consensus enforces neither purpose nor boundedness, and mainnet adds a
    // third, legacy Android/dashj cohort referencing AUTHENTICATION/TRANSFER
    // keys. So the validator accepts ENCRYPTION-or-AUTHENTICATION for the
    // sender and everything but the node-operational purposes for the
    // recipient, while keeping the
    // ECDSA type gate and the disabled-key check — those are the checks that
    // actually protect the ECDH.
    // -----------------------------------------------------------------------

    /// Mobile-cohort shape: sender references an ENCRYPTION key, recipient
    /// (our key) is ALSO an ENCRYPTION key (mobile identities have no
    /// DECRYPTION key). This must pass. The companion AUTHENTICATION test
    /// below pins the recipient-purpose gate: without that gate an
    /// AUTHENTICATION recipient key is silently accepted (it "passes" for
    /// the wrong reason).
    #[test]
    fn mobile_cohort_recipient_encryption_key_is_accepted() {
        let sender = make_identity(vec![make_key(
            2,
            KeyType::ECDSA_SECP256K1,
            Purpose::ENCRYPTION,
        )]);
        let recipient = make_identity(vec![make_key(
            2,
            KeyType::ECDSA_SECP256K1,
            Purpose::ENCRYPTION,
        )]);

        let result = validate_contact_request(&sender, 2, &recipient, 2);
        assert!(
            result.is_valid,
            "mobile-cohort ENC/ENC request must validate, errors: {:?}",
            result.errors
        );
        assert!(!result.purpose_mismatch);
    }

    /// Legacy Android/dashj shape: the inbound request references OUR
    /// AUTHENTICATION or TRANSFER key. Both must validate.
    ///
    /// This is the regression guard for the mainnet bug where 27 of a
    /// wallet's 29 contacts — every one established before the iOS client
    /// existed — were permanently unpayable. The deferred account build kept
    /// failing `key-purpose mismatch`, so `send_payment` found no
    /// `DashpayExternalAccount` and the user saw "call
    /// register_external_contact_account first" forever. The documents are
    /// immutable: no user action could have fixed it.
    #[test]
    fn legacy_dashj_recipient_key_purposes_are_accepted() {
        for purpose in [Purpose::AUTHENTICATION, Purpose::TRANSFER] {
            let sender = make_identity(vec![make_key(
                0,
                KeyType::ECDSA_SECP256K1,
                Purpose::ENCRYPTION,
            )]);
            let recipient = make_identity(vec![make_key(0, KeyType::ECDSA_SECP256K1, purpose)]);

            let result = validate_contact_request(&sender, 0, &recipient, 0);
            assert!(
                result.is_valid,
                "a {purpose:?} recipient key must be accepted from an immutable on-chain \
                 document, errors: {:?}",
                result.errors
            );
            assert!(!result.purpose_mismatch);
        }
    }

    /// The whole legacy pair — AUTHENTICATION sender against AUTHENTICATION
    /// recipient — is the exact shape 15 of the logged mainnet failures took.
    #[test]
    fn legacy_dashj_authentication_pair_is_accepted() {
        let sender = make_identity(vec![make_key(
            1,
            KeyType::ECDSA_SECP256K1,
            Purpose::AUTHENTICATION,
        )]);
        let recipient = make_identity(vec![make_key(
            1,
            KeyType::ECDSA_SECP256K1,
            Purpose::AUTHENTICATION,
        )]);

        let result = validate_contact_request(&sender, 1, &recipient, 1);
        assert!(result.is_valid, "errors: {:?}", result.errors);
        assert!(!result.purpose_mismatch);
    }

    /// A key id the identity does not have **yet** must not be permanent.
    ///
    /// Identities gain keys — that is what the DashPay enablement flow does,
    /// and dashwallet-ios#981 exists to notice it happening on another device.
    /// A `contactRequest` clears consensus without consensus checking anything
    /// about the keys it names, and it can never be re-minted, so recording
    /// "we have no key 5 today" as a permanent verdict ends a relationship over
    /// a gap that may close on its own — and only the CONTACT can clear the
    /// flag, so the user cannot appeal it.
    #[test]
    fn an_absent_key_is_not_a_permanent_fault() {
        let sender = make_identity(vec![make_key(
            0,
            KeyType::ECDSA_SECP256K1,
            Purpose::ENCRYPTION,
        )]);
        let recipient = make_identity(vec![]);

        let result = validate_contact_request(&sender, 0, &recipient, 0);
        assert!(!result.is_valid, "an absent key still fails validation");
        assert!(
            !result.is_permanent(),
            "but it must be retryable: the identity can gain the key later"
        );
    }

    /// A key type that cannot do ECDH is permanent — a key's type is fixed for
    /// its lifetime, so no future state makes this request usable.
    #[test]
    fn a_non_ecdh_key_type_is_a_permanent_fault() {
        let sender = make_identity(vec![make_key(
            0,
            KeyType::ECDSA_SECP256K1,
            Purpose::ENCRYPTION,
        )]);
        let recipient = make_identity(vec![make_key(0, KeyType::BLS12_381, Purpose::ENCRYPTION)]);

        let result = validate_contact_request(&sender, 0, &recipient, 0);
        assert!(!result.is_valid);
        assert!(
            result.is_permanent(),
            "a BLS key can never do secp256k1 ECDH, so this one may break the channel"
        );
    }

    /// The node-operational purposes are the ones still refused for a
    /// recipient key — and they must stay a non-permanent purpose mismatch, so
    /// a future evidence-driven widening can still pick those contacts up
    /// instead of finding them broken.
    #[test]
    fn recipient_node_operational_key_is_rejected_as_purpose_mismatch() {
        let sender = make_identity(vec![make_key(
            0,
            KeyType::ECDSA_SECP256K1,
            Purpose::ENCRYPTION,
        )]);
        for purpose in [Purpose::SYSTEM, Purpose::VOTING, Purpose::OWNER] {
            let recipient = make_identity(vec![make_key(0, KeyType::ECDSA_SECP256K1, purpose)]);

            let result = validate_contact_request(&sender, 0, &recipient, 0);
            assert!(
                !result.is_valid,
                "a {purpose:?} recipient key must be rejected"
            );
            assert!(
                result.purpose_mismatch && !result.hard_error,
                "{purpose:?} must be a PURPOSE mismatch (non-permanent skip), not a hard failure"
            );
        }
    }

    /// Sender ENCRYPTION + recipient DECRYPTION (our existing convention,
    /// the newest 2026 cohort) still validates and is not a purpose mismatch.
    #[test]
    fn bound_convention_enc_dec_still_validates() {
        let sender = make_identity(vec![make_key(
            4,
            KeyType::ECDSA_SECP256K1,
            Purpose::ENCRYPTION,
        )]);
        let recipient = make_identity(vec![make_key(
            5,
            KeyType::ECDSA_SECP256K1,
            Purpose::DECRYPTION,
        )]);

        let result = validate_contact_request(&sender, 4, &recipient, 5);
        assert!(result.is_valid, "errors: {:?}", result.errors);
        assert!(!result.purpose_mismatch);
    }

    /// A sender purpose outside the accepted set stays a purpose mismatch —
    /// the classification flag must be set so the sweep/accept paths skip
    /// rather than permanently break the channel. TRANSFER stands in for
    /// AUTHENTICATION here: the latter is now an accepted legacy shape, but
    /// no observed document puts TRANSFER on the sender side.
    #[test]
    fn unaccepted_sender_purpose_is_a_purpose_mismatch() {
        let sender = make_identity(vec![make_key(
            0,
            KeyType::ECDSA_SECP256K1,
            Purpose::TRANSFER,
        )]);
        let recipient = make_identity(vec![make_key(
            0,
            KeyType::ECDSA_SECP256K1,
            Purpose::DECRYPTION,
        )]);

        let result = validate_contact_request(&sender, 0, &recipient, 0);
        assert!(!result.is_valid);
        assert!(
            result.purpose_mismatch,
            "a sender purpose mismatch must be flagged so the channel is not permanently broken"
        );
    }

    /// A NON-purpose failure (wrong key type) must NOT set `purpose_mismatch`
    /// — it stays a hard/permanent failure that breaks the channel.
    #[test]
    fn wrong_key_type_is_not_a_purpose_mismatch() {
        let sender = make_identity(vec![make_key(0, KeyType::BLS12_381, Purpose::ENCRYPTION)]);
        let recipient = make_identity(vec![make_key(
            0,
            KeyType::ECDSA_SECP256K1,
            Purpose::DECRYPTION,
        )]);

        let result = validate_contact_request(&sender, 0, &recipient, 0);
        assert!(!result.is_valid);
        assert!(
            !result.purpose_mismatch,
            "a key-TYPE failure is permanent, not a purpose mismatch"
        );
    }

    /// **#5 — a purpose mismatch that co-occurs with a hard error must NOT be
    /// downgraded to a skip.** `add_purpose_error` flags `purpose_mismatch`
    /// even when a genuinely-permanent hard error (disabled / missing /
    /// wrong-type key) is also present; reading the bare flag to decide
    /// skip-vs-break would mask that permanent fault into a retry-forever
    /// loop. `is_purpose_only()` is the correct gate.
    #[test]
    fn purpose_mismatch_with_hard_error_is_not_purpose_only() {
        let mut v = ContactRequestValidation::new();
        v.add_purpose_error("recipient key purpose is AUTHENTICATION".into());
        v.add_error("sender key is disabled".into());

        assert!(!v.is_valid);
        assert!(v.purpose_mismatch, "the purpose flag is still raised");
        assert!(
            !v.is_purpose_only(),
            "a purpose mismatch alongside a hard error is NOT purpose-only — must stay permanent"
        );
    }

    /// A lone purpose mismatch IS purpose-only → skippable.
    #[test]
    fn lone_purpose_mismatch_is_purpose_only() {
        let mut v = ContactRequestValidation::new();
        v.add_purpose_error("recipient key purpose is AUTHENTICATION".into());
        assert!(v.is_purpose_only());
    }

    /// A lone hard error is never purpose-only.
    #[test]
    fn lone_hard_error_is_not_purpose_only() {
        let mut v = ContactRequestValidation::new();
        v.add_error("sender key is disabled".into());
        assert!(!v.is_purpose_only());
    }

    /// `merge` must carry the `hard_error` flag so a hard fault in a merged
    /// sub-result can't be lost (which would re-open the masking bug).
    #[test]
    fn merge_propagates_hard_error() {
        let mut a = ContactRequestValidation::new();
        a.add_purpose_error("purpose".into());
        let mut b = ContactRequestValidation::new();
        b.add_error("hard".into());
        a.merge(b);
        assert!(a.purpose_mismatch);
        assert!(a.hard_error);
        assert!(!a.is_purpose_only());
    }
}

#[cfg(test)]
#[allow(deprecated)]
mod pubkey_binding_tests {
    use super::*;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{IdentityPublicKey, Purpose, SecurityLevel};

    /// Derive the compressed secp256k1 pubkey (`[u8; 33]`) for a fixed
    /// in-range scalar — the shape a breadcrumb re-derivation produces.
    fn fixed_scalar_and_compressed_pubkey() -> ([u8; 32], [u8; 33]) {
        use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey as SecretKey;
        let mut scalar = [0u8; 32];
        scalar[31] = 7;
        let sk = SecretKey::from_bytes(&scalar).expect("in-range scalar");
        let pubkey = sk.public_key().to_compressed();
        (scalar, pubkey)
    }

    #[test]
    fn binds_matching_33_byte_pubkey() {
        let (_scalar, pubkey) = fixed_scalar_and_compressed_pubkey();
        assert!(pubkey_binds_expected_key_data(&pubkey, &pubkey));
    }

    #[test]
    fn rejects_wrong_33_byte_pubkey() {
        let (_scalar, pubkey) = fixed_scalar_and_compressed_pubkey();
        // A syntactically valid compressed-pubkey prefix, wrong key.
        let wrong = [0x02u8; 33];
        assert!(!pubkey_binds_expected_key_data(&pubkey, &wrong));
    }

    #[test]
    fn binds_matching_20_byte_hash() {
        use dpp::util::hash::ripemd160_sha256;
        let (_scalar, pubkey) = fixed_scalar_and_compressed_pubkey();
        let hash = ripemd160_sha256(&pubkey);
        assert!(pubkey_binds_expected_key_data(&pubkey, &hash));
    }

    #[test]
    fn rejects_wrong_20_byte_hash() {
        use dpp::util::hash::ripemd160_sha256;
        let (_scalar, pubkey) = fixed_scalar_and_compressed_pubkey();
        // ripemd160_sha256 of an unrelated pubkey — valid-shaped, wrong hash.
        let wrong = ripemd160_sha256(&[0x03u8; 33]);
        assert!(!pubkey_binds_expected_key_data(&pubkey, &wrong));
    }

    /// An expected length that is neither 33 nor 20 must fail closed — never
    /// silently bind (guards a caller passing a 32-byte scalar or a 65-byte
    /// uncompressed key by mistake).
    #[test]
    fn malformed_expected_length_fails_closed() {
        let (_scalar, pubkey) = fixed_scalar_and_compressed_pubkey();
        assert!(!pubkey_binds_expected_key_data(&pubkey, &[0x02u8; 32]));
        assert!(!pubkey_binds_expected_key_data(&pubkey, &[0x02u8; 65]));
        assert!(!pubkey_binds_expected_key_data(&pubkey, &[]));
    }

    /// The pubkey-only binding decision is byte-for-byte identical to
    /// `IdentityPublicKey::validate_private_key_bytes` (which decides from the
    /// secret scalar) for both ECDSA representations — the guarantee that the
    /// FFI sign-time binding cannot drift from the discovery-time ownership
    /// decision. Mirrors `discovery.rs::pubkey_verify_matches_scalar_verify_*`.
    #[test]
    fn binding_matches_validate_private_key_bytes_for_both_ecdsa_types() {
        use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
        use dpp::util::hash::ripemd160_sha256;

        let network = dashcore::Network::Testnet;
        let (scalar, pubkey) = fixed_scalar_and_compressed_pubkey();

        // ECDSA_SECP256K1: on-chain data = the 33-byte compressed pubkey.
        let secp_key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: dpp::platform_value::BinaryData::new(pubkey.to_vec()),
            disabled_at: None,
        });
        // ECDSA_HASH160: on-chain data = ripemd160_sha256 of the pubkey.
        let hash160_key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 1,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::ECDSA_HASH160,
            read_only: false,
            data: dpp::platform_value::BinaryData::new(ripemd160_sha256(&pubkey).to_vec()),
            disabled_at: None,
        });

        for key in [&secp_key, &hash160_key] {
            let expected = key.data().as_slice();
            let scalar_decision = key
                .validate_private_key_bytes(&scalar, network)
                .unwrap_or(false);
            let pubkey_decision = pubkey_binds_expected_key_data(&pubkey, expected);
            assert_eq!(
                scalar_decision,
                pubkey_decision,
                "pubkey-binding diverged from validate_private_key_bytes for {:?}",
                key.key_type()
            );
            assert!(pubkey_decision, "the correct key must bind");
        }
    }
}
