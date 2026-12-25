use crate::drive::credit_pools::epochs::paths::{decode_epoch_index_key, epoch_key_from_path};
use crate::drive::Drive;
use crate::error::Error;
use crate::util::common::epoch_queries::finalized_epoch_infos_query;
use dpp::block::epoch::EpochIndex;
use dpp::block::finalized_epoch_info::FinalizedEpochInfo;
use dpp::serialization::PlatformDeserializableTrusted;
use dpp::version::PlatformVersion;
use grovedb::query_result_type::QueryResultType;
use grovedb::TransactionArg;

impl Drive {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn get_finalized_epoch_infos_v1<
        T: FromIterator<(EpochIndex, FinalizedEpochInfo)>,
    >(
        &self,
        start_epoch_index: u16,
        start_epoch_index_included: bool,
        end_epoch_index: u16,
        end_epoch_index_included: bool,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<T, Error> {
        let Some(path_query) = finalized_epoch_infos_query(
            start_epoch_index,
            start_epoch_index_included,
            end_epoch_index,
            end_epoch_index_included,
            limit,
        )?
        else {
            return Ok(T::from_iter(std::iter::empty()));
        };

        let results = self
            .grove_get_path_query(
                &path_query,
                transaction,
                QueryResultType::QueryPathKeyElementTrioResultType,
                &mut vec![],
                &platform_version.drive,
            )?
            .0;

        results
            .to_path_key_elements()
            .into_iter()
            .filter_map(|(path, _, element)| Some((*epoch_key_from_path(&path)?, element)))
            .map(|(epoch_key, element)| {
                let epoch_index = decode_epoch_index_key(&epoch_key)?;
                let item_bytes = element.as_item_bytes()?;

                let epoch_info = FinalizedEpochInfo::deserialize_from_bytes_trusted(item_bytes)?;

                Ok((epoch_index, epoch_info))
            })
            .collect::<Result<T, Error>>()
    }
}
