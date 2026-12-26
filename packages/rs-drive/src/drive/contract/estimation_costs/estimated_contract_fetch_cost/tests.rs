//! The estimate holds at least what a block bills for fetching a stored contract of the most a
//! stored contract takes, in either shape it is stored in.

use crate::drive::contract::estimated_stored_contract_size;
use crate::drive::contract::paths::{contract_keeping_history_root_path, contract_root_path};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation::CalculatedCostOperation;
use crate::util::storage_flags::StorageFlags;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use assert_matches::assert_matches;
use dpp::block::block_info::BlockInfo;
use dpp::block::epoch::Epoch;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::v0::DataContractConfigSettersV0;
use dpp::data_contract::DataContract;
use dpp::tests::fixtures::get_data_contract_fixture;
use dpp::version::PlatformVersion;
use grovedb::reference_path::ReferencePathType::SiblingReference;
use grovedb::Element;
use grovedb_costs::OperationCost;
use std::ops::AddAssign;

/// The epochs the largest contract is priced at: the first, where its flags name the owner alone,
/// and a later one, every epoch up to it one the contract grew in.
const PRICED_EPOCHS: [u16; 2] = [0, 40];

/// A drive holding a real contract, applied as a block applies it, keeping its history or not,
/// whose stored contract item (its current version, for a contract that keeps its history) is
/// then replaced with one of `estimated_stored_contract_size` bytes and storage flags naming an
/// owner and, after the first epoch, holding an entry for every epoch up to `priced_epoch`.
/// Returns the drive and the contract's id.
fn drive_holding_a_largest_contract(
    keeps_history: bool,
    priced_epoch: u16,
    platform_version: &PlatformVersion,
) -> (Drive, [u8; 32]) {
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let mut contract =
        get_data_contract_fixture(None, 0, platform_version.protocol_version).data_contract_owned();
    contract.config_mut().set_keeps_history(keeps_history);
    drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            None,
            None,
            platform_version,
        )
        .expect("expected to apply the contract");
    let contract_id = contract.id().to_buffer();
    let grove_version = &platform_version.drive.grove_version;
    // Grown in every epoch up to the one priced, each time by the most a contract takes
    let flags = if priced_epoch == 0 {
        StorageFlags::SingleEpochOwned(0, [9; 32])
    } else {
        StorageFlags::MultiEpochOwned(
            0,
            (1..=priced_epoch)
                .map(|epoch| (epoch, estimated_stored_contract_size(platform_version)))
                .collect(),
            [9; 32],
        )
    }
    .to_some_element_flags();
    let largest = Element::Item(
        vec![0x5a; estimated_stored_contract_size(platform_version) as usize],
        flags.clone(),
    );
    let (path, key) = if keeps_history {
        let current = drive
            .grove
            .get_raw(
                (&contract_keeping_history_root_path(&contract_id)).into(),
                &[0],
                None,
                grove_version,
            )
            .value
            .expect("expected the current-version reference");
        let Element::Reference(SiblingReference(encoded_time), max_hops, _) = current else {
            panic!("expected a sibling reference, got {current:?}");
        };
        // The reference carries the contract element's flags, so the grown ones
        drive
            .grove
            .insert(
                contract_keeping_history_root_path(&contract_id).as_slice(),
                &[0],
                Element::Reference(
                    SiblingReference(encoded_time.clone()),
                    max_hops,
                    flags.clone(),
                ),
                None,
                None,
                grove_version,
            )
            .value
            .expect("expected to store the reference with grown flags");
        (
            contract_keeping_history_root_path(&contract_id).to_vec(),
            encoded_time,
        )
    } else {
        (contract_root_path(&contract_id).to_vec(), vec![0])
    };
    drive
        .grove
        .insert(path.as_slice(), &key, largest, None, None, grove_version)
        .value
        .expect("expected to store the largest contract item");
    (drive, contract_id)
}

/// What a block bills fetching the contract: the reads `fetch_contract` 0 makes, the root key
/// and, for a contract that keeps its history, the current version through its reference,
/// priced at `epoch`.
fn billed_fetch(
    drive: &Drive,
    contract_id: &[u8; 32],
    epoch: &Epoch,
    platform_version: &PlatformVersion,
) -> u64 {
    let grove_version = &platform_version.drive.grove_version;
    let mut cost = OperationCost::default();
    let root = drive.grove.get_raw_caching_optional(
        (&contract_root_path(contract_id)).into(),
        &[0],
        false,
        None,
        grove_version,
    );
    cost.add_assign(root.cost);
    match root.value.expect("expected the root key") {
        Element::Item(..) => {}
        Element::Tree(..) => {
            let current = drive.grove.get_caching_optional(
                (&contract_keeping_history_root_path(contract_id)).into(),
                &[0],
                false,
                None,
                grove_version,
            );
            cost.add_assign(current.cost);
            assert!(
                matches!(current.value, Ok(Element::Item(..))),
                "expected the current version"
            );
        }
        other => panic!("expected the contract, got {other:?}"),
    }
    drive
        .calculate_fee(
            None,
            Some(vec![CalculatedCostOperation(cost)]),
            epoch,
            platform_version,
        )
        .expect("expected to price the fetch")
        .processing_fee
}

#[test]
fn should_estimate_at_least_the_fetch_of_a_largest_contract_with_or_without_history() {
    for platform_version in [
        PlatformVersion::get(15).expect("expected protocol version 15"),
        PlatformVersion::latest(),
    ] {
        for priced_epoch in PRICED_EPOCHS {
            let epoch = Epoch::new(priced_epoch).expect("expected the epoch");
            for keeps_history in [false, true] {
                let (drive, contract_id) =
                    drive_holding_a_largest_contract(keeps_history, priced_epoch, platform_version);
                let estimated = drive
                    .estimated_contract_fetch_cost_for_check_tx(&epoch, platform_version)
                    .expect("expected the estimate")
                    .processing_fee;
                let billed = billed_fetch(&drive, &contract_id, &epoch, platform_version);
                assert!(
                    estimated >= billed,
                    "PV{}, epoch {priced_epoch}, keeps history {keeps_history}: \
                     estimated {estimated} < billed {billed}",
                    platform_version.protocol_version
                );
            }
        }
    }
}

#[test]
fn should_not_estimate_before_protocol_version_16() {
    let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let epoch = Epoch::new(0).expect("expected the epoch");
    assert_matches!(
        drive.estimated_contract_fetch_cost(&epoch, platform_version),
        Err(Error::Drive(DriveError::VersionNotActive { method, known_versions }))
            if method == "estimated_contract_fetch_cost" && known_versions == vec![0, 1]
    );
}

/// A real contract, decodable, keeping its history or not: the fetch a block bills for it, at
/// its first read and as a cache hit, is within the estimate.
#[test]
fn should_estimate_at_least_the_fetch_a_block_bills_for_a_stored_contract() {
    let platform_version = PlatformVersion::latest();
    let epoch = Epoch::new(0).expect("expected the epoch");
    for keeps_history in [false, true] {
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let mut contract = get_data_contract_fixture(None, 0, platform_version.protocol_version)
            .data_contract_owned();
        contract.config_mut().set_keeps_history(keeps_history);
        drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                None,
                None,
                platform_version,
            )
            .expect("expected to apply the contract");
        let estimated = drive
            .estimated_contract_fetch_cost(&epoch, platform_version)
            .expect("expected the estimate")
            .processing_fee;
        for read in ["first read", "cache hit"] {
            let (fee, fetched) = drive
                .get_contract_with_fetch_info_and_fee(
                    contract.id().to_buffer(),
                    Some(&epoch),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to fetch the contract");
            assert!(fetched.is_some(), "keeps history {keeps_history}, {read}");
            let billed = fee.expect("expected a fee").processing_fee;
            assert!(
                billed <= estimated,
                "keeps history {keeps_history}, {read}: billed {billed} > estimated {estimated}"
            );
        }
    }
}

#[test]
fn should_reserve_the_most_building_a_contract_costs_from_generation_1() {
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let epoch = Epoch::new(0).expect("expected the epoch");
    let [before, now] = [
        PlatformVersion::get(16).expect("version 16"),
        platform_version,
    ]
    .map(|platform_version| {
        drive
            .estimated_contract_fetch_cost(&epoch, platform_version)
            .expect("expected the estimate")
            .processing_fee
    });
    let most = DataContract::max_cost_to_build(platform_version);
    assert!(most > 0);
    assert_eq!(now, before + most);
}
