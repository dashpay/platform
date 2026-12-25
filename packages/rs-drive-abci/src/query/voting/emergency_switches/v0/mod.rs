use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::query::response_metadata::CheckpointUsed;
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_emergency_switches_request::GetEmergencySwitchesRequestV0;
use dapi_grpc::platform::v0::get_emergency_switches_response::get_emergency_switches_response_v0::{
    self, EmergencySwitchStatus as EmergencySwitchStatusProto, EmergencySwitchStatuses,
};
use dapi_grpc::platform::v0::get_emergency_switches_response::GetEmergencySwitchesResponseV0;
use dpp::check_validation_result_with_data;
use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;
use drive::query::emergency_switch_query::EmergencySwitchStatusesDriveQuery;
use drive::util::grove_operations::GroveDBToUse;

impl<C> Platform<C> {
    pub(super) fn query_emergency_switches_v0(
        &self,
        GetEmergencySwitchesRequestV0 { prove }: GetEmergencySwitchesRequestV0,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetEmergencySwitchesResponseV0>, Error> {
        let query = EmergencySwitchStatusesDriveQuery;

        // Before protocol version 16 the Drive reads are not active, which every node at this
        // height shares, so they are refused as a query error rather than an internal one.
        let result = if prove {
            let proof = check_validation_result_with_data!(query.execute_with_proof(
                &self.drive,
                None,
                &mut vec![],
                platform_version,
            ));
            get_emergency_switches_response_v0::Result::Proof(
                self.response_proof(
                    platform_state,
                    proof,
                    GroveDBToUse::Current,
                    platform_version,
                )
                .map(|(_, proof)| proof)?,
            )
        } else {
            let statuses = check_validation_result_with_data!(query.execute_no_proof(
                &self.drive,
                None,
                platform_version,
            ));
            get_emergency_switches_response_v0::Result::Statuses(EmergencySwitchStatuses {
                statuses: statuses
                    .into_iter()
                    .map(|(switch, status)| EmergencySwitchStatusProto {
                        switch_id: switch.id() as u32,
                        flipped_evonodes: status.flipped_evonodes(),
                        total_evonodes: status.total_evonodes(),
                        pause_tiers_fired: status.pause_tiers_fired() as u32,
                        paused_until_ms: status.paused_until_ms(),
                        off_since_ms: status.off_since_ms(),
                    })
                    .collect(),
            })
        };

        Ok(QueryValidationResult::new_with_data(
            GetEmergencySwitchesResponseV0 {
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
    use crate::query::tests::setup_platform;
    use dpp::dashcore::Network;
    use dpp::voting::emergency_switch::{EmergencySwitch, EmergencySwitchStatus};
    use drive::error::drive::DriveError as DriveInternalError;
    use drive::error::Error as DriveError;

    #[test]
    fn should_refuse_the_query_before_protocol_version_16() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, Some(15));
        for prove in [false, true] {
            let result = platform
                .query_emergency_switches_v0(
                    GetEmergencySwitchesRequestV0 { prove },
                    &state,
                    version,
                )
                .expect("expected the query to run");
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [QueryError::Drive(DriveError::Drive(
                        DriveInternalError::VersionNotActive { .. }
                    ))]
                ),
                "prove={prove}: {:?}",
                result.errors
            );
        }
    }

    #[test]
    fn should_list_the_switches_that_have_a_status_and_prove_them() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        let statuses = |platform: &Platform<_>| {
            platform
                .query_emergency_switches_v0(
                    GetEmergencySwitchesRequestV0 { prove: false },
                    &state,
                    version,
                )
                .expect("expected the query to run")
                .into_data()
                .expect("expected the statuses")
                .result
        };
        assert_eq!(
            statuses(&platform),
            Some(get_emergency_switches_response_v0::Result::Statuses(
                EmergencySwitchStatuses { statuses: vec![] }
            ))
        );

        let status = EmergencySwitchStatus::default()
            .advance(2, 4, 1_800_000_000_000, version)
            .expect("advances");
        platform
            .drive
            .store_emergency_switch_status(
                EmergencySwitch::PlatformAddressSpends,
                &status,
                None,
                version,
            )
            .expect("expected to store the status");
        assert_eq!(
            statuses(&platform),
            Some(get_emergency_switches_response_v0::Result::Statuses(
                EmergencySwitchStatuses {
                    statuses: vec![EmergencySwitchStatusProto {
                        switch_id: 1,
                        flipped_evonodes: 2,
                        total_evonodes: 4,
                        pause_tiers_fired: 2,
                        paused_until_ms: Some(1_800_000_000_000 + 6 * 60 * 60 * 1000),
                        off_since_ms: None,
                    }]
                }
            ))
        );

        let proved = platform
            .query_emergency_switches_v0(
                GetEmergencySwitchesRequestV0 { prove: true },
                &state,
                version,
            )
            .expect("expected the query to run")
            .into_data()
            .expect("expected a proof")
            .result;
        let Some(get_emergency_switches_response_v0::Result::Proof(proof)) = proved else {
            panic!("expected a proof");
        };
        let (_, verified) = EmergencySwitchStatusesDriveQuery
            .verify_emergency_switch_statuses_proof(&proof.grovedb_proof, version)
            .expect("expected the proof to verify");
        assert_eq!(
            verified,
            [(EmergencySwitch::PlatformAddressSpends, status)].into()
        );
    }
}
