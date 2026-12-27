use crate::drive::Drive;
use crate::error::Error;
use crate::util::common::epoch_infos::decode_epoch_infos;
use crate::util::common::epoch_queries::epoch_infos_query;
use crate::verify::RootHash;
use dpp::block::epoch::EpochIndex;
use dpp::block::extended_epoch_info::ExtendedEpochInfo;
use dpp::version::PlatformVersion;
use grovedb::GroveDb;

impl Drive {
    #[inline(always)]
    pub(super) fn verify_epoch_infos_v1(
        proof: &[u8],
        current_epoch: EpochIndex,
        start_epoch: Option<EpochIndex>,
        count: u16,
        ascending: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, Vec<ExtendedEpochInfo>), Error> {
        let start = start_epoch.unwrap_or(if ascending { 0 } else { current_epoch });
        let path_query = epoch_infos_query(start, count, ascending)?;
        let (root_hash, elements) =
            GroveDb::verify_query(proof, &path_query, &platform_version.drive.grove_version)?;
        Ok((root_hash, decode_epoch_infos(elements)?))
    }
}
