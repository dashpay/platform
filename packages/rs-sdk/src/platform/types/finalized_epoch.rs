//! Finalized epoch related types and helpers
use crate::platform::{FetchUnproved, Query, QuerySettings};
use crate::Error;
use dapi_grpc::platform::v0::{get_finalized_epoch_infos_request, GetFinalizedEpochInfosRequest};
use dpp::block::epoch::EpochIndex;

pub use dash_platform_queries::types::finalized_epoch::FinalizedEpochQuery;
pub use drive_proof_verifier::types::FinalizedEpochInfos;

impl FetchUnproved for FinalizedEpochInfos {
    type Request = GetFinalizedEpochInfosRequest;
}

impl Query<GetFinalizedEpochInfosRequest> for FinalizedEpochQuery {
    fn query(&self, settings: &QuerySettings<'_>) -> Result<GetFinalizedEpochInfosRequest, Error> {
        Ok(GetFinalizedEpochInfosRequest {
            version: Some(get_finalized_epoch_infos_request::Version::V0(
                get_finalized_epoch_infos_request::GetFinalizedEpochInfosRequestV0 {
                    prove: settings.prove,
                    start_epoch_index: self.start_epoch_index as u32,
                    start_epoch_index_included: self.start_epoch_index_included,
                    end_epoch_index: self.end_epoch_index as u32,
                    end_epoch_index_included: self.end_epoch_index_included,
                },
            )),
        })
    }
}

impl Query<GetFinalizedEpochInfosRequest> for (EpochIndex, EpochIndex) {
    fn query(&self, settings: &QuerySettings<'_>) -> Result<GetFinalizedEpochInfosRequest, Error> {
        FinalizedEpochQuery::from(*self).query(settings)
    }
}

#[cfg(all(test, feature = "mocks"))]
mod tests {
    use super::*;
    use crate::platform::FetchMany;
    use crate::SdkBuilder;
    use dapi_grpc::platform::v0::get_finalized_epoch_infos_response::{
        get_finalized_epoch_infos_response_v0::{
            BlockProposer, FinalizedEpochInfo as Entry, FinalizedEpochInfos as Entries,
            Result as QueryResult,
        },
        GetFinalizedEpochInfosResponseV0,
    };
    use dapi_grpc::platform::v0::GetFinalizedEpochInfosResponse;
    use dapi_grpc::Message;
    use dpp::block::finalized_epoch_info::v0::getters::FinalizedEpochInfoGettersV0;
    use dpp::block::finalized_epoch_info::v1::getters::FinalizedEpochInfoGettersV1;
    use dpp::block::finalized_epoch_info::FinalizedEpochInfo;
    use dpp::prelude::Identifier;

    #[tokio::test]
    async fn should_refuse_an_unproved_request_for_a_finalized_epoch_proof_before_transport() {
        let mut sdk = SdkBuilder::new_mock().with_proofs(false).build().unwrap();
        let query = FinalizedEpochQuery::from((1, 2));
        let request = query.query(&sdk.query_settings()).unwrap();
        let result =
            FinalizedEpochInfo::fetch_many_with_metadata_and_proof(&sdk, query, None).await;
        assert!(matches!(result, Err(Error::InvalidRequest(_))));
        assert_eq!(sdk.mock().request_count(&request).await, 0);
    }

    #[tokio::test]
    async fn should_round_trip_unproved_finalized_epochs_through_the_wire() {
        let mut sdk = SdkBuilder::new_mock().with_proofs(false).build().unwrap();
        let cases = [
            (None, None),
            (Some(0), Some(0)),
            (Some(u64::MAX), Some(0)),
            (Some(0), Some(42)),
            (Some(123), Some(456)),
        ];
        let query = FinalizedEpochQuery::from((1, cases.len() as u16));
        let request = query.query(&sdk.query_settings()).unwrap();
        let finalized_epoch_infos = cases
            .iter()
            .enumerate()
            .map(|(index, &(distributed, created))| Entry {
                number: index as u32 + 1,
                fee_multiplier: 1.001,
                protocol_version: 15,
                total_distributed_archive_fees: distributed,
                total_created_archive_fees: created,
                block_proposers: vec![BlockProposer {
                    proposer_id: vec![1; 32],
                    block_count: 7,
                }],
                ..Default::default()
            })
            .collect();
        let response: GetFinalizedEpochInfosResponse = GetFinalizedEpochInfosResponseV0 {
            metadata: Some(Default::default()),
            result: Some(QueryResult::Epochs(Entries {
                finalized_epoch_infos,
            })),
        }
        .into();
        let decoded =
            GetFinalizedEpochInfosResponse::decode(response.encode_to_vec().as_slice()).unwrap();
        sdk.mock().expect_request(&request, decoded).await.unwrap();
        let epochs = FinalizedEpochInfo::fetch_many(&sdk, query).await.unwrap();
        assert_eq!(epochs.len(), cases.len());
        for (index, (distributed, created)) in cases.into_iter().enumerate() {
            let info = epochs[&(index as u16 + 1)].as_ref().unwrap();
            assert_eq!(matches!(info, FinalizedEpochInfo::V0(_)), index == 0);
            assert_eq!(
                info.total_distributed_archive_fees(),
                distributed.unwrap_or_default()
            );
            assert_eq!(
                info.total_created_archive_fees(),
                created.unwrap_or_default()
            );
            assert_eq!(info.fee_multiplier_permille(), 1001);
            assert_eq!(info.block_proposers()[&Identifier::from([1; 32])], 7);
        }
    }
}
