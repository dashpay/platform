//! Contact request between identities in DashPay
//!
//! This module provides the `ContactRequest` struct representing a one-way relationship
//! between a sender identity and a recipient identity.

use dpp::identity::TimestampMillis;
use dpp::prelude::{CoreBlockHeight, Identifier};

/// A contact request represents a one-way relationship between two identities
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ContactRequest {
    /// The unique id of the sender (owner of the contact request)
    pub sender_id: Identifier,

    /// The unique id of the recipient
    pub recipient_id: Identifier,

    /// The index of the sender's identity public key used for ECDH
    pub sender_key_index: u32,

    /// The index of the recipient's identity public key used for ECDH
    pub recipient_key_index: u32,

    /// Account reference (encrypted for the sender)
    pub account_reference: u32,

    /// Encrypted account label (optional)
    pub encrypted_account_label: Option<Vec<u8>>,

    /// Encrypted extended public key for receiving payments
    pub encrypted_public_key: Vec<u8>,

    /// Auto accept proof (optional)
    pub auto_accept_proof: Option<Vec<u8>>,

    /// Platform-assigned `$createdAtCoreBlockHeight` of the request document.
    ///
    /// Trusted as a scan checkpoint because Platform, not the sender, sets it.
    pub core_height_created_at: CoreBlockHeight,

    /// Timestamp when the contact request was created (milliseconds)
    pub created_at: TimestampMillis,

    /// The request's `encryptedShieldedAddress` as it stands on Platform: the
    /// sender's shielded payment address for this contact, under the request's
    /// shared key (DashPay v3, protocol version 15). `None` when the document
    /// has none. Kept as ciphertext because the key that opens it is only at
    /// hand when the contact's account is built, which can be a later launch.
    pub encrypted_shielded_address: Option<Vec<u8>>,

    /// The `kemCiphertext` of a hybrid contact request (a `contactRequestV2` document,
    /// protocol version 16): the ciphertext of the key encapsulation to the recipient's
    /// `ML_KEM_768_ECDH_P384` key, which the request's key comes from. `None` for a classical
    /// request, whose key is the DIP-15 shared key of the two secp256k1 keys. Kept because
    /// the request cannot be read again without it.
    #[cfg_attr(feature = "serde", serde(default))]
    pub kem_ciphertext: Option<Vec<u8>>,

    /// The `senderRecovery` of a hybrid contact request: the encapsulated secret sealed to
    /// its sender, with which the sender reads its own request again. `None` for a classical
    /// request.
    #[cfg_attr(feature = "serde", serde(default))]
    pub sender_recovery: Option<Vec<u8>>,
}

impl ContactRequest {
    /// Create a new contact request
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        sender_id: Identifier,
        recipient_id: Identifier,
        sender_key_index: u32,
        recipient_key_index: u32,
        account_reference: u32,
        encrypted_public_key: Vec<u8>,
        core_height_created_at: CoreBlockHeight,
        created_at: TimestampMillis,
    ) -> Self {
        Self {
            sender_id,
            recipient_id,
            sender_key_index,
            recipient_key_index,
            account_reference,
            encrypted_account_label: None,
            encrypted_public_key,
            auto_accept_proof: None,
            core_height_created_at,
            created_at,
            encrypted_shielded_address: None,
            kem_ciphertext: None,
            sender_recovery: None,
        }
    }

    /// Whether this is a hybrid contact request, a `contactRequestV2` document: it carries
    /// the ciphertext its key comes from. Its two key indexes then name
    /// `ML_KEM_768_ECDH_P384` keys, where a classical request's name secp256k1 ones.
    pub fn is_hybrid(&self) -> bool {
        self.kem_ciphertext.is_some()
    }

    /// Whether the request came as a private contact request (protocol
    /// version 15) rather than a `contactRequest` document. A document always
    /// carries its Platform-assigned `$createdAtCoreBlockHeight`, which
    /// DashPay requires and no Core chain puts at 0; a private request's entry
    /// carries none, so the wallet records it at 0.
    pub fn came_privately(&self) -> bool {
        self.core_height_created_at == 0
    }

    /// Check if this is an outgoing request for the given identity
    pub fn is_outgoing(&self, identity_id: &Identifier) -> bool {
        self.sender_id == *identity_id
    }

    /// Check if this is an incoming request for the given identity
    pub fn is_incoming(&self, identity_id: &Identifier) -> bool {
        self.recipient_id == *identity_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_contact_request() -> ContactRequest {
        ContactRequest::new(
            Identifier::from([1u8; 32]),
            Identifier::from([2u8; 32]),
            0,
            0,
            0,
            vec![0u8; 96],
            100000,
            1234567890,
        )
    }

    #[test]
    fn test_contact_request_creation() {
        let request = create_test_contact_request();

        assert_eq!(request.sender_id, Identifier::from([1u8; 32]));
        assert_eq!(request.recipient_id, Identifier::from([2u8; 32]));
        assert_eq!(request.sender_key_index, 0);
        assert_eq!(request.recipient_key_index, 0);
        assert_eq!(request.account_reference, 0);
        assert_eq!(request.encrypted_public_key.len(), 96);
        assert_eq!(request.core_height_created_at, 100000);
        assert_eq!(request.created_at, 1234567890);
    }

    #[test]
    fn test_is_outgoing() {
        let request = create_test_contact_request();
        let sender_id = Identifier::from([1u8; 32]);
        let other_id = Identifier::from([3u8; 32]);

        assert!(request.is_outgoing(&sender_id));
        assert!(!request.is_outgoing(&other_id));
    }

    #[test]
    fn test_is_incoming() {
        let request = create_test_contact_request();
        let recipient_id = Identifier::from([2u8; 32]);
        let other_id = Identifier::from([3u8; 32]);

        assert!(request.is_incoming(&recipient_id));
        assert!(!request.is_incoming(&other_id));
    }
}
