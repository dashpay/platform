//! Contact request between identities in DashPay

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

    /// Encrypted extended public key for receiving payments. Empty for a request that came
    /// through a key exchange, which has none ([`Self::came_through_key_exchange`]).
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
    /// shared key (DashPay v3, protocol version 15).
    pub encrypted_shielded_address: Option<Vec<u8>>,
}

/// The reference the shielded address of a request through a key exchange is derived at: 2^32 past
/// its account reference, which the older types never reach. The contact holds the secret such a
/// request is sealed under, so it could seal one of its own with an address an older request gave
/// it, and it would pass for the owner's.
#[cfg(any(feature = "shielded", test))]
pub(crate) fn key_exchange_address_reference(account_reference: u32) -> u64 {
    (1 << 32) | u64::from(account_reference)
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
        }
    }

    /// Whether the request came as a private contact request, of either version
    /// (protocol versions 15 and 16), rather than a `contactRequest` document.
    pub fn came_privately(&self) -> bool {
        self.core_height_created_at == 0
    }

    /// Whether the request came as a private contact request through a key exchange
    /// (`privateContactRequestV2`, protocol version 16). It gives no extended public key, so
    /// there is no Core account to pay its sender from, and its key indices name no key.
    pub fn came_through_key_exchange(&self) -> bool {
        self.came_privately() && self.encrypted_public_key.is_empty()
    }

    /// The reference the shielded address of this request is derived at
    /// (`platform_encryption::shielded_contact_index`).
    #[cfg(any(feature = "shielded", test))]
    pub(crate) fn shielded_address_reference(&self) -> u64 {
        if self.came_through_key_exchange() {
            key_exchange_address_reference(self.account_reference)
        } else {
            u64::from(self.account_reference)
        }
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
