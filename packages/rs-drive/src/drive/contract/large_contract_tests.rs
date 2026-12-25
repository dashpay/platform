//! Storage, history and proofs must preserve both wide values and wide collection lengths.

use crate::drive::Drive;
use crate::util::storage_flags::StorageFlags;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::config::v0::DataContractConfigSettersV0;
use dpp::data_contract::document_type::definition::DocumentTypeDefinition;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::DataContract;
use dpp::platform_value::{platform_value, Value};
use dpp::tests::fixtures::get_data_contract_fixture;
use dpp::version::PlatformVersion;
use std::collections::BTreeMap;

fn large_contract(keeps_history: bool, examples: bool, version: &PlatformVersion) -> DataContract {
    let mut fixture =
        get_data_contract_fixture(None, 1, version.protocol_version).data_contract_owned();
    fixture.config_mut().set_keeps_history(keeps_history);
    fixture.config_mut().set_readonly(false);
    let mut format = DataContractInSerializationFormat::try_from_data_contract_with_definitions(
        &fixture, version,
    )
    .unwrap();
    let build = |format: &mut DataContractInSerializationFormat, length| {
        let DataContractInSerializationFormat::V3(typed) = format else {
            panic!("expected typed definitions")
        };
        let property = if examples {
            let entries = Value::Array(vec![Value::Null; length]);
            platform_value!({"type":"string", "position":0, "examples": entries})
        } else {
            let text = "x".repeat(length);
            platform_value!({"type":"string", "position":0, "$comment": text})
        };
        let schema = platform_value!({"type":"object", "properties":{"extra":property}, "additionalProperties":false});
        typed.document_definitions.insert(
            "wide".to_string(),
            DocumentTypeDefinition::try_from_schema(&schema, version).unwrap(),
        );
        DataContract::try_from_platform_versioned(format.clone(), true, &mut vec![], version)
            .unwrap()
    };
    let size = |contract: &DataContract| {
        contract
            .serialize_to_storage_bytes_with_capped_sizes(version)
            .unwrap()
            .carried_size
    };
    let overhead = size(&build(&mut format, 90_000)) - 90_000;
    let length = 100_000 - overhead;
    assert!(length > u16::MAX as usize);
    let contract = build(&mut format, length);
    assert_eq!(size(&contract), 100_000);
    contract
}

fn assert_stored(drive: &Drive, contract: &DataContract, version: &PlatformVersion) {
    let id = contract.id().to_buffer();
    let fetched = drive
        .fetch_contract(id, None, None, None, version)
        .value
        .unwrap()
        .unwrap();
    assert_eq!(&fetched.contract, contract);
    let proof = drive.prove_contract(id, None, version).unwrap();
    let (root, verified) = Drive::verify_contract(&proof, None, false, false, id, version).unwrap();
    assert_eq!(
        root,
        drive
            .grove
            .root_hash(None, &version.drive.grove_version)
            .value
            .unwrap()
    );
    assert_eq!(verified.as_ref(), Some(contract));
}

#[test]
fn should_store_and_prove_a_full_contract_with_a_long_text_or_list() {
    let version = PlatformVersion::latest();
    for examples in [false, true] {
        let drive = setup_drive_with_initial_state_structure(None);
        let contract = large_contract(false, examples, version);
        drive
            .apply_contract(&contract, BlockInfo::default(), true, None, None, version)
            .unwrap();
        assert_stored(&drive, &contract, version);
    }
}

#[test]
fn should_estimate_store_and_prove_every_full_contract_revision() {
    let version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(None);
    let mut contract = large_contract(true, false, version);
    let id = contract.id().to_buffer();
    let mut expected = BTreeMap::new();
    for time in [1_000, 2_000, 3_000] {
        let apply = |execute| {
            drive
                .apply_contract(
                    &contract,
                    BlockInfo::default_with_time(time),
                    execute,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    version,
                )
                .unwrap()
        };
        let estimate = apply(false);
        let charged = apply(true);
        assert!(
            estimate.total_base_fee() >= charged.total_base_fee(),
            "revision {time}: estimated {estimate:?}, charged {charged:?}"
        );
        assert_stored(&drive, &contract, version);
        expected.insert(time, contract.clone());
        let fetched = drive
            .fetch_contract_with_history(id, None, 0, None, None, version)
            .unwrap();
        assert_eq!(fetched, expected);
        let proof = drive
            .prove_contract_history(id, None, 0, None, None, version)
            .unwrap();
        let (root, history) =
            Drive::verify_contract_history(&proof, id, 0, None, None, version).unwrap();
        assert_eq!(
            root,
            drive
                .grove
                .root_hash(None, &version.drive.grove_version)
                .value
                .unwrap()
        );
        assert_eq!(history.as_ref(), Some(&expected));
        contract.increment_version();
    }
}
