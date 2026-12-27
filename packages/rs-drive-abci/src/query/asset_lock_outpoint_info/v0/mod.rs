use crate::error::query::QueryError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::query::response_metadata::CheckpointUsed;
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_asset_lock_outpoint_info_request::GetAssetLockOutpointInfoRequestV0;
use dapi_grpc::platform::v0::get_asset_lock_outpoint_info_response::{
    get_asset_lock_outpoint_info_response_v0, AssetLockOutpointInfo,
    GetAssetLockOutpointInfoResponseV0, Status,
};
use dpp::asset_lock::{reduced_asset_lock_value::AssetLockValueGettersV0, StoredAssetLockInfo};
use dpp::platform_value::Bytes36;
use dpp::version::PlatformVersion;
use drive::util::grove_operations::GroveDBToUse;

impl<C> Platform<C> {
    pub(super) fn query_asset_lock_outpoint_info_v0(
        &self,
        request: GetAssetLockOutpointInfoRequestV0,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetAssetLockOutpointInfoResponseV0>, Error> {
        let outpoint = match Bytes36::from_vec(request.outpoint) {
            Ok(outpoint) => outpoint,
            Err(_) => {
                return Ok(QueryValidationResult::new_with_error(
                    QueryError::InvalidArgument("outpoint must be exactly 36 bytes".to_string()),
                ));
            }
        };
        let result = if request.prove {
            let proof =
                self.drive
                    .prove_asset_lock_outpoint_info(&outpoint, None, platform_version)?;
            GetAssetLockOutpointInfoResponseV0 {
                result: Some(get_asset_lock_outpoint_info_response_v0::Result::Proof(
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
            let info = self.drive.fetch_asset_lock_outpoint_info(
                &outpoint,
                None,
                &platform_version.drive,
            )?;
            GetAssetLockOutpointInfoResponseV0 {
                result: Some(
                    get_asset_lock_outpoint_info_response_v0::Result::AssetLockOutpointInfo(
                        asset_lock_outpoint_info(info),
                    ),
                ),
                metadata: Some(self.response_metadata(
                    platform_state,
                    CheckpointUsed::Current,
                    platform_version,
                )?),
            }
        };
        Ok(QueryValidationResult::new_with_data(result))
    }
}

fn asset_lock_outpoint_info(info: StoredAssetLockInfo) -> AssetLockOutpointInfo {
    match info {
        StoredAssetLockInfo::NotPresent => AssetLockOutpointInfo {
            status: Status::NotPresent as i32,
            remaining_credits: None,
        },
        StoredAssetLockInfo::PartiallyConsumed(value) => AssetLockOutpointInfo {
            status: Status::PartiallyConsumed as i32,
            remaining_credits: Some(value.remaining_credit_value()),
        },
        StoredAssetLockInfo::FullyConsumed => AssetLockOutpointInfo {
            status: Status::FullyConsumed as i32,
            remaining_credits: Some(0),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::tests::setup_platform;
    use crate::rpc::core::MockCoreRPCLike;
    use dpp::asset_lock::reduced_asset_lock_value::AssetLockValue;
    use dpp::block::block_info::BlockInfo;
    use dpp::dashcore::Network;
    use drive::drive::Drive;
    use drive::util::batch::drive_op_batch::{DriveOperation, SystemOperationType};

    fn store_asset_lock(
        platform: &Platform<MockCoreRPCLike>,
        outpoint: Bytes36,
        remaining: u64,
        platform_version: &PlatformVersion,
    ) {
        let asset_lock_value =
            AssetLockValue::new(100, vec![0x51], remaining, vec![], platform_version)
                .expect("asset-lock value");
        platform
            .drive
            .apply_drive_operations(
                vec![DriveOperation::SystemOperation(
                    SystemOperationType::AddUsedAssetLock {
                        asset_lock_outpoint: outpoint,
                        asset_lock_value,
                    },
                )],
                true,
                &BlockInfo::default(),
                None,
                platform_version,
            )
            .expect("store asset-lock state");
    }

    fn unproved_info(
        platform: &Platform<MockCoreRPCLike>,
        state: &PlatformState,
        outpoint: Bytes36,
        platform_version: &PlatformVersion,
    ) -> AssetLockOutpointInfo {
        let response = platform
            .query_asset_lock_outpoint_info_v0(
                GetAssetLockOutpointInfoRequestV0 {
                    outpoint: outpoint.0.to_vec(),
                    prove: false,
                },
                state,
                platform_version,
            )
            .expect("query asset-lock outpoint")
            .into_data()
            .expect("valid query");
        let Some(get_asset_lock_outpoint_info_response_v0::Result::AssetLockOutpointInfo(info)) =
            response.result
        else {
            panic!("expected asset-lock outpoint info")
        };
        info
    }

    #[test]
    fn should_refuse_an_outpoint_that_is_not_36_bytes() {
        let (platform, state, platform_version) = setup_platform(None, Network::Testnet, None);

        for length in [0, 35, 37] {
            let result = platform
                .query_asset_lock_outpoint_info_v0(
                    GetAssetLockOutpointInfoRequestV0 {
                        outpoint: vec![0; length],
                        prove: true,
                    },
                    &state,
                    platform_version,
                )
                .expect("query asset-lock outpoint");

            assert!(matches!(
                result.errors.as_slice(),
                [QueryError::InvalidArgument(message)] if message.contains("36 bytes")
            ));
        }
    }

    #[test]
    fn should_return_each_asset_lock_outpoint_state_without_proof() {
        let (platform, state, platform_version) = setup_platform(None, Network::Testnet, None);
        let fully_consumed = Bytes36::from([1; 36]);
        let partially_consumed = Bytes36::from([2; 36]);
        store_asset_lock(&platform, fully_consumed, 0, platform_version);
        store_asset_lock(&platform, partially_consumed, 25, platform_version);

        assert_eq!(
            unproved_info(&platform, &state, Bytes36::from([3; 36]), platform_version),
            AssetLockOutpointInfo {
                status: Status::NotPresent as i32,
                remaining_credits: None,
            }
        );
        assert_eq!(
            unproved_info(&platform, &state, partially_consumed, platform_version),
            AssetLockOutpointInfo {
                status: Status::PartiallyConsumed as i32,
                remaining_credits: Some(25),
            }
        );
        assert_eq!(
            unproved_info(&platform, &state, fully_consumed, platform_version),
            AssetLockOutpointInfo {
                status: Status::FullyConsumed as i32,
                remaining_credits: Some(0),
            }
        );
    }

    #[test]
    fn should_return_a_proof_that_verifies_each_asset_lock_outpoint_state() {
        let (platform, state, platform_version) = setup_platform(None, Network::Testnet, None);
        let fully_consumed = Bytes36::from([1; 36]);
        let partially_consumed = Bytes36::from([2; 36]);
        let absent = Bytes36::from([3; 36]);
        store_asset_lock(&platform, fully_consumed, 0, platform_version);
        store_asset_lock(&platform, partially_consumed, 25, platform_version);

        let proved = |outpoint: Bytes36| {
            let response = platform
                .query_asset_lock_outpoint_info_v0(
                    GetAssetLockOutpointInfoRequestV0 {
                        outpoint: outpoint.0.to_vec(),
                        prove: true,
                    },
                    &state,
                    platform_version,
                )
                .expect("query asset-lock outpoint")
                .into_data()
                .expect("valid query");
            assert!(response.metadata.is_some());
            let Some(get_asset_lock_outpoint_info_response_v0::Result::Proof(proof)) =
                response.result
            else {
                panic!("expected a proof")
            };
            Drive::verify_asset_lock_outpoint_info(
                &proof.grovedb_proof,
                &outpoint,
                platform_version,
            )
            .expect("verify asset-lock outpoint proof")
            .1
        };

        assert_eq!(proved(absent), StoredAssetLockInfo::NotPresent);
        assert_eq!(proved(fully_consumed), StoredAssetLockInfo::FullyConsumed);
        assert!(matches!(
            proved(partially_consumed),
            StoredAssetLockInfo::PartiallyConsumed(value) if value.remaining_credit_value() == 25
        ));
    }
}
