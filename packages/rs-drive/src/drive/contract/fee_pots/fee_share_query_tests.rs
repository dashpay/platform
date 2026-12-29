//! Drive-level tests of the public reads of a contract's fee shares: one identity's holding with
//! the owner pot and what was paid out of it, and the holders of a contract, paged, each with
//! its proof.

use crate::drive::contract::fee_pots::types::{
    ContractFeeShareHolder, ContractFeeShareHoldersQuery, ContractFeeShareHolding,
    ContractFeeShareHoldingState, ContractFeeShareOwedError, FeeSharesAccountingError,
};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::proof::ProofError;
use crate::error::query::QuerySyntaxError;
use crate::error::Error;
use crate::util::batch::drive_op_batch::ContractFeePotOperationType;
use crate::util::batch::DriveOperation;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::balances::credits::Credits;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
use dpp::data_contract::config::fee_shares::{ContractFeeShareAllocation, ContractFeeShares};
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::data_contract::DataContract;
use dpp::identifier::Identifier;
use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
use dpp::tests::fixtures::get_data_contract_fixture;
use dpp::version::mocks::v10_test::TEST_PLATFORM_V10;
use dpp::version::PlatformVersion;

/// The platform version that selects fee shares. No network runs it.
fn fee_shares_version() -> &'static PlatformVersion {
    &TEST_PLATFORM_V10
}

fn id(byte: u8) -> Identifier {
    Identifier::from([byte; 32])
}

/// The fixture contract owned by `owner`, declaring one allocation per `(identity, shares)`, or
/// no fee shares when there is none.
fn contract(
    owner: u8,
    allocations: &[(u8, u32)],
    platform_version: &PlatformVersion,
) -> DataContract {
    let mut contract =
        get_data_contract_fixture(Some(id(owner)), 0, platform_version.protocol_version)
            .data_contract_owned();
    if !allocations.is_empty() {
        let fee_shares = ContractFeeShares::V0(ContractFeeSharesV0 {
            total: allocations.iter().map(|(_, shares)| shares).sum(),
            locked_until: None,
            allocations: allocations
                .iter()
                .map(|(identity, shares)| ContractFeeShareAllocation {
                    identity: id(*identity),
                    shares: *shares,
                    release: None,
                })
                .collect(),
        });
        contract.set_config(contract.config().clone().with_fee_shares(Some(fee_shares)));
    }
    contract
}

fn drive_with(contracts: &[&DataContract], platform_version: &PlatformVersion) -> Drive {
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    for contract in contracts {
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
    drive
}

fn run(drive: &Drive, operations: Vec<ContractFeePotOperationType>, version: &PlatformVersion) {
    drive
        .apply_drive_operations(
            operations
                .into_iter()
                .map(DriveOperation::ContractFeePotOperation)
                .collect(),
            true,
            &BlockInfo::default(),
            None,
            version,
        )
        .expect("expected to apply the operations");
}

fn add_to_pot(contract: &DataContract, amount: Credits) -> ContractFeePotOperationType {
    ContractFeePotOperationType::AddToPot {
        contract_id: contract.id(),
        pot: ContractFeePot::Owner,
        amount,
    }
}

fn root_hash(drive: &Drive, platform_version: &PlatformVersion) -> [u8; 32] {
    drive
        .grove
        .root_hash(None, &platform_version.drive.grove_version)
        .unwrap()
        .expect("expected the root hash")
}

fn prove_state(
    drive: &Drive,
    contract_id: Identifier,
    identity_id: Identifier,
    platform_version: &PlatformVersion,
) -> Vec<u8> {
    drive
        .prove_contract_fee_share_holding_state(contract_id, identity_id, None, platform_version)
        .expect("expected to prove the holding")
}

/// The proved state of a holding, checked to be of the drive's root hash and to be what the
/// unproved reads give.
fn state_of(
    drive: &Drive,
    contract_id: Identifier,
    identity_id: Identifier,
    platform_version: &PlatformVersion,
) -> ContractFeeShareHoldingState {
    let proof = prove_state(drive, contract_id, identity_id, platform_version);
    let (proved_root_hash, state) = Drive::verify_contract_fee_share_holding_state(
        &proof,
        contract_id,
        identity_id,
        platform_version,
    )
    .expect("expected the proof to verify");
    assert_eq!(proved_root_hash, root_hash(drive, platform_version));
    assert_eq!(
        state,
        ContractFeeShareHoldingState {
            contract_id,
            holding: drive
                .fetch_contract_fee_share_holding(contract_id, identity_id, None, platform_version)
                .expect("expected to read the holding"),
            pot_credits: drive
                .fetch_contract_fee_pot_credits(
                    contract_id,
                    ContractFeePot::Owner,
                    None,
                    platform_version
                )
                .expect("expected to read the pot"),
            paid_out: drive
                .fetch_contract_fee_shares_paid_out(contract_id, None, platform_version)
                .expect("expected to read what was paid out"),
        }
    );
    state
}

fn page(start_after: Option<Identifier>, limit: u16) -> ContractFeeShareHoldersQuery {
    ContractFeeShareHoldersQuery { start_after, limit }
}

/// One proved page of holders, checked to be of the drive's root hash and to be what the
/// unproved read gives.
fn holders_of(
    drive: &Drive,
    contract_id: Identifier,
    query: &ContractFeeShareHoldersQuery,
    platform_version: &PlatformVersion,
) -> Vec<ContractFeeShareHolder> {
    let proof = drive
        .prove_contract_fee_share_holders(contract_id, query, None, platform_version)
        .expect("expected to prove the page");
    let (proved_root_hash, holders) =
        Drive::verify_contract_fee_share_holders(&proof, contract_id, query, platform_version)
            .expect("expected the proof to verify");
    assert_eq!(proved_root_hash, root_hash(drive, platform_version));
    assert_eq!(
        holders,
        drive
            .fetch_contract_fee_share_holders(contract_id, query, None, platform_version)
            .expect("expected to read the page")
    );
    holders
}

#[test]
fn should_prove_a_holding_with_the_pot_and_what_was_paid_out_of_it() {
    let version = fee_shares_version();
    let contract = contract(0x40, &[(0x41, 600_000), (0x42, 400_000)], version);
    let drive = drive_with(&[&contract], version);

    // Before the first fee: nothing in the pot, nothing paid out, nothing owed.
    let state = state_of(&drive, contract.id(), id(0x41), version);
    assert_eq!(
        state,
        ContractFeeShareHoldingState {
            contract_id: contract.id(),
            holding: Some(ContractFeeShareHolding::new_allocated(600_000)),
            pot_credits: 0,
            paid_out: Some(0),
        }
    );
    assert!(state.declares_fee_shares());
    assert_eq!(state.owed(&contract), Ok(0));

    // 12 credits per share arrive, and 345,000 that do not make one more.
    run(&drive, vec![add_to_pot(&contract, 12_345_000)], version);
    let state = state_of(&drive, contract.id(), id(0x41), version);
    assert_eq!(state.pot_credits, 12_345_000);
    assert_eq!(state.owed(&contract), Ok(7_200_000));
    assert_eq!(
        state_of(&drive, contract.id(), id(0x42), version).owed(&contract),
        Ok(4_800_000)
    );

    // The first holder claims, as the claim writes it: the other is owed what it was.
    run(
        &drive,
        vec![
            ContractFeePotOperationType::DeductFromPot {
                contract_id: contract.id(),
                pot: ContractFeePot::Owner,
                amount: 7_200_000,
            },
            ContractFeePotOperationType::AddToFeeSharesPaidOut {
                contract_id: contract.id(),
                amount: 7_200_000,
            },
            ContractFeePotOperationType::SetFeeShareHolding {
                contract_id: contract.id(),
                identity_id: id(0x41),
                holding: ContractFeeShareHolding {
                    shares: 600_000,
                    settled_index: 12,
                    unclaimed: 0,
                },
            },
        ],
        version,
    );
    let state = state_of(&drive, contract.id(), id(0x41), version);
    assert_eq!(
        state,
        ContractFeeShareHoldingState {
            contract_id: contract.id(),
            holding: Some(ContractFeeShareHolding {
                shares: 600_000,
                settled_index: 12,
                unclaimed: 0,
            }),
            pot_credits: 5_145_000,
            paid_out: Some(7_200_000),
        }
    );
    assert_eq!(state.owed(&contract), Ok(0));
    assert_eq!(
        state_of(&drive, contract.id(), id(0x42), version).owed(&contract),
        Ok(4_800_000)
    );
}

#[test]
fn should_prove_that_an_identity_holds_none_of_a_contract_with_fee_shares() {
    let version = fee_shares_version();
    let contract = contract(0x40, &[(0x41, 1)], version);
    let drive = drive_with(&[&contract], version);
    run(&drive, vec![add_to_pot(&contract, 700)], version);

    // Below, between and above the ids stored, and the contract owner, who holds nothing.
    for identity in [0x01, 0x40, 0x42, 0xff] {
        let state = state_of(&drive, contract.id(), id(identity), version);
        assert_eq!(
            state,
            ContractFeeShareHoldingState {
                contract_id: contract.id(),
                holding: None,
                pot_credits: 700,
                paid_out: Some(0),
            }
        );
        assert!(state.declares_fee_shares());
        assert_eq!(state.owed(&contract), Ok(0));
    }
}

#[test]
fn should_prove_that_a_contract_declares_no_fee_shares() {
    let version = fee_shares_version();
    let plain = contract(0x40, &[], version);
    let sharing = contract(0x50, &[(0x41, 1)], version);
    let drive = drive_with(&[&plain, &sharing], version);
    run(
        &drive,
        vec![add_to_pot(&plain, 700), add_to_pot(&sharing, 5)],
        version,
    );

    let state = state_of(&drive, plain.id(), id(0x41), version);
    assert_eq!(
        state,
        ContractFeeShareHoldingState {
            contract_id: plain.id(),
            holding: None,
            pot_credits: 700,
            paid_out: None,
        }
    );
    assert!(!state.declares_fee_shares());
    assert_eq!(state.owed(&plain), Ok(0));

    for query in [page(None, 100), page(None, 1), page(Some(id(0x41)), 1)] {
        assert!(holders_of(&drive, plain.id(), &query, version).is_empty());
    }
}

/// The node refuses to answer for a contract that does not exist, so no client is shown this
/// proof. Were it, it would read as a contract without fee shares, never as an error of the
/// node or as a holding.
#[test]
fn should_read_a_contract_that_does_not_exist_as_one_without_fee_shares() {
    let version = fee_shares_version();
    let contract = contract(0x40, &[(0x41, 1)], version);
    let drive = drive_with(&[&contract], version);

    let state = state_of(&drive, id(0x99), id(0x41), version);
    assert_eq!(
        state,
        ContractFeeShareHoldingState {
            contract_id: id(0x99),
            holding: None,
            pot_credits: 0,
            paid_out: None,
        }
    );
}

#[test]
fn should_find_every_holder_once_over_pages_of_any_size() {
    let version = fee_shares_version();
    // Declared out of id order: the pages are in id order.
    let allocations: Vec<(u8, u32)> = [9u8, 3, 200, 41, 7, 120, 66]
        .into_iter()
        .map(|identity| (identity, u32::from(identity) * 10))
        .collect();
    let contract = contract(0x40, &allocations, version);
    // A neighbour whose holders must not leak into the pages.
    let neighbour = self::contract(0x50, &[(1, 1), (255, 1)], version);
    let drive = drive_with(&[&contract, &neighbour], version);

    let mut expected: Vec<ContractFeeShareHolder> = allocations
        .iter()
        .map(|(identity, shares)| ContractFeeShareHolder {
            identity_id: id(*identity),
            holding: ContractFeeShareHolding::new_allocated(*shares),
        })
        .collect();
    expected.sort_by_key(|holder| holder.identity_id);

    for limit in [1u16, 2, 3, 6, 7, 8, 100] {
        let mut found = vec![];
        let mut query = page(None, limit);
        loop {
            let holders = holders_of(&drive, contract.id(), &query, version);
            assert!(holders.len() <= usize::from(limit));
            let last = holders.last().map(|holder| holder.identity_id);
            let was_last = holders.len() < usize::from(limit);
            found.extend(holders);
            if was_last {
                break;
            }
            query.start_after = last;
        }
        assert_eq!(found, expected, "pages of {limit}");
    }

    // The cursor need not be a holder, and nothing follows the last one.
    let after = |start_after| {
        holders_of(
            &drive,
            contract.id(),
            &page(Some(id(start_after)), 100),
            version,
        )
        .len()
    };
    assert_eq!((after(8), after(9), after(199), after(200)), (5, 4, 1, 0));
}

#[test]
fn should_refuse_the_proof_of_another_contract_or_identity() {
    let version = fee_shares_version();
    let contract = contract(0x40, &[(0x41, 3), (0x42, 4)], version);
    let other = self::contract(0x50, &[(0x41, 1)], version);
    let drive = drive_with(&[&contract, &other], version);
    run(&drive, vec![add_to_pot(&contract, 70)], version);

    let proof = prove_state(&drive, contract.id(), id(0x41), version);
    for (contract_id, identity_id) in [
        (contract.id(), id(0x42)),
        (contract.id(), id(0x43)),
        (other.id(), id(0x41)),
    ] {
        let result = Drive::verify_contract_fee_share_holding_state(
            &proof,
            contract_id,
            identity_id,
            version,
        );
        assert!(result.is_err(), "{result:?}");
    }

    let query = page(None, 1);
    let proof = drive
        .prove_contract_fee_share_holders(contract.id(), &query, None, version)
        .expect("expected to prove the page");
    let result = Drive::verify_contract_fee_share_holders(&proof, other.id(), &query, version);
    assert!(result.is_err(), "{result:?}");
}

/// A page is complete: the proof of another page either is refused or, when it happens to cover
/// the page asked for, gives exactly that page. It never gives a page with a holder left out.
#[test]
fn should_refuse_the_proof_of_another_page_that_does_not_cover_the_page_asked_for() {
    let version = fee_shares_version();
    let allocations: Vec<(u8, u32)> = (1..=9u8).map(|identity| (identity, 1)).collect();
    let contract = contract(0x40, &allocations, version);
    let drive = drive_with(&[&contract], version);
    let state_root_hash = root_hash(&drive, version);
    let verify = |proved: &ContractFeeShareHoldersQuery, asked: &ContractFeeShareHoldersQuery| {
        let proof = drive
            .prove_contract_fee_share_holders(contract.id(), proved, None, version)
            .expect("expected to prove the page");
        Drive::verify_contract_fee_share_holders(&proof, contract.id(), asked, version)
    };

    // A smaller page, one that starts later, and one that stops before the end.
    for (proved, asked) in [
        (page(None, 2), page(None, 5)),
        (page(None, 5), page(None, 100)),
        (page(Some(id(2)), 2), page(None, 2)),
        (page(Some(id(4)), 100), page(None, 100)),
        (page(Some(id(4)), 2), page(Some(id(4)), 100)),
        (page(Some(id(4)), 100), page(Some(id(2)), 100)),
        (page(Some(id(9)), 1), page(None, 1)),
    ] {
        let result = verify(&proved, &asked);
        assert!(
            result.is_err(),
            "the proof of {proved:?} for {asked:?}: {result:?}"
        );
    }

    let cursors = [None, Some(id(2)), Some(id(4)), Some(id(9))];
    let pages: Vec<_> = cursors
        .into_iter()
        .flat_map(|cursor| [1, 2, 5, 100].map(|limit| page(cursor, limit)))
        .collect();
    for asked in &pages {
        let genuine = holders_of(&drive, contract.id(), asked, version);
        for proved in &pages {
            match verify(proved, asked) {
                Ok(answer) => assert_eq!(
                    answer,
                    (state_root_hash, genuine.clone()),
                    "the proof of {proved:?} for {asked:?}"
                ),
                Err(_) => assert_ne!(proved, asked),
            }
        }
    }
}

#[test]
fn should_refuse_a_tampered_proof() {
    let version = fee_shares_version();
    let contract = contract(0x40, &[(0x41, 600_000), (0x42, 400_000)], version);
    let drive = drive_with(&[&contract], version);
    run(&drive, vec![add_to_pot(&contract, 12_345_000)], version);
    let state_root_hash = root_hash(&drive, version);

    // Whatever one byte becomes, no other answer is of the state's root hash, which is what a
    // quorum signed.
    let proof = prove_state(&drive, contract.id(), id(0x41), version);
    let genuine = state_of(&drive, contract.id(), id(0x41), version);
    for index in 0..proof.len() {
        let mut tampered = proof.clone();
        tampered[index] ^= 0x01;
        if let Ok((proved_root_hash, state)) = Drive::verify_contract_fee_share_holding_state(
            &tampered,
            contract.id(),
            id(0x41),
            version,
        ) {
            assert!(
                proved_root_hash != state_root_hash || state == genuine,
                "byte {index} changed the holding under the same root hash"
            );
        }
    }

    let query = page(None, 100);
    let genuine = holders_of(&drive, contract.id(), &query, version);
    let proof = drive
        .prove_contract_fee_share_holders(contract.id(), &query, None, version)
        .expect("expected to prove the page");
    for index in 0..proof.len() {
        let mut tampered = proof.clone();
        tampered[index] ^= 0x01;
        if let Ok((proved_root_hash, holders)) =
            Drive::verify_contract_fee_share_holders(&tampered, contract.id(), &query, version)
        {
            assert!(
                proved_root_hash != state_root_hash || holders == genuine,
                "byte {index} changed the page under the same root hash"
            );
        }
    }
}

#[test]
fn should_refuse_a_page_out_of_bounds_alike_when_reading_proving_and_verifying() {
    let version = fee_shares_version();
    let contract = contract(0x40, &[(0x41, 1)], version);
    let drive = drive_with(&[&contract], version);
    let most = version.drive_abci.query.max_returned_elements;
    let good_proof = drive
        .prove_contract_fee_share_holders(contract.id(), &page(None, most), None, version)
        .expect("expected the largest page to be proved");

    for limit in [0, most + 1, u16::MAX] {
        let query = page(None, limit);
        let refusals = [
            drive
                .fetch_contract_fee_share_holders(contract.id(), &query, None, version)
                .map(|_| ()),
            drive
                .prove_contract_fee_share_holders(contract.id(), &query, None, version)
                .map(|_| ()),
            Drive::verify_contract_fee_share_holders(&good_proof, contract.id(), &query, version)
                .map(|_| ()),
        ];
        for refusal in refusals {
            assert!(
                matches!(
                    refusal,
                    Err(Error::Query(QuerySyntaxError::InvalidLimit(_)))
                ),
                "{refusal:?}"
            );
        }
    }
}

#[test]
fn should_report_why_what_a_holding_is_owed_cannot_be_computed() {
    let version = fee_shares_version();
    let sharing = contract(0x40, &[(0x41, 2)], version);
    let plain = contract(0x40, &[], version);
    assert_eq!(sharing.id(), plain.id());
    let state = |settled_index, pot_credits, paid_out| ContractFeeShareHoldingState {
        contract_id: sharing.id(),
        holding: Some(ContractFeeShareHolding {
            shares: 2,
            settled_index,
            unclaimed: 1,
        }),
        pot_credits,
        paid_out,
    };

    assert_eq!(state(0, 10, Some(4)).owed(&sharing), Ok(1 + 2 * 7));
    // A version of the contract from before it declared its shares.
    assert_eq!(
        state(0, 10, Some(4)).owed(&plain),
        Err(ContractFeeShareOwedError::NotDeclared(plain.id()))
    );
    for (state, error) in [
        // Nothing writes a holding without what was paid out: it is not read as 0.
        (state(0, 10, None), FeeSharesAccountingError::PaidOutMissing),
        (
            state(8, 10, Some(4)),
            FeeSharesAccountingError::SettledAboveIndex {
                settled_index: 8,
                index: 7,
            },
        ),
        (
            state(0, u64::MAX, Some(u128::from(u64::MAX))),
            FeeSharesAccountingError::OwedOverflow,
        ),
        (
            state(0, 1, Some(u128::MAX)),
            FeeSharesAccountingError::ReceivedOverflow,
        ),
    ] {
        assert_eq!(state.owed(&sharing), Err(error.into()));
    }
}

/// The number of shares of another contract would give an amount that looks right and is not.
#[test]
fn should_refuse_to_tell_what_is_owed_from_another_contract() {
    let version = fee_shares_version();
    let sharing = contract(0x40, &[(0x41, 2)], version);
    let other = contract(0x50, &[(0x41, 1)], version);
    for holding in [Some(ContractFeeShareHolding::new_allocated(2)), None] {
        let state = ContractFeeShareHoldingState {
            contract_id: sharing.id(),
            holding,
            pot_credits: 10,
            paid_out: Some(0),
        };
        assert!(state.owed(&sharing).is_ok());
        assert_eq!(
            state.owed(&other),
            Err(ContractFeeShareOwedError::AnotherContract {
                holding_of: sharing.id(),
                given: other.id(),
            })
        );
    }
}

/// What was paid out and the settled index at the last 64 bit value, one above it, and far
/// above it: stored, read, proved and accounted for whole.
#[test]
fn should_prove_wide_values_whole() {
    let version = fee_shares_version();
    let contract = contract(0x40, &[(0x41, 1)], version);
    let old_limit = u128::from(u64::MAX);
    let drive = drive_with(&[&contract], version);
    run(&drive, vec![add_to_pot(&contract, 3)], version);

    let mut paid_out = 0u128;
    for (payout, expected) in [
        (u64::MAX, old_limit),
        (1, old_limit + 1),
        (u64::MAX, 2 * old_limit + 1),
    ] {
        paid_out += u128::from(payout);
        assert_eq!(paid_out, expected);
        // One share, so the index is everything the pot took in; settled 3 below it.
        let holding = ContractFeeShareHolding {
            shares: 1,
            settled_index: paid_out,
            unclaimed: 4,
        };
        run(
            &drive,
            vec![
                ContractFeePotOperationType::AddToFeeSharesPaidOut {
                    contract_id: contract.id(),
                    amount: payout,
                },
                ContractFeePotOperationType::SetFeeShareHolding {
                    contract_id: contract.id(),
                    identity_id: id(0x41),
                    holding,
                },
            ],
            version,
        );
        let state = state_of(&drive, contract.id(), id(0x41), version);
        assert_eq!(state.holding, Some(holding));
        assert_eq!(state.paid_out, Some(paid_out));
        assert_eq!(state.owed(&contract), Ok(4 + 3));
        assert_eq!(
            holders_of(&drive, contract.id(), &page(None, 100), version),
            vec![ContractFeeShareHolder {
                identity_id: id(0x41),
                holding,
            }]
        );
    }
}

/// Both verifiers refuse a V0 proof envelope themselves: a caller that reaches them without the
/// SDK's own check is still protected.
#[test]
fn should_refuse_a_v0_proof_envelope() {
    let version = fee_shares_version();
    let v0_envelope =
        bincode::encode_to_vec(0u32, PLATFORM_BINCODE_CONFIG).expect("expected to encode");
    let verify = |proof: &[u8]| {
        [
            Drive::verify_contract_fee_share_holding_state(proof, id(1), id(2), version)
                .map(|_| ()),
            Drive::verify_contract_fee_share_holders(proof, id(1), &page(None, 1), version)
                .map(|_| ()),
        ]
    };
    for result in verify(&v0_envelope) {
        assert!(
            matches!(
                result,
                Err(Error::Proof(
                    ProofError::UnsupportedGroveDBProofEnvelopeVersion { version: 0, .. }
                ))
            ),
            "{result:?}"
        );
    }
    // Bytes that are no envelope at all are refused as such, before GroveDB reads them.
    for result in verify(&[]) {
        assert!(
            matches!(
                result,
                Err(Error::Proof(ProofError::InvalidGroveDBProofEnvelope { .. }))
            ),
            "{result:?}"
        );
    }
}

#[test]
fn should_refuse_the_queries_where_no_table_selects_them() {
    let version = PlatformVersion::get(15).expect("expected protocol version 15");
    let drive = setup_drive_with_initial_state_structure(Some(version));
    let query = page(None, 1);
    let results = [
        drive
            .prove_contract_fee_share_holding_state(id(1), id(2), None, version)
            .map(|_| ()),
        drive
            .prove_contract_fee_share_holders(id(1), &query, None, version)
            .map(|_| ()),
        drive
            .fetch_contract_fee_share_holders(id(1), &query, None, version)
            .map(|_| ()),
        Drive::verify_contract_fee_share_holding_state(&[], id(1), id(2), version).map(|_| ()),
        Drive::verify_contract_fee_share_holders(&[], id(1), &query, version).map(|_| ()),
    ];
    for result in results {
        assert!(
            matches!(
                result,
                Err(Error::Drive(DriveError::VersionNotActive { .. }))
            ),
            "{result:?}"
        );
    }
}

#[test]
fn should_report_a_generation_of_the_queries_it_does_not_know() {
    let mut version = fee_shares_version().clone();
    let drive = setup_drive_with_initial_state_structure(Some(fee_shares_version()));
    let methods = &mut version.drive.methods.contract.fee_shares;
    methods.prove_contract_fee_share_holding_state = Some(1);
    methods.prove_contract_fee_share_holders = Some(1);
    methods.fetch_contract_fee_share_holders = Some(1);
    let verify = &mut version.drive.methods.verify.contract_moderation;
    verify.verify_contract_fee_share_holding_state = Some(1);
    verify.verify_contract_fee_share_holders = Some(1);

    let query = page(None, 1);
    let results = [
        drive
            .prove_contract_fee_share_holding_state(id(1), id(2), None, &version)
            .map(|_| ()),
        drive
            .prove_contract_fee_share_holders(id(1), &query, None, &version)
            .map(|_| ()),
        drive
            .fetch_contract_fee_share_holders(id(1), &query, None, &version)
            .map(|_| ()),
        Drive::verify_contract_fee_share_holding_state(&[], id(1), id(2), &version).map(|_| ()),
        Drive::verify_contract_fee_share_holders(&[], id(1), &query, &version).map(|_| ()),
    ];
    for result in results {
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
}
