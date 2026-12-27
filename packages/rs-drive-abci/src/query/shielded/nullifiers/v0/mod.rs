use crate::error::query::QueryError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::query::response_metadata::CheckpointUsed;
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_shielded_nullifiers_request::GetShieldedNullifiersRequestV0;
use dapi_grpc::platform::v0::get_shielded_nullifiers_response::get_shielded_nullifiers_response_v0::{
    NullifierStatus, NullifierStatuses,
};
use dapi_grpc::platform::v0::get_shielded_nullifiers_response::{
    get_shielded_nullifiers_response_v0, GetShieldedNullifiersResponseV0,
};
use dpp::check_validation_result_with_data;
use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;
use crate::query::shielded::ShieldedPoolSelector;
use drive::error::query::QuerySyntaxError;
use drive::util::grove_operations::GroveDBToUse;

impl<C> Platform<C> {
    pub(super) fn query_shielded_nullifiers_v0(
        &self,
        GetShieldedNullifiersRequestV0 {
            nullifiers,
            prove,
            token_id,
        }: GetShieldedNullifiersRequestV0,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetShieldedNullifiersResponseV0>, Error> {
        // Protocol versions 1 through 13 select this generation as well, and the selector
        // leaves a request any of them can make untouched: `token_id` is absent there,
        // `from_request` maps that to the credit pool without consulting the version, the credit
        // pool's path is the same one this handler used to build inline, and
        // `validate_pool_exists` is a no-op for it. The query, the proof and the response
        // therefore all stay as they were. A `token_id` is refused outright below the version
        // that admits token pools.
        // Resolving the pool ahead of the checks below cannot reorder errors for such a
        // request either, because the credit arm of `from_request` cannot fail.
        let pool = match ShieldedPoolSelector::from_request(token_id, platform_version) {
            Ok(pool) => pool,
            Err(error) => return Ok(QueryValidationResult::new_with_error(error)),
        };
        let max_elements = platform_version.drive_abci.query.max_returned_elements as usize;
        if nullifiers.len() > max_elements {
            return Ok(QueryValidationResult::new_with_error(QueryError::Query(
                QuerySyntaxError::InvalidLimit(format!(
                    "trying to check {} nullifiers, maximum is {}",
                    nullifiers.len(),
                    max_elements
                )),
            )));
        }

        if nullifiers.is_empty() {
            return Ok(QueryValidationResult::new_with_error(
                QueryError::InvalidArgument("nullifiers list must not be empty".to_string()),
            ));
        }

        let nullifiers = check_validation_result_with_data!(nullifiers
            .iter()
            .enumerate()
            .map(|(i, nullifier)| {
                <[u8; 32]>::try_from(nullifier.as_slice()).map_err(|_| {
                    QueryError::InvalidArgument(format!(
                        "nullifier at index {} has invalid length: expected 32 bytes, got {}",
                        i,
                        nullifier.len()
                    ))
                })
            })
            .collect::<Result<Vec<_>, _>>());

        let response = if prove {
            // This generation used to leave the limit out, which no answer shows: the limit is
            // the number of nullifiers asked, and GroveDB spends it on results, so a proof ends
            // before it does or on the last nullifier. `should_prove_nullifiers_as_without_a_limit`
            // compares the bytes at every protocol version.
            let proof =
                check_validation_result_with_data!(self.drive.prove_shielded_pool_nullifiers(
                    pool.nullifiers_path_vec(),
                    &nullifiers,
                    platform_version,
                ));

            let (grovedb_used, proof) = self.response_proof(
                platform_state,
                proof,
                GroveDBToUse::Current,
                platform_version,
            )?;

            GetShieldedNullifiersResponseV0 {
                result: Some(get_shielded_nullifiers_response_v0::Result::Proof(proof)),
                metadata: Some(self.response_metadata(
                    platform_state,
                    grovedb_used,
                    platform_version,
                )?),
            }
        } else {
            check_validation_result_with_data!(
                pool.validate_pool_exists(&self.drive, platform_version)?
            );

            let entries: Vec<NullifierStatus> = nullifiers
                .into_iter()
                .map(|nullifier| {
                    let is_spent = match pool {
                        ShieldedPoolSelector::Credit => self.drive.has_nullifier(
                            &nullifier,
                            None,
                            &mut vec![],
                            platform_version,
                        )?,
                        ShieldedPoolSelector::Token(token_id) => {
                            self.drive.has_token_pool_nullifier(
                                &token_id,
                                &nullifier,
                                None,
                                &mut vec![],
                                platform_version,
                            )?
                        }
                    };

                    Ok(NullifierStatus {
                        nullifier: nullifier.to_vec(),
                        is_spent,
                    })
                })
                .collect::<Result<Vec<_>, Error>>()?;

            GetShieldedNullifiersResponseV0 {
                result: Some(
                    get_shielded_nullifiers_response_v0::Result::NullifierStatuses(
                        NullifierStatuses { entries },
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
    use crate::query::tests::setup_platform;
    use dpp::dashcore::Network;

    fn nullifier(byte: u8) -> Vec<u8> {
        vec![byte; 32]
    }

    #[test]
    fn empty_nullifier_list_returns_invalid_argument() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let request = GetShieldedNullifiersRequestV0 {
            nullifiers: vec![],
            prove: false,
            token_id: None,
        };

        let result = platform
            .query_shielded_nullifiers_v0(request, &state, version)
            .expect("expected query to succeed with validation errors");

        assert!(matches!(
            result.errors.as_slice(),
            [QueryError::InvalidArgument(msg)] if msg.contains("must not be empty")
        ));
    }

    #[test]
    fn invalid_nullifier_length_returns_invalid_argument() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        // Second nullifier has only 16 bytes, should be rejected by per-item validation.
        let request = GetShieldedNullifiersRequestV0 {
            nullifiers: vec![nullifier(1), vec![0u8; 16]],
            prove: false,
            token_id: None,
        };

        let result = platform
            .query_shielded_nullifiers_v0(request, &state, version)
            .expect("expected query to succeed with validation errors");

        assert!(matches!(
            result.errors.as_slice(),
            [QueryError::InvalidArgument(msg)]
                if msg.contains("index 1") && msg.contains("32 bytes") && msg.contains("16")
        ));
    }

    #[test]
    fn too_many_nullifiers_returns_invalid_limit() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let max = version.drive_abci.query.max_returned_elements as usize;
        let nullifiers = (0..=max).map(|i| nullifier(i as u8)).collect::<Vec<_>>();

        let request = GetShieldedNullifiersRequestV0 {
            nullifiers,
            prove: false,
            token_id: None,
        };

        let result = platform
            .query_shielded_nullifiers_v0(request, &state, version)
            .expect("expected query to succeed with validation errors");

        assert!(matches!(
            result.errors.as_slice(),
            [QueryError::Query(QuerySyntaxError::InvalidLimit(msg))] if msg.contains("maximum is")
        ));
    }

    #[test]
    fn unspent_nullifier_returns_is_spent_false() {
        // With an empty shielded pool (no insertions), every queried nullifier must
        // come back with is_spent = false, and the set of returned statuses must
        // match the input order.
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let queried = vec![nullifier(0xAA), nullifier(0xBB), nullifier(0xCC)];
        let request = GetShieldedNullifiersRequestV0 {
            nullifiers: queried.clone(),
            prove: false,
            token_id: None,
        };

        let result = platform
            .query_shielded_nullifiers_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(result.errors.is_empty(), "expected no validation errors");
        let response = result.data.expect("expected response data");
        assert!(response.metadata.is_some());

        match response.result {
            Some(get_shielded_nullifiers_response_v0::Result::NullifierStatuses(statuses)) => {
                assert_eq!(statuses.entries.len(), queried.len());
                for (entry, expected) in statuses.entries.iter().zip(queried.iter()) {
                    assert_eq!(&entry.nullifier, expected);
                    assert!(
                        !entry.is_spent,
                        "expected nullifier {:?} to not be spent in empty pool",
                        entry.nullifier
                    );
                }
            }
            other => panic!("expected NullifierStatuses, got {:?}", other),
        }
    }

    #[test]
    fn prove_branch_returns_proof_bytes() {
        // With prove=true, the handler should produce a response whose result is the
        // Proof variant and metadata is populated.
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let request = GetShieldedNullifiersRequestV0 {
            nullifiers: vec![nullifier(0x01)],
            prove: true,
            token_id: None,
        };

        let result = platform
            .query_shielded_nullifiers_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(result.errors.is_empty());
        let response = result.data.expect("expected response data");
        match response.result {
            Some(get_shielded_nullifiers_response_v0::Result::Proof(proof)) => {
                assert!(
                    !proof.grovedb_proof.is_empty(),
                    "proof bytes should not be empty"
                );
            }
            other => panic!("expected Proof result, got {:?}", other),
        }
        assert!(response.metadata.is_some(), "expected metadata");
    }
}
