//! The offers of fee shares for sale in Drive: their storage, the operations of the `setPrice`
//! and purchase actions and of a transfer that lowers an offer, what the mempool estimates for
//! them, and the queries their proofs are of.

use crate::drive::contract::fee_pots::types::{ContractFeeShareHolding, ContractFeeShareOffer};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::state_transition_action::action_convert_to_operations::DriveHighLevelOperationConverter;
use crate::state_transition_action::batch::batched_transition::share_transition::share_purchase_transition_action::SharePurchaseTransitionAction;
use crate::state_transition_action::batch::batched_transition::share_transition::share_set_price_transition_action::ShareSetPriceTransitionAction;
use crate::state_transition_action::batch::batched_transition::share_transition::share_transfer_transition_action::ShareTransferTransitionAction;
use crate::state_transition_action::batch::batched_transition::share_transition::ShareTransitionAction;
use crate::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use crate::state_transition_action::batch::v0::BatchTransitionActionV0;
use crate::state_transition_action::batch::BatchTransitionAction;
use crate::util::batch::drive_op_batch::{ContractFeePotOperationType, IdentityOperationType};
use crate::util::batch::DriveOperation;
use crate::util::common::batch_proof::{batch_item_query, fee_share_item_queries};
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::block::block_info::BlockInfo;
use dpp::block::epoch::Epoch;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
use dpp::data_contract::config::fee_shares::{
    ContractFeeShareAllocation, ContractFeeShares, FeeShareHoldingAfterTransfer,
    FeeShareOfferChange, FeeSharePurchaseSettlement, FeeShareTransferSettlement,
};
use dpp::data_contract::DataContract;
use dpp::fee::fee_result::FeeResult;
use dpp::identifier::Identifier;
use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransition;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::share_base_transition::v0::ShareBaseTransitionV0;
use dpp::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
use dpp::state_transition::batch_transition::share_purchase_transition::{
    SharePurchaseTransition, SharePurchaseTransitionV0,
};
use dpp::state_transition::batch_transition::share_set_price_transition::{
    ShareSetPriceTransition, ShareSetPriceTransitionV0,
};
use dpp::state_transition::batch_transition::share_transfer_transition::{
    ShareTransferTransition, ShareTransferTransitionV0,
};
use dpp::tests::fixtures::get_data_contract_fixture;
use dpp::version::mocks::v10_test::TEST_PLATFORM_V10;
use dpp::version::PlatformVersion;
use grovedb::PathQuery;
use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;

const OWNER: u8 = 0x40;
const SELLER: u8 = 0x41;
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
                    identity: id(SELLER),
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

fn offer(shares: u32, price_per_share: u64) -> ContractFeeShareOffer {
    ContractFeeShareOffer {
        shares,
        price_per_share,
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

fn offer_of(
    drive: &Drive,
    contract: &DataContract,
    identity: u8,
    platform_version: &PlatformVersion,
) -> Option<ContractFeeShareOffer> {
    drive
        .fetch_contract_fee_share_offer(contract.id(), id(identity), None, platform_version)
        .expect("expected to read the offer")
}

fn set_offer(
    contract: &DataContract,
    seller: u8,
    offer: ContractFeeShareOffer,
) -> DriveOperation<'static> {
    DriveOperation::ContractFeePotOperation(ContractFeePotOperationType::SetFeeShareOffer {
        contract_id: contract.id(),
        seller_id: id(seller),
        offer,
    })
}

fn remove_offer(contract: &DataContract, seller: u8) -> DriveOperation<'static> {
    DriveOperation::ContractFeePotOperation(ContractFeePotOperationType::RemoveFeeShareOffer {
        contract_id: contract.id(),
        seller_id: id(seller),
    })
}

fn base(contract: &DataContract) -> ShareBaseTransition {
    ShareBaseTransition::V0(ShareBaseTransitionV0 {
        identity_contract_nonce: 7,
        data_contract_id: contract.id(),
    })
}

fn set_price(
    contract: &DataContract,
    offer: Option<ContractFeeShareOffer>,
) -> ShareSetPriceTransition {
    ShareSetPriceTransition::V0(ShareSetPriceTransitionV0 {
        base: base(contract),
        offer,
    })
}

fn purchase(
    contract: &DataContract,
    seller: u8,
    shares: u32,
    total_agreed_price: u64,
) -> SharePurchaseTransition {
    SharePurchaseTransition::V0(SharePurchaseTransitionV0 {
        base: base(contract),
        seller_id: id(seller),
        shares,
        total_agreed_price,
    })
}

fn transfer(contract: &DataContract, recipient: u8, shares: u32) -> ShareTransferTransition {
    ShareTransferTransition::V0(ShareTransferTransitionV0 {
        base: base(contract),
        recipient_id: id(recipient),
        shares,
    })
}

/// The operations of a batch of `signer` holding the one share action `action`
fn operations_of(
    signer: u8,
    action: impl Into<ShareTransitionAction>,
    platform_version: &PlatformVersion,
) -> Result<Vec<DriveOperation<'static>>, Error> {
    BatchTransitionAction::V0(BatchTransitionActionV0 {
        owner_id: id(signer),
        transitions: vec![BatchedTransitionAction::ShareAction(action.into())],
        ..Default::default()
    })
    .into_high_level_drive_operations(&Epoch::new(0).expect("epoch"), platform_version)
}

/// The fee shares operations among `operations`, without the nonce and the balances: the
/// identities of these tests are not registered.
fn fee_share_writes(operations: Vec<DriveOperation<'static>>) -> Vec<DriveOperation<'static>> {
    operations
        .into_iter()
        .filter(|operation| matches!(operation, DriveOperation::ContractFeePotOperation(_)))
        .collect()
}

#[test]
fn should_store_replace_and_remove_an_offer() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);
    assert_eq!(offer_of(&drive, &contract, SELLER, platform_version), None);

    let first = run(
        &drive,
        vec![set_offer(&contract, SELLER, offer(100_000, 5_000))],
        true,
        platform_version,
    )
    .expect("expected to store the offer");
    assert!(first.storage_fee > 0, "a new offer is new storage");
    assert_eq!(
        offer_of(&drive, &contract, SELLER, platform_version),
        Some(offer(100_000, 5_000))
    );
    // Nobody else has one, and the holdings are untouched.
    assert_eq!(offer_of(&drive, &contract, HOLDER, platform_version), None);
    assert_eq!(
        holding_of(&drive, &contract, SELLER, platform_version),
        Some(holding(600_000, 0, 0))
    );

    // A new offer replaces the old one, and adds no bytes: every offer has one size.
    let second = run(
        &drive,
        vec![set_offer(&contract, SELLER, offer(u32::MAX, u64::MAX))],
        true,
        platform_version,
    )
    .expect("expected to replace the offer");
    assert_eq!(second.storage_fee, 0);
    assert_eq!(
        offer_of(&drive, &contract, SELLER, platform_version),
        Some(offer(u32::MAX, u64::MAX))
    );

    let removed = run(
        &drive,
        vec![remove_offer(&contract, SELLER)],
        true,
        platform_version,
    )
    .expect("expected to remove the offer");
    // An offer carries no storage flags: its removal refunds nobody.
    assert_eq!(removed.storage_fee, 0);
    assert!(removed.fee_refunds.0.is_empty());
    assert_eq!(offer_of(&drive, &contract, SELLER, platform_version), None);
}

#[test]
fn should_read_an_offer_with_the_fee_of_the_read() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);
    let epoch = Epoch::new(0).expect("epoch");
    let (fee, read) = drive
        .fetch_contract_fee_share_offer_with_fee(
            contract.id(),
            id(SELLER),
            &epoch,
            None,
            platform_version,
        )
        .expect("expected to read");
    assert_eq!(read, None);
    assert!(fee.processing_fee > 0, "an offer that is not there is read");

    run(
        &drive,
        vec![set_offer(&contract, SELLER, offer(7, 9))],
        true,
        platform_version,
    )
    .expect("expected to store the offer");
    let (fee, read) = drive
        .fetch_contract_fee_share_offer_with_fee(
            contract.id(),
            id(SELLER),
            &epoch,
            None,
            platform_version,
        )
        .expect("expected to read");
    assert_eq!(read, Some(offer(7, 9)));
    assert!(fee.processing_fee > 0);

    // A contract without fee shares has no offers tree: nobody offers anything in it.
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let without = contract_without_fee_shares(&drive, platform_version);
    assert_eq!(offer_of(&drive, &without, SELLER, platform_version), None);
}

fn contract_without_fee_shares(drive: &Drive, platform_version: &PlatformVersion) -> DataContract {
    let contract = contract(false, platform_version);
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
    contract
}

#[test]
fn should_refuse_the_offer_methods_where_no_table_selects_them() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);
    let before_fee_shares = PlatformVersion::get(15).expect("expected protocol version 15");
    assert!(matches!(
        drive.fetch_contract_fee_share_offer(contract.id(), id(SELLER), None, before_fee_shares),
        Err(Error::Drive(DriveError::VersionNotActive { .. }))
    ));
    assert!(matches!(
        drive.set_contract_fee_share_offer_operations(
            contract.id(),
            id(SELLER),
            &offer(1, 1),
            &mut None,
            before_fee_shares
        ),
        Err(Error::Drive(DriveError::VersionNotActive { .. }))
    ));
    assert!(matches!(
        drive.remove_contract_fee_share_offer_operations(
            contract.id(),
            id(SELLER),
            &mut None,
            None,
            before_fee_shares
        ),
        Err(Error::Drive(DriveError::VersionNotActive { .. }))
    ));
    assert!(matches!(
        Drive::verify_contract_fee_share_offer(
            &[],
            contract.id(),
            id(SELLER),
            false,
            before_fee_shares
        ),
        Err(Error::Drive(DriveError::VersionNotActive { .. }))
    ));

    let mut unknown = TEST_PLATFORM_V10;
    unknown
        .drive
        .methods
        .contract
        .fee_shares
        .fetch_contract_fee_share_offer = Some(1);
    unknown
        .drive
        .methods
        .contract
        .fee_shares
        .set_contract_fee_share_offer = Some(1);
    unknown
        .drive
        .methods
        .contract
        .fee_shares
        .remove_contract_fee_share_offer = Some(1);
    assert!(matches!(
        drive.fetch_contract_fee_share_offer(contract.id(), id(SELLER), None, &unknown),
        Err(Error::Drive(DriveError::UnknownVersionMismatch {
            received: 1,
            ..
        }))
    ));
    assert!(matches!(
        drive.set_contract_fee_share_offer_operations(
            contract.id(),
            id(SELLER),
            &offer(1, 1),
            &mut None,
            &unknown
        ),
        Err(Error::Drive(DriveError::UnknownVersionMismatch {
            received: 1,
            ..
        }))
    ));
    assert!(matches!(
        drive.remove_contract_fee_share_offer_operations(
            contract.id(),
            id(SELLER),
            &mut None,
            None,
            &unknown
        ),
        Err(Error::Drive(DriveError::UnknownVersionMismatch {
            received: 1,
            ..
        }))
    ));
}

/// An offer is written as it was judged against the seller's holding, so two writes of one
/// offer in one Drive batch would keep only the last: Drive refuses such a batch and writes
/// nothing. A holding and an offer of one identity are different keys and share a batch.
#[test]
fn should_refuse_two_writes_of_one_offer_in_one_drive_batch() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);
    for second in [
        set_offer(&contract, SELLER, offer(2, 2)),
        remove_offer(&contract, SELLER),
        DriveOperation::ContractFeePotOperation(
            ContractFeePotOperationType::EstimateFeeShareOfferWrite {
                contract_id: contract.id(),
                seller_id: id(SELLER),
                removal: false,
            },
        ),
    ] {
        let result = run(
            &drive,
            vec![set_offer(&contract, SELLER, offer(1, 1)), second],
            true,
            platform_version,
        );
        assert!(
            matches!(
                result,
                Err(Error::Drive(DriveError::CorruptedCodeExecution(message)))
                    if message.contains("fee share offer")
            ),
            "{result:?}"
        );
        assert_eq!(offer_of(&drive, &contract, SELLER, platform_version), None);
    }

    // The offers of two sellers, and a seller's holding beside its offer, are fine.
    run(
        &drive,
        vec![
            set_offer(&contract, SELLER, offer(1, 1)),
            set_offer(&contract, HOLDER, offer(2, 2)),
            DriveOperation::ContractFeePotOperation(
                ContractFeePotOperationType::SetFeeShareHolding {
                    contract_id: contract.id(),
                    identity_id: id(SELLER),
                    holding: holding(600_000, 1, 1),
                },
            ),
        ],
        true,
        platform_version,
    )
    .expect("expected to apply");
    assert_eq!(
        offer_of(&drive, &contract, SELLER, platform_version),
        Some(offer(1, 1))
    );
    assert_eq!(
        offer_of(&drive, &contract, HOLDER, platform_version),
        Some(offer(2, 2))
    );
}

#[test]
fn should_convert_a_judged_set_price_to_the_nonce_and_the_offer() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);
    let offered = offer(250_000, 4_000);

    let operations = operations_of(
        SELLER,
        ShareSetPriceTransitionAction::from_borrowed_transition_judged_against_state(&set_price(
            &contract,
            Some(offered),
        )),
        platform_version,
    )
    .expect("expected to convert the action");
    assert_eq!(operations.len(), 2);
    assert!(matches!(
        &operations[0],
        DriveOperation::IdentityOperation(IdentityOperationType::UpdateIdentityContractNonce {
            identity_id,
            contract_id,
            nonce: 7,
        }) if *identity_id == [SELLER; 32] && *contract_id == contract.id().to_buffer()
    ));
    assert!(matches!(
        &operations[1],
        DriveOperation::ContractFeePotOperation(ContractFeePotOperationType::SetFeeShareOffer {
            contract_id,
            seller_id,
            offer,
        }) if *contract_id == contract.id() && *seller_id == id(SELLER) && *offer == offered
    ));
    run(&drive, fee_share_writes(operations), true, platform_version).expect("expected to apply");
    assert_eq!(
        offer_of(&drive, &contract, SELLER, platform_version),
        Some(offered)
    );

    // The withdrawal removes it.
    let operations = operations_of(
        SELLER,
        ShareSetPriceTransitionAction::from_borrowed_transition_judged_against_state(&set_price(
            &contract, None,
        )),
        platform_version,
    )
    .expect("expected to convert the action");
    assert_eq!(operations.len(), 2);
    assert!(matches!(
        &operations[1],
        DriveOperation::ContractFeePotOperation(
            ContractFeePotOperationType::RemoveFeeShareOffer {
                contract_id,
                seller_id,
            }
        ) if *contract_id == contract.id() && *seller_id == id(SELLER)
    ));
    run(&drive, fee_share_writes(operations), true, platform_version).expect("expected to apply");
    assert_eq!(offer_of(&drive, &contract, SELLER, platform_version), None);
}

/// A `setPrice` the mempool builds was not judged: its operation can be estimated, at no less
/// than what the judged one costs, and never applied.
#[test]
fn should_estimate_a_set_price_that_was_not_judged_and_refuse_to_apply_it() {
    let platform_version = fee_shares_version();
    for (case, transition) in [
        ("an offer", Some(offer(250_000, 4_000))),
        ("a withdrawal", None),
    ] {
        let (drive, contract) = drive_with_contract(platform_version);
        // The withdrawal needs an offer to remove.
        run(
            &drive,
            vec![set_offer(&contract, HOLDER, offer(1, 1))],
            true,
            platform_version,
        )
        .expect("expected to store an offer");
        if transition.is_none() {
            run(
                &drive,
                vec![set_offer(&contract, SELLER, offer(1, 1))],
                true,
                platform_version,
            )
            .expect("expected to store an offer");
        }
        let transition = set_price(&contract, transition);
        let unjudged = operations_of(
            SELLER,
            ShareSetPriceTransitionAction::from_borrowed_transition_for_estimation(&transition),
            platform_version,
        )
        .expect("expected to convert the action");
        assert_eq!(unjudged.len(), 2, "{case}");
        assert!(
            matches!(
                &unjudged[1],
                DriveOperation::ContractFeePotOperation(
                    ContractFeePotOperationType::EstimateFeeShareOfferWrite {
                        contract_id,
                        seller_id,
                        removal,
                    }
                ) if *contract_id == contract.id()
                    && *seller_id == id(SELLER)
                    && *removal == (case == "a withdrawal")
            ),
            "{case}"
        );
        let unjudged = fee_share_writes(unjudged);
        let estimated =
            run(&drive, unjudged.clone(), false, platform_version).expect("expected to estimate");
        let refused = run(&drive, unjudged, true, platform_version);
        assert!(
            matches!(
                refused,
                Err(Error::Drive(DriveError::CorruptedCodeExecution(_)))
            ),
            "{case}: {refused:?}"
        );

        let judged = fee_share_writes(
            operations_of(
                SELLER,
                ShareSetPriceTransitionAction::from_borrowed_transition_judged_against_state(
                    &transition,
                ),
                platform_version,
            )
            .expect("expected to convert the action"),
        );
        let applied = run(&drive, judged, true, platform_version).expect("expected to apply");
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
    }
}

fn purchase_settlement(
    seller: FeeShareHoldingAfterTransfer,
    buyer: ContractFeeShareHolding,
    offer: FeeShareOfferChange,
    price: u64,
) -> FeeSharePurchaseSettlement {
    FeeSharePurchaseSettlement {
        seller,
        buyer,
        offer,
        price,
    }
}

/// A purchase is one Drive batch: the buyer's nonce, the seller's holding, the buyer's, the
/// seller's offer, and the price out of the buyer's balance and into the seller's, as the two
/// operations a token direct purchase moves its price with.
#[test]
fn should_convert_a_settled_purchase_to_the_holdings_the_offer_and_the_price() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);
    run(
        &drive,
        vec![set_offer(&contract, SELLER, offer(300_000, 11))],
        true,
        platform_version,
    )
    .expect("expected to store the offer");
    let settlement = purchase_settlement(
        FeeShareHoldingAfterTransfer::Updated(holding(350_000, 3, 1_800_000)),
        holding(250_000, 3, 0),
        FeeShareOfferChange::Updated(offer(50_000, 11)),
        2_750_000,
    );

    let operations = operations_of(
        NEWCOMER,
        SharePurchaseTransitionAction::from_borrowed_transition_with_settlement(
            &purchase(&contract, SELLER, 250_000, 3_000_000),
            settlement,
        ),
        platform_version,
    )
    .expect("expected to convert the action");
    assert_eq!(operations.len(), 6);
    assert!(matches!(
        &operations[0],
        DriveOperation::IdentityOperation(IdentityOperationType::UpdateIdentityContractNonce {
            identity_id,
            contract_id,
            nonce: 7,
        }) if *identity_id == [NEWCOMER; 32] && *contract_id == contract.id().to_buffer()
    ));
    assert!(matches!(
        &operations[1],
        DriveOperation::ContractFeePotOperation(
            ContractFeePotOperationType::SetFeeShareHolding { identity_id, holding: written, .. }
        ) if *identity_id == id(SELLER) && *written == holding(350_000, 3, 1_800_000)
    ));
    assert!(matches!(
        &operations[2],
        DriveOperation::ContractFeePotOperation(
            ContractFeePotOperationType::SetFeeShareHolding { identity_id, holding: written, .. }
        ) if *identity_id == id(NEWCOMER) && *written == holding(250_000, 3, 0)
    ));
    assert!(matches!(
        &operations[3],
        DriveOperation::ContractFeePotOperation(
            ContractFeePotOperationType::SetFeeShareOffer { seller_id, offer: written, .. }
        ) if *seller_id == id(SELLER) && *written == offer(50_000, 11)
    ));
    // The seller's price, not the 3,000,000 the buyer agreed to.
    assert!(matches!(
        &operations[4],
        DriveOperation::IdentityOperation(IdentityOperationType::RemoveFromIdentityBalance {
            identity_id,
            balance_to_remove: 2_750_000,
        }) if *identity_id == [NEWCOMER; 32]
    ));
    assert!(matches!(
        &operations[5],
        DriveOperation::IdentityOperation(IdentityOperationType::AddToIdentityBalance {
            identity_id,
            added_balance: 2_750_000,
        }) if *identity_id == [SELLER; 32]
    ));
    // What the batch takes out of the signer's balance is the price.
    let batch = BatchTransitionAction::V0(BatchTransitionActionV0 {
        owner_id: id(NEWCOMER),
        transitions: vec![BatchedTransitionAction::ShareAction(
            ShareTransitionAction::PurchaseAction(
                SharePurchaseTransitionAction::from_borrowed_transition_with_settlement(
                    &purchase(&contract, SELLER, 250_000, 3_000_000),
                    settlement,
                ),
            ),
        )],
        ..Default::default()
    });
    assert_eq!(
        batch.all_purchases_amount().expect("expected a total"),
        Some(2_750_000)
    );
    assert_eq!(
        batch.all_used_balances().expect("expected a total"),
        Some(2_750_000)
    );

    let applied = run(&drive, fee_share_writes(operations), true, platform_version)
        .expect("expected to apply the fee share writes");
    assert!(
        applied.storage_fee > 0,
        "the buyer pays the storage of its new holding"
    );
    assert_eq!(
        holding_of(&drive, &contract, SELLER, platform_version),
        Some(holding(350_000, 3, 1_800_000))
    );
    assert_eq!(
        holding_of(&drive, &contract, NEWCOMER, platform_version),
        Some(holding(250_000, 3, 0))
    );
    assert_eq!(
        offer_of(&drive, &contract, SELLER, platform_version),
        Some(offer(50_000, 11))
    );
}

#[test]
fn should_remove_the_offer_and_the_holding_a_purchase_empties() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);
    run(
        &drive,
        vec![set_offer(&contract, SELLER, offer(600_000, 2))],
        true,
        platform_version,
    )
    .expect("expected to store the offer");

    let operations = operations_of(
        HOLDER,
        SharePurchaseTransitionAction::from_borrowed_transition_with_settlement(
            &purchase(&contract, SELLER, 600_000, 1_200_000),
            purchase_settlement(
                FeeShareHoldingAfterTransfer::Removed,
                holding(1_000_000, 0, 0),
                FeeShareOfferChange::Removed,
                1_200_000,
            ),
        ),
        platform_version,
    )
    .expect("expected to convert the action");
    assert!(matches!(
        &operations[1],
        DriveOperation::ContractFeePotOperation(
            ContractFeePotOperationType::RemoveFeeShareHolding { identity_id, .. }
        ) if *identity_id == id(SELLER)
    ));
    assert!(matches!(
        &operations[3],
        DriveOperation::ContractFeePotOperation(
            ContractFeePotOperationType::RemoveFeeShareOffer { seller_id, .. }
        ) if *seller_id == id(SELLER)
    ));
    let applied = run(&drive, fee_share_writes(operations), true, platform_version)
        .expect("expected to apply");
    // The buyer had a holding: nothing new is stored.
    assert_eq!(applied.storage_fee, 0);
    assert_eq!(
        holding_of(&drive, &contract, SELLER, platform_version),
        None
    );
    assert_eq!(offer_of(&drive, &contract, SELLER, platform_version), None);
    assert_eq!(
        holding_of(&drive, &contract, HOLDER, platform_version),
        Some(holding(1_000_000, 0, 0))
    );
}

/// What the mempool estimates for a purchase is no less than what any purchase costs when
/// applied, and its operations are never applied. The price it holds the buyer to is the one
/// it was built with.
#[test]
fn should_estimate_the_writes_of_a_purchase_at_no_less_than_they_cost() {
    let platform_version = fee_shares_version();
    let cases = [
        (
            "by a newcomer, of part of the offer",
            NEWCOMER,
            purchase_settlement(
                FeeShareHoldingAfterTransfer::Updated(holding(500_000, 3, 9)),
                holding(100_000, 3, 0),
                FeeShareOfferChange::Updated(offer(200_000, 11)),
                1_100_000,
            ),
        ),
        (
            "by a holder, of the whole offer",
            HOLDER,
            purchase_settlement(
                FeeShareHoldingAfterTransfer::Updated(holding(300_000, 3, 9)),
                holding(700_000, 3, 7),
                FeeShareOfferChange::Removed,
                3_300_000,
            ),
        ),
        (
            "emptying the seller",
            NEWCOMER,
            purchase_settlement(
                FeeShareHoldingAfterTransfer::Removed,
                holding(600_000, 0, 0),
                FeeShareOfferChange::Removed,
                6_600_000,
            ),
        ),
    ];
    for (case, buyer, settlement) in cases {
        let (drive, contract) = drive_with_contract(platform_version);
        run(
            &drive,
            vec![set_offer(&contract, SELLER, offer(300_000, 11))],
            true,
            platform_version,
        )
        .expect("expected to store the offer");
        let transition = purchase(&contract, SELLER, 100_000, 9_000_000);
        let unread = SharePurchaseTransitionAction::from_borrowed_transition_for_estimation(
            &transition,
            1_100_000,
        );
        let batch = BatchTransitionAction::V0(BatchTransitionActionV0 {
            owner_id: id(buyer),
            transitions: vec![BatchedTransitionAction::ShareAction(
                ShareTransitionAction::PurchaseAction(unread.clone()),
            )],
            ..Default::default()
        });
        assert_eq!(
            batch.all_purchases_amount().expect("expected a total"),
            Some(1_100_000),
            "{case}"
        );
        let unread =
            operations_of(buyer, unread, platform_version).expect("expected to convert the action");
        assert_eq!(unread.len(), 6, "{case}");
        let unread = fee_share_writes(unread);
        assert_eq!(unread.len(), 3, "{case}");
        let estimated =
            run(&drive, unread.clone(), false, platform_version).expect("expected to estimate");
        let refused = run(&drive, unread, true, platform_version);
        assert!(
            matches!(
                refused,
                Err(Error::Drive(DriveError::CorruptedCodeExecution(_)))
            ),
            "{case}: {refused:?}"
        );

        let writes = fee_share_writes(
            operations_of(
                buyer,
                SharePurchaseTransitionAction::from_borrowed_transition_with_settlement(
                    &transition,
                    settlement,
                ),
                platform_version,
            )
            .expect("expected to convert the action"),
        );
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
        // The buyer pays the storage of a holding it did not have, and no other.
        assert_eq!(
            applied.storage_fee > 0,
            buyer == NEWCOMER,
            "{case}: {}",
            applied.storage_fee
        );
    }
}

/// A transfer that leaves its sender with fewer shares than it offers writes the offer
/// lowered, or removes it, in the batch that moves the shares.
#[test]
fn should_write_the_offer_a_transfer_lowers_with_the_holdings() {
    let platform_version = fee_shares_version();
    for (change, expected) in [
        (
            Some(FeeShareOfferChange::Updated(offer(100_000, 5))),
            Some(offer(100_000, 5)),
        ),
        (Some(FeeShareOfferChange::Removed), None),
        (None, Some(offer(400_000, 5))),
    ] {
        let (drive, contract) = drive_with_contract(platform_version);
        run(
            &drive,
            vec![set_offer(&contract, SELLER, offer(400_000, 5))],
            true,
            platform_version,
        )
        .expect("expected to store the offer");
        let operations = operations_of(
            SELLER,
            ShareTransferTransitionAction::from_borrowed_transition_with_settlement(
                &transfer(&contract, NEWCOMER, 500_000),
                FeeShareTransferSettlement {
                    sender: FeeShareHoldingAfterTransfer::Updated(holding(100_000, 0, 0)),
                    recipient: holding(500_000, 0, 0),
                },
                change,
            ),
            platform_version,
        )
        .expect("expected to convert the action");
        assert_eq!(operations.len(), if change.is_some() { 4 } else { 3 });
        run(&drive, fee_share_writes(operations), true, platform_version)
            .expect("expected to apply");
        assert_eq!(
            offer_of(&drive, &contract, SELLER, platform_version),
            expected,
            "{change:?}"
        );
        assert_eq!(
            holding_of(&drive, &contract, SELLER, platform_version),
            Some(holding(100_000, 0, 0))
        );
    }
}

#[test]
fn should_refuse_the_conversions_of_the_sale_where_no_table_selects_them() {
    let platform_version = fee_shares_version();
    let contract = contract(true, platform_version);
    let before_fee_shares = PlatformVersion::get(15).expect("expected protocol version 15");
    let set_price_action = ShareSetPriceTransitionAction::from_borrowed_transition_for_estimation(
        &set_price(&contract, None),
    );
    let purchase_action = SharePurchaseTransitionAction::from_borrowed_transition_for_estimation(
        &purchase(&contract, SELLER, 1, 1),
        1,
    );
    assert!(matches!(
        operations_of(SELLER, set_price_action.clone(), before_fee_shares),
        Err(Error::Drive(DriveError::VersionNotActive { .. }))
    ));
    assert!(matches!(
        operations_of(HOLDER, purchase_action.clone(), before_fee_shares),
        Err(Error::Drive(DriveError::VersionNotActive { .. }))
    ));

    let mut unknown = TEST_PLATFORM_V10;
    unknown
        .drive
        .methods
        .state_transitions
        .convert_to_high_level_operations
        .share_set_price_transition = Some(1);
    unknown
        .drive
        .methods
        .state_transitions
        .convert_to_high_level_operations
        .share_purchase_transition = Some(1);
    assert!(matches!(
        operations_of(SELLER, set_price_action, &unknown),
        Err(Error::Drive(DriveError::UnknownVersionMismatch {
            received: 1,
            ..
        }))
    ));
    assert!(matches!(
        operations_of(HOLDER, purchase_action, &unknown),
        Err(Error::Drive(DriveError::UnknownVersionMismatch {
            received: 1,
            ..
        }))
    ));
}

#[test]
fn should_prove_an_offer_or_its_absence_and_refuse_a_v0_envelope() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);
    run(
        &drive,
        vec![set_offer(&contract, SELLER, offer(7, 9))],
        true,
        platform_version,
    )
    .expect("expected to store the offer");
    let state_root_hash = drive
        .grove
        .root_hash(None, &platform_version.drive.grove_version)
        .unwrap()
        .expect("expected the root hash");

    for (identity, expected) in [(SELLER, Some(offer(7, 9))), (NEWCOMER, None)] {
        let proof = drive
            .grove_get_proved_path_query(
                &Drive::contract_fee_share_offer_query(contract.id().to_buffer(), [identity; 32]),
                None,
                &mut vec![],
                &platform_version.drive,
            )
            .expect("expected to prove the offer");
        for subset in [false, true] {
            let (proved_root_hash, proved) = Drive::verify_contract_fee_share_offer(
                &proof,
                contract.id(),
                id(identity),
                subset,
                platform_version,
            )
            .expect("expected the proof to verify");
            assert_eq!(proved_root_hash, state_root_hash);
            assert_eq!(proved, expected);
        }
        // The proof of one identity's offer never shows another identity as having it. (A
        // proof that an identity has none may show the same of its neighbours, which is
        // true of them.)
        assert!(!matches!(
            Drive::verify_contract_fee_share_offer(
                &proof,
                contract.id(),
                id(HOLDER),
                false,
                platform_version,
            ),
            Ok((_, Some(_)))
        ));
    }

    let v0_envelope =
        bincode::encode_to_vec(0u32, PLATFORM_BINCODE_CONFIG).expect("expected to encode");
    for subset in [false, true] {
        let error = Drive::verify_contract_fee_share_offer(
            &v0_envelope,
            contract.id(),
            id(SELLER),
            subset,
            platform_version,
        )
        .expect_err("a V0 envelope must be refused");
        assert!(
            matches!(
                error,
                Error::Proof(ProofError::UnsupportedGroveDBProofEnvelopeVersion {
                    proof: "fee share offer proof",
                    version: 0,
                    ..
                })
            ),
            "{error}"
        );
    }
    let error = Drive::verify_contract_fee_share_offer(
        &[],
        contract.id(),
        id(SELLER),
        false,
        platform_version,
    )
    .expect_err("an empty proof must be refused");
    assert!(
        matches!(
            error,
            Error::Proof(ProofError::InvalidGroveDBProofEnvelope { .. })
        ),
        "{error}"
    );
}

/// The keys the proof of each item of the sale is of follow from the item and its signer
/// alone: the same query is built whether the contract declares fee shares or not.
#[test]
fn should_build_the_proof_queries_of_the_sale_from_the_items_alone() {
    let platform_version = fee_shares_version();
    let grove_version = &platform_version.drive.grove_version;
    let with = contract(true, platform_version);
    let without = contract(false, platform_version);
    assert_eq!(with.id(), without.id());

    let cases = [
        (
            ShareTransition::SetPrice(set_price(&with, Some(offer(5, 5)))),
            1usize,
        ),
        (ShareTransition::SetPrice(set_price(&with, None)), 1),
        (ShareTransition::Purchase(purchase(&with, SELLER, 5, 25)), 5),
        (ShareTransition::Transfer(transfer(&with, SELLER, 5)), 3),
    ];
    for (item, keys) in cases {
        let query_with = batch_item_query(
            BatchedTransitionRef::Share(&item),
            &with,
            id(NEWCOMER),
            platform_version,
        )
        .expect("expected a query");
        let query_without = batch_item_query(
            BatchedTransitionRef::Share(&item),
            &without,
            id(NEWCOMER),
            platform_version,
        )
        .expect("expected a query");
        assert_eq!(query_with, query_without);

        let parts = fee_share_item_queries(&item, id(NEWCOMER));
        assert_eq!(
            query_with,
            PathQuery::merge(parts.iter().collect(), grove_version).expect("expected to merge")
        );
        assert_eq!(
            query_with
                .terminal_keys(10, grove_version)
                .expect("expected the keys")
                .len(),
            keys,
            "{item}"
        );
    }

    // A purchase names the buyer's balance itself, and a prover adds the signer's balance
    // beside every batch: the two are one key of the merged query, not two.
    let parts = fee_share_item_queries(
        &ShareTransition::Purchase(purchase(&with, SELLER, 5, 25)),
        id(NEWCOMER),
    );
    let mut with_owner_balance = parts.clone();
    with_owner_balance.push(Drive::identity_balance_query(&[NEWCOMER; 32]));
    assert_eq!(
        PathQuery::merge(with_owner_balance.iter().collect(), grove_version)
            .expect("expected to merge")
            .terminal_keys(10, grove_version)
            .expect("expected the keys")
            .len(),
        5
    );
}
