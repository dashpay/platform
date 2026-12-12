use crate::error::Error;
use serde_json::Value;

pub mod document_types {
    /// An immutable private entry. The envelope carries the encapsulation, authentication
    /// and sender recovery data. Only the payload inside it has a document property.
    pub mod key_exchange {
        pub const NAME: &str = "keyExchange";
        /// Bytes per encrypted entry, excluding the block header added by Drive.
        pub const ENTRY_SIZE: u32 = 5120;
        /// Clients choose a bucket. Consensus checks its range, not the routing rule.
        pub const BUCKETS: u16 = 256;

        pub mod properties {
            /// A fresh 32-byte identifier authenticated inside the encrypted exchange.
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
