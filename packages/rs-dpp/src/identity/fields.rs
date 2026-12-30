pub mod property_names {
    pub const PUBLIC_KEYS: &str = "publicKeys";
    pub const ID_JSON: &str = "$id";
    pub const ID_RAW_OBJECT: &str = "id";
}

/// The most keys a node reads when it assembles a whole identity (`fetch_all_identity_keys`).
///
/// From protocol version 16 a node refuses, before that read, a request answered with every key
/// of an identity that holds more than `drive_abci.query.max_whole_identity_keys` keys, and it
/// is that number the decode budget of a whole `Identity` follows. Such an identity is read page
/// by page, up to this many keys by the SDK's `fetch_large_identity`.
pub const IDENTITY_MAX_KEYS: u16 = 15000;

pub const IDENTIFIER_FIELDS_JSON: [&str; 1] = [property_names::ID_JSON];
pub const IDENTIFIER_FIELDS_RAW_OBJECT: [&str; 1] = [property_names::ID_RAW_OBJECT];
