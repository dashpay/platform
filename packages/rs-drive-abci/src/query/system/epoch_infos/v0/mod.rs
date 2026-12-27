use crate::error::query::QueryError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_epochs_info_request::GetEpochsInfoRequestV0;
use dapi_grpc::platform::v0::get_epochs_info_response::get_epochs_info_response_v0::EpochInfos;
use dapi_grpc::platform::v0::get_epochs_info_response::{
    get_epochs_info_response_v0, GetEpochsInfoResponseV0,
};
use dpp::block::extended_epoch_info::v0::ExtendedEpochInfoV0Getters;
use dpp::check_validation_result_with_data;

use crate::platform_types::platform_state::PlatformState;
use crate::query::response_metadata::CheckpointUsed;
use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;
use drive::util::grove_operations::GroveDBToUse;

impl<C> Platform<C> {
    pub(super) fn query_epoch_infos_v0(
        &self,
        GetEpochsInfoRequestV0 {
            start_epoch,
            count,
            ascending,
            prove,
        }: GetEpochsInfoRequestV0,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetEpochsInfoResponseV0>, Error> {
        let start_epoch = start_epoch.unwrap_or_else(|| {
            if ascending {
                0
            } else {
                platform_state.last_committed_block_epoch_ref().index as u32
            }
        });

        if start_epoch >= u16::MAX as u32 {
            return Ok(QueryValidationResult::new_with_error(
                QueryError::InvalidArgument(format!(
                    "start epoch too high, received {}",
                    start_epoch
                )),
            ));
        }

        // GroveDB refuses to prove a query with a limit of 0. Without a proof it is served.
        if count == 0 && prove {
            return Ok(QueryValidationResult::new_with_error(
                QueryError::InvalidArgument(
                    "count must be at least 1 when requesting a proof".to_string(),
                ),
            ));
        }

        if start_epoch.saturating_add(count) >= u16::MAX as u32 {
            return Ok(QueryValidationResult::new_with_error(
                QueryError::InvalidArgument(format!("count too high, received {}", count)),
            ));
        }

        let response = if prove {
            let proof = check_validation_result_with_data!(self.drive.prove_epochs_infos(
                start_epoch as u16,
                count as u16,
                ascending,
                None,
                platform_version
            ));

            GetEpochsInfoResponseV0 {
                result: Some(get_epochs_info_response_v0::Result::Proof(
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
            let result = check_validation_result_with_data!(self.drive.get_epochs_infos(
                start_epoch as u16,
                count as u16,
                ascending,
                None,
                platform_version
            ));

            let epoch_infos = result
                .into_iter()
                .map(|epoch_info| get_epochs_info_response_v0::EpochInfo {
                    number: epoch_info.index() as u32,
                    first_block_height: epoch_info.first_block_height(),
                    first_core_block_height: epoch_info.first_core_block_height(),
                    start_time: epoch_info.first_block_time(),
                    fee_multiplier: epoch_info.fee_multiplier_permille() as f64 / 1000.0,
                    protocol_version: epoch_info.protocol_version(),
                })
                .collect();

            GetEpochsInfoResponseV0 {
                result: Some(get_epochs_info_response_v0::Result::Epochs(EpochInfos {
                    epoch_infos,
                })),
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
    use dpp::dashcore::Network;

    #[test]
    fn test_query_empty_epoch_infos() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let request = GetEpochsInfoRequestV0 {
            start_epoch: None, // 0
            count: 5,
            ascending: true,
            prove: false,
        };

        let result = platform
            .query_epoch_infos_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(matches!(
            result.data,
            Some(GetEpochsInfoResponseV0 {
                result: Some(get_epochs_info_response_v0::Result::Epochs(EpochInfos { epoch_infos })),
                metadata: Some(_),
            }) if epoch_infos.is_empty()
        ));
    }

    #[test]
    fn test_query_empty_epoch_infos_descending() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let request = GetEpochsInfoRequestV0 {
            start_epoch: None, // 0
            count: 5,
            ascending: false,
            prove: false,
        };

        let validation_result = platform
            .query_epoch_infos_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(matches!(
            validation_result.data,
            Some(GetEpochsInfoResponseV0 {
                result: Some(get_epochs_info_response_v0::Result::Epochs(EpochInfos { epoch_infos })),
                metadata: Some(_),
            }) if epoch_infos.is_empty()
        ));
    }

    #[test]
    fn test_query_epoch_infos_start_epoch_too_high() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let request = GetEpochsInfoRequestV0 {
            start_epoch: Some(u16::MAX as u32),
            count: 1,
            ascending: true,
            prove: false,
        };

        let result = platform
            .query_epoch_infos_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(matches!(
            result.errors.as_slice(),
            [QueryError::InvalidArgument(msg)] if msg.contains("start epoch too high")
        ));
    }

    #[test]
    fn test_query_epoch_infos_count_too_high() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        // start 10, plus count u32::MAX-10 overflows u16::MAX cleanly via start+count check.
        let request = GetEpochsInfoRequestV0 {
            start_epoch: Some(10),
            count: u16::MAX as u32,
            ascending: true,
            prove: false,
        };

        let result = platform
            .query_epoch_infos_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(matches!(
            result.errors.as_slice(),
            [QueryError::InvalidArgument(msg)] if msg.contains("count too high")
        ));
    }

    #[test]
    fn test_query_empty_epoch_infos_proof() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let request = GetEpochsInfoRequestV0 {
            start_epoch: None,
            count: 3,
            ascending: true,
            prove: true,
        };

        let result = platform
            .query_epoch_infos_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(matches!(
            result.data,
            Some(GetEpochsInfoResponseV0 {
                result: Some(get_epochs_info_response_v0::Result::Proof(_)),
                metadata: Some(_),
            })
        ));
    }

    /// GroveDB refuses to prove a query with a limit of 0, so a proof of 0 epochs is refused as
    /// the request's fault. Without a proof the answer is just empty.
    #[test]
    fn should_refuse_a_proof_of_zero_epochs_as_invalid_argument() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        let request = |prove| GetEpochsInfoRequestV0 {
            start_epoch: None,
            count: 0,
            ascending: true,
            prove,
        };

        let unproved = platform
            .query_epoch_infos_v0(request(false), &state, version)
            .expect("expected query to succeed");
        assert!(unproved.is_valid(), "{:?}", unproved.errors);

        assert_invalid_argument_status(platform.query_epoch_infos_v0(
            request(true),
            &state,
            version,
        ));
    }

    /// `start_epoch + count` past `u32::MAX` is refused as too high instead of overflowing.
    #[test]
    fn should_refuse_a_count_that_overflows_the_end_epoch_as_invalid_argument() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let request = GetEpochsInfoRequestV0 {
            start_epoch: Some(10),
            count: u32::MAX,
            ascending: true,
            prove: false,
        };

        let status =
            assert_invalid_argument_status(platform.query_epoch_infos_v0(request, &state, version));
        assert!(
            status.message().contains("count too high"),
            "{}",
            status.message()
        );
    }
}
