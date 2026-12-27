//! A document as the JSON every document read of this crate returns.

use dash_sdk::dpp::document::Document;
use dash_sdk::dpp::serialization::JsonConvertible;
use dash_sdk::dpp::ProtocolError;

/// `document` as JSON: its human-readable serde form ([`JsonConvertible::to_json`]).
///
/// Every identifier is a base58 string: the system fields (`$id`, `$ownerId`, `$creatorId`,
/// ...) and the properties the document type declares as identifiers (a byte array with
/// `contentMediaType` `application/x.dash.dpp.identifier`), including those inside objects
/// and arrays. Other byte arrays are base64 strings. `$formatVersion` names the document's
/// structure version.
///
/// Not `to_object()` and then `serde_json`: the value form keeps `$id` an identifier but
/// writes a property's identifier as plain bytes, which `serde_json` then writes in base64,
/// so a caller could not pass it back as an id.
pub(crate) fn document_to_json(document: &Document) -> Result<serde_json::Value, ProtocolError> {
    document.to_json()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dash_sdk::dpp::document::DocumentV0;
    use dash_sdk::dpp::platform_value::string_encoding::{encode, Encoding};
    use dash_sdk::dpp::platform_value::Value;
    use dash_sdk::dpp::prelude::Identifier;
    use std::collections::BTreeMap;

    const CONTRACT_ID: [u8; 32] = [0x33; 32];
    const MEMBER_A: [u8; 32] = [0xa1; 32];
    const MEMBER_B: [u8; 32] = [0xb2; 32];
    const HASH: [u8; 32] = [0x5c; 32];

    fn base58(bytes: [u8; 32]) -> serde_json::Value {
        encode(&bytes, Encoding::Base58).into()
    }

    fn base64(bytes: &[u8]) -> serde_json::Value {
        encode(bytes, Encoding::Base64).into()
    }

    /// A document as Drive decodes one: a property typed as an identifier holds
    /// `Value::Identifier`, a 32-byte byte array `Value::Bytes32`.
    fn document() -> Document {
        let mut properties = BTreeMap::new();
        properties.insert("contractId".to_string(), Value::Identifier(CONTRACT_ID));
        properties.insert("hash".to_string(), Value::Bytes32(HASH));
        properties.insert("blob".to_string(), Value::Bytes(vec![1, 2, 3]));
        properties.insert("keyword".to_string(), Value::Text("qa".to_string()));
        properties.insert(
            "members".to_string(),
            Value::Array(vec![
                Value::Identifier(MEMBER_A),
                Value::Identifier(MEMBER_B),
            ]),
        );
        properties.insert(
            "owner".to_string(),
            Value::Map(vec![(
                Value::Text("identity".to_string()),
                Value::Identifier(MEMBER_A),
            )]),
        );
        Document::V0(DocumentV0 {
            id: Identifier::from([2u8; 32]),
            owner_id: Identifier::from([1u8; 32]),
            properties,
            revision: Some(1),
            created_at: Some(1_700_000_000_000),
            creator_id: Some(Identifier::from([3u8; 32])),
            ..Default::default()
        })
    }

    #[test]
    fn should_write_identifier_properties_in_base58_like_the_system_ids() {
        let json = document_to_json(&document()).expect("a document converts to JSON");

        assert_eq!(json["contractId"], base58(CONTRACT_ID));
        assert_eq!(
            json["members"],
            serde_json::json!([base58(MEMBER_A), base58(MEMBER_B)])
        );
        assert_eq!(json["owner"]["identity"], base58(MEMBER_A));
        assert_eq!(json["$id"], base58([2u8; 32]));
        assert_eq!(json["$ownerId"], base58([1u8; 32]));
        assert_eq!(json["$creatorId"], base58([3u8; 32]));
    }

    #[test]
    fn should_write_other_byte_arrays_in_base64_and_keep_numbers_and_text() {
        let json = document_to_json(&document()).expect("a document converts to JSON");

        assert_eq!(json["hash"], base64(&HASH));
        assert_eq!(json["blob"], base64(&[1, 2, 3]));
        assert_eq!(json["keyword"], serde_json::json!("qa"));
        assert_eq!(json["$revision"], serde_json::json!(1));
        assert_eq!(json["$createdAt"], serde_json::json!(1_700_000_000_000u64));
        assert_eq!(json["$formatVersion"], serde_json::json!("0"));
    }
}
