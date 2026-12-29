use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;

use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Generation 0 with the operations of generation 1.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::drive::identity::update) fn remove_from_identity_balance_v1(
        &self,
        identity_id: [u8; 32],
        balance_to_remove: Credits,
        block_info: &BlockInfo,
        apply: bool,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        let mut estimated_costs_only_with_layer_info = (!apply).then(EstimatedLayers::new);

        let batch_operations = self.remove_from_identity_balance_operations_v1(
            identity_id,
            balance_to_remove,
            &mut estimated_costs_only_with_layer_info,
            transaction,
            platform_version,
        )?;

        let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];
        self.apply_batch_low_level_drive_operations(
            estimated_costs_only_with_layer_info,
            transaction,
            batch_operations,
            &mut drive_operations,
            &platform_version.drive,
        )?;
        let fees = self.calculate_fee(
            None,
            Some(drive_operations),
            &block_info.epoch,
            platform_version,
        )?;
        Ok(fees)
    }

    /// Generation 1 (protocol version 16) is generation 0, except that an estimate of removing
    /// nothing is that of removing one credit. An estimate starts from the largest balance there
    /// can be, which no balance write accepts, so generation 0 fails to estimate a removal of
    /// nothing, which it applies.
    pub(in crate::drive::identity::update) fn remove_from_identity_balance_operations_v1(
        &self,
        identity_id: [u8; 32],
        balance_to_remove: Credits,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let balance_to_remove = if estimated_costs_only_with_layer_info.is_some() {
            balance_to_remove.max(1)
        } else {
            balance_to_remove
        };

        self.remove_from_identity_balance_operations_v0(
            identity_id,
            balance_to_remove,
            estimated_costs_only_with_layer_info,
            transaction,
            platform_version,
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::drive::Drive;
    use crate::error::identity::IdentityError;
    use crate::error::Error;
    use crate::fees::op::LowLevelDriveOperation;
    use crate::util::estimated_layers::EstimatedLayers;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use crate::util::test_helpers::test_utils::identities::create_test_identity;
    use dpp::balances::credits::MAX_CREDITS;
    use dpp::block::block_info::BlockInfo;
    use dpp::fee::fee_result::FeeResult;
    use dpp::fee::Credits;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::version::PlatformVersion;

    const BALANCE: Credits = 1_000;

    /// The latest protocol version with `generation` of the removal: comparing generations this
    /// way leaves out what other changes of a protocol version do to a fee.
    fn with_generation(generation: u16) -> PlatformVersion {
        let mut platform_version = PlatformVersion::latest().clone();
        platform_version
            .drive
            .methods
            .identity
            .update
            .remove_from_identity_balance = generation;
        platform_version
    }

    /// A drive at `platform_version` and an identity holding [`BALANCE`]
    fn drive_with_identity(platform_version: &PlatformVersion) -> (Drive, [u8; 32]) {
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let identity = create_test_identity(&drive, [7; 32], Some(7), None, platform_version)
            .expect("expected to create an identity");
        let identity_id = identity.id().to_buffer();
        drive
            .add_to_identity_balance(
                identity_id,
                BALANCE,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to add to the balance");
        (drive, identity_id)
    }

    fn remove(
        drive: &Drive,
        identity_id: [u8; 32],
        credits: Credits,
        apply: bool,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        drive.remove_from_identity_balance(
            identity_id,
            credits,
            &BlockInfo::default(),
            apply,
            None,
            platform_version,
        )
    }

    fn operations(
        drive: &Drive,
        identity_id: [u8; 32],
        credits: Credits,
        apply: bool,
        platform_version: &PlatformVersion,
    ) -> Vec<LowLevelDriveOperation> {
        drive
            .remove_from_identity_balance_operations(
                identity_id,
                credits,
                &mut (!apply).then(EstimatedLayers::new),
                None,
                platform_version,
            )
            .expect("expected the operations of the removal")
    }

    fn balance(drive: &Drive, identity_id: [u8; 32], platform_version: &PlatformVersion) -> u64 {
        drive
            .fetch_identity_balance(identity_id, None, platform_version)
            .expect("expected to fetch the balance")
            .expect("expected a balance")
    }

    #[test]
    fn should_estimate_removing_nothing_as_removing_one_credit() {
        let platform_version = PlatformVersion::latest();
        let (drive, identity_id) = drive_with_identity(platform_version);

        let nothing = remove(&drive, identity_id, 0, false, platform_version)
            .expect("expected to estimate removing nothing");
        let one = remove(&drive, identity_id, 1, false, platform_version)
            .expect("expected to estimate removing one credit");

        assert_eq!(nothing, one);
        assert!(nothing.processing_fee > 0);
        assert_eq!(
            operations(&drive, identity_id, 0, false, platform_version),
            operations(&drive, identity_id, 1, false, platform_version),
        );
    }

    #[test]
    fn should_keep_failing_to_estimate_removing_nothing_at_protocol_version_15() {
        let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
        let (drive, identity_id) = drive_with_identity(platform_version);

        let result = remove(&drive, identity_id, 0, false, platform_version);

        assert!(
            matches!(
                result,
                Err(Error::Identity(IdentityError::CriticalBalanceOverflow(_)))
            ),
            "got {result:?}"
        );
    }

    #[test]
    fn should_estimate_and_apply_other_amounts_as_protocol_version_15() {
        let generation_0 = with_generation(
            PlatformVersion::get(15)
                .expect("expected protocol version 15")
                .drive
                .methods
                .identity
                .update
                .remove_from_identity_balance,
        );
        let latest = PlatformVersion::latest();

        for (credits, apply) in [
            (1, false),
            (10, false),
            (MAX_CREDITS, false),
            (1, true),
            (10, true),
            (BALANCE, true),
        ] {
            let (drive_0, identity_id) = drive_with_identity(&generation_0);
            let (drive_latest, _) = drive_with_identity(latest);

            assert_eq!(
                operations(&drive_latest, identity_id, credits, apply, latest),
                operations(&drive_0, identity_id, credits, apply, &generation_0),
                "operations for {credits}, applied: {apply}"
            );
            assert_eq!(
                remove(&drive_latest, identity_id, credits, apply, latest)
                    .expect("expected to remove"),
                remove(&drive_0, identity_id, credits, apply, &generation_0)
                    .expect("expected to remove"),
                "fee for {credits}, applied: {apply}"
            );
            assert_eq!(
                balance(&drive_latest, identity_id, latest),
                if apply { BALANCE - credits } else { BALANCE }
            );
        }
    }

    #[test]
    fn should_refuse_to_estimate_or_apply_more_than_the_balance() {
        let platform_version = PlatformVersion::latest();
        let (drive, identity_id) = drive_with_identity(platform_version);

        for (credits, apply) in [(MAX_CREDITS + 1, false), (BALANCE + 1, true)] {
            let result = remove(&drive, identity_id, credits, apply, platform_version);
            assert!(
                matches!(
                    result,
                    Err(Error::Identity(IdentityError::IdentityInsufficientBalance(
                        _
                    )))
                ),
                "{credits}, applied: {apply}: got {result:?}"
            );
        }
    }

    #[test]
    fn should_leave_the_balance_as_it_is_when_applying_a_removal_of_nothing() {
        let platform_version = PlatformVersion::latest();
        let (drive, identity_id) = drive_with_identity(platform_version);

        let estimated = remove(&drive, identity_id, 0, false, platform_version)
            .expect("expected to estimate removing nothing");
        let applied = remove(&drive, identity_id, 0, true, platform_version)
            .expect("expected to apply a removal of nothing");

        assert_eq!(balance(&drive, identity_id, platform_version), BALANCE);
        assert!(
            estimated.processing_fee >= applied.processing_fee
                && estimated.storage_fee >= applied.storage_fee,
            "the estimate {estimated:?} covers what applying costs, {applied:?}"
        );
    }
}
