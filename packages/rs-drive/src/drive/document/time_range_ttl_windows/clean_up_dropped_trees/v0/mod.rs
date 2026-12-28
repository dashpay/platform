use super::CleanedUpTrees;
use crate::drive::Drive;
use crate::error::Error;
use platform_version::version::PlatformVersion;

impl Drive {
    pub(in crate::drive::document::time_range_ttl_windows) fn clean_up_dropped_trees_v0(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<CleanedUpTrees, Error> {
        let grove_version = &platform_version.drive.grove_version;
        Ok(CleanedUpTrees {
            report: self.grove.flush_pending_prefix_drops(grove_version)?,
            flush: None,
        })
    }
}
