use crate::error::query::QueryError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::query::response_metadata::CheckpointUsed;
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_emergency_switch_flips_request::GetEmergencySwitchFlipsRequestV0;
use dapi_grpc::platform::v0::get_emergency_switch_flips_response::get_emergency_switch_flips_response_v0::{
    self, EmergencySwitchFlip as EmergencySwitchFlipProto, EmergencySwitchFlips,
};
use dapi_grpc::platform::v0::get_emergency_switch_flips_response::GetEmergencySwitchFlipsResponseV0;
use dpp::check_validation_result_with_data;
use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::EmergencySwitch;
use drive::query::emergency_switch_query::EmergencySwitchFlipsDriveQuery;
use drive::util::grove_operations::GroveDBToUse;

impl<C> Platform<C> {
    pub(super) fn query_emergency_switch_flips_v0(
        &self,
        GetEmergencySwitchFlipsRequestV0 {
            switch_id,
            start_at_pro_tx_hash,
            start_at_included,
            limit,
            prove,
        }: GetEmergencySwitchFlipsRequestV0,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetEmergencySwitchFlipsResponseV0>, Error> {
        let config = &self.config.drive;
        // A switch the node's protocol version does not have has no flips to list: asking for
        // it is a mistake in the request, whether or not this software knows the switch from a
        // later version.
        let switches = EmergencySwitch::existing(platform_version)?;
        let switch = check_validation_result_with_data!(u16::try_from(switch_id)
            .ok()
            .and_then(|switch_id| EmergencySwitch::from_storage_key(&switch_id.to_be_bytes()))
            .filter(|switch| switches.contains(switch))
            .ok_or_else(|| QueryError::InvalidArgument(format!(
                "switch_id {switch_id} is not an emergency switch at protocol version {}",
                platform_version.protocol_version
            ))));
        let start_at = check_validation_result_with_data!(start_at_pro_tx_hash
            .map(|pro_tx_hash| {
                <[u8; 32]>::try_from(pro_tx_hash)
                    .map(|pro_tx_hash| (pro_tx_hash, start_at_included))
                    .map_err(|_| {
                        QueryError::InvalidArgument(
                            "start_at_pro_tx_hash must be 32 bytes long".to_string(),
                        )
                    })
            })
            .transpose());
        let limit = check_validation_result_with_data!(limit.map_or(
            Ok(config.default_query_limit),
            |limit| {
                let limit = u16::try_from(limit)
                    .map_err(|_| QueryError::InvalidArgument("limit out of bounds".to_string()))?;
                if limit == 0 || limit > config.default_query_limit {
                    Err(QueryError::InvalidArgument(format!(
                        "limit {} out of bounds of [1, {}]",
                        limit, config.default_query_limit
                    )))
                } else {
                    Ok(limit)
                }
            }
        ));
        let query = EmergencySwitchFlipsDriveQuery {
            switch,
            start_at,
            limit: Some(limit),
        };

        // Before protocol version 16 the Drive reads are not active, which every node at this
        // height shares, so they are refused as a query error rather than an internal one.
        let result = if prove {
            let proof = check_validation_result_with_data!(query.execute_with_proof(
                &self.drive,
                None,
                &mut vec![],
                platform_version,
            ));
            get_emergency_switch_flips_response_v0::Result::Proof(
                self.response_proof(
                    platform_state,
                    proof,
                    GroveDBToUse::Current,
                    platform_version,
                )
                .map(|(_, proof)| proof)?,
            )
        } else {
            let flips = check_validation_result_with_data!(query.execute_no_proof(
                &self.drive,
                None,
                platform_version,
            ));
            get_emergency_switch_flips_response_v0::Result::Flips(EmergencySwitchFlips {
                flips: flips
                    .into_iter()
                    .map(|(pro_tx_hash, flip)| EmergencySwitchFlipProto {
                        pro_tx_hash: pro_tx_hash.to_vec(),
                        flipped: flip.flipped(),
                        changes: flip.changes() as u32,
                    })
                    .collect(),
            })
        };

        Ok(QueryValidationResult::new_with_data(
            GetEmergencySwitchFlipsResponseV0 {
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
    use crate::query::tests::setup_platform;
    use dpp::block::block_info::BlockInfo;
    use dpp::dashcore::Network;
    use dpp::voting::emergency_switch::EmergencySwitchFlip;
    use drive::drive::votes::resolved::votes::resolved_emergency_switch_vote::ResolvedEmergencySwitchVote;

    fn request(switch_id: u32, prove: bool) -> GetEmergencySwitchFlipsRequestV0 {
        GetEmergencySwitchFlipsRequestV0 {
            switch_id,
            start_at_pro_tx_hash: None,
            start_at_included: false,
            limit: None,
            prove,
        }
    }

    #[test]
    fn should_refuse_a_switch_that_does_not_exist_a_short_hash_and_a_limit_out_of_bounds() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        let over_the_limit = platform.config.drive.default_query_limit as u32 + 1;
        for (request, field) in [
            (request(9_999, false), "switch_id"),
            (request(70_000, false), "switch_id"),
            (
                GetEmergencySwitchFlipsRequestV0 {
                    start_at_pro_tx_hash: Some(vec![1; 8]),
                    ..request(0, false)
                },
                "start_at_pro_tx_hash",
            ),
            (
                GetEmergencySwitchFlipsRequestV0 {
                    limit: Some(0),
                    ..request(0, false)
                },
                "limit",
            ),
            (
                GetEmergencySwitchFlipsRequestV0 {
                    limit: Some(over_the_limit),
                    ..request(0, false)
                },
                "limit",
            ),
        ] {
            let result = platform
                .query_emergency_switch_flips_v0(request, &state, version)
                .expect("expected the query to run");
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [QueryError::InvalidArgument(message)] if message.contains(field)
                ),
                "{field}: {:?}",
                result.errors
            );
        }
    }

    /// This software knows the switch, but protocol version 15 has none: a switch is asked
    /// for by what the node's protocol version has, not by what its software knows.
    #[test]
    fn should_refuse_a_switch_the_protocol_version_does_not_have() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, Some(15));
        for prove in [false, true] {
            let result = platform
                .query_emergency_switch_flips_v0(request(0, prove), &state, version)
                .expect("expected the query to run");
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [QueryError::InvalidArgument(message)] if message.contains("switch_id")
                ),
                "prove={prove}: {:?}",
                result.errors
            );
        }
    }

    #[test]
    fn should_list_and_prove_the_flips_of_the_asked_switch() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        for (pro_tx_hash, switch) in [
            ([2u8; 32], EmergencySwitch::StopTransfersToCore),
            ([1u8; 32], EmergencySwitch::StopTransfersToCore),
            ([3u8; 32], EmergencySwitch::PlatformAddressSpends),
        ] {
            platform
                .drive
                .register_emergency_switch_flip(
                    pro_tx_hash,
                    ResolvedEmergencySwitchVote {
                        switch,
                        flipped: true,
                        previous_changes: 0,
                    },
                    &BlockInfo::default(),
                    None,
                    version,
                )
                .expect("expected to register the flip");
        }
        let response = platform
            .query_emergency_switch_flips_v0(request(0, false), &state, version)
            .expect("expected the query to run")
            .into_data()
            .expect("expected the flips");
        assert_eq!(
            response.result,
            Some(get_emergency_switch_flips_response_v0::Result::Flips(
                EmergencySwitchFlips {
                    flips: vec![
                        EmergencySwitchFlipProto {
                            pro_tx_hash: vec![1; 32],
                            flipped: true,
                            changes: 1,
                        },
                        EmergencySwitchFlipProto {
                            pro_tx_hash: vec![2; 32],
                            flipped: true,
                            changes: 1,
                        },
                    ]
                }
            ))
        );

        // The second page, proved, verifies with the query the client builds from its request.
        let page = GetEmergencySwitchFlipsRequestV0 {
            start_at_pro_tx_hash: Some(vec![1; 32]),
            start_at_included: false,
            limit: Some(1),
            ..request(0, true)
        };
        let proved = platform
            .query_emergency_switch_flips_v0(page, &state, version)
            .expect("expected the query to run")
            .into_data()
            .expect("expected a proof")
            .result;
        let Some(get_emergency_switch_flips_response_v0::Result::Proof(proof)) = proved else {
            panic!("expected a proof");
        };
        let (_, verified) = EmergencySwitchFlipsDriveQuery {
            switch: EmergencySwitch::StopTransfersToCore,
            start_at: Some(([1; 32], false)),
            limit: Some(1),
        }
        .verify_emergency_switch_flips_proof(&proof.grovedb_proof, version)
        .expect("expected the proof to verify");
        assert_eq!(
            verified,
            vec![([2u8; 32], EmergencySwitchFlip::new(true, 1))]
        );
    }
}
