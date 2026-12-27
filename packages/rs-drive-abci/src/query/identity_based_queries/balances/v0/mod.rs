use crate::error::query::QueryError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::query::response_metadata::CheckpointUsed;
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_identities_balances_request::GetIdentitiesBalancesRequestV0;
use dapi_grpc::platform::v0::get_identities_balances_response::{
    get_identities_balances_response_v0, GetIdentitiesBalancesResponseV0,
};
use dpp::check_validation_result_with_data;
use dpp::identifier::Identifier;
use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;
use drive::error::query::QuerySyntaxError;
use drive::util::grove_operations::GroveDBToUse;

impl<C> Platform<C> {
    pub(super) fn query_identities_balances_v0(
        &self,
        GetIdentitiesBalancesRequestV0 { ids, prove }: GetIdentitiesBalancesRequestV0,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetIdentitiesBalancesResponseV0>, Error> {
        if ids.len() > platform_version.drive_abci.query.max_returned_elements as usize {
            return Ok(QueryValidationResult::new_with_error(QueryError::Query(
                QuerySyntaxError::InvalidLimit(format!(
                    "trying to get {} identities balances, maximum is {}",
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
        let identifiers = check_validation_result_with_data!(ids
            .into_iter()
            .map(|identity_id| {
                let identifier: Identifier = identity_id.try_into().map_err(|_| {
                    QueryError::InvalidArgument(
                        "id must be a valid identifier (32 bytes long)".to_string(),
                    )
                })?;
                Ok(identifier.into_buffer())
            })
            .collect::<Result<Vec<_>, QueryError>>());
        let response = if prove {
            let proof =
                check_validation_result_with_data!(self.drive.prove_many_identity_balances(
                    identifiers.as_slice(),
                    None,
                    &platform_version.drive
                ));

            GetIdentitiesBalancesResponseV0 {
                result: Some(get_identities_balances_response_v0::Result::Proof(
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
            let map = |(key, value): ([u8; 32], Option<u64>)| {
                get_identities_balances_response_v0::IdentityBalance {
                    identity_id: key.to_vec(),
                    balance: value,
                }
            };

            let identities_balances = self
                .drive
                .fetch_optional_identities_balances(&identifiers, None, platform_version)?
                .into_iter()
                .map(map)
                .collect();

            GetIdentitiesBalancesResponseV0 {
                result: Some(
                    get_identities_balances_response_v0::Result::IdentitiesBalances(
                        get_identities_balances_response_v0::IdentitiesBalances {
                            entries: identities_balances,
                        },
                    ),
                ),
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
    use crate::query::tests::{assert_invalid_argument_status, setup_platform};
    use dapi_grpc::platform::v0::get_identities_balances_response::get_identities_balances_response_v0;
    use dpp::dashcore::Network;

    #[test]
    fn test_invalid_identity_id_in_list() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let request = GetIdentitiesBalancesRequestV0 {
            ids: vec![vec![0; 8]], // invalid: 8 bytes instead of 32
            prove: false,
        };

        let result = platform
            .query_identities_balances_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(matches!(
            result.errors.as_slice(),
            [QueryError::InvalidArgument(msg)] if msg.contains("id must be a valid identifier (32 bytes long)")
        ));
    }

    #[test]
    fn test_empty_identifiers_list() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let request = GetIdentitiesBalancesRequestV0 {
            ids: vec![],
            prove: false,
        };

        let result = platform
            .query_identities_balances_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(result.is_valid());

        let response = result.data.expect("expected response data");
        match response.result {
            Some(get_identities_balances_response_v0::Result::IdentitiesBalances(balances)) => {
                assert!(balances.entries.is_empty());
            }
            other => panic!("expected IdentitiesBalances, got {:?}", other),
        }
    }

    /// GroveDB cannot prove an empty query, so asking a proof of an empty list is refused as
    /// the request's fault. Without a proof the answer is just empty.
    #[test]
    fn should_refuse_a_proof_of_an_empty_id_list_as_invalid_argument() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        let request = |prove| GetIdentitiesBalancesRequestV0 { ids: vec![], prove };

        let unproved = platform
            .query_identities_balances_v0(request(false), &state, version)
            .expect("expected query to succeed");
        assert!(unproved.is_valid(), "{:?}", unproved.errors);

        assert_invalid_argument_status(platform.query_identities_balances_v0(
            request(true),
            &state,
            version,
        ));
    }

    #[test]
    fn test_identity_not_found_returns_none_balance() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let id = vec![0; 32];
        let request = GetIdentitiesBalancesRequestV0 {
            ids: vec![id.clone()],
            prove: false,
        };

        let result = platform
            .query_identities_balances_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(result.is_valid());

        let response = result.data.expect("expected response data");
        match response.result {
            Some(get_identities_balances_response_v0::Result::IdentitiesBalances(balances)) => {
                assert_eq!(balances.entries.len(), 1);
                assert_eq!(balances.entries[0].identity_id, id);
                assert_eq!(balances.entries[0].balance, None);
            }
            other => panic!("expected IdentitiesBalances, got {:?}", other),
        }
    }

    #[test]
    fn test_multiple_identities_not_found_returns_none_balances() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let id1 = vec![1; 32];
        let id2 = vec![2; 32];
        let request = GetIdentitiesBalancesRequestV0 {
            ids: vec![id1.clone(), id2.clone()],
            prove: false,
        };

        let result = platform
            .query_identities_balances_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(result.is_valid());

        let response = result.data.expect("expected response data");
        match response.result {
            Some(get_identities_balances_response_v0::Result::IdentitiesBalances(balances)) => {
                assert_eq!(balances.entries.len(), 2);
                for entry in &balances.entries {
                    assert!(entry.identity_id == id1 || entry.identity_id == id2);
                    assert_eq!(entry.balance, None);
                }
            }
            other => panic!("expected IdentitiesBalances, got {:?}", other),
        }
    }

    #[test]
    fn test_identities_balances_absence_proof() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let request = GetIdentitiesBalancesRequestV0 {
            ids: vec![vec![0; 32]],
            prove: true,
        };

        let result = platform
            .query_identities_balances_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(result.is_valid());

        assert!(matches!(
            result.data,
            Some(GetIdentitiesBalancesResponseV0 {
                result: Some(get_identities_balances_response_v0::Result::Proof(_)),
                metadata: Some(_),
            })
        ));
    }

    #[test]
    fn test_second_identifier_invalid_in_list() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let request = GetIdentitiesBalancesRequestV0 {
            ids: vec![vec![0; 32], vec![1; 8]], // first valid, second invalid
            prove: false,
        };

        let result = platform
            .query_identities_balances_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(matches!(
            result.errors.as_slice(),
            [QueryError::InvalidArgument(msg)] if msg.contains("id must be a valid identifier (32 bytes long)")
        ));
    }

    #[test]
    fn test_ids_exceeding_max_limit_is_rejected() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        let max = version.drive_abci.query.max_returned_elements as usize;

        let request = GetIdentitiesBalancesRequestV0 {
            ids: (0..=max).map(|i| vec![i as u8; 32]).collect(),
            prove: false,
        };

        let result = platform
            .query_identities_balances_v0(request, &state, version)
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

        let request = GetIdentitiesBalancesRequestV0 {
            ids: (0..max).map(|i| vec![i as u8; 32]).collect(),
            prove: false,
        };

        let result = platform
            .query_identities_balances_v0(request, &state, version)
            .expect("expected query to succeed");

        // Should not have a limit error -- it should pass validation
        assert!(
            !result.errors.iter().any(|e| matches!(
                e,
                QueryError::Query(drive::error::query::QuerySyntaxError::InvalidLimit(_))
            )),
            "should not be rejected at exactly the max limit"
        );
    }
}
