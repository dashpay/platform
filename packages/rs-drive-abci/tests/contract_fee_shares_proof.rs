//! Proved answers to `getContractFeeShareHolding` and `getContractFeeShareHolders`, signed by the
//! test quorum and verified through drive-proof-verifier's `FromProof`, the path the SDK's
//! `fetch` and `fetch_many` take.
#[allow(dead_code)]
mod signed_response;

use dapi_grpc::platform::v0::get_contract_fee_share_holders_request::GetContractFeeShareHoldersRequestV0;
use dapi_grpc::platform::v0::get_contract_fee_share_holders_response::{
    get_contract_fee_share_holders_response_v0, GetContractFeeShareHoldersResponseV0,
    Version as HoldersVersion,
};
use dapi_grpc::platform::v0::get_contract_fee_share_holding_request::GetContractFeeShareHoldingRequestV0;
use dapi_grpc::platform::v0::get_contract_fee_share_holding_response::{
    get_contract_fee_share_holding_response_v0, GetContractFeeShareHoldingResponseV0,
    Version as HoldingVersion,
};
use dapi_grpc::platform::v0::{
    GetContractFeeShareHoldersRequest, GetContractFeeShareHoldersResponse,
    GetContractFeeShareHoldingRequest, GetContractFeeShareHoldingResponse, Proof, ResponseMetadata,
};
use dpp::block::block_info::BlockInfo;
use dpp::dashcore::Network;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
use dpp::data_contract::config::fee_shares::{ContractFeeShareAllocation, ContractFeeShares};
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::data_contract::DataContract;
use dpp::identifier::Identifier;
use dpp::tests::fixtures::get_data_contract_fixture;
use dpp::version::mocks::v10_test::TEST_PLATFORM_V10;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::util::batch::drive_op_batch::{ContractFeePotOperationType, DriveOperation};
use drive::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use drive_proof_verifier::types::contract_fee_shares::{
    ContractFeeShareHolders, ContractFeeShareHoldersQuery, ContractFeeShareHolding,
    ContractFeeShareHoldingState,
};
use drive_proof_verifier::{Error, FromProof};
use signed_response::{signed, Provider};

/// The one version that selects fee shares. No network runs it.
fn version() -> &'static PlatformVersion {
    &TEST_PLATFORM_V10
}

fn id(byte: u8) -> Identifier {
    Identifier::from([byte; 32])
}

/// A state with a contract whose shares ten identities hold, 1 to 10 of them, and one that
/// declares none, with 550 credits in the owner pot of each.
struct State {
    drive: Drive,
    sharing: DataContract,
    plain: DataContract,
}

fn state() -> State {
    let drive = setup_drive_with_initial_state_structure(Some(version()));
    let contract = |owner: u8| {
        get_data_contract_fixture(Some(id(owner)), 0, version().protocol_version)
            .data_contract_owned()
    };
    let plain = contract(0x50);
    let mut sharing = contract(0x60);
    let fee_shares = ContractFeeShares::V0(ContractFeeSharesV0 {
        total: 55,
        locked_until: None,
        allocations: (1..=10u8)
            .map(|seed| ContractFeeShareAllocation {
                identity: id(seed),
                shares: u32::from(seed),
                release: None,
            })
            .collect(),
    });
    sharing.set_config(sharing.config().clone().with_fee_shares(Some(fee_shares)));
    for contract in [&sharing, &plain] {
        drive
            .apply_contract(contract, BlockInfo::default(), true, None, None, version())
            .expect("expected to store the contract");
        let deposit = ContractFeePotOperationType::AddToPot {
            contract_id: contract.id(),
            pot: ContractFeePot::Owner,
            amount: 550,
        };
        drive
            .apply_drive_operations(
                vec![DriveOperation::ContractFeePotOperation(deposit)],
                true,
                &BlockInfo::default(),
                None,
                version(),
            )
            .expect("expected to add to the pot");
    }
    State {
        drive,
        sharing,
        plain,
    }
}

impl State {
    fn apply(&self, operation: ContractFeePotOperationType) {
        self.drive
            .apply_drive_operations(
                vec![DriveOperation::ContractFeePotOperation(operation)],
                true,
                &BlockInfo::default(),
                None,
                version(),
            )
            .expect("expected to write the fee shares");
    }

    /// `bytes` as the test quorum signs them over this state.
    fn signed(&self, bytes: Vec<u8>) -> (Proof, ResponseMetadata) {
        let root = self
            .drive
            .grove
            .root_hash(None, &version().drive.grove_version)
            .unwrap()
            .expect("expected the root hash");
        let metadata = ResponseMetadata {
            height: 10,
            core_chain_locked_height: 1,
            time_ms: 1_700_000_000_000,
            protocol_version: version().protocol_version,
            chain_id: "dash-testnet-51".into(),
            ..Default::default()
        };
        (signed(bytes, &metadata, root), metadata)
    }

    fn holding(
        &self,
        contract_id: Identifier,
        identity_id: Identifier,
    ) -> GetContractFeeShareHoldingResponse {
        let bytes = self
            .drive
            .prove_contract_fee_share_holding_state(contract_id, identity_id, None, version())
            .expect("expected a proof");
        let (proof, metadata) = self.signed(bytes);
        holding_response(Some(proof), metadata)
    }

    fn holders(
        &self,
        contract_id: Identifier,
        start_after: Option<Identifier>,
        limit: u16,
    ) -> GetContractFeeShareHoldersResponse {
        let query = ContractFeeShareHoldersQuery { start_after, limit };
        let bytes = self
            .drive
            .prove_contract_fee_share_holders(contract_id, &query, None, version())
            .expect("expected a proof");
        let (proof, metadata) = self.signed(bytes);
        holders_response(Some(proof), metadata)
    }
}

fn holding_response(
    proof: Option<Proof>,
    metadata: ResponseMetadata,
) -> GetContractFeeShareHoldingResponse {
    GetContractFeeShareHoldingResponse {
        version: Some(HoldingVersion::V0(GetContractFeeShareHoldingResponseV0 {
            result: Some(match proof {
                Some(proof) => get_contract_fee_share_holding_response_v0::Result::Proof(proof),
                None => get_contract_fee_share_holding_response_v0::Result::HoldingState(
                    Default::default(),
                ),
            }),
            metadata: Some(metadata),
        })),
    }
}

fn holders_response(
    proof: Option<Proof>,
    metadata: ResponseMetadata,
) -> GetContractFeeShareHoldersResponse {
    GetContractFeeShareHoldersResponse {
        version: Some(HoldersVersion::V0(GetContractFeeShareHoldersResponseV0 {
            result: Some(match proof {
                Some(proof) => get_contract_fee_share_holders_response_v0::Result::Proof(proof),
                None => {
                    get_contract_fee_share_holders_response_v0::Result::Holders(Default::default())
                }
            }),
            metadata: Some(metadata),
        })),
    }
}

fn holding_request(
    contract_id: Identifier,
    identity_id: Identifier,
) -> GetContractFeeShareHoldingRequest {
    GetContractFeeShareHoldingRequestV0 {
        contract_id: contract_id.to_vec(),
        identity_id: identity_id.to_vec(),
        prove: true,
    }
    .into()
}

fn holders_request(
    contract_id: Identifier,
    start_after: Option<Identifier>,
    limit: Option<u32>,
) -> GetContractFeeShareHoldersRequest {
    GetContractFeeShareHoldersRequestV0 {
        contract_id: contract_id.to_vec(),
        start_after: start_after.map(|id| id.to_vec()),
        limit,
        prove: true,
    }
    .into()
}

fn verify<Req, Res, T>(request: Req, response: Res) -> Result<T, Box<Error>>
where
    T: FromProof<Req, Request = Req, Response = Res>,
{
    T::maybe_from_proof_with_metadata(request, response, Network::Testnet, version(), &Provider)
        .map(|(answer, _, _)| answer.expect("the answer always says what there is"))
        .map_err(Box::new)
}

fn verify_holding(
    request: GetContractFeeShareHoldingRequest,
    response: GetContractFeeShareHoldingResponse,
) -> Result<ContractFeeShareHoldingState, Box<Error>> {
    verify(request, response)
}

fn verify_holders(
    request: GetContractFeeShareHoldersRequest,
    response: GetContractFeeShareHoldersResponse,
) -> Result<ContractFeeShareHolders, Box<Error>> {
    verify(request, response)
}

#[test]
fn should_verify_what_a_holding_is_owed() {
    let state = state();
    let contract_id = state.sharing.id();
    let answer = verify_holding(
        holding_request(contract_id, id(7)),
        state.holding(contract_id, id(7)),
    )
    .expect("expected the answer to verify");
    assert_eq!(
        answer,
        ContractFeeShareHoldingState {
            contract_id,
            holding: Some(ContractFeeShareHolding::new_allocated(7)),
            pot_credits: 550,
            paid_out: Some(0),
        }
    );
    // 550 credits over 55 shares are 10 a share.
    assert_eq!(answer.owed(&state.sharing), Ok(70));
}

#[test]
fn should_verify_that_there_is_no_holding_and_that_there_are_no_fee_shares() {
    let state = state();
    for (contract, paid_out) in [(&state.sharing, Some(0)), (&state.plain, None)] {
        let answer = verify_holding(
            holding_request(contract.id(), id(99)),
            state.holding(contract.id(), id(99)),
        )
        .expect("expected the answer to verify");
        assert_eq!(
            answer,
            ContractFeeShareHoldingState {
                contract_id: contract.id(),
                holding: None,
                pot_credits: 550,
                paid_out,
            }
        );
        assert_eq!(answer.owed(contract), Ok(0));
    }
    let page = verify_holders(
        holders_request(state.plain.id(), None, None),
        state.holders(state.plain.id(), None, 100),
    )
    .expect("expected the page to verify");
    assert!(page.is_empty());
}

#[test]
fn should_verify_every_holder_once_over_several_pages() {
    let state = state();
    let contract_id = state.sharing.id();
    let mut found = vec![];
    let mut start_after = None;
    loop {
        let page = verify_holders(
            holders_request(contract_id, start_after, Some(4)),
            state.holders(contract_id, start_after, 4),
        )
        .expect("expected the page to verify");
        let was_last = page.len() < 4;
        start_after = page.last().map(|(identity_id, _)| *identity_id);
        found.extend(page);
        if was_last {
            break;
        }
    }
    let expected: Vec<_> = (1..=10u8)
        .map(|seed| {
            (
                id(seed),
                Some(ContractFeeShareHolding::new_allocated(u32::from(seed))),
            )
        })
        .collect();
    assert_eq!(found, expected);

    // A request without a limit asks for the largest page.
    let page = verify_holders(
        holders_request(contract_id, None, None),
        state.holders(contract_id, None, 100),
    )
    .expect("expected the page to verify");
    assert_eq!(page.len(), 10);
}

/// Both wide values above 64 bits reach the SDK's types whole, through a signed proof.
#[test]
fn should_verify_a_holding_of_a_pot_that_took_in_more_than_64_bits() {
    let state = state();
    let contract_id = state.sharing.id();
    // One share earned 2^64 credits and 9 more, the holding is settled 9 below that.
    let settled_index = u128::from(u64::MAX) + 1;
    let paid_out = 55 * (settled_index + 9);
    let holding = ContractFeeShareHolding {
        shares: 7,
        settled_index,
        unclaimed: 5,
    };
    // One write adds credits, so what was paid out grows to a wide total over many.
    let mut left = paid_out;
    while left > 0 {
        let amount = u64::try_from(left).unwrap_or(u64::MAX);
        left -= u128::from(amount);
        state.apply(ContractFeePotOperationType::AddToFeeSharesPaidOut {
            contract_id,
            amount,
        });
    }
    state.apply(ContractFeePotOperationType::SetFeeShareHolding {
        contract_id,
        identity_id: id(7),
        holding,
    });

    let answer = verify_holding(
        holding_request(contract_id, id(7)),
        state.holding(contract_id, id(7)),
    )
    .expect("expected the answer to verify");
    assert_eq!(answer.holding, Some(holding));
    assert_eq!(answer.paid_out, Some(paid_out));
    // The 550 credits in the pot are 10 more a share.
    assert_eq!(answer.owed(&state.sharing), Ok(5 + 7 * (9 + 10)));

    let page = verify_holders(
        holders_request(contract_id, Some(id(6)), Some(1)),
        state.holders(contract_id, Some(id(6)), 1),
    )
    .expect("expected the page to verify");
    assert_eq!(page.get(&id(7)), Some(&Some(holding)));
}

/// A node cannot answer with the proof of something else: another identity, another contract, or
/// a page that leaves holders out.
#[test]
fn should_refuse_the_answer_to_another_request() {
    let state = state();
    let contract_id = state.sharing.id();
    for (contract, identity) in [(contract_id, id(8)), (state.plain.id(), id(7))] {
        verify_holding(
            holding_request(contract_id, id(7)),
            state.holding(contract, identity),
        )
        .expect_err("expected the answer to be refused");
    }
    for (contract, start_after, limit) in [
        (state.plain.id(), None, 5),
        (contract_id, None, 4),
        (contract_id, Some(id(1)), 5),
    ] {
        verify_holders(
            holders_request(contract_id, None, Some(5)),
            state.holders(contract, start_after, limit),
        )
        .expect_err("expected the page to be refused");
    }
}

/// The holding inside the proof changed after it was signed: the proof no longer gives the root
/// hash the quorum signed.
#[test]
fn should_refuse_an_answer_that_was_changed() {
    let state = state();
    let contract_id = state.sharing.id();
    let mut response = state.holding(contract_id, id(7));
    let Some(HoldingVersion::V0(GetContractFeeShareHoldingResponseV0 {
        result: Some(get_contract_fee_share_holding_response_v0::Result::Proof(proof)),
        ..
    })) = response.version.as_mut()
    else {
        panic!("expected a proof");
    };
    // The stored holding: its shares, then a settled index of zeros.
    let stored = [0, 0, 0, 7, 0, 0, 0, 0];
    let at = proof
        .grovedb_proof
        .windows(stored.len())
        .position(|window| window == stored)
        .expect("expected the proof to hold the holding");
    proof.grovedb_proof[at + 3] = 200;
    verify_holding(holding_request(contract_id, id(7)), response)
        .expect_err("expected the answer to be refused");

    // The proof unchanged, but not of the block the quorum signed.
    let mut response = state.holders(contract_id, None, 5);
    let Some(HoldersVersion::V0(v0)) = response.version.as_mut() else {
        panic!("expected the V0 response");
    };
    v0.metadata.as_mut().expect("expected the metadata").height += 1;
    let error = verify_holders(holders_request(contract_id, None, Some(5)), response)
        .expect_err("expected the answer to be refused");
    assert!(
        matches!(*error, Error::InvalidSignature { .. }),
        "{error:?}"
    );
}

#[test]
fn should_refuse_a_malformed_request_and_an_answer_without_a_proof() {
    let state = state();
    let contract_id = state.sharing.id();
    let refused_holding = |request| {
        *verify_holding(request, state.holding(contract_id, id(7)))
            .expect_err("expected the request to be refused")
    };
    let refused_holders = |request| {
        *verify_holders(request, state.holders(contract_id, None, 100))
            .expect_err("expected the request to be refused")
    };

    assert!(matches!(
        refused_holding(GetContractFeeShareHoldingRequest { version: None }),
        Error::EmptyVersion
    ));
    assert!(matches!(
        refused_holders(GetContractFeeShareHoldersRequest { version: None }),
        Error::EmptyVersion
    ));
    for (contract_id, identity_id, field) in [
        (vec![1; 31], vec![2; 32], "contract_id"),
        (vec![1; 32], vec![2; 33], "identity_id"),
    ] {
        let error = refused_holding(
            GetContractFeeShareHoldingRequestV0 {
                contract_id,
                identity_id,
                prove: true,
            }
            .into(),
        );
        assert!(
            matches!(&error, Error::RequestError { error } if error.contains(field)),
            "{error:?}"
        );
    }
    for limit in [0, 101, 65_537] {
        let error = refused_holders(holders_request(contract_id, None, Some(limit)));
        assert!(
            matches!(&error, Error::RequestError { error } if error.contains("between 1 and 100")),
            "{error:?}"
        );
    }

    let error = verify_holding(
        holding_request(contract_id, id(7)),
        holding_response(None, ResponseMetadata::default()),
    )
    .expect_err("expected the answer to be refused");
    assert!(matches!(*error, Error::NoProofInResult), "{error:?}");
    let error = verify_holders(
        holders_request(contract_id, None, None),
        holders_response(None, ResponseMetadata::default()),
    )
    .expect_err("expected the answer to be refused");
    assert!(matches!(*error, Error::NoProofInResult), "{error:?}");
}
