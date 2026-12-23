use crate::error::Error;
use serde_json::Value;

pub mod document_types {
    /// An immutable private entry. The envelope carries the encapsulation, authentication
    /// and sender recovery data. A private type must declare a property to register, so the
    /// type declares `exchangeId`. The key exchange guide (`docs/protocol/key-exchange.md`)
    /// defines the entry format.
    pub mod key_exchange {
        pub const NAME: &str = "keyExchange";
        /// Bytes per encrypted entry, excluding the block header added by Drive.
        pub const ENTRY_SIZE: u32 = 1371;
        /// Clients choose a bucket. Consensus checks its range, not the routing rule.
        pub const BUCKETS: u16 = 256;

        pub mod properties {
            /// Clients derive this 32-byte ID from the shared secret. The entry omits it.
            pub const EXCHANGE_ID: &str = "exchangeId";
        }
    }
}

pub fn load_documents_schemas() -> Result<Value, Error> {
    serde_json::from_str(include_str!(
        "../../schema/v1/key-exchange-contract-documents.json"
    ))
    .map_err(Error::InvalidSchemaJson)
}
