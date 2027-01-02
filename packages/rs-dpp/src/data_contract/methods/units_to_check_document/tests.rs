use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::schema::DataContractSchemaMethodsV0;
use crate::data_contract::DataContract;
use crate::tests::fixtures::get_data_contract_fixture;
use platform_value::{platform_value, Value};
use platform_version::version::fee::smart_contract::FeeSmartContractSchemaUnits;
use platform_version::version::PlatformVersion;
use std::time::Instant;

const PATTERN: &str = "^[a-z]{1,8}$";

/// A contract whose documents of the type `item` hold these properties.
fn contract(properties: Value) -> DataContract {
    contract_of(platform_value!({ "properties": properties }))
}

/// A contract with a document type `item` of this schema, for an object that has no more
/// properties than it lists.
fn contract_of(mut schema: Value) -> DataContract {
    let platform_version = PlatformVersion::latest();
    for (keyword, value) in [
        ("type", Value::from("object")),
        ("additionalProperties", Value::from(false)),
    ] {
        schema
            .insert(keyword.to_string(), value)
            .expect("the schema should be a map");
    }
    let mut contract =
        get_data_contract_fixture(None, 0, platform_version.protocol_version).data_contract_owned();
    contract
        .set_document_schema("item", schema, true, &mut vec![], platform_version)
        .expect("the document type should register");
    contract
}

fn units(contract: &DataContract, properties: Value) -> u64 {
    units_up_to(contract, properties, u64::MAX)
}

fn units_up_to(contract: &DataContract, properties: Value, most: u64) -> u64 {
    let document_type = contract
        .document_type_for_name("item")
        .expect("the document type should be there");
    let properties = properties
        .into_btree_string_map()
        .expect("the properties should be a map");
    contract
        .units_to_check_document(document_type, &properties, most, PlatformVersion::latest())
        .expect("the units should be counted")
}

fn prices() -> FeeSmartContractSchemaUnits {
    PlatformVersion::latest().fee_version.smart_contract.schema
}

/// What a byte of a text costs that is matched against [`PATTERN`]: two steps, and a class and a
/// step for each of the eight characters.
fn for_a_byte() -> u64 {
    let prices = prices();
    u64::from(prices.text_byte)
        + 10 * u64::from(prices.step_byte)
        + 8 * u64::from(prices.class_byte)
}

fn for_compiling() -> u64 {
    let prices = prices();
    u64::from(prices.pattern) + for_a_byte() * u64::from(prices.compiled_as_bytes)
}

/// What an object costs that has so many of the properties its schema lists.
fn for_object(has: u64, listed: u64) -> u64 {
    let prices = prices();
    u64::from(prices.value) + has * u64::from(prices.entry) + listed * u64::from(prices.property)
}

/// What a list costs beside its elements.
fn for_list(elements: u64) -> u64 {
    u64::from(prices().value) + elements * u64::from(prices().compared)
}

/// What a text costs beside its pattern.
fn for_text(text: &str) -> u64 {
    u64::from(prices().value) + text.len() as u64 / u64::from(prices().read_bytes)
}

#[test]
fn should_charge_for_matching_each_text_and_for_compiling_each_pattern_once() {
    let name = |position: u32| {
        platform_value!({
            "type": "string", "maxLength": 8, "pattern": PATTERN, "position": position,
        })
    };
    let contract = contract(platform_value!({
        "first": name(0),
        "second": name(1),
        "note": { "type": "string", "maxLength": 100, "position": 2 },
    }));
    assert_eq!(units(&contract, platform_value!({})), for_object(0, 3));
    let text = "a note that is a little longer";
    let note = platform_value!({ "note": text, "unknown": "abc" });
    assert_eq!(units(&contract, note), for_object(2, 3) + for_text(text));
    let first = platform_value!({ "first": "abc" });
    assert_eq!(
        units(&contract, first),
        for_object(1, 3) + for_text("abc") + for_compiling() + 4 * for_a_byte()
    );
    // Too long for the property and longer than the pattern allows: a check might match it still.
    let long = "a".repeat(99);
    let both = platform_value!({ "first": "abc", "second": long.as_str() });
    assert_eq!(
        units(&contract, both),
        for_object(2, 3) + for_text("abc") + for_text(&long) + for_compiling() + 104 * for_a_byte()
    );
}

#[test]
fn should_charge_for_the_texts_of_lists_and_nested_objects() {
    let contract = contract(platform_value!({
        "tags": {
            "type": "array",
            "items": { "type": "string", "maxLength": 8, "pattern": PATTERN },
            "maxItems": 4,
            "position": 0,
        },
        "place": {
            "type": "object",
            "properties": {
                "city": {
                    "type": "string", "maxLength": 8, "pattern": PATTERN, "position": 0,
                },
                "street": { "type": "string", "maxLength": 8, "position": 1 },
            },
            "required": ["city"],
            "additionalProperties": false,
            "position": 1,
        },
    }));
    let tags = platform_value!({ "tags": ["a", "bc", ""] });
    assert_eq!(
        units(&contract, tags),
        for_object(1, 2) + for_list(3) + 3 * for_text("a") + for_compiling() + 6 * for_a_byte()
    );
    let place = platform_value!({ "place": { "city": "bonn", "street": "am rhein" } });
    assert_eq!(
        units(&contract, place),
        for_object(1, 2)
            + for_object(2, 2)
            + u64::from(prices().compared)
            + 2 * for_text("bonn")
            + for_compiling()
            + 5 * for_a_byte()
    );
}

#[test]
fn should_charge_for_finding_out_whether_a_document_enters_a_contest() {
    let contract = contract_of(platform_value!({
        "documentsMutable": false,
        "properties": {
            "label": { "type": "string", "maxLength": 63, "position": 0 },
        },
        "indices": [{
            "name": "byLabel",
            "properties": [{ "label": "asc" }],
            "unique": true,
            "contested": {
                "fieldMatches": [{ "field": "label", "regexPattern": PATTERN }],
                "resolution": 0,
            },
        }],
    }));
    assert_eq!(units(&contract, platform_value!({})), for_object(0, 1));
    assert_eq!(
        units(&contract, platform_value!({ "label": "abc" })),
        for_object(1, 1) + for_text("abc") + for_compiling() + 4 * for_a_byte()
    );
}

#[test]
fn should_charge_for_looking_for_a_value_among_the_allowed_ones() {
    let one_of = |count: usize| -> Vec<Value> {
        (0..count)
            .map(|index| Value::Text(format!("{index:03}")))
            .collect()
    };
    let list = |count: usize, position: u32| {
        platform_value!({
            "type": "array",
            "items": { "type": "string", "maxLength": 3, "enum": Value::Array(one_of(count)) },
            "maxItems": 100,
            "position": position,
        })
    };
    let contract = contract(platform_value!({ "few": list(16, 0), "many": list(300, 1) }));
    let document = |name: &str, elements: usize| {
        Value::Map(vec![(name.into(), Value::Array(one_of(elements)))])
    };
    let for_elements = |count: u64| for_object(1, 2) + for_list(count) + count * for_text("000");
    let collected = u64::from(prices().collected);
    let once = |values: u64| values * collected + 3 * values / u64::from(prices().read_bytes);
    // Each of the elements is compared with each of the 16, of three bytes.
    let compared = 16 * u64::from(prices().compared) + 48 / u64::from(prices().read_bytes);
    for count in [1, 5] {
        assert_eq!(
            units(&contract, document("few", count)),
            for_elements(count as u64) + once(16) + count as u64 * compared
        );
    }
    // The 300 are put into a set, and each element is looked up there.
    for count in [1, 5] {
        assert_eq!(
            units(&contract, document("many", count)),
            for_elements(count as u64) + once(300) + count as u64 * collected
        );
    }
}

#[test]
fn should_charge_for_looking_for_an_element_that_is_there_twice() {
    let contract = contract(platform_value!({
        "numbers": {
            "type": "array",
            "items": { "type": "integer" },
            "maxItems": 100,
            "uniqueItems": true,
            "position": 0,
        },
    }));
    let document = |count: u64| {
        let numbers = (0..count).map(Value::U64).collect();
        Value::Map(vec![("numbers".into(), Value::Array(numbers))])
    };
    let for_elements = |count: u64| for_object(1, 1) + for_list(count) + count * for_list(0);
    assert_eq!(
        units(&contract, document(15)),
        for_elements(15) + 15 * 15 * u64::from(prices().compared)
    );
    assert_eq!(
        units(&contract, document(16)),
        for_elements(16) + 16 * u64::from(prices().collected)
    );
}

#[test]
fn should_charge_for_each_property_a_rule_reads() {
    let text = |position: u32| platform_value!({ "type": "string", "maxLength": 1000, "position": position });
    let properties = platform_value!({ "title": text(0), "body": text(1) });
    let without = contract_of(platform_value!({ "properties": properties.clone() }));
    let ruled = contract_of(platform_value!({
        "properties": properties,
        "propertyConstraints": {
            "short": { "lessThan": [{ "add": [{ "length": "title" }, { "length": "body" }] }, 900] },
            "named": { "present": "title" },
        },
        "immutable": [{ "property": "title", "when": { "present": "title" } }],
    }));
    let body = "a".repeat(800);
    let document = platform_value!({ "body": body.as_str() });
    let prices = prices();
    let for_a_read = u64::from(prices.rule_read) + u64::from(prices.compared);
    let to_read = u64::from(prices.compared) + 800 / u64::from(prices.read_bytes);
    assert_eq!(
        units(&ruled, document.clone()),
        units(&without, document) + 4 * for_a_read + to_read
    );
}

#[test]
fn should_charge_for_generating_a_text_from_another() {
    let contract = contract(platform_value!({
        "name": { "type": "string", "maxLength": 1000, "position": 0 },
        "folded": {
            "type": "string",
            "maxLength": 1000,
            "generatedFrom": {
                "function": "sys.stringTransformations.lowercase",
                "params": ["name"],
            },
            "position": 1,
        },
    }));
    let to_generate = |properties: Value| {
        let document_type = contract
            .document_type_for_name("item")
            .expect("the document type should be there");
        let properties = properties
            .into_btree_string_map()
            .expect("the properties should be a map");
        contract.units_to_generate_properties(document_type, &properties, PlatformVersion::latest())
    };
    assert_eq!(to_generate(platform_value!({})), 0);
    let name = "a".repeat(1000);
    assert_eq!(
        to_generate(platform_value!({ "name": name.as_str() })),
        1000 * u64::from(prices().generated_byte)
    );
}

/// A comparison ends where two values differ, and the constant is measured once.
#[test]
fn should_charge_for_reading_a_constant_once_and_for_what_is_compared_with_it() {
    let constant: Vec<Value> = (0..5000u64).map(Value::U64).collect();
    let contract = contract(platform_value!({
        "numbers": {
            "type": "array",
            "items": { "type": "integer" },
            "contains": { "const": Value::Array(constant) },
            "maxItems": 100,
            "position": 0,
        },
    }));
    let numbers = (0..10).map(Value::U64).collect();
    let document = Value::Map(vec![("numbers".into(), Value::Array(numbers))]);
    let once = 5001 * u64::from(prices().collected);
    let for_an_element = 2 * u64::from(prices().value) + u64::from(prices().compared);
    assert_eq!(
        units(&contract, document),
        for_object(1, 1) + for_list(10) + once + 10 * for_an_element
    );
}

#[test]
fn should_charge_more_for_a_long_text_that_is_a_pattern() {
    let text = |position: u32, format: &str| {
        platform_value!({
            "type": "string", "maxLength": 5000, "format": format, "position": position,
        })
    };
    let contract =
        contract(platform_value!({ "link": text(0, "uri"), "pattern": text(1, "regex") }));
    let long = "a".repeat(5000);
    let of = |name: &str| {
        units(
            &contract,
            Value::Map(vec![(name.into(), long.as_str().into())]),
        )
    };
    let prices = prices();
    let for_format = 5000 * u64::from(prices.format_byte);
    assert_eq!(of("link"), for_object(1, 2) + for_text(&long) + for_format);
    assert_eq!(
        of("pattern") - of("link"),
        5000 * 5000 / u64::from(prices.regex_pairs)
    );
}

/// Schemas for a list of one element, for that element and so on, two for each. All of them compare
/// what they are given with a number.
fn schemas_for_lists_in_lists(levels: usize) -> Value {
    (0..levels).fold(
        platform_value!({ "const": 0 }),
        |below, _| platform_value!({ "const": 0, "items": below.clone(), "contains": below }),
    )
}

/// Nothing is paid before it is counted. Reading the value for each schema took more than 100 times
/// as long here, so other work of the machine can not be mistaken for it.
#[test]
fn should_not_read_a_value_again_for_each_schema_it_is_compared_with() {
    const LEVELS: usize = 9;
    let much = Value::Array(vec![Value::Null; 100_000]);
    let value = (0..=LEVELS).fold(much, |inner, _| Value::Array(vec![inner]));
    let document = platform_value!({ "list": value });
    let time_with = |levels: usize| {
        let contract = contract(platform_value!({
            "list": {
                "type": "array",
                "items": { "type": "integer" },
                "contains": schemas_for_lists_in_lists(levels),
                "maxItems": 1,
                "position": 0,
            },
        }));
        let time = |document: Value| {
            let start = Instant::now();
            units(&contract, document);
            start.elapsed()
        };
        let times = (0..5).map(|_| time(document.clone()));
        times.min().expect("a time")
    };
    let (few, many) = (time_with(0), time_with(LEVELS));
    assert!(many < 10 * few, "{few:?} became {many:?}");
}

#[test]
fn should_not_count_much_further_than_what_may_be_paid() {
    let contract = contract(platform_value!({
        "numbers": {
            "type": "array",
            "items": { "type": "integer" },
            "maxItems": 100,
            "position": 0,
        },
    }));
    let numbers = (0..100).map(Value::U64).collect();
    let document = Value::Map(vec![("numbers".into(), Value::Array(numbers))]);
    let all = units(&contract, document.clone());
    assert_eq!(units_up_to(&contract, document.clone(), all), all);
    let for_a_number = u64::from(prices().value);
    for most in [0, 1, 10 * for_a_number, all - 1] {
        let counted = units_up_to(&contract, document.clone(), most);
        assert!(
            counted > most && counted <= most + for_object(1, 1) + for_list(100),
            "{counted} up to {most}"
        );
    }
}
