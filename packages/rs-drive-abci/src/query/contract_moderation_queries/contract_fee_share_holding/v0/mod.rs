use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::query::contract_moderation_queries::{
    fee_share_holding_to_response, identifier_from_request, u128_to_response,
};
use crate::query::response_metadata::CheckpointUsed;
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_contract_fee_share_holding_request::GetContractFeeShareHoldingRequestV0;
use dapi_grpc::platform::v0::get_contract_fee_share_holding_response::{
    get_contract_fee_share_holding_response_v0,
    ContractFeeShareHoldingState as ContractFeeShareHoldingStateProto,
    GetContractFeeShareHoldingResponseV0,
};
use dpp::check_validation_result_with_data;
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;
use drive::util::grove_operations::GroveDBToUse;

impl<C> Platform<C> {
    /// Returns everything stored that says what one identity is owed for its fee shares of a
    /// contract: its holding, the credits in the contract's owner fee pot and what the
    /// shareholders were paid out of it. An identity that holds none has no holding, and a
    /// contract that declares no fee shares has no paid out amount either. The proved form
    /// proves the three together, each present or absent.
    ///
    /// The contract has to exist: a proof under a contract that is not there would read as one
    /// of a contract without fee shares. Whether the identity exists is not looked up: one that
    /// does not holds nothing.
    pub(super) fn query_contract_fee_share_holding_v0(
        &self,
        GetContractFeeShareHoldingRequestV0 {
            contract_id,
            identity_id,
            prove,
        }: GetContractFeeShareHoldingRequestV0,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetContractFeeShareHoldingResponseV0>, Error> {
        let contract_id =
            check_validation_result_with_data!(identifier_from_request(contract_id, "contract_id"));
        let identity_id =
            check_validation_result_with_data!(identifier_from_request(identity_id, "identity_id"));
        check_validation_result_with_data!(
            self.fetch_queried_contract(contract_id, platform_version)?
        );

        // Before protocol version 16 the Drive reads are not active, which every node at this
        // height shares, so they are refused as a query error rather than an internal one.
        let result = if prove {
            let proof = check_validation_result_with_data!(self
                .drive
                .prove_contract_fee_share_holding_state(
                    contract_id,
                    identity_id,
                    None,
                    platform_version
                ));
            get_contract_fee_share_holding_response_v0::Result::Proof(
                self.response_proof(
                    platform_state,
                    proof,
                    GroveDBToUse::Current,
                    platform_version,
                )
                .map(|(_, proof)| proof)?,
            )
        } else {
            let holding =
                check_validation_result_with_data!(self.drive.fetch_contract_fee_share_holding(
                    contract_id,
                    identity_id,
                    None,
                    platform_version
                ));
            let pot_credits =
                check_validation_result_with_data!(self.drive.fetch_contract_fee_pot_credits(
                    contract_id,
                    ContractFeePot::Owner,
                    None,
                    platform_version
                ));
            let paid_out = check_validation_result_with_data!(self
                .drive
                .fetch_contract_fee_shares_paid_out(contract_id, None, platform_version));
            get_contract_fee_share_holding_response_v0::Result::HoldingState(
                ContractFeeShareHoldingStateProto {
                    holding: holding.map(fee_share_holding_to_response),
                    pot_credits,
                    paid_out: paid_out.map(u128_to_response),
                },
            )
        };

        Ok(QueryValidationResult::new_with_data(
            GetContractFeeShareHoldingResponseV0 {
                result: Some(result),
                metadata: Some(self.response_metadata(
                    platform_state,
                    CheckpointUsed::Current,
                    platform_version,
                )?),
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::query::QueryError;
    use crate::query::contract_moderation_queries::tests::{
        store_contract, store_contract_with_fee_shares, FEE_SHARES_PROTOCOL_VERSION,
    };
    use crate::query::tests::setup_platform;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TempPlatform;
    use dapi_grpc::platform::v0::ContractFeeShareHolding as ContractFeeShareHoldingProto;
    use dpp::block::block_info::BlockInfo;
    use dpp::dashcore::Network;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::identifier::Identifier;
    use drive::drive::contract::fee_pots::types::{
        ContractFeeShareHolding, ContractFeeShareHoldingState,
    };
    use drive::drive::Drive;
    use drive::util::batch::drive_op_batch::ContractFeePotOperationType;
    use drive::util::batch::DriveOperation;

    const HOLDER: [u8; 32] = [0x41; 32];
    const STRANGER: [u8; 32] = [0x99; 32];

    fn request(
        contract_id: Vec<u8>,
        identity_id: Vec<u8>,
        prove: bool,
    ) -> GetContractFeeShareHoldingRequestV0 {
        GetContractFeeShareHoldingRequestV0 {
            contract_id,
            identity_id,
            prove,
        }
    }

    /// The state the query answers with, unproved and proved, checked to agree.
    fn answered(
        platform: &TempPlatform<MockCoreRPCLike>,
        state: &PlatformState,
        contract_id: Identifier,
        identity_id: [u8; 32],
        platform_version: &PlatformVersion,
    ) -> ContractFeeShareHoldingState {
        let query = |prove| {
            let result = platform
                .query_contract_fee_share_holding_v0(
                    request(contract_id.to_vec(), identity_id.to_vec(), prove),
                    state,
                    platform_version,
                )
                .expect("expected query to succeed");
            assert!(result.errors.is_empty(), "{:?}", result.errors);
            let response = result.data.expect("expected a response");
            assert!(response.metadata.is_some());
            response.result.expect("expected a result")
        };
        let get_contract_fee_share_holding_response_v0::Result::HoldingState(unproved) =
            query(false)
        else {
            panic!("expected the state");
        };
        let get_contract_fee_share_holding_response_v0::Result::Proof(proof) = query(true) else {
            panic!("expected a proof");
        };
        let (_, proved) = Drive::verify_contract_fee_share_holding_state(
            &proof.grovedb_proof,
            contract_id,
            Identifier::from(identity_id),
            platform_version,
        )
        .expect("expected the proof to verify");
        assert_eq!(
            unproved,
            ContractFeeShareHoldingStateProto {
                holding: proved.holding.map(fee_share_holding_to_response),
                pot_credits: proved.pot_credits,
                paid_out: proved.paid_out.map(u128_to_response),
            }
        );
        proved
    }

    fn apply(
        platform: &TempPlatform<MockCoreRPCLike>,
        operations: Vec<ContractFeePotOperationType>,
        platform_version: &PlatformVersion,
    ) {
        platform
            .drive
            .apply_drive_operations(
                operations
                    .into_iter()
                    .map(DriveOperation::ContractFeePotOperation)
                    .collect(),
                true,
                &BlockInfo::default(),
                None,
                platform_version,
            )
            .expect("expected to write the fee shares");
    }

    #[test]
    fn should_refuse_malformed_ids_and_an_unknown_contract() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        for prove in [false, true] {
            for (malformed, field) in [
                (request(vec![0; 8], vec![1; 32], prove), "contract_id"),
                (request(vec![1; 32], vec![0; 33], prove), "identity_id"),
            ] {
                let result = platform
                    .query_contract_fee_share_holding_v0(malformed, &state, version)
                    .expect("expected query to succeed");
                assert!(
                    matches!(
                        result.errors.as_slice(),
                        [QueryError::InvalidArgument(message)] if message.contains(field)
                    ),
                    "{:?}",
                    result.errors
                );
            }

            let result = platform
                .query_contract_fee_share_holding_v0(
                    request(vec![9; 32], vec![1; 32], prove),
                    &state,
                    version,
                )
                .expect("expected query to succeed");
            assert!(
                matches!(result.errors.as_slice(), [QueryError::NotFound(_)]),
                "{:?}",
                result.errors
            );
        }
    }

    #[test]
    fn should_answer_for_a_holder_with_what_says_what_it_is_owed() {
        let (platform, state, version) =
            setup_platform(None, Network::Testnet, Some(FEE_SHARES_PROTOCOL_VERSION));
        let contract = store_contract_with_fee_shares(
            &platform,
            &[(HOLDER, 600_000), ([0x42; 32], 400_000)],
            version,
        );
        apply(
            &platform,
            vec![
                ContractFeePotOperationType::AddToPot {
                    contract_id: contract.id(),
                    pot: ContractFeePot::Owner,
                    amount: 5_145_000,
                },
                ContractFeePotOperationType::AddToFeeSharesPaidOut {
                    contract_id: contract.id(),
                    amount: 7_200_000,
                },
                ContractFeePotOperationType::SetFeeShareHolding {
                    contract_id: contract.id(),
                    identity_id: Identifier::from(HOLDER),
                    holding: ContractFeeShareHolding {
                        shares: 600_000,
                        settled_index: 10,
                        unclaimed: 7,
                    },
                },
            ],
            version,
        );

        let held = answered(&platform, &state, contract.id(), HOLDER, version);
        assert_eq!(
            held,
            ContractFeeShareHoldingState {
                contract_id: contract.id(),
                holding: Some(ContractFeeShareHolding {
                    shares: 600_000,
                    settled_index: 10,
                    unclaimed: 7,
                }),
                pot_credits: 5_145_000,
                paid_out: Some(7_200_000),
            }
        );
        // Received 12,345,000 over a million shares: 12 credits a share, 10 of them settled.
        assert_eq!(held.owed(&contract), Ok(7 + 600_000 * 2));
    }

    #[test]
    fn should_answer_for_an_identity_that_holds_none_of_a_contract_with_fee_shares() {
        let (platform, state, version) =
            setup_platform(None, Network::Testnet, Some(FEE_SHARES_PROTOCOL_VERSION));
        let contract = store_contract_with_fee_shares(&platform, &[(HOLDER, 1)], version);

        let state = answered(&platform, &state, contract.id(), STRANGER, version);
        assert_eq!(
            state,
            ContractFeeShareHoldingState {
                contract_id: contract.id(),
                holding: None,
                pot_credits: 0,
                paid_out: Some(0),
            }
        );
        assert_eq!(state.owed(&contract), Ok(0));
    }

    /// The one answer a network gives today: at the latest protocol version no contract that
    /// declares fee shares is admitted.
    #[test]
    fn should_answer_for_a_contract_that_declares_no_fee_shares() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        let contract = store_contract(&platform, false, false, version);
        apply(
            &platform,
            vec![ContractFeePotOperationType::AddToPot {
                contract_id: contract.id(),
                pot: ContractFeePot::Owner,
                amount: 700,
            }],
            version,
        );

        let state = answered(&platform, &state, contract.id(), HOLDER, version);
        assert_eq!(
            state,
            ContractFeeShareHoldingState {
                contract_id: contract.id(),
                holding: None,
                pot_credits: 700,
                paid_out: None,
            }
        );
        assert!(!state.declares_fee_shares());
        assert_eq!(state.owed(&contract), Ok(0));
    }

    /// Zero is a value the wire carries: a holder with nothing settled is not one without a
    /// holding, and nothing paid out yet is not a contract without fee shares.
    #[test]
    fn should_tell_zero_from_absent_on_the_wire() {
        let (platform, state, version) =
            setup_platform(None, Network::Testnet, Some(FEE_SHARES_PROTOCOL_VERSION));
        let contract = store_contract_with_fee_shares(&platform, &[(HOLDER, 5)], version);
        let result = platform
            .query_contract_fee_share_holding_v0(
                request(contract.id().to_vec(), HOLDER.to_vec(), false),
                &state,
                version,
            )
            .expect("expected query to succeed");
        assert_eq!(
            result.data.expect("expected a response").result,
            Some(
                get_contract_fee_share_holding_response_v0::Result::HoldingState(
                    ContractFeeShareHoldingStateProto {
                        holding: Some(ContractFeeShareHoldingProto {
                            shares: 5,
                            settled_index: vec![0; 16],
                            unclaimed: 0,
                        }),
                        pot_credits: 0,
                        paid_out: Some(vec![0; 16]),
                    }
                )
            )
        );
    }
}
