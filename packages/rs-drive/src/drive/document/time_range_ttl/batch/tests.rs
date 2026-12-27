use super::*;
use crate::config::DriveConfig;
use crate::query::{DriveDocumentQuery, ResolvedTimeRange};
use crate::util::object_size_info::DocumentInfo::DocumentRefInfo;
use crate::util::object_size_info::{DocumentAndContractInfo, OwnedDocumentInfo};
use crate::util::storage_flags::StorageFlags;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::DataContractFactory;
use dpp::document::{Document, DocumentV0, DocumentV0Getters, DocumentV0Setters};
use dpp::platform_value::{platform_value, Identifier, Value};
use grovedb::Transaction;
use grovedb_storage::rocksdb_storage::RocksDbStorage;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use std::collections::{BTreeMap, BTreeSet};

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
    let id = Identifier::from([9; 32]);
    let created = factory.create_with_value_config(id, 0, schemas, None, None);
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

/// The latest version, but writes drop nothing by themselves.
fn without_drains() -> PlatformVersion {
    let mut version = PlatformVersion::latest().clone();
    let limits = &mut version.system_limits;
    limits.min_time_range_ttl_drop_operations_per_write = None;
    version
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
        let document_type = self.contract.document_type_for_name("note").unwrap();
        let flags = StorageFlags::optional_default_as_cow();
        let owned_document_info = OwnedDocumentInfo {
            document_info: DocumentRefInfo((note, flags)),
            owner_id: Some(OWNER),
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
            let block = Some(transaction);
            self.drive
                .add_expired_trees(&level, &path, time_ms, &mut drops, block, version)
                .unwrap();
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
    let version = without_drains();
    let cases = kinds().into_iter().enumerate();
    let all = cases.map(|(seed, (kind, indices))| {
        let version = version.clone();
        std::thread::spawn(move || {
            let contract = contract_of(indices);
            let new = || Notes {
                drive: drive_with(&contract),
                contract: &contract,
                version: &version,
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

/// A write drops as many trees as it creates when enough have expired, so what has expired never
/// grows, however large all documents are. With shorter lists it creates fewer, and drops fewer.
#[test]
fn should_drop_as_many_trees_as_it_can_create() {
    let version = without_drains();
    let latest = PlatformVersion::latest();
    let limits = &latest.system_limits;
    let floor = limits.min_time_range_ttl_drop_operations_per_write.unwrap();
    for (kind, indices) in kinds() {
        let contract = contract_of(indices);
        let document_type = contract.document_type_for_name("note").unwrap();
        let notes = Notes {
            drive: drive_with(&contract),
            contract: &contract,
            version: &version,
        };
        let block = notes.drive.grove.start_transaction();
        let mut random = StdRng::seed_from_u64(1);
        for number in 0..12 {
            let time_ms = START + number * 60 * SECOND;
            let mut note = random_note(&mut random, number, time_ms);
            let count = number as usize % 4;
            let tags = ["x", "y", "z"].map(|tag| Value::Text(tag.to_string()));
            let properties = note.properties_mut();
            properties.insert("tags".to_string(), Value::Array(tags[..count].to_vec()));
            properties.insert("group".to_string(), Value::Text("g".to_string()));
            let mut writes = WindowWrites::default();
            writes.add_document(&contract, document_type, WrittenDocument::Known(&note));
            let budget = writes.most(latest) - u64::from(floor);
            let before = notes.count_trees(&block);
            notes.insert(&note, time_ms, &block);
            let created = (notes.count_trees(&block) - before) as u64;
            match (kind, count) {
                // An index over a list has at most an entry for none.
                ("a list", 0) => assert!(created <= budget, "{kind}"),
                // The entry of a unique index is no tree when all its values are there.
                ("unique values" | "unique values with more below", _) => {
                    assert_eq!(created + 1, budget, "{kind}")
                }
                _ => assert_eq!(created, budget, "{kind} with {count}"),
            }
        }
    }
}

/// However many documents a transition writes, and however many time ranges they have, it drops only a
/// few trees more than it creates.
#[test]
fn should_give_a_whole_transition_one_floor() {
    let version = without_drains();
    let latest = PlatformVersion::latest();
    let all = kinds();
    for (kind, ranges) in [(0, 1), (1, 2)] {
        let contract = contract_of(all[kind].1.clone());
        let document_type = contract.document_type_for_name("note").unwrap();
        let notes = Notes {
            drive: drive_with(&contract),
            contract: &contract,
            version: &version,
        };
        let block = notes.drive.grove.start_transaction();
        let mut random = StdRng::seed_from_u64(1);
        for number in 0..60 {
            let time_ms = START + number * SECOND;
            let note = random_note(&mut random, number, time_ms);
            notes.insert(&note, time_ms, &block);
        }
        assert_eq!(notes.levels().len(), ranges);
        let later = START + 1_000 * SECOND;
        let count = |writes: &WindowWrites| {
            let drive = &notes.drive;
            let count = drive.count_expired_windows(writes, u64::MAX, later, Some(&block), latest);
            count.unwrap()
        };
        let mut writes = WindowWrites::default();
        for _ in 0..100 {
            writes.add_removed(&contract, document_type);
        }
        assert_eq!((count(&writes), writes.most(latest)), (32, 32));
        let note = random_note(&mut random, 60, later);
        writes.add_document(&contract, document_type, WrittenDocument::Known(&note));
        let most = writes.most(latest);
        assert_eq!(count(&writes), most);

        let before = notes.count_trees(&block);
        let drive = &notes.drive;
        drive
            .drop_expired_windows(&writes, later, Some(&block), latest)
            .unwrap();
        assert_eq!(notes.count_trees(&block) as u64, before as u64 - most);
    }
}
