//! Documents whose type declares a `ttl`: their expirations tree entries, their flagless
//! storage, their pricing and the cleanup that deletes them.

use crate::drive::document::expiration::paths::{
    documents_expirations_at_time_path_vec, documents_expirations_path_vec, encode_expiration_time,
};
use crate::drive::document::expiration::pricing::{
    document_expiration_cleanup_fee, document_type_weighted_index_levels,
};
use crate::drive::document::expiration::{DocumentExpirationEntry, RemovedExpiredDocuments};
use crate::drive::document::paths::{
    contract_document_type_path_vec, contract_documents_primary_key_path,
};
use crate::drive::Drive;
use crate::util::grove_operations::DirectQueryType;
use crate::util::object_size_info::DocumentInfo::DocumentRefInfo;
use crate::util::object_size_info::{DocumentAndContractInfo, OwnedDocumentInfo};
use crate::util::storage_flags::StorageFlags;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::config::v1::DataContractConfigSettersV1;
use dpp::data_contract::config::DataContractConfig;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::DocumentPropertyType;
use dpp::data_contract::schema::DataContractSchemaMethodsV0;
use dpp::data_contract::DataContractFactory;
use dpp::document::serialization_traits::DocumentPlatformConversionMethodsV0;
use dpp::document::{Document, DocumentV0, DocumentV0Getters, DocumentV0Setters};
use dpp::fee::fee_result::{FeeResult, LifetimeStorageFees};
use dpp::platform_value::{platform_value, Identifier, Value};
use dpp::prelude::DataContract;
use dpp::version::PlatformVersion;
use grovedb::{Element, Error as GroveError};
use std::borrow::Cow;
use std::collections::BTreeMap;

const OWNER: [u8; 32] = [42; 32];
const START_MS: u64 = 1_700_000_000_000;
const TWO_WEEKS_S: u32 = 1_209_600;

/// A contract with a `note` type expiring after `ttl_seconds` and a `memo` type identical
/// but for the `ttl`, both with two indexes.
fn contract_with_ttl(ttl_seconds: u32) -> DataContract {
    let note = |ttl: Option<u32>| {
        let mut schema = platform_value!({
            "type": "object",
            "documentsMutable": true,
            "properties": {
                "text": { "type": "string", "maxLength": 50, "position": 0 },
            },
            "indices": [
                { "name": "byOwner", "properties": [{ "$ownerId": "asc" }] },
                { "name": "byText", "properties": [{ "text": "asc" }] },
            ],
            "required": ["$createdAt", "text"],
            "additionalProperties": false,
        });
        if let Some(ttl) = ttl {
            schema
                .insert("ttl".to_string(), Value::U32(ttl))
                .expect("expected to set the ttl");
        }
        schema
    };
    DataContractFactory::new(PlatformVersion::latest().protocol_version)
        .expect("factory")
        .create_with_value_config(
            Identifier::from([9; 32]),
            0,
            platform_value!({ "note": note(Some(ttl_seconds)), "memo": note(None) }),
            None,
            None,
        )
        .expect("contract")
        .data_contract_owned()
}

fn setup(ttl_seconds: u32) -> (Drive, DataContract) {
    setup_contract(contract_with_ttl(ttl_seconds))
}

/// Puts another version of a contract into the state.
fn setup_again(drive: &Drive, contract: &DataContract) {
    let flags = StorageFlags::optional_default_as_cow();
    let block = BlockInfo::default();
    drive
        .apply_contract(
            contract,
            block,
            true,
            flags,
            None,
            PlatformVersion::latest(),
        )
        .expect("contract applies");
    drive.cache.data_contracts.clear();
}

/// A drive holding `contract`.
fn setup_contract(contract: DataContract) -> (Drive, DataContract) {
    let platform_version = PlatformVersion::latest();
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
        .expect("contract applies");
    (drive, contract)
}

fn note(marker: u8, created_at: u64, text: &str) -> Document {
    let mut id = [marker; 32];
    id[1..9].copy_from_slice(&created_at.to_be_bytes());
    Document::V0(DocumentV0 {
        id: Identifier::from(id),
        owner_id: Identifier::from(OWNER),
        properties: BTreeMap::from([("text".to_string(), Value::Text(text.to_string()))]),
        revision: Some(1),
        created_at: Some(created_at),
        ..Default::default()
    })
}

/// The storage flags a create or replace transition writes a document with: the owner's,
/// in the current epoch.
fn owner_flags() -> Option<Cow<'static, StorageFlags>> {
    Some(Cow::Owned(StorageFlags::new_single_epoch(0, Some(OWNER))))
}

fn block_at(time_ms: u64) -> BlockInfo {
    BlockInfo {
        time_ms,
        ..Default::default()
    }
}

/// Inserts `document` into `document_type_name` at its creation time, the way a create
/// transition does: with the owner's storage flags, which a type with a `ttl` must drop.
fn insert(
    drive: &Drive,
    contract: &DataContract,
    document_type_name: &str,
    document: &Document,
    apply: bool,
) -> FeeResult {
    insert_at_version(
        drive,
        contract,
        document_type_name,
        document,
        apply,
        PlatformVersion::latest(),
    )
}

/// [`insert`] under a given platform version, a changed fee schedule for one.
fn insert_at_version(
    drive: &Drive,
    contract: &DataContract,
    document_type_name: &str,
    document: &Document,
    apply: bool,
    platform_version: &PlatformVersion,
) -> FeeResult {
    drive
        .add_document_for_contract(
            DocumentAndContractInfo {
                owned_document_info: OwnedDocumentInfo {
                    document_info: DocumentRefInfo((document, owner_flags())),
                    owner_id: Some(OWNER),
                },
                contract,
                document_type: contract
                    .document_type_for_name(document_type_name)
                    .expect("document type"),
            },
            false,
            block_at(document.created_at().expect("created at")),
            apply,
            None,
            platform_version,
        )
        .expect("document inserts")
}

fn entry_element(drive: &Drive, expires_at_ms: u64, document_id: Identifier) -> Option<Element> {
    drive
        .grove_get_raw_optional(
            documents_expirations_at_time_path_vec(expires_at_ms)
                .as_slice()
                .into(),
            document_id.as_slice(),
            DirectQueryType::StatefulDirectQuery,
            None,
            &mut vec![],
            &PlatformVersion::latest().drive,
        )
        .unwrap_or(None)
}

fn stored_document(
    drive: &Drive,
    contract: &DataContract,
    document_type_name: &str,
    id: Identifier,
) -> Option<Element> {
    let path =
        contract_documents_primary_key_path(contract.id_ref().as_bytes(), document_type_name);
    drive
        .grove_get_raw_optional(
            (&path).into(),
            id.as_slice(),
            DirectQueryType::StatefulDirectQuery,
            None,
            &mut vec![],
            &PlatformVersion::latest().drive,
        )
        .expect("read")
}

fn expiry_tree_exists(drive: &Drive, expires_at_ms: u64) -> bool {
    drive
        .grove_get_raw_optional(
            documents_expirations_path_vec().as_slice().into(),
            &encode_expiration_time(expires_at_ms),
            DirectQueryType::StatefulDirectQuery,
            None,
            &mut vec![],
            &PlatformVersion::latest().drive,
        )
        .expect("read")
        .is_some()
}

fn remove_expired(drive: &Drive, time_ms: u64, limit: u16) -> RemovedExpiredDocuments {
    remove_expired_within(
        drive,
        time_ms,
        limit,
        PlatformVersion::latest()
            .system_limits
            .max_document_expiration_weight_per_block,
    )
}

fn remove_expired_within(
    drive: &Drive,
    time_ms: u64,
    limit: u16,
    weight_budget: u32,
) -> RemovedExpiredDocuments {
    let transaction = drive.grove.start_transaction();
    let removed = drive
        .remove_expired_documents(
            &block_at(time_ms),
            limit,
            weight_budget,
            Some(&transaction),
            PlatformVersion::latest(),
        )
        .expect("cleanup runs");
    drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .expect("commits");
    removed
}

#[test]
fn should_index_a_document_with_a_time_to_live_by_its_expiry() {
    let (drive, contract) = setup(TWO_WEEKS_S);
    let document = note(1, START_MS, "hello");
    insert(&drive, &contract, "note", &document, true);
    let expires_at = START_MS + u64::from(TWO_WEEKS_S) * 1000;

    let entry = entry_element(&drive, expires_at, document.id()).expect("the entry exists");
    let Element::Item(bytes, flags) = entry else {
        panic!("the entry must be an item");
    };
    assert_eq!(flags, None, "the entry carries no storage flags");
    assert_eq!(
        DocumentExpirationEntry::from_bytes(&bytes).expect("decodes"),
        DocumentExpirationEntry {
            contract_id: contract.id(),
            document_type_name: "note".to_string(),
        }
    );

    let platform_version = PlatformVersion::latest();
    let early = drive
        .fetch_expired_documents(expires_at - 1, 128, None, &mut vec![], platform_version)
        .expect("fetch");
    assert!(early.is_empty(), "nothing has expired a ms early");
    let due = drive
        .fetch_expired_documents(expires_at, 128, None, &mut vec![], platform_version)
        .expect("fetch");
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].document_id, document.id());
    assert_eq!(due[0].expires_at_ms, expires_at);

    // A document of the type without a `ttl` gets no entry.
    let memo = note(2, START_MS, "memo");
    insert(&drive, &contract, "memo", &memo, true);
    let due = drive
        .fetch_expired_documents(u64::MAX, 128, None, &mut vec![], platform_version)
        .expect("fetch");
    assert_eq!(due.len(), 1);
}

#[test]
fn should_store_a_document_with_a_time_to_live_without_storage_flags() {
    let (drive, contract) = setup(TWO_WEEKS_S);
    let document = note(1, START_MS, "hello");
    insert(&drive, &contract, "note", &document, true);
    let memo = note(2, START_MS, "hello");
    insert(&drive, &contract, "memo", &memo, true);

    let Some(Element::Item(_, flags)) = stored_document(&drive, &contract, "note", document.id())
    else {
        panic!("the document is stored as an item");
    };
    assert_eq!(flags, None, "the document carries no storage flags");
    let Some(Element::Item(_, memo_flags)) = stored_document(&drive, &contract, "memo", memo.id())
    else {
        panic!("the memo is stored as an item");
    };
    assert!(
        memo_flags.is_some(),
        "a document without a time to live keeps its owner's flags"
    );

    // Its index entries carry none either: the `byText` value tree it created and the
    // reference under it.
    let text_value_path: Vec<Vec<u8>> = {
        let mut path = contract_document_type_path_vec(contract.id_ref().as_bytes(), "note");
        path.push(b"text".to_vec());
        path
    };
    let value_tree = drive
        .grove_get_raw_optional(
            text_value_path.as_slice().into(),
            b"hello",
            DirectQueryType::StatefulDirectQuery,
            None,
            &mut vec![],
            &PlatformVersion::latest().drive,
        )
        .expect("read")
        .expect("the value tree exists");
    assert_eq!(value_tree.get_flags(), &None);
}

#[test]
fn should_delete_expired_documents_oldest_first_and_drop_their_trees() {
    let (drive, contract) = setup(TWO_WEEKS_S);
    let ttl_ms = u64::from(TWO_WEEKS_S) * 1000;
    let documents: Vec<Document> = (0..3u64)
        .map(|i| note(1 + i as u8, START_MS + i * 1000, &format!("note {i}")))
        .collect();
    for document in &documents {
        insert(&drive, &contract, "note", document, true);
    }

    // At the second document's expiry the first two go; the third stays.
    let removed = remove_expired(&drive, START_MS + 1000 + ttl_ms, 128);
    assert_eq!(
        removed,
        RemovedExpiredDocuments {
            deleted_documents: 2,
            orphaned_entries: 0,
        }
    );
    assert!(stored_document(&drive, &contract, "note", documents[0].id()).is_none());
    assert!(stored_document(&drive, &contract, "note", documents[1].id()).is_none());
    assert!(stored_document(&drive, &contract, "note", documents[2].id()).is_some());
    assert!(!expiry_tree_exists(&drive, START_MS + ttl_ms));
    assert!(!expiry_tree_exists(&drive, START_MS + 1000 + ttl_ms));
    assert!(expiry_tree_exists(&drive, START_MS + 2000 + ttl_ms));

    // Their index entries went with them: the text values of the deleted notes are gone.
    let mut text_path = contract_document_type_path_vec(contract.id_ref().as_bytes(), "note");
    text_path.push(b"text".to_vec());
    let value = |text: &str| {
        drive
            .grove_get_raw_optional(
                text_path.as_slice().into(),
                text.as_bytes(),
                DirectQueryType::StatefulDirectQuery,
                None,
                &mut vec![],
                &PlatformVersion::latest().drive,
            )
            .expect("read")
    };
    assert!(value("note 0").is_none());
    assert!(value("note 1").is_none());
    assert!(value("note 2").is_some());

    let removed = remove_expired(&drive, START_MS + 2000 + ttl_ms, 128);
    assert_eq!(removed.deleted_documents, 1);
    assert!(!expiry_tree_exists(&drive, START_MS + 2000 + ttl_ms));
}

#[test]
fn should_delete_at_most_the_limit_per_run_and_keep_a_partly_drained_tree() {
    let (drive, contract) = setup(TWO_WEEKS_S);
    let expires_at = START_MS + u64::from(TWO_WEEKS_S) * 1000;
    // Five documents created in one block expire together.
    for i in 0..5u8 {
        insert(
            &drive,
            &contract,
            "note",
            &note(10 + i, START_MS, &format!("same block {i}")),
            true,
        );
    }

    let first = remove_expired(&drive, expires_at, 2);
    assert_eq!(first.deleted_documents, 2);
    assert!(expiry_tree_exists(&drive, expires_at));

    let second = remove_expired(&drive, expires_at, 2);
    assert_eq!(second.deleted_documents, 2);
    assert!(expiry_tree_exists(&drive, expires_at));

    let third = remove_expired(&drive, expires_at, 2);
    assert_eq!(third.deleted_documents, 1);
    assert!(!expiry_tree_exists(&drive, expires_at));

    assert_eq!(
        remove_expired(&drive, expires_at, 2),
        RemovedExpiredDocuments::default()
    );
}

#[test]
fn should_remove_the_entry_when_the_owner_deletes_the_document() {
    let (drive, contract) = setup(TWO_WEEKS_S);
    let expires_at = START_MS + u64::from(TWO_WEEKS_S) * 1000;
    let document = note(1, START_MS, "hello");
    insert(&drive, &contract, "note", &document, true);

    let fee = drive
        .delete_document_for_contract(
            document.id(),
            &contract,
            "note",
            block_at(START_MS + 60_000),
            true,
            None,
            PlatformVersion::latest(),
        )
        .expect("the owner deletes");
    assert!(
        fee.fee_refunds.0.is_empty(),
        "a document with a time to live refunds nothing"
    );
    assert!(entry_element(&drive, expires_at, document.id()).is_none());
    // Its entry was the last of its expiry time, so the tree of that time went with it.
    assert!(!expiry_tree_exists(&drive, expires_at));
    assert_eq!(
        remove_expired(&drive, expires_at, 128),
        RemovedExpiredDocuments::default()
    );
}

#[test]
fn should_keep_the_tree_of_an_expiry_time_until_its_last_entry_goes() {
    let (drive, contract) = setup(TWO_WEEKS_S);
    let expires_at = START_MS + u64::from(TWO_WEEKS_S) * 1000;
    let first = note(1, START_MS, "first");
    let second = note(2, START_MS, "second");
    insert(&drive, &contract, "note", &first, true);
    insert(&drive, &contract, "note", &second, true);
    let delete = |document: &Document| {
        drive
            .delete_document_for_contract(
                document.id(),
                &contract,
                "note",
                block_at(START_MS + 60_000),
                true,
                None,
                PlatformVersion::latest(),
            )
            .expect("the owner deletes");
    };

    delete(&first);
    assert!(expiry_tree_exists(&drive, expires_at));
    assert!(entry_element(&drive, expires_at, second.id()).is_some());
    delete(&second);
    assert!(!expiry_tree_exists(&drive, expires_at));
}

#[test]
fn should_not_let_documents_deleted_early_delay_the_ones_that_expire() {
    // Each owner deletion takes its expiry time's tree with it, so the documents deleted
    // early leave nothing the cleanup would read ahead of a document that is due.
    let (drive, contract) = setup(TWO_WEEKS_S);
    let ttl_ms = u64::from(TWO_WEEKS_S) * 1000;
    let documents: Vec<Document> = (0..4u64)
        .map(|i| note(1 + i as u8, START_MS + i * 1000, &format!("note {i}")))
        .collect();
    for document in &documents {
        insert(&drive, &contract, "note", document, true);
    }
    for document in &documents[..3] {
        drive
            .delete_document_for_contract(
                document.id(),
                &contract,
                "note",
                block_at(START_MS + 60_000),
                true,
                None,
                PlatformVersion::latest(),
            )
            .expect("the owner deletes");
    }

    let removed = remove_expired(&drive, START_MS + 3000 + ttl_ms, 1);
    assert_eq!(removed.deleted_documents, 1);
    assert!(stored_document(&drive, &contract, "note", documents[3].id()).is_none());
}

#[test]
fn should_keep_the_expiry_and_the_flagless_storage_when_a_document_is_replaced() {
    let (drive, contract) = setup(TWO_WEEKS_S);
    let expires_at = START_MS + u64::from(TWO_WEEKS_S) * 1000;
    let document = note(1, START_MS, "hello");
    insert(&drive, &contract, "note", &document, true);

    let mut replaced = document.clone();
    replaced.set("text", Value::Text("a longer text than before".to_string()));
    replaced.bump_revision();
    let platform_version = PlatformVersion::latest();
    drive
        .update_document_for_contract(
            &replaced,
            &contract,
            contract.document_type_for_name("note").expect("type"),
            Some(OWNER),
            block_at(START_MS + 3_600_000),
            true,
            owner_flags(),
            None,
            platform_version,
        )
        .expect("the document is replaced");

    let Some(Element::Item(_, flags)) = stored_document(&drive, &contract, "note", document.id())
    else {
        panic!("the document is stored as an item");
    };
    assert_eq!(flags, None, "a replace does not add storage flags");
    assert!(entry_element(&drive, expires_at, document.id()).is_some());

    let removed = remove_expired(&drive, expires_at, 128);
    assert_eq!(removed.deleted_documents, 1);
    assert!(stored_document(&drive, &contract, "note", document.id()).is_none());
}

#[test]
fn should_delete_an_expired_document_its_owner_may_not_delete() {
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let contract = DataContractFactory::new(platform_version.protocol_version)
        .expect("factory")
        .create_with_value_config(
            Identifier::from([9; 32]),
            0,
            platform_value!({ "note": {
                "type": "object",
                "canBeDeleted": false,
                "documentsMutable": false,
                "ttl": 3600,
                "properties": { "text": { "type": "string", "maxLength": 50, "position": 0 } },
                "required": ["$createdAt", "text"],
                "additionalProperties": false,
            }}),
            None,
            None,
        )
        .expect("contract")
        .data_contract_owned();
    drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            platform_version,
        )
        .expect("contract applies");
    let mut document = note(1, START_MS, "permanent to its owner");
    document.set_revision(None);
    insert(&drive, &contract, "note", &document, true);

    let removed = remove_expired(&drive, START_MS + 3_600_000, 128);
    assert_eq!(removed.deleted_documents, 1);
    assert!(stored_document(&drive, &contract, "note", document.id()).is_none());
}

#[test]
fn should_remove_an_entry_whose_document_is_gone() {
    let (drive, contract) = setup(TWO_WEEKS_S);
    let expires_at = START_MS + 5_000;
    // An entry no document stands behind, as a bug could leave: the cleanup must not fail
    // the block, only drop the entry and its tree.
    let transaction = drive.grove.start_transaction();
    let platform_version = PlatformVersion::latest();
    let mut operations = vec![];
    drive
        .add_document_expiration_operations(
            Some([77; 32]),
            &DocumentExpirationEntry {
                contract_id: contract.id(),
                document_type_name: "note".to_string(),
            },
            expires_at,
            &mut None,
            &mut None,
            Some(&transaction),
            &mut operations,
            platform_version,
        )
        .expect("queued");
    drive
        .apply_batch_low_level_drive_operations(
            None,
            Some(&transaction),
            operations,
            &mut vec![],
            &platform_version.drive,
        )
        .expect("applied");
    drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .expect("commits");

    assert_eq!(
        remove_expired(&drive, expires_at, 128),
        RemovedExpiredDocuments {
            deleted_documents: 0,
            orphaned_entries: 1,
        }
    );
    assert!(!expiry_tree_exists(&drive, expires_at));
}

#[test]
fn should_remove_an_orphaned_entry_and_a_document_of_one_expiry_time_with_their_tree() {
    // Both removals share the block's batch, each built against the other: the second sees
    // the first's queued removal, so the tree of the time goes with the last entry.
    let (drive, contract) = setup(TWO_WEEKS_S);
    let expires_at = START_MS + u64::from(TWO_WEEKS_S) * 1000;
    // Ids sort by their first byte: the orphan's, 1, is read before the document's, 2.
    let document = note(2, START_MS, "live");
    insert(&drive, &contract, "note", &document, true);
    let transaction = drive.grove.start_transaction();
    let platform_version = PlatformVersion::latest();
    let mut operations = vec![];
    drive
        .add_document_expiration_operations(
            Some([1; 32]),
            &DocumentExpirationEntry {
                contract_id: contract.id(),
                document_type_name: "note".to_string(),
            },
            expires_at,
            &mut None,
            &mut None,
            Some(&transaction),
            &mut operations,
            platform_version,
        )
        .expect("queued");
    drive
        .apply_batch_low_level_drive_operations(
            None,
            Some(&transaction),
            operations,
            &mut vec![],
            &platform_version.drive,
        )
        .expect("applied");
    drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .expect("commits");

    assert_eq!(
        remove_expired(&drive, expires_at, 128),
        RemovedExpiredDocuments {
            deleted_documents: 1,
            orphaned_entries: 1,
        }
    );
    assert!(stored_document(&drive, &contract, "note", document.id()).is_none());
    assert!(!expiry_tree_exists(&drive, expires_at));
}

/// A contract whose `tally` type expires after `TWO_WEEKS_S` and sums `amount`
/// (`documentsSummable`), an `i64` (the contract does not size its integers) kept at 0 or
/// above by its `minimum`.
fn never_negative_summed_contract() -> DataContract {
    let platform_version = PlatformVersion::latest();
    let mut config =
        DataContractConfig::default_for_version(platform_version).expect("default config");
    config.set_sized_integer_types_enabled(false);
    DataContractFactory::new(platform_version.protocol_version)
        .expect("factory")
        .create(
            Identifier::from([9; 32]),
            0,
            platform_value!({
                "tally": {
                    "type": "object",
                    "ttl": TWO_WEEKS_S,
                    "documentsSummable": "amount",
                    "properties": {
                        "amount": { "type": "integer", "minimum": 0, "position": 0 },
                    },
                    "required": ["$createdAt", "amount"],
                    "additionalProperties": false,
                },
            }),
            Some(config),
            None,
        )
        .expect("an expiring type summing values that are never negative registers")
        .data_contract_owned()
}

fn tally(marker: u8, created_at: u64, amount: i64) -> Document {
    let mut id = [marker; 32];
    id[1..9].copy_from_slice(&created_at.to_be_bytes());
    Document::V0(DocumentV0 {
        id: Identifier::from(id),
        owner_id: Identifier::from(OWNER),
        properties: BTreeMap::from([("amount".to_string(), Value::I64(amount))]),
        revision: Some(1),
        created_at: Some(created_at),
        ..Default::default()
    })
}

#[test]
fn should_expire_values_that_are_never_negative_from_the_largest_sum() {
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let contract = never_negative_summed_contract();
    drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            platform_version,
        )
        .expect("contract applies");
    let ttl_ms = u64::from(TWO_WEEKS_S) * 1000;
    let first = tally(1, START_MS, 1);
    let second = tally(2, START_MS + 1_000, i64::MAX - 1);
    insert(&drive, &contract, "tally", &first, true);
    insert(&drive, &contract, "tally", &second, true);

    // From a sum of `i64::MAX`, each removal only lowers it
    for (expires_at, document) in [
        (START_MS + ttl_ms, &first),
        (START_MS + 1_000 + ttl_ms, &second),
    ] {
        assert_eq!(
            remove_expired(&drive, expires_at, 128),
            RemovedExpiredDocuments {
                deleted_documents: 1,
                orphaned_entries: 0,
            }
        );
        assert!(stored_document(&drive, &contract, "tally", document.id()).is_none());
    }
}

#[test]
fn should_stop_the_cleanup_at_the_block_weight_budget() {
    // A note weighs 3: itself and its type's two single-property indexes.
    let (drive, contract) = setup(TWO_WEEKS_S);
    let expires_at = START_MS + u64::from(TWO_WEEKS_S) * 1000;
    for i in 0..5u8 {
        insert(
            &drive,
            &contract,
            "note",
            &note(10 + i, START_MS, &format!("same block {i}")),
            true,
        );
    }

    // 3 + 3 fits in 7, a third note would not.
    assert_eq!(
        remove_expired_within(&drive, expires_at, 128, 7).deleted_documents,
        2
    );
    // The first removal of a block always runs, however little the budget.
    assert_eq!(
        remove_expired_within(&drive, expires_at, 128, 1).deleted_documents,
        1
    );
    assert_eq!(remove_expired(&drive, expires_at, 128).deleted_documents, 2);
    assert!(!expiry_tree_exists(&drive, expires_at));
}

#[test]
fn should_estimate_a_change_without_the_deletion_its_creation_prepaid() {
    // A replace keeps the entry and the deletion its creation prepaid, so its dry run must
    // not count them: raising their price changes nothing.
    let platform_version = PlatformVersion::latest();
    let (drive, contract) = setup(TWO_WEEKS_S);
    let document = note(1, START_MS, "hello");
    insert(&drive, &contract, "note", &document, true);
    let mut replaced = document.clone();
    replaced.set("text", Value::Text("a longer text than before".to_string()));
    replaced.bump_revision();
    let estimate = |platform_version: &PlatformVersion| {
        drive
            .update_document_for_contract(
                &replaced,
                &contract,
                contract.document_type_for_name("note").expect("type"),
                Some(OWNER),
                block_at(START_MS + 60_000),
                false,
                owner_flags(),
                None,
                platform_version,
            )
            .expect("the replace is estimated")
    };
    let mut dearer_creation = platform_version.clone();
    dearer_creation
        .fee_version
        .document_ttl
        .cleanup_base_processing_cost += 1_000_000_000;
    dearer_creation
        .fee_version
        .document_ttl
        .cleanup_processing_cost_per_index_level += 1_000_000_000;
    assert_eq!(estimate(platform_version), estimate(&dearer_creation));
}

#[test]
fn should_prepay_the_deletion_of_the_bytes_a_change_adds() {
    let platform_version = PlatformVersion::latest();
    let mut free_bytes = platform_version.clone();
    free_bytes
        .fee_version
        .document_ttl
        .cleanup_processing_cost_per_document_byte = 0;
    let document = note(1, START_MS, "hello");
    let mut replaced = document.clone();
    replaced.set("text", Value::Text("a longer text than before".to_string()));
    replaced.bump_revision();
    let replace_fee = |platform_version: &PlatformVersion| {
        let (drive, contract) = setup(TWO_WEEKS_S);
        insert(&drive, &contract, "note", &document, true);
        let note_type = contract.document_type_for_name("note").expect("type");
        let added_bytes = replaced
            .serialize(note_type, &contract, platform_version)
            .expect("serializes")
            .len()
            - document
                .serialize(note_type, &contract, platform_version)
                .expect("serializes")
                .len();
        let fee = drive
            .update_document_for_contract(
                &replaced,
                &contract,
                note_type,
                Some(OWNER),
                block_at(START_MS + 60_000),
                true,
                owner_flags(),
                None,
                platform_version,
            )
            .expect("the replace runs");
        (fee, added_bytes as u64)
    };
    let (fee, added_bytes) = replace_fee(platform_version);
    let (without_prepay, _) = replace_fee(&free_bytes);
    assert!(added_bytes > 0);
    assert_eq!(
        fee.processing_fee - without_prepay.processing_fee,
        added_bytes
            * platform_version
                .fee_version
                .document_ttl
                .cleanup_processing_cost_per_document_byte
    );
}

#[test]
fn should_pay_a_short_lived_document_over_its_epoch_and_prepay_its_deletion() {
    let platform_version = PlatformVersion::latest();
    let (drive, contract) = setup(3_600);
    let note_fee = insert(&drive, &contract, "note", &note(1, START_MS, "hello"), true);
    let memo_fee = insert(&drive, &contract, "memo", &note(2, START_MS, "hello"), true);

    // An hour lives in one epoch: its whole storage fee is paid out over that epoch.
    assert!(note_fee.storage_fee > 0);
    assert_eq!(
        note_fee.lifetime_storage_fees,
        LifetimeStorageFees::from([(1, note_fee.storage_fee)])
    );
    assert!(memo_fee.storage_fee > 0);
    assert!(memo_fee.lifetime_storage_fees.is_empty());
    let note_type = contract.document_type_for_name("note").expect("type");
    let note_bytes = note(1, START_MS, "hello")
        .serialize(note_type, &contract, platform_version)
        .expect("serializes")
        .len() as u64;
    let cleanup_fee =
        document_expiration_cleanup_fee(note_type, note_bytes, &platform_version.fee_version)
            .expect("fee");
    let schedule = &platform_version.fee_version.document_ttl;
    assert_eq!(
        cleanup_fee,
        schedule.cleanup_base_processing_cost
            + 2 * schedule.cleanup_processing_cost_per_index_level
            + note_bytes * schedule.cleanup_processing_cost_per_document_byte,
        "two single-property indexes are two index levels, plus the document's bytes"
    );
    // The same create under a schedule whose deletion costs nothing: the difference is the
    // prepaid deletion, exactly.
    let mut free_deletion = platform_version.clone();
    free_deletion
        .fee_version
        .document_ttl
        .cleanup_base_processing_cost = 0;
    free_deletion
        .fee_version
        .document_ttl
        .cleanup_processing_cost_per_index_level = 0;
    free_deletion
        .fee_version
        .document_ttl
        .cleanup_processing_cost_per_document_byte = 0;
    let (other_drive, other_contract) = setup(3_600);
    let without_prepay = insert_at_version(
        &other_drive,
        &other_contract,
        "note",
        &note(1, START_MS, "hello"),
        true,
        &free_deletion,
    );
    assert_eq!(
        note_fee.processing_fee - without_prepay.processing_fee,
        cleanup_fee,
        "the processing fee carries the prepaid deletion"
    );
    assert!(
        note_fee.total_base_fee() < memo_fee.total_base_fee(),
        "an hour of storage costs less than perpetual storage"
    );
}

#[test]
fn should_pay_a_long_lived_document_over_the_epochs_it_lives() {
    let (drive, contract) = setup(31_536_000);
    let note_fee = insert(&drive, &contract, "note", &note(1, START_MS, "hello"), true);
    let memo_fee = insert(&drive, &contract, "memo", &note(2, START_MS, "hello"), true);
    let per_period = PlatformVersion::latest()
        .fee_version
        .document_ttl
        .credit_per_byte_per_period;
    // A year of 365 days is exactly 40 pricing periods, and epochs, of 9.125 days.
    assert!(note_fee.storage_fee > 0);
    assert_eq!(note_fee.storage_fee % (40 * per_period), 0);
    assert_eq!(
        note_fee.lifetime_storage_fees,
        LifetimeStorageFees::from([(40, note_fee.storage_fee)])
    );
    assert!(note_fee.storage_fee < memo_fee.storage_fee);
}

#[test]
fn should_estimate_at_least_what_a_document_with_a_time_to_live_costs() {
    for ttl in [3_600, TWO_WEEKS_S, 31_536_000] {
        let (drive, contract) = setup(ttl);
        let document = note(1, START_MS, "hello");
        let estimated = insert(&drive, &contract, "note", &document, false);
        let actual = insert(&drive, &contract, "note", &document, true);
        assert!(
            estimated.storage_fee >= actual.storage_fee,
            "ttl {ttl}: estimated storage {} below actual {}",
            estimated.storage_fee,
            actual.storage_fee
        );
        assert!(
            estimated.total_base_fee() >= actual.total_base_fee(),
            "ttl {ttl}: estimated {} below actual {}",
            estimated.total_base_fee(),
            actual.total_base_fee()
        );
    }
}

#[test]
fn should_estimate_at_least_what_replacing_a_document_with_a_time_to_live_costs() {
    let platform_version = PlatformVersion::latest();
    for ttl in [3_600, TWO_WEEKS_S, 31_536_000] {
        let (drive, contract) = setup(ttl);
        let document = note(1, START_MS, "hello");
        insert(&drive, &contract, "note", &document, true);
        let mut replaced = document.clone();
        replaced.set("text", Value::Text("a longer text than before".to_string()));
        replaced.bump_revision();
        let replace = |apply: bool| {
            drive
                .update_document_for_contract(
                    &replaced,
                    &contract,
                    contract.document_type_for_name("note").expect("type"),
                    Some(OWNER),
                    block_at(START_MS + 60_000),
                    apply,
                    owner_flags(),
                    None,
                    platform_version,
                )
                .expect("the replace runs")
        };
        let estimated = replace(false);
        let actual = replace(true);
        assert!(
            estimated.total_base_fee() >= actual.total_base_fee(),
            "ttl {ttl}: estimated {} below actual {}",
            estimated.total_base_fee(),
            actual.total_base_fee()
        );
    }
}

/// A contract with a `tagged` type expiring after `ttl_seconds`, whose two indexes name its
/// `tags` (at most 4 strings): first (`byTagTime`) and after the owner (`byOwnerTag`).
fn tagged_contract_with_ttl(ttl_seconds: u32) -> DataContract {
    DataContractFactory::new(PlatformVersion::latest().protocol_version)
        .expect("factory")
        .create_with_value_config(
            Identifier::from([9; 32]),
            0,
            platform_value!({ "tagged": {
                "type": "object",
                "documentsMutable": true,
                "ttl": ttl_seconds,
                "properties": {
                    "tags": {
                        "type": "array",
                        "maxItems": 4,
                        "items": { "type": "string", "minLength": 1, "maxLength": 10 },
                        "position": 0,
                    },
                },
                "indices": [
                    { "name": "byTagTime", "properties": [{ "tags": "asc" }, { "$createdAt": "asc" }] },
                    { "name": "byOwnerTag", "properties": [{ "$ownerId": "asc" }, { "tags": "asc" }] },
                ],
                "required": ["$createdAt"],
                "additionalProperties": false,
            }}),
            None,
            None,
        )
        .expect("contract")
        .data_contract_owned()
}

fn tagged(marker: u8, created_at: u64, tags: &[&str]) -> Document {
    let mut id = [marker; 32];
    id[1..9].copy_from_slice(&created_at.to_be_bytes());
    Document::V0(DocumentV0 {
        id: Identifier::from(id),
        owner_id: Identifier::from(OWNER),
        properties: BTreeMap::from([(
            "tags".to_string(),
            Value::Array(
                tags.iter()
                    .map(|tag| Value::Text(tag.to_string()))
                    .collect(),
            ),
        )]),
        revision: Some(1),
        created_at: Some(created_at),
        ..Default::default()
    })
}

/// Whether the `tagged` type holds the index tree at `segments` below it. A missing
/// ancestor holds nothing, since a delete prunes the trees it empties.
fn tagged_index_tree_exists(drive: &Drive, contract: &DataContract, segments: &[&[u8]]) -> bool {
    let (key, parents) = segments.split_last().expect("a tree");
    let mut path = contract_document_type_path_vec(contract.id_ref().as_bytes(), "tagged");
    path.extend(parents.iter().map(|segment| segment.to_vec()));
    match drive
        .grove
        .has_raw(
            path.as_slice(),
            key,
            None,
            &PlatformVersion::latest().drive.grove_version,
        )
        .unwrap()
    {
        Ok(holds) => holds,
        Err(
            GroveError::PathNotFound(_)
            | GroveError::PathParentLayerNotFound(_)
            | GroveError::PathKeyNotFound(_),
        ) => false,
        Err(error) => panic!("reading {key:?} under {path:?}: {error}"),
    }
}

#[test]
fn should_prepay_the_cleanup_of_an_indexed_array_by_the_levels_its_elements_fan_out() {
    let platform_version = PlatformVersion::latest();
    let (drive, contract) = setup_contract(tagged_contract_with_ttl(TWO_WEEKS_S));
    let tagged_type = contract.document_type_for_name("tagged").expect("type");
    // `byTagTime` walks both its levels once per element (2 x 4), `byOwnerTag` the owner's
    // level once and the array's once per element (1 + 4).
    assert_eq!(document_type_weighted_index_levels(tagged_type), 13);

    let document = tagged(1, START_MS, &["a", "b"]);
    let fee = insert(&drive, &contract, "tagged", &document, true);
    let document_bytes = document
        .serialize(tagged_type, &contract, platform_version)
        .expect("serializes")
        .len() as u64;
    let schedule = &platform_version.fee_version.document_ttl;
    let cleanup_fee =
        document_expiration_cleanup_fee(tagged_type, document_bytes, &platform_version.fee_version)
            .expect("fee");
    assert_eq!(
        cleanup_fee,
        schedule.cleanup_base_processing_cost
            + 13 * schedule.cleanup_processing_cost_per_index_level
            + document_bytes * schedule.cleanup_processing_cost_per_document_byte
    );
    let mut free_deletion = platform_version.clone();
    free_deletion
        .fee_version
        .document_ttl
        .cleanup_base_processing_cost = 0;
    free_deletion
        .fee_version
        .document_ttl
        .cleanup_processing_cost_per_index_level = 0;
    free_deletion
        .fee_version
        .document_ttl
        .cleanup_processing_cost_per_document_byte = 0;
    let (other_drive, other_contract) = setup_contract(tagged_contract_with_ttl(TWO_WEEKS_S));
    let without_prepay = insert_at_version(
        &other_drive,
        &other_contract,
        "tagged",
        &document,
        true,
        &free_deletion,
    );
    assert_eq!(
        fee.processing_fee - without_prepay.processing_fee,
        cleanup_fee,
        "the processing fee carries the prepaid deletion of every element's levels"
    );
}

#[test]
fn should_weigh_an_expiring_indexed_array_by_its_element_fan_out() {
    // A tagged document weighs 14: itself and its type's 13 weighted index levels.
    let (drive, contract) = setup_contract(tagged_contract_with_ttl(TWO_WEEKS_S));
    let expires_at = START_MS + u64::from(TWO_WEEKS_S) * 1000;
    for i in 0..4u8 {
        insert(
            &drive,
            &contract,
            "tagged",
            &tagged(10 + i, START_MS, &["a", "b", "c", "d"]),
            true,
        );
    }

    // 14 + 14 passes 27: only the block's first removal runs.
    assert_eq!(
        remove_expired_within(&drive, expires_at, 128, 27).deleted_documents,
        1
    );
    // 14 + 14 fits in 28, a third document would not.
    assert_eq!(
        remove_expired_within(&drive, expires_at, 128, 28).deleted_documents,
        2
    );
    assert_eq!(remove_expired(&drive, expires_at, 128).deleted_documents, 1);
    assert!(!expiry_tree_exists(&drive, expires_at));
}

/// From protocol version 18 on a document weighs only the levels that it can have with its own values,
/// whichever version it was written at, and whatever its type allows by the time it expires.
#[test]
fn should_weigh_an_expired_document_by_what_it_has() {
    let versions = [17, 18].map(|version| PlatformVersion::get(version).expect("version"));
    let contract_with = |most_tags: u32| {
        let schemas = platform_value!({ "note": {
            "type": "object", "documentsMutable": true, "ttl": TWO_WEEKS_S,
            "properties": {
                "group": { "type": "string", "maxLength": 20, "position": 0 },
                "tags": {
                    "type": "array", "maxItems": most_tags, "position": 1,
                    "items": { "type": "string", "minLength": 1, "maxLength": 10 },
                },
            },
            "indices": [
                {
                    "name": "byGroup", "skipIfAbsent": true,
                    "timeRange": { "on": "$createdAt", "range": 3, "step": 1 },
                    "properties": [{ "$createdAt": "asc" }, { "group": "asc" }],
                },
                { "name": "byTag", "properties": [{ "tags": "asc" }, { "$createdAt": "asc" }] },
            ],
            "required": ["$createdAt"],
            "additionalProperties": false,
        } });
        let factory = DataContractFactory::new(17).expect("factory");
        let id = Identifier::from([9; 32]);
        let contract = factory.create_with_value_config(id, 0, schemas, None, None);
        contract.expect("contract").data_contract_owned()
    };
    // The index by group is over three windows. The one by tags has two levels for each tag.
    for (names, own) in [
        (&[][..], 1),
        (&["group"], 1 + 6),
        (&["tags"], 1 + 2),
        (&["group", "tags"], 1 + 6 + 2),
    ] {
        for written_at in versions {
            for tags_later in [4, 6] {
                let (drive, contract) = setup_contract(contract_with(4));
                for marker in 0..3 {
                    let mut document = tagged(marker, START_MS, &[]);
                    let values = names.iter().map(|name| {
                        let text = Value::Text("a".to_string());
                        let value = match *name {
                            "tags" => Value::Array(vec![text]),
                            _ => text,
                        };
                        (name.to_string(), value)
                    });
                    document.set_properties(values.collect());
                    insert_at_version(&drive, &contract, "note", &document, true, written_at);
                }
                if tags_later != 4 {
                    let mut changed = contract_with(tags_later);
                    changed.set_version(2);
                    setup_again(&drive, &changed);
                }
                let of_the_type = 1 + 6 + 2 * tags_later;
                for (version, weight) in versions.into_iter().zip([of_the_type, own]) {
                    for (budget, count) in [(2 * weight, 2), (3 * weight - 1, 2), (3 * weight, 3)] {
                        let transaction = drive.grove.start_transaction();
                        let removed = drive.remove_expired_documents(
                            &block_at(START_MS + u64::from(TWO_WEEKS_S) * 1000),
                            128,
                            budget,
                            Some(&transaction),
                            version,
                        );
                        let removed = removed.expect("cleanup runs").deleted_documents;
                        let version = version.protocol_version;
                        assert_eq!(
                            removed, count,
                            "{names:?}, {tags_later}, {budget} in {version}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn should_delete_every_element_entry_of_an_expired_document() {
    let (drive, contract) = setup_contract(tagged_contract_with_ttl(TWO_WEEKS_S));
    let expires_at = START_MS + u64::from(TWO_WEEKS_S) * 1000;
    let document = tagged(1, START_MS, &["a", "b", "c"]);
    insert(&drive, &contract, "tagged", &document, true);
    let element_trees = |tag: &str| {
        [
            tagged_index_tree_exists(&drive, &contract, &[b"tags", tag.as_bytes()]),
            tagged_index_tree_exists(
                &drive,
                &contract,
                &[b"$ownerId", &OWNER, b"tags", tag.as_bytes()],
            ),
        ]
    };
    for tag in ["a", "b", "c"] {
        assert_eq!(element_trees(tag), [true, true], "element {tag} is entered");
    }

    assert_eq!(remove_expired(&drive, expires_at, 128).deleted_documents, 1);
    assert!(stored_document(&drive, &contract, "tagged", document.id()).is_none());
    for tag in ["a", "b", "c"] {
        assert_eq!(
            element_trees(tag),
            [false, false],
            "element {tag} is removed"
        );
    }
}

#[test]
fn should_estimate_at_least_what_shrinking_an_expiring_array_costs() {
    // A replace that drops elements removes their entries from both indexes, more than
    // it writes: its estimate still covers it.
    let platform_version = PlatformVersion::latest();
    let (drive, contract) = setup_contract(tagged_contract_with_ttl(TWO_WEEKS_S));
    let mut document = tagged(1, START_MS, &["a", "b", "c", "d"]);
    insert(&drive, &contract, "tagged", &document, true);
    for (revision, tags) in [(2, vec!["a"]), (3, vec![])] {
        document.set(
            "tags",
            Value::Array(
                tags.iter()
                    .map(|tag| Value::Text(tag.to_string()))
                    .collect(),
            ),
        );
        document.set_revision(Some(revision));
        let replace = |apply: bool| {
            drive
                .update_document_for_contract(
                    &document,
                    &contract,
                    contract.document_type_for_name("tagged").expect("type"),
                    Some(OWNER),
                    block_at(START_MS + 60_000),
                    apply,
                    owner_flags(),
                    None,
                    platform_version,
                )
                .expect("the replace runs")
        };
        let estimated = replace(false);
        let actual = replace(true);
        assert!(
            estimated.total_base_fee() >= actual.total_base_fee(),
            "to {tags:?}: estimated {} below actual {}",
            estimated.total_base_fee(),
            actual.total_base_fee()
        );
        assert!(
            estimated.processing_fee >= actual.processing_fee,
            "to {tags:?}: estimated processing {} below actual {}",
            estimated.processing_fee,
            actual.processing_fee
        );
    }
}

/// A `ttl` type `page` whose object `metadata` lists its members out of position order (`slug`
/// at 2, `title` at 0, `description` at 1), indexed by `metadata.slug`, with the members
/// `required` names, built at `platform_version` (which must register it).
fn page_listing_its_object_out_of_position_order(
    required: &[&str],
    platform_version: &PlatformVersion,
) -> DataContract {
    let member = |name: &str, position: u64| {
        (
            Value::Text(name.to_string()),
            platform_value!({ "type": "string", "maxLength": 20, "position": position }),
        )
    };
    let metadata = Value::Map(vec![
        (Value::Text("type".into()), Value::Text("object".into())),
        (
            Value::Text("properties".into()),
            Value::Map(vec![
                member("slug", 2),
                member("title", 0),
                member("description", 1),
            ]),
        ),
        (
            Value::Text("required".into()),
            Value::Array(
                required
                    .iter()
                    .map(|name| Value::Text(name.to_string()))
                    .collect(),
            ),
        ),
        (
            Value::Text("additionalProperties".into()),
            Value::Bool(false),
        ),
        (Value::Text("position".into()), Value::U64(0)),
    ]);
    let page = Value::Map(vec![
        (Value::Text("type".into()), Value::Text("object".into())),
        (Value::Text("documentsMutable".into()), Value::Bool(true)),
        (Value::Text("ttl".into()), Value::U32(TWO_WEEKS_S)),
        (
            Value::Text("properties".into()),
            Value::Map(vec![(Value::Text("metadata".into()), metadata)]),
        ),
        (
            Value::Text("indices".into()),
            platform_value!([{ "name": "bySlug", "properties": [{ "metadata.slug": "asc" }] }]),
        ),
        (
            Value::Text("required".into()),
            platform_value!(["$createdAt", "metadata"]),
        ),
        (
            Value::Text("additionalProperties".into()),
            Value::Bool(false),
        ),
    ]);
    DataContractFactory::new(platform_version.protocol_version)
        .expect("expected a contract factory")
        .create_with_value_config(
            Identifier::from([7; 32]),
            0,
            Value::Map(vec![(Value::Text("page".into()), page)]),
            None,
            None,
        )
        .expect("expected the contract to register")
        .data_contract_owned()
}

/// A document stored under protocol version 14 is read as it was written after protocol
/// version 15 activates, also when its object's `properties` map lists the members out of
/// their `position` order: an object is stored in map order at every protocol version. The
/// cleanup of an expired document of such a type, indexed by a member of the object, deletes
/// it, where a read in another member order would look for the wrong index entry and fail the
/// block, or not decode the document at all.
#[test]
fn should_expire_a_document_stored_at_protocol_version_14_whose_object_is_out_of_position_order() {
    let protocol_version_14 = PlatformVersion::get(14).expect("expected protocol version 14");
    let latest = PlatformVersion::latest();
    for required in [
        &[][..],
        &["slug", "title", "description"][..],
        &["slug"][..],
    ] {
        let contract = page_listing_its_object_out_of_position_order(required, protocol_version_14);
        let drive = setup_drive_with_initial_state_structure(Some(protocol_version_14));
        drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                None,
                None,
                protocol_version_14,
            )
            .expect("the contract applies at protocol version 14");
        let mut id = [5u8; 32];
        id[1..9].copy_from_slice(&START_MS.to_be_bytes());
        let document = Document::V0(DocumentV0 {
            id: Identifier::from(id),
            owner_id: Identifier::from(OWNER),
            properties: BTreeMap::from([(
                "metadata".to_string(),
                Value::Map(vec![
                    (Value::Text("slug".into()), Value::Text("the-slug".into())),
                    (Value::Text("title".into()), Value::Text("the-title".into())),
                    (
                        Value::Text("description".into()),
                        Value::Text("the-desc".into()),
                    ),
                ]),
            )]),
            revision: Some(1),
            created_at: Some(START_MS),
            ..Default::default()
        });
        insert_at_version(
            &drive,
            &contract,
            "page",
            &document,
            true,
            protocol_version_14,
        );
        drive.cache.data_contracts.clear();

        let transaction = drive.grove.start_transaction();
        let removed = drive
            .remove_expired_documents(
                &block_at(START_MS + u64::from(TWO_WEEKS_S) * 1000),
                128,
                latest
                    .system_limits
                    .max_document_expiration_weight_per_block,
                Some(&transaction),
                latest,
            )
            .unwrap_or_else(|error| {
                panic!("required {required:?}: the cleanup must not fail: {error:?}")
            });
        assert_eq!(
            (removed.deleted_documents, removed.orphaned_entries),
            (1, 0),
            "required {required:?}: the stored document is read as written and deleted"
        );
        drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("commits");
        assert!(
            stored_document(&drive, &contract, "page", Identifier::from(id)).is_none(),
            "required {required:?}: the document is gone"
        );
    }
}

/// A document stored under protocol version 14 in an object that lists its members out of
/// their `position` order reads back with its values after an update applied at protocol
/// version 15 appends a member to the object at its next free position: the object is stored
/// in map order before and after, and the appended member reads as absent. Whether such an
/// update is admitted is DPP's to judge (contract `validate_update` 2, whose tests pin an
/// existing object gaining a member at its next free position); Drive's tests do not build it.
#[test]
fn should_read_a_document_stored_at_protocol_version_14_after_its_object_gains_a_member_at_15() {
    let protocol_version_14 = PlatformVersion::get(14).expect("expected protocol version 14");
    let latest = PlatformVersion::latest();
    let contract = page_listing_its_object_out_of_position_order(&[], protocol_version_14);
    let drive = setup_drive_with_initial_state_structure(Some(protocol_version_14));
    drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            None,
            None,
            protocol_version_14,
        )
        .expect("the contract applies at protocol version 14");
    let mut id = [6u8; 32];
    id[1..9].copy_from_slice(&START_MS.to_be_bytes());
    let metadata = Value::Map(vec![
        (Value::Text("slug".into()), Value::Text("the-slug".into())),
        (Value::Text("title".into()), Value::Text("the-title".into())),
        (
            Value::Text("description".into()),
            Value::Text("the-desc".into()),
        ),
    ]);
    let document = Document::V0(DocumentV0 {
        id: Identifier::from(id),
        owner_id: Identifier::from(OWNER),
        properties: BTreeMap::from([("metadata".to_string(), metadata.clone())]),
        revision: Some(1),
        created_at: Some(START_MS),
        ..Default::default()
    });
    insert_at_version(
        &drive,
        &contract,
        "page",
        &document,
        true,
        protocol_version_14,
    );
    drive.cache.data_contracts.clear();

    let mut page = contract
        .document_type_for_name("page")
        .expect("document type")
        .schema()
        .clone();
    let Some(Value::Map(object)) = page
        .get_optional_value_at_path("properties.metadata")
        .ok()
        .flatten()
        .cloned()
    else {
        panic!("expected the object metadata");
    };
    let object = object
        .into_iter()
        .map(|(key, value)| match (key.as_text(), value) {
            (Some("properties"), Value::Map(mut members)) => {
                members.push((
                    Value::Text("extra".into()),
                    platform_value!({ "type": "string", "maxLength": 20, "position": 3 }),
                ));
                (key, Value::Map(members))
            }
            (_, value) => (key, value),
        })
        .collect();
    page.set_value_at_full_path("properties.metadata", Value::Map(object))
        .expect("expected the object to be replaced");
    let mut updated = contract.clone();
    updated.set_version(2);
    updated
        .set_document_schema("page", page, true, &mut Vec::new(), latest)
        .expect("the updated type parses at the latest protocol version");
    drive
        .apply_contract(&updated, BlockInfo::default(), true, None, None, latest)
        .expect("the update applies at the latest protocol version");
    drive.cache.data_contracts.clear();

    let persisted = drive
        .get_contract_with_fetch_info(updated.id().to_buffer(), false, None, latest)
        .expect("the contract fetches")
        .expect("the updated contract is stored");
    let persisted = &persisted.contract;
    assert_eq!(persisted.version(), 2, "Drive holds the updated contract");
    let page_type = persisted
        .document_type_for_name("page")
        .expect("document type");
    let Some(DocumentPropertyType::Object(members)) = page_type
        .properties()
        .get("metadata")
        .map(|property| &property.property_type)
    else {
        panic!("expected the object metadata");
    };
    assert_eq!(
        members.keys().map(String::as_str).collect::<Vec<_>>(),
        ["slug", "title", "description", "extra"],
        "the persisted type keeps the stored map order and appends the member"
    );
    let Some(Element::Item(bytes, _)) =
        stored_document(&drive, persisted, "page", Identifier::from(id))
    else {
        panic!("expected the stored document");
    };
    let read = Document::from_bytes(&bytes, page_type, latest)
        .expect("the document stored at 14 decodes with the persisted type");
    assert_eq!(read.properties().get("metadata"), Some(&metadata));
}
