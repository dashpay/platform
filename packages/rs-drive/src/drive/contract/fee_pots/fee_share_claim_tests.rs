//! Drive-level tests of what the claim of a fee share holding writes: a holding written or
//! removed, what was paid out added to, the pot read without its last claim, how writes of one
//! item that meet in a batch are handled, what the estimate of the writes covers, and the proof
//! of a holding.

use crate::drive::contract::fee_pots::types::ContractFeeShareHolding;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::util::batch::drive_op_batch::{ContractFeePotOperationType, IdentityOperationType};
use crate::util::batch::DriveOperation;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::block::block_info::BlockInfo;
use dpp::block::epoch::Epoch;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
use dpp::data_contract::config::fee_shares::{ContractFeeShareAllocation, ContractFeeShares};
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::data_contract::DataContract;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
use dpp::tests::fixtures::get_data_contract_fixture;
use dpp::version::mocks::v10_test::TEST_PLATFORM_V10;
use dpp::version::PlatformVersion;

/// The platform version that selects fee shares. No network runs it.
fn fee_shares_version() -> &'static PlatformVersion {
    &TEST_PLATFORM_V10
}

fn holder(byte: u8) -> Identifier {
    Identifier::from([byte; 32])
}

/// The fixture contract owned by `owner`, with 600,000 and 400,000 of a million shares.
fn contract_owned_by(owner: u8, platform_version: &PlatformVersion) -> DataContract {
    let mut contract =
        get_data_contract_fixture(Some(holder(owner)), 0, platform_version.protocol_version)
            .data_contract_owned();
    let fee_shares = ContractFeeShares::V0(ContractFeeSharesV0 {
        total: 1_000_000,
        locked_until: None,
        allocations: vec![
            ContractFeeShareAllocation {
                identity: holder(0x41),
                shares: 600_000,
                release: None,
            },
            ContractFeeShareAllocation {
                identity: holder(0x42),
                shares: 400_000,
                release: None,
            },
        ],
    });
    contract.set_config(contract.config().clone().with_fee_shares(Some(fee_shares)));
    contract
}

/// A drive holding one contract that declares fee shares.
fn drive_with_contract(platform_version: &PlatformVersion) -> (Drive, DataContract) {
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let contract = contract_owned_by(0x40, platform_version);
    store(&drive, &contract, platform_version);
    (drive, contract)
}

fn store(drive: &Drive, contract: &DataContract, platform_version: &PlatformVersion) {
    drive
        .apply_contract(
            contract,
            BlockInfo::default(),
            true,
            None,
            None,
            platform_version,
        )
        .expect("expected to apply the contract");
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

fn set_holding(
    contract: &DataContract,
    identity: u8,
    holding: ContractFeeShareHolding,
) -> DriveOperation<'static> {
    DriveOperation::ContractFeePotOperation(ContractFeePotOperationType::SetFeeShareHolding {
        contract_id: contract.id(),
        identity_id: holder(identity),
        holding,
    })
}

fn remove_holding(contract: &DataContract, identity: u8) -> DriveOperation<'static> {
    DriveOperation::ContractFeePotOperation(ContractFeePotOperationType::RemoveFeeShareHolding {
        contract_id: contract.id(),
        identity_id: holder(identity),
    })
}

fn add_to_paid_out(contract: &DataContract, amount: Credits) -> DriveOperation<'static> {
    DriveOperation::ContractFeePotOperation(ContractFeePotOperationType::AddToFeeSharesPaidOut {
        contract_id: contract.id(),
        amount,
    })
}

fn add_to_owner_pot(contract: &DataContract, amount: Credits) -> DriveOperation<'static> {
    DriveOperation::ContractFeePotOperation(ContractFeePotOperationType::AddToPot {
        contract_id: contract.id(),
        pot: ContractFeePot::Owner,
        amount,
    })
}

fn holding_of(
    drive: &Drive,
    contract: &DataContract,
    identity: u8,
    platform_version: &PlatformVersion,
) -> Option<ContractFeeShareHolding> {
    drive
        .fetch_contract_fee_share_holding(contract.id(), holder(identity), None, platform_version)
        .expect("expected to read the holding")
}

fn paid_out(drive: &Drive, contract: &DataContract, platform_version: &PlatformVersion) -> Credits {
    drive
        .fetch_contract_fee_shares_paid_out(contract.id(), None, platform_version)
        .expect("expected to read what was paid out")
        .expect("expected a contract with fee shares")
}

fn settled(shares: u32, settled_index: u64, unclaimed: Credits) -> ContractFeeShareHolding {
    ContractFeeShareHolding {
        shares,
        settled_index,
        unclaimed,
    }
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

#[test]
fn should_write_a_holding_in_place_of_the_stored_one_and_as_a_new_one() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);

    // In place of the one the declaration started with.
    run(
        &drive,
        vec![set_holding(&contract, 0x41, settled(600_000, 7, 0))],
        true,
        platform_version,
    )
    .expect("expected to write the holding");
    assert_eq!(
        holding_of(&drive, &contract, 0x41, platform_version),
        Some(settled(600_000, 7, 0))
    );
    // The other holding is untouched.
    assert_eq!(
        holding_of(&drive, &contract, 0x42, platform_version),
        Some(ContractFeeShareHolding::new_allocated(400_000))
    );

    // As a new one, for an identity that held none.
    run(
        &drive,
        vec![set_holding(&contract, 0x43, settled(5, 7, 11))],
        true,
        platform_version,
    )
    .expect("expected to write the holding");
    assert_eq!(
        holding_of(&drive, &contract, 0x43, platform_version),
        Some(settled(5, 7, 11))
    );
    assert_grovedb_is_sound(&drive, platform_version);
}

#[test]
fn should_remove_a_holding_and_leave_the_others() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);

    let fee = run(
        &drive,
        vec![remove_holding(&contract, 0x41)],
        true,
        platform_version,
    )
    .expect("expected to remove the holding");

    assert_eq!(holding_of(&drive, &contract, 0x41, platform_version), None);
    assert_eq!(
        holding_of(&drive, &contract, 0x42, platform_version),
        Some(ContractFeeShareHolding::new_allocated(400_000))
    );
    // A holding carries no storage flags: its removal refunds nobody.
    assert_eq!(
        fee.fee_refunds
            .calculate_refunds_amount_for_identity(holder(0x41)),
        None
    );
    assert_eq!(fee.storage_fee, 0);
    assert_grovedb_is_sound(&drive, platform_version);
}

#[test]
fn should_add_to_what_was_paid_out_from_the_committed_total() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);
    assert_eq!(paid_out(&drive, &contract, platform_version), 0);

    run(
        &drive,
        vec![add_to_paid_out(&contract, 700)],
        true,
        platform_version,
    )
    .expect("expected to add to what was paid out");
    assert_eq!(paid_out(&drive, &contract, platform_version), 700);

    run(
        &drive,
        vec![add_to_paid_out(&contract, 300)],
        true,
        platform_version,
    )
    .expect("expected to add to what was paid out");
    assert_eq!(paid_out(&drive, &contract, platform_version), 1_000);
    assert_grovedb_is_sound(&drive, platform_version);
}

/// The new total is computed from the committed one, so two additions in one batch would lose
/// the first: they are merged, per contract.
#[test]
fn should_merge_the_additions_one_batch_makes_to_what_one_contract_paid_out() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);
    let other = contract_owned_by(0x50, platform_version);
    store(&drive, &other, platform_version);
    assert_ne!(other.id(), contract.id());

    run(
        &drive,
        vec![
            add_to_paid_out(&contract, 700),
            add_to_paid_out(&other, 11),
            add_to_paid_out(&contract, 300),
            add_to_paid_out(&contract, 5),
        ],
        true,
        platform_version,
    )
    .expect("expected to add to what was paid out");

    assert_eq!(paid_out(&drive, &contract, platform_version), 1_005);
    assert_eq!(paid_out(&drive, &other, platform_version), 11);

    // Merged, they are one operation where the first one stood.
    let merged = DriveOperation::merge_balance_writes(vec![
        add_to_paid_out(&contract, 700),
        add_to_paid_out(&other, 11),
        add_to_paid_out(&contract, 300),
    ])
    .expect("expected the batch to merge");
    assert_eq!(
        format!("{merged:?}"),
        format!(
            "{:?}",
            vec![
                add_to_paid_out(&contract, 1_000),
                add_to_paid_out(&other, 11)
            ]
        )
    );
}

/// A holding is written as given, from the holding committed before the batch: a second write
/// of it in the same batch would discard what the first one settled, so the batch is refused.
#[test]
fn should_refuse_a_batch_that_writes_one_holding_more_than_once() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);
    let other = contract_owned_by(0x50, platform_version);
    store(&drive, &other, platform_version);
    let before = root_hash(&drive, platform_version);

    for repeated in [
        vec![
            set_holding(&contract, 0x41, settled(600_000, 1, 0)),
            set_holding(&contract, 0x41, settled(600_000, 2, 0)),
        ],
        vec![
            set_holding(&contract, 0x41, settled(0, 1, 0)),
            add_to_paid_out(&contract, 5),
            remove_holding(&contract, 0x41),
        ],
        vec![
            remove_holding(&contract, 0x41),
            remove_holding(&contract, 0x41),
        ],
    ] {
        for apply in [true, false] {
            let result = run(&drive, repeated.clone(), apply, platform_version);
            assert!(
                matches!(
                    result,
                    Err(Error::Drive(DriveError::CorruptedCodeExecution(_)))
                ),
                "{result:?}"
            );
        }
    }
    assert_eq!(root_hash(&drive, platform_version), before);

    // Two holders of one contract, and one holder in two contracts, are different holdings.
    run(
        &drive,
        vec![
            set_holding(&contract, 0x41, settled(600_000, 1, 0)),
            set_holding(&contract, 0x42, settled(400_000, 1, 0)),
            set_holding(&other, 0x41, settled(600_000, 3, 0)),
            remove_holding(&other, 0x42),
        ],
        true,
        platform_version,
    )
    .expect("expected different holdings to be written in one batch");
    assert_eq!(
        holding_of(&drive, &contract, 0x41, platform_version),
        Some(settled(600_000, 1, 0))
    );
    assert_eq!(
        holding_of(&drive, &contract, 0x42, platform_version),
        Some(settled(400_000, 1, 0))
    );
    assert_eq!(
        holding_of(&drive, &other, 0x41, platform_version),
        Some(settled(600_000, 3, 0))
    );
    assert_eq!(holding_of(&drive, &other, 0x42, platform_version), None);
}

/// A batch without a fee shares operation is merged as before, on the last shipped protocol
/// version too: the fee shares arms of the merge match nothing in it.
#[test]
fn should_merge_a_batch_without_fee_shares_operations_as_before() {
    let contract_id = holder(0x60);
    let batch = || {
        vec![
            DriveOperation::IdentityOperation(IdentityOperationType::AddToIdentityBalance {
                identity_id: [1; 32],
                added_balance: 500,
            }),
            DriveOperation::ContractFeePotOperation(ContractFeePotOperationType::AddToPot {
                contract_id,
                pot: ContractFeePot::Owner,
                amount: 40,
            }),
            DriveOperation::IdentityOperation(IdentityOperationType::RemoveFromIdentityBalance {
                identity_id: [1; 32],
                balance_to_remove: 200,
            }),
            DriveOperation::ContractFeePotOperation(ContractFeePotOperationType::DeductFromPot {
                contract_id,
                pot: ContractFeePot::Owner,
                amount: 15,
            }),
        ]
    };
    let merged = DriveOperation::merge_balance_writes(batch()).expect("expected to merge");
    assert_eq!(
        format!("{merged:?}"),
        format!(
            "{:?}",
            vec![
                DriveOperation::IdentityOperation(IdentityOperationType::AddToIdentityBalance {
                    identity_id: [1; 32],
                    added_balance: 300,
                }),
                DriveOperation::ContractFeePotOperation(ContractFeePotOperationType::AddToPot {
                    contract_id,
                    pot: ContractFeePot::Owner,
                    amount: 25,
                }),
            ]
        )
    );

    // Applied on protocol version 15, such a batch leaves the pot the merged writes give.
    let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let pot_writes: Vec<DriveOperation> = batch()
        .into_iter()
        .filter(|operation| matches!(operation, DriveOperation::ContractFeePotOperation(_)))
        .collect();
    run(&drive, pot_writes, true, platform_version).expect("expected to apply the batch");
    assert_eq!(
        drive
            .fetch_contract_fee_pot(contract_id, ContractFeePot::Owner, None, platform_version)
            .expect("expected to fetch the pot")
            .credits,
        25
    );
}

/// What a claim writes of fee shares is estimated at no less than it costs when applied, for a
/// claim that keeps the holding and for one that removes it.
#[test]
fn should_estimate_the_writes_of_a_claim_at_no_less_than_they_cost() {
    let platform_version = fee_shares_version();
    for removes in [false, true] {
        let (drive, contract) = drive_with_contract(platform_version);
        run(
            &drive,
            vec![add_to_owner_pot(&contract, 5_000_000)],
            true,
            platform_version,
        )
        .expect("expected to fill the pot");
        let writes = || {
            vec![
                DriveOperation::ContractFeePotOperation(
                    ContractFeePotOperationType::DeductFromPot {
                        contract_id: contract.id(),
                        pot: ContractFeePot::Owner,
                        amount: 3_000_000,
                    },
                ),
                add_to_paid_out(&contract, 3_000_000),
                if removes {
                    remove_holding(&contract, 0x41)
                } else {
                    set_holding(&contract, 0x41, settled(600_000, 5, 0))
                },
            ]
        };

        let estimated =
            run(&drive, writes(), false, platform_version).expect("expected to estimate");
        let applied = run(&drive, writes(), true, platform_version).expect("expected to apply");

        assert!(
            estimated.processing_fee >= applied.processing_fee,
            "removes: {removes}, estimated {} and applied {}",
            estimated.processing_fee,
            applied.processing_fee
        );
        assert!(
            estimated.storage_fee >= applied.storage_fee,
            "removes: {removes}, estimated {} and applied {}",
            estimated.storage_fee,
            applied.storage_fee
        );
        assert!(applied.processing_fee > 0);
        // The writes replace items of one size or remove one: no bytes are added.
        assert_eq!(applied.storage_fee, 0);
        assert_eq!(paid_out(&drive, &contract, platform_version), 3_000_000);
        assert_grovedb_is_sound(&drive, platform_version);
    }
}

/// Nothing pays the shareholders of a contract that has no fee shares tree.
#[test]
fn should_refuse_to_add_to_what_a_contract_without_fee_shares_paid_out() {
    let platform_version = fee_shares_version();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let mut contract = contract_owned_by(0x40, platform_version);
    contract.set_config(contract.config().clone().with_fee_shares(None));
    store(&drive, &contract, platform_version);

    let result = run(
        &drive,
        vec![add_to_paid_out(&contract, 1)],
        true,
        platform_version,
    );
    assert!(
        matches!(
            result,
            Err(Error::Drive(DriveError::CorruptedCodeExecution(_)))
        ),
        "{result:?}"
    );
}

/// What was paid out never passes 64 bits in Drive: validation refuses the claim first.
#[test]
fn should_refuse_a_paid_out_total_that_does_not_fit() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);
    run(
        &drive,
        vec![add_to_paid_out(&contract, u64::MAX)],
        true,
        platform_version,
    )
    .expect("expected the largest total to fit");
    assert_eq!(paid_out(&drive, &contract, platform_version), u64::MAX);

    let result = run(
        &drive,
        vec![add_to_paid_out(&contract, 1)],
        true,
        platform_version,
    );
    assert!(matches!(result, Err(Error::Fee(_))), "{result:?}");
    assert_eq!(paid_out(&drive, &contract, platform_version), u64::MAX);
}

/// The pot's credits alone: the read of a claim of a holding, which has no use for the pot's
/// last claim and pays for one read less.
#[test]
fn should_read_the_credits_of_a_pot_without_its_last_claim() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);
    let epoch = Epoch::new(0).expect("expected epoch 0");

    assert_eq!(
        drive
            .fetch_contract_fee_pot_credits(
                contract.id(),
                ContractFeePot::Owner,
                None,
                platform_version
            )
            .expect("expected to read the pot"),
        0
    );
    run(
        &drive,
        vec![add_to_owner_pot(&contract, 1_234)],
        true,
        platform_version,
    )
    .expect("expected to fill the pot");

    let (credits_fee, credits) = drive
        .fetch_contract_fee_pot_credits_with_fee(
            contract.id(),
            ContractFeePot::Owner,
            &epoch,
            None,
            platform_version,
        )
        .expect("expected to read the pot");
    let (pot_fee, pot) = drive
        .fetch_contract_fee_pot_with_fee(
            contract.id(),
            ContractFeePot::Owner,
            &epoch,
            None,
            platform_version,
        )
        .expect("expected to read the pot with its last claim");
    assert_eq!(credits, 1_234);
    assert_eq!(pot.credits, 1_234);
    assert!(credits_fee.processing_fee > 0);
    assert!(
        credits_fee.processing_fee < pot_fee.processing_fee,
        "the pot alone costs {} and the pot with its last claim {}",
        credits_fee.processing_fee,
        pot_fee.processing_fee
    );
    // The moderators pot is another pot.
    assert_eq!(
        drive
            .fetch_contract_fee_pot_credits(
                contract.id(),
                ContractFeePot::Moderators,
                None,
                platform_version
            )
            .expect("expected to read the pot"),
        0
    );
}

/// The proof of a holding shows the holding, or that the identity holds none, and leads to the
/// root hash of the state.
#[test]
fn should_prove_and_verify_a_holding_and_its_absence() {
    let platform_version = fee_shares_version();
    let (drive, contract) = drive_with_contract(platform_version);
    run(
        &drive,
        vec![set_holding(&contract, 0x41, settled(600_000, 9, 4))],
        true,
        platform_version,
    )
    .expect("expected to write the holding");
    let state_root_hash = root_hash(&drive, platform_version);
    let prove = |identity: u8| {
        drive
            .grove_get_proved_path_query(
                &Drive::contract_fee_share_holding_query(
                    contract.id().to_buffer(),
                    holder(identity).to_buffer(),
                ),
                None,
                &mut vec![],
                &platform_version.drive,
            )
            .expect("expected to prove the holding")
    };

    // A holder.
    let proof = prove(0x41);
    for subset in [false, true] {
        let (proved_root_hash, holding) = Drive::verify_contract_fee_share_holding(
            &proof,
            contract.id(),
            holder(0x41),
            subset,
            platform_version,
        )
        .expect("expected the proof to verify");
        assert_eq!(proved_root_hash, state_root_hash);
        assert_eq!(holding, Some(settled(600_000, 9, 4)));
    }

    // An identity that holds none.
    let absence = prove(0x43);
    let (proved_root_hash, holding) = Drive::verify_contract_fee_share_holding(
        &absence,
        contract.id(),
        holder(0x43),
        false,
        platform_version,
    )
    .expect("expected the proof of absence to verify");
    assert_eq!(proved_root_hash, state_root_hash);
    assert_eq!(holding, None);

    // The proof of one holding is not the proof of another's.
    assert!(Drive::verify_contract_fee_share_holding(
        &proof,
        contract.id(),
        holder(0x42),
        false,
        platform_version,
    )
    .is_err());
}

/// The standalone verifier refuses a V0 proof envelope itself, on both ways it reads a proof:
/// a caller that reaches it without the SDK's own check is still protected.
#[test]
fn should_refuse_a_v0_proof_envelope_of_a_holding() {
    let platform_version = fee_shares_version();
    let v0_envelope =
        bincode::encode_to_vec(0u32, PLATFORM_BINCODE_CONFIG).expect("expected to encode");
    for subset in [false, true] {
        let error = Drive::verify_contract_fee_share_holding(
            &v0_envelope,
            holder(0x40),
            holder(0x41),
            subset,
            platform_version,
        )
        .expect_err("a V0 envelope must be refused");
        assert!(
            matches!(
                error,
                Error::Proof(ProofError::UnsupportedGroveDBProofEnvelopeVersion {
                    proof: "fee share holding proof",
                    version: 0,
                    ..
                })
            ),
            "{error}"
        );
    }
    // Bytes that are no envelope at all are refused as such, before GroveDB reads them.
    let error = Drive::verify_contract_fee_share_holding(
        &[],
        holder(0x40),
        holder(0x41),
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

#[test]
fn should_refuse_the_claim_methods_where_no_table_selects_them() {
    let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let contract = contract_owned_by(0x40, fee_shares_version());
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
            .set_contract_fee_share_holding_operations(
                contract.id(),
                holder(1),
                &settled(1, 0, 0),
                &mut None,
                platform_version,
            )
            .map(|_| ()),
    );
    not_active(
        drive
            .remove_contract_fee_share_holding_operations(
                contract.id(),
                holder(1),
                &mut None,
                None,
                platform_version,
            )
            .map(|_| ()),
    );
    not_active(
        drive
            .add_to_contract_fee_shares_paid_out_operations(
                contract.id(),
                1,
                &mut None,
                None,
                platform_version,
            )
            .map(|_| ()),
    );
    not_active(
        drive
            .fetch_contract_fee_pot_credits(
                contract.id(),
                ContractFeePot::Owner,
                None,
                platform_version,
            )
            .map(|_| ()),
    );
    not_active(
        Drive::verify_contract_fee_share_holding(
            &[],
            contract.id(),
            holder(1),
            false,
            platform_version,
        )
        .map(|_| ()),
    );
    // The operations are refused the same way through a batch.
    for operation in [
        set_holding(&contract, 1, settled(1, 0, 0)),
        remove_holding(&contract, 1),
        add_to_paid_out(&contract, 1),
    ] {
        not_active(run(&drive, vec![operation], true, platform_version).map(|_| ()));
    }
}

#[test]
fn should_report_a_generation_of_the_claim_methods_it_does_not_know() {
    let mut platform_version = fee_shares_version().clone();
    let (drive, contract) = drive_with_contract(fee_shares_version());
    let methods = &mut platform_version.drive.methods.contract.fee_shares;
    methods.set_contract_fee_share_holding = Some(1);
    methods.remove_contract_fee_share_holding = Some(1);
    methods.add_to_contract_fee_shares_paid_out = Some(1);
    methods.fetch_contract_fee_pot_credits = Some(1);
    platform_version
        .drive
        .methods
        .verify
        .contract_moderation
        .verify_contract_fee_share_holding = Some(1);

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
    for operation in [
        set_holding(&contract, 0x41, settled(1, 0, 0)),
        remove_holding(&contract, 0x41),
        add_to_paid_out(&contract, 1),
    ] {
        unknown(run(&drive, vec![operation], true, &platform_version).map(|_| ()));
    }
    unknown(
        drive
            .fetch_contract_fee_pot_credits(
                contract.id(),
                ContractFeePot::Owner,
                None,
                &platform_version,
            )
            .map(|_| ()),
    );
    unknown(
        Drive::verify_contract_fee_share_holding(
            &[],
            contract.id(),
            holder(0x41),
            false,
            &platform_version,
        )
        .map(|_| ()),
    );
}
