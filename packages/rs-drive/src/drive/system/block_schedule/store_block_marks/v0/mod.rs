use crate::drive::system::block_schedule::{to_bytes, BlockMarks, BLOCK_MARKS_KEY};
use crate::drive::system::misc_path;
use crate::drive::Drive;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::{Element, TransactionArg};

impl Drive {
    #[inline(always)]
    pub(super) fn store_block_marks_v0(
        &self,
        marks: &BlockMarks,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        self.grove_insert(
            (&misc_path()).into(),
            BLOCK_MARKS_KEY,
            Element::Item(to_bytes(marks)?, None),
            transaction,
            None,
            &mut vec![],
            &platform_version.drive,
        )
    }
}
