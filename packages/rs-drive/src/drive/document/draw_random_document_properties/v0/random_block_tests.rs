//! Draws over random contracts and random blocks: whatever a block does to the documents it
//! creates, the draw of the next one succeeds, fills every one that is left, and moves it to its
//! place in every index.

use super::*;
use crate::config::DriveConfig;
use crate::query::DriveDocumentQuery;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::block::epoch::Epoch;
use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
use dpp::document::document_methods::DocumentMethodsV0;
use dpp::document::{DocumentV0, DocumentV0Setters};
use dpp::platform_value::{platform_value, Value};
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::{Rng, SeedableRng};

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

fn random_schema(rng: &mut StdRng) -> Value {
    let mut schema = platform_value!({
        "type": "object",
        "documentsMutable": rng.gen_bool(0.7),
        "canBeDeleted": true,
        "properties": {
            "name": { "type": "string", "maxLength": 32, "position": 0 },
            "kind": { "type": "u8", "minimum": 0, "maximum": 3, "position": 1 },
            "stats": {
                "type": "object",
                "properties": { "luck": drawn_property(rng, 0) },
                "additionalProperties": false,
                "position": 2
            },
            "rarity": drawn_property(rng, 3),
            "power": drawn_property(rng, 4)
        },
        "required": ["name", "stats", "$createdAt"],
        "additionalProperties": false
    });
    let set = |schema: &mut Value, key: &str, value: Value| {
        schema
            .insert(key.to_string(), value)
            .expect("the schema is a map");
    };
    if rng.gen_bool(0.5) {
        set(&mut schema, "transferable", Value::U8(1));
        set(&mut schema, "tradeMode", Value::U8(1));
    }
    if rng.gen_bool(0.3) {
        set(&mut schema, "ttl", Value::U32(86_400));
    }
    let mut indices: Vec<(Vec<&str>, Value)> = vec![];
    for number in 0..rng.gen_range(0..6) {
        let mut properties = ["name", "kind", "rarity", "power", "stats.luck"];
        properties.shuffle(rng);
        let properties = properties[..rng.gen_range(1..=3)].to_vec();
        if indices.iter().any(|(known, _)| *known == properties) {
            continue;
        }
        let listed: Vec<Value> = properties
            .iter()
            .map(|property| platform_value!({ *property: "asc" }))
            .collect();
        let mut index = platform_value!({ "name": format!("index{number}"), "properties": listed });
        match rng.gen_range(0..4) {
            0 => set(&mut index, "nullSearchable", Value::Bool(false)),
            1 => set(
                &mut index,
                "countable",
                Value::Text("countable".to_string()),
            ),
            2 => set(&mut index, "skipIfAbsent", Value::Bool(true)),
            _ => {}
        }
        indices.push((properties, index));
    }
    let indices: Vec<Value> = indices.into_iter().map(|(_, index)| index).collect();
    if !indices.is_empty() {
        set(&mut schema, "indices", Value::Array(indices));
    }
    schema
}

/// What was done, so that the run is known to have done all of it.
#[derive(Debug, Default)]
struct Done {
    refused_contracts: u32,
    replaced: u32,
    transferred: u32,
    priced: u32,
    purchased: u32,
    updated_contracts: u32,
    deleted: u32,
    drawn: u32,
    found: u32,
}

#[test]
fn should_draw_whatever_a_block_did_to_the_documents_it_created() {
    let platform_version = PlatformVersion::latest();
    let mut done = Done::default();
    for seed in 0..60 {
        run_random_block(seed, platform_version, &mut done);
    }
    assert!(
        done.refused_contracts < 40
            && done.replaced > 20
            && done.transferred > 10
            && done.priced > 10
            && done.purchased > 0
            && done.updated_contracts > 10
            && done.deleted > 20
            && done.drawn > 100
            && done.found > 100,
        "{done:?}"
    );
}

fn run_random_block(seed: u64, platform_version: &PlatformVersion, done: &mut Done) {
    let mut rng = StdRng::seed_from_u64(seed);
    let schemas = platform_value!({
        "first": random_schema(&mut rng),
        "second": random_schema(&mut rng)
    });
    let contract_of = |schemas: Value, version: u32| {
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
    };
    let Ok(mut contract) = contract_of(schemas.clone(), 1) else {
        done.refused_contracts += 1;
        return;
    };
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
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
    let block_info = BlockInfo {
        time_ms: 1_000_000,
        height: 7,
        core_height: 3,
        epoch: Epoch::new(rng.gen_range(0..3)).expect("an epoch"),
    };
    let flags = |owner: Identifier| {
        Some(Cow::Owned(StorageFlags::new_single_epoch(
            block_info.epoch.index,
            Some(owner.to_buffer()),
        )))
    };

    let mut documents: Vec<(&str, Document)> = vec![];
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
                        platform_value!({ "type": "string", "maxLength": 8, "position": 5 }),
                    )
                    .expect("the schema takes a property");
            }
            contract = contract_of(schemas, 2).expect("the updated contract is valid");
            drive
                .update_contract(&contract, block_info, true, None, platform_version)
                .expect("the contract updates");
            done.updated_contracts += 1;
        }
        let creates = documents.is_empty() || rng.gen_bool(0.45);
        if creates {
            let type_name = *TYPES.choose(&mut rng).expect("there are types");
            let document_type = contract.document_type_for_name(type_name).expect("a type");
            let owner = Identifier::from([rng.gen_range(20..23); 32]);
            let mut properties = BTreeMap::from([
                (
                    "name".to_string(),
                    Value::Text(format!("name{}", rng.gen_range(0..4))),
                ),
                ("stats".to_string(), platform_value!({})),
            ]);
            if rng.gen_bool(0.7) {
                properties.insert("kind".to_string(), Value::U8(rng.gen_range(0..4)));
            }
            let document = Document::V0(DocumentV0 {
                id: Identifier::from([100 + step; 32]),
                owner_id: owner,
                properties,
                revision: document_type.requires_revision().then_some(1),
                created_at: Some(block_info.time_ms),
                ..Default::default()
            });
            drive
                .add_document_for_contract(
                    DocumentAndContractInfo {
                        owned_document_info: OwnedDocumentInfo {
                            document_info: DocumentRefInfo((&document, flags(owner))),
                            owner_id: Some(owner.to_buffer()),
                        },
                        contract: &contract,
                        document_type,
                    },
                    false,
                    block_info,
                    true,
                    None,
                    platform_version,
                )
                .expect("the document inserts");
            requests.push(RandomDocumentRequest {
                contract_id: contract.id(),
                document_type_name: type_name.to_string(),
                document_id: document.id(),
            });
            documents.push((type_name, document));
            continue;
        }

        let chosen = rng.gen_range(0..documents.len());
        if rng.gen_bool(0.25) {
            let (type_name, document) = documents.swap_remove(chosen);
            drive
                .delete_document_for_contract(
                    document.id(),
                    &contract,
                    type_name,
                    block_info,
                    true,
                    None,
                    platform_version,
                )
                .expect("the document deletes");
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
                document.set_owner_id(Identifier::from([rng.gen_range(20..23); 32]));
                done.transferred += 1;
            } else {
                document.set("$price", Value::U64(rng.gen_range(1..1_000)));
                done.priced += 1;
            }
        } else if document_type.documents_mutable() {
            document.set("name", Value::Text(format!("name{}", rng.gen_range(0..4))));
            if rng.gen_bool(0.5) {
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
        drive
            .update_document_for_contract(
                document,
                &contract,
                document_type,
                Some(owner.to_buffer()),
                block_info,
                true,
                flags(owner),
                None,
                platform_version,
            )
            .expect("the document updates");
    }

    let drawn = drive
        .draw_random_document_properties(
            &[seed as u8; 96],
            &requests,
            &block_info,
            None,
            platform_version,
        )
        .expect("the draw succeeds");
    assert_eq!(drawn as usize, documents.len(), "seed {seed}");
    done.drawn += drawn;

    for (type_name, document) in &mut documents {
        let document_type = contract.document_type_for_name(type_name).expect("a type");
        let request = requests
            .iter()
            .find(|request| request.document_id == document.id())
            .expect("every document was requested");
        write_pending_values_v0(document, document_type, |path, range| {
            draw_v0(&[seed as u8; 96], request, path, range)
        })
        .expect("the values fit");
        for index in document_type.indexes().values() {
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
            let (results, _, _) = query
                .execute_raw_results_no_proof(&drive, None, None, platform_version)
                .expect("the query runs");
            let found = results
                .iter()
                .map(|bytes| {
                    Document::from_bytes(bytes, document_type, platform_version).expect("decodes")
                })
                .find(|found| found.id() == document.id());
            assert_eq!(
                found.as_ref(),
                Some(&*document),
                "seed {seed}, index {}",
                index.name
            );
            done.found += 1;
        }
    }

    // Nothing is left behind that a deletion would miss
    for (type_name, document) in documents {
        drive
            .delete_document_for_contract(
                document.id(),
                &contract,
                type_name,
                block_info,
                true,
                None,
                platform_version,
            )
            .expect("a drawn document deletes");
    }
}
