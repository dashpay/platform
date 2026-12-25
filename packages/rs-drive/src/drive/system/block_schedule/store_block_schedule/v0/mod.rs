use crate::drive::system::block_schedule::{BlockSchedule, BLOCK_SCHEDULE_KEY};
use crate::drive::system::misc_path;
use crate::drive::Drive;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::{Element, TransactionArg};

impl Drive {
    #[inline(always)]
    pub(super) fn store_block_schedule_v0(
        &self,
        schedule: &BlockSchedule,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        self.grove_insert(
            (&misc_path()).into(),
            BLOCK_SCHEDULE_KEY,
            Element::Item(schedule.to_bytes()?, None),
            transaction,
            None,
            &mut vec![],
            &platform_version.drive,
        )
    }
}
