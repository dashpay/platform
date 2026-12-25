use crate::drive::credit_pools::epochs::epoch_key_constants::KEY_FINISHED_EPOCH_INFO;
use crate::drive::credit_pools::epochs::paths::{decode_epoch_index_key, epoch_key_from_path};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::query::QuerySyntaxError;
use crate::error::Error;
use crate::util::common::epoch_queries::finalized_epoch_infos_query;
use crate::verify::RootHash;
use dpp::block::epoch::EpochIndex;
use dpp::block::finalized_epoch_info::FinalizedEpochInfo;
use dpp::serialization::PlatformDeserializableUntrusted;
use grovedb::{Element, GroveDb};
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

impl Drive {
    #[inline(always)]
    pub(super) fn verify_finalized_epoch_infos_v1(
        proof: &[u8],
        start_epoch_index: u16,
        start_epoch_index_included: bool,
        end_epoch_index: u16,
        end_epoch_index_included: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, Vec<(EpochIndex, FinalizedEpochInfo)>), Error> {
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

        // Use verify_subset_query because the proof may contain extra lower layers
        // for sibling subtrees at the root level (e.g., shielded pool subtrees)
        let (root_hash, elements) = GroveDb::verify_subset_query(
            proof,
            &path_query,
            &platform_version.drive.grove_version,
        )?;

        let mut epochs = BTreeMap::new();
        for (path, key, element) in elements {
            let Some(epoch_key) = epoch_key_from_path(&path) else {
                continue;
            };
            if key != KEY_FINISHED_EPOCH_INFO {
                continue;
            }
            let Some(Element::Item(bytes, _)) = element else {
                return Err(Error::Drive(DriveError::UnexpectedElementType(
                    "finalized epoch info must be an item",
                )));
            };
            epochs.insert(
                decode_epoch_index_key(epoch_key)?,
                FinalizedEpochInfo::deserialize_from_bytes_untrusted(&bytes)?,
            );
        }
        Ok((root_hash, epochs.into_iter().collect()))
    }
}
