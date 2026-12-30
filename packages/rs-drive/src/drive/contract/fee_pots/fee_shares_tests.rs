//! Drive-level tests of the fee shares a contract declares: the tree written with the contract
//! or by the update that adds the declaration, and what a contract that declares none keeps
//! costing and writing.

use crate::drive::contract::fee_pots::types::{
    encode_fee_share_holding, ContractFeeShareHolding, CONTRACT_FEE_SHARE_HOLDING_SIZE,
};
use crate::drive::contract::paths::{
    contract_fee_share_holdings_path, contract_fee_shares_path, contract_other_path,
    CONTRACT_FEE_SHARES_KEY, CONTRACT_FEE_SHARE_OFFERS_KEY,
};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::block::block_info::BlockInfo;
use dpp::block::epoch::Epoch;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::config::fee_shares::accessors::v0::ContractFeeSharesV0Getters;
use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
use dpp::data_contract::config::fee_shares::{
    ContractFeeShareAllocation, ContractFeeShares, FeeShareReleaseRule, GradualFeeShareRelease,
};
use dpp::data_contract::config::moderation::{
    ContractModerationConfig, ContractModerators, ElectedModerators, InterimModerators,
    DEFAULT_ELECTION_WINDOW_SECONDS,
};
use dpp::data_contract::config::v3::{DataContractConfigGettersV3, DataContractConfigV3};
use dpp::data_contract::config::DataContractConfig;
use dpp::data_contract::schema::DataContractSchemaMethodsV0;
use dpp::data_contract::DataContract;
use dpp::fee::fee_result::FeeResult;
use dpp::identifier::Identifier;
use dpp::platform_value::platform_value;
use dpp::tests::fixtures::get_data_contract_fixture;
use dpp::version::mocks::v10_test::TEST_PLATFORM_V10;
use dpp::version::PlatformVersion;
use grovedb::query_result_type::QueryResultType;
use grovedb::{Element, PathQuery, Query};
use std::collections::BTreeMap;

/// The platform version that selects fee shares. No network runs it.
fn fee_shares_version() -> &'static PlatformVersion {
    &TEST_PLATFORM_V10
}

fn holder(byte: u8) -> Identifier {
    Identifier::from([byte; 32])
}

/// Three allocations adding up to a million shares, the second under a release rule.
fn declaration() -> ContractFeeShares {
    ContractFeeShares::V0(ContractFeeSharesV0 {
        total: 1_000_000,
        locked_until: Some(1_798_761_600_000),
        allocations: vec![
            ContractFeeShareAllocation {
                identity: holder(0x41),
                shares: 600_000,
                release: None,
            },
            ContractFeeShareAllocation {
                identity: holder(0x42),
                shares: 300_000,
                release: Some(FeeShareReleaseRule::Gradual(GradualFeeShareRelease {
                    start: 1_798_761_600_000,
                    first_release: 1_830_297_600_000,
                    end: 1_924_992_000_000,
                })),
            },
            ContractFeeShareAllocation {
                identity: holder(0x43),
                shares: 100_000,
                release: None,
            },
        ],
    })
}

/// One share for each of the most identities a declaration may name.
fn most_allocations(platform_version: &PlatformVersion) -> ContractFeeShares {
    let limit = platform_version
        .system_limits
        .max_contract_fee_share_allocations;
    ContractFeeShares::V0(ContractFeeSharesV0 {
        total: u32::from(limit),
        locked_until: None,
        allocations: (0..limit)
            .map(|index| ContractFeeShareAllocation {
                identity: Identifier::from([index as u8 + 1; 32]),
                shares: 1,
                release: None,
            })
            .collect(),
    })
}

/// The fixture contract as `platform_version` builds it, declaring no fee shares. Its owner is
/// fixed, so that its id is the same in every run.
fn ordinary_contract(platform_version: &PlatformVersion) -> DataContract {
    get_data_contract_fixture(Some(holder(0x40)), 0, platform_version.protocol_version)
        .data_contract_owned()
}

/// The fixture contract declaring `fee_shares`.
fn contract_with(
    fee_shares: ContractFeeShares,
    platform_version: &PlatformVersion,
) -> DataContract {
    let mut contract = ordinary_contract(platform_version);
    contract.set_config(contract.config().clone().with_fee_shares(Some(fee_shares)));
    contract
}

fn apply(
    drive: &Drive,
    contract: &DataContract,
    apply: bool,
    platform_version: &PlatformVersion,
) -> FeeResult {
    drive
        .apply_contract(
            contract,
            BlockInfo::default(),
            apply,
            None,
            None,
            platform_version,
        )
        .expect("expected to apply the contract")
}

/// Changes the contract as an update does: a new document type and the next version.
fn change(contract: &mut DataContract, platform_version: &PlatformVersion) {
    contract
        .set_document_schema(
            "memo",
            platform_value!({
                "type": "object",
                "properties": {
                    "text": { "type": "string", "maxLength": 50, "position": 0 },
                },
                "additionalProperties": false,
            }),
            true,
            &mut vec![],
            platform_version,
        )
        .expect("expected to add a document type");
    contract.increment_version();
}

fn holding_of(
    drive: &Drive,
    contract: &DataContract,
    identity_id: Identifier,
    platform_version: &PlatformVersion,
) -> Option<ContractFeeShareHolding> {
    drive
        .fetch_contract_fee_share_holding(contract.id(), identity_id, None, platform_version)
        .expect("expected to read the holding")
}

fn paid_out(
    drive: &Drive,
    contract: &DataContract,
    platform_version: &PlatformVersion,
) -> Option<u128> {
    drive
        .fetch_contract_fee_shares_paid_out(contract.id(), None, platform_version)
        .expect("expected to read what was paid out")
}

/// Every key and element directly under `path`, in key order.
fn elements_under(
    drive: &Drive,
    path: Vec<Vec<u8>>,
    platform_version: &PlatformVersion,
) -> Vec<(Vec<u8>, Element)> {
    let (elements, _) = drive
        .grove
        .query_raw(
            &PathQuery::new_unsized(path, Query::new_range_full()),
            false,
            true,
            true,
            QueryResultType::QueryKeyElementPairResultType,
            None,
            &platform_version.drive.grove_version,
        )
        .unwrap()
        .expect("expected to read the tree");
    elements.to_key_elements()
}

fn path_vec<const N: usize>(path: [&[u8]; N]) -> Vec<Vec<u8>> {
    path.iter().map(|segment| segment.to_vec()).collect()
}

fn has_fee_shares_tree(
    drive: &Drive,
    contract: &DataContract,
    platform_version: &PlatformVersion,
) -> bool {
    elements_under(
        drive,
        path_vec(contract_other_path(contract.id_ref().as_bytes())),
        platform_version,
    )
    .iter()
    .any(|(key, _)| key.as_slice() == [CONTRACT_FEE_SHARES_KEY])
}

fn root_hash(drive: &Drive, platform_version: &PlatformVersion) -> [u8; 32] {
    drive
        .grove
        .root_hash(None, &platform_version.drive.grove_version)
        .unwrap()
        .expect("expected the root hash")
}

fn assert_grovedb_is_sound(drive: &Drive, platform_version: &PlatformVersion) {
    let issues = drive
        .grove
        .verify_grovedb(None, true, false, &platform_version.drive.grove_version)
        .expect("expected to verify the state");
    assert!(issues.is_empty(), "grovedb reported issues: {issues:?}");
}

/// What the holdings tree must hold for `fee_shares` as declared: one holding per allocation,
/// with its shares, nothing settled and nothing unclaimed.
fn assert_holdings_as_declared(
    drive: &Drive,
    contract: &DataContract,
    fee_shares: &ContractFeeShares,
    platform_version: &PlatformVersion,
) {
    let stored = elements_under(
        drive,
        path_vec(contract_fee_share_holdings_path(
            contract.id_ref().as_bytes(),
        )),
        platform_version,
    );
    let mut expected: Vec<(Vec<u8>, Element)> = fee_shares
        .allocations()
        .iter()
        .map(|allocation| {
            (
                allocation.identity.to_vec(),
                Element::new_item(encode_fee_share_holding(
                    &ContractFeeShareHolding::new_allocated(allocation.shares),
                )),
            )
        })
        .collect();
    expected.sort_by(|(left, _), (right, _)| left.cmp(right));
    assert_eq!(stored, expected);

    let mut held = 0u64;
    for allocation in fee_shares.allocations() {
        let holding = holding_of(drive, contract, allocation.identity, platform_version)
            .expect("expected a holding for the allocation");
        assert_eq!(
            holding,
            ContractFeeShareHolding {
                shares: allocation.shares,
                settled_index: 0,
                unclaimed: 0,
            }
        );
        held += u64::from(holding.shares);
    }
    assert_eq!(held, u64::from(fee_shares.total()));
    assert_eq!(paid_out(drive, contract, platform_version), Some(0));
}

#[test]
fn should_write_one_holding_per_allocation_and_nothing_paid_out_with_a_contract_declaring_fee_shares(
) {
    let platform_version = fee_shares_version();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let fee_shares = declaration();
    let contract = contract_with(fee_shares.clone(), platform_version);

    // An estimate prices the tree and writes nothing.
    let estimated = apply(&drive, &contract, false, platform_version);
    assert!(holding_of(&drive, &contract, holder(0x41), platform_version).is_none());
    assert_eq!(paid_out(&drive, &contract, platform_version), None);

    let applied = apply(&drive, &contract, true, platform_version);
    assert!(
        estimated.total_base_fee() >= applied.total_base_fee(),
        "estimated {estimated:?} under the applied {applied:?}"
    );

    assert_holdings_as_declared(&drive, &contract, &fee_shares, platform_version);
    // An identity the declaration does not name holds nothing.
    assert_eq!(
        holding_of(&drive, &contract, holder(0x44), platform_version),
        None
    );

    // The fee shares tree holds the holdings, the empty tree of the offers and what was paid
    // out, and nothing else.
    let fee_shares_tree = elements_under(
        &drive,
        path_vec(contract_fee_shares_path(contract.id_ref().as_bytes())),
        platform_version,
    );
    let keys: Vec<&[u8]> = fee_shares_tree
        .iter()
        .map(|(key, _)| key.as_slice())
        .collect();
    assert_eq!(keys, vec![b"H".as_slice(), b"O", b"P"]);
    assert!(fee_shares_tree[0].1.is_any_tree());
    assert!(fee_shares_tree[1].1.is_any_tree());
    assert_eq!(fee_shares_tree[2].1, Element::new_item(vec![0; 16]));
    let mut offers_path = path_vec(contract_fee_shares_path(contract.id_ref().as_bytes()));
    offers_path.push(CONTRACT_FEE_SHARE_OFFERS_KEY.to_vec());
    assert!(elements_under(&drive, offers_path, platform_version).is_empty());

    assert_grovedb_is_sound(&drive, platform_version);
}

/// The writes are paid for: a contract declaring fee shares costs more to store and to process
/// than the same contract declaring none, by more for more allocations.
#[test]
fn should_charge_storage_and_processing_for_the_holdings() {
    let platform_version = fee_shares_version();
    let fee_of = |contract: &DataContract| {
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        apply(&drive, contract, true, platform_version)
    };
    let one_allocation = |shares| {
        ContractFeeShares::V0(ContractFeeSharesV0 {
            total: shares,
            locked_until: None,
            allocations: vec![ContractFeeShareAllocation {
                identity: holder(0x41),
                shares,
                release: None,
            }],
        })
    };
    let most_allocations = most_allocations(platform_version);

    let none = fee_of(&ordinary_contract(platform_version));
    let one = fee_of(&contract_with(one_allocation(7), platform_version));
    let most = fee_of(&contract_with(most_allocations.clone(), platform_version));

    assert!(one.storage_fee > none.storage_fee, "{one:?} {none:?}");
    assert!(one.processing_fee > none.processing_fee, "{one:?} {none:?}");
    assert!(most.storage_fee > one.storage_fee, "{most:?} {one:?}");
    assert!(most.processing_fee > one.processing_fee, "{most:?} {one:?}");

    // The estimate of the largest declaration covers what it costs, and all of it is stored.
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let contract = contract_with(most_allocations.clone(), platform_version);
    let estimated = apply(&drive, &contract, false, platform_version);
    let applied = apply(&drive, &contract, true, platform_version);
    assert!(
        estimated.total_base_fee() >= applied.total_base_fee(),
        "estimated {estimated:?} under the applied {applied:?}"
    );
    assert_holdings_as_declared(&drive, &contract, &most_allocations, platform_version);
}

#[test]
fn should_cover_the_holdings_of_an_elected_contract_with_every_list_by_the_estimate() {
    let platform_version = fee_shares_version();
    let every_list = |fee_shares: Option<ContractFeeShares>| {
        let mut contract = ordinary_contract(platform_version);
        contract.set_config(DataContractConfig::V3(DataContractConfigV3 {
            moderation: Some(ContractModerationConfig {
                banlist: true,
                suspensions: true,
                warnings: true,
                moderators: ContractModerators::Elected(Box::new(ElectedModerators {
                    join_window: DEFAULT_ELECTION_WINDOW_SECONDS,
                    vote_window: DEFAULT_ELECTION_WINDOW_SECONDS,
                    challenge_cool_down: Some(1_209_600),
                    election_delay: None,
                    max_added_moderators: 0,
                    moderated_document_types: BTreeMap::new(),
                    interim: InterimModerators::ContractOwner,
                    owner_protected: false,
                })),
            }),
            fee_shares,
            ..Default::default()
        }));
        contract
    };
    for fee_shares in [declaration(), most_allocations(platform_version)] {
        // Created with them
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let contract = every_list(Some(fee_shares.clone()));
        let estimated = apply(&drive, &contract, false, platform_version);
        let applied = apply(&drive, &contract, true, platform_version);
        assert!(
            estimated.storage_fee >= applied.storage_fee
                && estimated.total_base_fee() >= applied.total_base_fee(),
            "create: estimated {estimated:?} under the applied {applied:?}"
        );

        // Added by an update
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        apply(&drive, &every_list(None), true, platform_version);
        let mut contract = every_list(Some(fee_shares.clone()));
        contract.increment_version();
        let estimated = apply(&drive, &contract, false, platform_version);
        let applied = apply(&drive, &contract, true, platform_version);
        assert!(
            estimated.storage_fee >= applied.storage_fee
                && estimated.total_base_fee() >= applied.total_base_fee(),
            "update: estimated {estimated:?} under the applied {applied:?}"
        );
        assert_holdings_as_declared(&drive, &contract, &fee_shares, platform_version);
    }
}

#[test]
fn should_keep_no_fee_shares_tree_for_a_contract_declaring_none() {
    for platform_version in [fee_shares_version(), PlatformVersion::latest()] {
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let mut contract = ordinary_contract(platform_version);
        apply(&drive, &contract, true, platform_version);
        change(&mut contract, platform_version);
        apply(&drive, &contract, true, platform_version);

        assert!(!has_fee_shares_tree(&drive, &contract, platform_version));
        assert_eq!(
            holding_of(&drive, &contract, holder(0x41), platform_version),
            None
        );
        assert_eq!(paid_out(&drive, &contract, platform_version), None);
    }
}

/// Fee shares may be added once, by an update, also to a contract stored with a version 2
/// config: the update then writes what a creation with them writes.
#[test]
fn should_write_the_holdings_when_an_update_adds_fee_shares() {
    let platform_version = fee_shares_version();

    for (fee_shares, stored_as_version_3) in [
        (declaration(), false),
        (declaration(), true),
        (most_allocations(platform_version), false),
    ] {
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let mut contract = ordinary_contract(platform_version);
        if stored_as_version_3 {
            contract.set_config(DataContractConfig::V3(Default::default()));
        }
        assert_eq!(
            matches!(contract.config(), DataContractConfig::V3(_)),
            stored_as_version_3
        );
        assert!(matches!(
            contract.config(),
            DataContractConfig::V2(_) | DataContractConfig::V3(_)
        ));
        apply(&drive, &contract, true, platform_version);
        assert!(!has_fee_shares_tree(&drive, &contract, platform_version));

        contract.set_config(
            contract
                .config()
                .clone()
                .with_fee_shares(Some(fee_shares.clone())),
        );
        contract.increment_version();
        assert!(matches!(contract.config(), DataContractConfig::V3(_)));

        let estimated = apply(&drive, &contract, false, platform_version);
        assert!(!has_fee_shares_tree(&drive, &contract, platform_version));
        let applied = apply(&drive, &contract, true, platform_version);
        assert!(
            estimated.total_base_fee() >= applied.total_base_fee(),
            "estimated {estimated:?} under the applied {applied:?}"
        );

        assert_holdings_as_declared(&drive, &contract, &fee_shares, platform_version);
        let stored = drive
            .fetch_contract(
                contract.id().to_buffer(),
                None,
                None,
                None,
                platform_version,
            )
            .unwrap()
            .expect("expected to fetch the contract")
            .expect("expected the contract to be stored");
        assert_eq!(stored.contract.config().fee_shares(), Some(&fee_shares));
        assert_grovedb_is_sound(&drive, platform_version);
    }
}

/// A declaration never changes, and the holdings say who holds what since: an update of a
/// contract that has fee shares leaves the tree as it is, whatever the holdings became.
#[test]
fn should_leave_the_holdings_as_they_are_when_a_contract_with_fee_shares_is_updated() {
    let platform_version = fee_shares_version();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let fee_shares = declaration();
    let mut contract = contract_with(fee_shares, platform_version);
    apply(&drive, &contract, true, platform_version);

    // A holding as later transitions will leave one: other shares, settled, with earnings.
    let moved = ContractFeeShareHolding {
        shares: 123_456,
        settled_index: 77,
        unclaimed: 9_000,
    };
    let contract_id = contract.id();
    let holdings_path = contract_fee_share_holdings_path(contract_id.as_slice());
    drive
        .grove
        .insert(
            &holdings_path,
            holder(0x41).as_slice(),
            Element::new_item(encode_fee_share_holding(&moved)),
            None,
            None,
            &platform_version.drive.grove_version,
        )
        .unwrap()
        .expect("expected to rewrite a holding");
    let before = elements_under(&drive, path_vec(holdings_path), platform_version);

    change(&mut contract, platform_version);
    let estimated = apply(&drive, &contract, false, platform_version);
    let applied = apply(&drive, &contract, true, platform_version);
    assert!(
        estimated.total_base_fee() >= applied.total_base_fee(),
        "estimated {estimated:?} under the applied {applied:?}"
    );

    assert_eq!(
        elements_under(&drive, path_vec(holdings_path), platform_version),
        before
    );
    assert_eq!(
        holding_of(&drive, &contract, holder(0x41), platform_version),
        Some(moved)
    );
    assert_eq!(paid_out(&drive, &contract, platform_version), Some(0));
    assert_grovedb_is_sound(&drive, platform_version);
}

/// A contract that declares no fee shares is written by generation 4 of the insertion exactly
/// as by generation 3, which protocol version 15 runs: the same fee, estimated and applied, and
/// the same state, for the creation and for an update. The same holds under the version that
/// selects fee shares, whose own state differs from the latest version's from the start.
#[test]
fn should_write_and_charge_an_ordinary_contract_as_before() {
    let run = |platform_version: &PlatformVersion| {
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let mut contract = ordinary_contract(platform_version);
        let mut fees = vec![
            apply(&drive, &contract, false, platform_version),
            apply(&drive, &contract, true, platform_version),
        ];
        let created = root_hash(&drive, platform_version);
        change(&mut contract, platform_version);
        fees.push(apply(&drive, &contract, false, platform_version));
        fees.push(apply(&drive, &contract, true, platform_version));
        (fees, created, root_hash(&drive, platform_version))
    };

    let mut fees_by_version = vec![];
    for platform_version in [PlatformVersion::latest(), fee_shares_version()] {
        assert_eq!(
            platform_version
                .drive
                .methods
                .contract
                .insert
                .insert_contract,
            4
        );
        let mut generation_3 = platform_version.clone();
        generation_3.drive.methods.contract.insert.insert_contract = 3;

        let before = run(&generation_3);
        assert_eq!(run(platform_version), before);
        assert!(before.0.iter().all(|fee| fee.storage_fee > 0));
        fees_by_version.push(before.0);
    }
    // The two versions charge the same.
    assert_eq!(fees_by_version[0], fees_by_version[1]);
}

/// The fee shares tree holds no credits: creating it leaves the sum of all credits, which every
/// block is checked against, where it was.
#[test]
fn should_leave_the_total_credits_of_the_platform_balanced() {
    let platform_version = fee_shares_version();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let balanced = |drive: &Drive| {
        drive
            .calculate_total_credits_balance(None, &platform_version.drive)
            .expect("expected to sum the credits")
            .ok()
            .expect("expected the sum to be judged")
    };
    assert!(balanced(&drive));
    apply(
        &drive,
        &contract_with(declaration(), platform_version),
        true,
        platform_version,
    );
    assert!(balanced(&drive));
}

#[test]
fn should_bill_the_reads_of_a_holding_and_of_what_was_paid_out() {
    let platform_version = fee_shares_version();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let contract = contract_with(declaration(), platform_version);
    apply(&drive, &contract, true, platform_version);
    let epoch = Epoch::new(0).expect("expected epoch 0");

    let (fee, holding) = drive
        .fetch_contract_fee_share_holding_with_fee(
            contract.id(),
            holder(0x42),
            &epoch,
            None,
            platform_version,
        )
        .expect("expected to read the holding");
    assert_eq!(
        holding,
        Some(ContractFeeShareHolding::new_allocated(300_000))
    );
    assert!(fee.processing_fee > 0);
    assert_eq!(fee.storage_fee, 0);

    // A holding that is not there is a billed read too.
    let (fee, holding) = drive
        .fetch_contract_fee_share_holding_with_fee(
            contract.id(),
            holder(0x44),
            &epoch,
            None,
            platform_version,
        )
        .expect("expected to read the holding");
    assert_eq!(holding, None);
    assert!(fee.processing_fee > 0);

    let (fee, paid_out) = drive
        .fetch_contract_fee_shares_paid_out_with_fee(contract.id(), &epoch, None, platform_version)
        .expect("expected to read what was paid out");
    assert_eq!(paid_out, Some(0));
    assert!(fee.processing_fee > 0);
    assert_eq!(fee.storage_fee, 0);
}

/// A stored holding of another size is corrupted state, never a panic and never a guess.
#[test]
fn should_report_a_malformed_stored_holding_as_corrupted_state() {
    let platform_version = fee_shares_version();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let contract = contract_with(declaration(), platform_version);
    apply(&drive, &contract, true, platform_version);
    drive
        .grove
        .insert(
            &contract_fee_share_holdings_path(contract.id_ref().as_bytes()),
            holder(0x41).as_slice(),
            Element::new_item(vec![0; CONTRACT_FEE_SHARE_HOLDING_SIZE - 1]),
            None,
            None,
            &platform_version.drive.grove_version,
        )
        .unwrap()
        .expect("expected to write a short holding");

    let result =
        drive.fetch_contract_fee_share_holding(contract.id(), holder(0x41), None, platform_version);
    assert!(
        matches!(
            &result,
            Err(Error::Drive(DriveError::CorruptedDriveState(message)))
                if message.contains("expected 28 bytes")
        ),
        "{result:?}"
    );
}

/// Before protocol version 16 no config can declare fee shares, and the tables select none of
/// the methods: asking is an error, never a read of a tree that cannot exist.
#[test]
fn should_refuse_the_fee_shares_methods_where_no_table_selects_them() {
    let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let not_active = |result: Result<(), Error>| {
        assert!(
            matches!(
                result,
                Err(Error::Drive(DriveError::VersionNotActive { .. }))
            ),
            "{result:?}"
        );
    };
    not_active(
        drive
            .fetch_contract_fee_share_holding(holder(1), holder(2), None, platform_version)
            .map(|_| ()),
    );
    not_active(
        drive
            .fetch_contract_fee_shares_paid_out(holder(1), None, platform_version)
            .map(|_| ()),
    );
    not_active(drive.insert_contract_fee_shares_operations(
        [1; 32],
        &declaration(),
        None,
        &mut None,
        &mut vec![],
        platform_version,
    ));
    for protocol_version in 1..=15 {
        let methods = &PlatformVersion::get(protocol_version)
            .expect("expected a known protocol version")
            .drive
            .methods
            .contract;
        assert!(methods.fee_shares.insert_contract_fee_shares.is_none());
        assert!(methods
            .fee_shares
            .fetch_contract_fee_share_holding
            .is_none());
        assert!(methods
            .fee_shares
            .fetch_contract_fee_shares_paid_out
            .is_none());
        assert!(methods
            .fee_shares
            .add_estimation_costs_for_contract_fee_shares
            .is_none());
        assert!(methods.insert.insert_contract < 4);
    }
}

#[test]
fn should_report_a_generation_of_the_fee_shares_methods_it_does_not_know() {
    let mut platform_version = fee_shares_version().clone();
    let methods = &mut platform_version.drive.methods.contract.fee_shares;
    methods.insert_contract_fee_shares = Some(1);
    methods.fetch_contract_fee_share_holding = Some(1);
    methods.fetch_contract_fee_shares_paid_out = Some(1);
    let drive = setup_drive_with_initial_state_structure(Some(&platform_version));
    let contract = contract_with(declaration(), &platform_version);

    let unknown = |result: Result<(), Error>| {
        assert!(
            matches!(
                result,
                Err(Error::Drive(DriveError::UnknownVersionMismatch {
                    received: 1,
                    ..
                }))
            ),
            "{result:?}"
        );
    };
    unknown(
        drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                None,
                None,
                &platform_version,
            )
            .map(|_| ()),
    );
    unknown(
        drive
            .fetch_contract_fee_share_holding(contract.id(), holder(0x41), None, &platform_version)
            .map(|_| ()),
    );
    unknown(
        drive
            .fetch_contract_fee_shares_paid_out(contract.id(), None, &platform_version)
            .map(|_| ()),
    );
}
