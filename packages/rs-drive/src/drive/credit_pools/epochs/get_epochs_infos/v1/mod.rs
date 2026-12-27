use crate::drive::Drive;
use crate::error::Error;
use crate::util::common::epoch_infos::decode_epoch_infos;
use crate::util::common::epoch_queries::epoch_infos_query;
use dpp::block::extended_epoch_info::ExtendedEpochInfo;
use dpp::version::PlatformVersion;
use grovedb::query_result_type::QueryResultType;
use grovedb::TransactionArg;

impl Drive {
    pub(super) fn get_epochs_infos_v1(
        &self,
        start_epoch_index: u16,
        count: u16,
        ascending: bool,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<ExtendedEpochInfo>, Error> {
        let path_query = epoch_infos_query(start_epoch_index, count, ascending)?;
        let results = self
            .grove_get_path_query(
                &path_query,
                transaction,
                QueryResultType::QueryPathKeyElementTrioResultType,
                &mut vec![],
                &platform_version.drive,
            )?
            .0;

        decode_epoch_infos(
            results
                .to_path_key_elements()
                .into_iter()
                .map(|(path, key, element)| (path, key, Some(element))),
        )
    }
}
