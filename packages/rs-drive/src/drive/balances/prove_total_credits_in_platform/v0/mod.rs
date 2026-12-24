use crate::drive::balances::total_credits_in_platform_path_query;
use crate::drive::Drive;
use crate::error::Error;
use dpp::block::epoch::Epoch;
use dpp::version::PlatformVersion;

impl Drive {
    #[inline(always)]
    pub(super) fn prove_total_credits_in_platform_v0(
        &self,
        unpaid_epoch: &Epoch,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        self.grove_get_proved_path_query(
            &total_credits_in_platform_path_query(unpaid_epoch, platform_version)?,
            None,
            &mut vec![],
            &platform_version.drive,
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::drive::credit_pools::epochs::operations_factory::EpochOperations;
    use crate::drive::credit_pools::operations::update_unpaid_epoch_index_operation;
    use crate::drive::Drive;
    use crate::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
    use crate::util::batch::GroveDbOpBatch;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::block::epoch::Epoch;
    use dpp::core_subsidy::epoch_core_reward_credits_for_distribution::epoch_core_reward_credits_for_distribution;
    use dpp::version::PlatformVersion;

    #[test]
    fn should_prove_the_credits_a_client_adds_the_rewards_of_the_unpaid_epoch_to() {
        const HALVING_INTERVAL: u32 = 210_240;
        const EPOCH_START: u32 = 2_000;
        const CORE_HEIGHT: u32 = 2_500;

        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(None);
        drive
            .add_to_system_credits(1_000, None, platform_version)
            .expect("expected to add to the system credits");
        let unpaid_epoch = Epoch::new(3).expect("expected an epoch");
        let mut batch = GroveDbOpBatch::new();
        batch.push(unpaid_epoch.update_start_block_core_height_operation(EPOCH_START));
        batch.push(update_unpaid_epoch_index_operation(unpaid_epoch.index));
        drive
            .grove_apply_batch(batch, false, None, &platform_version.drive)
            .expect("expected to start the epoch");

        let proof = drive
            .prove_total_credits_in_platform(&unpaid_epoch, platform_version)
            .expect("expected a proof");
        let (root_hash, total_credits) = Drive::verify_total_credits_in_system(
            &proof,
            HALVING_INTERVAL,
            || panic!("only the first epoch needs the activation height"),
            CORE_HEIGHT,
            platform_version,
        )
        .expect("expected the proof to verify");

        assert_eq!(
            root_hash,
            drive
                .grove
                .root_hash(None, &platform_version.drive.grove_version)
                .unwrap()
                .expect("expected the root hash")
        );
        let rewards = epoch_core_reward_credits_for_distribution(
            EPOCH_START + 1,
            CORE_HEIGHT,
            HALVING_INTERVAL,
            platform_version,
        )
        .expect("expected the rewards");
        assert!(rewards > 0);
        assert_eq!(total_credits, 1_000 + rewards);
    }
}
