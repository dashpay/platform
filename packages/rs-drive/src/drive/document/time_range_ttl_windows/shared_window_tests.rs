//! Changes of documents whose type has several indexes over the same expiring windows.

use super::fixtures::apply_contract;
use crate::drive::document::paths::contract_document_type_path_vec;
use crate::drive::Drive;
use crate::error::Error;
use crate::util::object_size_info::DocumentInfo::DocumentRefInfo;
use crate::util::object_size_info::{DocumentAndContractInfo, OwnedDocumentInfo};
use crate::util::storage_flags::StorageFlags;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::DataContractFactory;
use dpp::document::document_methods::DocumentMethodsV0;
use dpp::document::{Document, DocumentV0, DocumentV0Getters, DocumentV0Setters};
use dpp::fee::fee_result::FeeResult;
use dpp::platform_value::{platform_value, Identifier, Value};
use dpp::prelude::DataContract;
use dpp::util::hash::hash_double;
use dpp::version::PlatformVersion;
use grovedb::query_result_type::QueryResultType;
use grovedb::{PathQuery, Query, TransactionArg};
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::{Rng, SeedableRng};
use std::collections::{BTreeMap, BTreeSet};

const START: u64 = 1_000_000_000;

fn block_at(time_ms: u64) -> BlockInfo {
    BlockInfo {
        time_ms,
        ..Default::default()
    }
}

/// `platform_version` with the generation of the update that protocol version 15 selects.
fn keeping_indexes_apart(platform_version: &PlatformVersion) -> PlatformVersion {
    let mut apart = platform_version.clone();
    apart
        .drive
        .methods
        .document
        .update
        .update_document_for_contract_operations = 2;
    apart
}

fn contract_with(
    indices: Value,
    platform_version: &PlatformVersion,
) -> Result<DataContract, dpp::ProtocolError> {
    let text =
        |position: u32| platform_value!({"type": "string", "maxLength": 20, "position": position});
    Ok(DataContractFactory::new(platform_version.protocol_version)?
        .create_with_value_config(
            Identifier::from([52; 32]),
            0,
            platform_value!({"post": {
                "type": "object",
                "properties": {"group": text(0), "raw": text(1), "note": text(2)},
                "required": ["$createdAt", "$updatedAt", "$transferredAt"],
                "transferable": 1,
                "tradeMode": 1,
                "indices": indices,
                "additionalProperties": false,
            }}),
            None,
            None,
        )?
        .data_contract_owned())
}

/// `byNote` leaves out a document without a note. Both indexes have the level of `shared` below
/// the same windows, those of `$createdAt` if `byRaw` is to be unique.
fn sharing_contract(
    shared: &str,
    unique: bool,
    platform_version: &PlatformVersion,
) -> DataContract {
    let (on, range) = if unique {
        ("$createdAt", 1)
    } else {
        ("$updatedAt", 2)
    };
    let window = || platform_value!({"on": on, "range": range, "step": 1, "ttl": 1000});
    contract_with(
        platform_value!([
            {"name": "byNote", "timeRange": window(), "skipIfAbsent": true, "properties":
                [{on: "asc"}, {shared: "asc"}, {"note": "asc"}]},
            {"name": "byRaw", "timeRange": window(), "unique": unique, "properties":
                [{on: "asc"}, {shared: "asc"}, {"raw": "asc"}]},
        ]),
        platform_version,
    )
    .expect("the contract is valid")
}

fn post(properties: &[(&str, &str)]) -> Document {
    Document::V0(DocumentV0 {
        id: Identifier::from([1; 32]),
        owner_id: Identifier::from([20; 32]),
        properties: properties
            .iter()
            .map(|(name, text)| (name.to_string(), Value::Text(text.to_string())))
            .collect::<BTreeMap<_, _>>(),
        created_at: Some(START),
        updated_at: Some(START),
        transferred_at: Some(START),
        revision: Some(1),
        ..Default::default()
    })
}

fn change_document(
    drive: &Drive,
    contract: &DataContract,
    document: &Document,
    time_ms: u64,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<FeeResult, Error> {
    drive.update_document_for_contract(
        document,
        contract,
        contract.document_type_for_name("post").expect("post"),
        Some(document.owner_id().to_buffer()),
        block_at(time_ms),
        true,
        StorageFlags::optional_default_as_cow(),
        transaction,
        platform_version,
    )
}

fn insert_at(
    drive: &Drive,
    contract: &DataContract,
    document: &Document,
    time_ms: u64,
    platform_version: &PlatformVersion,
) -> FeeResult {
    drive
        .add_document_for_contract(
            DocumentAndContractInfo {
                owned_document_info: OwnedDocumentInfo {
                    document_info: DocumentRefInfo((
                        document,
                        StorageFlags::optional_default_as_cow(),
                    )),
                    owner_id: None,
                },
                contract,
                document_type: contract.document_type_for_name("post").expect("post"),
            },
            false,
            block_at(time_ms),
            true,
            None,
            platform_version,
        )
        .expect("the document is inserted")
}

fn delete_at(
    drive: &Drive,
    contract: &DataContract,
    id: Identifier,
    time_ms: u64,
    platform_version: &PlatformVersion,
) -> FeeResult {
    drive
        .delete_document_for_contract(
            id,
            contract,
            "post",
            block_at(time_ms),
            true,
            None,
            platform_version,
        )
        .expect("the document is deleted")
}

fn drive_with(contract: &DataContract, platform_version: &PlatformVersion) -> Drive {
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    apply_contract(&drive, contract, platform_version);
    drive
}

/// Every element of the indexes of `contract`.
fn indexed(
    drive: &Drive,
    contract: &DataContract,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> BTreeSet<(Vec<Vec<u8>>, String)> {
    let mut elements = BTreeSet::new();
    let documents = contract_document_type_path_vec(contract.id_ref().as_bytes(), "post");
    let mut paths = vec![documents.clone()];
    while let Some(path) = paths.pop() {
        let (found, _) = drive
            .grove_get_raw_path_query(
                &PathQuery::new_unsized(path.clone(), Query::new_range_full()),
                transaction,
                QueryResultType::QueryKeyElementPairResultType,
                &mut vec![],
                &platform_version.drive,
            )
            .expect("the level is read");
        for (key, element) in found.to_key_elements() {
            if path == documents && key == [0] {
                continue;
            }
            let below = [path.clone(), vec![key]].concat();
            let description = if element.is_any_tree() {
                paths.push(below.clone());
                let kind = std::mem::discriminant(&element);
                format!("tree {kind:?} {:?}", element.count_sum_value_or_default())
            } else {
                format!("{element:?}")
            };
            elements.insert((below, description));
        }
    }
    elements
}

/// Indexes over one grid of expiring windows that share the properties that follow, each with
/// keywords of its own, and sometimes one outside the windows. Not every one is valid.
fn random_indices(rng: &mut StdRng) -> Vec<Value> {
    let on = *["$createdAt", "$updatedAt", "$transferredAt"]
        .choose(rng)
        .expect("there are choices");
    let range = rng.gen_range(1..=3u32);
    let ttl = *[range, 1_000].choose(rng).expect("there are choices");
    let window = platform_value!({"on": on, "range": range, "step": 1, "ttl": ttl});
    let mut chain = ["group", "raw", "note", "$ownerId"];
    chain.shuffle(rng);
    let shared = rng.gen_range(1..=2);
    let listed = |properties: &[&str]| {
        Value::Array(
            properties
                .iter()
                .map(|property| platform_value!({ *property: "asc" }))
                .collect(),
        )
    };
    let mut indices: Vec<Value> = (0..rng.gen_range(2..=5))
        .map(|number| {
            let mut rest = chain[shared..].to_vec();
            rest.shuffle(rng);
            rest.truncate(rng.gen_range(0..=2));
            let properties = [&[on], &chain[..shared], &rest[..]].concat();
            let mut index = platform_value!({
                "name": format!("window{number}"),
                "properties": listed(&properties),
                "timeRange": window.clone(),
            });
            let mut set = |key: &str, value: Value| {
                index
                    .insert(key.to_string(), value)
                    .expect("the index is a map")
            };
            if rng.gen_bool(0.5) {
                set("skipIfAbsent", Value::Bool(true));
            }
            if rng.gen_bool(0.4) {
                set("countable", Value::Text("countable".to_string()));
                if rng.gen_bool(0.7) {
                    set("rangeCountable", Value::Bool(true));
                    if rng.gen_bool(0.6) {
                        set("rankedCountable", Value::Bool(true));
                    }
                }
            }
            index
        })
        .collect();
    if rng.gen_bool(0.3) {
        let other = platform_value!({"on": on, "range": 4, "step": 2, "ttl": 1_000});
        indices.push(platform_value!({
            "name": "otherGrid", "properties": listed(&[on, "group"]), "timeRange": other
        }));
    }
    if rng.gen_bool(0.3) {
        indices.push(platform_value!({"name": "plain", "properties": listed(&["group", "raw"])}));
    }
    indices
}

/// The first valid contract of a run of random ones, its indexes added one after the other while
/// they are valid beside each other. At least two share their windows.
fn random_contract(rng: &mut StdRng, platform_version: &PlatformVersion) -> DataContract {
    loop {
        let mut accepted: Vec<Value> = vec![];
        let mut contract = None;
        for index in random_indices(rng) {
            accepted.push(index);
            match contract_with(Value::Array(accepted.clone()), platform_version) {
                Ok(valid) => contract = Some(valid),
                Err(_) => {
                    accepted.pop();
                }
            }
        }
        let over_windows = accepted
            .iter()
            .filter(|index| index.get("timeRange").expect("a map").is_some());
        if over_windows.count() > 1 {
            return contract.expect("the indexes are valid");
        }
    }
}

/// Changes `document` as a replace does, and returns true, or as a transfer or purchase or a
/// price change does.
fn change_at_random(rng: &mut StdRng, document: &mut Document, time_ms: u64) -> bool {
    let kind = rng.gen_range(0..5);
    match kind {
        0 => {
            document.set_owner_id(Identifier::from([rng.gen_range(20..23); 32]));
            document.set_transferred_at(Some(time_ms));
            document.properties_mut().remove("$price");
        }
        1 => document.set("$price", Value::U64(rng.gen_range(1..100))),
        _ => {
            for name in ["group", "raw", "note"] {
                match rng.gen_range(0..5) {
                    0 | 1 => {
                        document.properties_mut().remove(name);
                    }
                    2 | 3 => {
                        document.set(name, Value::Text(format!("text{}", rng.gen_range(0..3))))
                    }
                    _ => {}
                }
            }
        }
    }
    document.set_updated_at(Some(time_ms));
    document
        .increment_revision()
        .expect("the revision increments");
    kind > 1
}

fn root_hash(
    drive: &Drive,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> [u8; 32] {
    drive
        .grove
        .root_hash(transaction, &platform_version.drive.grove_version)
        .unwrap()
        .expect("the root hash is read")
}

/// A write of a random block and the time it happens at.
enum Write {
    Create(Document),
    Change { document: Document, replaces: bool },
    Delete(Identifier),
}

/// Writes of up to three documents, over a few seconds.
fn random_writes(rng: &mut StdRng) -> (Vec<(u64, Write)>, Vec<Document>) {
    let mut time_ms = START;
    let mut documents: Vec<Document> = vec![];
    let mut writes = vec![];
    for step in 0..16u8 {
        time_ms += 1_000 * rng.gen_range(0..2);
        if documents.is_empty() || documents.len() < 3 && rng.gen_bool(0.3) {
            let mut document = post(&[]);
            document.set_id(Identifier::from([100 + step; 32]));
            document.set_created_at(Some(time_ms));
            change_at_random(rng, &mut document, time_ms);
            document.set_transferred_at(Some(time_ms));
            document.set_revision(Some(1));
            documents.push(document.clone());
            writes.push((time_ms, Write::Create(document)));
            continue;
        }
        let chosen = rng.gen_range(0..documents.len());
        if rng.gen_bool(0.15) {
            let deleted = documents.swap_remove(chosen);
            writes.push((time_ms, Write::Delete(deleted.id())));
            continue;
        }
        let replaces = change_at_random(rng, &mut documents[chosen], time_ms);
        let document = documents[chosen].clone();
        writes.push((time_ms, Write::Change { document, replaces }));
    }
    (writes, documents)
}

fn write(
    drive: &Drive,
    contract: &DataContract,
    time_ms: u64,
    write: &Write,
    platform_version: &PlatformVersion,
) -> Result<FeeResult, Error> {
    match write {
        Write::Create(document) => Ok(insert_at(
            drive,
            contract,
            document,
            time_ms,
            platform_version,
        )),
        Write::Change { document, .. } => {
            change_document(drive, contract, document, time_ms, None, platform_version)
        }
        Write::Delete(id) => Ok(delete_at(drive, contract, *id, time_ms, platform_version)),
    }
}

/// A change of a document of [`sharing_contract`], and whether protocol versions 14 and 15 fail
/// at it. They succeed at the others, and leave a tree without an entry behind.
struct Change {
    shared: &'static str,
    unique: bool,
    before: Document,
    after: Document,
    fails_apart: bool,
}

fn changes() -> Vec<(&'static str, Change)> {
    let changed = |shared, before: Document, fails_apart, change: &dyn Fn(&mut Document)| {
        let mut after = before.clone();
        after.set_revision(Some(2));
        after.set_updated_at(Some(START + 1_000));
        change(&mut after);
        Change {
            shared,
            unique: false,
            before,
            after,
            fails_apart,
        }
    };
    let with_note = || post(&[("group", "a"), ("raw", "x"), ("note", "n")]);
    let sold = |document: &mut Document| {
        document.set_owner_id(Identifier::from([21; 32]));
        document.set_transferred_at(Some(START + 1_000));
        document.properties_mut().remove("$price");
    };
    let mut priced = with_note();
    priced.set("$price", Value::U64(5));
    let entering = || {
        changed(
            "group",
            post(&[("group", "a"), ("raw", "x")]),
            true,
            &|after| {
                after.set("group", Value::Text("b".to_string()));
                after.set("note", Value::Text("n".to_string()));
            },
        )
    };
    vec![
        (
            "a replace that enters an index and moves to another group",
            entering(),
        ),
        (
            "the same beside a unique index",
            Change {
                unique: true,
                ..entering()
            },
        ),
        (
            "a replace that moves to another group",
            changed("group", with_note(), false, &|after| {
                after.set("group", Value::Text("b".to_string()))
            }),
        ),
        ("a transfer", changed("$ownerId", with_note(), false, &sold)),
        (
            "a price change",
            changed("$ownerId", with_note(), false, &|after| {
                after.set("$price", Value::U64(5))
            }),
        ),
        ("a purchase", changed("$ownerId", priced, false, &sold)),
    ]
}

#[test]
fn should_change_a_document_whose_indexes_share_a_window_as_if_created_afresh() {
    let platform_version = PlatformVersion::latest();
    for (name, change) in changes() {
        let contract = sharing_contract(change.shared, change.unique, platform_version);
        let drive = drive_with(&contract, platform_version);
        insert_at(&drive, &contract, &change.before, START, platform_version);
        let now = START + 1_000;
        change_document(
            &drive,
            &contract,
            &change.after,
            now,
            None,
            platform_version,
        )
        .unwrap_or_else(|error| panic!("{name}: {error}"));

        let afresh = drive_with(&contract, platform_version);
        insert_at(&afresh, &contract, &change.after, now, platform_version);
        assert_eq!(
            indexed(&drive, &contract, None, platform_version),
            indexed(&afresh, &contract, None, platform_version),
            "{name}"
        );
    }
}

#[test]
fn should_fail_or_leave_an_empty_tree_at_protocol_versions_14_and_15() {
    for protocol_version in [14, 15] {
        let platform_version =
            PlatformVersion::get(protocol_version).expect("the version is known");
        for (name, change) in changes() {
            let contract = sharing_contract(change.shared, change.unique, platform_version);
            let drive = drive_with(&contract, platform_version);
            insert_at(&drive, &contract, &change.before, START, platform_version);
            let root_before = root_hash(&drive, None, platform_version);
            let now = START + 1_000;
            let outcome = change_document(
                &drive,
                &contract,
                &change.after,
                now,
                None,
                platform_version,
            );
            assert_eq!(outcome.is_err(), change.fails_apart, "{name}: {outcome:?}");
            if change.fails_apart {
                assert_eq!(root_hash(&drive, None, platform_version), root_before);
                continue;
            }
            let afresh = drive_with(&contract, platform_version);
            insert_at(&afresh, &contract, &change.after, now, platform_version);
            let changed = indexed(&drive, &contract, None, platform_version);
            let created = indexed(&afresh, &contract, None, platform_version);
            assert!(changed.is_superset(&created), "{name}");
            assert!(changed.len() > created.len(), "{name}");
        }
    }
}

/// Every change leaves the indexes as if the documents were created as they are now. Where the
/// operations of each index built apart change them too, both differ in nothing but trees that
/// those leave behind without an entry, and in what removing them costs.
#[test]
fn should_change_documents_of_random_types_as_if_created_afresh() {
    let platform_version = PlatformVersion::latest();
    let apart = keeping_indexes_apart(platform_version);
    let (mut failed_apart, mut left_trees_apart, mut the_same) = (0, 0, 0);
    for seed in 0..40 {
        let mut rng = StdRng::seed_from_u64(seed);
        let contract = random_contract(&mut rng, platform_version);
        let (writes, documents) = random_writes(&mut rng);
        let drive = drive_with(&contract, platform_version);
        let mut now = START;
        for (time_ms, one) in &writes {
            now = *time_ms;
            let done_apart = match one {
                Write::Change { document, replaces } => {
                    let transaction = drive.grove.start_transaction();
                    let outcome = change_document(
                        &drive,
                        &contract,
                        document,
                        now,
                        Some(&transaction),
                        &apart,
                    );
                    if outcome.is_err() {
                        assert!(*replaces, "seed {seed}");
                        failed_apart += 1;
                    }
                    outcome.ok().map(|fee| {
                        let root = root_hash(&drive, Some(&transaction), &apart);
                        let indexed = indexed(&drive, &contract, Some(&transaction), &apart);
                        (fee, root, indexed)
                    })
                }
                _ => None,
            };
            let fee = write(&drive, &contract, now, one, platform_version)
                .unwrap_or_else(|error| panic!("seed {seed}: {error}"));
            if let Some((fee_apart, root_apart, indexed_apart)) = done_apart {
                assert_eq!(fee.storage_fee, fee_apart.storage_fee, "seed {seed}");
                if root_hash(&drive, None, platform_version) == root_apart {
                    // Looking for a remaining entry may read past one the others deleted
                    let more = fee.processing_fee.checked_sub(fee_apart.processing_fee);
                    assert!(
                        more.is_some_and(|more| more < 10_000),
                        "seed {seed}: {} after {}",
                        fee.processing_fee,
                        fee_apart.processing_fee
                    );
                    the_same += 1;
                } else {
                    let now_indexed = indexed(&drive, &contract, None, platform_version);
                    assert!(now_indexed.is_subset(&indexed_apart), "seed {seed}");
                    assert!(
                        indexed_apart
                            .difference(&now_indexed)
                            .all(|(_, element)| element.starts_with("tree")),
                        "seed {seed}"
                    );
                    assert!(fee.processing_fee > fee_apart.processing_fee, "seed {seed}");
                    left_trees_apart += 1;
                }
            }
            drive.end_block_for_expired_time_range_windows(now, None, platform_version);
        }

        let afresh = drive_with(&contract, platform_version);
        for document in &documents {
            insert_at(&afresh, &contract, document, now, platform_version);
        }
        let (changed, created) = (
            indexed(&drive, &contract, None, platform_version),
            indexed(&afresh, &contract, None, platform_version),
        );
        assert!(
            changed == created,
            "seed {seed}\nonly changed: {:?}\nonly created: {:?}",
            changed.difference(&created).collect::<Vec<_>>(),
            created.difference(&changed).collect::<Vec<_>>(),
        );
        for document in &documents {
            delete_at(&drive, &contract, document.id(), now, platform_version);
        }
        // Only the trees the contract created are left, one for each first property
        let left = indexed(&drive, &contract, None, platform_version);
        assert!(
            left.iter().all(|(path, _)| path.len() == 5),
            "seed {seed}: {left:?}"
        );
    }
    assert!(
        failed_apart > 1 && left_trees_apart > 30 && the_same > 100,
        "{failed_apart} {left_trees_apart} {the_same}"
    );
}

/// The outcomes were computed before generation 3 of the update.
#[test]
fn should_keep_what_protocol_versions_14_and_15_do_with_random_writes() {
    let outcomes = [14, 15].map(|protocol_version| {
        let platform_version =
            PlatformVersion::get(protocol_version).expect("the version is known");
        let mut outcomes = vec![];
        let mut failures = 0;
        for seed in 0..40 {
            let mut rng = StdRng::seed_from_u64(seed);
            let contract = random_contract(&mut rng, platform_version);
            let (writes, _) = random_writes(&mut rng);
            let drive = drive_with(&contract, platform_version);
            for (time_ms, one) in &writes {
                match write(&drive, &contract, *time_ms, one, platform_version) {
                    Ok(fee) => {
                        outcomes.extend(fee.storage_fee.to_be_bytes());
                        outcomes.extend(fee.processing_fee.to_be_bytes());
                    }
                    Err(_) => failures += 1,
                }
                outcomes.extend(root_hash(&drive, None, platform_version));
            }
        }
        (failures, hex::encode(hash_double(outcomes)))
    });
    assert_eq!(
        outcomes,
        [
            (
                7,
                "18244cd3a7850d7bb2d0426f285e77de2389fb935f9a08d5e7f61a1a6af61a98".to_string()
            ),
            (
                7,
                "d7be835621333a14853c6543075bdb8602bc986029f732b481bcfebc10959168".to_string()
            )
        ]
    );
}
