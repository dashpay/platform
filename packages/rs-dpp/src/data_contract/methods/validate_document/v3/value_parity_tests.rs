//! Generation 3 checks a document's properties as the platform values they are. It gives
//! every document the result the sequence it replaced gives, which converts the properties
//! to JSON and checks that (`validate_document_properties_v3_through_json`): the same
//! verdict and, refused, the same error.

use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::document_type::property_constraints::DocumentSystemValues;
use crate::data_contract::document_type::random_document::CreateRandomDocument;
use crate::data_contract::schema::DataContractSchemaMethodsV0;
use crate::data_contract::serialized_version::StoredContractAsDefinitions;
use crate::data_contract::DataContract;
use crate::data_contracts::SystemDataContract;
use crate::document::DocumentV0Getters;
use crate::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted;
use crate::system_data_contracts::load_system_data_contract;
use crate::tests::fixtures::get_data_contract_fixture;
use platform_value::string_encoding::{decode, Encoding};
use platform_value::{platform_value, Identifier, Value};
use platform_version::version::PlatformVersion;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::Value as JsonValue;
use std::collections::BTreeMap;

/// Every contract of the mainnet corpus and one in `testnet_step` of the testnet corpus
/// (`tests/fixtures/contract_corpus`), each as a node of the latest protocol version holds
/// it: read from its stored schemas, and read back from the typed definitions the first
/// block of protocol version 16 rewrites it to, where it is rewritten.
fn corpus_contracts(testnet_step: usize) -> Vec<(String, DataContract)> {
    let latest = PlatformVersion::latest();
    let mainnet = include_str!("../../../../../tests/fixtures/contract_corpus/mainnet.jsonl")
        .lines()
        .map(|line| ("mainnet", line));
    let testnet = include_str!("../../../../../tests/fixtures/contract_corpus/testnet.jsonl")
        .lines()
        .step_by(testnet_step)
        .map(|line| ("testnet", line));
    let mut contracts = Vec::new();
    for (network, line) in mainnet.chain(testnet) {
        let line: JsonValue = serde_json::from_str(line).expect("expected a JSON corpus line");
        let id = line["id"].as_str().expect("expected a contract id");
        let bytes = decode(
            line["data"].as_str().expect("expected contract bytes"),
            Encoding::Base64,
        )
        .expect("expected base64 contract bytes");
        let stored = DataContract::versioned_deserialize_trusted(&bytes, false, latest)
            .expect("expected the corpus contract to load");
        if let Ok(StoredContractAsDefinitions::Rewritten(rewritten)) =
            DataContract::stored_bytes_as_definitions(&bytes, latest)
        {
            let as_definitions =
                DataContract::versioned_deserialize_trusted(&rewritten, false, latest)
                    .expect("expected the rewritten contract to load");
            contracts.push((format!("{network} {id} as definitions"), as_definitions));
        }
        contracts.push((format!("{network} {id} as schemas"), stored));
    }
    contracts
}

/// The system contracts of the latest protocol version.
fn system_contracts() -> Vec<(String, DataContract)> {
    SystemDataContract::ALL
        .into_iter()
        .filter_map(|system_contract| {
            let contract =
                load_system_data_contract(system_contract, PlatformVersion::latest()).ok()?;
            Some((format!("system {system_contract:?}"), contract))
        })
        .collect()
}

/// An integer in another integer kind that holds it, or itself.
fn in_another_kind(value: &Value, rng: &mut StdRng) -> Value {
    let Some(integer) = value
        .to_integer::<i128>()
        .ok()
        .filter(|_| value.is_integer())
    else {
        return value.clone();
    };
    let mut kinds = vec![Value::I128(integer)];
    if let Ok(integer) = u128::try_from(integer) {
        kinds.push(Value::U128(integer));
    }
    if let Ok(integer) = u64::try_from(integer) {
        kinds.push(Value::U64(integer));
    }
    if let Ok(integer) = i64::try_from(integer) {
        kinds.push(Value::I64(integer));
    }
    if let Ok(integer) = u8::try_from(integer) {
        kinds.push(Value::U8(integer));
    }
    if let Ok(integer) = i16::try_from(integer) {
        kinds.push(Value::I16(integer));
    }
    kinds.swap_remove(rng.gen_range(0..kinds.len()))
}

/// `value` held another way: integers in other kinds, bytes as a list of bytes and a list
/// of bytes as bytes, at any depth.
fn held_another_way(value: &Value, rng: &mut StdRng) -> Value {
    let as_list = |bytes: &[u8], rng: &mut StdRng| {
        Value::Array(
            bytes
                .iter()
                .map(|byte| in_another_kind(&Value::U8(*byte), rng))
                .collect(),
        )
    };
    match value {
        Value::Bytes(bytes) if rng.gen_bool(0.5) => as_list(bytes, rng),
        Value::Bytes20(bytes) if rng.gen_bool(0.5) => as_list(bytes, rng),
        Value::Bytes32(bytes) if rng.gen_bool(0.5) => as_list(bytes, rng),
        Value::Bytes36(bytes) if rng.gen_bool(0.5) => as_list(bytes, rng),
        Value::Identifier(bytes) if rng.gen_bool(0.5) => as_list(bytes, rng),
        Value::Identifier(bytes) if rng.gen_bool(0.5) => Value::Bytes32(*bytes),
        Value::Array(items) => {
            let bytes: Option<Vec<u8>> = items
                .iter()
                .map(|item| item.to_integer::<u8>().ok().filter(|_| item.is_integer()))
                .collect();
            match bytes {
                Some(bytes) if !bytes.is_empty() && rng.gen_bool(0.3) => Value::Bytes(bytes),
                _ => Value::Array(
                    items
                        .iter()
                        .map(|item| held_another_way(item, rng))
                        .collect(),
                ),
            }
        }
        Value::Map(entries) => Value::Map(
            entries
                .iter()
                .map(|(key, value)| (key.clone(), held_another_way(value, rng)))
                .collect(),
        ),
        other => in_another_kind(other, rng),
    }
}

/// A value of some other kind than the one a property holds, some with no JSON form.
fn another_value(rng: &mut StdRng) -> Value {
    let text = |text: &str| Value::Text(text.to_string());
    let mut values = vec![
        Value::Null,
        Value::Bool(true),
        text(""),
        text("a text"),
        Value::Text("long ".repeat(30_000)),
        Value::U8(0),
        Value::U64(u64::MAX),
        Value::I64(i64::MIN),
        Value::I8(-1),
        Value::U128(u128::from(u64::MAX)),
        Value::U128(u128::MAX),
        Value::I128(i128::MIN),
        Value::Float(1.0),
        Value::Float(1.5),
        Value::Float(-0.0),
        Value::Float(f64::NAN),
        Value::Float(f64::INFINITY),
        Value::Bytes(vec![]),
        Value::Bytes(vec![1; 40]),
        Value::Bytes(vec![2; 70_000]),
        Value::Bytes20([3; 20]),
        Value::Bytes32([4; 32]),
        Value::Bytes36([5; 36]),
        Value::Identifier([6; 32]),
        Value::Array(vec![]),
        Value::Array(vec![Value::U8(1), Value::U16(256)]),
        Value::Array(vec![Value::U8(1), Value::Float(2.0)]),
        Value::Array(vec![text("a"), text("a")]),
        Value::Array((0..40).map(Value::U32).collect()),
        Value::Array(vec![Value::Array(vec![Value::Array(vec![Value::Bytes(
            vec![1],
        )])])]),
        Value::Map(vec![]),
        Value::Map(vec![(text("a"), Value::U8(1))]),
        Value::Map(vec![(text("a"), Value::U8(1)), (text("a"), Value::U8(2))]),
        Value::Map(vec![(Value::U8(1), Value::U8(1))]),
        Value::Map(vec![(
            text("deep"),
            Value::Map(vec![(text("deeper"), Value::Null)]),
        )]),
        Value::EnumU8(vec![1, 2]),
        Value::EnumString(vec!["a".to_string()]),
        // Nested past the depth a document's value may have, as lists and as maps
        (0..300).fold(Value::U8(1), |inner, _| Value::Array(vec![inner])),
        (0..300).fold(Value::U8(1), |inner, _| {
            Value::Map(vec![(text("a"), inner)])
        }),
    ];
    values.swap_remove(rng.gen_range(0..values.len()))
}

/// One deliberate change to the properties of a document, chosen by `rng`: the document as
/// it is held another way, short of a property, with one more, or with a property holding
/// a value of another kind, at the top or inside an object or a list.
fn changed(properties: &BTreeMap<String, Value>, rng: &mut StdRng) -> Value {
    let mut entries: Vec<(Value, Value)> = properties
        .iter()
        .map(|(name, value)| (Value::Text(name.clone()), held_another_way(value, rng)))
        .collect();
    let some_entry = |entries: &Vec<(Value, Value)>, rng: &mut StdRng| {
        (!entries.is_empty()).then(|| rng.gen_range(0..entries.len()))
    };
    match rng.gen_range(0..10) {
        0 | 1 => {}
        2 => {
            if let Some(index) = some_entry(&entries, rng) {
                entries.remove(index);
            }
        }
        3 => entries.push((Value::Text("notDeclared".to_string()), another_value(rng))),
        4..=6 => {
            if let Some(index) = some_entry(&entries, rng) {
                entries[index].1 = another_value(rng);
            }
        }
        7 => {
            // Inside the first object or list a property holds
            let replacement = another_value(rng);
            if let Some(inner) = entries.iter_mut().find_map(|(_, value)| match value {
                Value::Map(inner) => inner.first_mut().map(|(_, value)| value),
                Value::Array(inner) => inner.first_mut(),
                _ => None,
            }) {
                *inner = replacement;
            }
        }
        8 => {
            if let Some(index) = some_entry(&entries, rng) {
                let repeated = entries[index].clone();
                entries.push(repeated);
            }
        }
        _ => entries.reverse(),
    }
    Value::Map(entries)
}

/// The system values a document is checked with: none, as a client checks one before it is
/// written, or a create's own, as consensus checks one.
fn system_values(rng: &mut StdRng) -> DocumentSystemValues {
    if rng.gen_bool(0.5) {
        return DocumentSystemValues::default();
    }
    DocumentSystemValues {
        owner_id: Some(Identifier::new([9; 32])),
        created_at: Some(1_700_000_000_000),
        updated_at: Some(1_700_000_000_000),
        created_at_block_height: Some(100),
        updated_at_block_height: Some(100),
        revision: Some(1),
        consensus: true,
        ..Default::default()
    }
}

/// What the comparison over a set of contracts met.
#[derive(Default)]
struct Compared {
    document_types: usize,
    documents: usize,
    accepted: usize,
    /// How many documents were refused, by the name of the refusal.
    refused: BTreeMap<String, usize>,
}

/// Checks `per_type` generated documents of every document type of `contracts`, each with
/// one deliberate change, both ways, and requires the same result of the two.
fn compare(contracts: &[(String, DataContract)], per_type: usize, seed: u64) -> Compared {
    let latest = PlatformVersion::latest();
    let mut rng = StdRng::seed_from_u64(seed);
    let mut compared = Compared::default();
    for (origin, contract) in contracts {
        for (name, document_type) in contract.document_types() {
            compared.document_types += 1;
            // A type no document is generated for is still given the values of another kind
            let generated: Vec<BTreeMap<String, Value>> = (0..per_type)
                .map(|_| {
                    document_type
                        .random_document_with_rng(&mut rng, latest)
                        .map(|document| document.properties().clone())
                        .unwrap_or_default()
                })
                .collect();
            for properties in &generated {
                let value = changed(properties, &mut rng);
                let system = system_values(&mut rng);
                let through_json = contract.validate_document_properties_v3_through_json(
                    name,
                    value.clone(),
                    &system,
                    latest,
                );
                let as_values =
                    contract.validate_document_properties_v3(name, value.clone(), &system, latest);
                let expected = format!("{through_json:?}");
                match (&through_json, &as_values) {
                    // The sequence through JSON judges the rules before the schema check, so
                    // a rule with no verdict stops it on any document; generation 3 judges
                    // them after it, and refuses a document the schema refuses instead. It
                    // never accepts such a document
                    (Err(_), Ok(refused)) => assert!(
                        !refused.is_valid(),
                        "{origin} {name}: accepted with no verdict through JSON: {value:?}"
                    ),
                    _ => assert_eq!(
                        format!("{as_values:?}"),
                        expected,
                        "{origin} {name}: {value:?}"
                    ),
                }
                compared.documents += 1;
                match through_json {
                    Ok(result) if result.is_valid() => compared.accepted += 1,
                    Ok(result) => {
                        let refusal = result
                            .errors
                            .first()
                            .map(|error| format!("{error:?}"))
                            .unwrap_or_default();
                        let kind: String = refusal
                            .split(|c: char| !c.is_alphanumeric())
                            .rfind(|word| word.ends_with("Error"))
                            .unwrap_or("other")
                            .to_string();
                        *compared.refused.entry(kind).or_default() += 1;
                    }
                    // A rule that reads a total consensus reads from state, which these
                    // system values do not hold: no verdict through JSON
                    Err(_) => {
                        *compared
                            .refused
                            .entry("no verdict".to_string())
                            .or_default() += 1
                    }
                }
            }
        }
    }
    compared
}

/// Every document type of the mainnet corpus, of a sample of the testnet corpus and of the
/// system contracts, held as its stored schemas and as the definitions it is rewritten to:
/// generated documents, each held another way or changed on purpose, get from generation 3
/// the result the sequence through JSON gives them.
#[test]
fn should_give_every_document_the_result_the_check_through_json_gives() {
    let mut contracts = corpus_contracts(12);
    contracts.extend(system_contracts());
    let compared = compare(&contracts, 12, 0x5eed_d0c5);
    println!(
        "{} document types, {} documents: {} accepted, refused {:?}",
        compared.document_types, compared.documents, compared.accepted, compared.refused
    );
    assert!(compared.document_types > 400, "{}", compared.document_types);
    assert!(compared.accepted > 300, "{}", compared.accepted);
    // The refusals of each step of the check were compared: of the values themselves (the
    // depth, a repeated key, a value with no JSON form), of a value's size, of the schema,
    // and of a byte array the serializer does not read
    for refusal in [
        "ValueError",
        "DocumentFieldMaxSizeExceededError",
        "JsonSchemaError",
    ] {
        assert!(
            compared
                .refused
                .get(refusal)
                .is_some_and(|count| *count > 50),
            "{refusal}: {:?}",
            compared.refused
        );
    }
}

/// The whole corpus, with more documents of each type: run on request, as it takes minutes.
#[test]
#[ignore = "compares every document type of the whole corpus: slow"]
fn should_give_every_document_of_the_whole_corpus_the_result_the_check_through_json_gives() {
    let mut contracts = corpus_contracts(1);
    contracts.extend(system_contracts());
    let compared = compare(&contracts, 60, 0x0c0f_fee5);
    println!(
        "{} document types, {} documents: {} accepted, refused {:?}",
        compared.document_types, compared.documents, compared.accepted, compared.refused
    );
    assert!(
        compared.document_types > 2_500,
        "{}",
        compared.document_types
    );
}

/// A document breaking several steps of the check at once is refused by the first of them,
/// in the order the sequence through JSON runs them: the schema, then a byte array the
/// serializer does not read, then `maxBytes`, then the property constraints. Every
/// combination of a value for each property gets the same result both ways, and so does a
/// document of a type the contract does not have.
#[test]
fn should_refuse_a_document_at_the_step_the_check_through_json_refuses_it() {
    let latest = PlatformVersion::latest();
    let mut contract =
        get_data_contract_fixture(None, 0, latest.protocol_version).data_contract_owned();
    contract
        .set_document_schema(
            "ruled",
            platform_value!({
                "type": "object",
                "properties": {
                    "label": { "type": "string", "maxLength": 16, "maxBytes": 8, "position": 0 },
                    "score": { "type": "u8", "position": 1 },
                    "data": { "type": "array", "byteArray": true, "maxItems": 8, "position": 2 },
                },
                "propertyConstraints": {
                    "scoreCapped": { "lessThanOrEqual": ["score", 10] }
                },
                "required": ["label"],
                "additionalProperties": false,
            }),
            true,
            &mut Vec::new(),
            latest,
        )
        .expect("expected the document type to register");

    let text = |text: &str| Value::Text(text.to_string());
    let labels = [
        Some(text("short")),
        // Within `maxLength`, past `maxBytes`
        Some(text("éééééé")),
        // Past both
        Some(text("a text that is too long")),
        Some(Value::U8(1)),
        None,
    ];
    let scores = [
        Some(Value::U8(3)),
        Some(Value::I128(3)),
        // Inside the type, past the constraint
        Some(Value::U64(200)),
        // Outside the type
        Some(Value::U16(300)),
        Some(Value::Float(3.0)),
        None,
    ];
    let data = [
        Some(Value::Bytes(vec![1, 2, 3])),
        Some(Value::Array(vec![Value::U8(1), Value::U8(2)])),
        // A list the schema takes and the serializer does not read as bytes
        Some(Value::Array(vec![Value::U8(1), Value::U64(2)])),
        Some(Value::Bytes(vec![0; 9])),
        Some(Value::Array(vec![Value::U16(256)])),
        None,
    ];
    let mut refusals: BTreeMap<String, usize> = BTreeMap::new();
    for label in &labels {
        for score in &scores {
            for data in &data {
                let properties = Value::Map(
                    [("label", label), ("score", score), ("data", data)]
                        .into_iter()
                        .filter_map(|(name, value)| Some((text(name), value.clone()?)))
                        .collect(),
                );
                for consensus in [false, true] {
                    let system = DocumentSystemValues {
                        consensus,
                        ..Default::default()
                    };
                    let through_json = contract.validate_document_properties_v3_through_json(
                        "ruled",
                        properties.clone(),
                        &system,
                        latest,
                    );
                    let as_values = contract.validate_document_properties_v3(
                        "ruled",
                        properties.clone(),
                        &system,
                        latest,
                    );
                    let expected = format!("{through_json:?}");
                    assert_eq!(format!("{as_values:?}"), expected, "{properties:?}");
                    let refusal = [
                        "JsonSchemaError",
                        "InvalidDocumentTypeError",
                        "MaxBytes",
                        "PropertyConstraint",
                        "Ok(ValidationResult { errors: []",
                    ]
                    .into_iter()
                    .find(|refusal| expected.contains(refusal))
                    .unwrap_or("another")
                    .to_string();
                    *refusals.entry(refusal).or_default() += 1;
                }
            }
        }
    }
    // Each step refused some document, and some passed them all
    assert!(refusals.len() >= 4, "{refusals:?}");
    assert!(
        refusals.keys().any(|refusal| refusal.contains("MaxBytes")),
        "{refusals:?}"
    );

    // A type the contract does not have
    let properties = Value::Map(vec![(text("label"), text("short"))]);
    let system = DocumentSystemValues::default();
    let through_json = contract.validate_document_properties_v3_through_json(
        "missing",
        properties.clone(),
        &system,
        latest,
    );
    let as_values =
        contract.validate_document_properties_v3("missing", properties, &system, latest);
    assert_eq!(format!("{as_values:?}"), format!("{through_json:?}"));
    assert!(format!("{as_values:?}").contains("InvalidDocumentTypeError"));
}
