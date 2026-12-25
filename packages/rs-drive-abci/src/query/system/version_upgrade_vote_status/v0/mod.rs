use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::query::QueryValidationResult;
use dpp::check_validation_result_with_data;

use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;
use dapi_grpc::platform::v0::get_protocol_version_upgrade_vote_status_request::GetProtocolVersionUpgradeVoteStatusRequestV0;
use dapi_grpc::platform::v0::get_protocol_version_upgrade_vote_status_response::get_protocol_version_upgrade_vote_status_response_v0::{VersionSignal, VersionSignals};
use dapi_grpc::platform::v0::get_protocol_version_upgrade_vote_status_response::{get_protocol_version_upgrade_vote_status_response_v0, GetProtocolVersionUpgradeVoteStatusResponseV0};
use drive::util::grove_operations::GroveDBToUse;
use crate::query::response_metadata::CheckpointUsed;
use crate::error::query::QueryError;
use crate::platform_types::platform_state::PlatformState;

impl<C> Platform<C> {
    pub(super) fn query_version_upgrade_vote_status_v0(
        &self,
        GetProtocolVersionUpgradeVoteStatusRequestV0 {
            start_pro_tx_hash,
            count,
            prove,
        }: GetProtocolVersionUpgradeVoteStatusRequestV0,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetProtocolVersionUpgradeVoteStatusResponseV0>, Error> {
        let start_pro_tx_hash: Option<[u8; 32]> = if start_pro_tx_hash.is_empty() {
            None
        } else {
            match start_pro_tx_hash.try_into() {
                Ok(bytes) => Some(bytes),
                Err(e) => {
                    return Ok(QueryValidationResult::new_with_error(
                        QueryError::InvalidArgument(format!(
                            "start_pro_tx_hash not 32 bytes long, received {}",
                            hex::encode(e)
                        )),
                    ))
                }
            }
        };

        if count == 0 {
            return Ok(QueryValidationResult::new_with_error(
                QueryError::InvalidArgument("count must be at least 1".to_string()),
            ));
        }

        if count >= u16::MAX as u32 {
            return Ok(QueryValidationResult::new_with_error(
                QueryError::InvalidArgument(format!("count too high, received {}", count)),
            ));
        }

        let response = if prove {
            let proof = check_validation_result_with_data!(self
                .drive
                .fetch_proved_validator_version_votes(
                    start_pro_tx_hash,
                    count as u16,
                    None,
                    &platform_version.drive
                ));

            GetProtocolVersionUpgradeVoteStatusResponseV0 {
                result: Some(
                    get_protocol_version_upgrade_vote_status_response_v0::Result::Proof(
                        self.response_proof(
                            platform_state,
                            proof,
                            GroveDBToUse::Current,
                            platform_version,
                        )
                        .map(|(_, proof)| proof)?,
                    ),
                ),
                metadata: Some(self.response_metadata(
                    platform_state,
                    CheckpointUsed::Current,
                    platform_version,
                )?),
            }
        } else {
            let result =
                check_validation_result_with_data!(self.drive.fetch_validator_version_votes(
                    start_pro_tx_hash,
                    count as u16,
                    None,
                    &platform_version.drive
                ));
            let versions = result
                .into_iter()
                .map(|(pro_tx_hash, version)| VersionSignal {
                    pro_tx_hash: pro_tx_hash.to_vec(),
                    version,
                })
                .collect();

            GetProtocolVersionUpgradeVoteStatusResponseV0 {
                result: Some(
                    get_protocol_version_upgrade_vote_status_response_v0::Result::Versions(
                        VersionSignals {
                            version_signals: versions,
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
    use dpp::dashcore::Network;
    use drive::drive::protocol_upgrade::{
        desired_version_for_validators_path, desired_version_for_validators_path_vec,
        versions_counter_path,
    };
    use drive::drive::Drive;
    use drive::grovedb::{Element, GroveDb, QueryItem, SizedQuery};
    use drive::query::{PathQuery, Query};
    use drive::util::grove_operations::BatchInsertApplyType;
    use drive::util::object_size_info::PathKeyElementInfo;
    use integer_encoding::VarInt;
    use platform_version::version::INITIAL_PROTOCOL_VERSION;
    use rand::rngs::StdRng;
    use rand::{Rng, SeedableRng};

    #[test]
    fn test_query_empty_upgrade_vote_status() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let mut rand = StdRng::seed_from_u64(10);

        let validator_pro_tx_hash: [u8; 32] = rand.gen();

        let request = GetProtocolVersionUpgradeVoteStatusRequestV0 {
            start_pro_tx_hash: validator_pro_tx_hash.to_vec(),
            count: 5,
            prove: false,
        };

        let validation_result = platform
            .query_version_upgrade_vote_status_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(matches!(validation_result.data, Some(
            GetProtocolVersionUpgradeVoteStatusResponseV0 {
                result: Some(get_protocol_version_upgrade_vote_status_response_v0::Result::Versions(VersionSignals { version_signals })) ,
                metadata: Some(_),
            }
        ) if version_signals.is_empty()));
    }

    #[test]
    fn test_query_upgrade_vote_status() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let mut rand = StdRng::seed_from_u64(10);

        let validator_pro_tx_hash: [u8; 32] = rand.gen();

        let drive = &platform.drive;

        let version_counter = &mut drive.cache.protocol_versions_counter.write();
        let transaction = drive.grove.start_transaction();

        version_counter
            .load_if_needed(drive, Some(&transaction), &version.drive)
            .expect("expected to load version counter");

        let path = desired_version_for_validators_path();
        let version_bytes = version.protocol_version.encode_var_vec();
        let version_element = Element::new_item(version_bytes.clone());

        let mut operations = vec![];
        drive
            .batch_insert_if_changed_value(
                PathKeyElementInfo::PathFixedSizeKeyRefElement((
                    path,
                    validator_pro_tx_hash.as_slice(),
                    version_element,
                )),
                BatchInsertApplyType::StatefulBatchInsert,
                Some(&transaction),
                &mut operations,
                &version.drive,
            )
            .expect("expected batch to insert");

        let mut version_count = version_counter
            .get(&version.protocol_version)
            .expect("expected to get version count")
            .cloned()
            .unwrap_or_default();

        version_count += 1;

        version_counter.set_block_cache_version_count(version.protocol_version, version_count); // push to block_cache

        drive
            .batch_insert(
                PathKeyElementInfo::PathFixedSizeKeyRefElement((
                    versions_counter_path(),
                    version_bytes.as_slice(),
                    Element::new_item(version_count.encode_var_vec()),
                )),
                &mut operations,
                &version.drive,
            )
            .expect("expected batch to insert");

        drive
            .apply_batch_low_level_drive_operations(
                None,
                Some(&transaction),
                operations,
                &mut vec![],
                &version.drive,
            )
            .expect("expected to apply operations");

        drive
            .commit_transaction(transaction, &version.drive)
            .expect("expected to commit");

        version_counter.merge_block_cache();

        let request = GetProtocolVersionUpgradeVoteStatusRequestV0 {
            start_pro_tx_hash: validator_pro_tx_hash.to_vec(),
            count: 5,
            prove: false,
        };

        let validation_result = platform
            .query_version_upgrade_vote_status_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(matches!(validation_result.data, Some(
            GetProtocolVersionUpgradeVoteStatusResponseV0 {
                result: Some(get_protocol_version_upgrade_vote_status_response_v0::Result::Versions(VersionSignals { version_signals })) ,
                metadata: Some(_),
            }
        ) if version_signals.len() == 1));
    }

    #[test]
    fn test_prove_empty_upgrade_vote_status() {
        let platform_version = PlatformVersion::latest();
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let mut rand = StdRng::seed_from_u64(10);

        let validator_pro_tx_hash: [u8; 32] = rand.gen();

        let request = GetProtocolVersionUpgradeVoteStatusRequestV0 {
            start_pro_tx_hash: validator_pro_tx_hash.to_vec(),
            count: 5,
            prove: true,
        };

        let validation_result = platform
            .query_version_upgrade_vote_status_v0(request, &state, version)
            .expect("expected query to succeed");

        let Some(GetProtocolVersionUpgradeVoteStatusResponseV0 {
            result: Some(get_protocol_version_upgrade_vote_status_response_v0::Result::Proof(proof)),
            metadata: Some(_),
        }) = validation_result.data
        else {
            panic!("expected a proof")
        };

        let path = desired_version_for_validators_path_vec();

        let query_item = QueryItem::RangeFrom(validator_pro_tx_hash.to_vec()..);

        let path_query = PathQuery::new(
            path,
            SizedQuery::new(Query::new_single_query_item(query_item), Some(5), None),
        );

        let elements = GroveDb::verify_query(
            proof.grovedb_proof.as_slice(),
            &path_query,
            &platform_version.drive.grove_version,
        )
        .expect("expected to be able to verify query")
        .1;

        // we just started chain, there should be no versions

        assert!(elements.is_empty())
    }

    #[test]
    fn test_prove_upgrade_vote_status() {
        let platform_version = PlatformVersion::first();
        let (platform, state, version) =
            setup_platform(None, Network::Testnet, Some(INITIAL_PROTOCOL_VERSION));

        let mut rand = StdRng::seed_from_u64(10);

        let drive = &platform.drive;

        let version_counter = &mut drive.cache.protocol_versions_counter.write();

        let transaction = drive.grove.start_transaction();

        version_counter
            .load_if_needed(drive, Some(&transaction), &version.drive)
            .expect("expected to load version counter");

        let path = desired_version_for_validators_path();
        let version_bytes = version.protocol_version.encode_var_vec();
        let version_element = Element::new_item(version_bytes.clone());

        let validator_pro_tx_hash: [u8; 32] = rand.gen();

        let mut operations = vec![];
        drive
            .batch_insert_if_changed_value(
                PathKeyElementInfo::PathFixedSizeKeyRefElement((
                    path,
                    validator_pro_tx_hash.as_slice(),
                    version_element,
                )),
                BatchInsertApplyType::StatefulBatchInsert,
                Some(&transaction),
                &mut operations,
                &version.drive,
            )
            .expect("expected batch to insert");

        let mut version_count = version_counter
            .get(&version.protocol_version)
            .expect("expected to get version count")
            .cloned()
            .unwrap_or_default();

        version_count += 1;

        version_counter.set_block_cache_version_count(version.protocol_version, version_count); // push to block_cache

        drive
            .batch_insert(
                PathKeyElementInfo::PathFixedSizeKeyRefElement((
                    versions_counter_path(),
                    version_bytes.as_slice(),
                    Element::new_item(version_count.encode_var_vec()),
                )),
                &mut operations,
                &version.drive,
            )
            .expect("expected batch to insert");

        drive
            .apply_batch_low_level_drive_operations(
                None,
                Some(&transaction),
                operations,
                &mut vec![],
                &version.drive,
            )
            .expect("expected to apply operations");

        drive
            .commit_transaction(transaction, &version.drive)
            .expect("expected to commit");

        version_counter.merge_block_cache();

        let request = GetProtocolVersionUpgradeVoteStatusRequestV0 {
            start_pro_tx_hash: validator_pro_tx_hash.to_vec(),
            count: 5,
            prove: true,
        };

        let validation_result = platform
            .query_version_upgrade_vote_status_v0(request, &state, version)
            .expect("expected query to succeed");

        let Some(GetProtocolVersionUpgradeVoteStatusResponseV0 {
            result: Some(get_protocol_version_upgrade_vote_status_response_v0::Result::Proof(proof)),
            metadata: Some(_),
        }) = validation_result.data
        else {
            panic!("expected a proof")
        };

        let path = desired_version_for_validators_path_vec();

        let query_item = QueryItem::RangeFrom(validator_pro_tx_hash.to_vec()..);

        let path_query = PathQuery::new(
            path,
            SizedQuery::new(Query::new_single_query_item(query_item), Some(5), None),
        );

        let elements = GroveDb::verify_query(
            proof.grovedb_proof.as_slice(),
            &path_query,
            &platform_version.drive.grove_version,
        )
        .expect("expected to be able to verify query")
        .1;

        // we just started chain, there should be no versions

        assert_eq!(elements.len(), 1);

        let (_, _, element) = elements.first().unwrap();

        assert!(element.is_some());

        let element = element.clone().unwrap();

        let count_bytes = element.as_item_bytes().expect("expected item bytes");

        let count = u16::decode_var(count_bytes)
            .expect("expected to decode var int")
            .0;

        assert_eq!(count, 1);

        let upgrade = Drive::verify_upgrade_vote_status(
            proof.grovedb_proof.as_slice(),
            Some(validator_pro_tx_hash),
            5,
            version,
        )
        .expect("expected to verify the upgrade counts")
        .1;

        assert_eq!(upgrade.len(), 1);
        assert_eq!(upgrade.get(&validator_pro_tx_hash), Some(1).as_ref());
    }

    #[test]
    fn test_query_upgrade_vote_status_bad_start_hash_length() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        // 8 bytes instead of 32
        let request = GetProtocolVersionUpgradeVoteStatusRequestV0 {
            start_pro_tx_hash: vec![0; 8],
            count: 5,
            prove: false,
        };

        let result = platform
            .query_version_upgrade_vote_status_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(matches!(
            result.errors.as_slice(),
            [QueryError::InvalidArgument(msg)] if msg.contains("start_pro_tx_hash not 32 bytes long")
        ));
    }

    #[test]
    fn test_query_upgrade_vote_status_count_too_high() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let request = GetProtocolVersionUpgradeVoteStatusRequestV0 {
            start_pro_tx_hash: vec![],
            count: u16::MAX as u32,
            prove: false,
        };

        let result = platform
            .query_version_upgrade_vote_status_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(matches!(
            result.errors.as_slice(),
            [QueryError::InvalidArgument(msg)] if msg.contains("count too high")
        ));
    }

    #[test]
    fn test_query_upgrade_vote_status_empty_start_hash() {
        // empty start_pro_tx_hash should map to None and succeed
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let request = GetProtocolVersionUpgradeVoteStatusRequestV0 {
            start_pro_tx_hash: vec![],
            count: 5,
            prove: false,
        };

        let result = platform
            .query_version_upgrade_vote_status_v0(request, &state, version)
            .expect("expected query to succeed");

        assert!(matches!(
            result.data,
            Some(GetProtocolVersionUpgradeVoteStatusResponseV0 {
                result: Some(get_protocol_version_upgrade_vote_status_response_v0::Result::Versions(VersionSignals { version_signals })),
                metadata: Some(_),
            }) if version_signals.is_empty()
        ));
    }

    #[test]
    fn should_refuse_a_zero_count_as_invalid_argument() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        for prove in [false, true] {
            let request = GetProtocolVersionUpgradeVoteStatusRequestV0 {
                start_pro_tx_hash: vec![],
                count: 0,
                prove,
            };

            assert_invalid_argument_status(
                platform.query_version_upgrade_vote_status_v0(request, &state, version),
            );
        }
    }
}
