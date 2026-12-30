use crate::error::query::QueryError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::query::contract_moderation_queries::{
    fee_share_holding_to_response, identifier_from_request,
};
use crate::query::response_metadata::CheckpointUsed;
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_contract_fee_share_holders_request::GetContractFeeShareHoldersRequestV0;
use dapi_grpc::platform::v0::get_contract_fee_share_holders_response::{
    get_contract_fee_share_holders_response_v0,
    ContractFeeShareHolder as ContractFeeShareHolderProto,
    ContractFeeShareHolders as ContractFeeShareHoldersProto, GetContractFeeShareHoldersResponseV0,
};
use dpp::check_validation_result_with_data;
use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;
use drive::drive::contract::fee_pots::types::{
    ContractFeeShareHolder, ContractFeeShareHoldersQuery,
};
use drive::drive::Drive;
use drive::util::grove_operations::GroveDBToUse;

impl<C> Platform<C> {
    /// Returns one page of the holders of a contract's fee shares, in identity id order, each
    /// with what it holds. The page is empty when the contract declares no fee shares, and the
    /// proved form proves that.
    ///
    /// The contract has to exist: a proof under a contract that is not there would read as one
    /// of a contract without fee shares.
    pub(super) fn query_contract_fee_share_holders_v0(
        &self,
        GetContractFeeShareHoldersRequestV0 {
            contract_id,
            start_after,
            limit,
            prove,
        }: GetContractFeeShareHoldersRequestV0,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetContractFeeShareHoldersResponseV0>, Error> {
        let contract_id =
            check_validation_result_with_data!(identifier_from_request(contract_id, "contract_id"));
        let query = ContractFeeShareHoldersQuery {
            start_after: check_validation_result_with_data!(start_after
                .map(|bytes| identifier_from_request(bytes, "start_after"))
                .transpose()),
            // The page size when the request names none: the largest page, the number the proof
            // verifier assumes as well. A limit no u16 holds is past every bound, and is refused
            // below as the largest u16 is.
            limit: limit.map_or(
                platform_version.drive_abci.query.max_returned_elements,
                |limit| u16::try_from(limit).unwrap_or(u16::MAX),
            ),
        };
        // The bounds of a page are Drive's, which the proof verifier calls too. Refused here as
        // an invalid argument: left to the fetch or the proof below, the same refusal would
        // reach the client as an unknown node failure.
        if let Err(error) = Drive::check_contract_fee_share_holders_query(&query, platform_version)
        {
            return Ok(QueryValidationResult::new_with_error(
                QueryError::InvalidArgument(error.to_string()),
            ));
        }
        check_validation_result_with_data!(
            self.fetch_queried_contract(contract_id, platform_version)?
        );

        // Before protocol version 16 the Drive reads are not active, which every node at this
        // height shares, so they are refused as a query error rather than an internal one.
        let result = if prove {
            let proof = check_validation_result_with_data!(self
                .drive
                .prove_contract_fee_share_holders(contract_id, &query, None, platform_version));
            get_contract_fee_share_holders_response_v0::Result::Proof(
                self.response_proof(
                    platform_state,
                    proof,
                    GroveDBToUse::Current,
                    platform_version,
                )
                .map(|(_, proof)| proof)?,
            )
        } else {
            let holders = check_validation_result_with_data!(self
                .drive
                .fetch_contract_fee_share_holders(contract_id, &query, None, platform_version));
            get_contract_fee_share_holders_response_v0::Result::Holders(
                ContractFeeShareHoldersProto {
                    holders: holders.into_iter().map(holder_to_response).collect(),
                },
            )
        };

        Ok(QueryValidationResult::new_with_data(
            GetContractFeeShareHoldersResponseV0 {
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

fn holder_to_response(holder: ContractFeeShareHolder) -> ContractFeeShareHolderProto {
    ContractFeeShareHolderProto {
        identity_id: holder.identity_id.to_vec(),
        holding: Some(fee_share_holding_to_response(holder.holding)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::contract_moderation_queries::tests::{
        store_contract, store_contract_with_fee_shares, FEE_SHARES_PROTOCOL_VERSION,
    };
    use crate::query::tests::setup_platform;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TempPlatform;
    use dpp::dashcore::Network;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::identifier::Identifier;

    fn request(
        contract_id: Vec<u8>,
        start_after: Option<Vec<u8>>,
        limit: Option<u32>,
        prove: bool,
    ) -> GetContractFeeShareHoldersRequestV0 {
        GetContractFeeShareHoldersRequestV0 {
            contract_id,
            start_after,
            limit,
            prove,
        }
    }

    /// The page the query answers with, unproved and proved, checked to agree. The proof is
    /// verified for the limit the request names, or the largest page when it names none.
    fn answered(
        platform: &TempPlatform<MockCoreRPCLike>,
        state: &PlatformState,
        contract_id: Identifier,
        start_after: Option<Identifier>,
        limit: Option<u32>,
        platform_version: &PlatformVersion,
    ) -> Vec<ContractFeeShareHolder> {
        let query = |prove| {
            let result = platform
                .query_contract_fee_share_holders_v0(
                    request(
                        contract_id.to_vec(),
                        start_after.map(|id| id.to_vec()),
                        limit,
                        prove,
                    ),
                    state,
                    platform_version,
                )
                .expect("expected query to succeed");
            assert!(result.errors.is_empty(), "{:?}", result.errors);
            let response = result.data.expect("expected a response");
            assert!(response.metadata.is_some());
            response.result.expect("expected a result")
        };
        let get_contract_fee_share_holders_response_v0::Result::Holders(unproved) = query(false)
        else {
            panic!("expected the holders");
        };
        let get_contract_fee_share_holders_response_v0::Result::Proof(proof) = query(true) else {
            panic!("expected a proof");
        };
        let (_, proved) = Drive::verify_contract_fee_share_holders(
            &proof.grovedb_proof,
            contract_id,
            &ContractFeeShareHoldersQuery {
                start_after,
                limit: limit.map_or(
                    platform_version.drive_abci.query.max_returned_elements,
                    |limit| limit as u16,
                ),
            },
            platform_version,
        )
        .expect("expected the proof to verify");
        assert_eq!(
            unproved.holders,
            proved
                .iter()
                .copied()
                .map(holder_to_response)
                .collect::<Vec<_>>()
        );
        proved
    }

    #[test]
    fn should_refuse_malformed_requests_and_an_unknown_contract() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        let id = vec![1; 32];
        for prove in [false, true] {
            for (malformed, needle) in [
                (request(vec![0; 8], None, None, prove), "contract_id"),
                (
                    request(id.clone(), Some(vec![0; 8]), None, prove),
                    "start_after",
                ),
                (
                    request(id.clone(), None, Some(0), prove),
                    "between 1 and 100",
                ),
                (
                    request(id.clone(), None, Some(101), prove),
                    "between 1 and 100",
                ),
                (
                    request(id.clone(), None, Some(65_537), prove),
                    "between 1 and 100",
                ),
            ] {
                let result = platform
                    .query_contract_fee_share_holders_v0(malformed, &state, version)
                    .expect("expected query to succeed");
                assert!(
                    matches!(
                        result.errors.as_slice(),
                        [QueryError::InvalidArgument(message)] if message.contains(needle)
                    ),
                    "expected a refusal naming {needle}, got {:?}",
                    result.errors
                );
            }

            let result = platform
                .query_contract_fee_share_holders_v0(
                    request(id.clone(), None, None, prove),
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

    /// The one answer a network gives today: at the latest protocol version no contract that
    /// declares fee shares is admitted.
    #[test]
    fn should_answer_with_an_empty_page_for_a_contract_that_declares_no_fee_shares() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        let contract = store_contract(&platform, true, false, version);
        for (start_after, limit) in [
            (None, None),
            (None, Some(1)),
            (Some(Identifier::from([3; 32])), Some(100)),
        ] {
            let page = answered(
                &platform,
                &state,
                contract.id(),
                start_after,
                limit,
                version,
            );
            assert!(page.is_empty(), "{page:?}");
        }
    }

    #[test]
    fn should_page_over_every_holder_once() {
        let (platform, state, version) =
            setup_platform(None, Network::Testnet, Some(FEE_SHARES_PROTOCOL_VERSION));
        let holders: Vec<([u8; 32], u32)> =
            (1..=7u8).rev().map(|n| ([n; 32], u32::from(n))).collect();
        let contract = store_contract_with_fee_shares(&platform, &holders, version);

        for limit in [1u32, 3, 7, 8] {
            let mut found = vec![];
            let mut start_after = None;
            loop {
                let page = answered(
                    &platform,
                    &state,
                    contract.id(),
                    start_after,
                    Some(limit),
                    version,
                );
                let was_last = page.len() < limit as usize;
                start_after = page.last().map(|holder| holder.identity_id);
                found.extend(
                    page.into_iter()
                        .map(|holder| (holder.identity_id, holder.holding.shares)),
                );
                if was_last {
                    break;
                }
            }
            let expected: Vec<(Identifier, u32)> = (1..=7u8)
                .map(|n| (Identifier::from([n; 32]), u32::from(n)))
                .collect();
            assert_eq!(found, expected, "pages of {limit}");
        }
        // Without a limit, the largest page.
        assert_eq!(
            answered(&platform, &state, contract.id(), None, None, version).len(),
            7
        );
    }
}
