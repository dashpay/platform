use crate::drive::balances::TOTAL_SYSTEM_CREDITS_STORAGE_KEY;
use crate::drive::system::misc_path;
use crate::drive::Drive;
use crate::error::Error;
use crate::util::grove_operations::DirectQueryType;
use dpp::fee::Credits;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    #[inline(always)]
    pub(super) fn fetch_total_system_credits_v0(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Credits>, Error> {
        self.grove_get_raw_value_u64_from_encoded_var_vec(
            (&misc_path()).into(),
            TOTAL_SYSTEM_CREDITS_STORAGE_KEY,
            DirectQueryType::StatefulDirectQuery,
            transaction,
            &mut vec![],
            &platform_version.drive,
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::util::test_helpers::setup::{setup_drive, setup_drive_with_initial_state_structure};
    use dpp::version::PlatformVersion;

    #[test]
    fn should_fetch_the_total_credits_of_the_transaction_and_of_the_committed_state() {
        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        drive
            .add_to_system_credits(1_000, None, platform_version)
            .expect("expected to add to the system credits");
        let transaction = drive.grove.start_transaction();
        drive
            .remove_from_system_credits(1, Some(&transaction), platform_version)
            .expect("expected to remove from the system credits");

        for (transaction, expected) in [(Some(&transaction), 999), (None, 1_000)] {
            assert_eq!(
                drive
                    .fetch_total_system_credits(transaction, platform_version)
                    .expect("expected to fetch the total credits"),
                Some(expected)
            );
        }
    }

    #[test]
    fn should_fetch_no_total_credits_from_a_state_that_holds_none() {
        let platform_version = PlatformVersion::latest();
        let drive = setup_drive(None);

        assert_eq!(
            drive
                .fetch_total_system_credits(None, platform_version)
                .expect("expected to fetch the total credits"),
            None
        );
    }
}
