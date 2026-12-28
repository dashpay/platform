use crate::drive::shielded::paths::shielded_pool_latest_recorded_anchor_path_query;
use crate::drive::Drive;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// The read the recorder of a pool's anchors makes to tell whether the anchor changed.
    #[inline(always)]
    pub(super) fn read_latest_recorded_shielded_pool_anchor_v0(
        &self,
        anchors_by_height_path: Vec<Vec<u8>>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<[u8; 32]>, Error> {
        self.read_latest_recorded_pool_anchor_v0(
            &shielded_pool_latest_recorded_anchor_path_query(anchors_by_height_path),
            transaction,
            &platform_version.drive,
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::drive::shielded::paths::SHIELDED_ANCHORS_BY_HEIGHT_KEY;
    use crate::drive::shielded::test_pools::{drive_with_pools, note, Pool};
    use crate::error::drive::DriveError;
    use crate::error::Error;
    use dpp::version::PlatformVersion;
    use grovedb::Element;

    #[test]
    fn should_read_the_anchor_recorded_at_the_highest_block() {
        let platform_version = PlatformVersion::latest();
        let drive = drive_with_pools();
        let read = |pool: Pool| {
            drive
                .read_latest_recorded_shielded_pool_anchor(
                    pool.tree_path(SHIELDED_ANCHORS_BY_HEIGHT_KEY),
                    None,
                    platform_version,
                )
                .expect("expected to read the anchor")
        };

        let mut recorded = Vec::new();
        for (tag, pool) in (1..).zip(Pool::BOTH) {
            assert_eq!(read(pool), None);
            // Block 256 sorts after 255 only as a big endian number
            for (tag, height) in [(tag, 255), (tag + 10, 256)] {
                pool.append_note(&drive, &note(tag));
                pool.record_anchor(&drive, height);
                let anchor = read(pool).expect("expected an anchor");
                assert!(!recorded.contains(&anchor));
                recorded.push(anchor);
            }
        }
        // Each pool still reads its own
        assert_eq!(read(Pool::Credit), Some(recorded[1]));
        assert_eq!(read(Pool::Token), Some(recorded[3]));
    }

    #[test]
    fn should_refuse_an_entry_that_is_not_an_anchor() {
        let platform_version = PlatformVersion::latest();
        let drive = drive_with_pools();
        for (height, element, expected) in [
            (
                1u64,
                Element::new_item(vec![1; 31]),
                "anchors-by-height value is not 32 bytes",
            ),
            (
                2,
                Element::empty_tree(),
                "anchors-by-height entry is not an Item",
            ),
        ] {
            let anchors_by_height_path = Pool::Credit.tree_path(SHIELDED_ANCHORS_BY_HEIGHT_KEY);
            drive
                .grove
                .insert(
                    anchors_by_height_path.as_slice(),
                    &height.to_be_bytes(),
                    element,
                    None,
                    None,
                    &platform_version.drive.grove_version,
                )
                .unwrap()
                .expect("expected to insert the entry");

            let error = drive
                .read_latest_recorded_shielded_pool_anchor(
                    anchors_by_height_path,
                    None,
                    platform_version,
                )
                .expect_err("expected the entry to be refused");
            assert!(
                matches!(
                    &error,
                    Error::Drive(DriveError::CorruptedElementType(message)) if *message == expected
                ),
                "{error:?}"
            );
        }
    }
}
