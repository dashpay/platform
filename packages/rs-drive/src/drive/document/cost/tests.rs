use super::*;
use crate::drive::document::expiration::paths::documents_expirations_path_vec;
use crate::drive::document::expiration::pricing::document_expiration_cleanup_fee;
use crate::drive::document::fixture_contracts::{
    leave_out_optional_indexed_values, leave_out_optional_unique_values, leave_out_skip_properties,
    small_sums, CONTRACTS,
};
use crate::drive::document::{make_document_reference, uses_current_document_history_layout};
use crate::drive::{Drive, RootTree};
use crate::fees::op::LowLevelDriveOperation;
use crate::util::grove_operations::DirectQueryType;
use crate::util::object_size_info::DocumentInfo::DocumentRefInfo;
use crate::util::object_size_info::{DocumentAndContractInfo, OwnedDocumentInfo};
use crate::util::storage_flags::StorageFlags;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use crate::util::test_helpers::setup_contract;
use dpp::block::block_info::BlockInfo;
use dpp::block::epoch::Epoch;
use dpp::data_contract::document_type::action_fees::agreement::v0::DocumentActionFeeAgreementV0;
use dpp::data_contract::document_type::random_document::CreateRandomDocument;
use dpp::data_contract::DataContractFactory;
use dpp::document::document_methods::DocumentMethodsV0;
use dpp::document::{DocumentV0Getters, DocumentV0Setters};
use dpp::fee::fee_result::FeeResult;
use dpp::platform_value::{platform_value, Identifier};
use dpp::serialization::{PlatformSerializable, Signable};
use dpp::state_transition::batch_transition::batched_transition::document_transition::{
    DocumentTransition, DocumentTransitionV0Methods,
};
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition, DocumentCreateTransition,
};
use dpp::state_transition::batch_transition::BatchTransitionV1;
use dpp::state_transition::StateTransition;
use dpp::tokens::token_payment_info::v0::TokenPaymentInfoV0;
use std::borrow::Cow;

/// The elements inserting `document` writes.
fn writes_of(
    contract: &DataContract,
    document_type: DocumentTypeRef,
    document: &Document,
) -> Vec<Write> {
    let platform_version = PlatformVersion::latest();
    let serialized = document
        .serialize(document_type, contract, platform_version)
        .expect("expected to serialize the document");
    document_writes(
        contract,
        document_type,
        document,
        &serialized,
        platform_version,
    )
    .expect("expected the writes")
}

/// Inserts `document` as a document create does: owned by its owner, in
/// one epoch.
fn insert(
    drive: &Drive,
    contract: &DataContract,
    document_type: DocumentTypeRef,
    document: &Document,
) -> Result<FeeResult, Error> {
    insert_at(drive, contract, document_type, document, 0)
}

/// [`insert`] in a block at `time_ms`.
fn insert_at(
    drive: &Drive,
    contract: &DataContract,
    document_type: DocumentTypeRef,
    document: &Document,
    time_ms: u64,
) -> Result<FeeResult, Error> {
    insert_at_version(
        drive,
        contract,
        document_type,
        document,
        time_ms,
        PlatformVersion::latest(),
    )
}

fn insert_at_version(
    drive: &Drive,
    contract: &DataContract,
    document_type: DocumentTypeRef,
    document: &Document,
    time_ms: u64,
    platform_version: &PlatformVersion,
) -> Result<FeeResult, Error> {
    let flags = StorageFlags::new_single_epoch(0, Some(document.owner_id().to_buffer()));
    drive.add_document_for_contract(
        DocumentAndContractInfo {
            owned_document_info: OwnedDocumentInfo {
                document_info: DocumentRefInfo((document, Some(Cow::Owned(flags)))),
                owner_id: None,
            },
            contract,
            document_type,
        },
        false,
        BlockInfo::default_with_time(time_ms),
        true,
        None,
        platform_version,
    )
}

/// The element at `path` and `key` below the document type tree, if any.
fn element(
    drive: &Drive,
    contract: &DataContract,
    type_name: &str,
    path: &[Vec<u8>],
    key: &[u8],
) -> Option<grovedb::Element> {
    let path: Vec<Vec<u8>> = [
        vec![
            vec![RootTree::DataContractDocuments as u8],
            contract.id().to_vec(),
            vec![1],
            type_name.as_bytes().to_vec(),
        ],
        path.to_vec(),
    ]
    .concat();
    match drive.grove_get_raw(
        path.as_slice().into(),
        key,
        DirectQueryType::StatefulDirectQuery,
        None,
        &mut vec![],
        &PlatformVersion::latest().drive,
    ) {
        Ok(element) => element,
        // A tree above it is missing too.
        Err(Error::GroveDB(error))
            if matches!(
                *error,
                grovedb::Error::PathNotFound(_)
                    | grovedb::Error::PathParentLayerNotFound(_)
                    | grovedb::Error::PathKeyNotFound(_)
            ) =>
        {
            None
        }
        Err(error) => panic!("expected to read: {error}"),
    }
}

/// Whether the element `write` names exists already.
fn exists(drive: &Drive, contract: &DataContract, type_name: &str, write: &Write) -> bool {
    if write.expiration {
        let path = [documents_expirations_path_vec(), write.path.clone()].concat();
        return drive
            .grove_get_raw(
                path.as_slice().into(),
                &write.key,
                DirectQueryType::StatefulDirectQuery,
                None,
                &mut vec![],
                &PlatformVersion::latest().drive,
            )
            .map(|element| element.is_some())
            .unwrap_or(false);
    }
    let type_name = write.referring_type.as_deref().unwrap_or(type_name);
    element(drive, contract, type_name, &write.path, &write.key).is_some()
}

/// The bytes a ranked entry's row adds: all of it for a new entry; for an
/// entry already stored, only what the row grew by (GroveDB bills a moved
/// row's bytes, up to the old row's size, as replaced).
fn row_bytes(
    write: &Write,
    before: Option<(u64, i64)>,
    after: (u64, i64),
    platform_version: &PlatformVersion,
) -> u64 {
    let row = write.ranking.as_ref().expect("a ranking row");
    let bytes = |(count, sum): (u64, i64)| {
        let (key, priced) = writes::ranking_row(
            row.axis,
            &row.entry_key,
            count,
            sum,
            row.ranked_tree_keeps_big_sums,
            platform_version,
        )
        .expect("expected the row");
        u64::from(new_element_bytes(
            key.len() as u32,
            priced,
            NodeKind::of_tree(write.parent),
        ))
    };
    match before {
        None => bytes(after),
        Some(before) => bytes(after).saturating_sub(bytes(before)),
    }
}

fn apply(drive: &Drive, index: usize, path: &str) -> DataContract {
    setup_contract(
        drive,
        path,
        Some([index as u8 + 1; 32]),
        None,
        None::<fn(&mut DataContract)>,
        None,
        Some(PlatformVersion::latest()),
    )
}

#[test]
fn should_price_what_drive_charges() {
    let platform_version = PlatformVersion::latest();
    let credits_per_byte = platform_version
        .fee_version
        .storage
        .storage_disk_usage_credit_per_byte;
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let mut mismatches = Vec::new();
    let mut inserts = 0;
    let mut values_already_stored = 0;

    for (index, path) in CONTRACTS.into_iter().enumerate() {
        let contract = apply(&drive, index, path);
        for (name, document_type) in contract.document_types() {
            let document_type = document_type.as_ref();
            for seed in 1..=11u64 {
                let mut document = document_type
                    .random_document(Some(seed), platform_version)
                    .expect("expected a random document");
                // Seed 11 is the document of middle sizes the SDK prices.
                if seed == 11 {
                    document = sized_document(
                        &contract,
                        document_type,
                        &Default::default(),
                        platform_version,
                    )
                    .expect("expected a sized document")
                    .0;
                    if document_type.indexes().values().any(|index| index.unique) {
                        document.set_id([0xab; 32].into());
                    }
                }
                small_sums(&mut document, document_type, seed);
                if seed <= 2 {
                    leave_out_optional_unique_values(&mut document, document_type);
                }
                // Seeds 3 and 4 leave out every skip property, so the
                // `skipIfAbsent` indexes skip them.
                if (3..=4).contains(&seed) {
                    leave_out_skip_properties(&mut document, document_type);
                }
                // Seeds 5 and 6 leave out the optional indexed properties,
                // all or every other one, so sibling branches meet missing
                // values beside present ones.
                if (5..=6).contains(&seed) {
                    leave_out_optional_indexed_values(&mut document, document_type, seed == 6);
                }
                // Seed 10 repeats the values of seed 9 under a new id, where
                // no unique index forbids it.
                if seed == 10 {
                    if document_type.indexes().values().any(|index| index.unique) {
                        continue;
                    }
                    let mut previous = document_type
                        .random_document(Some(9), platform_version)
                        .expect("expected a random document");
                    small_sums(&mut previous, document_type, 9);
                    previous.set_id(document.id());
                    previous.set_owner_id(document.owner_id());
                    document = previous;
                }

                let writes = writes_of(&contract, document_type, &document);
                let mut expected_bytes = 0u64;
                let entry_of = |write: &Write| {
                    let row = write.ranking.as_ref()?;
                    let type_name = write.referring_type.as_deref().unwrap_or(name);
                    element(
                        &drive,
                        &contract,
                        type_name,
                        &row.entry_path,
                        &row.entry_key,
                    )
                    .map(|entry| entry.count_sum_value_or_default())
                };
                let entries_before: Vec<Option<(u64, i64)>> =
                    writes.iter().map(&entry_of).collect();
                for write in writes.iter().filter(|write| write.ranking.is_none()) {
                    let present = write.if_absent && exists(&drive, &contract, name, write);
                    values_already_stored += usize::from(present);
                    if !present && !write.ephemeral {
                        expected_bytes += u64::from(new_element_bytes(
                            write.key.len() as u32,
                            write.element,
                            NodeKind::of_tree(write.parent),
                        ));
                    }
                }
                let fee = match insert(&drive, &contract, document_type, &document) {
                    Ok(fee) => fee,
                    // An indexOnly entry keyed by the repeated values collides.
                    Err(_) if seed == 10 && document_type.index_only() => continue,
                    Err(error) => panic!("{path} {name} seed {seed}: {error}"),
                };
                inserts += 1;
                // A ranked tree's rows carry the entry's aggregate after the
                // insert.
                for (write, before) in writes.iter().zip(&entries_before) {
                    // Rows under a ttl window are priced as processing.
                    if write.ranking.is_none() || write.ephemeral {
                        continue;
                    }
                    let after = entry_of(write).expect("expected the ranked entry");
                    expected_bytes += row_bytes(write, *before, after, platform_version);
                }
                if fee.storage_fee != expected_bytes * credits_per_byte {
                    mismatches.push(format!(
                        "{path} {name} seed {seed}: Drive charged {} bytes, the model says {}",
                        fee.storage_fee / credits_per_byte,
                        expected_bytes
                    ));
                }
            }
        }
    }

    assert!(
        mismatches.is_empty(),
        "the model disagrees with Drive:\n{}",
        mismatches.join("\n")
    );
    assert!(inserts > 100, "only {inserts} inserts ran");
    assert!(
        values_already_stored > 0,
        "no insert found a value already stored"
    );
}

#[test]
fn should_include_the_retained_history_root_when_estimating_processing_paths() {
    let version = PlatformVersion::latest();
    let contract = contract_with(platform_value!({ "note": {
        "type": "object", "documentsKeepHistory": true, "canBeDeleted": false,
        "properties": {
            "tag": { "type": "string", "maxLength": 20, "position": 0 },
            "code": { "type": "string", "maxLength": 20, "position": 1 },
            "text": { "type": "string", "maxLength": 60, "position": 2 }
        },
        "indices": [
            { "name": "byTag", "properties": [{ "tag": "asc" }] },
            { "name": "byCode", "properties": [{ "code": "asc" }] }
        ],
        "required": ["tag", "code", "text"], "additionalProperties": false
    }}));
    let note = contract.document_type_for_name("note").unwrap();
    let document = note_document(&contract);
    let writes = writes_of(&contract, note, &document);
    let assumptions = CostAssumptions::new(version);
    let parts = processing_costs(
        &contract,
        note,
        &writes,
        &vec![false; writes.len()],
        Scenarios::default(),
        0,
        0,
        RuleListFee {
            credits: 0,
            exact: true,
        },
        &assumptions,
        version,
    )
    .unwrap();
    let processing = parts.iter().find(|part| part.code == "writes").unwrap();
    // Primary storage, retained history and the two index roots make four
    // entries: the additional root crosses a balanced-tree height boundary.
    assert_eq!(
        processing.credits.new_values,
        write_processing(&writes, &[], 4, &assumptions, version)
    );
}

#[test]
fn should_estimate_the_processing_of_the_writes_within_a_factor_of_two() {
    let platform_version = PlatformVersion::latest();
    let mut ratios = Vec::new();
    for index in [0usize, 3, 4, 7, 9, 15, 22] {
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let contract = apply(&drive, index, CONTRACTS[index]);
        for (name, document_type) in contract.document_types() {
            let document_type = document_type.as_ref();
            let type_entries = u64::from(!document_type.index_only())
                + u64::from(
                    document_type.documents_keep_history()
                        && uses_current_document_history_layout(platform_version)
                            .expect("supported history layout"),
                )
                + document_type.index_structure().sub_levels().len() as u64;
            for seed in 0..=100u64 {
                let mut document = document_type
                    .random_document(Some(seed), platform_version)
                    .expect("expected a random document");
                small_sums(&mut document, document_type, seed);
                let writes = writes_of(&contract, document_type, &document);
                let written: Vec<bool> = writes
                    .iter()
                    .map(|write| !write.if_absent || !exists(&drive, &contract, name, write))
                    .collect();
                let known = processed_writes(&writes, &written);
                let mut assumptions = CostAssumptions::new(platform_version);
                assumptions.existing_documents = seed;
                let estimate = write_processing(
                    &writes,
                    &known,
                    type_entries,
                    &assumptions,
                    platform_version,
                );
                let fee =
                    insert(&drive, &contract, document_type, &document).unwrap_or_else(|error| {
                        panic!("{} {name} seed {seed}: {error}", CONTRACTS[index])
                    });
                if [1, 10, 100].contains(&seed) {
                    ratios.push((
                        format!("{} {name} after {seed} documents", CONTRACTS[index]),
                        estimate as f64 / fee.processing_fee as f64,
                    ));
                }
            }
        }
    }
    assert!(ratios.len() > 30, "only {} checkpoints", ratios.len());
    let outside: Vec<String> = ratios
        .iter()
        .filter(|(_, ratio)| !(0.5..=2.0).contains(ratio))
        .map(|(at, ratio)| format!("{at}: estimate / Drive = {ratio:.2}"))
        .collect();
    assert!(
        outside.is_empty(),
        "the processing estimate strays from Drive:\n{}",
        outside.join("\n")
    );
}

fn contract_with(schemas: Value) -> DataContract {
    DataContractFactory::new(PlatformVersion::latest().protocol_version)
        .expect("factory")
        .create_with_value_config(Identifier::from([7; 32]), 0, schemas, None, None)
        .expect("contract")
        .data_contract_owned()
}

fn note_schema() -> Value {
    platform_value!({
        "type": "object",
        "documentsMutable": true,
        "canBeDeleted": true,
        "properties": {
            "tag": { "type": "string", "maxLength": 20, "position": 0 },
            "code": { "type": "string", "maxLength": 20, "position": 1 },
            "text": { "type": "string", "maxLength": 60, "position": 2 },
        },
        "indices": [
            { "name": "byTag", "properties": [{ "tag": "asc" }] },
            { "name": "byTagText", "properties": [{ "tag": "asc" }, { "text": "asc" }] },
            { "name": "byCode", "properties": [{ "code": "asc" }], "unique": true },
        ],
        "required": ["tag", "code", "text"],
        "additionalProperties": false,
    })
}

fn note_document(contract: &DataContract) -> Document {
    let document_type = contract.document_type_for_name("note").expect("note");
    let mut document = document_type
        .random_document(Some(1), PlatformVersion::latest())
        .expect("expected a random document");
    document.set("tag", Value::Text("travel".to_string()));
    document.set("code", Value::Text("n-1".to_string()));
    document.set("text", Value::Text("a note about a trip".to_string()));
    document
}

#[test]
fn should_price_transient_fields_in_archive_without_storing_them() {
    let platform_version = PlatformVersion::latest();
    let contract = contract_with(platform_value!({
        "note": {
            "type": "object",
            "properties": {
                "text": { "type": "string", "maxLength": 60, "position": 0 },
                "hint": { "type": "string", "maxLength": 60, "position": 1 }
            },
            "transient": ["hint"],
            "required": ["text", "hint"],
            "additionalProperties": false
        }
    }));
    let note = contract.document_type_for_name("note").expect("note");
    let assumptions = CostAssumptions::new(platform_version);
    let quote = |length| {
        document_type_create_cost_with_archive(
            &contract,
            note,
            &BTreeMap::from([(
                "hint".to_string(),
                FieldChoice {
                    length: Some(length),
                    ..Default::default()
                },
            )]),
            &assumptions,
            platform_version,
        )
        .expect("document create quote")
    };
    let short = quote(10);
    let long = quote(20);
    assert_eq!(long.cost.document_bytes, short.cost.document_bytes);
    assert_eq!(long.cost.storage_bytes, short.cost.storage_bytes);
    assert_eq!(
        long.archive_credits.expect("long archive quote"),
        short.archive_credits.expect("short archive quote") + 10 * 6_750
    );
}

/// A create pays for the list elements the rules of its type look through from protocol
/// version 16: two quotes of a document holding the same two lists the other way round
/// store the same bytes and differ by the elements of the list its rule looks in, once for
/// each `contains` of the rule.
#[test]
fn should_price_the_lists_the_rules_look_through_from_protocol_version_16() {
    let labels = |position: u32| {
        platform_value!({
            "type": "array",
            "maxItems": 64,
            "items": { "type": "string", "maxLength": 4 },
            "position": position
        })
    };
    let contract = contract_with(platform_value!({
        "note": {
            "type": "object",
            "properties": { "ruled": labels(0), "free": labels(1) },
            "propertyConstraints": {
                "plain": {
                    "not": {
                        "anyOf": [
                            { "contains": ["ruled", { "const": "used" }] },
                            { "contains": ["ruled", { "const": "aged" }] }
                        ]
                    }
                }
            },
            "required": ["ruled", "free"],
            "additionalProperties": false
        }
    }));
    let note = contract.document_type_for_name("note").expect("note");
    let quote = |ruled, free, platform_version| {
        let choice = |length| FieldChoice {
            length: Some(length),
            ..Default::default()
        };
        document_type_create_cost(
            &contract,
            note,
            &BTreeMap::from([
                ("ruled".to_string(), choice(ruled)),
                ("free".to_string(), choice(free)),
            ]),
            &CostAssumptions::new(platform_version),
            platform_version,
        )
        .expect("document create quote")
    };
    let lists = |cost: &DocumentCreateCost| {
        cost.processing
            .iter()
            .find(|part| part.code == "ruleLists")
            .cloned()
    };
    let latest = PlatformVersion::latest();
    let long = quote(60, 3, latest);
    let short = quote(3, 60, latest);
    assert_eq!(long.document_bytes, short.document_bytes);
    assert_eq!(long.storage_bytes, short.storage_bytes);
    let long_lists = lists(&long).expect("the lists of the long quote");
    let short_lists = lists(&short).expect("the lists of the short quote");
    assert!(long_lists.exact);
    assert_eq!(long_lists.credits.new_values, 2 * 60 * 100);
    assert_eq!(short_lists.credits.new_values, 2 * 3 * 100);

    // A document whose rules look through no element pays nothing for them
    assert_eq!(lists(&quote(0, 3, latest)), None);
    let version_15 = PlatformVersion::get(15).expect("protocol version 15");
    assert_eq!(lists(&quote(60, 3, version_15)), None);
}

/// The estimate counts the document's own lists for every rule that may judge a create: one
/// that also reads a referenced document, whose own list is not counted, and the `when` of a
/// permission rule granting a create, not of one granting another action. A part that leaves
/// a list out, or counts a condition a create may not be judged by, is not exact, and one is
/// there also when the only list looked through is left out. None at protocol version 15.
#[test]
fn should_price_the_lists_of_referencing_rules_and_permission_conditions() {
    let labels = |position: u32| {
        platform_value!({
            "type": "array",
            "maxItems": 64,
            "items": { "type": "string", "maxLength": 4 },
            "position": position
        })
    };
    let reference = platform_value!({
        "type": "array",
        "byteArray": true,
        "minItems": 32,
        "maxItems": 32,
        "contentMediaType": "application/x.dash.dpp.identifier",
        "refersTo": { "type": "permanentDocument", "documentType": "topic" },
        "position": 1
    });
    let contract = contract_with(platform_value!({
        "topic": {
            "type": "object",
            "canBeDeleted": false,
            "documentsMutable": false,
            "properties": {
                "open": { "type": "boolean", "position": 0 },
                "banned": labels(1)
            },
            "required": ["open", "banned"],
            "additionalProperties": false
        },
        // Looks through its own list beside a value of the topic
        "reply": {
            "type": "object",
            "properties": { "ruled": labels(0), "topicId": reference.clone() },
            "propertyConstraints": {
                "openOrPlain": {
                    "anyOf": [
                        { "equal": [{ "referenced": ["topicId", "open"] }, 1] },
                        { "not": { "contains": ["ruled", { "const": "used" }] } }
                    ]
                }
            },
            "required": ["ruled", "topicId"],
            "additionalProperties": false
        },
        // Looks through its own list and the topic's
        "report": {
            "type": "object",
            "properties": { "ruled": labels(0), "topicId": reference.clone() },
            "propertyConstraints": {
                "plain": {
                    "not": {
                        "anyOf": [
                            { "contains": ["ruled", { "const": "used" }] },
                            { "contains": [
                                { "referenced": ["topicId", "banned"] },
                                { "const": "used" }
                            ] }
                        ]
                    }
                }
            },
            "required": ["ruled", "topicId"],
            "additionalProperties": false
        },
        // Looks through the topic's list alone
        "remark": {
            "type": "object",
            "properties": { "ruled": labels(0), "topicId": reference.clone() },
            "propertyConstraints": {
                "allowed": {
                    "not": {
                        "contains": [{ "referenced": ["topicId", "banned"] }, { "const": "used" }]
                    }
                }
            },
            "required": ["ruled", "topicId"],
            "additionalProperties": false
        },
        "pass": {
            "type": "object",
            "canBeDeleted": true,
            "properties": { "ruled": labels(0) },
            "permissions": {
                "anyoneCreates": {
                    "roles": "$authenticated",
                    "actions": ["create"],
                    "fields": ["*"],
                    "when": { "not": { "contains": ["ruled", { "const": "used" }] } }
                },
                "contractOwnerDeletes": {
                    "roles": "$contractOwner",
                    "actions": ["delete"],
                    "when": { "not": { "contains": ["ruled", { "const": "pins" }] } }
                }
            },
            "required": ["ruled"],
            "additionalProperties": false
        }
    }));
    let latest = PlatformVersion::latest();
    let lists = |name: &str, length: u32, platform_version: &PlatformVersion| {
        document_type_create_cost(
            &contract,
            contract.document_type_for_name(name).expect("the type"),
            &BTreeMap::from([(
                "ruled".to_string(),
                FieldChoice {
                    length: Some(length),
                    ..Default::default()
                },
            )]),
            &CostAssumptions::new(platform_version),
            platform_version,
        )
        .expect("document create quote")
        .processing
        .into_iter()
        .find(|part| part.code == "ruleLists")
        .map(|part| (part.credits.new_values, part.exact))
    };
    assert_eq!(lists("reply", 60, latest), Some((60 * 100, true)));
    assert_eq!(lists("report", 60, latest), Some((60 * 100, false)));
    assert_eq!(lists("remark", 60, latest), Some((0, false)));
    assert_eq!(lists("pass", 60, latest), Some((60 * 100, false)));
    // Nothing to look through, whoever signs
    assert_eq!(lists("pass", 0, latest), None);

    let version_15 = PlatformVersion::get(15).expect("protocol version 15");
    for name in ["reply", "report", "remark"] {
        assert_eq!(lists(name, 60, version_15), None, "{name}");
    }
}

/// A create pays for matching its texts against patterns from protocol version 16, whether
/// the text is stored or transient: two quotes that store the same bytes differ by the bytes
/// matched, and a fee increase raises that part with the rest.
#[test]
fn should_price_matching_texts_against_patterns_from_protocol_version_16() {
    let contract = contract_with(platform_value!({
        "note": {
            "type": "object",
            "properties": {
                "text": { "type": "string", "maxLength": 60, "position": 0 },
                "hint": {
                    "type": "string", "pattern": "^[a-z]*$", "maxLength": 60, "position": 1
                }
            },
            "transient": ["hint"],
            "required": ["text", "hint"],
            "additionalProperties": false
        }
    }));
    let note = contract.document_type_for_name("note").expect("note");
    let quote = |length, user_fee_increase, platform_version| {
        let mut assumptions = CostAssumptions::new(platform_version);
        assumptions.user_fee_increase = user_fee_increase;
        document_type_create_cost_with_archive(
            &contract,
            note,
            &BTreeMap::from([(
                "hint".to_string(),
                FieldChoice {
                    length: Some(length),
                    ..Default::default()
                },
            )]),
            &assumptions,
            platform_version,
        )
        .expect("document create quote")
        .cost
    };
    let matching = |cost: &DocumentCreateCost| {
        cost.processing
            .iter()
            .find(|part| part.code == "patternMatching")
            .cloned()
    };
    let latest = PlatformVersion::latest();
    let version_15 = PlatformVersion::get(15).expect("protocol version 15");
    assert_eq!(matching(&quote(10, 0, version_15)), None);

    // The estimate without the archive fee samples the transient text too
    let choices = BTreeMap::from([(
        "hint".to_string(),
        FieldChoice {
            length: Some(10),
            ..Default::default()
        },
    )]);
    let without_archive = document_type_create_cost(
        &contract,
        note,
        &choices,
        &CostAssumptions::new(latest),
        latest,
    )
    .expect("document create quote");
    assert_eq!(
        matching(&without_archive).expect("the matching").credits,
        Scenarios {
            new_values: 11 * 132,
            known_values: 11 * 132,
        }
    );
    // It lists the fields that are stored
    let paths: Vec<_> = without_archive.fields.iter().map(|f| &f.path).collect();
    assert_eq!(paths, vec!["text"]);

    // 3 steps and a class: 100 + 4 * 8 credits a byte, the end of the text counted as one
    let short = quote(10, 0, latest);
    let long = quote(20, 0, latest);
    assert_eq!(short.storage_bytes, long.storage_bytes);
    let part = matching(&short).expect("the matching");
    assert!(part.exact);
    assert_eq!(part.credits.new_values, 11 * 132);
    assert_eq!(part.credits.known_values, 11 * 132);
    assert_eq!(
        matching(&long).expect("the matching").credits.new_values,
        21 * 132
    );

    let doubled = quote(10, 100, latest);
    let increase = doubled
        .processing
        .iter()
        .find(|part| part.code == "feeIncrease")
        .expect("the fee increase");
    assert_eq!(
        increase.credits.new_values,
        short.processing_credits().new_values
    );
}

/// A create carries what a `generatedFrom` text is generated to, so that is what both
/// estimates price, store and report, not a text of the property's own middle size.
#[test]
fn should_price_a_generated_text_as_what_it_is_generated_to() {
    let platform_version = PlatformVersion::latest();
    let contract = contract_with(platform_value!({
        "note": {
            "type": "object",
            "properties": {
                "label": { "type": "string", "maxLength": 60, "position": 0 },
                "lowerLabel": {
                    "type": "string",
                    "pattern": "^[a-z]*$",
                    "maxLength": 60,
                    "generatedFrom": {
                        "function": "sys.stringTransformations.lowercase",
                        "params": ["label"]
                    },
                    "position": 1
                }
            },
            "required": ["label", "lowerLabel"],
            "additionalProperties": false
        }
    }));
    let note = contract.document_type_for_name("note").expect("note");
    let assumptions = CostAssumptions::new(platform_version);
    for length in [7, 41] {
        let choice = |length| FieldChoice {
            length: Some(length),
            ..Default::default()
        };
        // A length named for the generated text itself changes nothing
        let choices = BTreeMap::from([
            ("label".to_string(), choice(length)),
            ("lowerLabel".to_string(), choice(3)),
        ]);
        let with_archive = document_type_create_cost_with_archive(
            &contract,
            note,
            &choices,
            &assumptions,
            platform_version,
        )
        .expect("document create quote")
        .cost;
        let without =
            document_type_create_cost(&contract, note, &choices, &assumptions, platform_version)
                .expect("document create quote");
        for cost in [with_archive, without] {
            let matching = cost
                .processing
                .iter()
                .find(|part| part.code == "patternMatching")
                .expect("the matching");
            assert_eq!(matching.credits.new_values, u64::from(length + 1) * 132);
            let generated = cost
                .fields
                .iter()
                .find(|field| field.path == "lowerLabel")
                .expect("the generated field");
            assert_eq!(generated.length, Some(length));
        }
    }
}

/// The platform stores a token's decimals beside every token id a document holds, so an
/// estimate prices them exactly where the document holds the id, whatever was asked for the
/// generated field itself.
#[test]
fn should_price_a_state_generated_value_where_its_parameter_is_present() {
    let platform_version = PlatformVersion::latest();
    let contract = contract_with(platform_value!({
        "price": {
            "type": "object",
            "properties": {
                "tokenId": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "position": 0
                },
                "decimals": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": 255,
                    "generatedFrom": {
                        "function": "sys.tokens.decimals",
                        "params": ["tokenId"]
                    },
                    "position": 1
                }
            },
            "additionalProperties": false
        }
    }));
    let price = contract.document_type_for_name("price").expect("price");
    let sized = |token_id, decimals| {
        let choice = |present| FieldChoice {
            present: Some(present),
            ..Default::default()
        };
        let choices = BTreeMap::from([
            ("tokenId".to_string(), choice(token_id)),
            ("decimals".to_string(), choice(decimals)),
        ]);
        let (document, fields) =
            sized_document(&contract, price, &choices, platform_version).expect("sized document");
        let listed = fields
            .iter()
            .find(|field| field.path == "decimals")
            .expect("the generated field")
            .present;
        (document.properties().contains_key("decimals"), listed)
    };
    for decimals in [false, true] {
        assert_eq!(sized(true, decimals), (true, true));
        assert_eq!(sized(false, decimals), (false, false));
    }
}

#[test]
fn should_refuse_an_archive_quote_for_an_unmodeled_default_batch_version() {
    let contract = contract_with(platform_value!({ "note": note_schema() }));
    let note = contract.document_type_for_name("note").expect("note");
    let mut platform_version = PlatformVersion::latest().clone();
    platform_version
        .dpp
        .state_transition_serialization_versions
        .batch_state_transition
        .default_current_version = 0;

    let result = document_type_create_cost_with_archive(
        &contract,
        note,
        &BTreeMap::new(),
        &CostAssumptions::new(&platform_version),
        &platform_version,
    );
    assert!(matches!(
        result,
        Err(Error::Drive(DriveError::UnknownVersionMismatch {
            received: 0,
            ..
        }))
    ));
}

#[test]
fn should_include_signed_batch_archive_cost_in_the_document_create_total() {
    let contract = contract_with(platform_value!({ "note": note_schema() }));
    let note = contract.document_type_for_name("note").expect("note");
    let quote_archive = |key_type, platform_version| {
        let mut assumptions = CostAssumptions::new(platform_version);
        assumptions.signature_key_type = key_type;
        let quote = document_type_create_cost_with_archive(
            &contract,
            note,
            &BTreeMap::new(),
            &assumptions,
            platform_version,
        )
        .expect("document create quote");
        let total = quote.total_credits();
        let subtotal = quote.cost.total_credits();
        let new_values = total.new_values - subtotal.new_values;
        let known_values = total.known_values - subtotal.known_values;
        assert_eq!(new_values, known_values);
        assert_eq!(quote.archive_credits, Some(new_values));
        new_values
    };

    let version_15 = PlatformVersion::get(15).expect("protocol version 15");
    assert_eq!(quote_archive(KeyType::ECDSA_SECP256K1, version_15), 0);

    let latest = PlatformVersion::latest();
    let (document, _) =
        sized_document(&contract, note, &BTreeMap::new(), latest).expect("sized document");
    let create = DocumentCreateTransition::from_document(
        document.clone(),
        note,
        [0; 32],
        None,
        1,
        latest,
        None,
        None,
    )
    .expect("document create transition");
    for (key_type, signature_bytes) in [
        (KeyType::ECDSA_SECP256K1, 65),
        (KeyType::ML_DSA_65, 3309),
        (KeyType::ML_DSA_65_HASH256, 3309 + 1952),
        (KeyType::ML_DSA_65_ECDSA_P384_HASH256, 3405 + 2001),
        (KeyType::SLH_DSA_SHA2_128S, 7856),
    ] {
        let signed: StateTransition = BatchTransitionV1 {
            owner_id: document.owner_id(),
            transitions: vec![BatchedTransition::Document(create.clone().into())],
            signature: vec![1; signature_bytes].into(),
            ..Default::default()
        }
        .into();
        let bytes = signed.serialize_to_bytes().expect("signed legacy batch");
        assert_eq!(quote_archive(key_type, latest), bytes.len() as u64 * 6_750);
    }
}

/// From protocol version 16 the node charges an identity signature for hashing the signable
/// bytes it is checked over: a double SHA-256 of their whole 64-byte blocks. The estimate
/// prices it exactly, from the batch it builds, and a fee increase raises it with the rest of
/// the processing. Protocol version 15 charges no such hash.
#[test]
fn should_price_the_hash_of_the_signed_bytes_from_protocol_version_16() {
    let contract = contract_with(platform_value!({ "note": note_schema() }));
    let note = contract.document_type_for_name("note").expect("note");
    let quote = |user_fee_increase, platform_version| {
        let mut assumptions = CostAssumptions::new(platform_version);
        assumptions.user_fee_increase = user_fee_increase;
        document_type_create_cost_with_archive(
            &contract,
            note,
            &BTreeMap::new(),
            &assumptions,
            platform_version,
        )
        .expect("document create quote")
        .cost
    };
    let hash_part = |cost: &DocumentCreateCost| {
        cost.processing
            .iter()
            .find(|part| part.code == "signedBytesHash")
            .cloned()
    };

    let version_15 = PlatformVersion::get(15).expect("protocol version 15");
    assert_eq!(hash_part(&quote(0, version_15)), None);

    let latest = PlatformVersion::latest();
    let (document, _) =
        sized_document(&contract, note, &BTreeMap::new(), latest).expect("sized document");
    let create = DocumentCreateTransition::from_document(
        document.clone(),
        note,
        [0; 32],
        None,
        1,
        latest,
        None,
        None,
    )
    .expect("document create transition");
    let signable_len = StateTransition::from(BatchTransitionV1 {
        owner_id: document.owner_id(),
        transitions: vec![BatchedTransition::Document(create.into())],
        ..Default::default()
    })
    .signable_bytes()
    .expect("signable bytes")
    .len() as u64;
    let hashing = &latest.fee_version.hashing;
    let expected = hashing.single_sha256_base + hashing.sha256_per_block * (signable_len / 64);
    assert!(signable_len >= 64);

    let plain = quote(0, latest);
    let part = hash_part(&plain).expect("the hash of the signed bytes");
    assert!(part.exact);
    assert_eq!(part.credits.new_values, expected);
    assert_eq!(part.credits.known_values, expected);

    // A 100% fee increase adds the same again, in the fee increase part.
    let doubled = quote(100, latest);
    assert_eq!(hash_part(&doubled), Some(part));
    let increase = |cost: &DocumentCreateCost| {
        cost.processing
            .iter()
            .find(|part| part.code == "feeIncrease")
            .expect("the fee increase")
            .credits
            .new_values
    };
    assert_eq!(increase(&doubled), plain.processing_credits().new_values);
}

#[test]
fn should_price_required_token_payment_and_action_fee_agreement_bytes() {
    let platform_version = PlatformVersion::latest();
    let token_contract_id = [8u8; 32];
    let mut schema = note_schema();
    schema
        .insert(
            "tokenCost".to_string(),
            platform_value!({
                "create": { "contractId": token_contract_id.to_vec(), "tokenPosition": 2, "amount": 10 }
            }),
        )
        .expect("token cost");
    schema
        .insert(
            "actionFees".to_string(),
            platform_value!({ "pricing": "fixed", "create": { "owner": 1000u64, "moderators": 500u64 } }),
        )
        .expect("action fees");
    let contract = contract_with(platform_value!({ "note": schema }));
    let note = contract.document_type_for_name("note").expect("note");
    let choices = BTreeMap::new();
    let quote = document_type_create_cost_with_archive(
        &contract,
        note,
        &choices,
        &CostAssumptions::new(platform_version),
        platform_version,
    )
    .expect("document create quote");
    let (document, _) =
        sized_document(&contract, note, &choices, platform_version).expect("sized document");

    let mut create: DocumentTransition = DocumentCreateTransition::from_document(
        document.clone(),
        note,
        [0; 32],
        Some(
            TokenPaymentInfoV0 {
                payment_token_contract_id: Some(token_contract_id.into()),
                token_contract_position: 2,
                ..Default::default()
            }
            .into(),
        ),
        1,
        platform_version,
        None,
        None,
    )
    .expect("document create transition")
    .into();
    create
        .base_mut()
        .try_set_action_fee_agreement(
            DocumentActionFeeAgreementV0 {
                owner: 1000,
                moderators: 500,
                fee_multiplier: None,
            }
            .into(),
        )
        .expect("action fee agreement");
    let signed: StateTransition = BatchTransitionV1 {
        owner_id: document.owner_id(),
        transitions: vec![BatchedTransition::Document(create)],
        signature: vec![1; 65].into(),
        ..Default::default()
    }
    .into();
    let bytes = signed.serialize_to_bytes().expect("signed legacy batch");
    assert_eq!(quote.archive_credits, Some(bytes.len() as u64 * 6_750));
}

/// A key type that does not exist at the version priced signs nothing there, so its signature
/// is not quoted: an ECDSA_P384 key at protocol version 15 is refused, and priced at 16.
#[test]
fn should_refuse_a_signing_key_type_that_does_not_exist_at_the_version_priced() {
    let contract = contract_with(platform_value!({ "note": note_schema() }));
    let note = contract.document_type_for_name("note").expect("note");
    let document = note_document(&contract);
    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    let latest = PlatformVersion::latest();

    let mut assumptions = CostAssumptions::new(version_15);
    assumptions.signature_key_type = KeyType::ECDSA_P384;
    assert!(matches!(
        document_create_cost(&contract, note, &document, &assumptions, version_15),
        Err(Error::Drive(DriveError::InvalidInput(message))) if message.contains("ECDSA_P384")
    ));

    let mut assumptions = CostAssumptions::new(latest);
    assumptions.signature_key_type = KeyType::ECDSA_P384;
    document_create_cost(&contract, note, &document, &assumptions, latest)
        .expect("an ECDSA_P384 signature is priced from protocol version 16");

    // An ML_DSA_44 key exists from the same version, and its signature is priced below an
    // ML_DSA_65 key's, by the difference of their two entries of the signature fee table.
    let mut assumptions = CostAssumptions::new(version_15);
    assumptions.signature_key_type = KeyType::ML_DSA_44;
    assert!(matches!(
        document_create_cost(&contract, note, &document, &assumptions, version_15),
        Err(Error::Drive(DriveError::InvalidInput(message))) if message.contains("ML_DSA_44")
    ));
    let signature_part = |key_type: KeyType| {
        let mut assumptions = CostAssumptions::new(latest);
        assumptions.signature_key_type = key_type;
        let cost = document_create_cost(&contract, note, &document, &assumptions, latest)
            .unwrap_or_else(|error| panic!("a {key_type} signature is priced at 16: {error}"));
        let parts: Vec<_> = cost
            .processing
            .iter()
            .filter(|part| part.code == "signature")
            .collect();
        assert_eq!(parts.len(), 1, "{key_type}");
        assert!(parts[0].exact, "{key_type}");
        parts[0].credits
    };
    let ml_dsa_44_signature = signature_part(KeyType::ML_DSA_44);
    let signature_fees = &latest.fee_version.signature;
    assert_eq!(
        (
            ml_dsa_44_signature.new_values,
            ml_dsa_44_signature.known_values
        ),
        (
            signature_fees.verify_signature_ml_dsa_44,
            signature_fees.verify_signature_ml_dsa_44
        )
    );
    assert_ne!(ml_dsa_44_signature, signature_part(KeyType::ML_DSA_65));
    assert!(signature_fees.verify_signature_ml_dsa_44 < signature_fees.verify_signature_ml_dsa_65);

    // A key type every version has is priced at 15 as before.
    document_create_cost(
        &contract,
        note,
        &document,
        &CostAssumptions::new(version_15),
        version_15,
    )
    .expect("an ECDSA_SECP256K1 signature is priced at 15");
}

#[test]
fn should_price_fresh_creates_with_the_lifecycle_insert_generation() {
    let version = PlatformVersion::latest();
    let mut previous = version.clone();
    previous
        .drive
        .methods
        .document
        .insert
        .add_document_for_contract_operations = 1;
    let mut unsupported = version.clone();
    unsupported
        .drive
        .methods
        .document
        .insert
        .add_document_for_contract_operations = 3;
    assert!(matches!(
        check_mirrored_method_versions(&unsupported),
        Err(Error::Drive(DriveError::UnknownVersionMismatch {
            received: 3,
            ..
        }))
    ));

    let mut unsupported_costs = Vec::new();
    for case in ["ordinary", "history", "ttl", "derived"] {
        let mut schema = note_schema();
        match case {
            "history" => schema
                .insert("documentsKeepHistory".into(), true.into())
                .unwrap(),
            "ttl" => {
                schema.insert("ttl".into(), 86_400u32.into()).unwrap();
                schema
                    .insert(
                        "required".into(),
                        platform_value!(["$createdAt", "tag", "code", "text"]),
                    )
                    .unwrap();
            }
            "derived" => {
                schema = platform_value!({
                    "type": "object", "documentsMutable": false, "canBeDeleted": true,
                    "properties": {
                        "quoteId": {
                            "type": "array", "byteArray": true,
                            "minItems": 32, "maxItems": 32,
                            "contentMediaType": "application/x.dash.dpp.identifier",
                            "refersTo": {"type": "permanentDocument", "documentType": "post"},
                            "position": 0
                        }
                    },
                    "indices": [{"name": "byQuotedOwner", "properties": [{"quoteId.$ownerId": "asc"}]}],
                    "required": ["quoteId"], "additionalProperties": false
                });
            }
            _ => {}
        }
        let contract = contract_with(platform_value!({
            "note": schema,
            "post": {
                "type": "object", "documentsMutable": false, "canBeDeleted": false,
                "properties": {"title": {"type": "string", "maxLength": 20, "position": 0}},
                "additionalProperties": false
            }
        }));
        let note = contract.document_type_for_name("note").unwrap();
        let post_type = contract.document_type_for_name("post").unwrap();
        let mut post = post_type.random_document(Some(7), version).unwrap();
        post.set_id([5; 32].into());
        let mut document = note.random_document(Some(1), version).unwrap();
        document.set_revision(Some(1));
        document.set_created_at(Some(1_000));
        if case == "derived" {
            document.set("quoteId", Value::Identifier(post.id().to_buffer()));
        }
        let mut priced_document = document.clone();
        if case == "derived" {
            priced_document.properties_mut().insert(
                "quoteId.$ownerId".into(),
                Value::Identifier(post.owner_id().to_buffer()),
            );
        }
        let assumptions = CostAssumptions::new(version);
        let previous_cost =
            document_create_cost(&contract, note, &priced_document, &assumptions, &previous)
                .unwrap();
        let current_cost =
            document_create_cost(&contract, note, &priced_document, &assumptions, version);
        match current_cost {
            Ok(cost) => assert_eq!(cost.to_value(), previous_cost.to_value(), "{case}"),
            Err(error) => unsupported_costs.push(format!("{case}: {error}")),
        }

        let mut actual = Vec::new();
        for insert_version in [&previous, version] {
            let drive = setup_drive_with_initial_state_structure(Some(version));
            drive
                .apply_contract(
                    &contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    version,
                )
                .unwrap();
            if case == "derived" {
                insert(&drive, &contract, post_type, &post).unwrap();
            }
            let fee = insert_at_version(&drive, &contract, note, &document, 1_000, insert_version)
                .unwrap();
            assert!(element(
                &drive,
                &contract,
                "note",
                &[vec![0]],
                document.id().as_slice()
            )
            .is_some());
            actual.push((fee.storage_fee, fee.processing_fee));
        }
        let estimated_processing = previous_cost.processing_credits().new_values;
        let estimated_writes = previous_cost
            .processing
            .iter()
            .find(|part| part.code == "writes")
            .unwrap()
            .credits
            .new_values;
        println!(
            "CREATE_COST {case} estimated_storage={} estimated_processing={estimated_processing} estimated_writes={estimated_writes} actual_insert1={:?} actual_insert2={:?}",
            previous_cost.storage_credits.new_values, actual[0], actual[1]
        );
        assert_eq!(
            actual[0], actual[1],
            "{case}: fresh insert fees must be unchanged"
        );
        assert_eq!(
            previous_cost.storage_credits.new_values, actual[1].0,
            "{case}"
        );
        assert!(
            estimated_processing >= actual[1].1,
            "{case}: processing must not be undercounted"
        );
    }
    assert!(
        unsupported_costs.is_empty(),
        "the current insert generation must have a client cost: {unsupported_costs:?}"
    );
}

#[test]
fn should_match_applied_delete_refunds_without_refunding_retained_history() {
    let latest = PlatformVersion::latest();
    let mut mismatches = Vec::new();
    for (version, keeps_history) in [
        (PlatformVersion::get(14).unwrap(), false),
        (latest, false),
        (latest, true),
    ] {
        let mut schema = note_schema();
        schema
            .insert("documentsKeepHistory".into(), keeps_history.into())
            .unwrap();
        let contract = contract_with(platform_value!({"note": schema}));
        let note = contract.document_type_for_name("note").unwrap();
        let document = note_document(&contract);
        let cost = document_create_cost(
            &contract,
            note,
            &document,
            &CostAssumptions::new(version),
            version,
        )
        .unwrap();
        println!(
            "DELETE_REFUND pv={} history={keeps_history} same_epoch={:?} after_one_year={:?}",
            version.protocol_version, cost.refund_same_epoch, cost.refund_after_one_year
        );
        if !keeps_history {
            assert_eq!(
                cost.refund_same_epoch,
                Some(Scenarios {
                    new_values: 54_929_132,
                    known_values: 33_976_675,
                })
            );
            assert_eq!(
                cost.refund_after_one_year,
                Some(Scenarios {
                    new_values: 52_181_962,
                    known_values: 32_277_376,
                })
            );
        }
        if keeps_history {
            let released = PlatformVersion::get(14).unwrap();
            let legacy_cost = document_create_cost(
                &contract,
                note,
                &document,
                &CostAssumptions::new(released),
                released,
            )
            .unwrap();
            assert_eq!(
                legacy_cost.refund_same_epoch,
                Some(Scenarios {
                    new_values: 53_796_789,
                    known_values: 32_843_893,
                })
            );
            assert_eq!(
                legacy_cost.refund_after_one_year,
                Some(Scenarios {
                    new_values: 51_106_242,
                    known_values: 31_201_257,
                })
            );
            println!(
                "DELETE_REFUND legacy_history_pv14 same_epoch={:?} after_one_year={:?}",
                legacy_cost.refund_same_epoch, legacy_cost.refund_after_one_year
            );
        }
        for (epochs_later, expected) in [
            (0, cost.refund_same_epoch.unwrap().new_values),
            (
                DEFAULT_EPOCHS_PER_ERA,
                cost.refund_after_one_year.unwrap().new_values,
            ),
        ] {
            let drive = setup_drive_with_initial_state_structure(Some(version));
            drive
                .apply_contract(
                    &contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    version,
                )
                .unwrap();
            insert_at_version(&drive, &contract, note, &document, 0, version).unwrap();
            let block = BlockInfo {
                epoch: Epoch::new(epochs_later).unwrap(),
                ..BlockInfo::default_with_time(2_000)
            };
            let fee = drive
                .delete_document_for_contract(
                    document.id(),
                    &contract,
                    "note",
                    block,
                    true,
                    None,
                    version,
                )
                .unwrap();
            let actual: u64 = fee
                .fee_refunds
                .0
                .values()
                .flat_map(|epochs| epochs.values())
                .sum();
            assert!(element(
                &drive,
                &contract,
                "note",
                &[vec![0]],
                document.id().as_slice()
            )
            .is_none());
            if keeps_history {
                assert!(element(
                    &drive,
                    &contract,
                    "note",
                    &[vec![2]],
                    document.id().as_slice()
                )
                .is_some());
            }
            println!(
                "DELETE_REFUND pv={} history={keeps_history} epochs_later={epochs_later} estimated={expected} actual={actual}",
                version.protocol_version
            );
            if expected != actual {
                mismatches.push((
                    version.protocol_version,
                    keeps_history,
                    epochs_later,
                    expected,
                    actual,
                ));
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "delete refund must match removed bytes: {mismatches:?}"
    );
}

#[test]
fn should_split_the_storage_into_primary_storage_and_each_index() {
    let platform_version = PlatformVersion::latest();
    let contract = contract_with(platform_value!({ "note": note_schema() }));
    let note = contract.document_type_for_name("note").expect("note");
    let cost = document_create_cost(
        &contract,
        note,
        &note_document(&contract),
        &CostAssumptions::new(platform_version),
        platform_version,
    )
    .expect("expected a cost");

    // Every byte is primary storage or an index's, a shared layer once.
    let mut counted = cost.primary_bytes;
    let mut shared_once = std::collections::BTreeMap::new();
    for element in cost
        .elements
        .iter()
        .filter(|element| element.indexes.len() > 1)
    {
        shared_once.insert(element.path.clone(), element.bytes);
    }
    for index in &cost.indexes {
        counted.add(index.own_bytes);
    }
    counted.new_values += shared_once.values().sum::<u64>();
    assert_eq!(counted.new_values, cost.storage_bytes.new_values);

    let by_tag = cost
        .indexes
        .iter()
        .find(|index| index.name == "byTag")
        .expect("byTag");
    assert_eq!(by_tag.shared_with, vec!["byTagText".to_string()]);
    assert!(by_tag.shared_bytes.new_values > 0);
    // The tag's value tree already exists for a known tag; only the
    // document's own entries are written.
    assert!(by_tag.shared_bytes.known_values == 0);
    assert!(by_tag.own_bytes.known_values > 0);
    assert!(by_tag.own_bytes.known_values < by_tag.own_bytes.new_values);

    // A unique value is new whatever is stored.
    let by_code = cost
        .indexes
        .iter()
        .find(|index| index.name == "byCode")
        .expect("byCode");
    assert!(by_code.shared_with.is_empty());
    assert_eq!(by_code.own_bytes.known_values, by_code.own_bytes.new_values);

    assert_eq!(
        cost.storage_credits.new_values,
        cost.storage_bytes.new_values * cost.credits_per_byte
    );
    // A delete in the same epoch refunds all but the epoch's share.
    let same_epoch = cost.refund_same_epoch.expect("a refund");
    let after_one_year = cost.refund_after_one_year.expect("a refund");
    assert!(same_epoch.new_values < cost.storage_credits.new_values);
    assert!(same_epoch.new_values > cost.storage_credits.new_values * 99 / 100);
    assert!(after_one_year.new_values < same_epoch.new_values);
}

#[test]
fn should_refund_a_document_only_a_consume_deletes_as_one_its_owner_deletes() {
    // A consume refunds the owner as the owner's delete would, so the estimate is the same;
    // a type whose documents nothing deletes refunds nothing
    let platform_version = PlatformVersion::latest();
    let refunds = |can_be_deleted: Value| {
        let mut schema = note_schema();
        schema
            .insert("canBeDeleted".to_string(), can_be_deleted)
            .expect("expected to set canBeDeleted");
        let contract = contract_with(platform_value!({ "note": schema }));
        let note = contract.document_type_for_name("note").expect("note");
        let cost = document_create_cost(
            &contract,
            note,
            &note_document(&contract),
            &CostAssumptions::new(platform_version),
            platform_version,
        )
        .expect("expected a cost");
        (cost.refund_same_epoch, cost.refund_after_one_year)
    };

    let (same_epoch, after_one_year) = refunds(Value::Bool(true));
    assert!(same_epoch.expect("a refund").new_values > 0);
    assert!(after_one_year.expect("a refund").new_values > 0);
    assert_eq!(
        refunds(Value::Text("onlyWhenConsumed".to_string())),
        (same_epoch, after_one_year)
    );
    assert_eq!(
        refunds(Value::Bool(false)),
        (Some(Scenarios::default()), Some(Scenarios::default()))
    );
}

#[test]
fn should_charge_no_layer_to_a_skip_index_that_skips_the_document() {
    let platform_version = PlatformVersion::latest();
    let contract = contract_with(platform_value!({ "post": {
        "type": "object",
        "documentsMutable": true,
        "canBeDeleted": true,
        "properties": {
            "language": { "type": "string", "maxLength": 8, "position": 0 },
            "hashtag": { "type": "string", "maxLength": 20, "position": 1 },
        },
        "indices": [
            { "name": "byLanguage", "properties": [{ "language": "asc" }] },
            {
                "name": "byLanguageHashtag",
                "properties": [{ "language": "asc" }, { "hashtag": "asc" }],
                "skipIfAbsent": ["hashtag"],
            },
        ],
        "required": ["language"],
        "additionalProperties": false,
    }}));
    let post = contract.document_type_for_name("post").expect("post");
    let mut document = post
        .random_document(Some(1), platform_version)
        .expect("expected a random document");
    document.set_properties(
        [("language".to_string(), Value::Text("en".to_string()))]
            .into_iter()
            .collect(),
    );
    let cost = document_create_cost(
        &contract,
        post,
        &document,
        &CostAssumptions::new(platform_version),
        platform_version,
    )
    .expect("expected a cost");

    // The language's value tree is byLanguage's alone: byLanguageHashtag
    // skips a post without a hashtag and adds no layer.
    let shares = |name: &str| {
        cost.indexes
            .iter()
            .find(|index| index.name == name)
            .map(|index| {
                (
                    index.shared_with.clone(),
                    index.shared_bytes.new_values,
                    index.own_bytes.new_values,
                )
            })
            .unwrap_or_default()
    };
    let (by_language_shared_with, by_language_shared_bytes, by_language_own_bytes) =
        shares("byLanguage");
    assert!(by_language_shared_with.is_empty());
    assert_eq!(by_language_shared_bytes, 0);
    assert!(by_language_own_bytes > 0);
    assert_eq!(shares("byLanguageHashtag"), (vec![], 0, 0));
}

#[test]
fn should_skip_on_a_derived_value_only_when_it_or_its_reference_is_absent() {
    // A reply may quote a permanent post; `byBodyQuotedOwner` files it under the quoted post's
    // owner, which the reply never stores, and skips a reply without one. It shares the body's
    // value tree with `byBody`, which skips nothing.
    let platform_version = PlatformVersion::latest();
    let contract = contract_with(platform_value!({
        "post": {
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": false,
            "properties": {
                "text": { "type": "string", "maxLength": 50, "position": 0 },
            },
            "additionalProperties": false,
        },
        "reply": {
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": true,
            "properties": {
                "body": { "type": "string", "maxLength": 20, "position": 0 },
                "quoteId": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "refersTo": { "type": "permanentDocument", "documentType": "post" },
                    "position": 1,
                },
            },
            "indices": [
                { "name": "byBody", "properties": [{ "body": "asc" }] },
                {
                    "name": "byBodyQuotedOwner",
                    "properties": [{ "body": "asc" }, { "quoteId.$ownerId": "asc" }],
                    "skipIfAbsent": ["quoteId.$ownerId"],
                },
            ],
            "required": ["body"],
            "additionalProperties": false,
        },
    }));
    let reply = contract.document_type_for_name("reply").expect("reply");
    let quoted = Value::Identifier([5; 32]);
    let quoted_owner = Value::Identifier([6; 32]);
    // (case, the quote, the derived value the caller puts in, whether the reply takes part)
    let cases = [
        ("unresolved, quoting", Some(&quoted), None, true),
        ("unresolved, quoting nothing", None, None, false),
        (
            "resolved to null, quoting",
            Some(&quoted),
            Some(&Value::Null),
            false,
        ),
        (
            "resolved, quoting",
            Some(&quoted),
            Some(&quoted_owner),
            true,
        ),
    ];
    let mut own_bytes_taking_part = Vec::new();
    for (case, quote, derived, takes_part) in cases {
        let mut document = reply
            .random_document(Some(1), platform_version)
            .expect("expected a random document");
        let mut properties: BTreeMap<String, Value> =
            [("body".to_string(), Value::Text("hi".to_string()))]
                .into_iter()
                .collect();
        if let Some(quote) = quote {
            properties.insert("quoteId".to_string(), quote.clone());
        }
        // Under the derived name, as Drive puts it: not a path into `quoteId`
        if let Some(derived) = derived {
            properties.insert("quoteId.$ownerId".to_string(), derived.clone());
        }
        document.set_properties(properties);
        let cost = document_create_cost(
            &contract,
            reply,
            &document,
            &CostAssumptions::new(platform_version),
            platform_version,
        )
        .expect("expected a cost");
        let shares = |name: &str| {
            cost.indexes
                .iter()
                .find(|index| index.name == name)
                .map(|index| {
                    (
                        index.shared_with.clone(),
                        index.shared_bytes.new_values,
                        index.own_bytes.new_values,
                    )
                })
                .unwrap_or_default()
        };
        let (by_body_shared_with, by_body_shared_bytes, by_body_own_bytes) = shares("byBody");
        assert!(by_body_own_bytes > 0, "{case}: byBody keeps its entry");
        let (shared_with, shared_bytes, own_bytes) = shares("byBodyQuotedOwner");
        if takes_part {
            // The body's value tree is shared, and the derived index pays its own layer
            assert_eq!(
                by_body_shared_with,
                vec!["byBodyQuotedOwner".to_string()],
                "{case}"
            );
            assert!(by_body_shared_bytes > 0, "{case}");
            assert_eq!(shared_with, vec!["byBody".to_string()], "{case}");
            assert!(shared_bytes > 0, "{case}");
            assert!(own_bytes > 0, "{case}");
            own_bytes_taking_part.push(own_bytes);
        } else {
            // Skipped: no share of the body's value tree and no layer of its own
            assert!(by_body_shared_with.is_empty(), "{case}");
            assert_eq!(by_body_shared_bytes, 0, "{case}");
            assert_eq!(
                (shared_with, shared_bytes, own_bytes),
                (vec![], 0, 0),
                "{case}"
            );
        }
    }
    // An owner the caller did not resolve is priced at an identifier's size, as a resolved one
    assert_eq!(own_bytes_taking_part.len(), 2);
    assert_eq!(own_bytes_taking_part[0], own_bytes_taking_part[1]);
}

#[test]
fn should_add_the_contract_charges() {
    let platform_version = PlatformVersion::latest();
    let mut schema = note_schema();
    schema
        .insert(
            "actionFees".to_string(),
            platform_value!({ "pricing": "fixed", "create": { "owner": 1000u64, "moderators": 500u64 } }),
        )
        .expect("expected to set the action fees");
    let contract = contract_with(platform_value!({ "note": schema }));
    let note = contract.document_type_for_name("note").expect("note");
    let cost = document_create_cost(
        &contract,
        note,
        &note_document(&contract),
        &CostAssumptions::new(platform_version),
        platform_version,
    )
    .expect("expected a cost");
    assert!(cost.contract_charges.iter().any(|charge| matches!(
        charge,
        ContractCharge::ActionFee { charged, .. } if charged.owner == 1000 && charged.moderators == 500
    )));
    let fees_and_storage = cost
        .storage_credits
        .new_values
        .saturating_add(cost.processing_credits().new_values);
    assert_eq!(cost.total_credits().new_values, fees_and_storage + 1500);

    // A DPNS name may be contested: its create shows the vote fund.
    let dpns = dpp::system_data_contracts::load_system_data_contract(
        dpp::system_data_contracts::SystemDataContract::DPNS,
        platform_version,
    )
    .expect("dpns");
    let domain = dpns.document_type_for_name("domain").expect("domain");
    let document = domain
        .random_document(Some(1), platform_version)
        .expect("expected a random document");
    let cost = document_create_cost(
        &dpns,
        domain,
        &document,
        &CostAssumptions::new(platform_version),
        platform_version,
    )
    .expect("expected a cost");
    assert!(cost.contract_charges.iter().any(|charge| matches!(
        charge,
        ContractCharge::ContestFund { credits, .. }
            if *credits == platform_version
                .fee_version
                .vote_resolution_fund_fees
                .contested_document_vote_resolution_fund_required_amount
    )));
}

#[test]
fn should_charge_a_later_document_with_known_values_no_more_than_the_first() {
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    for (index, path) in CONTRACTS.into_iter().enumerate() {
        let contract = apply(&drive, index, path);
        for (name, document_type) in contract.document_types() {
            let cost = document_type_create_cost(
                &contract,
                document_type.as_ref(),
                &Default::default(),
                &CostAssumptions::new(platform_version),
                platform_version,
            )
            .expect("expected a cost");
            let total = cost.total_credits();
            assert!(
                total.known_values <= total.new_values,
                "{path} {name}: {} credits with known values, {} with new ones",
                total.known_values,
                total.new_values
            );
            assert!(cost.storage_bytes.known_values <= cost.storage_bytes.new_values);
        }
    }
}

#[test]
fn should_price_a_time_window_with_a_ttl_without_flags_as_processing() {
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let contract = contract_with(platform_value!({ "ping": {
        "type": "object",
        "documentsMutable": true,
        "canBeDeleted": true,
        "properties": { "tag": { "type": "string", "maxLength": 20, "position": 0 } },
        "indices": [{
            "name": "recent",
            "properties": [{ "$createdAt": "asc" }, { "tag": "asc" }],
            "timeRange": { "on": "$createdAt", "range": 3600, "step": 900, "ttl": 86400 },
        }],
        "required": ["$createdAt", "tag"],
        "additionalProperties": false,
    }}));
    drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            platform_version,
        )
        .expect("expected to apply the contract");
    let ping = contract.document_type_for_name("ping").expect("ping");
    let (document, _) = sized_document(&contract, ping, &Default::default(), platform_version)
        .expect("expected a sized document");

    // Every entry under the window is ephemeral: its references carry no
    // flags, as Drive strips them.
    let writes = writes_of(&contract, ping, &document);
    let flagless_reference = make_document_reference(&document, ping, None)
        .serialized_size(&platform_version.drive.grove_version)
        .expect("expected the reference size") as u32;
    let references: Vec<&Write> = writes
        .iter()
        .filter(|write| write.role == LayoutRole::Member)
        .collect();
    assert_eq!(
        references.len(),
        4,
        "a window of an hour every quarter hour"
    );
    for write in references {
        assert!(write.ephemeral && !write.flagged);
        assert_eq!(
            write.element,
            PricedElement::Serialized {
                serialized_len: flagless_reference
            }
        );
    }

    let cost = document_create_cost(
        &contract,
        ping,
        &document,
        &CostAssumptions::new(platform_version),
        platform_version,
    )
    .expect("expected a cost");
    assert!(cost
        .processing
        .iter()
        .any(|part| part.code == "timeWindowTtl" && part.credits.new_values > 0));
    // The removal of every tree the first document of its windows creates, and of each
    // window's queue entry, is prepaid, exactly as Drive charges it; a document whose
    // values are stored creates none.
    let prepaid: Credits = drive
        .add_document_for_contract_operations(
            DocumentAndContractInfo {
                owned_document_info: OwnedDocumentInfo {
                    document_info: DocumentRefInfo((&document, None)),
                    owner_id: None,
                },
                contract: &contract,
                document_type: ping,
            },
            false,
            &BlockInfo::default_with_time(document.created_at().expect("created at")),
            &mut None,
            &mut None,
            Some(&drive.grove.start_transaction()),
            platform_version,
        )
        .expect("expected the operations")
        .into_iter()
        .map(|operation| match operation {
            LowLevelDriveOperation::PreCalculatedFeeResult(fee) => fee.processing_fee,
            _ => 0,
        })
        .sum();
    let cleanup = cost
        .processing
        .iter()
        .find(|part| part.code == "timeWindowCleanup")
        .expect("expected the prepaid removal");
    assert!(prepaid > 0);
    assert_eq!(cleanup.credits.new_values, prepaid);
    assert_eq!(cleanup.credits.known_values, 0);
    assert!(cleanup.exact);
    // Protocol version 15 charges nobody for the removal and keeps no queue.
    let before = PlatformVersion::get(15).expect("protocol version 15 exists");
    let cost_before = document_create_cost(
        &contract,
        ping,
        &document,
        &CostAssumptions::new(before),
        before,
    )
    .expect("expected a cost");
    assert!(cost_before
        .processing
        .iter()
        .all(|part| part.code != "timeWindowCleanup"));
    // From protocol version 16 each of the four windows also writes its queue entry: a key
    // of the expiry time, the contract id, `ping`, a zero byte and the index's level key,
    // and an empty item, priced like the windows' other elements.
    let window_bytes = |cost: &DocumentCreateCost| {
        cost.processing
            .iter()
            .find(|part| part.code == "timeWindowTtl")
            .expect("expected the time window part")
            .credits
    };
    let level_key = ping.indexes()["recent"]
        .time_range
        .as_ref()
        .expect("a window")
        .storage_key("$createdAt");
    let entry_key_len = (8 + 32 + "ping".len() + 1 + level_key.len()) as u32;
    let entry_value_len = grovedb::Element::Item(vec![], None)
        .serialized_size(&platform_version.drive.grove_version)
        .expect("expected the entry's size") as u32;
    let entry_bytes = u64::from(new_element_bytes(
        entry_key_len,
        PricedElement::Serialized {
            serialized_len: entry_value_len,
        },
        NodeKind::Normal,
    ));
    assert_eq!(
        window_bytes(&cost).new_values - window_bytes(&cost_before).new_values,
        4 * entry_bytes
            * platform_version
                .fee_version
                .storage
                .ttl_ephemeral_disk_usage_credit_per_byte
    );
    assert_eq!(
        window_bytes(&cost).known_values,
        window_bytes(&cost_before).known_values,
        "a document whose windows stand writes no entry"
    );
    // What is not ephemeral is storage, exactly as Drive charges it.
    let fee = insert_at(
        &drive,
        &contract,
        ping,
        &document,
        document.created_at().expect("created at"),
    )
    .expect("expected to insert the document");
    assert_eq!(fee.storage_fee, cost.storage_credits.new_values);
}

#[test]
fn should_price_every_window_of_an_integer_range_and_match_what_drive_charges() {
    // A `u32` price sampled as 1 would sit in the clamped bottom window only;
    // the sample is taken clear of it, so all three windows are priced, and
    // the estimate still equals what Drive charges for that document.
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let contract = contract_with(platform_value!({ "listing": {
        "type": "object",
        "documentsMutable": true,
        "canBeDeleted": true,
        "properties": {
            "price": { "type": "integer", "minimum": 0, "maximum": 1_000_000, "position": 0 },
            "category": { "type": "string", "maxLength": 20, "position": 1 }
        },
        "indices": [{
            "name": "byPriceBand",
            "properties": [{ "price": "asc" }, { "category": "asc" }],
            "integerRange": { "on": "price", "range": 300, "step": 100 },
        }],
        "required": ["price", "category"],
        "additionalProperties": false,
    }}));
    drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            platform_version,
        )
        .expect("expected to apply the contract");
    let listing = contract.document_type_for_name("listing").expect("listing");
    let (document, _) = sized_document(&contract, listing, &Default::default(), platform_version)
        .expect("expected a sized document");

    let references = writes_of(&contract, listing, &document)
        .into_iter()
        .filter(|write| write.role == LayoutRole::Member)
        .count();
    assert_eq!(references, 3, "one reference per window");

    let cost = document_create_cost(
        &contract,
        listing,
        &document,
        &CostAssumptions::new(platform_version),
        platform_version,
    )
    .expect("expected a cost");
    let fee = insert(&drive, &contract, listing, &document).expect("expected to insert");
    assert_eq!(fee.storage_fee, cost.storage_credits.new_values);
}

/// An integer-range source the platform generates from its state is priced in every window
/// too: the stand-in for a token's decimals is sampled clear of the bottom of the grid, and
/// the estimate is what Drive charges for such a document.
#[test]
fn should_price_every_window_of_an_integer_range_over_a_state_generated_value() {
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let contract = contract_with(platform_value!({ "price": {
        "type": "object",
        "properties": {
            "tokenId": {
                "type": "array",
                "byteArray": true,
                "minItems": 32,
                "maxItems": 32,
                "contentMediaType": "application/x.dash.dpp.identifier",
                "position": 0
            },
            "decimals": {
                "type": "integer",
                "minimum": 0,
                "maximum": 255,
                "generatedFrom": {
                    "function": "sys.tokens.decimals",
                    "params": ["tokenId"]
                },
                "position": 1
            },
            "category": { "type": "string", "maxLength": 20, "position": 2 }
        },
        "indices": [{
            "name": "byDecimals",
            "properties": [{ "decimals": "asc" }, { "category": "asc" }],
            "integerRange": { "on": "decimals", "range": 6, "step": 2 },
        }],
        "required": ["tokenId", "decimals", "category"],
        "additionalProperties": false,
    }}));
    drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            platform_version,
        )
        .expect("expected to apply the contract");
    let price = contract.document_type_for_name("price").expect("price");
    let (document, _) = sized_document(&contract, price, &Default::default(), platform_version)
        .expect("expected a sized document");
    let references = writes_of(&contract, price, &document)
        .into_iter()
        .filter(|write| write.role == LayoutRole::Member)
        .count();
    assert_eq!(references, 3, "one reference per window");

    let assumptions = CostAssumptions::new(platform_version);
    let cost = document_type_create_cost(
        &contract,
        price,
        &Default::default(),
        &assumptions,
        platform_version,
    )
    .expect("expected a cost");
    let fee = insert(&drive, &contract, price, &document).expect("expected to insert");
    assert_eq!(fee.storage_fee, cost.storage_credits.new_values);
}

#[test]
fn should_count_trees_keyed_by_the_document_id_as_new_and_unrefunded() {
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    // Likes' `byPost` index is preallocated for every post, keyed by its id.
    let contract = apply(&drive, 10, CONTRACTS[10]);
    let post = contract.document_type_for_name("post").expect("post");
    let cost = document_type_create_cost(
        &contract,
        post,
        &Default::default(),
        &CostAssumptions::new(platform_version),
        platform_version,
    )
    .expect("expected a cost");
    assert!(cost.preallocated_bytes.new_values > 0);
    // Every tree keyed by the post's id, and what is under it, is new
    // whatever else is stored; a level keyed by a value another post shares
    // (its hashtag) may already exist.
    let (document, _) = sized_document(&contract, post, &Default::default(), platform_version)
        .expect("expected a sized document");
    let id = document.id().to_vec();
    let writes = writes_of(&contract, post, &document);
    let known = written_when_values_known(&writes, &id);
    let keyed_by_id: Vec<bool> = writes
        .iter()
        .zip(&known)
        .filter(|(write, _)| {
            write.referring_type.is_some() && (write.key == id || write.path.contains(&id))
        })
        .map(|(_, known)| *known)
        .collect();
    assert!(!keyed_by_id.is_empty());
    assert!(keyed_by_id.iter().all(|known| *known));
    // A delete keeps preallocated trees: they are not refunded.
    let kept = (cost.storage_bytes.new_values - cost.preallocated_bytes.new_values)
        * cost.credits_per_byte;
    assert!(cost.refund_same_epoch.expect("a refund").new_values < kept);
}

#[test]
fn should_key_preallocated_trees_as_the_referring_type_does() {
    // The post's u8 `tier` ends a range-summable index of an i8 `weight`, so the
    // post keys it the earlier way (5 as `0x85`); the like's own `tier`,
    // which its preallocated index binds to the post's, is keyed big-endian
    // (`0x05`). The trees the post preallocates are the ones its likes use.
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let contract = contract_with(platform_value!({
        "post": {
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": false,
            "properties": {
                "tier": { "type": "integer", "minimum": 0, "maximum": 255, "position": 0 },
                "weight": { "type": "integer", "minimum": -100, "maximum": 100, "position": 1 },
            },
            "indices": [{
                "name": "byTier",
                "properties": [{ "tier": "asc" }],
                "summable": "weight",
                "rangeSummable": true,
            }],
            "required": ["tier", "weight"],
            "additionalProperties": false,
        },
        "like": {
            "type": "object",
            "indexOnly": true,
            "documentsMutable": false,
            "canBeDeleted": true,
            "properties": {
                "tier": { "type": "integer", "minimum": 0, "maximum": 255, "position": 0 },
                "postId": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "refersTo": {
                        "type": "permanentDocument",
                        "documentType": "post",
                        "where": { "tier": "tier" },
                    },
                    "position": 1,
                },
            },
            "indices": [{
                "name": "byTierPost",
                "properties": [{ "tier": "asc" }, { "postId": "asc" }],
                "countable": "countable",
                "preallocated": true,
            }],
            "required": ["tier", "postId"],
            "additionalProperties": false,
        },
    }));
    drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            platform_version,
        )
        .expect("expected to apply the contract");
    let post_type = contract.document_type_for_name("post").expect("post");
    let like_type = contract.document_type_for_name("like").expect("like");
    let tier = Value::U8(5);
    assert_eq!(
        post_type
            .serialize_value_for_key("tier", &tier, platform_version)
            .expect("expected the post's key"),
        vec![0x85]
    );

    let mut post = post_type
        .random_document(Some(1), platform_version)
        .expect("expected a post");
    post.set_properties(BTreeMap::from([
        ("tier".to_string(), tier.clone()),
        ("weight".to_string(), Value::I8(-3)),
    ]));
    let post_id = post.id().to_vec();
    let writes = writes_of(&contract, post_type, &post);
    let preallocated_tiers: Vec<&[u8]> = writes
        .iter()
        .filter(|write| write.referring_type.is_some() && write.path == [b"tier".to_vec()])
        .map(|write| write.key.as_slice())
        .collect();
    assert_eq!(preallocated_tiers, [[0x05]], "the like's key for tier 5");
    let cost = document_create_cost(
        &contract,
        post_type,
        &post,
        &CostAssumptions::new(platform_version),
        platform_version,
    )
    .expect("expected a cost");
    let fee = insert(&drive, &contract, post_type, &post).expect("expected to insert the post");
    assert_eq!(fee.storage_fee, cost.storage_credits.new_values);
    for write in &writes {
        assert!(
            exists(&drive, &contract, "post", write),
            "expected the insert to write {write:?}"
        );
    }
    assert!(element(&drive, &contract, "like", &[b"tier".to_vec()], &[0x85]).is_none());

    let mut like = like_type
        .random_document(Some(2), platform_version)
        .expect("expected a like");
    like.set_properties(BTreeMap::from([
        ("tier".to_string(), tier),
        (
            "postId".to_string(),
            Value::Identifier(post.id().to_buffer()),
        ),
    ]));
    insert(&drive, &contract, like_type, &like).expect("expected to insert the like");
    assert!(
        element(&drive, &contract, "like", &[b"tier".to_vec()], &[0x85]).is_none(),
        "the like's entry is under the preallocated trees, not beside them"
    );
    assert!(element(
        &drive,
        &contract,
        "like",
        &[b"tier".to_vec(), vec![0x05], b"postId".to_vec(), post_id],
        &[0],
    )
    .is_some());
}

/// A post whose list no like can hold preallocates nothing for the index the
/// like keys by the list, and the model prices it as Drive charges it. The
/// post's byte arrays may be empty and its list longer than the like's: the
/// like's elements hold at least a byte (an indexed byte array element must),
/// and its list at most 2 distinct elements. So a list with an empty element,
/// one of 3 elements and one repeating an element preallocate no tag tree,
/// while a list of 2 distinct non-empty elements preallocates one per element.
#[test]
fn should_preallocate_nothing_for_a_list_no_referring_document_can_hold() {
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let contract = contract_with(platform_value!({
        "post": {
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": false,
            "properties": {
                "tags": {
                    "type": "array",
                    "items": { "type": "array", "byteArray": true, "maxItems": 8 },
                    "maxItems": 8,
                    "position": 0,
                },
            },
            "additionalProperties": false,
        },
        "like": {
            "type": "object",
            "indexOnly": true,
            "documentsMutable": false,
            "canBeDeleted": true,
            "properties": {
                "postId": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "refersTo": {
                        "type": "permanentDocument",
                        "documentType": "post",
                        "where": { "tags": "tags" },
                    },
                    "position": 0,
                },
                "tags": {
                    "type": "array",
                    "items": { "type": "array", "byteArray": true, "minItems": 1, "maxItems": 8 },
                    "maxItems": 2,
                    "uniqueItems": true,
                    "position": 1,
                },
            },
            "indices": [
                { "name": "byPost", "properties": [{ "postId": "asc" }], "terminal": "$ownerId" },
                {
                    "name": "byTagPost",
                    "properties": [{ "tags": "asc" }, { "postId": "asc" }],
                    "terminal": "$ownerId",
                    "preallocated": true,
                },
            ],
            "required": ["postId"],
            "additionalProperties": false,
        },
    }));
    drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            platform_version,
        )
        .expect("expected to apply the contract");
    let post_type = contract.document_type_for_name("post").expect("post");
    let bytes = |elements: &[&[u8]]| {
        Value::Array(
            elements
                .iter()
                .map(|element| Value::Bytes(element.to_vec()))
                .collect(),
        )
    };
    for (seed, tags, preallocated) in [
        (1, bytes(&[b"", b"\x01"]), vec![]),
        (2, bytes(&[b"\x01", b"\x02", b"\x03"]), vec![]),
        (3, bytes(&[b"\x04", b"\x04"]), vec![]),
        (4, bytes(&[b"\x05", b"\x06"]), vec![vec![0x05], vec![0x06]]),
    ] {
        let mut post = post_type
            .random_document(Some(seed), platform_version)
            .expect("expected a post");
        post.set_properties(BTreeMap::from([("tags".to_string(), tags)]));
        let writes = writes_of(&contract, post_type, &post);
        let modeled: Vec<Vec<u8>> = writes
            .iter()
            .filter(|write| write.referring_type.is_some() && write.path == [b"tags".to_vec()])
            .map(|write| write.key.clone())
            .collect();
        assert_eq!(modeled, preallocated, "post {seed}");
        let cost = document_create_cost(
            &contract,
            post_type,
            &post,
            &CostAssumptions::new(platform_version),
            platform_version,
        )
        .expect("expected a cost");
        let fee = insert(&drive, &contract, post_type, &post).expect("expected to insert the post");
        assert_eq!(
            fee.storage_fee, cost.storage_credits.new_values,
            "post {seed}"
        );
        for key in [&[][..], &[0x01], &[0x04], &[0x05], &[0x06]] {
            let written = element(&drive, &contract, "like", &[b"tags".to_vec()], key).is_some();
            assert_eq!(
                written,
                preallocated.iter().any(|tag| tag.as_slice() == key),
                "post {seed}, tag {key:?}"
            );
        }
    }
}

#[test]
fn should_refuse_an_earlier_protocol_version() {
    let platform_version = PlatformVersion::latest();
    let contract = contract_with(platform_value!({ "note": note_schema() }));
    let note = contract.document_type_for_name("note").expect("note");
    let version_13 = PlatformVersion::get(13).expect("protocol version 13");
    assert!(matches!(
        document_create_cost(
            &contract,
            note,
            &note_document(&contract),
            &CostAssumptions::new(platform_version),
            version_13
        ),
        Err(Error::Drive(DriveError::UnknownVersionMismatch { .. }))
    ));
}

#[test]
fn should_price_a_document_with_a_ttl_by_its_lifetime() {
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let mut schema = note_schema();
    schema
        .insert("ttl".to_string(), Value::U32(86_400))
        .expect("expected to set the ttl");
    schema
        .insert(
            "required".to_string(),
            platform_value!(["$createdAt", "tag", "code", "text"]),
        )
        .expect("expected to set required");
    let contract = contract_with(platform_value!({ "note": schema }));
    drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            platform_version,
        )
        .expect("expected to apply the contract");
    let note = contract.document_type_for_name("note").expect("note");
    let (document, _) = sized_document(&contract, note, &Default::default(), platform_version)
        .expect("expected a sized document");
    let cost = document_create_cost(
        &contract,
        note,
        &document,
        &CostAssumptions::new(platform_version),
        platform_version,
    )
    .expect("expected a cost");

    // A day costs far less per byte than keeping the bytes for good.
    assert!(
        cost.credits_per_byte
            < platform_version
                .fee_version
                .storage
                .storage_disk_usage_credit_per_byte
    );
    assert!(cost.expiration_bytes.new_values > 0);
    // A later document expires at another time: its entry is new too.
    assert_eq!(
        cost.expiration_bytes.known_values,
        cost.expiration_bytes.new_values
    );
    assert_eq!(cost.refund_same_epoch, Some(Scenarios::default()));
    let cleanup = cost
        .processing
        .iter()
        .find(|part| part.code == "ttlCleanup")
        .expect("the cleanup prepay");
    assert_eq!(
        cleanup.credits.new_values,
        document_expiration_cleanup_fee(note, cost.document_bytes, &platform_version.fee_version)
            .expect("the cleanup fee")
    );

    // Created in the block it is written in: all of its day left to live.
    let fee = insert_at(
        &drive,
        &contract,
        note,
        &document,
        document.created_at().expect("created at"),
    )
    .expect("expected to insert the document");
    assert_eq!(fee.storage_fee, cost.storage_credits.new_values);
}

/// The worst-case document holds `maxItems` distinct elements of an indexed
/// typed array, even of one-character strings, whatever their `minLength`
/// (a middle length of 0 would leave every element empty, one key), so the
/// estimate prices one entry per element.
#[test]
fn should_size_an_indexed_typed_array_with_distinct_elements() {
    let platform_version = PlatformVersion::latest();
    for items in [
        platform_value!({"type": "string", "minLength": 1, "maxLength": 1}),
        platform_value!({"type": "string", "minLength": 0, "maxLength": 1}),
        platform_value!({"type": "string", "maxLength": 1}),
    ] {
        let contract = DataContractFactory::new(platform_version.protocol_version)
            .expect("factory")
            .create_with_value_config(
                Identifier::from([9; 32]),
                0,
                platform_value!({"note": {
                    "type": "object",
                    "properties": {
                        "letters": {
                            "type": "array",
                            "maxItems": 16,
                            "items": items.clone(),
                            "position": 0
                        }
                    },
                    "indices": [{"name": "byLetter", "properties": [{"letters": "asc"}]}],
                    "additionalProperties": false
                }}),
                None,
                None,
            )
            .expect("contract")
            .data_contract_owned();
        let document_type = contract.document_type_for_name("note").expect("note");
        let choices = BTreeMap::from([(
            "letters".to_string(),
            FieldChoice {
                present: Some(true),
                length: Some(16),
            },
        )]);
        let (document, _) = sized_document(&contract, document_type, &choices, platform_version)
            .expect("a sized document");
        assert_eq!(
            document
                .get_raw_array_elements_for_document_type(
                    "letters",
                    document_type,
                    platform_version
                )
                .expect("element keys")
                .len(),
            16,
            "{items:?}"
        );
    }
}

/// A ranking of a type that keeps its sums in 128 bits orders entries holding 128-bit sums,
/// whose rows carry no sum on the Avg axis either (grovedb `axis_payload_sum`): a fresh
/// create is quoted at the bytes Drive charges.
#[test]
fn should_price_the_rows_of_an_average_ranking_of_a_type_keeping_big_sums() {
    let version = PlatformVersion::latest();
    let contract = contract_with(platform_value!({
        "review": {
            "type": "object", "documentsMutable": true, "canBeDeleted": true,
            "documentsSummable": "grade",
            "properties": {
                "restaurantId": {"type": "string", "minLength": 1, "maxLength": 32, "position": 0},
                "grade": {"type": "integer", "minimum": 0, "maximum": 4_294_967_295u32, "position": 1}
            },
            "indices": [{
                "name": "byRestaurant", "properties": [{"restaurantId": "asc"}],
                "countable": "countable", "summable": "grade", "averageable": "grade",
                "rangeCountable": true, "rangeSummable": true, "rangeAverageable": true,
                "rankedAverageable": true
            }],
            "required": ["restaurantId", "grade"], "additionalProperties": false
        }
    }));
    let review = contract.document_type_for_name("review").unwrap();
    assert!(review.uses_big_sums());
    let mut document = review.random_document(Some(1), version).unwrap();
    document.set("restaurantId", Value::Text("alpha".to_string()));
    document.set("grade", Value::U32(4_000_000_000));
    let cost = document_create_cost(
        &contract,
        review,
        &document,
        &CostAssumptions::new(version),
        version,
    )
    .unwrap();
    let drive = setup_drive_with_initial_state_structure(Some(version));
    drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            version,
        )
        .unwrap();
    let fee = insert(&drive, &contract, review, &document).unwrap();
    assert_eq!(cost.storage_credits.new_values, fee.storage_fee);
}
