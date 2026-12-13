use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::identity::Identity;
use dpp::version::PlatformVersion;

use grovedb::TransactionArg;

mod v0;

impl Drive {
    /// Adds a identity by inserting a new identity subtree structure to the `Identities` subtree.
    pub fn add_new_identity(
        &self,
        identity: Identity,
        is_masternode_identity: bool,
        block_info: &BlockInfo,
        apply: bool,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        match platform_version
            .drive
            .methods
            .identity
            .insert
            .add_new_identity
        {
            0 => self.add_new_identity_v0(
                identity,
                is_masternode_identity,
                block_info,
                apply,
                transaction,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "add_new_identity".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }

    /// Adds identity creation operations to drive operations
    #[allow(clippy::too_many_arguments)]
    pub fn add_new_identity_add_to_operations(
        &self,
        identity: Identity,
        is_masternode_identity: bool,
        block_info: &BlockInfo,
        apply: bool,
        previous_batch_operations: &mut Option<&mut Vec<LowLevelDriveOperation>>,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive
            .methods
            .identity
            .insert
            .add_new_identity
        {
            0 => self.add_new_identity_add_to_operations_v0(
                identity,
                is_masternode_identity,
                block_info,
                apply,
                previous_batch_operations,
                transaction,
                drive_operations,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "add_new_identity_add_to_operations".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }

    #[allow(clippy::too_many_arguments)]
    /// The operations needed to create an identity
    pub fn add_new_identity_operations(
        &self,
        identity: Identity,
        is_masternode_identity: bool,
        block_info: &BlockInfo,
        previous_batch_operations: &mut Option<&mut Vec<LowLevelDriveOperation>>,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        match platform_version
            .drive
            .methods
            .identity
            .insert
            .add_new_identity
        {
            0 => self.add_new_identity_operations_v0(
                identity,
                is_masternode_identity,
                block_info,
                previous_batch_operations,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "add_new_identity_operations".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::util::test_helpers::setup::setup_drive;
    use dpp::identity::Identity;

    use dpp::block::block_info::BlockInfo;
    use dpp::fee::fee_result::FeeResult;
    use dpp::identity::accessors::IdentityGettersV0;

    use dpp::version::PlatformVersion;

    #[test]
    fn test_insert_and_fetch_identity_first_version() {
        let platform_version = PlatformVersion::first();
        let expected_fee_result = FeeResult {
            storage_fee: 128871000,
            processing_fee: 2330320,
            ..Default::default()
        };

        test_insert_and_fetch_identity(true, platform_version, expected_fee_result);
    }

    #[test]
    fn test_insert_and_fetch_identity_latest_version() {
        let platform_version = PlatformVersion::latest();
        let expected_fee_result = FeeResult {
            storage_fee: 128871000,
            // 2 extra loaded bytes because the token tree is no longer empty
            // these 2 loaded bytes cost 20 credits each.
            // From protocol version 16 a unique key also pays for the hash it is found by:
            // 3 of the 5 random keys are of a unique type, 11_000 credits each.
            processing_fee: 2363360,
            ..Default::default()
        };

        test_insert_and_fetch_identity(true, platform_version, expected_fee_result);
    }

    #[test]
    fn test_insert_identity_estimated_costs_first_version() {
        let platform_version = PlatformVersion::first();
        let expected_fee_result = FeeResult {
            storage_fee: 128871000,
            processing_fee: 11764980,
            ..Default::default()
        };

        test_insert_and_fetch_identity(false, platform_version, expected_fee_result);
    }

    #[test]
    fn test_insert_identity_estimated_costs_latest_version() {
        let platform_version = PlatformVersion::latest();
        // Grove version 4 sizes the replaced root key of the balances sum
        // tree as a sum tree, 9 replaced bytes (3_600 credits) above the
        // first version's plain-tree sizing. From protocol version 16 a unique key
        // also pays for the hash it is found by: 3 of the 5 random keys are of a
        // unique type, 11_000 credits each.
        let expected_fee_result = FeeResult {
            storage_fee: 128871000,
            processing_fee: 11801580,
            ..Default::default()
        };

        test_insert_and_fetch_identity(false, platform_version, expected_fee_result);
    }

    fn test_insert_and_fetch_identity(
        apply: bool,
        platform_version: &PlatformVersion,
        expected_fee_result: FeeResult,
    ) {
        let drive = setup_drive(None);

        let transaction = drive.grove.start_transaction();

        drive
            .create_initial_state_structure(Some(&transaction), platform_version)
            .expect("expected to create root tree successfully");

        let identity = Identity::random_identity(5, Some(12345), platform_version)
            .expect("expected a random identity");

        let fee_result = drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                apply,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to insert identity");

        if apply {
            let fetched_identity = drive
                .fetch_full_identity(
                    identity.id().to_buffer(),
                    Some(&transaction),
                    platform_version,
                )
                .expect("should fetch an identity")
                .expect("should have an identity");
            assert_eq!(identity, fetched_identity);
        }
        assert_eq!(fee_result, expected_fee_result);
    }

    #[test]
    fn should_fail_to_insert_duplicate_non_masternode_identity() {
        use crate::error::identity::IdentityError;
        use crate::error::Error;

        let platform_version = PlatformVersion::latest();
        let drive = setup_drive(None);

        let transaction = drive.grove.start_transaction();

        drive
            .create_initial_state_structure(Some(&transaction), platform_version)
            .expect("expected to create root tree successfully");

        let identity = Identity::random_identity(5, Some(12345), platform_version)
            .expect("expected a random identity");

        // Insert the identity the first time
        drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to insert identity");

        // Inserting the same non-masternode identity again should fail
        let result = drive.add_new_identity(
            identity,
            false,
            &BlockInfo::default(),
            true,
            Some(&transaction),
            platform_version,
        );

        assert!(matches!(
            result,
            Err(Error::Identity(IdentityError::IdentityAlreadyExists(_)))
        ));
    }

    #[test]
    fn should_succeed_reinserting_masternode_identity_and_reenable_keys() {
        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;

        let platform_version = PlatformVersion::latest();
        let drive = setup_drive(None);

        let transaction = drive.grove.start_transaction();

        drive
            .create_initial_state_structure(Some(&transaction), platform_version)
            .expect("expected to create root tree successfully");

        let identity = Identity::random_identity(5, Some(12345), platform_version)
            .expect("expected a random identity");

        // Insert as masternode identity
        drive
            .add_new_identity(
                identity.clone(),
                true,
                &BlockInfo::default(),
                true,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to insert identity");

        // Disable all keys to simulate a masternode being removed
        let key_ids: Vec<dpp::identity::KeyID> = identity.public_keys().keys().copied().collect();
        drive
            .disable_identity_keys(
                identity.id().to_buffer(),
                key_ids.clone(),
                1000, // disable_at timestamp
                &BlockInfo::default(),
                true,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to disable keys");

        // Verify keys are disabled before re-insertion
        let fetched_keys_before = drive
            .fetch_all_identity_keys(
                identity.id().to_buffer(),
                Some(&transaction),
                platform_version,
            )
            .expect("expected to fetch keys");
        for key in fetched_keys_before.values() {
            assert!(
                key.is_disabled(),
                "key {} should be disabled before re-insertion",
                key.id()
            );
        }

        // Reinserting the same masternode identity should succeed and re-enable keys
        let result = drive.add_new_identity(
            identity.clone(),
            true,
            &BlockInfo::default(),
            true,
            Some(&transaction),
            platform_version,
        );

        assert!(result.is_ok());

        // Verify keys are re-enabled after reinsertion
        let fetched_keys_after = drive
            .fetch_all_identity_keys(
                identity.id().to_buffer(),
                Some(&transaction),
                platform_version,
            )
            .expect("expected to fetch keys");

        assert_eq!(fetched_keys_after.len(), 5);
        for key in fetched_keys_after.values() {
            assert!(
                !key.is_disabled(),
                "key {} should be re-enabled after masternode re-insertion",
                key.id()
            );
        }
    }
}
