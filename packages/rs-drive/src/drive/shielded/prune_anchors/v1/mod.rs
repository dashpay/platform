use crate::drive::system::block_schedule::BlockMarks;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::query_result_type::QueryResultType;
use grovedb::{Element, PathQuery, Query, QueryItem, SizedQuery, Transaction};

/// How many of the anchors that a mark kept can go in one block.
const MOST_OUTLIVED: usize = 8;

/// How many of the anchors that became too old since the last change of the pool are looked at in
/// one block. After a long pause it can be a thousand. The rest goes with those that outlived their
/// mark, a few in each block.
const MOST_AGED: usize = 100;

/// An entry of an anchors-by-height tree with its height.
type Entry = (u64, (Vec<u8>, Element));

impl Drive {
    /// Prunes the anchors of the pool whose anchors tree and anchors-by-height tree are at the
    /// given paths, in a block that recorded one. An anchor stays for `retained_blocks` after the
    /// next one replaced it: until then a proof against it was one against the newest. The block
    /// reads what passed that since the last change of the pool, so all blocks together read each
    /// anchor once.
    ///
    /// Of these the ones stay that a stretch of time began with, as `BlockMarks` tells: whoever
    /// makes a proof against such an anchor has two days to hand it in. They go with their mark,
    /// the oldest first. The anchor of this block is the newest and always stays. The block marks
    /// itself later, so a pair is only looked at long after its second block.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prune_pool_anchors_v1(
        &self,
        anchors_path: &[&[u8]],
        by_height_path: &[&[u8]],
        by_height_path_vec: Vec<Vec<u8>>,
        block_height: u64,
        retained_blocks: u64,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let entries = |item: QueryItem, left_to_right: bool, limit: Option<usize>| {
            let mut query = Query::new_single_query_item(item);
            query.left_to_right = left_to_right;
            let limit = limit.map(|limit| limit as u16);
            let path_query = PathQuery {
                path: by_height_path_vec.clone(),
                query: SizedQuery::new(query, limit, None),
            };
            let (entries, _) = self.grove_get_raw_path_query(
                &path_query,
                Some(transaction),
                QueryResultType::QueryKeyElementPairResultType,
                &mut vec![],
                &platform_version.drive,
            )?;
            let entries = entries.to_key_elements().into_iter();
            entries.map(with_height).collect::<Result<Vec<_>, _>>()
        };
        let key = |height: u64| height.to_be_bytes().to_vec();

        let newest = entries(QueryItem::RangeFull(..), false, Some(2))?;
        let [(newest, _), (before, _)] = newest.as_slice() else {
            return Ok(());
        };
        if *newest != block_height {
            return Ok(());
        }
        let cutoff = block_height.saturating_sub(retained_blocks);
        let seen = before.saturating_sub(retained_blocks);
        let marks = self.fetch_block_marks(Some(transaction), platform_version)?;
        let marks = marks.unwrap_or(BlockMarks::V0(Vec::new()));
        let is_kept = |pair: &[Entry]| marks.is_any_after_and_until(pair[0].0, pair[1].0);

        // What earlier blocks kept has outlived its mark, or not.
        let oldest = entries(QueryItem::RangeFull(..), true, Some(MOST_OUTLIVED + 1))?;
        let outlived = oldest
            .windows(2)
            .take_while(|pair| pair[1].0 < seen && !is_kept(pair));
        let mut to_delete: Vec<_> = outlived.map(|pair| pair[0].1.clone()).collect();

        // Each of these was replaced by the next one, and the first one here by the second.
        let mut aged = entries(QueryItem::RangeTo(..key(seen)), false, Some(1))?;
        let range = QueryItem::Range(key(seen)..key(cutoff));
        aged.extend(entries(range, true, Some(MOST_AGED))?);
        let gone = aged.windows(2).filter(|pair| !is_kept(pair));
        to_delete.extend(gone.map(|pair| pair[0].1.clone()));

        self.delete_pool_anchors(
            anchors_path,
            by_height_path,
            to_delete,
            transaction,
            platform_version,
        )
    }
}

fn with_height(entry: (Vec<u8>, Element)) -> Result<Entry, Error> {
    let height = <[u8; 8]>::try_from(entry.0.as_slice()).map_err(|_| {
        Error::Drive(DriveError::CorruptedDriveState(
            "the key of an anchor by height is no height".to_string(),
        ))
    })?;
    Ok((u64::from_be_bytes(height), entry))
}

#[cfg(test)]
mod tests {
    use crate::drive::shielded::paths::{
        SHIELDED_ANCHORS_BY_HEIGHT_KEY, SHIELDED_ANCHORS_IN_POOL_KEY,
    };
    use crate::drive::shielded::test_pools::{drive_with_pools, note, Pool, TOKEN_ID};
    use crate::drive::system::block_schedule::{BlockMarkV0, BlockMarks};
    use crate::drive::Drive;
    use dpp::version::PlatformVersion;
    use grovedb::query_result_type::QueryResultType;
    use grovedb::{PathQuery, Query};

    use super::{MOST_AGED, MOST_OUTLIVED};

    const RETAINED: u64 = 1000;

    fn mark(drive: &Drive, heights: &[u64]) {
        let marks = heights.iter().map(|height| BlockMarkV0 {
            time_ms: height * 1000,
            height: *height,
        });
        let marks = BlockMarks::V0(marks.collect());
        drive
            .store_block_marks(&marks, None, PlatformVersion::latest())
            .expect("expected to store the marks");
    }

    /// Lets a block at `height` change the pool, unless it is only to prune.
    fn run_block(drive: &Drive, pool: Pool, height: u64, tag: Option<u8>) {
        if let Some(tag) = tag {
            pool.append_note(drive, &note(tag));
            pool.record_anchor(drive, height);
        }
        let transaction = drive.grove.start_transaction();
        let version = PlatformVersion::latest();
        match pool {
            Pool::Credit => {
                drive.prune_shielded_pool_anchors(height, RETAINED, &transaction, version)
            }
            Pool::Token => drive.prune_token_shielded_pool_anchors(
                TOKEN_ID,
                height,
                RETAINED,
                &transaction,
                version,
            ),
        }
        .expect("expected to prune");
        drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .unwrap();
    }

    /// The heights of the anchors that are left, each of which has to be there as an anchor.
    fn heights(drive: &Drive, pool: Pool) -> Vec<u64> {
        let version = PlatformVersion::latest();
        let paths = [
            pool.tree_path(SHIELDED_ANCHORS_BY_HEIGHT_KEY),
            pool.tree_path(SHIELDED_ANCHORS_IN_POOL_KEY),
        ];
        let [by_height, anchors] = paths.map(|path| {
            let query = PathQuery::new_unsized(path, Query::new_range_full());
            let (found, _) = drive
                .grove_get_raw_path_query(
                    &query,
                    None,
                    QueryResultType::QueryKeyElementPairResultType,
                    &mut vec![],
                    &version.drive,
                )
                .unwrap();
            found.to_key_elements()
        });
        assert_eq!(by_height.len(), anchors.len());
        let heights = by_height.into_iter();
        heights
            .map(|(key, _)| u64::from_be_bytes(key.try_into().unwrap()))
            .collect()
    }

    #[test]
    fn should_keep_the_anchors_that_marked_blocks_began_with() {
        for pool in Pool::BOTH {
            let drive = drive_with_pools();
            mark(&drive, &[100, 200, 300, 310]);
            for (tag, height) in [(1, 90), (2, 99), (3, 100), (4, 250), (5, 400), (6, 1399)] {
                run_block(&drive, pool, height, Some(tag));
            }
            // 90 is not the newest at the start of any marked block, the next three are.
            assert_eq!(heights(&drive, pool), [99, 100, 250, 400, 1399]);
            run_block(&drive, pool, 1401, Some(7));
            // A thousand blocks ago 400 was the newest.
            assert_eq!(heights(&drive, pool), [99, 100, 250, 400, 1399, 1401]);
            // The first two marks are over.
            mark(&drive, &[300, 310, 1400]);
            run_block(&drive, pool, 1402, None);
            assert_eq!(heights(&drive, pool).len(), 6, "the pool did not change");
            run_block(&drive, pool, 1403, Some(8));
            assert_eq!(heights(&drive, pool), [250, 400, 1399, 1401, 1403]);
            // After a long pause all but the newest go, and what a mark keeps.
            mark(&drive, &[1400]);
            run_block(&drive, pool, 9000, Some(9));
            assert_eq!(heights(&drive, pool), [1399, 1403, 9000]);
        }
    }

    #[test]
    fn should_prune_what_the_generation_before_left() {
        let drive = drive_with_pools();
        let pool = Pool::Credit;
        for tag in 1..=20 {
            pool.append_note(&drive, &note(tag));
            pool.record_anchor(&drive, tag.into());
        }
        pool.append_note(&drive, &note(21));
        pool.record_anchor(&drive, 5000);
        for (tag, left) in [(22, 14), (23, 7), (24, 5)] {
            run_block(&drive, pool, 5000 + u64::from(tag), Some(tag));
            assert_eq!(heights(&drive, pool).len(), left);
        }
    }

    #[test]
    fn should_spread_what_a_long_pause_leaves_over_several_blocks() {
        let drive = drive_with_pools();
        let pool = Pool::Credit;
        for tag in 1..=120 {
            pool.append_note(&drive, &note(tag));
            pool.record_anchor(&drive, tag.into());
        }
        run_block(&drive, pool, 2000, Some(121));
        // The hundredth was replaced by the last one that the block looked at.
        assert_eq!(heights(&drive, pool).len(), 121 - (MOST_AGED - 1));
        run_block(&drive, pool, 2001, Some(122));
        assert_eq!(
            heights(&drive, pool).len(),
            122 - (MOST_AGED - 1) - MOST_OUTLIVED
        );
    }

    #[test]
    fn should_tell_how_long_an_anchor_stays() {
        for pool in Pool::BOTH {
            let drive = drive_with_pools();
            for (tag, height) in [(1, 90), (2, 99), (3, 250), (4, 400)] {
                run_block(&drive, pool, height, Some(tag));
            }
            let version = PlatformVersion::latest();
            let token = matches!(pool, Pool::Token).then_some(&TOKEN_ID);
            let anchors: Vec<_> = anchors_of(&drive, pool);
            let marks = |heights: &[u64]| {
                let marks = heights.iter().map(|height| BlockMarkV0 {
                    time_ms: height * 1000,
                    height: *height,
                });
                BlockMarks::V0(marks.collect())
            };
            let stays = |place: usize, until, marks: &BlockMarks| {
                let anchor = &anchors[place];
                drive
                    .has_pool_anchor_until(token, anchor, (until, RETAINED), Some(marks), version)
                    .unwrap()
            };
            let none = marks(&[]);
            assert!(stays(0, 1099, &none) && !stays(0, 1100, &none));
            assert!(stays(1, 1250, &none) && !stays(1, 1251, &none));
            assert!(stays(3, 1_000_000, &none), "the newest");
            assert!(stays(1, 5000, &marks(&[50, 200])));
            assert!(!stays(1, 5000, &marks(&[200, 300])), "its mark goes next");
            let unknown =
                drive.has_pool_anchor_until(token, &[9; 32], (1, RETAINED), Some(&none), version);
            assert!(!unknown.unwrap());
        }
    }

    fn anchors_of(drive: &Drive, pool: Pool) -> Vec<[u8; 32]> {
        let query = PathQuery::new_unsized(
            pool.tree_path(SHIELDED_ANCHORS_BY_HEIGHT_KEY),
            Query::new_range_full(),
        );
        let (found, _) = drive
            .grove_get_raw_path_query(
                &query,
                None,
                QueryResultType::QueryKeyElementPairResultType,
                &mut vec![],
                &PlatformVersion::latest().drive,
            )
            .unwrap();
        let entries = found.to_key_elements().into_iter();
        entries
            .map(|(_, element)| element.into_item_bytes().unwrap().try_into().unwrap())
            .collect()
    }
}
