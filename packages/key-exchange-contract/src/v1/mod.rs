use crate::error::Error;
use serde_json::Value;

pub mod document_types {
    /// One secret shared by two identities, written by the one that starts the exchange. It
    /// holds a key encapsulation to a decryption key of the other identity, and both derive
    /// what they need from the one secret, so the other identity writes nothing back.
    /// Immutable and undeletable.
    pub mod key_exchange {
        pub const NAME: &str = "keyExchange";

        /// The length of `kemCiphertext`: an ML-KEM-768 ciphertext (1,088 bytes) followed by
        /// a compressed P-384 point (49 bytes).
        pub const KEM_CIPHERTEXT_LENGTH: usize = 1137;

        /// The length of `senderRecovery`: the 32-byte secret encrypted to the sender, with a
        /// 12-byte nonce and a 16-byte tag.
        pub const SENDER_RECOVERY_LENGTH: usize = 60;

        pub mod properties {
            /// The other identity.
            pub const TO_USER_ID: &str = "toUserId";
            /// The id of the recipient's decryption key the ciphertext is for.
            pub const RECIPIENT_KEY_INDEX: &str = "recipientKeyIndex";
            pub const KEM_CIPHERTEXT: &str = "kemCiphertext";
            pub const SENDER_RECOVERY: &str = "senderRecovery";
        }

        pub mod indexes {
            /// The exchanges an identity started, in order of creation.
            pub const BY_OWNER: &str = "ownerIdCreatedAt";
            /// The exchanges addressed to an identity, in order of creation.
            pub const BY_RECIPIENT: &str = "toUserIdCreatedAt";
            /// The exchanges one identity started with one other, in order of creation. Not
            /// unique: a pair may exchange again to replace the secret.
            pub const BY_PAIR: &str = "ownerIdToUserIdCreatedAt";
        }
    }
}

pub fn load_documents_schemas() -> Result<Value, Error> {
    serde_json::from_str(include_str!(
        "../../schema/v1/key-exchange-contract-documents.json"
    ))
    .map_err(Error::InvalidSchemaJson)
}
