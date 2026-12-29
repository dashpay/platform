//! A draw that cannot write one of its documents: which errors leave the document out and which
//! end the draw, and that nothing of a document left out stays behind.

use super::follows_from_the_document;
use crate::drive::document::draw_random_document_properties::{
    RandomDocumentDraws, RandomDocumentRequest,
};
use crate::drive::Drive;
use crate::error::cache::CacheError;
use crate::error::contract::DataContractError as DriveDataContractError;
use crate::error::document::DocumentError;
use crate::error::drive::DriveError;
use crate::error::fee::FeeError;
use crate::error::identity::IdentityError;
use crate::error::proof::ProofError;
use crate::error::query::QuerySyntaxError;
use crate::error::Error;
use crate::util::object_size_info::DocumentInfo::DocumentRefInfo;
use crate::util::object_size_info::{DocumentAndContractInfo, OwnedDocumentInfo};
use crate::util::storage_flags::StorageFlags;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
use dpp::data_contract::errors::DataContractError;
use dpp::data_contract::DataContract;
use dpp::document::{Document, DocumentV0, DocumentV0Getters};
use dpp::platform_value::{platform_value, Value};
use dpp::prelude::Identifier;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use grovedb::Transaction;
use grovedb_epoch_based_storage_flags::error::StorageFlagsError;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::BTreeMap;

const OWNER: [u8; 32] = [42; 32];
const SEED: [u8; 96] = [7; 96];

thread_local! {
    /// The documents whose write fails after it was applied, each with the error it fails with.
    static FAILING: RefCell<BTreeMap<Identifier, fn() -> Error>> = const { RefCell::new(BTreeMap::new()) };
}

/// Fails the write of `document_id`, once applied, if a test asked for it.
pub(super) fn fail_written(document_id: Identifier) -> Result<(), Error> {
    FAILING.with_borrow(|failing| match failing.get(&document_id) {
        Some(error) => Err(error()),
        None => Ok(()),
    })
}

/// Runs `draw` with the writes of `documents` failing with `error`.
fn failing<T>(documents: &[Identifier], error: fn() -> Error, draw: impl FnOnce() -> T) -> T {
    FAILING.set(documents.iter().map(|id| (*id, error)).collect());
    let result = draw();
    FAILING.take();
    result
}

fn refused_batch() -> Error {
    grovedb::Error::InvalidBatchOperation("a tree is written and deleted").into()
}

fn no_encoding() -> Error {
    ProtocolError::DataContractError(DataContractError::MissingRequiredKey("meta".to_string()))
        .into()
}

/// Cards with a drawn rarity, in indexes the draw adds entries to and refreshes, over windows
/// that expire with the trees below them included.
fn contract(platform_version: &PlatformVersion) -> DataContract {
    let window =
        platform_value!({ "on": "$createdAt", "range": 7_200, "step": 3_600, "ttl": 7_200 });
    DataContract::from_value(
        platform_value!({
            "$formatVersion": "1",
            "id": Identifier::from([9; 32]),
            "ownerId": Identifier::from(OWNER),
            "version": 1u32,
            "documentSchemas": { "card": {
                "type": "object",
                "documentsMutable": false,
                "properties": {
                    "name": { "type": "string", "maxLength": 32, "position": 0 },
                    "rarity": {
                        "type": "u8", "minimum": 1, "maximum": 100, "position": 1,
                        "generatedFrom": { "function": "sys.random.uniform", "params": [] }
                    }
                },
                "indices": [
                    { "name": "byName", "properties": [{ "name": "asc" }] },
                    {
                        "name": "byRarity", "properties": [{ "rarity": "asc" }],
                        "skipIfAbsent": ["rarity"],
                        "countable": "countable", "rangeCountable": true, "rankedCountable": true
                    },
                    {
                        "name": "byWindowAndRarity",
                        "properties": [{ "$createdAt": "asc" }, { "rarity": "asc" }],
                        "timeRange": window.clone(), "skipIfAbsent": ["rarity"]
                    },
                    {
                        "name": "byWindowAndName",
                        "properties": [{ "$createdAt": "asc" }, { "name": "asc" }],
                        "timeRange": window
                    }
                ],
                "required": ["name", "$createdAt"],
                "additionalProperties": false
            }}
        }),
        true,
        platform_version,
    )
    .expect("the contract is valid")
}

fn apply(drive: &Drive, contract: &DataContract, platform_version: &PlatformVersion) {
    drive
        .apply_contract(
            contract,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            platform_version,
        )
        .expect("contract applies");
}

/// Five cards that wait for their rarity, and the request for each.
fn waiting(platform_version: &PlatformVersion) -> (Drive, Vec<RandomDocumentRequest>) {
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let contract = contract(platform_version);
    apply(&drive, &contract, platform_version);
    let requests = (1..=5u8)
        .map(|marker| {
            let document = Document::V0(DocumentV0 {
                id: Identifier::from([marker; 32]),
                owner_id: Identifier::from(OWNER),
                properties: BTreeMap::from([(
                    "name".to_string(),
                    Value::Text(format!("card {}", marker / 2)),
                )]),
                created_at: Some(0),
                ..Default::default()
            });
            drive
                .add_document_for_contract(
                    DocumentAndContractInfo {
                        owned_document_info: OwnedDocumentInfo {
                            document_info: DocumentRefInfo((
                                &document,
                                Some(Cow::Owned(StorageFlags::new_single_epoch(0, Some(OWNER)))),
                            )),
                            owner_id: Some(OWNER),
                        },
                        contract: &contract,
                        document_type: contract.document_type_for_name("card").expect("card"),
                    },
                    false,
                    BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("the document inserts");
            RandomDocumentRequest {
                contract_id: contract.id(),
                document_type_name: "card".to_string(),
                document_id: document.id(),
            }
        })
        .collect();
    (drive, requests)
}

/// What a draw of `requests` in a transaction of its own does, and the root hash it leaves.
fn draw(
    drive: &Drive,
    requests: &[RandomDocumentRequest],
    platform_version: &PlatformVersion,
) -> (Result<RandomDocumentDraws, Error>, [u8; 32]) {
    let transaction = drive.grove.start_transaction();
    let draws = drive.draw_random_document_properties(
        &SEED,
        requests,
        &BlockInfo::default(),
        Some(&transaction),
        platform_version,
    );
    (draws, root_hash(drive, &transaction, platform_version))
}

fn root_hash(
    drive: &Drive,
    transaction: &Transaction,
    platform_version: &PlatformVersion,
) -> [u8; 32] {
    drive
        .grove
        .root_hash(Some(transaction), &platform_version.drive.grove_version)
        .unwrap()
        .expect("the root hash is there")
}

#[test]
fn should_leave_nothing_of_a_document_it_cannot_write() {
    let platform_version = PlatformVersion::latest();
    let (drive, requests) = waiting(platform_version);
    let ids: Vec<Identifier> = requests.iter().map(|one| one.document_id).collect();
    let before = root_hash(&drive, &drive.grove.start_transaction(), platform_version);
    for left_out in [&ids[..1], &ids[2..3], &ids[4..], &ids[1..4], &ids[..]] {
        let (written, refused): (Vec<_>, Vec<_>) = requests
            .iter()
            .cloned()
            .partition(|request| !left_out.contains(&request.document_id));
        let (draws, without) = draw(&drive, &written, platform_version);
        assert_eq!(draws.expect("the draw runs").drawn as usize, written.len());
        assert_eq!(without == before, written.is_empty());

        for error in [refused_batch, no_encoding] {
            let (draws, root_hash) = failing(left_out, error, || {
                draw(&drive, &requests, platform_version)
            });
            let draws = draws.expect("the draw goes on");
            assert_eq!(draws.drawn as usize, written.len());
            let undrawn: Vec<_> = draws.undrawn.into_iter().map(|(one, _)| one).collect();
            assert_eq!(undrawn, refused);
            assert_eq!(root_hash, without, "{left_out:?}");
        }
    }
}

/// Nothing of a write can be undone outside a transaction.
#[test]
fn should_end_a_draw_outside_a_transaction_at_the_first_error() {
    let platform_version = PlatformVersion::latest();
    let (drive, requests) = waiting(platform_version);
    let result = failing(&[requests[0].document_id], refused_batch, || {
        drive.draw_random_document_properties(
            &SEED,
            &requests,
            &BlockInfo::default(),
            None,
            platform_version,
        )
    });
    assert_eq!(
        result.expect_err("the draw ends").to_string(),
        refused_batch().to_string()
    );
}

#[test]
fn should_end_the_draw_at_every_error_that_may_come_from_the_node() {
    use grovedb::Error as GroveError;
    let text = || "it".to_string();
    let errors: Vec<Error> = vec![
        // What the state, its reads or the disk come up with
        GroveError::CorruptedData(text()).into(),
        GroveError::CorruptedStorage(text()).into(),
        GroveError::CorruptedPath(text()).into(),
        GroveError::CorruptedCodeExecution("it").into(),
        GroveError::MerkError(grovedb_merk::Error::KeyNotFoundError("it")).into(),
        GroveError::PathNotFound(text()).into(),
        GroveError::PathKeyNotFound(text()).into(),
        GroveError::PathParentLayerNotFound(text()).into(),
        GroveError::MissingReference(text()).into(),
        GroveError::InvalidPath(text()).into(),
        GroveError::InvalidParameter("it").into(),
        GroveError::InternalError(text()).into(),
        GroveError::NotSupported(text()).into(),
        GroveError::JustInTimeElementFlagsClientError(text()).into(),
        GroveError::SplitRemovalBytesClientError(text()).into(),
        // A node whose configuration checks a batch before GroveDB does
        DriveError::GroveDBInsertion("insertion order error").into(),
        DriveError::CorruptedCodeExecution("it").into(),
        DriveError::CorruptedDriveState(text()).into(),
        DriveError::CorruptedDocumentNotItem("it").into(),
        DriveError::UpdatingDocumentThatDoesNotExist("it").into(),
        DriveError::NotSupported("it").into(),
        DriveError::UnknownVersionMismatch {
            method: text(),
            known_versions: vec![0],
            received: 1,
        }
        .into(),
        // A node without the code of the version
        ProtocolError::UnknownVersionMismatch {
            method: text(),
            known_versions: vec![0],
            received: 1,
        }
        .into(),
        ProtocolError::UnsupportedVersionMismatch {
            method: text(),
            allowed_versions: vec![0],
            received: 1,
        }
        .into(),
        ProtocolError::UnknownVersionError(text()).into(),
        ProtocolError::UnknownProtocolVersionError(text()).into(),
        ProtocolError::CurrentProtocolVersionNotInitialized.into(),
        ProtocolError::NotSupported(text()).into(),
        ProtocolError::Generic(text()).into(),
        ProtocolError::CorruptedSerialization(text()).into(),
        Error::ProtocolWithInfoString(Box::new(ProtocolError::Overflow("it")), "it".to_string()),
        // Every other kind of error
        Error::Query(QuerySyntaxError::DeserializationError(text())),
        Error::Proof(ProofError::CorruptedProof(text())),
        Error::Identity(IdentityError::IdentitySerialization("it")),
        Error::Fee(FeeError::Overflow("it")),
        Error::Document(DocumentError::MissingDocumentProperty("it")),
        Error::Value(dpp::platform_value::Error::Unsupported(text())),
        Error::Cache(CacheError::GlobalCacheIsBlocked),
        Error::DataContract(DriveDataContractError::Overflow("it")),
        Error::StorageFlags(StorageFlagsError::StorageFlagsWrongSize(text())),
        Error::IOErrorWithInfoString(Box::new(std::io::Error::other("it")), "it".to_string()),
    ];
    for error in errors {
        assert!(!follows_from_the_document(&error), "{error:?}");
    }
    for error in [refused_batch(), no_encoding()] {
        assert!(follows_from_the_document(&error), "{error:?}");
    }

    let platform_version = PlatformVersion::latest();
    let (drive, requests) = waiting(platform_version);
    let insertion: fn() -> Error = || DriveError::GroveDBInsertion("insertion order error").into();
    let storage: fn() -> Error = || GroveError::CorruptedStorage("it".to_string()).into();
    for error in [insertion, storage] {
        let (draws, _) = failing(&[requests[2].document_id], error, || {
            draw(&drive, &requests, platform_version)
        });
        assert_eq!(
            draws.expect_err("the draw ends").to_string(),
            error().to_string()
        );
    }
}
