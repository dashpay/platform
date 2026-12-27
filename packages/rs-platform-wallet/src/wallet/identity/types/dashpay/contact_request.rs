//! Contact request between identities in DashPay

use dpp::identity::TimestampMillis;
use dpp::prelude::{CoreBlockHeight, Identifier};

use crate::wallet::identity::crypto::auto_accept::formed_auto_accept_proof_expiry;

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
/// its account reference, which the older types never reach, so that it never gives a contact the
/// address an older request with the same reference gave it. Every wallet of a seed derives it so.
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

    /// Whether the request carries the proof of a contact code of its own kind
    /// ([`ContactCodeKind`](crate::ContactCodeKind)) that was valid when the request was sent, by the
    /// time Platform gave it. Whether the proof verifies is for the wallet that showed the code to say.
    ///
    /// Asked of a request just sent from a code: `false` where the code holds a key for the other kind
    /// ([`contact_code_kind`](crate::contact_code_kind)), had expired, or the request had been sent
    /// before without one.
    pub fn has_contact_code_proof(&self) -> bool {
        let Some(proof) = self.auto_accept_proof.as_deref() else {
            return false;
        };
        let expiry = if self.came_through_key_exchange() {
            platform_encryption::auto_accept_proof_expiry(proof)
        } else {
            formed_auto_accept_proof_expiry(proof)
        };
        expiry.is_some_and(|expiry| self.created_at / 1_000 <= u64::from(expiry))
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
    use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;

    use super::*;
    use crate::wallet::identity::crypto::auto_accept::sign_auto_accept_proof;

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

    /// The proof counts by its form, which is that of the request's kind, and by the time the request
    /// was sent, however long ago that is.
    #[test]
    fn should_have_the_proof_only_of_a_code_of_its_kind_that_was_valid_when_it_was_sent() {
        let proof = |expiry: u32, kind: u8, size: u8, len: usize| {
            let mut proof = vec![0; len];
            proof[0] = kind;
            proof[1..5].copy_from_slice(&expiry.to_be_bytes());
            proof[5] = size;
            proof
        };
        let new = |expiry| proof(expiry, 0x80, 0x20, 38);
        let older = |expiry| proof(expiry, 0x00, 0x40, 70);
        const SENT_AT: u32 = 1_800_000_000;
        let request = create_test_contact_request();
        let key = EcdsaSecretKey::from_bytes(&[7; 32]).unwrap();
        let (sender, recipient) = (&request.sender_id, &request.recipient_id);
        let signed = sign_auto_accept_proof(&key, sender, recipient, 1, SENT_AT);
        for (through_exchange, carried, expected) in [
            (true, None, false),
            (true, Some(new(SENT_AT)), true),
            (true, Some(new(SENT_AT - 1)), false),
            (true, Some(older(SENT_AT)), false),
            (true, Some(vec![0x80; 3]), false),
            (false, None, false),
            (false, Some(older(SENT_AT)), true),
            (false, Some(older(SENT_AT - 1)), false),
            // What a wallet signs, and that with bytes after it, which the check takes too
            (false, Some(signed.clone()), true),
            (false, Some([&signed[..], &[7; 32]].concat()), true),
            // Of the other kind, of no kind, of another signature size, and cut short
            (false, Some(new(SENT_AT)), false),
            (false, Some(proof(SENT_AT, 0x80, 0x40, 70)), false),
            (false, Some(proof(SENT_AT, 0x00, 0x20, 70)), false),
            (false, Some(proof(SENT_AT, 0x00, 0x40, 69)), false),
            (false, Some(proof(SENT_AT, 0x00, 0x40, 6)), false),
            (false, Some(vec![0; 3]), false),
        ] {
            let mut request = create_test_contact_request();
            request.created_at = u64::from(SENT_AT) * 1_000 + 999;
            if through_exchange {
                request.core_height_created_at = 0;
                request.encrypted_public_key.clear();
            }
            request.auto_accept_proof = carried.clone();
            assert_eq!(
                request.has_contact_code_proof(),
                expected,
                "{through_exchange} {carried:?}"
            );
        }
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
