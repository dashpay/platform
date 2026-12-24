//! The keyword search contract v2 (v16 note 51): the upgrade to protocol version 16 writes it
//! over v1, and leaves every document of the contract as it is.

use crate::platform_types::platform_state::PlatformState;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use dpp::block::block_info::BlockInfo;
use dpp::block::epoch::Epoch;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::accessors::v1::DataContractV1Setters;
use dpp::data_contract::document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV2Getters};
use dpp::data_contract::document_type::DocumentReferenceKind;
use dpp::data_contract::{DataContract, DataContractFactory};
use dpp::data_contracts::SystemDataContract;
use dpp::identifier::Identifier;
use dpp::platform_value::platform_value;
use dpp::version::PlatformVersion;
use drive::drive::RootTree;
use drive::grovedb::query_result_type::QueryResultType;
use drive::grovedb::{Element, PathQuery, Query};
use drive::util::storage_flags::StorageFlags;

fn block(epoch: u16) -> BlockInfo {
    BlockInfo {
        time_ms: 1_000_000 + u64::from(epoch) * 1000,
        height: 100 + u64::from(epoch),
        core_height: 100,
        epoch: Epoch::new(epoch).expect("epoch"),
    }
}

fn version(protocol_version: u32) -> &'static PlatformVersion {
    PlatformVersion::get(protocol_version).expect("a known protocol version")
}

fn born_at(protocol_version: u32) -> TempPlatform<MockCoreRPCLike> {
    TestPlatformBuilder::new()
        .with_initial_protocol_version(protocol_version)
        .build_with_mock_rpc()
        .with_no_core_masternodes()
        .set_genesis_state()
}

/// Runs the first block of `to` on a chain at `from`, in epoch `epoch`.
fn upgrade(platform: &TempPlatform<MockCoreRPCLike>, from: u32, to: u32, epoch: u16) {
    let transaction = platform.drive.grove.start_transaction();
    platform
        .perform_events_on_first_block_of_protocol_change(
            &platform.state.load(),
            &mut PlatformState::clone(&platform.state.load()),
            &block(epoch),
            &transaction,
            from,
            version(to),
        )
        .expect("the upgrade succeeds");
    platform
        .drive
        .commit_transaction(transaction, &version(to).drive)
        .expect("the upgrade is committed");
    platform
        .drive
        .cache
        .data_contracts
        .merge_and_clear_block_cache();
}

/// Registers contracts with search entries: one entry of each type, and several of a keyword.
fn list_contracts(platform: &TempPlatform<MockCoreRPCLike>, platform_version: &PlatformVersion) {
    for (owner, keywords) in [(7, &["one", "two"][..]), (8, &["two"][..])] {
        let mut contract: DataContract =
            DataContractFactory::new(platform_version.protocol_version)
                .expect("the contract factory")
                .create_with_value_config(
                    Identifier::new([owner; 32]),
                    1,
                    platform_value!({
                        "note": {
                            "type": "object",
                            "properties": {
                                "text": { "type": "string", "position": 0, "maxLength": 20 }
                            },
                            "additionalProperties": false
                        }
                    }),
                    None,
                    None,
                )
                .expect("the contract is built")
                .data_contract_owned();
        contract.set_keywords(keywords.iter().map(|word| word.to_string()).collect());
        contract.set_description(Some("what it is for".to_string()));
        contract.set_owner_id(Identifier::new([owner; 32]));
        platform
            .drive
            .apply_contract(
                &contract,
                block(4),
                true,
                StorageFlags::optional_default_as_cow(),
                None,
                platform_version,
            )
            .expect("the contract is applied");
    }
}

/// Every element under the documents of the search contract, with its path.
fn search_entries(
    platform: &TempPlatform<MockCoreRPCLike>,
    platform_version: &PlatformVersion,
) -> Vec<(Vec<Vec<u8>>, Element)> {
    let mut paths = vec![vec![
        vec![RootTree::DataContractDocuments as u8],
        SystemDataContract::KeywordSearch.id().to_vec(),
        vec![1],
    ]];
    let mut entries = vec![];
    while let Some(path) = paths.pop() {
        let (elements, _) = platform
            .drive
            .grove
            .query_raw(
                &PathQuery::new_unsized(path.clone(), Query::new_range_full()),
                false,
                true,
                true,
                QueryResultType::QueryKeyElementPairResultType,
                None,
                &platform_version.drive.grove_version,
            )
            .unwrap()
            .expect("the tree is read");
        for (key, element) in elements.to_key_elements() {
            let mut entry = path.clone();
            entry.push(key);
            if element.is_any_tree() {
                paths.push(entry.clone());
            }
            entries.push((entry, element));
        }
    }
    entries.sort_by(|(a, _), (b, _)| a.cmp(b));
    entries
}

/// Asserts that the stored contract is `contract_version`, whose documents are referred to as
/// `kind`, and returns whom its storage belongs to.
fn assert_stored(
    platform: &TempPlatform<MockCoreRPCLike>,
    contract_version: u32,
    kind: DocumentReferenceKind,
    platform_version: &PlatformVersion,
) -> Option<StorageFlags> {
    let id = SystemDataContract::KeywordSearch.id();
    let stored = platform
        .drive
        .fetch_contract(id.to_buffer(), None, None, None, platform_version)
        .value
        .expect("the contract is read")
        .expect("the contract is in state");
    assert_eq!(stored.contract.version(), contract_version);
    for name in ["contractKeywords", "shortDescription", "fullDescription"] {
        let document_type = stored
            .contract
            .document_type_for_name(name)
            .expect("the document type");
        assert_eq!(document_type.document_reference_kind(), kind, "{name}");
        assert!(!document_type.documents_can_be_deleted(), "{name}");
    }
    if platform_version.protocol_version >= 14 {
        assert_eq!(
            platform
                .drive
                .fetch_contract_version(id.to_buffer(), None, platform_version)
                .expect("the version item is read"),
            Some(contract_version)
        );
    }
    let served = platform
        .drive
        .cache
        .system_data_contracts
        .load_keyword_search(platform_version)
        .expect("the cached contract");
    assert_eq!(served.version(), contract_version);
    stored.storage_flags.clone()
}

fn assert_sound(platform: &TempPlatform<MockCoreRPCLike>, platform_version: &PlatformVersion) {
    let issues = platform
        .drive
        .grove
        .verify_grovedb(None, true, false, &platform_version.drive.grove_version)
        .expect("verify_grovedb must run");
    assert!(issues.is_empty(), "grovedb reported issues: {issues:?}");
}

#[test]
fn should_write_version_2_over_version_1_and_keep_every_entry() {
    // Born with the contract, and born before it: the upgrade to 9 stores it with flags
    for (born, owned) in [(15, false), (8, true)] {
        let platform = born_at(born);
        if born < 15 {
            upgrade(&platform, born, 15, 3);
        }
        list_contracts(&platform, version(15));
        let flags = assert_stored(&platform, 1, DocumentReferenceKind::Permanent, version(15));
        assert_eq!(flags.is_some(), owned);
        let entries = search_entries(&platform, version(15));
        assert!(entries.len() > 12);

        upgrade(&platform, 15, 16, 7);

        let upgraded_flags =
            assert_stored(&platform, 2, DocumentReferenceKind::Deletable, version(16));
        assert_eq!(
            upgraded_flags.as_ref().and_then(|flags| flags.owner_id()),
            flags.as_ref().and_then(|flags| flags.owner_id()),
            "whoever holds the storage of the contract keeps it"
        );
        assert_eq!(upgraded_flags.is_some(), owned);
        assert_eq!(search_entries(&platform, version(16)), entries);
        assert_sound(&platform, version(16));
    }
}

#[test]
fn should_hold_version_2_from_genesis_at_version_16() {
    let platform = born_at(16);

    let flags = assert_stored(&platform, 2, DocumentReferenceKind::Deletable, version(16));

    assert_eq!(flags, None);
    assert_sound(&platform, version(16));
}

/// A chain that goes from below protocol version 9 to 16 in one block gets the contract from
/// the upgrade to 9, which loads it from the tables of 16: it is version 2 from the start, and
/// the step of 16 finds nothing to change.
#[test]
fn should_reach_version_2_from_before_the_contract_existed_in_one_block() {
    let platform = born_at(8);

    upgrade(&platform, 8, 16, 3);

    let flags = assert_stored(&platform, 2, DocumentReferenceKind::Deletable, version(16));
    assert_eq!(
        flags,
        Some(StorageFlags::new_single_epoch(3, Some([0; 32])))
    );
    assert_sound(&platform, version(16));

    list_contracts(&platform, version(16));
    assert!(search_entries(&platform, version(16)).len() > 12);
    assert_sound(&platform, version(16));
}
