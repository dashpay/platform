pub mod property_names {
    pub const PUBLIC_KEYS: &str = "publicKeys";
    pub const ID_JSON: &str = "$id";
    pub const ID_RAW_OBJECT: &str = "id";
}

/// The most keys one answer holds a whole identity with. It is not a limit on the keys an
/// identity may hold, which has none, and no block reads it.
///
/// A node refuses a request that is answered with every key of an identity when the identity
/// holds more, with and without a proof: such an identity is read page by page, or by the keys
/// that are needed. What a client accepts follows from this number, so that every answer a node
/// gives can be read:
///
/// * the decode budget of a whole `Identity` holds this many of the largest key,
/// * the SDK returns a whole identity of up to this many keys unless its caller asks for more,
/// * an answer of this many of the largest key, or its proof, is inside the 4 MiB a gRPC client
///   receives when it sets no limit of its own.
///
/// It is a constant and not a number of the version tables because it is no protocol rule: it
/// is the same at every protocol version, any release may change it, and the decode budget has
/// to be known when the client is built.
pub const IDENTITY_MAX_KEYS: u16 = 1000;

pub const IDENTIFIER_FIELDS_JSON: [&str; 1] = [property_names::ID_JSON];
pub const IDENTIFIER_FIELDS_RAW_OBJECT: [&str; 1] = [property_names::ID_RAW_OBJECT];
