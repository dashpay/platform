use crate::data_contract::document_type::property_constraints::DocumentSystemValues;
use crate::data_contract::methods::validate_document::DataContractDocumentValidationMethodsV0;
use crate::data_contract::schema::DataContractSchemaMethodsV0;
use crate::data_contract::DataContract;
use crate::tests::fixtures::get_data_contract_fixture;
use platform_value::{platform_value, Value};
use platform_version::version::PlatformVersion;

/// A contract with a document type `item` that was registered at this protocol version.
fn contract_from(protocol_version: u32) -> DataContract {
    let platform_version = PlatformVersion::get(protocol_version).expect("expected the version");
    let mut contract = get_data_contract_fixture(None, 0, protocol_version).data_contract_owned();
    let list = |position: u32| {
        platform_value!({
            "type": "array", "items": { "type": "integer" }, "maxItems": 4, "position": position,
        })
    };
    let schema = platform_value!({
        "type": "object",
        "properties": {
            "numbers": list(0),
            "inner": {
                "type": "object",
                "properties": { "numbers": list(0) },
                "additionalProperties": false,
                "position": 1,
            },
            "count": { "type": "integer", "position": 2 },
            "unkept": list(3),
        },
        "transient": ["unkept"],
        "additionalProperties": false,
    });
    contract
        .set_document_schema("item", schema, true, &mut vec![], platform_version)
        .expect("the document type should register");
    contract
}

fn is_valid(contract: &DataContract, document: Value, protocol_version: u32) -> bool {
    let platform_version = PlatformVersion::get(protocol_version).expect("expected the version");
    contract
        .validate_document_properties(
            "item",
            document,
            &DocumentSystemValues::default(),
            platform_version,
        )
        .expect("the document should be checked")
        .is_valid()
}

#[test]
fn should_refuse_values_that_the_schema_admits_and_a_document_cannot_be_stored_with() {
    let bytes = Value::Bytes(vec![1, 2]);
    let unstorable = [
        platform_value!({ "numbers": bytes.clone() }),
        platform_value!({ "inner": { "numbers": bytes.clone() } }),
        platform_value!({ "count": Value::Float(1.0) }),
        platform_value!({ "count": Value::U64(u64::MAX) }),
    ];
    let contract = contract_from(15);
    let latest = PlatformVersion::latest().protocol_version;
    for document in unstorable {
        assert!(is_valid(&contract, document.clone(), 16), "{document}");
        assert!(!is_valid(&contract, document.clone(), latest), "{document}");
    }
    let storable = [
        platform_value!({}),
        platform_value!({ "numbers": [1, 2], "inner": { "numbers": [] }, "count": 7 }),
        platform_value!({ "count": Value::I64(i64::MIN) }),
        platform_value!({ "unkept": bytes }),
    ];
    for document in storable {
        assert!(is_valid(&contract, document.clone(), latest), "{document}");
    }
}
