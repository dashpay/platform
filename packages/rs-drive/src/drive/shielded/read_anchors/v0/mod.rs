use crate::drive::shielded::paths::shielded_pool_anchors_path_query;
use crate::drive::Drive;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::query_result_type::QueryResultType;
use grovedb::TransactionArg;

impl Drive {
    #[inline(always)]
    pub(super) fn read_shielded_pool_anchors_v0(
        &self,
        anchors_path: Vec<Vec<u8>>,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<Vec<u8>>, Error> {
        let mut path_query = shielded_pool_anchors_path_query(anchors_path);
        path_query.query.limit = Some(limit);
        let (anchors, _) = self.grove_get_raw_path_query(
            &path_query,
            transaction,
            QueryResultType::QueryKeyElementPairResultType,
            &mut vec![],
            &platform_version.drive,
        )?;
        // An anchor is the key of its entry, whose value is the block that recorded it
        Ok(anchors.to_keys())
    }
}

#[cfg(test)]
mod tests {
    use crate::drive::shielded::paths::{
        SHIELDED_ANCHORS_BY_HEIGHT_KEY, SHIELDED_ANCHORS_IN_POOL_KEY,
    };
    use crate::drive::shielded::test_pools::{drive_with_pools, note, Pool};
    use dpp::version::PlatformVersion;

    #[test]
    fn should_read_the_anchors_of_the_pool_up_to_the_limit() {
        let platform_version = PlatformVersion::latest();
        let drive = drive_with_pools();
        let read = |pool: Pool, limit| {
            drive
                .read_shielded_pool_anchors(
                    pool.tree_path(SHIELDED_ANCHORS_IN_POOL_KEY),
                    limit,
                    None,
                    platform_version,
                )
                .expect("expected to read the anchors")
        };

        for (tag, pool) in (1..).zip(Pool::BOTH) {
            assert_eq!(read(pool, 10), Vec::<Vec<u8>>::new());

            let mut recorded = Vec::new();
            for (tag, height) in [(tag, 1), (tag + 10, 2), (tag + 20, 3)] {
                pool.append_note(&drive, &note(tag));
                pool.record_anchor(&drive, height);
                recorded.push(
                    drive
                        .read_latest_recorded_shielded_pool_anchor(
                            pool.tree_path(SHIELDED_ANCHORS_BY_HEIGHT_KEY),
                            None,
                            platform_version,
                        )
                        .expect("expected to read the anchor")
                        .expect("expected an anchor")
                        .to_vec(),
                );
            }
            recorded.sort_unstable();
            for limit in [1, 2, 3, 4] {
                assert_eq!(
                    read(pool, limit),
                    recorded[..recorded.len().min(limit.into())],
                    "{pool:?}, up to {limit}"
                );
            }
        }
    }
}
