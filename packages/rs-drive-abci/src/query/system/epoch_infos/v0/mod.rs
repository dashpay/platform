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
    use crate::query::tests::{
        assert_invalid_argument_status, quorum_secret_key, setup_platform, signed_proof,
        NoQuorumKeysContextProvider,
    };
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TempPlatform;
    use dapi_grpc::platform::v0::{
        get_epochs_info_request, get_epochs_info_response, GetEpochsInfoRequest,
        GetEpochsInfoResponse,
    };
    use dpp::block::block_info::BlockInfo;
    use dpp::block::epoch::{Epoch, MAX_EPOCH};
    use dpp::block::extended_block_info::v0::ExtendedBlockInfoV0;
    use dpp::block::extended_epoch_info::ExtendedEpochInfo;
    use dpp::dashcore::Network;
    use dpp::data_contract::{DataContract, TokenConfiguration};
    use dpp::identifier::Identifier;
    use dpp::prelude::CoreBlockHeight;
    use drive::drive::credit_pools::epochs::operations_factory::EpochOperations;
    use drive::drive::Drive;
    use drive::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
    use drive::util::batch::GroveDbOpBatch;
    use drive_proof_verifier::types::ExtendedEpochInfos;
    use drive_proof_verifier::{ContextProvider, ContextProviderError, FromProof};
    use std::sync::Arc;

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

    /// The key [`signed_proof`] is given, for the quorum hash the tests sign with.
    struct QuorumKeyProvider;

    impl ContextProvider for QuorumKeyProvider {
        fn get_data_contract(
            &self,
            id: &Identifier,
            platform_version: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            NoQuorumKeysContextProvider.get_data_contract(id, platform_version)
        }

        fn get_token_configuration(
            &self,
            token_id: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            NoQuorumKeysContextProvider.get_token_configuration(token_id)
        }

        fn get_quorum_public_key(
            &self,
            _quorum_type: u32,
            quorum_hash: [u8; 32],
            _core_chain_locked_height: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            assert_eq!(quorum_hash, QUORUM_HASH);
            Ok(quorum_secret_key().public_key().to_bytes())
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            NoQuorumKeysContextProvider.get_platform_activation_height()
        }
    }

    const QUORUM_HASH: [u8; 32] = [5; 32];

    /// A node at the latest protocol version whose last committed block is in epoch `current`,
    /// with every epoch up to it started.
    fn platform_in_epoch(
        current: u16,
    ) -> (
        TempPlatform<MockCoreRPCLike>,
        PlatformState,
        &'static PlatformVersion,
    ) {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        let mut batch = GroveDbOpBatch::new();
        for index in 0..=current {
            Epoch::new(index).unwrap().add_init_current_operations(
                1000,
                u64::from(index) + 1,
                50,
                1234,
                version.protocol_version,
                &mut batch,
            );
        }
        platform
            .drive
            .grove_apply_batch(batch, false, None, &version.drive)
            .unwrap();
        let mut state = state.as_ref().clone();
        state.set_last_committed_block_info(Some(
            ExtendedBlockInfoV0 {
                basic_info: BlockInfo {
                    height: 10,
                    epoch: Epoch::new(current).unwrap(),
                    ..Default::default()
                },
                app_hash: [0; 32],
                quorum_hash: QUORUM_HASH,
                block_id_hash: [0; 32],
                proposer_pro_tx_hash: [0; 32],
                signature: [0; 96],
                round: 0,
            }
            .into(),
        ));
        (platform, state, version)
    }

    fn root(platform: &Platform<MockCoreRPCLike>) -> [u8; 32] {
        platform
            .drive
            .grove
            .root_hash(None, &PlatformVersion::latest().drive.grove_version)
            .unwrap()
            .unwrap()
    }

    /// An explorer asks for the newest epoch without naming it. A released client that knows
    /// the current epoch verifies the answer with the rules of the version before.
    #[test]
    fn should_prove_the_newest_epoch_to_a_client_of_the_previous_version() {
        let previous = PlatformVersion::get(15).unwrap();
        for current in 0..=3 {
            let (platform, state, version) = platform_in_epoch(current);
            let response = platform
                .query_epoch_infos_v0(
                    GetEpochsInfoRequestV0 {
                        start_epoch: None,
                        count: 1,
                        ascending: false,
                        prove: true,
                    },
                    &state,
                    version,
                )
                .expect("expected query to succeed")
                .into_data()
                .expect("expected data");
            assert_eq!(
                response.metadata.as_ref().map(|metadata| metadata.epoch),
                Some(u32::from(current))
            );
            let Some(get_epochs_info_response_v0::Result::Proof(proof)) = response.result else {
                panic!("expected a proof");
            };

            for verifier in [previous, version] {
                let (verified_root, infos) = Drive::verify_epoch_infos(
                    &proof.grovedb_proof,
                    current,
                    None,
                    1,
                    false,
                    verifier,
                )
                .unwrap_or_else(|error| {
                    panic!(
                        "epoch {current}, verified at {}: {error}",
                        verifier.protocol_version
                    )
                });
                assert_eq!(verified_root, root(&platform));
                assert_eq!(
                    infos.iter().map(|info| info.index()).collect::<Vec<_>>(),
                    [current]
                );
            }
        }
    }

    /// The SDK verifier refuses a descending request that names no start, so an SDK names it.
    #[test]
    fn should_prove_the_newest_epoch_to_an_sdk_that_names_it() {
        let previous = PlatformVersion::get(15).unwrap();
        for current in 0..=3 {
            let (platform, state, version) = platform_in_epoch(current);
            let request = GetEpochsInfoRequestV0 {
                start_epoch: Some(u32::from(current)),
                count: 1,
                ascending: false,
                prove: true,
            };
            let mut response = platform
                .query_epoch_infos_v0(request.clone(), &state, version)
                .expect("expected query to succeed")
                .into_data()
                .expect("expected data");
            let Some(get_epochs_info_response_v0::Result::Proof(proof)) = response.result.take()
            else {
                panic!("expected a proof");
            };
            response.result = Some(get_epochs_info_response_v0::Result::Proof(signed_proof(
                proof.grovedb_proof,
                &root(&platform),
                response.metadata.as_ref().unwrap(),
                &quorum_secret_key(),
                QUORUM_HASH,
            )));

            for verifier in [previous, version] {
                let (infos, _, _) =
                    <ExtendedEpochInfos as FromProof<GetEpochsInfoRequest>>::maybe_from_proof_with_metadata(
                        GetEpochsInfoRequest {
                            version: Some(get_epochs_info_request::Version::V0(request.clone())),
                        },
                        GetEpochsInfoResponse {
                            version: Some(get_epochs_info_response::Version::V0(response.clone())),
                        },
                        Network::Testnet,
                        verifier,
                        &QuorumKeyProvider,
                    )
                    .unwrap_or_else(|error| {
                        panic!(
                            "epoch {current}, verified at {}: {error}",
                            verifier.protocol_version
                        )
                    });
                let infos: Vec<ExtendedEpochInfo> =
                    infos.unwrap().into_values().flatten().collect();
                assert_eq!(
                    infos.iter().map(|info| info.index()).collect::<Vec<_>>(),
                    [current]
                );
            }
        }
    }

    /// A descending request lists the newest epoch first, in the node's unproved answer and in
    /// what the SDK verifier returns for the proof.
    #[test]
    fn should_list_a_descending_request_newest_first_with_and_without_a_proof() {
        let (platform, state, version) = platform_in_epoch(3);
        for (start_epoch, count, ascending, expected) in [
            (3, 3, false, [3u8, 2, 1]),
            (2, 3, false, [2, 1, 0]),
            (1, 3, true, [1, 2, 3]),
        ] {
            let request = |prove| GetEpochsInfoRequestV0 {
                start_epoch: Some(start_epoch),
                count,
                ascending,
                prove,
            };
            let answer = |prove| {
                platform
                    .query_epoch_infos_v0(request(prove), &state, version)
                    .expect("expected query to succeed")
                    .into_data()
                    .expect("expected data")
            };

            let Some(get_epochs_info_response_v0::Result::Epochs(epochs)) = answer(false).result
            else {
                panic!("expected epochs");
            };
            assert_eq!(
                epochs
                    .epoch_infos
                    .iter()
                    .map(|info| info.number)
                    .collect::<Vec<_>>(),
                expected.map(u32::from)
            );

            let mut response = answer(true);
            let Some(get_epochs_info_response_v0::Result::Proof(proof)) = response.result.take()
            else {
                panic!("expected a proof");
            };
            response.result = Some(get_epochs_info_response_v0::Result::Proof(signed_proof(
                proof.grovedb_proof,
                &root(&platform),
                response.metadata.as_ref().unwrap(),
                &quorum_secret_key(),
                QUORUM_HASH,
            )));
            let (infos, _, _) =
                <ExtendedEpochInfos as FromProof<GetEpochsInfoRequest>>::maybe_from_proof_with_metadata(
                    GetEpochsInfoRequest {
                        version: Some(get_epochs_info_request::Version::V0(request(true))),
                    },
                    GetEpochsInfoResponse {
                        version: Some(get_epochs_info_response::Version::V0(response)),
                    },
                    Network::Testnet,
                    version,
                    &QuorumKeyProvider,
                )
                .expect("expected the proof to verify");
            assert_eq!(
                infos.unwrap().into_keys().collect::<Vec<_>>(),
                expected.map(u16::from)
            );
        }
    }

    /// The SDK clamps an epoch hint to the highest epoch, and asks for three epochs from there
    /// because the next key would begin a new leading byte. The query is served, and proves
    /// that nothing started.
    #[test]
    fn should_prove_no_started_epoch_from_the_highest_one() {
        let (platform, state, version) = platform_in_epoch(1);
        let response = platform
            .query_epoch_infos_v0(
                GetEpochsInfoRequestV0 {
                    start_epoch: Some(u32::from(MAX_EPOCH)),
                    count: 3,
                    ascending: true,
                    prove: true,
                },
                &state,
                version,
            )
            .expect("expected query to succeed")
            .into_data()
            .expect("expected data");
        let Some(get_epochs_info_response_v0::Result::Proof(proof)) = response.result else {
            panic!("expected a proof");
        };
        let (verified_root, infos) =
            Drive::verify_epoch_infos(&proof.grovedb_proof, 1, Some(MAX_EPOCH), 3, true, version)
                .expect("expected the proof to verify");
        assert_eq!(verified_root, root(&platform));
        assert!(infos.is_empty());
    }
}
