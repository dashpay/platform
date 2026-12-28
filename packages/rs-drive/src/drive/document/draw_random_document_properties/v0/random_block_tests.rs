//! Draws over random contracts and random blocks: whatever a block does to the documents it
//! creates, the draw of the next one succeeds, fills every one that is left, and leaves the state
//! that the same block leaves when it creates the documents with their values.

use super::*;
use crate::config::DriveConfig;
use crate::drive::document::paths::contract_document_type_path_vec;
use crate::drive::document::time_range_ttl_windows::paths::window_start_of_key;
use crate::drive::RootTree;
use crate::query::DriveDocumentQuery;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::block::epoch::Epoch;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
use dpp::data_contract::document_type::{DecodedValueBudget, DocumentPropertyType};
use dpp::document::document_methods::DocumentMethodsV0;
use dpp::document::{DocumentV0, DocumentV0Setters};
use dpp::platform_value::{platform_value, Value};
use grovedb::query_result_type::{QueryResultElement, QueryResultType};
use grovedb::{PathQuery, Query};
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::{Rng, SeedableRng};
use std::collections::BTreeSet;

const TYPES: [&str; 2] = ["first", "second"];

/// The integer type, minimum and maximum of a property drawn at random.
fn drawn_property(rng: &mut StdRng, position: u64) -> Value {
    let (integer_type, minimum, maximum) = *[
        ("u8", 0, 255),
        ("u8", 1, 6),
        ("i8", -128, 127),
        ("u16", 300, 65_535),
        ("i32", -5, 5),
        ("u32", 0, i64::from(u32::MAX)),
        ("i64", i64::MIN, i64::MAX),
        ("u64", 7, 7),
    ]
    .choose(rng)
    .expect("there are choices");
    platform_value!({
        "type": integer_type,
        "minimum": minimum,
        "maximum": maximum,
        "generatedFrom": { "function": "sys.random.uniform", "params": [] },
        "position": position
    })
}

fn set(schema: &mut Value, key: &str, value: Value) {
    schema
        .insert(key.to_string(), value)
        .expect("the schema is a map");
}

fn text_list(items: &[&str]) -> Value {
    Value::Array(
        items
            .iter()
            .map(|item| Value::Text(item.to_string()))
            .collect(),
    )
}

/// An object that may have no member.
fn object_schema(position: u32) -> Value {
    platform_value!({
        "type": "object",
        "properties": { "note": { "type": "string", "maxLength": 8, "position": 0 } },
        "additionalProperties": false,
        "position": position
    })
}

/// An object of [`object_schema`], without a member more often than not.
fn random_object(rng: &mut StdRng) -> Value {
    if rng.gen_bool(0.3) {
        platform_value!({ "note": "a note" })
    } else {
        platform_value!({})
    }
}

/// A type with three drawn properties. Not every one is a valid type.
fn random_schema(rng: &mut StdRng) -> Value {
    let mut required = vec!["stats", "$createdAt", "$updatedAt"];
    for property in ["name", "kind", "setId", "meta"] {
        if rng.gen_bool(0.6) {
            required.push(property);
        }
    }
    let mutable = rng.gen_bool(0.7);
    let mut schema = platform_value!({
        "type": "object",
        "documentsMutable": mutable,
        "canBeDeleted": true,
        "properties": {
            "name": { "type": "string", "maxLength": 32, "position": 0 },
            "kind": { "type": "u8", "minimum": 0, "maximum": 3, "position": 1 },
            "stats": {
                "type": "object",
                "properties": { "luck": drawn_property(rng, 0), "extra": object_schema(1) },
                "required": text_list(if rng.gen_bool(0.5) { &["extra"] } else { &[] }),
                "additionalProperties": false,
                "position": 2
            },
            "rarity": drawn_property(rng, 3),
            "power": drawn_property(rng, 4),
            "tags": {
                "type": "array", "minItems": 0, "maxItems": 2, "uniqueItems": true,
                "items": { "type": "string", "minLength": 1, "maxLength": 8 },
                "position": 5
            },
            "setId": {
                "type": "identifier",
                "refersTo": { "type": "permanentDocument", "documentType": "set" },
                "position": 6
            },
            "meta": object_schema(7)
        },
        "required": text_list(&required),
        "additionalProperties": false
    });
    if mutable {
        // An index may only read the set of a document that keeps it
        set(&mut schema, "immutable", text_list(&["setId"]));
    }
    if rng.gen_bool(0.5) {
        set(&mut schema, "transferable", Value::U8(1));
        set(&mut schema, "tradeMode", Value::U8(1));
    }
    if rng.gen_bool(0.3) {
        set(&mut schema, "ttl", Value::U32(86_400));
    }
    match rng.gen_range(0..6) {
        0 => set(&mut schema, "documentsCountable", Value::Bool(true)),
        1 => set(
            &mut schema,
            "documentsSummable",
            Value::Text("kind".to_string()),
        ),
        2 => {
            set(
                &mut schema,
                "documentsAverageable",
                Value::Text("kind".to_string()),
            );
            set(&mut schema, "rangeAverageable", Value::Bool(true));
        }
        _ => {}
    }

    let mut indices: Vec<(Vec<&str>, Value)> = vec![];
    for number in 0..rng.gen_range(0..5) {
        let (properties, keywords) = random_index(rng);
        if indices.iter().any(|(known, _)| *known == properties) {
            continue;
        }
        let listed: Vec<Value> = properties
            .iter()
            .map(|property| platform_value!({ *property: "asc" }))
            .collect();
        let mut index = platform_value!({ "name": format!("index{number}"), "properties": listed });
        for (keyword, value) in keywords {
            set(&mut index, keyword, value);
        }
        skip_while_waiting(rng, &properties, &mut index);
        indices.push((properties, index));
    }
    // An index that sums may not hold a drawn property; the draw refreshes what it carries
    if rng.gen_bool(0.4) {
        let properties = [vec!["name"], vec!["$ownerId"], vec!["name", "$ownerId"]]
            .choose(rng)
            .expect("there are choices")
            .clone();
        if !indices.iter().any(|(known, _)| *known == properties) {
            let listed: Vec<Value> = properties
                .iter()
                .map(|property| platform_value!({ *property: "asc" }))
                .collect();
            let mut index = platform_value!({ "name": "sums", "properties": listed });
            if rng.gen_bool(0.5) {
                set(&mut index, "averageable", Value::Text("kind".to_string()));
                if rng.gen_bool(0.5) {
                    set(&mut index, "rangeAverageable", Value::Bool(true));
                }
            } else {
                set(&mut index, "summable", Value::Text("kind".to_string()));
                if rng.gen_bool(0.5) {
                    set(&mut index, "rangeSummable", Value::Bool(true));
                }
            }
            if rng.gen_bool(0.4) {
                set(&mut index, "skipIfAbsent", Value::Bool(true));
            }
            indices.push((properties, index));
        }
    }
    if !indices.is_empty() {
        let indices = indices.into_iter().map(|(_, index)| index).collect();
        set(&mut schema, "indices", Value::Array(indices));
    }
    schema
}

/// Has an index holding drawn properties leave out a document that waits for them, as it must:
/// it skips on one of them, or on both.
fn skip_while_waiting(rng: &mut StdRng, properties: &[&str], index: &mut Value) {
    let mut drawn: Vec<&str> = ["rarity", "power"]
        .into_iter()
        .filter(|name| properties.contains(name))
        .collect();
    if drawn.is_empty() || index.get("skipIfAbsent").expect("a map") == Some(&Value::Bool(true)) {
        return;
    }
    if rng.gen_bool(0.7) {
        drawn.truncate(1);
    }
    set(index, "skipIfAbsent", text_list(&drawn));
}

/// The properties of an index and the keywords it declares.
fn random_index(rng: &mut StdRng) -> (Vec<&'static str>, Vec<(&'static str, Value)>) {
    let mut properties = [
        "name",
        "kind",
        "rarity",
        "power",
        "stats.luck",
        "tags",
        "$ownerId",
        "setId",
        "setId.name",
    ];
    properties.shuffle(rng);
    let mut properties = properties[..rng.gen_range(1..=3)].to_vec();
    let countable = || ("countable", Value::Text("countable".to_string()));
    let range_countable = ("rangeCountable", Value::Bool(true));
    let keywords = match rng.gen_range(0..9) {
        0 => vec![("nullSearchable", Value::Bool(false))],
        1 => vec![countable()],
        2 => vec![countable(), range_countable],
        3 => vec![
            countable(),
            range_countable,
            ("rankedCountable", Value::Bool(true)),
        ],
        4 => {
            let at = *properties.choose(rng).expect("there are properties");
            vec![
                countable(),
                range_countable,
                ("rankedCountable", platform_value!({ "at": at })),
            ]
        }
        5 => vec![("skipIfAbsent", Value::Bool(true))],
        6 => {
            let on = *["$createdAt", "$updatedAt"]
                .choose(rng)
                .expect("there are choices");
            properties.insert(0, on);
            let range = 100 * rng.gen_range(1..=2u32);
            let mut window = platform_value!({ "on": on, "range": range, "step": 100 });
            if rng.gen_bool(0.5) {
                set(&mut window, "ttl", Value::U32(range));
            }
            // The creation of a document that waits for its value then leaves its window out, and
            // the draw makes it
            if rng.gen_bool(0.5) {
                vec![("timeRange", window), ("skipIfAbsent", Value::Bool(true))]
            } else {
                vec![("timeRange", window)]
            }
        }
        7 => {
            properties.retain(|property| *property != "kind");
            properties.insert(0, "kind");
            let range = rng.gen_range(1..=2u32);
            let window = platform_value!({ "on": "kind", "range": range, "step": 1 });
            vec![("integerRange", window)]
        }
        _ => vec![],
    };
    (properties, keywords)
}

/// What was done, so that the run is known to have done all of it.
#[derive(Debug, Default)]
struct Done {
    replaced: u32,
    transferred: u32,
    priced: u32,
    purchased: u32,
    updated_contracts: u32,
    deleted: u32,
    drawn: u32,
    found: u32,
    compared: u32,
    /// Windows with a time to live that the draw made
    windows_made: u32,
    /// Types with several indexes over the same windows with a time to live, one of which leaves
    /// documents out.
    sharing_windows: u32,
    /// The keywords and the properties of the valid types' indexes.
    indexed: BTreeSet<String>,
}

#[test]
fn should_draw_whatever_a_block_did_to_the_documents_it_created() {
    let platform_version = PlatformVersion::latest();
    let mut done = Done::default();
    for seed in 0..40 {
        run_random_block(seed, platform_version, &mut done);
    }
    assert!(
        done.replaced > 5
            && done.transferred > 5
            && done.priced > 5
            && done.purchased > 0
            && done.updated_contracts > 3
            && done.deleted > 10
            && done.drawn > 50
            && done.found > 20
            && done.compared == 80
            && done.windows_made > 0
            && done.sharing_windows > 5,
        "{done:?}"
    );
    for name in [
        "nullSearchable",
        "countable",
        "rangeCountable",
        "rankedCountable",
        "skipIfAbsent",
        "timeRange",
        "integerRange",
        "rarity",
        "power",
        "stats.luck",
        "tags",
        "setId.name",
        "summable",
        "averageable",
    ] {
        assert!(done.indexed.contains(name), "{name}: {done:?}");
    }
}

fn contract_of(
    schemas: Value,
    version: u32,
    platform_version: &PlatformVersion,
) -> Result<DataContract, dpp::ProtocolError> {
    DataContract::from_value(
        platform_value!({
            "$formatVersion": "1",
            "id": Identifier::from([9; 32]),
            "ownerId": Identifier::from([8; 32]),
            "version": version,
            "documentSchemas": schemas
        }),
        true,
        platform_version,
    )
}

/// The type the documents of the others may refer to.
fn set_schema() -> Value {
    platform_value!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": false,
        "properties": { "name": { "type": "string", "maxLength": 16, "position": 0 } },
        "required": ["name"],
        "additionalProperties": false
    })
}

/// The document of [`set_schema`] with this number.
fn set_document(number: u8) -> Document {
    let name = Value::Text(format!("set{number}"));
    Document::V0(DocumentV0 {
        id: Identifier::from([number; 32]),
        owner_id: Identifier::from([8; 32]),
        properties: BTreeMap::from([("name".to_string(), name)]),
        ..Default::default()
    })
}

/// The first of a run of random types that is valid, more often than not with indexes that share
/// their windows.
fn valid_schema(rng: &mut StdRng, platform_version: &PlatformVersion) -> Value {
    let is_valid = |schema: &Value| {
        let schemas = platform_value!({ "only": schema.clone(), "set": set_schema() });
        contract_of(schemas, 1, platform_version).is_ok()
    };
    let mut schema = std::iter::repeat_with(|| random_schema(rng))
        .take(100)
        .find(is_valid)
        .expect("one in a hundred types is valid");
    if rng.gen_bool(0.6) {
        for index in indexes_sharing_windows(rng) {
            let mut with_index = schema.clone();
            let mut indices = match schema.get("indices").expect("a map") {
                Some(indices) => indices.as_array().expect("a list").clone(),
                None => vec![],
            };
            indices.push(index);
            set(&mut with_index, "indices", Value::Array(indices));
            if is_valid(&with_index) {
                schema = with_index;
            }
        }
    }
    schema
}

/// Indexes over the same windows whose next properties are the same too, each with keywords of
/// its own. Not every one is valid, by itself or beside the others.
fn indexes_sharing_windows(rng: &mut StdRng) -> Vec<Value> {
    let on = *["$createdAt", "$updatedAt"]
        .choose(rng)
        .expect("there are choices");
    let range = 100 * rng.gen_range(1..=2u32);
    let mut window = platform_value!({ "on": on, "range": range, "step": 100 });
    if rng.gen_bool(0.75) {
        set(&mut window, "ttl", Value::U32(range));
    }
    let mut chain = [
        "name",
        "kind",
        "rarity",
        "power",
        "stats.luck",
        "tags",
        "$ownerId",
    ];
    chain.shuffle(rng);
    let shared = rng.gen_range(1..=2);
    (0..rng.gen_range(3..=6))
        .map(|number| {
            let mut rest = chain[shared..].to_vec();
            rest.shuffle(rng);
            let own = rng.gen_range(0..=2);
            let properties: Vec<&str> = [on]
                .into_iter()
                .chain(chain[..shared].iter().copied())
                .chain(rest.into_iter().take(own))
                .collect();
            let listed: Vec<Value> = properties
                .iter()
                .map(|property| platform_value!({ *property: "asc" }))
                .collect();
            let mut index = platform_value!({
                "name": format!("shared{number}"),
                "properties": listed,
                "timeRange": window.clone()
            });
            match rng.gen_range(0..5) {
                0 | 1 => set(&mut index, "skipIfAbsent", Value::Bool(true)),
                2 => {
                    let property = *properties[1..].choose(rng).expect("there are properties");
                    set(&mut index, "skipIfAbsent", text_list(&[property]));
                }
                _ => {}
            }
            skip_while_waiting(rng, &properties, &mut index);
            if rng.gen_bool(0.4) {
                set(
                    &mut index,
                    "countable",
                    Value::Text("countable".to_string()),
                );
                if rng.gen_bool(0.7) {
                    set(&mut index, "rangeCountable", Value::Bool(true));
                    if rng.gen_bool(0.6) {
                        set(&mut index, "rankedCountable", Value::Bool(true));
                    }
                }
            }
            index
        })
        .collect()
}

/// The storage flags of what `owner` writes in the block.
fn flags(block_info: &BlockInfo, owner: Identifier) -> Option<Cow<'static, StorageFlags>> {
    Some(Cow::Owned(StorageFlags::new_single_epoch(
        block_info.epoch.index,
        Some(owner.to_buffer()),
    )))
}

fn insert(
    drive: &Drive,
    contract: &DataContract,
    type_name: &str,
    document: &Document,
    block_info: &BlockInfo,
    platform_version: &PlatformVersion,
) {
    let owner = document.owner_id();
    drive
        .add_document_for_contract(
            DocumentAndContractInfo {
                owned_document_info: OwnedDocumentInfo {
                    document_info: DocumentRefInfo((document, flags(block_info, owner))),
                    owner_id: Some(owner.to_buffer()),
                },
                contract,
                document_type: contract.document_type_for_name(type_name).expect("a type"),
            },
            false,
            *block_info,
            true,
            None,
            platform_version,
        )
        .expect("the document inserts");
}

/// Adds every element below `path`: a tree by its kind, flags and aggregates, any other whole.
/// Leaves trees without elements out unless `with_empty_trees`, and flags out unless `with_flags`.
/// Returns whether there was an element.
fn add_elements_below(
    drive: &Drive,
    path: Vec<Vec<u8>>,
    with_empty_trees: bool,
    with_flags: bool,
    platform_version: &PlatformVersion,
    elements: &mut BTreeSet<(Vec<Vec<u8>>, String)>,
) -> bool {
    let query = PathQuery::new_unsized(path.clone(), Query::new_range_full());
    let (found, _) = drive
        .grove
        .query_raw(
            &query,
            false,
            false,
            false,
            QueryResultType::QueryKeyElementPairResultType,
            None,
            &platform_version.drive.grove_version,
        )
        .unwrap()
        .expect("the tree reads");
    let mut any = false;
    for element in found.elements {
        let QueryResultElement::KeyElementPairResultItem((key, mut element)) = element else {
            panic!("expected a key and an element");
        };
        if !with_flags {
            element.set_flags(None);
        }
        let mut path = path.clone();
        path.push(key);
        if element.is_any_tree() {
            let holds_any = add_elements_below(
                drive,
                path.clone(),
                with_empty_trees,
                with_flags,
                platform_version,
                elements,
            );
            if holds_any || with_empty_trees {
                let kind = std::mem::discriminant(&element);
                let flags = element.get_flags();
                let aggregates = element.count_sum_value_or_default();
                elements.insert((path, format!("{kind:?} {flags:?} {aggregates:?}")));
                any = true;
            }
        } else {
            elements.insert((path, format!("{element:?}")));
            any = true;
        }
    }
    any
}

/// Runs a block twice: over documents that wait for their values, drawn after it, and over the
/// same documents created with the values.
fn run_random_block(seed: u64, platform_version: &PlatformVersion, done: &mut Done) {
    let mut rng = StdRng::seed_from_u64(seed);
    let block_seed = [seed as u8; 96];
    let schemas = platform_value!({
        "first": valid_schema(&mut rng, platform_version),
        "second": valid_schema(&mut rng, platform_version),
        "set": set_schema()
    });
    let mut contract = contract_of(schemas.clone(), 1, platform_version).expect("both are valid");
    let block_info = BlockInfo {
        time_ms: 1_000_050,
        height: 7,
        core_height: 3,
        epoch: Epoch::new(rng.gen_range(0..3)).expect("an epoch"),
    };
    let waiting = setup_drive_with_initial_state_structure(Some(platform_version));
    let filled = setup_drive_with_initial_state_structure(Some(platform_version));
    for drive in [&waiting, &filled] {
        drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                StorageFlags::optional_default_as_cow(),
                None,
                platform_version,
            )
            .expect("the contract applies");
        for number in [1, 2] {
            let document = set_document(number);
            insert(
                drive,
                &contract,
                "set",
                &document,
                &block_info,
                platform_version,
            );
        }
    }
    let with_values = |contract: &DataContract, type_name: &str, document: &Document| {
        let mut document = document.clone();
        contract
            .document_type_for_name(type_name)
            .expect("a type")
            .draw_pending_random_properties(&mut document, &block_seed, platform_version)
            .expect("the values fit");
        document
    };
    let single_owner = rng.gen_bool(0.6);
    let any_owner = |rng: &mut StdRng| {
        let owner = if single_owner {
            20
        } else {
            rng.gen_range(20..23)
        };
        Identifier::from([owner; 32])
    };

    let mut documents: Vec<(&str, Document)> = vec![];
    // The contract each document was last written under
    let mut written_under: BTreeMap<Identifier, DataContract> = BTreeMap::new();
    let mut requests = vec![];
    let updated_at = rng.gen_bool(0.5).then(|| rng.gen_range(1..24));
    for step in 0..24u8 {
        if updated_at == Some(step) {
            // Both types take a further optional property
            let mut schemas = schemas.clone();
            for type_name in TYPES {
                schemas
                    .set_value_at_full_path(
                        &format!("{type_name}.properties.extra"),
                        platform_value!({ "type": "string", "maxLength": 8, "position": 8 }),
                    )
                    .expect("the schema takes a property");
            }
            contract =
                contract_of(schemas, 2, platform_version).expect("the updated contract is valid");
            for drive in [&waiting, &filled] {
                drive
                    .update_contract(&contract, block_info, true, None, platform_version)
                    .expect("the contract updates");
            }
            done.updated_contracts += 1;
        }
        let creates = documents.is_empty() || rng.gen_bool(0.45);
        if creates {
            let type_name = *TYPES.choose(&mut rng).expect("there are types");
            let document_type = contract.document_type_for_name(type_name).expect("a type");
            let requires = |name: &str| document_type.properties()[name].required;
            let DocumentPropertyType::Object(stats_members) =
                &document_type.properties()["stats"].property_type
            else {
                panic!("stats is an object");
            };
            let mut stats = platform_value!({});
            if stats_members["extra"].required || rng.gen_bool(0.5) {
                set(&mut stats, "extra", random_object(&mut rng));
            }
            let mut properties = BTreeMap::from([("stats".to_string(), stats)]);
            if requires("meta") || rng.gen_bool(0.5) {
                properties.insert("meta".to_string(), random_object(&mut rng));
            }
            if requires("name") || rng.gen_bool(0.7) {
                let name = Value::Text(format!("name{}", rng.gen_range(0..4)));
                properties.insert("name".to_string(), name);
            }
            if requires("kind") || rng.gen_bool(0.7) {
                properties.insert("kind".to_string(), Value::U8(rng.gen_range(0..4)));
            }
            if requires("setId") || rng.gen_bool(0.7) {
                let set = Value::Identifier([rng.gen_range(1..3); 32]);
                properties.insert("setId".to_string(), set);
            }
            if rng.gen_bool(0.7) {
                let tags = ["a", "b"][..rng.gen_range(0..3)].to_vec();
                properties.insert("tags".to_string(), text_list(&tags));
            }
            let document = Document::V0(DocumentV0 {
                id: Identifier::from([100 + step; 32]),
                owner_id: any_owner(&mut rng),
                properties,
                revision: document_type.requires_revision().then_some(1),
                created_at: Some(block_info.time_ms),
                updated_at: Some(block_info.time_ms),
                ..Default::default()
            });
            for (drive, document) in [
                (&waiting, &document),
                (&filled, &with_values(&contract, type_name, &document)),
            ] {
                insert(
                    drive,
                    &contract,
                    type_name,
                    document,
                    &block_info,
                    platform_version,
                );
            }
            requests.push(RandomDocumentRequest {
                contract_id: contract.id(),
                document_type_name: type_name.to_string(),
                document_id: document.id(),
            });
            written_under.insert(document.id(), contract.clone());
            documents.push((type_name, document));
            continue;
        }

        let chosen = rng.gen_range(0..documents.len());
        if rng.gen_bool(0.25) {
            let (type_name, document) = documents.swap_remove(chosen);
            for drive in [&waiting, &filled] {
                delete(
                    drive,
                    &contract,
                    type_name,
                    &document,
                    &block_info,
                    platform_version,
                );
            }
            done.deleted += 1;
            continue;
        }
        let (type_name, document) = &mut documents[chosen];
        let document_type = contract.document_type_for_name(type_name).expect("a type");
        if !document_type.requires_revision() {
            continue;
        }
        if document_type.documents_transferable().is_transferable() && rng.gen_bool(0.6) {
            if rng.gen_bool(0.5) {
                // The new owner of a document with a price bought it
                if document.properties_mut().remove("$price").is_some() {
                    done.purchased += 1;
                }
                document.set_owner_id(any_owner(&mut rng));
                done.transferred += 1;
            } else {
                document.set("$price", Value::U64(rng.gen_range(1..1_000)));
                done.priced += 1;
            }
        } else if document_type.documents_mutable() {
            if document_type.flattened_properties()["name"].required || rng.gen_bool(0.7) {
                document.set("name", Value::Text(format!("name{}", rng.gen_range(0..4))));
            } else {
                document.properties_mut().remove("name");
            }
            if rng.gen_bool(0.5) {
                let tags = ["a", "b"][..rng.gen_range(0..3)].to_vec();
                document.set("tags", text_list(&tags));
            }
            if document_type.flattened_properties()["kind"].required || rng.gen_bool(0.5) {
                document.set("kind", Value::U8(rng.gen_range(0..4)));
            } else {
                document.properties_mut().remove("kind");
            }
            done.replaced += 1;
        } else {
            continue;
        }
        document
            .increment_revision()
            .expect("the revision increments");
        let owner = document.owner_id();
        written_under.insert(document.id(), contract.clone());
        for (drive, document) in [
            (&waiting, &*document),
            (&filled, &with_values(&contract, type_name, document)),
        ] {
            drive
                .update_document_for_contract(
                    document,
                    &contract,
                    document_type,
                    Some(owner.to_buffer()),
                    block_info,
                    true,
                    flags(&block_info, owner),
                    None,
                    platform_version,
                )
                .expect("the document updates");
        }
    }

    let stored = |type_name: &str, document: &Document| {
        let path = contract_documents_primary_key_path(contract.id_ref().as_bytes(), type_name);
        waiting
            .grove_get_raw(
                (&path).into(),
                document.id_ref().as_slice(),
                DirectQueryType::StatefulDirectQuery,
                None,
                &mut vec![],
                &platform_version.drive,
            )
            .expect("the document reads")
            .expect("the document is stored")
    };
    let stored_before: Vec<Element> = documents
        .iter()
        .map(|(type_name, document)| stored(type_name, document))
        .collect();
    let expiring_before = expiring_windows(&waiting, &contract, None, platform_version);
    let drawn = waiting
        .draw_random_document_properties(
            &block_seed,
            &requests,
            &block_info,
            None,
            platform_version,
        )
        .expect("the draw succeeds");
    assert_eq!(drawn.drawn as usize, documents.len(), "seed {seed}");
    done.drawn += drawn.drawn;

    // The draw changes nothing of a document but the values it draws: without them, and written
    // under the contract it was last written under, it has the bytes it had
    for ((type_name, document), before) in documents.iter().zip(stored_before) {
        let parts = |element: Element| match element {
            Element::Item(bytes, flags) => (bytes, None, flags),
            Element::ItemWithSumItem(bytes, sum, flags) => (bytes, Some(sum), flags),
            other => panic!("a document is an item: {other:?}"),
        };
        let (bytes_before, sum_before, flags_before) = parts(before);
        let (bytes, sum, flags) = parts(stored(type_name, document));
        assert_eq!((sum, flags), (sum_before, flags_before), "seed {seed}");
        let document_type = contract.document_type_for_name(type_name).expect("a type");
        let mut without_values = Document::from_bytes_with_budget(
            &bytes,
            document_type,
            &mut DecodedValueBudget::new(usize::MAX).keeping_objects_without_members(),
            platform_version,
        )
        .expect("decodes");
        let properties = without_values.properties_mut();
        for name in ["rarity", "power"] {
            properties.remove(name).expect("the value is drawn");
        }
        properties
            .get_mut("stats")
            .expect("the document holds the object")
            .remove("luck")
            .expect("the value is drawn");
        let earlier = &written_under[&document.id()];
        assert_eq!(
            without_values
                .serialize(
                    earlier.document_type_for_name(type_name).expect("a type"),
                    earlier,
                    platform_version,
                )
                .expect("serializes"),
            bytes_before,
            "seed {seed}, {document:?}"
        );
    }

    // Every window with a time to live is in the queue it is removed through, whichever block made it
    let expiring = expiring_windows(&waiting, &contract, None, platform_version);
    done.windows_made += expiring.difference(&expiring_before).count() as u32;
    let transaction = waiting.grove.start_transaction();
    waiting.end_block_for_expired_time_range_windows(
        u64::from(u32::MAX),
        Some(&transaction),
        platform_version,
    );
    let left = expiring_windows(&waiting, &contract, Some(&transaction), platform_version);
    assert!(left.is_empty(), "seed {seed}, {schemas}\nleft: {left:?}");
    drop(transaction);

    for type_name in TYPES {
        let schema = schemas.get(type_name).expect("a map").expect("a type");
        note_indexes(schema, done);
        let elements_of = |drive: &Drive| {
            let path = vec![
                vec![RootTree::DataContractDocuments as u8],
                contract.id().to_vec(),
                vec![1],
                type_name.as_bytes().to_vec(),
            ];
            let documents_key = path.len();
            let mut elements = BTreeSet::new();
            // The draw writes the bytes of its entries for the last owner alone, where the
            // block may have shared them out among several
            add_elements_below(
                drive,
                path,
                true,
                single_owner,
                platform_version,
                &mut elements,
            );
            if updated_at.is_some() {
                // The draw writes a document again in the form of the updated contract
                elements.retain(|(path, _)| path[documents_key] != [0]);
            }
            elements
        };
        let (drawn, created) = (elements_of(&waiting), elements_of(&filled));
        assert!(
            drawn == created,
            "seed {seed}, {schema}\nonly drawn: {:?}\nonly created: {:?}",
            drawn.difference(&created).collect::<Vec<_>>(),
            created.difference(&drawn).collect::<Vec<_>>(),
        );
        done.compared += 1;
    }

    let root_hash = waiting
        .grove
        .root_hash(None, &platform_version.drive.grove_version)
        .unwrap()
        .expect("the root hash");
    for (type_name, document) in &mut documents {
        let document_type = contract.document_type_for_name(type_name).expect("a type");
        *document = with_values(&contract, type_name, document);
        for index in document_type.indexes().values() {
            // An index in windows answers no plain query
            if index.time_range.is_some() || index.integer_range.is_some() {
                continue;
            }
            let value_of = |name: &str| document.properties().get(name).cloned();
            // The query language names top-level properties and positive numbers only, and
            // finds no missing value
            let filters: Option<Vec<String>> = index
                .properties
                .iter()
                .map(|property| {
                    let value = value_of(&property.name)?;
                    match value {
                        Value::Text(text) => Some(format!("{} = '{text}'", property.name)),
                        value => {
                            let value = value.to_integer::<i128>().ok()?;
                            (value >= 0).then(|| format!("{} = {value}", property.name))
                        }
                    }
                })
                .collect();
            let Some(filters) = filters else {
                continue;
            };
            let query = DriveDocumentQuery::from_sql_expr(
                &format!(
                    "select * from {type_name} where {} limit 100",
                    filters.join(" and ")
                ),
                &contract,
                Some(&DriveConfig::default()),
                platform_version,
            )
            .expect("the query builds");
            // Proved, since an entry commits to the document it points at
            let (proof, _) = query
                .clone()
                .execute_with_proof(&waiting, None, None, platform_version)
                .expect("the query is proved");
            let (root, results) = query
                .verify_proof(&proof, platform_version)
                .expect("the proof is valid");
            assert_eq!(root, root_hash, "seed {seed}, index {}", index.name);
            let found = results
                .into_iter()
                .find(|found| found.id() == document.id());
            // A query gives no object without members
            let bytes = document
                .serialize(document_type, &contract, platform_version)
                .expect("serializes");
            let expected =
                Document::from_bytes(&bytes, document_type, platform_version).expect("decodes");
            assert_eq!(
                found.as_ref(),
                Some(&expected),
                "seed {seed}, index {}",
                index.name
            );
            done.found += 1;
        }
    }

    // Replaced and moved as they were, the documents stand in the indexes as documents created
    // as they are now do
    let afresh = setup_drive_with_initial_state_structure(Some(platform_version));
    afresh
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            platform_version,
        )
        .expect("the contract applies");
    for number in [1, 2] {
        insert(
            &afresh,
            &contract,
            "set",
            &set_document(number),
            &block_info,
            platform_version,
        );
    }
    for (type_name, document) in &documents {
        insert(
            &afresh,
            &contract,
            type_name,
            document,
            &block_info,
            platform_version,
        );
    }
    let indexed_in = |drive: &Drive, type_name: &str, with_empty_trees: bool| {
        let path = contract_document_type_path_vec(contract.id_ref().as_bytes(), type_name);
        let documents_key = path.len();
        let mut elements = BTreeSet::new();
        add_elements_below(
            drive,
            path,
            with_empty_trees,
            false,
            platform_version,
            &mut elements,
        );
        elements.retain(|(path, _)| path[documents_key] != [0]);
        elements
    };
    for type_name in TYPES {
        let schema = schemas.get(type_name).expect("a map").expect("a type");
        // An index that hides documents without a value keeps the branch of one that left it
        let indices = schema.get("indices").expect("a map");
        let with_empty_trees = !indices
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|index| index.get("nullSearchable").expect("a map").is_some());
        let (moved, created) = (
            indexed_in(&waiting, type_name, with_empty_trees),
            indexed_in(&afresh, type_name, with_empty_trees),
        );
        assert!(
            moved == created,
            "seed {seed}, {schema}\nonly moved: {:?}\nonly created: {:?}",
            moved.difference(&created).collect::<Vec<_>>(),
            created.difference(&moved).collect::<Vec<_>>(),
        );
    }

    // Deleting them leaves nothing in the indexes
    for (type_name, document) in documents {
        delete(
            &waiting,
            &contract,
            type_name,
            &document,
            &block_info,
            platform_version,
        );
    }
    for type_name in TYPES {
        let left = indexed_in(&waiting, type_name, false);
        assert!(left.is_empty(), "seed {seed}, {schemas}\nleft: {left:?}");
    }
}

/// The windows with a time to live that stand under both types.
fn expiring_windows(
    drive: &Drive,
    contract: &DataContract,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> BTreeSet<Vec<Vec<u8>>> {
    let mut windows = BTreeSet::new();
    for type_name in TYPES {
        let document_type = contract.document_type_for_name(type_name).expect("a type");
        for (name, level) in document_type.index_structure().sub_levels() {
            if level
                .time_range()
                .is_none_or(|transform| transform.ttl_seconds.is_none())
            {
                continue;
            }
            let mut path = contract_document_type_path_vec(contract.id_ref().as_bytes(), type_name);
            path.push(name.as_bytes().to_vec());
            let (found, _) = drive
                .grove_get_raw_path_query(
                    &PathQuery::new_unsized(path.clone(), Query::new_range_full()),
                    transaction,
                    QueryResultType::QueryKeyElementPairResultType,
                    &mut vec![],
                    &platform_version.drive,
                )
                .expect("the grid reads");
            for (key, _) in found.to_key_elements() {
                if window_start_of_key(&key).is_some() {
                    windows.insert([path.clone(), vec![key]].concat());
                }
            }
        }
    }
    windows
}

/// Notes what the indexes of `schema` declare.
fn note_indexes(schema: &Value, done: &mut Done) {
    let mut over: BTreeMap<String, (u32, bool)> = BTreeMap::new();
    let indices = schema.get("indices").expect("a map");
    for index in indices.and_then(Value::as_array).into_iter().flatten() {
        if let Some(window) = index.get("timeRange").expect("a map") {
            if window.get("ttl").expect("a map").is_some() {
                let (indexes, skips) = over.entry(window.to_string()).or_default();
                *indexes += 1;
                *skips |= index.get("skipIfAbsent").expect("a map").is_some();
            }
        }
        for (keyword, value) in index.as_map().expect("a map") {
            let keyword = keyword.as_text().expect("a name");
            done.indexed.insert(keyword.to_string());
            if keyword == "properties" {
                let properties = value.as_array().expect("a list").iter();
                for (property, _) in properties.flat_map(|p| p.as_map().expect("a map")) {
                    let property = property.as_text().expect("a name");
                    done.indexed.insert(property.to_string());
                }
            }
        }
    }
    let shares = |(indexes, skips): &(u32, bool)| *indexes > 1 && *skips;
    done.sharing_windows += over.values().filter(|one| shares(one)).count() as u32;
}

fn delete(
    drive: &Drive,
    contract: &DataContract,
    type_name: &str,
    document: &Document,
    block_info: &BlockInfo,
    platform_version: &PlatformVersion,
) {
    drive
        .delete_document_for_contract(
            document.id(),
            contract,
            type_name,
            *block_info,
            true,
            None,
            platform_version,
        )
        .expect("the document deletes");
}
