//! Cryptographic utilities for Dash Platform (DIP-15)
//!
//! This crate implements the Diffie-Hellman key exchange and encryption/decryption
//! operations as specified in DIP-15 for secure communication between Dash identities.
//!
//! The DIP-15 surface is split by concern:
//! - [`ecdh`] — ECDH shared-secret derivation.
//! - [`aes`] — AES-256-CBC primitives shared by the encrypted fields.
//! - [`compact_xpub`] — the 69-byte compact xpub (`encryptedPublicKey`) + its encryption.
//! - [`account_label`] — `encryptedAccountLabel`.
//! - [`contact_info`] — `contactInfo` (`encToUserId` + `privateData`).
//! - [`account_reference`] — the masked `accountReference`.
//! - [`contact_request_v2`]: the masked account reference and the entry salt of a DashPay contact
//!   request through a key exchange, and the key and proof of a contact code for one.
//! - [`key_exchange`]: the private key exchange entry (format version 1), its routing and the
//!   key of each use of its secret.
//! - [`private_document_envelope`] — the standard private document envelope (version 1).
//! - [`shielded_address`]: `encryptedShieldedAddress` and the per-contact index rule.
//! - [`error`] — the shared [`CryptoError`].
//!
//! Every public item is re-exported at the crate root, so the API is flat
//! (`platform_encryption::derive_shared_key_ecdh`, etc.) regardless of module.

mod account_label;
mod account_reference;
mod aes;
mod compact_xpub;
mod contact_info;
mod contact_request_v2;
mod ecdh;
mod error;
mod key_exchange;
mod private_document_envelope;
mod private_document_exchange;
mod shielded_address;

pub use account_label::{decrypt_account_label, encrypt_account_label};
pub use account_reference::{
    account_reference_version, calculate_account_reference, unmask_account_reference,
    ACCOUNT_REFERENCE_VERSION_SHIFT,
};
pub use aes::{decrypt_aes_256_cbc, encrypt_aes_256_cbc};
pub use compact_xpub::{
    compact_xpub_bytes, decrypt_extended_public_key, encrypt_extended_public_key,
    parse_compact_xpub, CompactXpub, COMPACT_XPUB_LEN,
};
pub use contact_info::{
    decrypt_enc_to_user_id, decrypt_private_data, encrypt_enc_to_user_id, encrypt_private_data,
};
pub use contact_request_v2::{
    auto_accept_proof_expiry, AutoAcceptKey, ContactRequestV2Keys, AUTO_ACCEPT_KEY_CHILD,
    AUTO_ACCEPT_KEY_TYPE, AUTO_ACCEPT_LEN,
};
pub use ecdh::derive_shared_key_ecdh;
pub use error::CryptoError;
pub use key_exchange::{
    key_exchange_bucket, key_exchange_column, key_exchange_entry_parts, key_exchange_id,
    key_exchange_recovery, key_exchange_row, key_exchange_signing_message, key_exchange_use_key,
    open_key_exchange_body, open_key_exchange_recovery, seal_key_exchange_entry,
    KeyExchangeEntryParts, KeyExchangeEnvelopeError, KeyExchangeHeader, OpenedKeyExchangeBody,
    KEY_EXCHANGE_BUCKETS, KEY_EXCHANGE_ENTRY_LEN, KEY_EXCHANGE_FORMAT_VERSION,
    KEY_EXCHANGE_KEM_CIPHERTEXT_LEN, KEY_EXCHANGE_RECOVERY_LEN, KEY_EXCHANGE_SHARED_SECRET_LEN,
    KEY_EXCHANGE_SIGNATURE_LEN,
};
pub use private_document_envelope::{
    open_private_document_entry, private_document_outgoing_viewing_key,
    private_document_signing_data, recover_private_document_signer,
    recover_sent_private_document_entry, seal_private_document_entry,
    sign_private_document_signing_data, OpenedPrivateDocumentEntry, PrivateDocumentAuthMode,
    PrivateDocumentEnvelopeError, PrivateDocumentRecipient, PrivateDocumentRecipientKeys,
    PrivateDocumentSender, PrivateDocumentTarget, PRIVATE_DOCUMENT_ENVELOPE_BODY_HEADER_LEN,
    PRIVATE_DOCUMENT_ENVELOPE_OVERHEAD_LEN, PRIVATE_DOCUMENT_ENVELOPE_VERSION,
    PRIVATE_DOCUMENT_ENVELOPE_WRAPPER_LEN,
};
pub use private_document_exchange::{
    open_private_document_exchange_entry, private_document_exchange_entry_salt,
    private_document_exchange_entry_tag, private_document_exchange_tag,
    private_document_exchange_tag_key, seal_private_document_exchange_entry,
    PrivateDocumentExchangeError, PRIVATE_DOCUMENT_EXCHANGE_LOOKAHEAD,
    PRIVATE_DOCUMENT_EXCHANGE_MAX_ENTRY_LEN, PRIVATE_DOCUMENT_EXCHANGE_OVERHEAD_LEN,
    PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN, PRIVATE_DOCUMENT_EXCHANGE_TAG_LEN,
    PRIVATE_DOCUMENT_EXCHANGE_TRAILING, PRIVATE_DOCUMENT_EXCHANGE_VERSION,
};
pub use shielded_address::{
    decrypt_shielded_address, encrypt_shielded_address, is_shielded_contact_index,
    shielded_contact_index, shielded_contact_index_key, ENCRYPTED_SHIELDED_ADDRESS_LEN,
    SHIELDED_ADDRESS_LEN, SHIELDED_DIVERSIFIER_INDEX_LEN, SHIELDED_FULL_VIEWING_KEY_LEN,
};
