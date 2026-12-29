//! What is counted for documents that leave values out, against what they write.

use super::*;
use crate::drive::document::expiration::pricing::document_type_weighted_index_levels;
use crate::drive::document::index_levels::{own_levels, IndexLevels};
use rand::seq::SliceRandom;

const QUOTE: [u8; 32] = [5; 32];

fn random_index(random: &mut StdRng, name: String) -> Value {
    let mut all = vec![
        "must",
        "a",
        "b",
        "tags",
        "lower",
        "drawn",
        "quoteId.$ownerId",
    ];
    all.shuffle(random);
    all.truncate(random.gen_range(1..=3));
    let entry = |property: &str| platform_value!({ property: "asc" });
    let mut properties: Vec<_> = all.iter().map(|property| entry(property)).collect();
    let mut index = platform_value!({ "name": name });
    let mut insert = |key: &str, value: Value| index.insert(key.to_string(), value).unwrap();
    if random.gen_bool(0.6) {
        properties.insert(0, entry("$createdAt"));
        let window = match random.gen_bool(0.7) {
            true => platform_value!({ "on": "$createdAt", "range": 2, "step": 1, "ttl": 2 }),
            false => platform_value!({ "on": "$createdAt", "range": 2, "step": 1 }),
        };
        insert("timeRange", window);
    }
    insert("properties", Value::Array(properties));
    if random.gen_bool(0.3) {
        insert("countable", "countable".into());
        insert("rangeCountable", true.into());
        insert("rankedCountable", true.into());
    }
    match random.gen_range(0..3) {
        0 => {}
        1 => insert("skipIfAbsent", true.into()),
        _ => {
            all.retain(|property| !["must", "tags"].contains(property) && random.gen_bool(0.7));
            let names = all.iter().map(|property| Value::from(*property));
            insert("skipIfAbsent", Value::Array(names.collect()));
        }
    }
    index
}

/// A type with some indexes at random, or nothing if there is none like that.
fn random_contract(random: &mut StdRng) -> Option<DataContract> {
    let indexes = 0..random.gen_range(1..=3);
    let indexes = indexes.map(|number| random_index(random, format!("i{number}")));
    let indexes = Value::Array(indexes.collect());
    let text =
        |position: u8| platform_value!({ "type": "string", "maxLength": 40, "position": position });
    let schemas = platform_value!({
        "note": {
            "type": "object",
            "properties": {
                "must": text(0), "a": text(1), "b": text(2),
                "tags": {
                    "type": "array", "maxItems": 3, "position": 3,
                    "items": { "type": "string", "minLength": 1, "maxLength": 40 },
                },
                "lower": {
                    "type": "string", "maxLength": 40, "position": 4, "generatedFrom": {
                        "function": "sys.stringTransformations.lowercase", "params": ["a"],
                    },
                },
                "drawn": {
                    "type": "integer", "minimum": 1, "maximum": 1_000_000, "position": 5,
                    "generatedFrom": { "function": "sys.random.uniform", "params": [] },
                },
                "quoteId": {
                    "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier", "position": 6,
                    "refersTo": { "type": "permanentDocument", "documentType": "quote" },
                },
            },
            "required": ["$createdAt", "must"],
            "immutable": ["quoteId"],
            "indices": indexes,
            "additionalProperties": false,
        },
        "quote": {
            "type": "object", "documentsMutable": false, "canBeDeleted": false,
            "properties": { "text": text(0) },
            "additionalProperties": false,
        },
    });
    let factory = DataContractFactory::new(PlatformVersion::latest().protocol_version).unwrap();
    let created = factory.create_with_value_config([9; 32].into(), 0, schemas, None, None);
    Some(created.ok()?.data_contract_owned())
}

fn random_values(random: &mut StdRng) -> BTreeMap<String, Value> {
    let mut values = BTreeMap::new();
    for name in ["must", "a", "b"] {
        if name == "must" || random.gen_bool(0.5) {
            let text = format!("X{}", random.gen_range(0..3));
            values.insert(name.to_string(), Value::Text(text));
        } else if random.gen_bool(0.2) {
            values.insert(name.to_string(), Value::Null);
        }
    }
    if random.gen_bool(0.6) {
        let tags = (0..random.gen_range(0..=3)).map(|tag| Value::Text(format!("t{tag}")));
        values.insert("tags".to_string(), Value::Array(tags.collect()));
    }
    if random.gen_bool(0.5) {
        values.insert("quoteId".to_string(), Value::Identifier(QUOTE));
    }
    values
}

/// Trees and entries by their paths.
type Paths = BTreeSet<String>;

impl Notes<'_> {
    /// The trees for values of indexes: one for each level, of whatever window and value of a list.
    fn level_paths(&self, transaction: &Transaction) -> Paths {
        let of_the_type = self.type_path();
        let contents = self.contents(of_the_type.clone(), transaction);
        let is_level = |(path, element): &(String, String)| {
            let path: Vec<_> = path.split('/').skip(of_the_type.len()).collect();
            let mut names = path.iter().step_by(2);
            path.len().is_multiple_of(2)
                && names.all(|name| *name != "00")
                && element.contains("Tree ")
        };
        let levels = contents.into_iter().filter(is_level);
        levels.map(|(path, _)| path).collect()
    }

    /// The trees in windows that expire, and the entries of these in the queue.
    fn expiring_paths(&self, transaction: &Transaction) -> Paths {
        let mut paths: Paths = self.queue(transaction).into_keys().collect();
        for (path, level) in self.levels() {
            if level.time_range().unwrap().ttl_seconds.is_some() {
                let contents = self.contents(path, transaction).into_iter();
                let trees = contents.filter(|(_, element)| element.contains("Tree "));
                paths.extend(trees.map(|(path, _)| path));
            }
        }
        paths
    }
}

/// Tells how many documents wrote just what was counted, how many wrote less, and how much less was
/// counted for all than their type allows.
fn check_some_types(seed: u64) -> ([u64; 4], BTreeSet<String>) {
    let version = PlatformVersion::latest();
    let mut random = StdRng::seed_from_u64(seed);
    let [mut exact, mut fewer, mut counted, mut allowed] = [0; 4];
    let mut needed = BTreeSet::new();
    let mut types = 0;
    while types < 12 {
        let Some(contract) = random_contract(&mut random) else {
            continue;
        };
        types += 1;
        let document_type = contract.document_type_for_name("note").unwrap();
        let drive = drive_with(&contract);
        let notes = Notes {
            drive,
            contract: &contract,
            version,
        };
        let block = notes.drive.grove.start_transaction();
        let quote = Document::V0(DocumentV0 {
            id: QUOTE.into(),
            owner_id: OWNER.into(),
            ..Default::default()
        });
        notes.insert_of("quote", &quote, START, &block);
        let indexes = document_type.indexes();
        let all = indexes.values();
        needed.extend(all.flat_map(|index| index.skip_if_absent_properties.clone()));
        let index = indexes.values().next().unwrap();
        // Of a value that the block fills in, nobody can tell whether there is one.
        let is_filled_in = |name: &str| ["lower", "drawn", "quoteId.$ownerId"].contains(&name);
        let mut properties = index.properties.iter();
        let is_known =
            indexes.len() == 1 && !properties.any(|property| is_filled_in(&property.name));
        for number in 0..6 {
            let time_ms = START + number * 40 * SECOND;
            let sent = random_values(&mut random);
            let mut filled = sent.clone();
            let refused = document_type.fill_generated_properties(&mut filled, version);
            assert!(refused.unwrap().is_none());
            let note = Document::V0(DocumentV0 {
                id: Identifier::from([number as u8 + 10; 32]),
                owner_id: OWNER.into(),
                properties: filled,
                created_at: Some(time_ms),
                revision: Some(1),
                ..Default::default()
            });
            let levels = IndexLevels::of_new_document(&contract, document_type, Some(&sent));
            let trees = expiring_trees_of_document(document_type, Some(&sent));
            let [old_levels, old_trees] = [notes.level_paths(&block), notes.expiring_paths(&block)];
            notes.insert(&note, time_ms, &block);
            let new_levels = notes.level_paths(&block);
            let written = new_levels.difference(&old_levels).count() as u64;
            let created = notes.expiring_paths(&block);
            let created = created.difference(&old_trees).count() as u64;
            let what = || format!("{indexes:?}\n{sent:?}");
            assert!(
                written <= levels.written,
                "{written} of {levels:?}: {}",
                what()
            );
            assert!(created <= trees, "{created} of {trees}: {}", what());
            assert!(levels.ranked <= levels.written);
            if is_known && number == 0 {
                assert_eq!((written, created), (levels.written, trees), "{}", what());
            }
            match written == levels.written {
                true => exact += 1,
                false => fewer += 1,
            }
            counted += levels.written;
            allowed += IndexLevels::of_new_document(&contract, document_type, None).written;

            // Once it expires it weighs no more than counted when these values came, whether with a new
            // document or a change, and with its drawn value too.
            let mut stored = note.properties().clone();
            stored.insert("drawn".to_string(), Value::U64(1));
            let weight = |values| own_levels(document_type, Some(values));
            assert!(weight(&stored) <= weight(&sent));
            assert!(levels.written <= document_type_weighted_index_levels(document_type));
        }
    }
    ([exact, fewer, counted, allowed], needed)
}

/// An index that leaves a document out counts nothing, and what is written is never more than counted.
#[test]
fn should_count_no_less_than_a_document_writes_that_leaves_values_out() {
    let workers: Vec<_> = (0..8)
        .map(|seed| std::thread::spawn(move || check_some_types(seed)))
        .collect();
    let mut needed = BTreeSet::new();
    let [mut exact, mut fewer, mut counted, mut allowed] = [0; 4];
    for worker in workers {
        let (found, of_some) = worker.join().unwrap();
        needed.extend(of_some);
        let all = [&mut exact, &mut fewer, &mut counted, &mut allowed];
        for (total, found) in all.into_iter().zip(found) {
            *total += found;
        }
    }
    println!("{exact} exact, {fewer} fewer, {counted} of {allowed} levels");
    assert!(exact > 100 && fewer > 0);
    assert!(counted * 10 < allowed * 9, "{counted} of {allowed}");
    let kinds = ["a", "b", "drawn", "lower", "quoteId.$ownerId", "tags"];
    assert!(needed.iter().eq(kinds), "{needed:?}");
}
