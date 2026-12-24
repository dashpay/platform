use crate::error::query::QueryError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::query::response_metadata::CheckpointUsed;
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_data_contracts_request::GetDataContractsRequestV0;
use dapi_grpc::platform::v0::get_data_contracts_response;
use dapi_grpc::platform::v0::get_data_contracts_response::GetDataContractsResponseV0;
use dapi_grpc::platform::v0::get_data_contracts_response::{
    get_data_contracts_response_v0, DataContractEntry,
};
use dpp::platform_value::Bytes32;
use dpp::serialization::PlatformSerializableWithPlatformVersion;
use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;
use dpp::{check_validation_result_with_data, ProtocolError};
use drive::error::query::QuerySyntaxError;
use drive::util::grove_operations::GroveDBToUse;

impl<C> Platform<C> {
    pub(super) fn query_data_contracts_v0(
        &self,
        GetDataContractsRequestV0 { ids, prove }: GetDataContractsRequestV0,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetDataContractsResponseV0>, Error> {
        if ids.len() > platform_version.drive_abci.query.max_returned_elements as usize {
            return Ok(QueryValidationResult::new_with_error(QueryError::Query(
                QuerySyntaxError::InvalidLimit(format!(
                    "trying to get {} data contracts, maximum is {}",
                    ids.len(),
                    platform_version.drive_abci.query.max_returned_elements
                )),
            )));
        }
        // GroveDB cannot prove an empty query; without a proof the answer is just empty.
        if prove && ids.is_empty() {
            return Ok(QueryValidationResult::new_with_error(
                QueryError::InvalidArgument(
                    "ids must contain at least one identifier when requesting a proof".to_string(),
                ),
            ));
        }
        let contract_ids = check_validation_result_with_data!(ids
            .into_iter()
            .map(|contract_id_vec| {
                Bytes32::from_vec(contract_id_vec)
                    .map(|bytes| bytes.0)
                    .map_err(|_| {
                        QueryError::InvalidArgument(
                            "id must be a valid identifier (32 bytes long)".to_string(),
                        )
                    })
            })
            .collect::<Result<Vec<[u8; 32]>, QueryError>>());

        let response = if prove {
            let proof =
                self.drive
                    .prove_contracts(contract_ids.as_slice(), None, platform_version)?;

            GetDataContractsResponseV0 {
                result: Some(get_data_contracts_response_v0::Result::Proof(
                    self.response_proof(
                        platform_state,
                        proof,
                        GroveDBToUse::Current,
                        platform_version,
                    )
                    .map(|(_, proof)| proof)?,
                )),
                metadata: Some(self.response_metadata(
                    platform_state,
                    CheckpointUsed::Current,
                    platform_version,
                )?),
            }
        } else {
            // Each contract once, and kept in the contract cache: a contract stored as its schemas
            // is parsed, every pattern it holds compiled, each time it is read from state. The
            // response holds one entry for an id however often the request names it
            let mut distinct_contract_ids = contract_ids;
            distinct_contract_ids.sort_unstable();
            distinct_contract_ids.dedup();
            let contracts = self.drive.get_contracts_with_fetch_info(
                distinct_contract_ids.as_slice(),
                true,
                None,
                platform_version,
            )?;

            let contracts = contracts
                .into_iter()
                .map(|(key, maybe_contract)| {
                    Ok::<DataContractEntry, ProtocolError>(DataContractEntry {
                        identifier: key.to_vec(),
                        data_contract: maybe_contract
                            .map(|contract| {
                                contract
                                    .contract
                                    .serialize_to_bytes_with_platform_version(platform_version)
                            })
                            .transpose()?,
                    })
                })
                .collect::<Result<Vec<DataContractEntry>, ProtocolError>>()?;

            GetDataContractsResponseV0 {
                result: Some(get_data_contracts_response_v0::Result::DataContracts(
                    get_data_contracts_response::DataContracts {
                        data_contract_entries: contracts,
                    },
                )),
                metadata: Some(self.response_metadata(
                    platform_state,
                    CheckpointUsed::Current,
                    platform_version,
                )?),
            }
        };

        Ok(QueryValidationResult::new_with_data(response))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::tests::{
        assert_invalid_argument_status, assert_invalid_identifier, setup_platform,
        store_data_contract,
    };
    use dpp::dashcore::Network;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::tests::fixtures::get_data_contract_fixture;
    use std::sync::Arc;

    #[test]
    fn test_invalid_data_contract_id() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let request = GetDataContractsRequestV0 {
            ids: vec![vec![0; 8]],
            prove: false,
        };

        let result = platform
            .query_data_contracts_v0(request, &state, version)
            .expect("expected query to succeed");

        assert_invalid_identifier(result);
    }

    #[test]
    fn test_data_contracts_not_found() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let id = vec![0; 32];
        let request = GetDataContractsRequestV0 {
            ids: vec![id.clone()],
            prove: false,
        };

        let result = platform
            .query_data_contracts_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(matches!(
            result.data,
            Some(GetDataContractsResponseV0 {
                result: Some(get_data_contracts_response_v0::Result::DataContracts(contracts)),
                metadata: Some(_),
            }) if contracts.data_contract_entries.len() == 1 && contracts.data_contract_entries[0].data_contract.is_none()
        ));
    }

    #[test]
    fn test_ids_exceeding_max_limit_is_rejected() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        let max = version.drive_abci.query.max_returned_elements as usize;

        let request = GetDataContractsRequestV0 {
            ids: (0..=max).map(|i| vec![i as u8; 32]).collect(),
            prove: false,
        };

        let result = platform
            .query_data_contracts_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(matches!(
            result.errors.as_slice(),
            [QueryError::Query(
                drive::error::query::QuerySyntaxError::InvalidLimit(_)
            )]
        ));
    }

    #[test]
    fn test_ids_at_max_limit_is_accepted() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        let max = version.drive_abci.query.max_returned_elements as usize;

        let request = GetDataContractsRequestV0 {
            ids: (0..max).map(|i| vec![i as u8; 32]).collect(),
            prove: false,
        };

        let result = platform
            .query_data_contracts_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(
            !result.errors.iter().any(|e| matches!(
                e,
                QueryError::Query(drive::error::query::QuerySyntaxError::InvalidLimit(_))
            )),
            "should not be rejected at exactly the max limit"
        );
    }

    #[test]
    fn test_data_contracts_absence_proof() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let id = vec![0; 32];
        let request = GetDataContractsRequestV0 {
            ids: vec![id.clone()],
            prove: true,
        };

        let result = platform
            .query_data_contracts_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(matches!(
            result.data,
            Some(GetDataContractsResponseV0 {
                result: Some(get_data_contracts_response_v0::Result::Proof(_)),
                metadata: Some(_),
            })
        ));
    }

    /// GroveDB cannot prove an empty query, so asking a proof of an empty list is refused as
    /// the request's fault. Without a proof the answer is just empty.
    #[test]
    fn should_refuse_a_proof_of_an_empty_id_list_as_invalid_argument() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        let request = |prove| GetDataContractsRequestV0 { ids: vec![], prove };

        let unproved = platform
            .query_data_contracts_v0(request(false), &state, version)
            .expect("expected query to succeed");
        assert!(unproved.is_valid(), "{:?}", unproved.errors);

        assert_invalid_argument_status(platform.query_data_contracts_v0(
            request(true),
            &state,
            version,
        ));
    }

    /// A contract stored as its schemas is parsed each time it is read from state, every
    /// pattern it holds compiled, so a request naming one id many times reads it once, and
    /// through the contract cache.
    #[test]
    fn should_read_a_repeated_id_once_through_the_contract_cache() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        let contract =
            get_data_contract_fixture(None, 0, version.protocol_version).data_contract_owned();
        store_data_contract(&platform, &contract, version);
        let id = contract.id().to_buffer();
        // What stored the contract cached it
        let cache = &platform.drive.cache.data_contracts;
        cache.clear();

        let query = || {
            let request = GetDataContractsRequestV0 {
                ids: vec![id.to_vec(); 3],
                prove: false,
            };
            let result = platform
                .query_data_contracts_v0(request, &state, version)
                .expect("expected query to succeed");
            assert!(matches!(
                result.data,
                Some(GetDataContractsResponseV0 {
                    result: Some(get_data_contracts_response_v0::Result::DataContracts(contracts)),
                    metadata: Some(_),
                }) if contracts.data_contract_entries.len() == 1
                    && contracts.data_contract_entries[0].data_contract.is_some()
            ));
            cache.get(id, false).expect("the query caches the contract")
        };

        let read_from_state = query();
        let read_again = query();
        assert!(
            Arc::ptr_eq(&read_from_state, &read_again),
            "the second query is answered with the cached contract"
        );
    }
}
