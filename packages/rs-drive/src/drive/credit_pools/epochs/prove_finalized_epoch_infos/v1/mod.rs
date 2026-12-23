use crate::drive::Drive;
use crate::error::query::QuerySyntaxError;
use crate::error::Error;
use crate::util::common::epoch_queries::finalized_epoch_infos_query;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    pub(super) fn prove_finalized_epoch_infos_v1(
        &self,
        start_epoch_index: u16,
        start_epoch_index_included: bool,
        end_epoch_index: u16,
        end_epoch_index_included: bool,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        let Some(path_query) = finalized_epoch_infos_query(
            start_epoch_index,
            start_epoch_index_included,
            end_epoch_index,
            end_epoch_index_included,
            platform_version.drive_abci.query.max_returned_elements,
        )?
        else {
            return Err(Error::Query(QuerySyntaxError::NoQueryItems(
                "the end epoch index is the start epoch index and they are not included",
            )));
        };

        self.grove_get_proved_path_query(
            &path_query,
            transaction,
            &mut vec![],
            &platform_version.drive,
        )
    }
}
