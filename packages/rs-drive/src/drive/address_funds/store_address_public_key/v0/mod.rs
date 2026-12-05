use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use crate::util::grove_operations::{BatchInsertApplyType, QueryTarget};
use crate::util::object_size_info::PathKeyElementInfo::PathKeyElement;
use dpp::address_funds::{AddressPublicKey, PlatformAddress};
use grovedb::{Element, TransactionArg, TreeType};
use platform_version::version::PlatformVersion;

impl Drive {
    /// Version 0 implementation of storing the public key of an address.
    pub(super) fn store_address_public_key_operations_v0(
        &self,
        address: PlatformAddress,
        public_key: AddressPublicKey,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        // The witness that carried the key was verified against the address before this is
        // reached, so a key of another address means the caller is wrong, not the spender.
        // This is the guard a witness that leaves its key out relies on: it is verified with
        // the stored key, which is not hashed to the address again, so nothing but a key that
        // hashes to its address may ever be written here. The spender paid for this hash
        // when the witness was verified; it is not metered a second time.
        if public_key.address() != address {
            return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                "the public key to store does not hash to its address",
            )));
        }

        let element = Element::new_item(public_key.to_storage_bytes());

        let apply_type = if let Some(estimated_costs_only_with_layer_info) =
            estimated_costs_only_with_layer_info
        {
            Self::add_estimation_costs_for_address_public_key_insert(
                estimated_costs_only_with_layer_info,
                &platform_version.drive,
            )?;
            BatchInsertApplyType::StatelessBatchInsert {
                in_tree_type: TreeType::NormalTree,
                target: QueryTarget::QueryTargetValue(
                    element.serialized_size(&platform_version.drive.grove_version)? as u32,
                ),
            }
        } else {
            BatchInsertApplyType::StatefulBatchInsert
        };

        let mut drive_operations = vec![];
        self.batch_insert_if_not_exists::<0>(
            PathKeyElement((
                Drive::address_public_keys_path(),
                address.to_bytes(),
                element,
            )),
            apply_type,
            transaction,
            &mut drive_operations,
            &platform_version.drive,
        )?;
        Ok(drive_operations)
    }
}

#[cfg(test)]
mod tests {
    use crate::drive::Drive;
    use crate::error::drive::DriveError;
    use crate::error::Error;
    use crate::fees::op::LowLevelDriveOperation;
    use crate::util::batch::drive_op_batch::{AddressFundsOperationType, DriveOperation};
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::address_funds::{AddressPublicKey, PlatformAddress};
    use dpp::block::block_info::BlockInfo;
    use dpp::fee::fee_result::FeeResult;
    use dpp::identity::KeyType;
    use dpp::version::PlatformVersion;

    fn ml_dsa_65_key(seed: u8) -> AddressPublicKey {
        AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &[seed; 32])
            .expect("expected a public key")
    }

    fn store(drive: &Drive, public_key: &AddressPublicKey) -> FeeResult {
        let platform_version = PlatformVersion::latest();
        drive
            .apply_drive_operations(
                vec![DriveOperation::AddressFundsOperation(
                    AddressFundsOperationType::StoreAddressPublicKey {
                        address: public_key.address(),
                        public_key: public_key.clone(),
                    },
                )],
                true,
                &BlockInfo::default(),
                None,
                platform_version,
            )
            .expect("expected to store the public key")
    }

    #[test]
    fn should_store_a_public_key_once_and_charge_its_storage_once() {
        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(None);
        let public_key = ml_dsa_65_key(7);
        let address = public_key.address();

        let first = store(&drive, &public_key);
        // The key type, the 1,952 bytes of the key and the 33 byte address it is stored
        // under, at the least.
        let bytes_per_credit = platform_version
            .fee_version
            .storage
            .storage_disk_usage_credit_per_byte;
        assert!(
            first.storage_fee >= (1 + 1952 + 33) * bytes_per_credit,
            "{}",
            first.storage_fee
        );

        let stored = drive
            .fetch_address_public_keys([&address], None, platform_version)
            .expect("expected to read the stored key");
        assert_eq!(stored, [(address, public_key.clone())].into());

        // Asking again writes nothing and charges no storage.
        let root_hash = drive
            .grove
            .root_hash(None, &platform_version.drive.grove_version)
            .unwrap()
            .expect("root hash");
        let second = store(&drive, &public_key);
        assert_eq!(second.storage_fee, 0);
        assert_eq!(
            drive
                .grove
                .root_hash(None, &platform_version.drive.grove_version)
                .unwrap()
                .expect("root hash"),
            root_hash
        );
    }

    #[test]
    fn should_estimate_the_storage_of_a_public_key_without_writing_it() {
        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(None);
        let public_key = ml_dsa_65_key(7);
        let address = public_key.address();

        let estimated = drive
            .apply_drive_operations(
                vec![DriveOperation::AddressFundsOperation(
                    AddressFundsOperationType::StoreAddressPublicKey {
                        address,
                        public_key: public_key.clone(),
                    },
                )],
                false,
                &BlockInfo::default(),
                None,
                platform_version,
            )
            .expect("expected to estimate");
        assert!(drive
            .fetch_address_public_keys([&address], None, platform_version)
            .expect("expected to read the stored keys")
            .is_empty());

        // The estimate covers what storing the key then costs.
        let applied = store(&drive, &public_key);
        assert!(
            estimated.storage_fee >= applied.storage_fee,
            "estimated {} applied {}",
            estimated.storage_fee,
            applied.storage_fee
        );
    }

    #[test]
    fn should_refuse_to_store_a_public_key_under_another_address() {
        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(None);
        let result: Result<Vec<LowLevelDriveOperation>, Error> = drive
            .store_address_public_key_operations(
                PlatformAddress::P2pqkh([1; 32]),
                ml_dsa_65_key(7),
                &mut None,
                None,
                platform_version,
            );
        assert!(matches!(
            result,
            Err(Error::Drive(DriveError::CorruptedCodeExecution(_)))
        ));
    }

    #[test]
    fn should_not_be_active_before_protocol_version_16() {
        let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
        let drive = setup_drive_with_initial_state_structure(None);
        let public_key = ml_dsa_65_key(7);
        let result = drive.store_address_public_key_operations(
            public_key.address(),
            public_key,
            &mut None,
            None,
            platform_version,
        );
        assert!(matches!(
            result,
            Err(Error::Drive(DriveError::VersionNotActive { .. }))
        ));
    }
}
