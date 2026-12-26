//! Finalized epoch related types and helpers
use crate::platform::query::DEFAULT_EPOCH_QUERY_LIMIT;
use crate::platform::{FetchMany, FetchUnproved, Query, QuerySettings};
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::{
    get_finalized_epoch_infos_request, GetFinalizedEpochInfosRequest, Proof, ResponseMetadata,
};
use dpp::block::epoch::{EpochIndex, MAX_EPOCH};
use dpp::block::finalized_epoch_info::FinalizedEpochInfo;
use dpp::fee::epoch::GENESIS_EPOCH_INDEX;

pub use dash_platform_queries::types::finalized_epoch::FinalizedEpochQuery;
pub use drive_proof_verifier::types::FinalizedEpochInfos;

/// The finalized epochs among some consecutive epochs, in the order asked for.
///
/// An epoch is finalized once it has ended and Platform has recorded what it paid out, so the
/// running epoch is never in the answer, and an epoch of the page that is not finalized is
/// left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FinalizedEpochsPage {
    /// The first epoch of the page. `None` is the first epoch of the chain when `ascending`;
    /// newest first needs a start, since only a proof can tell which epoch is the newest.
    pub start: Option<EpochIndex>,
    /// How many consecutive epochs the page covers, at least one. `None` is
    /// [`DEFAULT_EPOCH_QUERY_LIMIT`], the most a node accepts.
    pub count: Option<u32>,
    /// Whether the page runs up from `start`, oldest first, or down from it, newest first.
    pub ascending: bool,
}

impl FinalizedEpochsPage {
    /// Fetches the page's finalized epochs, in the page's order.
    pub async fn fetch(&self, sdk: &Sdk) -> Result<FinalizedEpochInfos, Error> {
        let epochs = FinalizedEpochInfo::fetch_many(sdk, self.query()?).await?;
        Ok(self.ordered(epochs))
    }

    /// [`Self::fetch`], with the metadata and the proof of the response.
    pub async fn fetch_with_metadata_and_proof(
        &self,
        sdk: &Sdk,
    ) -> Result<(FinalizedEpochInfos, ResponseMetadata, Proof), Error> {
        let (epochs, metadata, proof) =
            FinalizedEpochInfo::fetch_many_with_metadata_and_proof(sdk, self.query()?, None)
                .await?;
        Ok((self.ordered(epochs), metadata, proof))
    }

    /// The range the page covers, ending at the first or the last epoch if it would run past
    /// it. The lower epoch always comes first, which every protocol version proves alike.
    fn query(&self) -> Result<FinalizedEpochQuery, Error> {
        let start = match self.start {
            Some(start) => start,
            None if self.ascending => GENESIS_EPOCH_INDEX,
            None => {
                return Err(Error::InvalidRequest(
                    "a start epoch is required to read finalized epochs newest first".to_string(),
                ))
            }
        };
        let further = self
            .count
            .unwrap_or(DEFAULT_EPOCH_QUERY_LIMIT)
            .checked_sub(1)
            .ok_or_else(|| {
                Error::InvalidRequest("a page of finalized epochs covers at least one".to_string())
            })?;
        let further = EpochIndex::try_from(further).unwrap_or(EpochIndex::MAX);
        Ok(if self.ascending {
            // A start above the last epoch stays as given: the node refuses it
            let end = start.saturating_add(further).min(MAX_EPOCH.max(start));
            (start, end).into()
        } else {
            (start.saturating_sub(further), start).into()
        })
    }

    /// `epochs` in the page's order: a proof gives them oldest first whichever way it is asked.
    fn ordered(&self, mut epochs: FinalizedEpochInfos) -> FinalizedEpochInfos {
        epochs.sort_keys();
        if !self.ascending {
            epochs.reverse();
        }
        epochs
    }
}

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

    fn page(start: Option<EpochIndex>, count: Option<u32>, ascending: bool) -> FinalizedEpochsPage {
        FinalizedEpochsPage {
            start,
            count,
            ascending,
        }
    }

    #[test]
    fn should_cover_the_epochs_a_page_names() {
        let last = DEFAULT_EPOCH_QUERY_LIMIT as EpochIndex - 1;
        for (page, range) in [
            (page(None, None, true), (0, last)),
            (page(Some(5), Some(1), true), (5, 5)),
            (page(Some(5), Some(1), false), (5, 5)),
            (page(Some(5), Some(3), true), (5, 7)),
            (page(Some(5), Some(3), false), (3, 5)),
            // Ends at the first and the last epoch
            (page(Some(1), Some(100), false), (0, 1)),
            (
                page(Some(MAX_EPOCH - 1), None, true),
                (MAX_EPOCH - 1, MAX_EPOCH),
            ),
            (page(None, Some(u32::MAX), true), (0, MAX_EPOCH)),
        ] {
            let query = page.query().unwrap();
            assert!(query.start_epoch_index_included && query.end_epoch_index_included);
            assert_eq!(
                (query.start_epoch_index, query.end_epoch_index),
                range,
                "{page:?}"
            );
        }
    }

    #[test]
    fn should_refuse_a_page_that_names_no_epoch() {
        for page in [page(None, None, false), page(Some(5), Some(0), true)] {
            assert!(
                matches!(page.query(), Err(Error::InvalidRequest(_))),
                "{page:?}"
            );
        }
    }

    #[test]
    fn should_order_a_page_as_it_was_asked_for() {
        let proved = || FinalizedEpochInfos::from_iter([(2, None), (0, None), (1, None)]);
        let indexes = |ascending| {
            page(Some(2), None, ascending)
                .ordered(proved())
                .into_keys()
                .collect::<Vec<_>>()
        };
        assert_eq!(indexes(true), [0, 1, 2]);
        assert_eq!(indexes(false), [2, 1, 0]);
    }
}
