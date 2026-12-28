//! `generatedFrom` with a random function: `sys.random.uniform`
//! draws an integer property from its `minimum` to its `maximum` once the block's transitions
//! are accepted. The parse is `apply_generated_from` 1 and the checks against the rest of the
//! type are `validate_generated_from_declarations`; the rules reading such a property are
//! refused where their reads are checked, and a value of another type read from it is not
//! fixed once written. A create leaves the value pending and a replace keeps the stored one
//! (`keep_random_properties`), a client leaves the value out
//! (`regenerate_generated_properties`), and a proof verifier takes it from the proved document
//! (`adopt_state_generated_properties`).
//!
//! Protocol version 17 is the first to admit the function (`random_generated_from`).

use super::refusal_test_support::{assert_refused, CONTRACT_ID};
use super::typed_array_test_helpers::{
    expect_json_schema_error, expect_structure_error, parse_dispatched,
};
use super::*;
use crate::data_contract::config::moderation::{ContractModerationConfig, ContractModerators};
use crate::data_contract::document_type::methods::{
    with_pending_random_stand_ins, with_state_generated_stand_ins, DocumentTypeBasicMethods,
};
use crate::data_contract::document_type::{
    GeneratedFrom, RandomFunction, RandomRange, SystemFunction,
};
use platform_value::platform_value;

const UNIFORM: &str = "sys.random.uniform";

fn rarity_property() -> Value {
    platform_value!({
        "type": "integer",
        "minimum": 1,
        "maximum": 100,
        "generatedFrom": { "function": UNIFORM, "params": [] },
        "position": 1
    })
}

/// A `card` type: its `name`, and a `rarity` drawn from 1 to 100.
fn card_schema() -> Value {
    platform_value!({
        "type": "object",
        "properties": {
            "name": { "type": "string", "maxLength": 32, "position": 0 },
            "rarity": rarity_property()
        },
        "required": ["name"],
        "additionalProperties": false
    })
}

/// [`card_schema`] with `rarity` replaced by `rarity`.
fn card_schema_with_rarity(rarity: Value) -> Value {
    let mut schema = card_schema();
    schema
        .get_mut("properties")
        .expect("properties")
        .expect("properties are present")
        .insert("rarity".to_string(), rarity)
        .expect("properties are a map");
    schema
}

/// [`card_schema`] with `key` set to `value` at the type level.
fn card_schema_with(key: &str, value: Value) -> Value {
    let mut schema = card_schema();
    schema
        .insert(key.to_string(), value)
        .expect("the schema is a map");
    schema
}

fn parse(schema: Value) -> DocumentType {
    parse_dispatched(schema, PlatformVersion::latest(), true).expect("the schema parses")
}

/// Both parses refuse the declaration: the validating one natively or with the parser's
/// structure error, the one that skips the schema check with the parser's.
fn expect_refused(schema: Value, needle: &str) {
    let platform_version = PlatformVersion::latest();
    assert!(
        parse_dispatched(schema.clone(), platform_version, true).is_err(),
        "a validating parse refuses it ({needle})"
    );
    expect_structure_error(parse_dispatched(schema, platform_version, false), needle);
}

/// Registration refuses the declaration with the parser's structure error.
fn expect_refused_at_registration(schema: Value, needle: &str) {
    expect_structure_error(
        parse_dispatched(schema, PlatformVersion::latest(), true),
        needle,
    );
}

/// `schema` registered as a `card` of a contract whose owner moderates it, so the type may
/// declare `moderatorAbilities`.
fn parse_moderated(schema: Value) -> Result<DocumentType, ProtocolError> {
    let platform_version = PlatformVersion::latest();
    let config = DataContractConfig::default_for_version(platform_version)
        .expect("default config available")
        .with_moderation(Some(ContractModerationConfig {
            banlist: true,
            suspensions: false,
            moderators: ContractModerators::ContractOwner,
            warnings: false,
        }));
    DocumentType::try_from_schema(
        Identifier::new(CONTRACT_ID),
        1,
        config.version(),
        "card",
        schema,
        None,
        &BTreeMap::new(),
        &config,
        true,
        &mut vec![],
        platform_version,
    )
}

/// The document types of a contract holding `types`, registered.
fn parse_contract(
    types: Vec<(&str, Value)>,
) -> Result<BTreeMap<String, DocumentType>, ProtocolError> {
    let platform_version = PlatformVersion::latest();
    let config = DataContractConfig::default_for_version(platform_version)
        .expect("default config available");
    DocumentType::create_document_types_from_document_schemas(
        Identifier::new(CONTRACT_ID),
        1,
        config.version(),
        types
            .into_iter()
            .map(|(name, schema)| (name.to_string(), schema))
            .collect(),
        None,
        &BTreeMap::new(),
        &config,
        true,
        false,
        &mut vec![],
        platform_version,
    )
}

/// An identifier property at `position`, referring as `refers_to` says.
fn identifier(position: u64, refers_to: Value) -> Value {
    platform_value!({
        "type": "array",
        "byteArray": true,
        "minItems": 32,
        "maxItems": 32,
        "contentMediaType": "application/x.dash.dpp.identifier",
        "position": position,
        "refersTo": refers_to
    })
}

/// A card nobody changes or deletes, so a `permanentDocument` reference may point at it, its
/// `rarity` drawn, with `extra` set at the type level.
fn permanent_card(extra: Vec<(&str, Value)>) -> Value {
    let mut card = card_schema_with("documentsMutable", Value::Bool(false));
    card.insert("canBeDeleted".to_string(), Value::Bool(false))
        .expect("the schema is a map");
    for (key, value) in extra {
        card.insert(key.to_string(), value)
            .expect("the schema is a map");
    }
    card
}

fn data(entries: Vec<(&str, Value)>) -> BTreeMap<String, Value> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
}

#[test]
fn should_parse_sys_random_uniform_onto_a_bounded_integer_property() {
    let expected = Some(GeneratedFrom {
        function: SystemFunction::Random(RandomFunction::Uniform),
        params: vec![],
        range: RandomRange::new(1, 100),
    });
    let rarity = |document_type: DocumentType| {
        document_type
            .as_ref()
            .flattened_properties()
            .get("rarity")
            .expect("rarity is parsed")
            .generated_from
            .clone()
    };
    assert_eq!(rarity(parse(card_schema())), expected);

    // A signed range parses too
    let signed = card_schema_with_rarity(platform_value!({
        "type": "integer",
        "minimum": -5,
        "maximum": 5,
        "generatedFrom": { "function": UNIFORM, "params": [] },
        "position": 1
    }));
    assert_eq!(
        parse(signed)
            .as_ref()
            .flattened_properties()
            .get("rarity")
            .expect("rarity is parsed")
            .generated_from
            .as_ref()
            .and_then(|generated_from| generated_from.range),
        RandomRange::new(-5, 5)
    );
}

#[test]
fn should_refuse_sys_random_uniform_before_protocol_version_17() {
    // The schema check does not know the name where the function is not admitted, as before it
    // existed, so a validating parse refuses it as an unknown function; the parser alone
    // refuses it as inactive
    for protocol_version in [15, 16] {
        let platform_version = PlatformVersion::get(protocol_version).expect("a known version");
        let error =
            expect_json_schema_error(parse_dispatched(card_schema(), platform_version, true));
        assert_eq!(
            error.instance_path(),
            "/properties/rarity/generatedFrom/function",
            "protocol version {protocol_version} refuses the function's name"
        );
        expect_structure_error(
            parse_dispatched(card_schema(), platform_version, false),
            "is not active at this protocol version",
        );
    }
}

#[test]
fn should_refuse_sys_random_uniform_without_its_empty_params() {
    // A typed definition always holds `params`, so a schema writes the empty list too
    let error = expect_json_schema_error(parse_dispatched(
        card_schema_with_rarity(platform_value!({
            "type": "integer",
            "minimum": 1,
            "maximum": 100,
            "generatedFrom": { "function": UNIFORM },
            "position": 1
        })),
        PlatformVersion::latest(),
        true,
    ));
    assert_eq!(error.keyword(), "required");
}

#[test]
fn should_refuse_sys_random_uniform_before_protocol_version_15() {
    let platform_version = PlatformVersion::get(14).expect("protocol version 14");
    // Protocol version 14's meta-schema refuses the function, and its parser refuses a
    // generated integer property
    expect_json_schema_error(parse_dispatched(card_schema(), platform_version, true));
    expect_structure_error(
        parse_dispatched(card_schema(), platform_version, false),
        "only allowed on string properties",
    );
}

#[test]
fn should_refuse_sys_random_uniform_on_a_property_without_a_bounded_range() {
    let generated = platform_value!({ "function": UNIFORM, "params": [] });
    let refuse = |rarity: Value, needle: &str| {
        expect_refused(card_schema_with_rarity(rarity), needle);
    };
    refuse(
        platform_value!({ "type": "integer", "maximum": 100, "generatedFrom": generated.clone(), "position": 1 }),
        "must declare both a minimum and a maximum",
    );
    refuse(
        platform_value!({ "type": "integer", "minimum": 1, "generatedFrom": generated.clone(), "position": 1 }),
        "must declare both a minimum and a maximum",
    );
    refuse(
        platform_value!({ "type": "integer", "minimum": 10, "maximum": 1, "generatedFrom": generated.clone(), "position": 1 }),
        "may not be above its maximum",
    );
    for (keyword, value) in [
        ("enum", platform_value!([1, 2, 3])),
        ("const", platform_value!(5)),
        ("multipleOf", platform_value!(2)),
        ("exclusiveMinimum", platform_value!(1)),
        ("exclusiveMaximum", platform_value!(100)),
    ] {
        let mut rarity = platform_value!({ "type": "integer", "minimum": 1, "maximum": 100, "generatedFrom": generated.clone(), "position": 1 });
        rarity
            .insert(keyword.to_string(), value)
            .expect("rarity is a map");
        refuse(rarity, &format!("may not declare {keyword}"));
    }
    // A string has no range to draw from
    refuse(
        platform_value!({ "type": "string", "maxLength": 8, "generatedFrom": generated, "position": 1 }),
        "only allowed on an integer property of at most 64 bits",
    );
    // The function takes no parameters
    refuse(
        platform_value!({ "type": "integer", "minimum": 1, "maximum": 100, "generatedFrom": { "function": UNIFORM, "params": ["name"] }, "position": 1 }),
        "takes 0 parameter(s)",
    );
}

#[test]
fn should_admit_sys_random_uniform_in_an_ordinary_index_and_refuse_it_in_a_unique_one() {
    let indices = |unique: bool| platform_value!([{ "name": "byRarity", "properties": [{ "rarity": "asc" }], "skipIfAbsent": ["rarity"], "unique": unique }]);
    let document_type = parse(card_schema_with("indices", indices(false)));
    assert!(document_type.as_ref().indexes().contains_key("byRarity"));

    expect_refused(
        card_schema_with("indices", indices(true)),
        "may not be in unique index \"byRarity\"",
    );
}

/// An index holding a drawn property leaves out a document that waits for it, whatever else it
/// declares, on every parse.
#[test]
fn should_refuse_an_index_that_files_a_document_waiting_for_its_draw() {
    let rarity = platform_value!({
        "type": "u8", "minimum": 1, "maximum": 6, "position": 0,
        "generatedFrom": { "function": UNIFORM, "params": [] }
    });
    let mut power = rarity.clone();
    power
        .insert("position".to_string(), Value::U8(1))
        .expect("a map");
    let schema = |index: Value| {
        let mut index = index;
        index
            .insert("name".to_string(), Value::Text("drawn".to_string()))
            .expect("a map");
        platform_value!({
            "type": "object",
            "documentsMutable": false,
            "properties": {
                "rarity": rarity.clone(),
                "power": power.clone(),
                "stats": {
                    "type": "object",
                    "properties": { "luck": rarity.clone() },
                    "additionalProperties": false,
                    "position": 2
                },
                "name": { "type": "string", "maxLength": 32, "position": 3 },
                "level": { "type": "u8", "minimum": 0, "maximum": 100, "position": 4 },
                "tags": {
                    "type": "array", "minItems": 0, "maxItems": 2, "uniqueItems": true,
                    "items": { "type": "string", "minLength": 1, "maxLength": 8 },
                    "position": 5
                }
            },
            "indices": [index],
            "required": ["stats", "level", "$createdAt"],
            "additionalProperties": false
        })
    };
    let hour = |ttl: bool| {
        let mut window = platform_value!({ "on": "$createdAt", "range": 3600, "step": 3600 });
        if ttl {
            window
                .insert("ttl".to_string(), Value::U32(3600))
                .expect("a map");
        }
        window
    };
    let with = |mut index: Value, skip: Value| {
        index
            .insert("skipIfAbsent".to_string(), skip)
            .expect("a map");
        index
    };
    let by = |name: &str| platform_value!([name]);

    let shapes = [
        platform_value!({ "properties": [{ "rarity": "asc" }] }),
        platform_value!({ "properties": [{ "rarity": "asc" }, { "level": "asc" }],
            "countable": "countable", "rangeCountable": true, "rankedCountable": true }),
        platform_value!({ "properties": [{ "$createdAt": "asc" }, { "rarity": "asc" }],
            "timeRange": hour(false) }),
        platform_value!({ "properties": [{ "$createdAt": "asc" }, { "rarity": "asc" }],
            "timeRange": hour(true) }),
        platform_value!({ "properties": [{ "level": "asc" }, { "rarity": "asc" }],
            "integerRange": { "on": "level", "range": 20, "step": 10 } }),
        platform_value!({ "properties": [{ "tags": "asc" }, { "rarity": "asc" }] }),
    ];
    for index in shapes {
        for full_validation in [true, false] {
            expect_structure_error(
                parse_dispatched(
                    schema(index.clone()),
                    PlatformVersion::latest(),
                    full_validation,
                ),
                "add \"skipIfAbsent\": [\"rarity\"] to the index",
            );
        }
        parse(schema(with(index, by("rarity"))));
    }

    // Leaving out a document without another value is not enough
    let with_name = platform_value!({ "properties": [{ "name": "asc" }, { "rarity": "asc" }] });
    expect_refused(
        schema(with(with_name.clone(), by("name"))),
        "would file a document that waits for its draw under the missing value",
    );
    parse(schema(with(with_name.clone(), by("rarity"))));
    parse(schema(with(with_name, Value::Bool(true))));
    // Nor is leaving out one without any value
    expect_refused(
        schema(platform_value!({
            "properties": [{ "rarity": "asc" }], "nullSearchable": false
        })),
        "add \"skipIfAbsent\": [\"rarity\"] to the index",
    );

    // The values of a document are drawn together, so one of several is enough
    let several = platform_value!({
        "properties": [{ "rarity": "asc" }, { "power": "asc" }, { "stats.luck": "asc" }]
    });
    expect_refused(schema(several.clone()), "add \"skipIfAbsent\"");
    for name in ["rarity", "power"] {
        parse(schema(with(several.clone(), by(name))));
    }

    // An index can not skip on a member of an object
    let nested = platform_value!({ "properties": [{ "stats.luck": "asc" }] });
    expect_refused(
        schema(nested),
        "declare \"stats.luck\" outside its object, or leave it out of the index",
    );
}

#[test]
fn should_refuse_sys_random_uniform_on_a_type_that_keeps_no_document_or_keeps_history() {
    expect_refused(
        card_schema_with("documentsKeepHistory", Value::Bool(true)),
        "would keep the document as it was without it",
    );

    let index_only = platform_value!({
        "type": "object",
        "indexOnly": true,
        "documentsMutable": false,
        "indices": [
            {
                "name": "byName",
                "properties": [{ "name": "asc" }],
                "terminal": "$ownerId"
            },
            {
                "name": "byRarity",
                "properties": [{ "name": "asc" }, { "rarity": "asc" }],
                "skipIfAbsent": true,
                "terminal": "$ownerId"
            }
        ],
        "properties": {
            "name": { "type": "string", "maxLength": 32, "position": 0 },
            "rarity": rarity_property()
        },
        "required": ["name"],
        "additionalProperties": false
    });
    expect_refused(index_only, "an indexOnly type keeps no document");
}

#[test]
fn should_leave_the_value_pending_on_a_create_and_refuse_a_sent_one() {
    let document_type = parse(card_schema());

    let mut created = data(vec![("name", Value::Text("Ace".to_string()))]);
    assert_eq!(
        document_type
            .as_ref()
            .keep_random_properties(&mut created, None),
        None
    );
    assert_eq!(created.get("rarity"), None);
    assert_eq!(
        document_type.pending_random_properties(&created),
        vec!["rarity"]
    );

    // A client cannot pick the value
    let mut sent = data(vec![
        ("name", Value::Text("Ace".to_string())),
        ("rarity", Value::U8(100)),
    ]);
    assert!(document_type
        .as_ref()
        .keep_random_properties(&mut sent, None)
        .is_some());
}

#[test]
fn should_keep_the_stored_value_on_a_replace() {
    let document_type = parse(card_schema());
    let stored = data(vec![
        ("name", Value::Text("Ace".to_string())),
        ("rarity", Value::U8(73)),
    ]);
    assert!(document_type.pending_random_properties(&stored).is_empty());

    // Left out, the stored value is written back
    let mut replaced = data(vec![("name", Value::Text("King".to_string()))]);
    assert_eq!(
        document_type
            .as_ref()
            .keep_random_properties(&mut replaced, Some(&stored)),
        None
    );
    assert_eq!(replaced.get("rarity"), Some(&Value::U8(73)));

    // Sent, it must be the stored value, at any width
    let mut kept = data(vec![
        ("name", Value::Text("King".to_string())),
        ("rarity", Value::U64(73)),
    ]);
    assert_eq!(
        document_type
            .as_ref()
            .keep_random_properties(&mut kept, Some(&stored)),
        None
    );
    let mut rerolled = data(vec![
        ("name", Value::Text("King".to_string())),
        ("rarity", Value::U8(99)),
    ]);
    assert!(document_type
        .as_ref()
        .keep_random_properties(&mut rerolled, Some(&stored))
        .is_some());
}

#[test]
fn should_keep_a_pending_value_absent_on_a_replace_and_refuse_a_sent_one() {
    let document_type = parse(card_schema());
    let stored = data(vec![("name", Value::Text("Ace".to_string()))]);

    let mut replaced = data(vec![("name", Value::Text("King".to_string()))]);
    assert_eq!(
        document_type
            .as_ref()
            .keep_random_properties(&mut replaced, Some(&stored)),
        None
    );
    assert_eq!(
        document_type.pending_random_properties(&replaced),
        vec!["rarity"]
    );

    let mut sent = data(vec![
        ("name", Value::Text("King".to_string())),
        ("rarity", Value::U8(73)),
    ]);
    assert!(document_type
        .as_ref()
        .keep_random_properties(&mut sent, Some(&stored))
        .is_some());
}

/// A card holding its drawn `rarity` in `stats`, which `required` and `requiredSince` put
/// around every document or not.
fn nested_card_schema(stats_required: bool, required_since: Option<u32>) -> Value {
    let mut stats = platform_value!({
        "type": "object",
        "properties": {
            "rarity": {
                "type": "u8",
                "minimum": 1,
                "maximum": 100,
                "generatedFrom": { "function": UNIFORM, "params": [] },
                "position": 0
            }
        },
        "additionalProperties": false,
        "position": 1
    });
    if let Some(version) = required_since {
        stats
            .insert("requiredSince".to_string(), Value::U32(version))
            .expect("stats is a map");
    }
    let required = if stats_required {
        platform_value!(["name", "stats"])
    } else {
        platform_value!(["name"])
    };
    platform_value!({
        "type": "object",
        "properties": {
            "name": { "type": "string", "maxLength": 32, "position": 0 },
            "stats": stats
        },
        "required": required,
        "additionalProperties": false
    })
}

#[test]
fn should_refuse_a_required_property_drawn_at_random_and_an_optional_object_around_one() {
    expect_refused(
        card_schema_with("required", platform_value!(["name", "rarity"])),
        "so the property may not be required",
    );
    let mut since = rarity_property();
    since
        .insert("requiredSince".to_string(), Value::U32(1))
        .expect("the property is a map");
    let mut required_since = card_schema_with_rarity(since);
    required_since
        .insert("required".to_string(), platform_value!(["name", "rarity"]))
        .expect("the schema is a map");
    expect_refused(required_since, "so the property may not be required");

    for schema in [
        nested_card_schema(false, None),
        nested_card_schema(true, Some(1)),
    ] {
        expect_refused(schema, "every document must hold the object");
    }
    let document_type = parse(nested_card_schema(true, None));
    let created = data(vec![
        ("name", Value::Text("Ace".to_string())),
        ("stats", platform_value!({})),
    ]);
    assert_eq!(
        document_type.pending_random_properties(&created),
        vec!["stats.rarity"]
    );
}

#[test]
fn should_count_the_document_its_values_and_the_index_entries_a_draw_writes() {
    let work = |indices: Value| parse(card_schema_with("indices", indices)).random_draw_work();
    let by_rarity = platform_value!({ "name": "byRarity", "properties": [{ "rarity": "asc" }], "skipIfAbsent": ["rarity"] });
    let by_name = platform_value!({ "name": "byName", "properties": [{ "name": "asc" }] });
    let by_name_and_rarity = platform_value!({
        "name": "byNameAndRarity",
        "properties": [{ "name": "asc" }, { "rarity": "asc" }],
        "skipIfAbsent": ["rarity"]
    });
    // The document and its one value
    assert_eq!(parse(card_schema()).random_draw_work(), 2);
    // One for each 500 elements its lists may have, a property counting as ten: the three
    // properties of this one and 470 elements, and then one more
    let holding = |elements: u32| {
        parse(card_schema_with_property_and_indices(
            "marks",
            platform_value!({
                "type": "array", "items": { "type": "integer", "minimum": 0, "maximum": 9 },
                "maxItems": elements, "position": 2
            }),
            false,
            Value::Array(vec![by_name.clone()]),
        ))
        .random_draw_work()
    };
    assert_eq!(
        [holding(470), holding(471), holding(971)],
        [2 + 2, 3 + 2, 4 + 2]
    );
    // An entry added: itself and each property of its index
    assert_eq!(work(Value::Array(vec![by_rarity.clone()])), 2 + 2);
    // An entry refreshed: itself, and one for each four properties or part of them
    assert_eq!(work(Value::Array(vec![by_name.clone()])), 2 + 2);
    let by_properties = |properties: &[&str]| {
        let properties: Vec<Value> = properties
            .iter()
            .map(|property| platform_value!({ *property: "asc" }))
            .collect();
        Value::Array(vec![
            platform_value!({ "name": "byAll", "properties": properties }),
        ])
    };
    let four = ["name", "$ownerId", "$createdAt", "$updatedAt"];
    assert_eq!(work(by_properties(&four)), 2 + 2);
    let five = [
        "name",
        "$ownerId",
        "$createdAt",
        "$updatedAt",
        "$transferredAt",
    ];
    assert_eq!(work(by_properties(&five)), 2 + 3);
    assert_eq!(
        work(Value::Array(vec![by_rarity, by_name, by_name_and_rarity])),
        2 + 2 + 2 + 3
    );
    // Each ranking has a row of its own for the entry, and two of them count as a property
    let ranked = |properties: &[&str], levels: &[&str], skips: bool| {
        let properties: Vec<Value> = properties
            .iter()
            .map(|property| platform_value!({ *property: "asc" }))
            .collect();
        let mut index = platform_value!({
            "name": "ranked", "properties": properties,
            "countable": "countable", "rangeCountable": true,
            "rankedCountable": { "at": levels.to_vec() }
        });
        if skips {
            index
                .insert("skipIfAbsent".to_string(), platform_value!(["rarity"]))
                .expect("the index is a map");
        }
        work(Value::Array(vec![index]))
    };
    assert_eq!(ranked(&["name", "rarity"], &["rarity"], true), 2 + 4);
    let five_after = ["rarity", "name", "$ownerId", "$createdAt", "$updatedAt"];
    assert_eq!(ranked(&five_after, &five_after[..2], true), 2 + 7);
    assert_eq!(ranked(&five_after, &five_after, true), 2 + 9);
    assert_eq!(ranked(&["name"], &["name"], false), 2 + 3);
    assert_eq!(ranked(&four, &four[3..], false), 2 + 3);
    assert_eq!(ranked(&four, &four, false), 2 + 4);
    assert_eq!(ranked(&five, &five, false), 2 + 6);

    // Each axis is a ranking of its own
    let on_every_axis = card_schema_with_property_and_indices(
        "score",
        platform_value!({ "type": "integer", "minimum": 0, "maximum": 100, "position": 2 }),
        true,
        platform_value!([{
            "name": "ranked", "properties": [{ "name": "asc" }],
            "countable": "countable", "rangeCountable": true, "rankedCountable": true,
            "summable": "score", "rangeSummable": true, "rankedSummable": true,
            "rankedAverageable": true
        }]),
    );
    assert_eq!(parse(on_every_axis).random_draw_work(), 2 + 1 + 1 + 2);

    // A window index files the document in every window it falls into: eight entries
    let windowed = |properties: Value| {
        let mut index = platform_value!({
            "name": "byPriceWindow",
            "properties": properties.clone(),
            "integerRange": { "on": "price", "range": 80u64, "step": 10u64 }
        });
        if properties
            .as_array()
            .is_some_and(|properties| properties.len() > 1)
        {
            index
                .insert("skipIfAbsent".to_string(), platform_value!(["rarity"]))
                .expect("the index is a map");
        }
        let mut schema = card_schema_with_property_and_indices(
            "price",
            platform_value!({ "type": "integer", "minimum": 0, "maximum": 1000, "position": 2 }),
            true,
            platform_value!([index]),
        );
        schema
            .insert("documentsMutable".to_string(), Value::Bool(false))
            .expect("the schema is a map");
        parse(schema).random_draw_work()
    };
    let with_rarity = platform_value!([{ "price": "asc" }, { "rarity": "asc" }]);
    assert_eq!(windowed(with_rarity), 2 + 8 * 3);
    assert_eq!(windowed(platform_value!([{ "price": "asc" }])), 2 + 8 * 2);

    // A type drawing nothing takes no work
    let plain = platform_value!({
        "type": "object",
        "properties": { "name": { "type": "string", "maxLength": 32, "position": 0 } },
        "indices": [{ "name": "byName", "properties": [{ "name": "asc" }] }],
        "additionalProperties": false
    });
    assert_eq!(parse(plain).random_draw_work(), 0);
}

#[test]
fn should_refuse_a_type_whose_documents_take_too_much_draw_work_only_at_registration() {
    let platform_version = PlatformVersion::latest();
    let indices: Vec<Value> = (0..10)
        .map(|index| {
            platform_value!({
                "name": format!("byRarity{index}"),
                "properties": [
                    { "rarity": "asc" }, { "name": "asc" }, { "$ownerId": "asc" },
                    { "$createdAt": "asc" }, { "$updatedAt": "asc" },
                    { format!("extra{index}"): "asc" }
                ],
                "skipIfAbsent": ["rarity"]
            })
        })
        .collect();
    let mut schema = card_schema_with("indices", Value::Array(indices));
    let properties = schema
        .get_mut("properties")
        .expect("properties")
        .expect("properties are present");
    for index in 0..10u64 {
        properties
            .insert(
                format!("extra{index}"),
                platform_value!({ "type": "string", "maxLength": 8, "position": 2 + index }),
            )
            .expect("properties are a map");
    }
    // Ten indexes of six properties: 2 + 10 * 7 units, over the 64 a document may take
    expect_structure_error(
        parse_dispatched(schema.clone(), platform_version, true),
        "takes 72 units of work, over the maximum of 64",
    );
    // A type read back from state registered under the limit of its time
    assert_eq!(
        parse_dispatched(schema, platform_version, false)
            .expect("the stored type reads back")
            .random_draw_work(),
        72
    );
}

#[test]
fn should_freeze_the_range_and_the_properties_drawn_at_random_on_an_update() {
    let platform_version = PlatformVersion::latest();
    let update = |old: Value, new: Value| {
        let old = parse(old);
        let new = parse(new);
        old.as_ref()
            .validate_update(new.as_ref(), 2, platform_version)
            .expect("the update is judged")
    };
    let with_range = |minimum: u64, maximum: u64| {
        card_schema_with_rarity(platform_value!({
            "type": "u8",
            "minimum": minimum,
            "maximum": maximum,
            "generatedFrom": { "function": UNIFORM, "params": [] },
            "position": 1
        }))
    };
    let mut plain = with_range(1, 100);
    plain
        .get_mut("properties")
        .expect("properties")
        .expect("properties are present")
        .remove("rarity")
        .expect("rarity is there");

    assert!(update(with_range(1, 100), with_range(1, 100)).is_valid());
    // Widening the range is an ordinary change of a property a client writes
    for (minimum, maximum) in [(0, 100), (1, 101), (2, 100), (1, 99)] {
        let result = update(with_range(1, 100), with_range(minimum, maximum));
        let error = result.errors.first().expect("the range is frozen");
        assert!(
            error
                .to_string()
                .contains("the range its value is drawn from"),
            "{error}"
        );
    }
    let result = update(plain.clone(), with_range(1, 100));
    let error = result.errors.first().expect("the addition is refused");
    assert!(error.to_string().contains("drawn at random"), "{error}");
    assert!(!update(with_range(1, 100), plain).is_valid());
}

#[test]
fn should_judge_a_pending_document_as_it_stands_once_drawn() {
    // The schema check counts the value the draw adds, for consensus as for a client
    let document_type = parse(nested_card_schema(true, None));
    let fields = document_type.generated_from_fields();
    let pending = platform_value!({ "name": "Ace", "stats": {} });
    let drawn_shape = platform_value!({ "name": "Ace", "stats": { "rarity": 1i64 } });
    assert_eq!(
        with_pending_random_stand_ins(fields, pending.clone()),
        drawn_shape
    );
    assert_eq!(with_state_generated_stand_ins(fields, pending), drawn_shape);
}

#[test]
fn should_leave_the_value_to_the_platform_on_a_client() {
    let document_type = parse(card_schema());
    let platform_version = PlatformVersion::latest();

    // The transition builders remove it, whatever the document holds
    let mut properties = data(vec![
        ("name", Value::Text("Ace".to_string())),
        ("rarity", Value::U8(73)),
    ]);
    document_type
        .regenerate_generated_properties(&mut properties, platform_version)
        .expect("the regeneration runs");
    assert_eq!(
        properties,
        data(vec![("name", Value::Text("Ace".to_string()))])
    );

    // The document check does not refuse it left out, nor held
    let check = |properties: BTreeMap<String, Value>| {
        document_type
            .as_ref()
            .validate_generated_from_properties(&Value::from(properties), platform_version)
            .expect("the check runs")
    };
    assert!(check(data(vec![("name", Value::Text("Ace".to_string()))])).is_valid());
    assert!(check(data(vec![
        ("name", Value::Text("Ace".to_string())),
        ("rarity", Value::U8(73))
    ]))
    .is_valid());
}

#[test]
fn should_take_the_proved_value_into_a_rebuilt_document() {
    let document_type = parse(card_schema());
    let proved = data(vec![
        ("name", Value::Text("Ace".to_string())),
        ("rarity", Value::U8(73)),
    ]);

    let mut rebuilt = data(vec![("name", Value::Text("Ace".to_string()))]);
    document_type
        .as_ref()
        .adopt_state_generated_properties(&mut rebuilt, &proved);
    assert_eq!(rebuilt, proved);

    // A proof of the document before its draw leaves the value pending
    let pending = data(vec![("name", Value::Text("Ace".to_string()))]);
    let mut rebuilt = pending.clone();
    document_type
        .as_ref()
        .adopt_state_generated_properties(&mut rebuilt, &pending);
    assert_eq!(rebuilt, pending);
}

#[test]
fn should_refuse_sys_random_uniform_on_a_type_with_a_contested_index() {
    // The contested index is on another property: the document a contest awards would still
    // never be drawn
    let contested = platform_value!([{
        "name": "byName",
        "properties": [{ "name": "asc" }],
        "unique": true,
        "contested": {
            "fieldMatches": [{ "field": "name", "regexPattern": "^[a-z]{3,5}$" }],
            "resolution": 0
        }
    }]);
    expect_refused(
        permanent_card(vec![("indices", contested)]),
        "has contested index \"byName\"",
    );
}

#[test]
fn should_refuse_summing_or_averaging_a_property_drawn_at_random() {
    // A summed property has to be required, which a drawn one may not be
    let unsummable = "must be listed in the document type's `required` array";
    expect_refused(
        card_schema_with("documentsSummable", Value::Text("rarity".to_string())),
        unsummable,
    );
    for keyword in ["summable", "averageable"] {
        let mut index = platform_value!({ "name": "byName", "properties": [{ "name": "asc" }] });
        index
            .insert(keyword.to_string(), Value::Text("rarity".to_string()))
            .expect("the index is a map");
        expect_refused(
            card_schema_with("indices", Value::Array(vec![index])),
            unsummable,
        );
    }
}

/// [`card_schema`] with a property `name` of `schema`, required when `required`, and
/// `indices`.
fn card_schema_with_property_and_indices(
    name: &str,
    schema: Value,
    required: bool,
    indices: Value,
) -> Value {
    let mut card = card_schema_with("indices", indices);
    card.get_mut("properties")
        .expect("properties")
        .expect("properties are present")
        .insert(name.to_string(), schema)
        .expect("properties are a map");
    if required {
        card.get_mut("required")
            .expect("required")
            .expect("required is present")
            .push(Value::Text(name.to_string()))
            .expect("required is an array");
    }
    card
}

#[test]
fn should_refuse_an_index_holding_a_property_drawn_at_random_that_sums_or_windows_it() {
    // The draw would move the document's amount into the total of another rarity
    expect_refused(
        card_schema_with_property_and_indices(
            "amount",
            platform_value!({ "type": "integer", "minimum": 0, "maximum": 1000, "position": 2 }),
            true,
            platform_value!([{
                "name": "byRarity",
                "properties": [{ "rarity": "asc" }],
                "skipIfAbsent": ["rarity"],
                "summable": "amount"
            }]),
        ),
        "index \"byRarity\" holding the property may not sum or average \"amount\"",
    );
    // One rarity sits in more windows than another
    expect_refused(
        card_schema_with(
            "indices",
            platform_value!([{
                "name": "byRarityWindow",
                "properties": [{ "rarity": "asc" }],
                "skipIfAbsent": ["rarity"],
                "integerRange": { "on": "rarity", "range": 20u64, "step": 10u64 }
            }]),
        ),
        "integerRange index \"byRarityWindow\" files a value in every window holding it",
    );
}

#[test]
fn should_refuse_a_window_index_holding_a_property_drawn_at_random_on_a_mutable_type() {
    // A replace could move the price into more windows before the draw
    let schema = card_schema_with_property_and_indices(
        "price",
        platform_value!({ "type": "integer", "minimum": 0, "maximum": 1000, "position": 2 }),
        true,
        platform_value!([{
            "name": "byPriceWindowAndRarity",
            "properties": [{ "price": "asc" }, { "rarity": "asc" }],
            "skipIfAbsent": ["rarity"],
            "integerRange": { "on": "price", "range": 80u64, "step": 10u64 }
        }]),
    );
    expect_refused(
        schema.clone(),
        "integerRange index \"byPriceWindowAndRarity\" files a document in every window its \
         source \"price\" falls in",
    );

    // An immutable card keeps its price, and so does a mutable one listing it immutable
    let mut immutable = schema.clone();
    immutable
        .insert("documentsMutable".to_string(), Value::Bool(false))
        .expect("the schema is a map");
    let mut immutable_price = schema;
    immutable_price
        .insert("immutable".to_string(), platform_value!(["price"]))
        .expect("the schema is a map");
    for schema in [immutable, immutable_price] {
        let document_type = parse(schema);
        assert!(document_type
            .as_ref()
            .indexes()
            .contains_key("byPriceWindowAndRarity"));
    }
}

#[test]
fn should_refuse_skipping_on_a_stored_property_beside_one_drawn_at_random_on_a_mutable_type() {
    let schema = card_schema_with_property_and_indices(
        "tag",
        platform_value!({ "type": "string", "maxLength": 8, "position": 2 }),
        false,
        platform_value!([{
            "name": "byRarityTag",
            "properties": [{ "rarity": "asc" }, { "tag": "asc" }],
            "skipIfAbsent": true
        }]),
    );
    expect_refused(
        schema.clone(),
        "index \"byRarityTag\" skips a document without \"tag\"",
    );

    // A replace can not add the tag to an immutable card, nor to a mutable one listing it
    // immutable
    let mut immutable = schema.clone();
    immutable
        .insert("documentsMutable".to_string(), Value::Bool(false))
        .expect("the schema is a map");
    let mut immutable_tag = schema;
    immutable_tag
        .insert("immutable".to_string(), platform_value!(["tag"]))
        .expect("the schema is a map");
    for schema in [immutable, immutable_tag] {
        let document_type = parse(schema);
        assert!(document_type.as_ref().indexes().contains_key("byRarityTag"));
    }
}

#[test]
fn should_refuse_skipping_beside_a_property_drawn_at_random_on_what_a_moderator_sets() {
    // An immutable card whose moderators may set its tag: a change in the block of the create
    // could add the tag before the draw. (A window source is required, which a field only
    // moderators set can not be, so no moderator moves one.)
    let moderated = |mut schema: Value, field: &str| {
        schema
            .insert("documentsMutable".to_string(), Value::Bool(false))
            .expect("the schema is a map");
        schema
            .insert(
                "moderatorAbilities".to_string(),
                platform_value!({ "changeFields": [field] }),
            )
            .expect("the schema is a map");
        schema
            .get_mut("required")
            .expect("required")
            .expect("required is present")
            .push(Value::Text("$updatedAt".to_string()))
            .expect("required is an array");
        schema
    };
    expect_structure_error(
        parse_moderated(moderated(
            card_schema_with_property_and_indices(
                "tag",
                platform_value!({ "type": "string", "maxLength": 8, "position": 2 }),
                false,
                platform_value!([{
                    "name": "byRarityTag",
                    "properties": [{ "rarity": "asc" }, { "tag": "asc" }],
                    "skipIfAbsent": true
                }]),
            ),
            "tag",
        )),
        "index \"byRarityTag\" skips a document without \"tag\"",
    );
}

#[test]
fn should_refuse_a_property_drawn_at_random_on_a_type_whose_moderators_keep_removal_records() {
    // A restore would put back a card removed before the draw, which nothing draws after
    let with_moderator_delete = |abilities: Value| {
        let mut schema = card_schema_with(
            "indices",
            platform_value!([{ "name": "byRarity", "properties": [{ "rarity": "asc" }], "skipIfAbsent": ["rarity"] }]),
        );
        schema
            .insert("moderatorAbilities".to_string(), abilities)
            .expect("the schema is a map");
        schema
    };
    expect_structure_error(
        parse_moderated(with_moderator_delete(platform_value!({ "delete": true }))),
        "moderators delete its documents keeping a record of them",
    );
    // Without a record there is nothing to restore
    let document_type = parse_moderated(with_moderator_delete(
        platform_value!({ "delete": true, "deleteKeepsRecord": false }),
    ))
    .expect("the schema parses");
    assert!(document_type.as_ref().indexes().contains_key("byRarity"));
}

#[test]
fn should_refuse_a_reference_of_the_type_reading_a_property_drawn_at_random() {
    let with_deck = |where_clause: Value| {
        let mut schema = card_schema();
        schema
            .get_mut("properties")
            .expect("properties")
            .expect("properties are present")
            .insert(
                "deckId".to_string(),
                identifier(
                    2,
                    platform_value!({
                        "type": "permanentDocument",
                        "documentType": "deck",
                        "where": where_clause
                    }),
                ),
            )
            .expect("properties are a map");
        schema
    };
    // The deck's level must equal the card's rarity, or be above it
    for where_clause in [
        platform_value!({ "level": "rarity" }),
        platform_value!({ "level": { "greaterThan": "rarity" } }),
    ] {
        expect_refused(
            with_deck(where_clause),
            "a reference declared on the type reads the property",
        );
    }
}

#[test]
fn should_refuse_an_encrypted_for_key_drawn_at_random() {
    let mut schema = card_schema();
    let properties = schema
        .get_mut("properties")
        .expect("properties")
        .expect("properties are present");
    properties
        .insert(
            "senderKeyId".to_string(),
            platform_value!({ "type": "integer", "minimum": 0, "maximum": 4294967295_u64, "position": 2 }),
        )
        .expect("properties are a map");
    properties
        .insert(
            "secret".to_string(),
            platform_value!({
                "type": "array",
                "byteArray": true,
                "minItems": 32,
                "maxItems": 1040,
                "position": 3,
                "encryptedFor": {
                    "recipient": "$ownerId",
                    "recipientKey": "rarity",
                    "senderKey": "senderKeyId",
                    "scheme": "ecdh-secp256k1-aes256-cbc"
                }
            }),
        )
        .expect("properties are a map");
    expect_refused(schema, "names the property as a key");
}

#[test]
fn should_refuse_a_rule_reading_a_property_drawn_at_random() {
    let drawn = "which the platform draws at random once the block's transitions are accepted";
    // A rule judging a create or a replace, reading the document written or the stored one
    for rule in [
        platform_value!({ "greaterThan": ["rarity", 50] }),
        platform_value!({ "greaterThan": ["$old.rarity", 50] }),
        platform_value!({ "anyOf": [{ "absent": "name" }, { "equal": ["rarity", 1] }] }),
    ] {
        expect_refused(
            card_schema_with("propertyConstraints", platform_value!({ "rare": rule })),
            drawn,
        );
    }
    // A rule judging the owner's delete, which a delete in the block that created the
    // document would judge before the draw
    expect_refused(
        card_schema_with(
            "deleteConstraints",
            platform_value!({ "common": { "lessThan": ["rarity", 50] } }),
        ),
        drawn,
    );
    // The condition an immutable entry is frozen under
    expect_refused_at_registration(
        card_schema_with(
            "immutable",
            platform_value!([{ "property": "name", "when": { "greaterThan": ["rarity", 50] } }]),
        ),
        drawn,
    );
    // The condition of the replace a banned owner may still make
    expect_structure_error(
        parse_moderated(card_schema_with(
            "retractedWhen",
            platform_value!({ "greaterThan": ["rarity", 50] }),
        )),
        drawn,
    );
}

#[test]
fn should_refuse_a_rule_of_another_type_reading_a_property_drawn_at_random() {
    let binder = |rules: Value| {
        platform_value!({
            "type": "object",
            "properties": {
                "cardId": identifier(0, platform_value!({
                    "type": "permanentDocument",
                    "documentType": "card"
                })),
                "label": { "type": "string", "maxLength": 32, "position": 1 }
            },
            "required": ["cardId"],
            "propertyConstraints": rules,
            "additionalProperties": false
        })
    };
    // Through the reference to the card
    assert_refused(
        parse_contract(vec![
            ("card", permanent_card(vec![])),
            (
                "binder",
                binder(platform_value!({
                    "rareOnly": { "greaterThan": [{ "referenced": ["cardId", "rarity"] }, 50] }
                })),
            ),
        ]),
        "draws at random",
    );
    // A count of the cards keyed by their drawn rarity, which a countable index keeps
    let counted_card = permanent_card(vec![(
        "indices",
        platform_value!([{
            "name": "byRarity",
            "properties": [{ "rarity": "asc" }],
            "skipIfAbsent": ["rarity"],
            "countable": "countable"
        }]),
    )]);
    assert_refused(
        parse_contract(vec![
            ("card", counted_card),
            (
                "binder",
                binder(platform_value!({
                    "fewLegends": { "lessThan": [{ "countOf": ["card", { "rarity": 100 }] }, 10] }
                })),
            ),
        ]),
        "\"card\" draws at random",
    );
}

#[test]
fn should_refuse_a_derived_index_property_reading_a_property_drawn_at_random() {
    // The card is immutable and never deleted, so its rarity would be fixed once written but
    // for the draw, which moves no entry of another type
    let binder = |index_property: &str| {
        platform_value!({
            "type": "object",
            "documentsMutable": false,
            "properties": {
                "cardId": identifier(0, platform_value!({
                    "type": "permanentDocument",
                    "documentType": "card"
                })),
                "label": { "type": "string", "maxLength": 32, "position": 1 }
            },
            "indices": [{
                "name": "byDerived",
                "properties": [{ index_property: "asc" }, { "$createdAt": "asc" }]
            }],
            "required": ["cardId", "$createdAt"],
            "additionalProperties": false
        })
    };
    parse_contract(vec![
        ("card", permanent_card(vec![])),
        ("binder", binder("cardId.name")),
    ])
    .expect("a derived index property reading the card's name registers");
    assert_refused(
        parse_contract(vec![
            ("card", permanent_card(vec![])),
            ("binder", binder("cardId.rarity")),
        ]),
        "is drawn at random once the block's transitions are accepted",
    );
}

/// The draw reads the documents its indexes take values from: one unit for each reference, and
/// their types may only hold so much.
#[test]
fn should_bound_the_documents_a_draw_reads_through_references() {
    let marks = |elements: u32, position: u32| {
        platform_value!({
            "type": "array", "items": { "type": "integer", "minimum": 0, "maximum": 9 },
            "maxItems": elements, "position": position
        })
    };
    let set = |elements: u32| {
        platform_value!({
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": false,
            "properties": {
                "name": { "type": "string", "maxLength": 32, "position": 0 },
                "marks": marks(1000, 1),
                "more": marks(500, 2),
                "rest": marks(elements, 3)
            },
            "required": ["name"],
            "additionalProperties": false
        })
    };
    let to_a_set = |position: u64| {
        identifier(
            position,
            platform_value!({ "type": "permanentDocument", "documentType": "set" }),
        )
    };
    let card = |drawn: bool| {
        let mut rarity =
            platform_value!({ "type": "u8", "minimum": 1, "maximum": 6, "position": 2 });
        if drawn {
            rarity
                .insert(
                    "generatedFrom".to_string(),
                    platform_value!({ "function": UNIFORM, "params": [] }),
                )
                .expect("a map");
        }
        platform_value!({
            "type": "object",
            "documentsMutable": false,
            "properties": { "first": to_a_set(0), "second": to_a_set(1), "rarity": rarity },
            "indices": [
                {
                    "name": "bySets",
                    "properties": [{ "first.name": "asc" }, { "second.name": "asc" }]
                },
                {
                    "name": "byFirst",
                    "properties": [{ "first.name": "asc" }, { "first.$ownerId": "asc" }]
                }
            ],
            "required": ["first", "second"],
            "additionalProperties": false
        })
    };
    let work = |types: BTreeMap<String, DocumentType>| types["card"].random_draw_work();
    // The set holds its four properties, 1500 marks and the rest
    let within = parse_contract(vec![("set", set(460)), ("card", card(true))]);
    assert_eq!(work(within.expect("the contract registers")), 2 + 2 + 2 + 2);
    assert_refused(
        parse_contract(vec![("set", set(461)), ("card", card(true))]),
        "may hold more than such a document may, 200 properties or 2000 list elements together",
    );
    let nothing_drawn = parse_contract(vec![("set", set(461)), ("card", card(false))]);
    assert_eq!(work(nothing_drawn.expect("the contract registers")), 0);
}
