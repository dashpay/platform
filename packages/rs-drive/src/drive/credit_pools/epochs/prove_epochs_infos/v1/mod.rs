use crate::drive::Drive;
use crate::error::Error;
use crate::util::common::epoch_queries::epoch_infos_query;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    #[inline(always)]
    pub(super) fn prove_epochs_infos_v1(
        &self,
        start_epoch_index: u16,
        count: u16,
        ascending: bool,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        let path_query = epoch_infos_query(start_epoch_index, count, ascending)?;
        self.grove_get_proved_path_query(
            &path_query,
            transaction,
            &mut vec![],
            &platform_version.drive,
        )
    }
}
