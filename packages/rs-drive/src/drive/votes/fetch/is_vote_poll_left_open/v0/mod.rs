use crate::drive::votes::paths::{
    vote_contested_resource_end_date_queries_at_time_tree_path_vec, VOTE_POLLS_LEFT_OPEN_END_DATE,
};
use crate::drive::Drive;
use crate::error::Error;
use crate::util::grove_operations::DirectQueryType;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    #[inline(always)]
    pub(super) fn is_vote_poll_left_open_v0(
        &self,
        vote_poll_id: Identifier,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        self.grove_has_raw(
            vote_contested_resource_end_date_queries_at_time_tree_path_vec(
                VOTE_POLLS_LEFT_OPEN_END_DATE,
            )
            .as_slice()
            .into(),
            vote_poll_id.as_slice(),
            DirectQueryType::StatefulDirectQuery,
            transaction,
            &mut vec![],
            &platform_version.drive,
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::drive::votes::paths::VOTE_POLLS_LEFT_OPEN_END_DATE;
    use crate::drive::Drive;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use crate::util::test_helpers::{list_vote_poll_under_end_date, test_contested_vote_poll};
    use dpp::identifier::Identifier;
    use dpp::version::PlatformVersion;
    use grovedb::TransactionArg;

    fn is_left_open(
        drive: &Drive,
        vote_poll_id: Identifier,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> bool {
        drive
            .is_vote_poll_left_open(vote_poll_id, transaction, platform_version)
            .expect("expected to read whether the vote poll was left open")
    }

    /// Protocol version 15 is the first to leave a vote poll open
    #[test]
    fn should_tell_a_vote_poll_left_open_from_one_due_and_from_none() {
        for platform_version in [
            PlatformVersion::get(15).expect("expected protocol version 15"),
            PlatformVersion::latest(),
        ] {
            let drive = setup_drive_with_initial_state_structure(Some(platform_version));
            let [left_open, due, unknown] = ["open", "due", "unknown"].map(|label| {
                let vote_poll = test_contested_vote_poll(label);
                let id = vote_poll
                    .unique_id(platform_version)
                    .expect("expected the vote poll's id");
                (vote_poll, id)
            });

            // No end date is stored yet, the left open one included
            assert!(!is_left_open(&drive, left_open.1, None, platform_version));

            let transaction = drive.grove.start_transaction();
            for (vote_poll, end_date) in
                [(left_open.0, VOTE_POLLS_LEFT_OPEN_END_DATE), (due.0, 1_000)]
            {
                list_vote_poll_under_end_date(
                    &drive,
                    vote_poll,
                    end_date,
                    Some(&transaction),
                    platform_version,
                );
            }

            for (id, expected) in [(left_open.1, true), (due.1, false), (unknown.1, false)] {
                assert_eq!(
                    is_left_open(&drive, id, Some(&transaction), platform_version),
                    expected
                );
            }
            assert!(
                !is_left_open(&drive, left_open.1, None, platform_version),
                "the committed state lists nothing"
            );
        }
    }
}
