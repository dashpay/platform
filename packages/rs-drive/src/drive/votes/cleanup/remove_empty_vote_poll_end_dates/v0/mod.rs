use crate::drive::votes::paths::vote_end_date_queries_tree_path_vec;
use crate::drive::Drive;
use crate::error::Error;
use crate::query::VotePollsByEndDateDriveQuery;
use crate::util::common::encode::encode_u64;
use dpp::prelude::TimestampMillis;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    #[inline(always)]
    pub(super) fn remove_empty_vote_poll_end_dates_v0(
        &self,
        end_time: TimestampMillis,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let end_dates_path = vote_end_date_queries_tree_path_vec();
        for empty_end_time in VotePollsByEndDateDriveQuery::execute_no_proof_empty_end_times(
            end_time,
            limit,
            self,
            transaction,
            &mut vec![],
            platform_version,
        )? {
            self.grove_delete(
                end_dates_path.as_slice().into(),
                encode_u64(empty_end_time).as_slice(),
                transaction,
                &mut vec![],
                &platform_version.drive,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::drive::votes::paths::vote_end_date_queries_tree_path_vec;
    use crate::drive::Drive;
    use crate::util::common::encode::encode_u64;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use crate::util::test_helpers::{
        list_vote_poll_under_end_date, test_contested_vote_poll, vote_poll_end_dates,
    };
    use dpp::prelude::TimestampMillis;
    use dpp::version::PlatformVersion;
    use grovedb::TreeType;

    /// Every protocol version that selects the method
    fn versions() -> impl Iterator<Item = &'static PlatformVersion> {
        (14..=PlatformVersion::latest().protocol_version)
            .map(|version| PlatformVersion::get(version).expect("expected a protocol version"))
    }

    fn insert_empty_end_date(
        drive: &Drive,
        end_date: TimestampMillis,
        platform_version: &PlatformVersion,
    ) {
        drive
            .grove_insert_empty_tree(
                vote_end_date_queries_tree_path_vec().as_slice().into(),
                encode_u64(end_date).as_slice(),
                TreeType::NormalTree,
                None,
                None,
                &mut vec![],
                &platform_version.drive,
            )
            .expect("expected to insert an empty end date");
    }

    fn end_dates(drive: &Drive, platform_version: &PlatformVersion) -> Vec<TimestampMillis> {
        vote_poll_end_dates(drive, platform_version)
            .into_keys()
            .collect()
    }

    /// The end date of a vote poll stays and takes a slot of the limit, an empty one due after
    /// `end_time` stays, and the one at `end_time` goes
    #[test]
    fn should_remove_the_empty_end_dates_among_the_first_due() {
        for platform_version in versions() {
            let drive = setup_drive_with_initial_state_structure(Some(platform_version));
            for empty_end_date in [10, 30, 40, 50] {
                insert_empty_end_date(&drive, empty_end_date, platform_version);
            }
            list_vote_poll_under_end_date(
                &drive,
                test_contested_vote_poll("quantum"),
                20,
                None,
                platform_version,
            );

            for (end_time, limit, left) in [
                (40, 3, vec![20, 40, 50]),
                (40, 3, vec![20, 50]),
                (40, 3, vec![20, 50]),
            ] {
                drive
                    .remove_empty_vote_poll_end_dates(end_time, limit, None, platform_version)
                    .expect("expected to remove the empty end dates");
                assert_eq!(end_dates(&drive, platform_version), left);
            }
        }
    }

    #[test]
    fn should_remove_nothing_when_no_end_date_is_stored() {
        for platform_version in versions() {
            let drive = setup_drive_with_initial_state_structure(Some(platform_version));
            let root_hash = || {
                drive
                    .grove
                    .root_hash(None, &platform_version.drive.grove_version)
                    .unwrap()
                    .expect("expected the root hash")
            };
            let before = root_hash();

            drive
                .remove_empty_vote_poll_end_dates(1_000, 10, None, platform_version)
                .expect("expected to remove nothing");

            assert_eq!(root_hash(), before);
        }
    }
}
