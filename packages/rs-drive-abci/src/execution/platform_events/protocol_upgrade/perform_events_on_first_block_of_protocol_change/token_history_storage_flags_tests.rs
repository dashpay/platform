use crate::platform_types::platform_state::PlatformState;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use dpp::block::block_info::BlockInfo;
use dpp::block::epoch::Epoch;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::random_document::CreateRandomDocument;
use dpp::data_contracts::SystemDataContract;
use dpp::document::DocumentV0Getters;
use dpp::system_data_contracts::load_system_data_contract;
use dpp::version::PlatformVersion;
use drive::drive::contract::paths::{
    all_contracts_global_root_path, contract_other_path, contract_root_path, CONTRACT_VERSION_KEY,
};
use drive::drive::credit_pools::epochs::operations_factory::EpochOperations;
use drive::fees::op::LowLevelDriveOperation;
use drive::grovedb::batch::QualifiedGroveDbOp;
use drive::grovedb::operations::delete::DeleteOptions;
use drive::grovedb::query_result_type::{QueryResultElement, QueryResultType};
use drive::grovedb::{Element, PathQuery, Query, SizedQuery, TransactionArg};
use drive::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
use drive::util::batch::GroveDbOpBatch;
use drive::util::object_size_info::DocumentInfo::DocumentRefInfo;
use drive::util::object_size_info::{DocumentAndContractInfo, OwnedDocumentInfo};
use drive::util::storage_flags::StorageFlags;
use std::collections::BTreeMap;

/// The protocol version whose upgrade these tests cover: the token history contract v2 is
/// installed by `transition_to_version_14`. Pinned rather than the latest version, whose own
/// upgrade replaces the contract again (v3 at protocol version 17).
fn pv14() -> &'static PlatformVersion {
    PlatformVersion::get(14).expect("PV14")
}

/// The protocol version that installs the token history contract v3. Pinned, so a later
/// protocol version does not retarget the cases that describe this upgrade.
fn pv17() -> &'static PlatformVersion {
    PlatformVersion::get(17).expect("PV17")
}

fn block(epoch: u16) -> BlockInfo {
    BlockInfo {
        time_ms: 1_000_000 + u64::from(epoch) * 1000,
        height: 100 + u64::from(epoch),
        core_height: 100,
        epoch: Epoch::new(epoch).expect("epoch"),
    }
}

fn historical_platform() -> TempPlatform<MockCoreRPCLike> {
    let platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(8)
        .build_with_mock_rpc()
        .with_no_core_masternodes()
        .set_genesis_state();
    let old = PlatformVersion::get(13).expect("PV13");
    let tx = platform.drive.grove.start_transaction();
    platform
        .perform_events_on_first_block_of_protocol_change(
            &platform.state.load(),
            &mut PlatformState::clone(&platform.state.load()),
            &block(3),
            &tx,
            8,
            old,
        )
        .expect("historical ladder installs TokenHistory through insert_contract");
    platform
        .drive
        .commit_transaction(tx, &old.drive)
        .expect("historical commit");
    platform
        .drive
        .cache
        .data_contracts
        .merge_and_clear_block_cache();
    let info = platform
        .drive
        .fetch_contract(
            SystemDataContract::TokenHistory.id().to_buffer(),
            None,
            None,
            None,
            old,
        )
        .value
        .expect("stored contract")
        .expect("TokenHistory exists");
    assert_eq!(info.contract.version(), 1);
    assert_eq!(
        info.storage_flags,
        Some(StorageFlags::new_single_epoch(3, Some([0; 32])))
    );
    platform
}

fn version_item(platform: &TempPlatform<MockCoreRPCLike>, tx: TransactionArg) -> Element {
    let id = SystemDataContract::TokenHistory.id().to_buffer();
    platform
        .drive
        .grove
        .get(
            &contract_other_path(&id),
            &[CONTRACT_VERSION_KEY],
            tx,
            &pv14().drive.grove_version,
        )
        .value
        .expect("version item")
}

fn assert_upgraded(platform: &TempPlatform<MockCoreRPCLike>, tx: TransactionArg) {
    let pv = pv14();
    let info = platform
        .drive
        .fetch_contract(
            SystemDataContract::TokenHistory.id().to_buffer(),
            None,
            None,
            tx,
            pv,
        )
        .value
        .expect("upgraded contract")
        .expect("TokenHistory exists");
    assert_eq!(info.contract.version(), 2);
    let schema = info
        .contract
        .document_type_for_name("claim")
        .expect("claim type")
        .schema()
        .clone()
        .try_into_validating_json()
        .expect("claim schema");
    assert_eq!(
        schema["properties"]["distributionType"]["enum"],
        serde_json::json!([0, 1, 2])
    );
    assert_eq!(
        version_item(platform, tx),
        Element::Item(
            2u32.to_be_bytes().to_vec(),
            Some(StorageFlags::new_single_epoch(3, Some([0; 32])).to_element_flags())
        )
    );
}

#[test]
fn should_upgrade_historically_owned_token_history_without_version_item_cost_mismatch() {
    let platform = historical_platform();
    let pv = pv14();
    platform.drive.cache.data_contracts.clear_block_cache();
    let tx = platform.drive.grove.start_transaction();
    let result = platform.perform_events_on_first_block_of_protocol_change(
        &platform.state.load(),
        &mut PlatformState::clone(&platform.state.load()),
        &block(7),
        &tx,
        13,
        pv,
    );
    assert!(
        result.is_ok(),
        "historically flagged TokenHistory upgrade failed: {result:?}"
    );
    assert_upgraded(&platform, Some(&tx));
}

#[test]
fn should_attribute_unflagged_replacement_cost_mismatch_to_token_history_version_item() {
    let platform = historical_platform();
    let pv = pv14();
    let tx = platform.drive.grove.start_transaction();
    platform
        .drive
        .add_version_items_to_all_contracts(&tx, pv)
        .expect("version migration");
    let old = version_item(&platform, Some(&tx));
    assert_eq!(
        old,
        Element::Item(
            1u32.to_be_bytes().to_vec(),
            Some(StorageFlags::new_single_epoch(3, Some([0; 32])).to_element_flags())
        )
    );
    let new = Element::Item(2u32.to_be_bytes().to_vec(), None);
    assert_eq!(
        old.serialize(&pv.drive.grove_version)
            .expect("flagged encoding")
            .len(),
        43
    );
    assert_eq!(
        new.serialize(&pv.drive.grove_version)
            .expect("unflagged encoding")
            .len(),
        7
    );
    let id = SystemDataContract::TokenHistory.id().to_buffer();
    let replace = |drive_version| {
        let op = QualifiedGroveDbOp::insert_or_replace_op(
            contract_other_path(&id)
                .iter()
                .map(|p| p.to_vec())
                .collect(),
            vec![CONTRACT_VERSION_KEY],
            new.clone(),
        );
        platform.drive.grove_apply_batch(
            LowLevelDriveOperation::grovedb_operations_batch_consume(vec![
                LowLevelDriveOperation::GroveOperation(op),
            ]),
            false,
            Some(&tx),
            drive_version,
        )
    };
    // GROVE_V3 (protocol version 13) measures the replacement with the old
    // flags and fails the commit.
    let error = replace(&PlatformVersion::get(13).expect("PV13").drive)
        .expect_err("unflagged replacement must expose the accounting mismatch");
    assert!(
        error
            .to_string()
            .contains("storage_cost cost mismatch added: 0 replaced: 146 actual:110"),
        "{error}"
    );
    eprintln!(
        "attributed path=[64,{},2]/64 old={old:?} error={error}",
        hex::encode(id)
    );
    // GROVE_V4 measures it from the bytes it stores, so it applies.
    replace(&pv.drive).expect("GROVE_V4 charges the unflagged replacement for its own bytes");
    assert_eq!(version_item(&platform, Some(&tx)), new);
}

fn contract_element(platform: &TempPlatform<MockCoreRPCLike>, tx: TransactionArg) -> Element {
    platform
        .drive
        .grove
        .get_raw(
            (&contract_root_path(SystemDataContract::TokenHistory.id().as_bytes())).into(),
            &[0],
            tx,
            &pv14().drive.grove_version,
        )
        .value
        .expect("contract element")
}

fn document_elements(
    platform: &TempPlatform<MockCoreRPCLike>,
    path: Vec<Vec<u8>>,
    tx: TransactionArg,
) -> BTreeMap<Vec<Vec<u8>>, Vec<u8>> {
    let pv = pv14();
    let mut query = Query::new();
    query.insert_all();
    let path_query = PathQuery {
        path: path.clone(),
        query: SizedQuery {
            query,
            limit: None,
            offset: None,
        },
    };
    let (rows, skipped) = platform
        .drive
        .grove
        .query_raw(
            &path_query,
            true,
            true,
            true,
            QueryResultType::QueryKeyElementPairResultType,
            tx,
            &pv.drive.grove_version,
        )
        .value
        .expect("raw document/index entries");
    assert_eq!(skipped, 0);
    let mut output = BTreeMap::new();
    for row in rows.elements {
        let QueryResultElement::KeyElementPairResultItem((key, element)) = row else {
            panic!("key/element row")
        };
        let mut child = path.clone();
        child.push(key);
        output.insert(
            child.clone(),
            element
                .serialize(&pv.drive.grove_version)
                .expect("element bytes"),
        );
        if element.is_any_tree() {
            output.extend(document_elements(platform, child, tx));
        }
    }
    output
}

/// The document and index entries the protocol version 14 upgrade leaves: those stored now with
/// the unsigned integer index value keys moved (`rekey_unsigned_integer_index_values`, which the
/// upgrade runs first), read in a transaction that is then dropped.
fn rekeyed_document_elements(
    platform: &TempPlatform<MockCoreRPCLike>,
) -> BTreeMap<Vec<Vec<u8>>, Vec<u8>> {
    let tx = platform.drive.grove.start_transaction();
    platform
        .drive
        .rekey_unsigned_integer_index_values(&tx, pv14())
        .expect("expected the unsigned index value keys to move");
    let rekeyed = document_elements(platform, documents_path(), Some(&tx));
    drop(tx);
    rekeyed
}

fn documents_path() -> Vec<Vec<u8>> {
    let id = SystemDataContract::TokenHistory.id().to_buffer();
    let mut path = contract_root_path(&id)
        .iter()
        .map(|part| part.to_vec())
        .collect::<Vec<_>>();
    path.push(vec![1]);
    path
}

fn insert_claim(platform: &TempPlatform<MockCoreRPCLike>) {
    let pv = PlatformVersion::get(13).expect("PV13");
    let stored = platform
        .drive
        .fetch_contract(
            SystemDataContract::TokenHistory.id().to_buffer(),
            None,
            None,
            None,
            pv,
        )
        .value
        .expect("stored contract")
        .expect("TokenHistory");
    let document_type = stored
        .contract
        .document_type_for_name("claim")
        .expect("claim");
    let document = document_type
        .random_document(Some(41), pv)
        .expect("legacy claim");
    platform
        .drive
        .add_document_for_contract(
            DocumentAndContractInfo {
                owned_document_info: OwnedDocumentInfo {
                    document_info: DocumentRefInfo((&document, None)),
                    owner_id: Some(document.owner_id().to_buffer()),
                },
                contract: &stored.contract,
                document_type,
            },
            false,
            block(3),
            true,
            None,
            pv,
        )
        .expect("persist legacy claim and indexes");
}

#[test]
fn should_preserve_token_history_flag_owners_and_allocation_epochs() {
    // The version 14 activation re-stores TokenHistory v2 in format version 1; a network jumping
    // from 13 to 15 re-stores it compiled (format version 2), which grows it more. A network
    // jumping from 13 to 16 re-stores v2 as its typed definitions alone (format version 3), as
    // a system contract is held from that version, which takes fewer bytes than it was stored
    // in. A network jumping from 13 to 17 installs v3 (the marketplace's history types): on
    // that jump `transition_to_version_14` already applies v3 (it loads the contract from the
    // version 17 tables), `transition_to_version_16` rewrites it as its definitions and
    // `transition_to_version_17` applies it again, and v3 must then take its new types, stored
    // as its definitions too
    for (pv, contract_version, grows) in [
        (pv14(), 2u32, Some((105, 156, 108))),
        (
            PlatformVersion::get(15).expect("expected protocol version 15"),
            2u32,
            Some((8006, 8058, 8011)),
        ),
        (
            PlatformVersion::get(16).expect("expected protocol version 16"),
            2u32,
            None,
        ),
        (pv17(), 3u32, None),
    ] {
        for (flags, epoch) in [
            (StorageFlags::new_single_epoch(3, Some([0; 32])), 3),
            (StorageFlags::new_single_epoch(3, Some([99; 32])), 7),
            (StorageFlags::new_single_epoch(3, None), 7),
            (
                StorageFlags::MultiEpochOwned(3, BTreeMap::from([(5, 50)]), [99; 32]),
                7,
            ),
            (StorageFlags::MultiEpoch(3, BTreeMap::from([(5, 50)])), 7),
            (
                StorageFlags::MultiEpochOwned(3, BTreeMap::from([(7, 50)]), [99; 32]),
                7,
            ),
            (StorageFlags::MultiEpoch(3, BTreeMap::from([(7, 50)])), 7),
        ] {
            let platform = historical_platform();
            insert_claim(&platform);
            let documents = rekeyed_document_elements(&platform);
            assert!(!documents.is_empty());
            let Element::Item(bytes, _) = contract_element(&platform, None) else {
                panic!("contract Item")
            };
            let old_len = bytes.len();
            let tx = platform.drive.grove.start_transaction();
            platform
                .drive
                .grove
                .insert(
                    &contract_root_path(SystemDataContract::TokenHistory.id().as_bytes()),
                    &[0],
                    Element::Item(bytes, Some(flags.to_element_flags())),
                    None,
                    Some(&tx),
                    &pv.drive.grove_version,
                )
                .value
                .expect("fixture flag metadata");
            platform
                .drive
                .commit_transaction(tx, &pv.drive)
                .expect("commit fixture flags");
            // An epoch that stored bytes had a block, which recorded its protocol version:
            // bytes an update frees are refunded at the rate of that version
            let mut epochs = GroveDbOpBatch::new();
            for stored_in in [3, 5, 7] {
                epochs.push(
                    Epoch::new(stored_in)
                        .expect("epoch")
                        .update_protocol_version_operation(13),
                );
            }
            platform
                .drive
                .grove_apply_batch(epochs, false, None, &pv.drive)
                .expect("record the protocol version of the epochs the flags name");
            let tx = platform.drive.grove.start_transaction();
            platform
                .perform_events_on_first_block_of_protocol_change(
                    &platform.state.load(),
                    &mut PlatformState::clone(&platform.state.load()),
                    &block(epoch),
                    &tx,
                    13,
                    pv,
                )
                .expect("flagged activation");
            assert_eq!(
                version_item(&platform, Some(&tx)),
                Element::Item(
                    contract_version.to_be_bytes().to_vec(),
                    Some(flags.to_element_flags())
                )
            );
            let Element::Item(bytes, Some(new_flags)) = contract_element(&platform, Some(&tx))
            else {
                panic!("flagged contract")
            };
            let new_flags = StorageFlags::from_element_flags_ref(&new_flags)
                .expect("decode flags")
                .expect("nonempty flags");
            assert_eq!(new_flags.owner_id(), flags.owner_id());
            assert_eq!(new_flags.base_epoch(), flags.base_epoch());
            let Some((growth, existing_allocation_bytes, new_allocation_bytes)) = grows else {
                // Stored as its definitions the contract takes fewer bytes. The bytes freed
                // come off the epochs that paid for them, the latest first, and no epoch is
                // given any: here the few bytes a later epoch paid for are all freed. v3's
                // history types are new, and the documents already stored are kept
                assert_eq!(bytes.first(), Some(&3));
                assert_eq!(
                    bytes,
                    load_system_data_contract(SystemDataContract::TokenHistory, pv)
                        .expect("token history contract")
                        .serialize_to_storage_bytes(pv)
                        .expect("stored token history contract")
                );
                assert!(bytes.len() < old_len);
                assert_eq!(new_flags.epoch_index_map(), None);
                assert_legacy_documents_kept(
                    &document_elements(&platform, documents_path(), Some(&tx)),
                    &documents,
                    pv,
                );
                assert!(platform
                    .drive
                    .grove
                    .verify_grovedb(Some(&tx), true, false, &pv.drive.grove_version)
                    .expect("native integrity")
                    .is_empty());
                continue;
            };
            assert_eq!(
                bytes.len(),
                old_len + growth,
                "protocol version {}",
                pv.protocol_version
            );
            if let Some(old_allocations) = flags.epoch_index_map() {
                for (allocation_epoch, bytes) in old_allocations {
                    if *allocation_epoch != epoch {
                        assert_eq!(
                            new_flags
                                .epoch_index_map()
                                .and_then(|map| map.get(allocation_epoch)),
                            Some(bytes)
                        );
                    }
                }
            }
            if epoch != *flags.base_epoch() {
                let existing_allocation = flags
                    .epoch_index_map()
                    .is_some_and(|map| map.contains_key(&epoch));
                assert_eq!(
                    new_flags.epoch_index_map().and_then(|map| map.get(&epoch)),
                    Some(&if existing_allocation {
                        existing_allocation_bytes
                    } else {
                        new_allocation_bytes
                    }),
                    "protocol version {}",
                    pv.protocol_version
                );
                assert_eq!(
                    new_flags.epoch_index_map().expect("allocation map").len(),
                    flags.epoch_index_map().map_or(0, BTreeMap::len)
                        + usize::from(!existing_allocation)
                );
            } else {
                assert_eq!(new_flags, flags);
            }
            eprintln!("flags={flags:?} activation_epoch={epoch} before_bytes={old_len} after_bytes={} merged={new_flags:?}", bytes.len());
            assert_legacy_documents_kept(
                &document_elements(&platform, documents_path(), Some(&tx)),
                &documents,
                pv,
            );
            assert!(platform
                .drive
                .grove
                .verify_grovedb(Some(&tx), true, false, &pv.drive.grove_version)
                .expect("native integrity")
                .is_empty());
            platform
                .drive
                .commit_transaction(tx, &pv.drive)
                .expect("commit activation");
            assert_legacy_documents_kept(
                &document_elements(&platform, documents_path(), None),
                &documents,
                pv,
            );
            if pv.protocol_version >= 17 {
                assert_order_placed_writable(&platform, epoch, pv);
            }
        }
    }
}

/// `after` holds every document element `before` held, unchanged, and nothing else but, from
/// protocol version 17, the trees of the types token history v3 adds.
fn assert_legacy_documents_kept(
    after: &BTreeMap<Vec<Vec<u8>>, Vec<u8>>,
    before: &BTreeMap<Vec<Vec<u8>>, Vec<u8>>,
    pv: &PlatformVersion,
) {
    for (path, element) in before {
        assert_eq!(after.get(path), Some(element), "{path:?}");
    }
    let v3_types: [&[u8]; 3] = [b"orderPlaced", b"orderFilled", b"orderCancelled"];
    for path in after.keys().filter(|path| !before.contains_key(*path)) {
        assert!(
            pv.protocol_version >= 17
                && path
                    .get(3)
                    .is_some_and(|document_type| v3_types.contains(&document_type.as_slice())),
            "protocol version {}: {path:?} is new",
            pv.protocol_version
        );
    }
}

#[test]
fn should_keep_unflagged_and_absent_token_history_unflagged() {
    let pv = pv14();
    for absent in [false, true] {
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();
        if absent {
            platform
                .drive
                .grove
                .delete(
                    &all_contracts_global_root_path(),
                    SystemDataContract::TokenHistory.id().as_bytes(),
                    Some(DeleteOptions {
                        allow_deleting_non_empty_trees: true,
                        ..Default::default()
                    }),
                    None,
                    &pv.drive.grove_version,
                )
                .value
                .expect("absent contract fixture");
        }
        let tx = platform.drive.grove.start_transaction();
        platform
            .perform_events_on_first_block_of_protocol_change(
                &platform.state.load(),
                &mut PlatformState::clone(&platform.state.load()),
                &block(7),
                &tx,
                13,
                pv,
            )
            .expect("unflagged or absent activation");
        assert!(matches!(
            contract_element(&platform, Some(&tx)),
            Element::Item(_, None)
        ));
        assert_eq!(
            version_item(&platform, Some(&tx)),
            Element::Item(2u32.to_be_bytes().to_vec(), None)
        );
    }
}

#[test]
fn should_drop_retry_commit_and_reopen_historical_token_history_upgrade() {
    let platform = historical_platform();
    insert_claim(&platform);
    let pv = pv14();
    let old_element = contract_element(&platform, None);
    let documents = rekeyed_document_elements(&platform);
    let old_root = platform
        .drive
        .grove
        .root_hash(None, &pv.drive.grove_version)
        .value
        .expect("old root");
    let mut candidate_roots = Vec::new();
    for commit in [false, true] {
        let tx = platform.drive.grove.start_transaction();
        platform
            .perform_events_on_first_block_of_protocol_change(
                &platform.state.load(),
                &mut PlatformState::clone(&platform.state.load()),
                &block(7),
                &tx,
                13,
                pv,
            )
            .expect("candidate");
        assert_upgraded(&platform, Some(&tx));
        assert_eq!(contract_element(&platform, None), old_element);
        assert_eq!(
            platform
                .drive
                .grove
                .root_hash(None, &pv.drive.grove_version)
                .value
                .expect("committed root"),
            old_root
        );
        candidate_roots.push(
            platform
                .drive
                .grove
                .root_hash(Some(&tx), &pv.drive.grove_version)
                .value
                .expect("candidate root"),
        );
        if commit {
            platform
                .drive
                .commit_transaction(tx, &pv.drive)
                .expect("storage commit");
        } else {
            drop(tx);
            assert_eq!(contract_element(&platform, None), old_element);
        }
    }
    assert_eq!(candidate_roots[0], candidate_roots[1]);
    let config = platform.config.clone();
    let TempPlatform { platform, tempdir } = platform;
    drop(platform);
    let reopened = TempPlatform::open_with_tempdir(tempdir, config);
    assert_upgraded(&reopened, None);
    assert_eq!(
        document_elements(&reopened, documents_path(), None),
        documents
    );
    assert_eq!(
        reopened
            .drive
            .grove
            .root_hash(None, &pv.drive.grove_version)
            .value
            .expect("reopened root"),
        candidate_roots[1]
    );
}

#[test]
fn should_skip_historical_versions_and_preserve_current_token_history_noop() {
    let pv = pv14();
    for previous in [8, 9, 12, 13, pv.protocol_version] {
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(previous)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();
        let tx = platform.drive.grove.start_transaction();
        platform
            .perform_events_on_first_block_of_protocol_change(
                &platform.state.load(),
                &mut PlatformState::clone(&platform.state.load()),
                &block(7),
                &tx,
                previous,
                pv,
            )
            .expect("version skip");
        let stored = platform
            .drive
            .fetch_contract(
                SystemDataContract::TokenHistory.id().to_buffer(),
                None,
                None,
                Some(&tx),
                pv,
            )
            .value
            .expect("fetch")
            .expect("TokenHistory");
        assert_eq!(stored.contract.version(), 2);
        let root = platform
            .drive
            .grove
            .root_hash(Some(&tx), &pv.drive.grove_version)
            .value
            .expect("first root");
        platform
            .perform_events_on_first_block_of_protocol_change(
                &platform.state.load(),
                &mut PlatformState::clone(&platform.state.load()),
                &block(8),
                &tx,
                pv.protocol_version,
                pv,
            )
            .expect("same-version noop");
        assert_eq!(
            platform
                .drive
                .grove
                .root_hash(Some(&tx), &pv.drive.grove_version)
                .value
                .expect("repeat root"),
            root
        );
    }
}

#[test]
fn should_read_token_history_flag_presence_from_the_candidate_transaction() {
    let platform = historical_platform();
    let pv = pv14();
    let original = contract_element(&platform, None);
    let Element::Item(bytes, _) = original.clone() else {
        panic!("contract Item")
    };
    let flags = StorageFlags::new_single_epoch(3, None);
    let tx = platform.drive.grove.start_transaction();
    platform
        .drive
        .grove
        .insert(
            &contract_root_path(SystemDataContract::TokenHistory.id().as_bytes()),
            &[0],
            Element::Item(bytes, Some(flags.to_element_flags())),
            None,
            Some(&tx),
            &pv.drive.grove_version,
        )
        .value
        .expect("candidate-local ownership metadata");
    platform
        .perform_events_on_first_block_of_protocol_change(
            &platform.state.load(),
            &mut PlatformState::clone(&platform.state.load()),
            &block(7),
            &tx,
            13,
            pv,
        )
        .expect("same-transaction flag lookup");
    assert_eq!(
        version_item(&platform, Some(&tx)),
        Element::Item(2u32.to_be_bytes().to_vec(), Some(flags.to_element_flags()))
    );
    assert_eq!(contract_element(&platform, None), original);
}

#[test]
fn should_preserve_already_current_flagged_token_history_payload() {
    let pv = pv14();
    let platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(pv14().protocol_version)
        .build_with_mock_rpc()
        .with_no_core_masternodes()
        .set_genesis_state();
    let Element::Item(bytes, _) = contract_element(&platform, None) else {
        panic!("contract Item")
    };
    let flags = StorageFlags::new_single_epoch(3, Some([99; 32])).to_element_flags();
    let id = SystemDataContract::TokenHistory.id().to_buffer();
    let tx = platform.drive.grove.start_transaction();
    platform
        .drive
        .grove
        .insert(
            &contract_root_path(&id),
            &[0],
            Element::Item(bytes, Some(flags.clone())),
            None,
            Some(&tx),
            &pv.drive.grove_version,
        )
        .value
        .expect("current payload flags");
    platform
        .drive
        .grove
        .insert(
            &contract_other_path(&id),
            &[CONTRACT_VERSION_KEY],
            Element::Item(2u32.to_be_bytes().to_vec(), Some(flags)),
            None,
            Some(&tx),
            &pv.drive.grove_version,
        )
        .value
        .expect("current version flags");
    platform
        .drive
        .commit_transaction(tx, &pv.drive)
        .expect("current fixture commit");
    let original = contract_element(&platform, None);
    let tx = platform.drive.grove.start_transaction();
    platform
        .perform_events_on_first_block_of_protocol_change(
            &platform.state.load(),
            &mut PlatformState::clone(&platform.state.load()),
            &block(7),
            &tx,
            13,
            pv,
        )
        .expect("already-current contract apply");
    assert_eq!(contract_element(&platform, Some(&tx)), original);
}

#[test]
fn should_leave_historical_pv13_dispatch_token_history_unchanged() {
    let platform = historical_platform();
    let old = PlatformVersion::get(13).expect("PV13");
    let original = contract_element(&platform, None);
    let root = platform
        .drive
        .grove
        .root_hash(None, &old.drive.grove_version)
        .value
        .expect("PV13 root");
    let tx = platform.drive.grove.start_transaction();
    platform
        .perform_events_on_first_block_of_protocol_change(
            &platform.state.load(),
            &mut PlatformState::clone(&platform.state.load()),
            &block(7),
            &tx,
            13,
            old,
        )
        .expect("historical replay dispatch");
    assert_eq!(contract_element(&platform, Some(&tx)), original);
    assert_eq!(
        platform
            .drive
            .grove
            .root_hash(Some(&tx), &old.drive.grove_version)
            .value
            .expect("replay root"),
        root
    );
}

/// A token history contract installed by the historical upgrade path and flagged with an owner
/// and earlier allocations keeps its owner and base epoch through the upgrade to protocol
/// version 14 and then to 17 (a jump that runs the upgrades to 15, 16 and 17). The upgrade to
/// 16 rewrites v2 as its typed definitions and keeps its storage flags as they are, refunding
/// nothing for the bytes the rewrite frees; the upgrade to 17 then replaces it with v3, whose
/// definitions take more bytes than v2's, and that growth is allocated at the epoch of the
/// upgrade. v3 stored as its definitions still takes fewer bytes than v2 did at 14. The legacy
/// documents are untouched, and a history document of a type v3 adds can be written
/// afterwards.
#[test]
fn should_carry_flagged_token_history_through_the_upgrades_to_14_and_17() {
    let pv17 = pv17();
    let flags = StorageFlags::MultiEpochOwned(3, BTreeMap::from([(5, 50)]), [99; 32]);
    let platform = historical_platform();
    insert_claim(&platform);
    let Element::Item(bytes, _) = contract_element(&platform, None) else {
        panic!("contract Item")
    };
    let tx = platform.drive.grove.start_transaction();
    platform
        .drive
        .grove
        .insert(
            &contract_root_path(SystemDataContract::TokenHistory.id().as_bytes()),
            &[0],
            Element::Item(bytes, Some(flags.to_element_flags())),
            None,
            Some(&tx),
            &pv14().drive.grove_version,
        )
        .value
        .expect("fixture flag metadata");
    platform
        .drive
        .commit_transaction(tx, &pv14().drive)
        .expect("commit fixture flags");

    let tx = platform.drive.grove.start_transaction();
    platform
        .perform_events_on_first_block_of_protocol_change(
            &platform.state.load(),
            &mut PlatformState::clone(&platform.state.load()),
            &block(7),
            &tx,
            13,
            pv14(),
        )
        .expect("upgrade to 14");
    platform
        .drive
        .commit_transaction(tx, &pv14().drive)
        .expect("commit the upgrade to 14");
    let Element::Item(bytes_at_14, Some(flags_at_14)) = contract_element(&platform, None) else {
        panic!("flagged contract at 14")
    };
    let flags_at_14 = StorageFlags::from_element_flags_ref(&flags_at_14)
        .expect("decode flags")
        .expect("nonempty flags");
    let documents_at_14 = document_elements(&platform, documents_path(), None);
    // An epoch that stored bytes had a block, which recorded its protocol version: bytes an
    // update frees are refunded at the rate of that version
    let mut epochs = GroveDbOpBatch::new();
    for (stored_in, protocol_version) in [(3, 13), (5, 13), (7, 14)] {
        epochs.push(
            Epoch::new(stored_in)
                .expect("epoch")
                .update_protocol_version_operation(protocol_version),
        );
    }
    platform
        .drive
        .grove_apply_batch(epochs, false, None, &pv17.drive)
        .expect("record the protocol version of the epochs the flags name");

    let tx = platform.drive.grove.start_transaction();
    platform
        .perform_events_on_first_block_of_protocol_change(
            &platform.state.load(),
            &mut PlatformState::clone(&platform.state.load()),
            &block(9),
            &tx,
            14,
            pv17,
        )
        .expect("upgrade to 17");
    platform
        .drive
        .commit_transaction(tx, &pv17.drive)
        .expect("commit the upgrade to 17");
    platform
        .drive
        .cache
        .data_contracts
        .merge_and_clear_block_cache();

    let Element::Item(bytes_at_17, Some(flags_at_17)) = contract_element(&platform, None) else {
        panic!("flagged contract at 17")
    };
    let flags_at_17 = StorageFlags::from_element_flags_ref(&flags_at_17)
        .expect("decode flags")
        .expect("nonempty flags");
    assert!(
        bytes_at_17.len() < bytes_at_14.len(),
        "v3 stored as its definitions takes fewer bytes than v2"
    );
    assert_eq!(bytes_at_17.first(), Some(&3));
    assert_eq!(flags_at_17.owner_id(), Some(&[99; 32]));
    assert_eq!(flags_at_17.base_epoch(), flags_at_14.base_epoch());
    // The rewrite at 16 keeps the allocations of 14; v3 grows the definitions v2 was rewritten
    // to, and the growth is allocated at the upgrade's epoch (9): the bytes the definitions grow
    // by, and the 4 the flags grow by to record that epoch (its index and its byte count).
    let v2_as_definitions = load_system_data_contract(
        SystemDataContract::TokenHistory,
        PlatformVersion::get(16).expect("expected protocol version 16"),
    )
    .expect("token history contract v2")
    .serialize_to_storage_bytes(PlatformVersion::get(16).expect("expected protocol version 16"))
    .expect("v2 stored as its definitions");
    assert!(bytes_at_17.len() > v2_as_definitions.len());
    let mut expected_allocations = flags_at_14
        .epoch_index_map()
        .cloned()
        .expect("allocations at 14");
    expected_allocations.insert(9, (bytes_at_17.len() - v2_as_definitions.len() + 4) as u32);
    assert_eq!(flags_at_17.epoch_index_map(), Some(&expected_allocations));
    let Element::Item(version, Some(version_flags)) = version_item(&platform, None) else {
        panic!("flagged version item")
    };
    assert_eq!(version, 3u32.to_be_bytes().to_vec());
    assert_eq!(
        StorageFlags::from_element_flags_ref(&version_flags)
            .expect("decode flags")
            .expect("nonempty flags")
            .owner_id(),
        Some(&[99; 32])
    );

    // The legacy documents and their index entries are untouched.
    let documents_at_17 = document_elements(&platform, documents_path(), None);
    for (path, element) in &documents_at_14 {
        assert_eq!(documents_at_17.get(path), Some(element), "{path:?}");
    }

    assert_order_placed_writable(&platform, 9, pv17);
}

/// The committed token history contract is v3, and a document of a type v3 adds is written to it
/// at `epoch`.
fn assert_order_placed_writable(
    platform: &TempPlatform<MockCoreRPCLike>,
    epoch: u16,
    pv: &PlatformVersion,
) {
    platform
        .drive
        .cache
        .data_contracts
        .merge_and_clear_block_cache();
    let stored = platform
        .drive
        .fetch_contract(
            SystemDataContract::TokenHistory.id().to_buffer(),
            None,
            None,
            None,
            pv,
        )
        .value
        .expect("stored contract")
        .expect("TokenHistory");
    assert_eq!(stored.contract.version(), 3);
    let document_type = stored
        .contract
        .document_type_for_name("orderPlaced")
        .expect("orderPlaced");
    let document = document_type
        .random_document(Some(43), pv)
        .expect("an orderPlaced document");
    platform
        .drive
        .add_document_for_contract(
            DocumentAndContractInfo {
                owned_document_info: OwnedDocumentInfo {
                    document_info: DocumentRefInfo((&document, None)),
                    owner_id: Some(document.owner_id().to_buffer()),
                },
                contract: &stored.contract,
                document_type,
            },
            false,
            block(epoch),
            true,
            None,
            pv,
        )
        .expect("write a marketplace history document after the upgrade");
    assert!(platform
        .drive
        .grove
        .verify_grovedb(None, true, false, &pv.drive.grove_version)
        .expect("native integrity")
        .is_empty());
}
