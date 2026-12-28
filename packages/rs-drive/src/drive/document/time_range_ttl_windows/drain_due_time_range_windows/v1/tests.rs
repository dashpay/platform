use super::*;
use crate::config::DriveConfig;
use crate::drive::document::draw_random_document_properties::RandomDocumentRequest;
use crate::drive::document::time_range_ttl_windows::created_trees::expiring_trees_of_document;
use crate::query::{DriveDocumentQuery, ResolvedTimeRange};
use crate::util::object_size_info::DocumentInfo::DocumentRefInfo;
use crate::util::object_size_info::{DocumentAndContractInfo, OwnedDocumentInfo};
use crate::util::storage_flags::StorageFlags;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::document_type::methods::DocumentTypeBasicMethods;
use dpp::data_contract::document_type::IndexLevel;
use dpp::data_contract::{DataContract, DataContractFactory};
use dpp::document::{Document, DocumentV0, DocumentV0Getters, DocumentV0Setters};
use dpp::platform_value::{platform_value, Identifier, Value};
use grovedb::Transaction;
use grovedb_storage::rocksdb_storage::RocksDbStorage;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use std::collections::{BTreeMap, BTreeSet};

mod clean_up;
mod left_out_values;

const SECOND: u64 = 1_000;
const START: u64 = 1_000_000 * SECOND;
const OWNER: [u8; 32] = [7; 32];

/// A window of three seconds begins every second and expires three seconds after its end.
fn window() -> Value {
    platform_value!({ "on": "$createdAt", "range": 3, "step": 1, "ttl": 3 })
}

/// One of everything that a window can hold.
fn kinds() -> Vec<(&'static str, Value)> {
    vec![
        (
            "entries only",
            platform_value!([
                { "name": "a", "properties": [{ "$createdAt": "asc" }], "timeRange": window() },
            ]),
        ),
        (
            "two indexes that share windows, and one with others",
            platform_value!([
                {
                    "name": "a", "timeRange": window(),
                    "properties": [{ "$createdAt": "asc" }, { "tag": "asc" }, { "group": "asc" }],
                },
                {
                    "name": "b", "timeRange": window(),
                    "properties": [{ "$createdAt": "asc" }, { "tag": "asc" }, { "amount": "asc" }],
                },
                {
                    "name": "c",
                    "timeRange": { "on": "$createdAt", "range": 2, "step": 2, "ttl": 4 },
                    "properties": [{ "$createdAt": "asc" }, { "group": "asc" }],
                },
            ]),
        ),
        (
            "counts",
            platform_value!([{
                "name": "a", "timeRange": window(), "countable": "countable",
                "properties": [{ "$createdAt": "asc" }, { "tag": "asc" }, { "group": "asc" }],
            }]),
        ),
        (
            "rankings by count at two levels",
            platform_value!([{
                "name": "a", "timeRange": window(), "countable": "countable",
                "rangeCountable": true, "rankedCountable": { "at": ["tag", "group"] },
                "properties": [{ "$createdAt": "asc" }, { "tag": "asc" }, { "group": "asc" }],
            }]),
        ),
        (
            "a ranking by sum",
            platform_value!([{
                "name": "a", "timeRange": window(), "summable": "amount",
                "rangeSummable": true, "rankedSummable": true,
                "properties": [{ "$createdAt": "asc" }, { "tag": "asc" }],
            }]),
        ),
        (
            "a ranking by average",
            platform_value!([{
                "name": "a", "timeRange": window(), "averageable": "amount",
                "rangeAverageable": true, "rankedAverageable": true,
                "properties": [{ "$createdAt": "asc" }, { "tag": "asc" }],
            }]),
        ),
        (
            "unique values",
            platform_value!([{
                "name": "a", "unique": true,
                "timeRange": { "on": "$createdAt", "range": 1, "step": 1, "ttl": 3 },
                "properties": [{ "$createdAt": "asc" }, { "tag": "asc" }, { "number": "asc" }],
            }]),
        ),
        (
            "unique values with more below",
            platform_value!([
                {
                    "name": "a", "unique": true,
                    "timeRange": { "on": "$createdAt", "range": 1, "step": 1, "ttl": 3 },
                    "properties": [{ "$createdAt": "asc" }, { "number": "asc" }],
                },
                {
                    "name": "b",
                    "timeRange": { "on": "$createdAt", "range": 1, "step": 1, "ttl": 3 },
                    "properties": [{ "$createdAt": "asc" }, { "number": "asc" }, { "tag": "asc" }],
                },
            ]),
        ),
        (
            "a ranking with a plain index beside",
            platform_value!([
                {
                    "name": "a", "timeRange": window(), "countable": "countable",
                    "rangeCountable": true, "rankedCountable": { "at": ["tag"] },
                    "properties": [{ "$createdAt": "asc" }, { "tag": "asc" }, { "group": "asc" }],
                },
                {
                    "name": "b", "timeRange": window(),
                    "properties": [{ "$createdAt": "asc" }, { "tag": "asc" }, { "number": "asc" }],
                },
                { "name": "c", "timeRange": window(), "properties": [{ "$createdAt": "asc" }] },
            ]),
        ),
        (
            "a ranking by large sums",
            platform_value!([{
                "name": "a", "timeRange": window(), "summable": "large",
                "rangeSummable": true, "rankedSummable": true,
                "properties": [{ "$createdAt": "asc" }, { "tag": "asc" }],
            }]),
        ),
        (
            "a ranking by large averages",
            platform_value!([{
                "name": "a", "timeRange": window(), "averageable": "large",
                "rangeAverageable": true, "rankedAverageable": true,
                "properties": [{ "$createdAt": "asc" }, { "tag": "asc" }],
            }]),
        ),
        (
            "windows of changes",
            platform_value!([{
                "name": "a", "countable": "countable", "rangeCountable": true,
                "timeRange": { "on": "$updatedAt", "range": 3, "step": 1, "ttl": 3 },
                "rankedCountable": { "at": ["tag", "group"] },
                "properties": [{ "$updatedAt": "asc" }, { "tag": "asc" }, { "group": "asc" }],
            }]),
        ),
        (
            "entries that may be skipped",
            platform_value!([
                {
                    "name": "a", "timeRange": window(), "skipIfAbsent": true,
                    "properties": [{ "$createdAt": "asc" }, { "group": "asc" }],
                },
                {
                    "name": "b", "timeRange": window(),
                    "properties": [{ "$createdAt": "asc" }, { "tag": "asc" }],
                },
            ]),
        ),
        (
            "a list",
            platform_value!([{
                "name": "a", "timeRange": window(),
                "properties": [{ "$createdAt": "asc" }, { "tags": "asc" }, { "group": "asc" }],
            }]),
        ),
    ]
}

fn contract_of(indices: Value) -> DataContract {
    contract_at([9; 32], indices)
}

fn contract_at(id: [u8; 32], indices: Value) -> DataContract {
    let text =
        |position: u8| platform_value!({ "type": "string", "maxLength": 40, "position": position });
    let number = |position: u8, maximum: u64| {
        platform_value!({
            "type": "integer", "minimum": 0, "maximum": maximum, "position": position,
        })
    };
    // Only a type that keeps the total of these keeps its sums in 128 bits.
    let is_large = format!("{indices:?}").contains("large");
    let mut schemas = platform_value!({ "note": {
        "type": "object",
        "documentsMutable": true,
        "canBeDeleted": true,
        "properties": {
            "tag": text(0),
            "group": text(1),
            "amount": number(2, 100),
            "number": number(3, 1_000_000),
            "large": number(5, u32::MAX.into()),
            "tags": {
                "type": "array", "maxItems": 3, "position": 4,
                "items": { "type": "string", "minLength": 1, "maxLength": 40 },
            },
        },
        "required": ["$createdAt", "$updatedAt", "tag", "amount", "number", "large"],
        "indices": indices,
        "additionalProperties": false,
    } });
    if is_large {
        let total = Value::Text("large".to_string());
        schemas
            .set_value_at_full_path("note.documentsSummable", total)
            .unwrap();
    }
    let version = PlatformVersion::latest().protocol_version;
    let factory = DataContractFactory::new(version).unwrap();
    let created = factory.create_with_value_config(id.into(), 0, schemas, None, None);
    created.unwrap().data_contract_owned()
}

fn drive_with(contract: &DataContract) -> Drive {
    let version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(version));
    let flags = StorageFlags::optional_default_as_cow();
    let block = BlockInfo::default();
    drive
        .apply_contract(contract, block, true, flags, None, version)
        .unwrap();
    drive
}

fn random_note(random: &mut StdRng, number: u64, time_ms: u64) -> Document {
    let mut id = [0; 32];
    id[..8].copy_from_slice(&random.gen::<u64>().to_be_bytes());
    let mut properties = BTreeMap::new();
    change(random, &mut properties);
    properties.insert("number".to_string(), Value::U64(number));
    Document::V0(DocumentV0 {
        id: Identifier::from(id),
        owner_id: Identifier::from(OWNER),
        properties,
        created_at: Some(time_ms),
        updated_at: Some(time_ms),
        revision: Some(1),
        ..Default::default()
    })
}

fn change(random: &mut StdRng, properties: &mut BTreeMap<String, Value>) {
    let tag = |random: &mut StdRng| Value::Text(format!("t{}", random.gen_range(0..9)));
    properties.insert("tag".to_string(), tag(random));
    properties.insert("amount".to_string(), Value::U64(random.gen_range(0..5)));
    let large = random.gen_range(0..4) * 1_000_000_000;
    properties.insert("large".to_string(), Value::U64(large));
    // Without one, there is an entry for no value.
    match random.gen_bool(0.8) {
        true => {
            let group = Value::Text(format!("g{}", random.gen_range(0..4)));
            properties.insert("group".to_string(), group)
        }
        false => properties.remove("group"),
    };
    let tags: BTreeSet<_> = (0..random.gen_range(0..4))
        .map(|_| random.gen_range(0..9))
        .collect();
    let tags = tags.into_iter().map(|tag| Value::Text(format!("t{tag}")));
    properties.insert("tags".to_string(), Value::Array(tags.collect()));
}

/// A drive in which a type is written.
struct Notes<'a> {
    drive: Drive,
    contract: &'a DataContract,
    version: &'a PlatformVersion,
}

impl Notes<'_> {
    fn insert(&self, note: &Document, time_ms: u64, transaction: &Transaction) {
        self.insert_of("note", note, time_ms, transaction)
    }

    fn insert_of(&self, name: &str, note: &Document, time_ms: u64, transaction: &Transaction) {
        let document_type = self.contract.document_type_for_name(name).unwrap();
        let flags = StorageFlags::optional_default_as_cow();
        let owned_document_info = OwnedDocumentInfo {
            document_info: DocumentRefInfo((note, flags)),
            owner_id: Some(note.owner_id().to_buffer()),
        };
        let info = DocumentAndContractInfo {
            owned_document_info,
            contract: self.contract,
            document_type,
        };
        let block = BlockInfo::default_with_time(time_ms);
        self.drive
            .add_document_for_contract(info, false, block, true, Some(transaction), self.version)
            .unwrap();
    }

    fn replace(&self, note: &Document, time_ms: u64, transaction: &Transaction) {
        let document_type = self.contract.document_type_for_name("note").unwrap();
        self.drive
            .update_document_for_contract(
                note,
                self.contract,
                document_type,
                Some(OWNER),
                BlockInfo::default_with_time(time_ms),
                true,
                StorageFlags::optional_default_as_cow(),
                Some(transaction),
                self.version,
            )
            .unwrap();
    }

    fn delete(&self, id: Identifier, time_ms: u64, transaction: &Transaction) {
        let block = BlockInfo::default_with_time(time_ms);
        self.drive
            .delete_document_for_contract(
                id,
                self.contract,
                "note",
                block,
                true,
                Some(transaction),
                self.version,
            )
            .unwrap();
    }

    fn type_path(&self) -> Vec<Vec<u8>> {
        contract_document_type_path_vec(self.contract.id_ref().as_bytes(), "note")
    }

    fn levels(&self) -> Vec<(Vec<Vec<u8>>, IndexLevel)> {
        let document_type = self.contract.document_type_for_name("note").unwrap();
        let levels = document_type.index_structure().sub_levels().iter();
        let path = |name: &String| below(&self.type_path(), name.as_bytes());
        levels
            .filter(|(_, level)| level.time_range().is_some())
            .map(|(name, level)| (path(name), level.clone()))
            .collect()
    }

    /// Drops up to `most` trees at each time range, tree by tree.
    fn drop_one_by_one(&self, time_ms: u64, most: u16, transaction: &Transaction) {
        for (path, level) in self.levels() {
            let transform = level.time_range().unwrap();
            self.drive
                .drain_expired_time_range_buckets(
                    transform,
                    &level,
                    &path,
                    time_ms,
                    most,
                    Some(transaction),
                    PlatformVersion::latest(),
                )
                .unwrap();
        }
    }

    /// Drops up to `most` trees at each time range together. Tells how many.
    fn drop_in_a_batch(&self, time_ms: u64, most: u16, transaction: &Transaction) -> usize {
        let version = PlatformVersion::latest();
        let mut drops = Drops::default();
        for (path, level) in self.levels() {
            drops.left = most.into();
            let horizon = level.time_range().unwrap().expiry_horizon_ms(time_ms);
            let is_there = self
                .drive
                .add_expired_trees(&path, horizon, &mut drops, Some(transaction), version)
                .unwrap();
            assert!(is_there);
        }
        let count = drops.trees as usize;
        self.drive
            .drop_time_range_trees(drops, Some(transaction), version)
            .unwrap();
        count
    }

    /// All elements below a path, with what trees count and sum, but not the hashes that the shape of
    /// a tree decides.
    fn contents(&self, path: Vec<Vec<u8>>, transaction: &Transaction) -> BTreeMap<String, String> {
        let mut contents = BTreeMap::new();
        let mut open = vec![path];
        while let Some(path) = open.pop() {
            let all = Query::new_range_full();
            let version = PlatformVersion::latest();
            let found = self
                .drive
                .elements_at(&path, all, None, Some(transaction), version);
            for (key, element) in found.unwrap() {
                let path = below(&path, &key);
                let name = path.iter().map(hex::encode).collect::<Vec<_>>().join("/");
                let Some(tree_type) = element.tree_type() else {
                    contents.insert(name, format!("{element:?}"));
                    continue;
                };
                let (count, sum) = element.count_big_sum_value_or_default();
                let small_sum = element.sum_value_or_default();
                let flags = element.get_flags();
                let tree = format!("{tree_type:?} {count} {sum} {small_sum} {flags:?}");
                contents.insert(name, tree);
                if !tree_type.uses_non_merk_data_storage() {
                    open.push(path);
                }
            }
        }
        contents
    }

    /// Whoever asks for the notes of a window that has not expired gets a proof of them all.
    fn check_proofs(&self, notes: &[Document], time_ms: u64) {
        let version = PlatformVersion::latest();
        let document_type = self.contract.document_type_for_name("note").unwrap();
        let transform = document_type.indexes()["a"].time_range.clone().unwrap();
        let (range, step) = (
            transform.range_seconds * SECOND,
            transform.step_seconds * SECOND,
        );
        let horizon = transform.expiry_horizon_ms(time_ms).unwrap();
        let first = horizon.max(START).next_multiple_of(step);
        for window in (first..=time_ms).step_by(step as usize) {
            let mut query = DriveDocumentQuery::from_value(
                platform_value!({ "where": [["$createdAt", "==", window]] }),
                self.contract,
                document_type,
                &DriveConfig::default(),
                version,
            )
            .unwrap();
            query.resolved_time_ranges = vec![ResolvedTimeRange {
                transform: transform.clone().into(),
            }];
            let (proof, _) = query
                .clone()
                .execute_with_proof(&self.drive, None, None, version)
                .unwrap();
            let (root, found) = query.verify_proof(&proof, version).unwrap();
            let own_root = self
                .drive
                .grove
                .root_hash(None, &version.drive.grove_version);
            assert_eq!(root, own_root.unwrap().unwrap());
            let found: BTreeSet<_> = found.iter().map(|note| note.id()).collect();
            let there = notes.iter().filter(|note| {
                let time = note.created_at().unwrap();
                (window..window + range).contains(&time)
            });
            let there: BTreeSet<_> = there.map(|note| note.id()).collect();
            assert_eq!(found, there, "{window} at {time_ms}");
        }
    }

    /// How many trees the time ranges hold.
    fn count_trees(&self, transaction: &Transaction) -> usize {
        let levels = self.levels().into_iter();
        let trees = levels.map(|(path, _)| {
            let contents = self.contents(path, transaction);
            let is_tree = |element: &&String| element.contains("Tree ");
            contents.values().filter(is_tree).count()
        });
        trees.sum()
    }

    /// GroveDB finds nothing wrong, its rankings included.
    fn check(&self, transaction: Option<&Transaction>) {
        let version = &PlatformVersion::latest().drive.grove_version;
        let issues = self
            .drive
            .grove
            .verify_grovedb(transaction, false, true, version);
        let issues = issues.unwrap();
        assert!(issues.is_empty(), "{issues:?}");
    }

    /// The keys of all that is stored, by column family.
    fn stored_keys(&self) -> BTreeSet<(&'static str, Vec<u8>)> {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("checkpoint");
        self.drive.grove.create_checkpoint(&path).unwrap();
        let families = ["default", "aux", "roots", "meta"];
        let options = rocksdb::Options::default();
        let stored = rocksdb::DB::open_cf_for_read_only(&options, &path, families, false).unwrap();
        let mut keys = BTreeSet::new();
        for family in families {
            let handle = stored.cf_handle(family).unwrap();
            for entry in stored.iterator_cf(handle, rocksdb::IteratorMode::Start) {
                keys.insert((family, entry.unwrap().0.to_vec()));
            }
        }
        keys
    }

    /// Where all that is in use is stored, the rankings included.
    fn prefixes_in_use(&self, transaction: &Transaction) -> BTreeSet<[u8; 32]> {
        let mut paths = vec![vec![]];
        for (name, element) in self.contents(vec![], transaction) {
            if element.contains("Tree ") {
                let path = name.split('/').map(|key| hex::decode(key).unwrap());
                paths.push(path.collect::<Vec<_>>());
            }
        }
        let mut prefixes = BTreeSet::new();
        for path in paths {
            let prefix = RocksDbStorage::build_prefix(path.as_slice().into()).unwrap();
            prefixes.insert(prefix);
            for axis in 0..=u8::MAX {
                prefixes.insert(RocksDbStorage::secondary_prefix_for(&prefix, axis).unwrap());
            }
        }
        prefixes
    }
}

/// Both ways to drop leave the same behind after each block, however much of a window goes at once,
/// and the same is stored after the cleanup. Meanwhile documents of these windows are changed and
/// deleted.
#[test]
fn should_leave_the_same_as_one_drop_after_the_other() {
    let version = PlatformVersion::latest();
    let cases = kinds().into_iter().enumerate();
    let all = cases.map(|(seed, (kind, indices))| {
        std::thread::spawn(move || {
            let contract = contract_of(indices);
            let new = || Notes {
                drive: drive_with(&contract),
                contract: &contract,
                version,
            };
            let (one, both) = (new(), new());
            let mut random = StdRng::seed_from_u64(seed as u64);
            let mut notes: Vec<Document> = Vec::new();
            let mut time_ms = START;
            let (mut dropped, mut different) = (0, 0);
            for number in 0..70 {
                time_ms += random.gen_range(0..3) * SECOND / 2;
                let most = [1, 2, 3, 5, 9, 40, 400][random.gen_range(0..7)];
                let (first, second) = (
                    one.drive.grove.start_transaction(),
                    both.drive.grove.start_transaction(),
                );
                one.drop_one_by_one(time_ms, most, &first);
                let count = both.drop_in_a_batch(time_ms, most, &second);
                dropped += count;
                both.check(Some(&second));
                let writes: [(&Notes, &Transaction); 2] = [(&one, &first), (&both, &second)];
                match random.gen_range(0..5) {
                    0 if !notes.is_empty() => {
                        let place = random.gen_range(0..notes.len());
                        let note = notes.swap_remove(place);
                        for (to, block) in writes {
                            to.delete(note.id(), time_ms, block);
                        }
                    }
                    1 if !notes.is_empty() => {
                        let place = random.gen_range(0..notes.len());
                        let note = &mut notes[place];
                        change(&mut random, note.properties_mut());
                        note.set_updated_at(Some(time_ms));
                        note.set_revision(note.revision().map(|revision| revision + 1));
                        for (to, block) in writes {
                            to.replace(note, time_ms, block);
                        }
                    }
                    _ => {
                        let note = random_note(&mut random, number, time_ms);
                        for (to, block) in writes {
                            to.insert(&note, time_ms, block);
                        }
                        notes.push(note);
                    }
                }
                let of_type = one.contents(one.type_path(), &first);
                assert_eq!(of_type, both.contents(both.type_path(), &second), "{kind}");
                both.check(Some(&second));
                let grove_version = &version.drive.grove_version;
                let roots = [(&one, &first), (&both, &second)]
                    .map(|(to, block)| to.drive.grove.root_hash(Some(block), grove_version));
                let [first_root, second_root] = roots.map(|root| root.unwrap().unwrap());
                different += usize::from(first_root != second_root);
                for (to, block) in [(&one, first), (&both, second)] {
                    to.drive.grove.commit_transaction(block).unwrap().unwrap();
                }
                one.drive
                    .grove
                    .flush_pending_prefix_drops(grove_version)
                    .unwrap();
                let cleaned = both.drive.grove.flush_pending_prefix_drops(grove_version);
                let cleaned = cleaned.unwrap();
                assert_eq!(cleaned.reclaimed_records, count as u64, "{kind}");
                assert_eq!((cleaned.skipped_live, cleaned.unresolved_records), (0, 0));
                // An index over a list has no query for the windows alone, and the others hold
                // not every note, or not by the time it was made.
                let others = [
                    "a list",
                    "windows of changes",
                    "entries that may be skipped",
                ];
                if !others.contains(&kind) {
                    both.check_proofs(&notes, time_ms);
                }
                if number % 10 == 9 {
                    assert_eq!(one.stored_keys(), both.stored_keys(), "{kind}");
                }
            }
            both.check(None);
            let all = both.drive.grove.start_transaction();
            let in_use = both.prefixes_in_use(&all);
            for (family, key) in both.stored_keys() {
                let prefix = key.first_chunk::<32>().filter(|_| family == "default");
                assert!(
                    prefix.is_none_or(|prefix| in_use.contains(prefix)),
                    "{kind}"
                );
            }
            assert!(dropped > 30, "{kind}: only {dropped} drops");
            (kind, dropped, different)
        })
    });
    for case in all.collect::<Vec<_>>() {
        println!("{:?}", case.join().unwrap());
    }
}

/// The same for a type whose documents are nothing but entries, with an index that outlives deletes.
#[test]
fn should_leave_the_same_of_a_type_without_documents() {
    let version = PlatformVersion::latest();
    let text =
        |position: u8| platform_value!({ "type": "string", "maxLength": 40, "position": position });
    let window = |properties: Value, outlives: bool| {
        let name = if outlives { "b" } else { "a" };
        platform_value!({
            "name": name, "properties": properties, "terminal": "$ownerId", "timeRange": window(),
            "countable": "countable", "rangeCountable": true, "rankedCountable": true,
            "outlivesDelete": outlives,
        })
    };
    let schemas = platform_value!({ "note": {
        "type": "object", "indexOnly": true, "documentsMutable": false, "canBeDeleted": true,
        "properties": { "tag": text(0), "group": text(1) },
        "required": ["$createdAt", "tag", "group"],
        "indices": [
            { "name": "c", "properties": [{ "group": "asc" }, { "tag": "asc" }], "terminal": "$ownerId" },
            window(platform_value!([{ "$createdAt": "asc" }, { "tag": "asc" }, { "group": "asc" }]), false),
            window(platform_value!([{ "$createdAt": "asc" }, { "group": "asc" }, { "tag": "asc" }]), true),
        ],
        "additionalProperties": false,
    } });
    let factory = DataContractFactory::new(version.protocol_version).unwrap();
    let created = factory.create_with_value_config([9; 32].into(), 0, schemas, None, None);
    let contract = created.unwrap().data_contract_owned();
    let [one, both] = [(), ()].map(|_| Notes {
        drive: drive_with(&contract),
        contract: &contract,
        version,
    });
    let mut random = StdRng::seed_from_u64(5);
    let mut dropped = 0;
    for number in 0..60 {
        let time_ms = START + number * SECOND / 2;
        let note = Document::V0(DocumentV0 {
            id: Identifier::from([number as u8; 32]),
            owner_id: Identifier::from([number as u8; 32]),
            properties: BTreeMap::from([
                (
                    "tag".to_string(),
                    Value::Text(format!("t{}", random.gen_range(0..3))),
                ),
                (
                    "group".to_string(),
                    Value::Text(format!("g{}", random.gen_range(0..3))),
                ),
            ]),
            created_at: Some(time_ms),
            revision: Some(1),
            ..Default::default()
        });
        let most = [1, 3, 9, 400][random.gen_range(0..4)];
        let blocks = [&one, &both].map(|to| to.drive.grove.start_transaction());
        one.drop_one_by_one(time_ms, most, &blocks[0]);
        dropped += both.drop_in_a_batch(time_ms, most, &blocks[1]);
        for (to, block) in [&one, &both].into_iter().zip(&blocks) {
            to.insert(&note, time_ms, block);
        }
        let of_type = one.contents(one.type_path(), &blocks[0]);
        assert_eq!(of_type, both.contents(both.type_path(), &blocks[1]));
        both.check(Some(&blocks[1]));
        let grove_version = &version.drive.grove_version;
        for (to, block) in [&one, &both].into_iter().zip(blocks) {
            to.drive.grove.commit_transaction(block).unwrap().unwrap();
            to.drive
                .grove
                .flush_pending_prefix_drops(grove_version)
                .unwrap();
        }
        assert_eq!(one.stored_keys(), both.stored_keys());
    }
    assert!(dropped > 100, "only {dropped} drops");
}

/// Nobody can create more than is counted, and with full lists of which nothing exists yet it is just as
/// much.
#[test]
fn should_count_the_trees_and_entries_that_a_document_creates() {
    let version = PlatformVersion::latest();
    for (kind, indices) in kinds() {
        let contract = contract_of(indices);
        let document_type = contract.document_type_for_name("note").unwrap();
        let notes = Notes {
            drive: drive_with(&contract),
            contract: &contract,
            version,
        };
        let block = notes.drive.grove.start_transaction();
        let count_all = || notes.count_trees(&block) + notes.queue(&block).len();
        let mut random = StdRng::seed_from_u64(1);
        for number in 0..12 {
            let time_ms = START + number * 60 * SECOND;
            let mut note = random_note(&mut random, number, time_ms);
            let count = number as usize % 4;
            let tags = ["x", "y", "z"].map(|tag| Value::Text(tag.to_string()));
            let properties = note.properties_mut();
            properties.insert("tags".to_string(), Value::Array(tags[..count].to_vec()));
            properties.insert("group".to_string(), Value::Text("g".to_string()));
            let most = expiring_trees_of_document(document_type, Some(note.properties()));
            let of_the_type = expiring_trees_of_document(document_type, None);
            assert!(most <= of_the_type, "{kind}");
            let before = count_all();
            notes.insert(&note, time_ms, &block);
            let created = (count_all() - before) as u64;
            match (kind, count) {
                // An index over a list has at most an entry for none.
                ("a list", 0) => assert!(created <= most, "{kind}"),
                // The entry of a unique index is no tree when all its values are there.
                ("unique values" | "unique values with more below", _) => {
                    assert_eq!(created + 1, most, "{kind}")
                }
                _ => assert_eq!(created, most, "{kind} with {count}"),
            }
        }
    }
}

/// The next block files a document anew under a value that it draws, and an index that leaves out
/// what has no value gets its windows only then, with their entries in the queue. The creation counts
/// all of it.
#[test]
fn should_count_the_trees_that_the_draw_of_a_value_creates() {
    let version = PlatformVersion::latest();
    let index = |name: &str, windows: u32, properties: [&str; 2], skips: bool| {
        let properties = properties.map(|property| platform_value!({ property: "asc" }));
        let [first, second] = properties;
        let mut index = platform_value!({
            "name": name,
            "timeRange": {
                "on": "$createdAt", "range": windows, "step": 1, "ttl": windows,
            },
            "properties": [{ "$createdAt": "asc" }, first, second],
        });
        if skips {
            index
                .insert("skipIfAbsent".to_string(), true.into())
                .unwrap();
        }
        index
    };
    let least = platform_value!({
        "name": "least", "skipIfAbsent": true,
        "timeRange": { "on": "$createdAt", "range": 1, "step": 1, "ttl": 1 },
        "properties": [{ "$createdAt": "asc" }, { "drawn": "asc" }],
    });
    let cases = [
        (
            "drawn first",
            vec![index("a", 3, ["drawn", "tag"], false)],
            false,
        ),
        (
            "drawn last",
            vec![index("a", 3, ["tag", "drawn"], false)],
            false,
        ),
        (
            "left out",
            vec![index("a", 3, ["drawn", "tag"], true)],
            true,
        ),
        ("the least one", vec![least], true),
        (
            "all of them, with a grid that two share",
            vec![
                index("a", 3, ["drawn", "tag"], false),
                index("b", 3, ["tag", "drawn"], true),
                index("c", 1, ["drawn", "tag"], true),
            ],
            false,
        ),
    ];
    for (kind, indices, is_left_out) in cases {
        let schemas = platform_value!({ "note": {
            "type": "object",
            "properties": {
                "drawn": {
                    "type": "integer", "minimum": 1, "maximum": 1_000_000, "position": 0,
                    "generatedFrom": { "function": "sys.random.uniform", "params": [] },
                },
                "tag": { "type": "string", "maxLength": 40, "position": 1 },
            },
            "required": ["$createdAt", "tag"],
            "indices": indices,
            "additionalProperties": false,
        } });
        let factory = DataContractFactory::new(version.protocol_version).unwrap();
        let id = Identifier::from([9; 32]);
        let contract = factory.create_with_value_config(id, 0, schemas, None, None);
        let contract = contract.unwrap().data_contract_owned();
        let document_type = contract.document_type_for_name("note").unwrap();
        let notes = Notes {
            drive: drive_with(&contract),
            contract: &contract,
            version,
        };
        let block = notes.drive.grove.start_transaction();
        let count_all = || (notes.count_trees(&block) + notes.queue(&block).len()) as u64;
        let note = Document::V0(DocumentV0 {
            id: Identifier::from([1; 32]),
            owner_id: Identifier::from(OWNER),
            properties: BTreeMap::from([("tag".to_string(), Value::Text("a".to_string()))]),
            created_at: Some(START),
            ..Default::default()
        });
        notes.insert(&note, START, &block);
        let created = count_all();
        assert_eq!(created == 0, is_left_out, "{kind}");
        let request = RandomDocumentRequest {
            contract_id: contract.id(),
            document_type_name: "note".to_string(),
            document_id: note.id(),
        };
        let info = BlockInfo::default_with_time(START);
        let drawn = notes.drive.draw_random_document_properties(
            &[7; 32],
            &[request],
            &info,
            Some(&block),
            version,
        );
        assert_eq!(drawn.unwrap(), 1);
        // At worst none of the first ones is of use any more. The creation has no value for the draw.
        let most = expiring_trees_of_document(document_type, Some(note.properties()));
        let work = u64::from(document_type.random_draw_work());
        assert!(created + count_all() <= most, "{kind}: {created} of {most}");
        assert!(created <= most - 2 * work, "{kind}");
        // The draw alone creates no more than counts for it.
        assert!(!is_left_out || count_all() <= 2 * work, "{kind}");

        // Each window has its entry, with the lifetime, so it goes without the contract.
        let windows: BTreeSet<_> = notes
            .levels()
            .iter()
            .flat_map(|(path, _)| {
                let all = Query::new_range_full();
                let found = notes
                    .drive
                    .elements_at(path, all, None, Some(&block), version);
                let found = found.unwrap().into_iter();
                found.map(|(key, _)| below(path, &key)).collect::<Vec<_>>()
            })
            .collect();
        let queue = time_range_ttl_windows_path_vec();
        let entries = notes
            .drive
            .elements_at(&queue, Query::new_range_full(), None, Some(&block), version)
            .unwrap();
        assert_eq!(entries.len(), windows.len(), "{kind}");
        for (key, entry) in &entries {
            let Element::Item(value, _) = entry else {
                panic!("{kind}: {entry:?}");
            };
            assert_eq!(value.len(), 8, "{kind}");
            let mut contracts = BTreeMap::new();
            let lifetime =
                notes
                    .drive
                    .lifetime_of_entry((key, entry), &mut contracts, Some(&block), version);
            assert!(matches!(lifetime, Ok(Lifetime::Is(_))) && contracts.is_empty());
        }
        let end = notes.end_block(START + 100 * SECOND, &block);
        assert_eq!(end.removed_entries as usize, entries.len(), "{kind}");
        assert_eq!(count_all(), 0, "{kind}");
    }
}

/// The version with other limits for what a block drops.
fn dropping(per_block: u16, per_late_block: u16, late_ms: u64) -> PlatformVersion {
    let mut version = PlatformVersion::latest().clone();
    let limits = &mut version.system_limits;
    limits.max_time_range_ttl_drops_per_block = Some(per_block);
    limits.max_time_range_ttl_drops_per_late_block = Some(per_late_block);
    limits.late_time_range_ttl_window_ms = Some(late_ms);
    version
}

impl Notes<'_> {
    fn queue(&self, transaction: &Transaction) -> BTreeMap<String, String> {
        self.contents(time_range_ttl_windows_path_vec(), transaction)
    }

    /// What the end of a block does.
    fn end_block(&self, time_ms: u64, transaction: &Transaction) -> DrainedTimeRangeWindows {
        let most = self
            .version
            .system_limits
            .max_time_range_ttl_drops_per_block;
        self.drive
            .drain_due_time_range_windows(
                &BlockInfo::default_with_time(time_ms),
                most.unwrap(),
                Some(transaction),
                self.version,
            )
            .unwrap()
    }
}

/// However few go in each block, in the end nothing is left of what has expired, neither in the
/// indexes nor in the queue, and the same is there as after single drops.
#[test]
fn should_clear_the_queue_as_single_drops_do() {
    for (seed, (kind, indices)) in kinds().into_iter().enumerate() {
        let contract = contract_of(indices);
        let few = dropping([1, 3, 7, 50][seed % 4], 50, u64::MAX);
        let mut single = few.clone();
        let methods = &mut single.drive.methods.document.time_range_ttl;
        methods.drain_due_time_range_windows = Some(0);
        let [one, both] = [&single, &few].map(|version| Notes {
            drive: drive_with(&contract),
            contract: &contract,
            version,
        });
        let mut random = StdRng::seed_from_u64(seed as u64);
        let notes: Vec<_> = (0..12)
            .map(|number| random_note(&mut random, number, START + number * SECOND / 2))
            .collect();
        let of_type = [&one, &both].map(|to| {
            let block = to.drive.grove.start_transaction();
            for note in &notes {
                to.insert(note, note.created_at().unwrap(), &block);
            }
            // One second more than all but the last windows live.
            let time_ms = START + 9 * SECOND;
            let mut rounds = 0;
            loop {
                let drained = to.end_block(time_ms, &block);
                let limits = &to.version.system_limits;
                let most = limits.max_time_range_ttl_drops_per_block.unwrap();
                assert!(drained.dropped_trees + drained.removed_entries <= most.into());
                assert_eq!(drained.orphaned_entries, 0);
                if drained == DrainedTimeRangeWindows::default() {
                    break;
                }
                rounds += 1;
                assert!(rounds < 2_000, "{kind}");
            }
            to.check(Some(&block));
            (to.contents(to.type_path(), &block), to.queue(&block))
        });
        let [first, second] = of_type;
        assert_eq!(first, second, "{kind}");
    }
}

/// A block drops more once the oldest window has waited for too long, and again as few as before when
/// it has caught up.
#[test]
fn should_drop_more_when_the_oldest_window_is_late() {
    let (_, indices) = kinds().swap_remove(0);
    let contract = contract_of(indices);
    let version = dropping(5, 20, 10 * SECOND);
    let notes = Notes {
        drive: drive_with(&contract),
        contract: &contract,
        version: &version,
    };
    let block = notes.drive.grove.start_transaction();
    let mut random = StdRng::seed_from_u64(1);
    for number in 0..40 {
        let time_ms = START + number * SECOND;
        notes.insert(&random_note(&mut random, number, time_ms), time_ms, &block);
    }
    let all = |drained: DrainedTimeRangeWindows| drained.dropped_trees + drained.removed_entries;
    let oldest = START - 2 * SECOND + 3 * SECOND;
    assert_eq!(all(notes.end_block(oldest, &block)), 0, "it still lives");
    assert_eq!(all(notes.end_block(oldest + 10 * SECOND, &block)), 5);
    let later = START + 1_000 * SECOND;
    let mut each = Vec::new();
    loop {
        match all(notes.end_block(later, &block)) {
            0 => break,
            dropped => each.push(dropped),
        }
    }
    let (last, full) = each.split_last().unwrap();
    assert!(full.iter().all(|dropped| *dropped == 20), "{each:?}");
    assert!(*last <= 20);
    assert!(notes.queue(&block).is_empty());
}

/// Eight contracts, each with a note in the windows of a grid of its own, written by `version`.
fn eight_contracts(version: &PlatformVersion) -> (Drive, Vec<DataContract>) {
    let (_, indices) = kinds().swap_remove(0);
    let contracts = (1..=8).map(|id| contract_at([id; 32], indices.clone()));
    let contracts: Vec<_> = contracts.collect();
    let drive = drive_with(&contracts[0]);
    let mut random = StdRng::seed_from_u64(1);
    for contract in &contracts {
        let flags = StorageFlags::optional_default_as_cow();
        let block = BlockInfo::default();
        drive
            .apply_contract(contract, block, true, flags, None, version)
            .unwrap();
        let note = random_note(&mut random, 1, START);
        let document_type = contract.document_type_for_name("note").unwrap();
        let owned_document_info = OwnedDocumentInfo {
            document_info: DocumentRefInfo((&note, None)),
            owner_id: Some(OWNER),
        };
        let info = DocumentAndContractInfo {
            owned_document_info,
            contract,
            document_type,
        };
        let block = BlockInfo::default_with_time(START);
        drive
            .add_document_for_contract(info, false, block, true, None, version)
            .unwrap();
    }
    (drive, contracts)
}

/// What the end of a block takes does not depend on how large the contracts are whose windows expire,
/// so it loads none of them.
#[test]
fn should_clear_the_grids_of_many_contracts_without_loading_one() {
    let version = PlatformVersion::latest();
    let (drive, contracts) = eight_contracts(version);
    drive.cache.data_contracts.clear();
    let notes = Notes {
        drive,
        contract: &contracts[0],
        version,
    };
    let block = notes.drive.grove.start_transaction();
    let drained = notes.end_block(START + 100 * SECOND, &block);
    assert_eq!((drained.removed_entries, drained.orphaned_entries), (24, 0));
    assert!(notes.queue(&block).is_empty());
    for contract in &contracts {
        let id = contract.id().to_buffer();
        assert!(notes.drive.cache.data_contracts.get(id, true).is_none());
    }
}

/// An entry that was there before protocol version 18 does not say how long its windows live. A block
/// loads the contracts of a few, and the others wait for the next one.
#[test]
fn should_load_few_contracts_for_entries_from_before() {
    let mut before = PlatformVersion::latest().clone();
    let methods = &mut before.drive.methods.document.time_range_ttl;
    methods.add_time_range_ttl_write_operations = Some(0);
    let (drive, contracts) = eight_contracts(&before);
    let notes = Notes {
        drive,
        contract: &contracts[0],
        version: PlatformVersion::latest(),
    };
    let block = notes.drive.grove.start_transaction();
    let time_ms = START + 100 * SECOND;
    let mut rounds = Vec::new();
    while !notes.queue(&block).is_empty() {
        let drained = notes.end_block(time_ms, &block);
        assert_eq!(drained.orphaned_entries, 0);
        assert!(drained.removed_entries > 0);
        rounds.push(drained.removed_entries);
    }
    // Three windows of each, by the time they expire.
    assert_eq!(rounds, [4; 6]);
    notes.check(Some(&block));
}

/// Nobody can clear a grid that is gone, so its entries only leave the queue.
#[test]
fn should_remove_entries_without_a_grid() {
    let (_, indices) = kinds().swap_remove(0);
    let contract = contract_of(indices);
    let notes = Notes {
        drive: drive_with(&contract),
        contract: &contract,
        version: PlatformVersion::latest(),
    };
    let block = notes.drive.grove.start_transaction();
    let entry = |contract_id: [u8; 32], name: &str| TimeRangeTtlWindowEntry {
        expires_at_ms: START,
        contract_id,
        document_type_name: name.to_string(),
        grid_level_key: b"$createdAt#3#1".to_vec(),
    };
    let entries = [
        entry([1; 32], "note"),
        entry(contract.id().to_buffer(), "other"),
    ];
    let keys = entries.map(|entry| entry.to_key()).into_iter();
    for key in keys.chain([START.to_be_bytes().to_vec()]) {
        let grove_version = &notes.version.drive.grove_version;
        let path = time_range_ttl_windows_path_vec();
        let item = Element::new_item(vec![]);
        let insert = QualifiedGroveDbOp::insert_or_replace_op(path, key, item);
        notes
            .drive
            .grove
            .apply_batch(vec![insert], None, Some(&block), grove_version)
            .unwrap()
            .unwrap();
    }
    let drained = notes.end_block(START + SECOND, &block);
    let expected = DrainedTimeRangeWindows {
        orphaned_entries: 3,
        ..Default::default()
    };
    assert_eq!(drained, expected);
    assert!(notes.queue(&block).is_empty());
}

/// One transition may create as much as the largest document can, see `SYSTEM_LIMITS_V8`. With another
/// window, or one more value in the list, the type cannot be registered.
#[test]
fn should_let_the_largest_document_create_all_its_trees() {
    let largest = |windows_of_the_list: u64, most_items: u64| {
        let index = |place: u64, windows: u64, first: &[&str]| {
            let names = (0..9).map(|number| format!("p{number}"));
            let below = first
                .iter()
                .map(|name| name.to_string())
                .chain(names)
                .take(9);
            let below = std::iter::once("$createdAt".to_string()).chain(below);
            let ascending = |name| Value::Map(vec![(Value::Text(name), Value::Text("asc".into()))]);
            let range = 100 * windows;
            platform_value!({
                "name": format!("i{place}"),
                "properties": Value::Array(below.map(ascending).collect()),
                "timeRange": {
                    "on": "$createdAt", "range": range, "step": 100, "phase": place, "ttl": range,
                },
            })
        };
        let mut indices: Vec<_> = (0..9).map(|place| index(place, 24, &[])).collect();
        indices.push(index(9, windows_of_the_list, &["tags"]));
        let mut properties = vec![(
            Value::Text("tags".to_string()),
            platform_value!({
                "type": "array", "maxItems": most_items, "position": 9,
                "items": { "type": "string", "minLength": 1, "maxLength": 9 },
            }),
        )];
        let mut required = vec![Value::Text("$createdAt".to_string())];
        for number in 0..9 {
            let name = Value::Text(format!("p{number}"));
            required.push(name.clone());
            let kind = platform_value!({ "type": "string", "maxLength": 9, "position": number });
            properties.push((name, kind));
        }
        let schemas = platform_value!({ "note": {
            "type": "object",
            "properties": Value::Map(properties),
            "required": Value::Array(required),
            "indices": Value::Array(indices),
            "additionalProperties": false,
        } });
        let version = PlatformVersion::latest().protocol_version;
        let factory = DataContractFactory::new(version).unwrap();
        let id = Identifier::from([9; 32]);
        factory.create_with_value_config(id, 0, schemas, None, None)
    };
    let contract = largest(20, 2).unwrap().data_contract_owned();
    let document_type = contract.document_type_for_name("note").unwrap();
    let most = expiring_trees_of_document(document_type, None);
    let limits = &PlatformVersion::latest().system_limits;
    let allowed = limits.max_expiring_trees_per_transition.unwrap();
    assert_eq!(most, u64::from(allowed));
    for (windows, items) in [(21, 2), (20, 3)] {
        assert!(largest(windows, items).is_err(), "{windows} and {items}");
    }
}
