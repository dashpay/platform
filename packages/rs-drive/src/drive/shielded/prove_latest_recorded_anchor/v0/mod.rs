use crate::drive::shielded::paths::shielded_pool_latest_recorded_anchor_path_query;
use crate::drive::Drive;
use crate::error::Error;
use dpp::version::PlatformVersion;

impl Drive {
    #[inline(always)]
    pub(super) fn prove_latest_recorded_shielded_pool_anchor_v0(
        &self,
        anchors_by_height_path: Vec<Vec<u8>>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        self.grove_get_proved_path_query(
            &shielded_pool_latest_recorded_anchor_path_query(anchors_by_height_path),
            None,
            &mut vec![],
            &platform_version.drive,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::shielded::paths::SHIELDED_ANCHORS_BY_HEIGHT_KEY;
    use crate::drive::shielded::test_pools::{drive_with_pools, note, root_hash, Pool, TOKEN_ID};

    #[test]
    fn should_prove_the_most_recent_anchor_of_the_pool() {
        let platform_version = PlatformVersion::latest();
        let drive = drive_with_pools();
        for (recorded, tags) in [(false, 0..0), (true, 1..4)] {
            for (tag, pool) in tags.flat_map(|tag| [(tag, Pool::Credit), (tag + 10, Pool::Token)]) {
                pool.append_note(&drive, &note(tag));
                pool.record_anchor(&drive, tag.into());
            }

            for pool in Pool::BOTH {
                let anchors_by_height_path = pool.tree_path(SHIELDED_ANCHORS_BY_HEIGHT_KEY);
                let proof = drive
                    .prove_latest_recorded_shielded_pool_anchor(
                        anchors_by_height_path.clone(),
                        platform_version,
                    )
                    .expect("expected a proof");
                let verified = match pool {
                    Pool::Credit => {
                        Drive::verify_most_recent_shielded_anchor(&proof, false, platform_version)
                    }
                    Pool::Token => Drive::verify_most_recent_token_shielded_pool_anchor(
                        &proof,
                        TOKEN_ID,
                        false,
                        platform_version,
                    ),
                }
                .expect("expected the proof to verify");
                let anchor = drive
                    .read_latest_recorded_shielded_pool_anchor(
                        anchors_by_height_path,
                        None,
                        platform_version,
                    )
                    .expect("expected to read the anchor");
                assert_eq!(anchor.is_some(), recorded, "{pool:?}");
                assert_eq!(verified, (root_hash(&drive), anchor), "{pool:?}");
            }
        }
    }
}
