mod error;
pub mod v1;

pub use crate::error::Error;
use platform_value::{Identifier, IdentifierBytes32};
use platform_version::version::PlatformVersion;
use serde_json::Value;

pub const ID_BYTES: [u8; 32] = [
    114, 110, 248, 108, 81, 133, 62, 67, 139, 251, 141, 63, 142, 90, 197, 13, 72, 180, 199, 66, 10,
    224, 23, 6, 239, 72, 42, 187, 83, 69, 94, 166,
];

pub const OWNER_ID_BYTES: [u8; 32] = [0; 32];

pub const ID: Identifier = Identifier(IdentifierBytes32(ID_BYTES));
pub const OWNER_ID: Identifier = Identifier(IdentifierBytes32(OWNER_ID_BYTES));

/// The contract's definitions for `platform_version`. Version 0, the value the tables of
/// protocol versions below 16 carry, names no schema generation and is refused like any
/// unknown version: the contract does not exist before its activation.
pub fn load_definitions(platform_version: &PlatformVersion) -> Result<Option<Value>, Error> {
    match platform_version.system_data_contracts.key_exchange {
        1 => Ok(None),
        version => Err(Error::UnknownVersionMismatch {
            method: "key_exchange_contract::load_definitions".to_string(),
            known_versions: vec![1],
            received: version,
        }),
    }
}

pub fn load_documents_schemas(platform_version: &PlatformVersion) -> Result<Value, Error> {
    match platform_version.system_data_contracts.key_exchange {
        1 => v1::load_documents_schemas(),
        version => Err(Error::UnknownVersionMismatch {
            method: "key_exchange_contract::load_documents_schemas".to_string(),
            known_versions: vec![1],
            received: version,
        }),
    }
}

#[cfg(test)]
mod tests {
    use base58::FromBase58;

    use super::*;
    use v1::document_types::key_exchange;

    #[test]
    fn should_match_the_published_system_contract_id() {
        let base58_decoded = "8hhcyo8oyfQmKH3qQUn3WojfC3VPBUBeHz7jw4GELHiu"
            .from_base58()
            .expect("expected a base58 id");
        assert_eq!(base58_decoded, ID_BYTES);
    }

    #[test]
    fn should_load_the_schema_at_the_latest_platform_version() {
        let schema = load_documents_schemas(PlatformVersion::latest()).expect("schema loads");
        // One type and no other.
        assert_eq!(schema.as_object().map(|types| types.len()), Some(1));

        let document_type = &schema[key_exchange::NAME];
        let properties = document_type["properties"]
            .as_object()
            .expect("the type has properties");
        // Every property, at the position it is stored in.
        let positions: Vec<(&str, u64)> = [
            key_exchange::properties::TO_USER_ID,
            key_exchange::properties::RECIPIENT_KEY_INDEX,
            key_exchange::properties::KEM_CIPHERTEXT,
            key_exchange::properties::SENDER_RECOVERY,
        ]
        .into_iter()
        .map(|name| {
            let position = properties[name]["position"]
                .as_u64()
                .unwrap_or_else(|| panic!("{name} has a position"));
            (name, position)
        })
        .collect();
        assert_eq!(
            positions,
            [
                (key_exchange::properties::TO_USER_ID, 0),
                (key_exchange::properties::RECIPIENT_KEY_INDEX, 1),
                (key_exchange::properties::KEM_CIPHERTEXT, 2),
                (key_exchange::properties::SENDER_RECOVERY, 3),
            ]
        );
        assert_eq!(properties.len(), 4);

        // The two byte arrays have one length each.
        for (name, length) in [
            (
                key_exchange::properties::KEM_CIPHERTEXT,
                key_exchange::KEM_CIPHERTEXT_LENGTH,
            ),
            (
                key_exchange::properties::SENDER_RECOVERY,
                key_exchange::SENDER_RECOVERY_LENGTH,
            ),
        ] {
            assert_eq!(properties[name]["minItems"], length, "{name}");
            assert_eq!(properties[name]["maxItems"], length, "{name}");
        }

        let indexes: Vec<&str> = document_type["indices"]
            .as_array()
            .expect("the type has indexes")
            .iter()
            .filter_map(|index| index["name"].as_str())
            .collect();
        assert_eq!(
            indexes,
            [
                key_exchange::indexes::BY_OWNER,
                key_exchange::indexes::BY_RECIPIENT,
                key_exchange::indexes::BY_PAIR,
            ]
        );
        // A pair may exchange again, so no index is unique.
        assert!(document_type["indices"]
            .as_array()
            .expect("the type has indexes")
            .iter()
            .all(|index| index.get("unique").is_none()));

        // An exchange is never changed or removed.
        assert_eq!(document_type["documentsMutable"], false);
        assert_eq!(document_type["canBeDeleted"], false);
    }

    #[test]
    fn should_refuse_to_load_below_the_activation_version() {
        for protocol_version in [14, 15] {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected the protocol version");
            assert!(matches!(
                load_documents_schemas(platform_version),
                Err(Error::UnknownVersionMismatch { received: 0, .. })
            ));
            assert!(matches!(
                load_definitions(platform_version),
                Err(Error::UnknownVersionMismatch { received: 0, .. })
            ));
        }
    }
}
