//! Drive-level tests of what a transfer of fee shares writes: the operations its action
//! converts to, the operations of an action built without reading the state, which can be
//! estimated and never applied, what the estimate covers, why two transfers cannot share a
//! Drive batch, and the keys its proof is of.

use crate::drive::contract::fee_pots::types::ContractFeeShareHolding;
use crate::drive::contract::paths::contract_fee_share_holdings_path;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::state_transition_action::action_convert_to_operations::DriveHighLevelOperationConverter;
use crate::state_transition_action::batch::batched_transition::share_transition::share_transfer_transition_action::ShareTransferTransitionAction;
use crate::state_transition_action::batch::batched_transition::share_transition::ShareTransitionAction;
use crate::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use crate::state_transition_action::batch::v0::BatchTransitionActionV0;
use crate::state_transition_action::batch::BatchTransitionAction;
use crate::util::batch::drive_op_batch::{ContractFeePotOperationType, IdentityOperationType};
use crate::util::batch::DriveOperation;
use crate::util::common::batch_proof::batch_item_query;
use crate::util::estimated_layers::EstimatedLayers;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::block::block_info::BlockInfo;
use dpp::block::epoch::Epoch;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
use dpp::data_contract::config::fee_shares::{
    ContractFeeShareAllocation, ContractFeeShares, FeeShareHoldingAfterTransfer,
    FeeShareTransferSettlement,
};
use dpp::data_contract::DataContract;
use dpp::fee::fee_result::FeeResult;
use dpp::identifier::Identifier;
use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransition;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::share_base_transition::v0::ShareBaseTransitionV0;
use dpp::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
use dpp::state_transition::batch_transition::share_transfer_transition::{
    ShareTransferTransition, ShareTransferTransitionV0,
};
use dpp::tests::fixtures::get_data_contract_fixture;
use dpp::version::mocks::v10_test::TEST_PLATFORM_V10;
use dpp::version::PlatformVersion;
use grovedb::batch::KeyInfoPath;
use grovedb::EstimatedLayerCount;
use grovedb::PathQuery;

const OWNER: u8 = 0x40;
const SENDER: u8 = 0x41;
const HOLDER: u8 = 0x42;
const NEWCOMER: u8 = 0x43;

/// The platform version that selects fee shares. No network runs it.
fn fee_shares_version() -> &'static PlatformVersion {
    &TEST_PLATFORM_V10
}

fn id(byte: u8) -> Identifier {
    Identifier::from([byte; 32])
}

/// The fixture contract, with 600,000 and 400,000 of a million shares when `with_fee_shares`.
fn contract(with_fee_shares: bool, platform_version: &PlatformVersion) -> DataContract {
    let mut contract =
        get_data_contract_fixture(Some(id(OWNER)), 0, platform_version.protocol_version)
            .data_contract_owned();
    if with_fee_shares {
        let fee_shares = ContractFeeShares::V0(ContractFeeSharesV0 {
            total: 1_000_000,
            locked_until: None,
            allocations: vec![
                ContractFeeShareAllocation {
                    identity: id(SENDER),
                    shares: 600_000,
                    release: None,
                },
                ContractFeeShareAllocation {
                    identity: id(HOLDER),
                    shares: 400_000,
                    release: None,
                },
            ],
        });
        contract.set_config(contract.config().clone().with_fee_shares(Some(fee_shares)));
    }
    contract
}

fn drive_with_contract(platform_version: &PlatformVersion) -> (Drive, DataContract) {
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let contract = contract(true, platform_version);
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
    (drive, contract)
}

fn run(
    drive: &Drive,
    operations: Vec<DriveOperation>,
    apply: bool,
    platform_version: &PlatformVersion,
) -> Result<FeeResult, Error> {
    drive.apply_drive_operations(
        operations,
        apply,
        &BlockInfo::default(),
        None,
        platform_version,
    )
}

fn holding(shares: u32, settled_index: u128, unclaimed: u64) -> ContractFeeShareHolding {
    ContractFeeShareHolding {
        shares,
        settled_index,
        unclaimed,
    }
}

fn holding_of(
    drive: &Drive,
    contract: &DataContract,
    identity: u8,
    platform_version: &PlatformVersion,
) -> Option<ContractFeeShareHolding> {
    drive
        .fetch_contract_fee_share_holding(contract.id(), id(identity), None, platform_version)
        .expect("expected to read the holding")
}

fn transfer(contract: &DataContract, recipient: u8, shares: u32) -> ShareTransferTransition {
    ShareTransferTransition::V0(ShareTransferTransitionV0 {
        base: ShareBaseTransition::V0(ShareBaseTransitionV0 {
            identity_contract_nonce: 7,
            data_contract_id: contract.id(),
        }),
        recipient_id: id(recipient),
        shares,
    })
}

/// The operations of a batch of `sender` holding the one share action `action`
fn operations_of(
    sender: u8,
    action: ShareTransferTransitionAction,
    platform_version: &PlatformVersion,
) -> Result<Vec<DriveOperation<'static>>, Error> {
    BatchTransitionAction::V0(BatchTransitionActionV0 {
        owner_id: id(sender),
        transitions: vec![BatchedTransitionAction::ShareAction(
            ShareTransitionAction::TransferAction(action),
        )],
        ..Default::default()
    })
    .into_high_level_drive_operations(&Epoch::new(0).expect("epoch"), platform_version)
}

/// The fee shares operations among `operations`, without the nonce: the identities of these
/// tests are not registered.
fn holdings_writes(operations: Vec<DriveOperation<'static>>) -> Vec<DriveOperation<'static>> {
    operations
        .into_iter()
        .filter(|operation| matches!(operation, DriveOperation::ContractFeePotOperation(_)))
        .collect()
}

#[test]
fn should_convert_a_settled_transfer_to_the_nonce_and_the_two_holdings() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);
    let settlement = FeeShareTransferSettlement {
        sender: FeeShareHoldingAfterTransfer::Updated(holding(500_000, 9, 5_400_000)),
        recipient: holding(100_000, 9, 0),
    };
    let action = ShareTransferTransitionAction::from_borrowed_transition_with_settlement(
        &transfer(&contract, NEWCOMER, 100_000),
        settlement,
        None,
    );

    let operations =
        operations_of(SENDER, action, platform_version).expect("expected to convert the action");

    assert_eq!(operations.len(), 3);
    assert!(matches!(
        &operations[0],
        DriveOperation::IdentityOperation(IdentityOperationType::UpdateIdentityContractNonce {
            identity_id,
            contract_id,
            nonce: 7,
        }) if *identity_id == [SENDER; 32] && *contract_id == contract.id().to_buffer()
    ));
    assert!(matches!(
        &operations[1],
        DriveOperation::ContractFeePotOperation(ContractFeePotOperationType::SetFeeShareHolding {
            contract_id,
            identity_id,
            holding: written,
        }) if *contract_id == contract.id()
            && *identity_id == id(SENDER)
            && *written == holding(500_000, 9, 5_400_000)
    ));
    assert!(matches!(
        &operations[2],
        DriveOperation::ContractFeePotOperation(ContractFeePotOperationType::SetFeeShareHolding {
            contract_id,
            identity_id,
            holding: written,
        }) if *contract_id == contract.id()
            && *identity_id == id(NEWCOMER)
            && *written == holding(100_000, 9, 0)
    ));

    // Applied, the holdings are what the action carried, and nobody else's moved.
    run(&drive, holdings_writes(operations), true, platform_version)
        .expect("expected to apply the holdings");
    assert_eq!(
        holding_of(&drive, &contract, SENDER, platform_version),
        Some(holding(500_000, 9, 5_400_000))
    );
    assert_eq!(
        holding_of(&drive, &contract, NEWCOMER, platform_version),
        Some(holding(100_000, 9, 0))
    );
    assert_eq!(
        holding_of(&drive, &contract, HOLDER, platform_version),
        Some(holding(400_000, 0, 0))
    );
}

#[test]
fn should_remove_the_holding_of_a_sender_the_transfer_empties() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);
    let action = ShareTransferTransitionAction::from_borrowed_transition_with_settlement(
        &transfer(&contract, HOLDER, 600_000),
        FeeShareTransferSettlement {
            sender: FeeShareHoldingAfterTransfer::Removed,
            recipient: holding(1_000_000, 0, 0),
        },
        None,
    );

    let operations =
        operations_of(SENDER, action, platform_version).expect("expected to convert the action");

    assert!(matches!(
        &operations[1],
        DriveOperation::ContractFeePotOperation(
            ContractFeePotOperationType::RemoveFeeShareHolding { identity_id, .. }
        ) if *identity_id == id(SENDER)
    ));
    run(&drive, holdings_writes(operations), true, platform_version)
        .expect("expected to apply the holdings");
    assert_eq!(
        holding_of(&drive, &contract, SENDER, platform_version),
        None
    );
    assert_eq!(
        holding_of(&drive, &contract, HOLDER, platform_version),
        Some(holding(1_000_000, 0, 0))
    );
}

/// The mempool builds a transfer's action without reading the state: its operations say what
/// the two writes cost, and applying them is an error, never a write of made-up holdings.
#[test]
fn should_estimate_a_transfer_whose_state_was_not_read_and_refuse_to_apply_it() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);
    let action = ShareTransferTransitionAction::from_borrowed_transition_for_estimation(&transfer(
        &contract, NEWCOMER, 100_000,
    ));
    let operations =
        operations_of(SENDER, action, platform_version).expect("expected to convert the action");
    // The nonce, the two holdings and the sender's offer, which a transfer may lower.
    assert_eq!(operations.len(), 4);
    assert!(matches!(
        &operations[3],
        DriveOperation::ContractFeePotOperation(
            ContractFeePotOperationType::EstimateFeeShareOfferWrite {
                contract_id,
                seller_id,
                removal: false,
            }
        ) if *contract_id == contract.id() && *seller_id == id(SENDER)
    ));
    for (operation, identity) in operations[1..3].iter().zip([SENDER, NEWCOMER]) {
        assert!(matches!(
            operation,
            DriveOperation::ContractFeePotOperation(
                ContractFeePotOperationType::EstimateFeeShareHoldingWrite {
                    contract_id,
                    identity_id,
                }
            ) if *contract_id == contract.id() && *identity_id == id(identity)
        ));
    }
    let writes = holdings_writes(operations);

    let estimated = run(&drive, writes.clone(), false, platform_version)
        .expect("expected to estimate the transfer");
    assert!(estimated.processing_fee > 0);
    assert!(
        estimated.storage_fee > 0,
        "the estimate covers the storage of a new holding"
    );

    let applied = run(&drive, writes, true, platform_version);
    assert!(
        matches!(
            applied,
            Err(Error::Drive(DriveError::CorruptedCodeExecution(_)))
        ),
        "{applied:?}"
    );
    // Nothing was written.
    assert_eq!(
        holding_of(&drive, &contract, SENDER, platform_version),
        Some(holding(600_000, 0, 0))
    );
    assert_eq!(
        holding_of(&drive, &contract, NEWCOMER, platform_version),
        None
    );
}

/// The number of holdings is not bounded by the number of shares: a holder that gave all of its
/// shares away keeps its holding until it claims. So no write to a contract that has its fee
/// shares already is estimated for a known number of holdings.
#[test]
fn should_estimate_no_known_number_of_holdings() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);
    let layers_of = |write: &dyn Fn(&mut Option<EstimatedLayers>) -> Result<(), Error>| {
        let mut layers = Some(EstimatedLayers::new());
        write(&mut layers).expect("expected to estimate the write");
        layers.expect("expected the layers")
    };
    for (case, layers) in [
        (
            "set",
            layers_of(&|layers| {
                drive
                    .set_contract_fee_share_holding_operations(
                        contract.id(),
                        id(SENDER),
                        &holding(1, 0, 0),
                        layers,
                        platform_version,
                    )
                    .map(|_| ())
            }),
        ),
        (
            "remove",
            layers_of(&|layers| {
                drive
                    .remove_contract_fee_share_holding_operations(
                        contract.id(),
                        id(SENDER),
                        layers,
                        None,
                        platform_version,
                    )
                    .map(|_| ())
            }),
        ),
        (
            "add to paid out",
            layers_of(&|layers| {
                drive
                    .add_to_contract_fee_shares_paid_out_operations(
                        contract.id(),
                        1,
                        layers,
                        None,
                        platform_version,
                    )
                    .map(|_| ())
            }),
        ),
    ] {
        let path = KeyInfoPath::from_known_path(contract_fee_share_holdings_path(
            contract.id_ref().as_slice(),
        ));
        let layer = layers.get(&path).expect("expected the holdings layer");
        assert!(
            matches!(
                layer.estimated_layer_count,
                EstimatedLayerCount::PotentiallyAtMaxElements
            ),
            "{case}: {:?}",
            layer.estimated_layer_count
        );
    }
}

/// What the mempool estimates for a transfer is no less than what any transfer costs when
/// applied: to a newcomer, whose holding is new, to a holder, and one that empties the sender.
#[test]
fn should_estimate_the_writes_of_a_transfer_at_no_less_than_they_cost() {
    let platform_version = fee_shares_version();
    let cases: [(&str, u8, FeeShareTransferSettlement); 3] = [
        (
            "to a newcomer",
            NEWCOMER,
            FeeShareTransferSettlement {
                sender: FeeShareHoldingAfterTransfer::Updated(holding(500_000, 3, 9)),
                recipient: holding(100_000, 3, 0),
            },
        ),
        (
            "to a holder",
            HOLDER,
            FeeShareTransferSettlement {
                sender: FeeShareHoldingAfterTransfer::Updated(holding(500_000, 3, 9)),
                recipient: holding(500_000, 3, 7),
            },
        ),
        (
            "emptying the sender, to a newcomer",
            NEWCOMER,
            FeeShareTransferSettlement {
                sender: FeeShareHoldingAfterTransfer::Removed,
                recipient: holding(600_000, 0, 0),
            },
        ),
    ];
    for (case, recipient, settlement) in cases {
        let (drive, contract) = drive_with_contract(platform_version);
        let transition = transfer(&contract, recipient, 100_000);
        let estimate_of = holdings_writes(
            operations_of(
                SENDER,
                ShareTransferTransitionAction::from_borrowed_transition_for_estimation(&transition),
                platform_version,
            )
            .expect("expected to convert the action"),
        );
        let writes = holdings_writes(
            operations_of(
                SENDER,
                ShareTransferTransitionAction::from_borrowed_transition_with_settlement(
                    &transition,
                    settlement,
                    None,
                ),
                platform_version,
            )
            .expect("expected to convert the action"),
        );

        let estimated =
            run(&drive, estimate_of, false, platform_version).expect("expected to estimate");
        let applied = run(&drive, writes, true, platform_version).expect("expected to apply");

        assert!(
            estimated.processing_fee >= applied.processing_fee,
            "{case}: estimated {} and applied {}",
            estimated.processing_fee,
            applied.processing_fee
        );
        assert!(
            estimated.storage_fee >= applied.storage_fee,
            "{case}: estimated {} and applied {}",
            estimated.storage_fee,
            applied.storage_fee
        );
        // The sender pays the storage of a holding the recipient did not have, and no other.
        assert_eq!(
            applied.storage_fee > 0,
            recipient == NEWCOMER,
            "{case}: {}",
            applied.storage_fee
        );
    }
}

/// An action writes the holdings as it read and settled them, so two transfers by one holder
/// judged against one state cannot be applied as one Drive batch: the second would discard
/// what the first settled. Drive refuses such a batch and writes nothing; a batch of several
/// items is applied item by item for this reason.
#[test]
fn should_refuse_two_transfers_of_one_holder_in_one_drive_batch() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);
    let first = ShareTransferTransitionAction::from_borrowed_transition_with_settlement(
        &transfer(&contract, HOLDER, 100_000),
        FeeShareTransferSettlement {
            sender: FeeShareHoldingAfterTransfer::Updated(holding(500_000, 0, 0)),
            recipient: holding(500_000, 0, 0),
        },
        None,
    );
    let second = ShareTransferTransitionAction::from_borrowed_transition_with_settlement(
        &transfer(&contract, NEWCOMER, 100_000),
        FeeShareTransferSettlement {
            sender: FeeShareHoldingAfterTransfer::Updated(holding(500_000, 0, 0)),
            recipient: holding(100_000, 0, 0),
        },
        None,
    );
    let mut writes =
        holdings_writes(operations_of(SENDER, first, platform_version).expect("expected ops"));
    writes.extend(holdings_writes(
        operations_of(SENDER, second, platform_version).expect("expected ops"),
    ));

    for apply in [false, true] {
        let result = run(&drive, writes.clone(), apply, platform_version);
        assert!(
            matches!(
                result,
                Err(Error::Drive(DriveError::CorruptedCodeExecution(_)))
            ),
            "apply {apply}: {result:?}"
        );
    }
    assert_eq!(
        holding_of(&drive, &contract, SENDER, platform_version),
        Some(holding(600_000, 0, 0))
    );
    assert_eq!(
        holding_of(&drive, &contract, NEWCOMER, platform_version),
        None
    );
}

#[test]
fn should_refuse_the_conversion_of_a_transfer_where_no_table_selects_it() {
    let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
    let contract = contract(false, platform_version);
    let action = ShareTransferTransitionAction::from_borrowed_transition_for_estimation(&transfer(
        &contract, HOLDER, 1,
    ));
    let result = operations_of(SENDER, action, platform_version);
    assert!(
        matches!(
            result,
            Err(Error::Drive(DriveError::VersionNotActive { .. }))
        ),
        "{result:?}"
    );
}

#[test]
fn should_report_a_generation_of_the_transfer_conversion_it_does_not_know() {
    let mut platform_version = fee_shares_version().clone();
    platform_version
        .drive
        .methods
        .state_transitions
        .convert_to_high_level_operations
        .share_transfer_transition = Some(1);
    let contract = contract(true, &platform_version);
    let action = ShareTransferTransitionAction::from_borrowed_transition_for_estimation(&transfer(
        &contract, HOLDER, 1,
    ));
    let result = operations_of(SENDER, action, &platform_version);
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
}

/// One query proves the holdings of both sides of a transfer, a holding or its absence, and
/// each verifies as a subset of the proof to the root hash of the state.
#[test]
fn should_prove_the_holdings_of_both_sides_of_a_transfer_with_one_query() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);
    let state_root_hash = drive
        .grove
        .root_hash(None, &platform_version.drive.grove_version)
        .unwrap()
        .expect("expected the root hash");
    let proof = drive
        .grove_get_proved_path_query(
            &Drive::contract_fee_share_holdings_query(
                contract.id().to_buffer(),
                &[[SENDER; 32], [NEWCOMER; 32]],
            ),
            None,
            &mut vec![],
            &platform_version.drive,
        )
        .expect("expected to prove the holdings");

    for (identity, expected) in [(SENDER, Some(holding(600_000, 0, 0))), (NEWCOMER, None)] {
        let (proved_root_hash, proved) = Drive::verify_contract_fee_share_holding(
            &proof,
            contract.id(),
            id(identity),
            true,
            platform_version,
        )
        .expect("expected the proof to verify");
        assert_eq!(proved_root_hash, state_root_hash);
        assert_eq!(proved, expected);
    }
    // A holding the query did not name is not in the proof.
    assert!(Drive::verify_contract_fee_share_holding(
        &proof,
        contract.id(),
        id(HOLDER),
        true,
        platform_version,
    )
    .is_err());
}

/// The keys a transfer's proof is of follow from the transfer and its signer alone: the same
/// query is built whether the contract the prover or the verifier holds declares fee shares
/// or not. A contract may gain its fee shares in the block a proof is of, and whoever
/// verifies the state before and after it holds one copy of the contract.
#[test]
fn should_build_the_same_proof_query_whatever_the_contract_declares() {
    let platform_version = fee_shares_version();
    let with = contract(true, platform_version);
    let without = contract(false, platform_version);
    assert_eq!(with.id(), without.id());
    let item = ShareTransition::Transfer(transfer(&with, NEWCOMER, 5));

    let query_with = batch_item_query(
        BatchedTransitionRef::Share(&item),
        &with,
        id(SENDER),
        platform_version,
    )
    .expect("expected a query");
    let query_without = batch_item_query(
        BatchedTransitionRef::Share(&item),
        &without,
        id(SENDER),
        platform_version,
    )
    .expect("expected a query");

    assert_eq!(query_with, query_without);
    // The two holdings and the sender's offer.
    let parts = Drive::contract_fee_share_transfer_queries(
        with.id().to_buffer(),
        [SENDER; 32],
        [NEWCOMER; 32],
    );
    assert_eq!(
        query_with,
        PathQuery::merge(
            parts.iter().collect(),
            &platform_version.drive.grove_version
        )
        .expect("expected to merge")
    );
    let terminals = query_with
        .terminal_keys(10, &platform_version.drive.grove_version)
        .expect("expected the keys");
    assert_eq!(terminals.len(), 3);
}
