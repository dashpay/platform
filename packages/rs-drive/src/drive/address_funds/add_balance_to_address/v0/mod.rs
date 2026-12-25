use crate::drive::constants::AVERAGE_BALANCE_SIZE;
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use crate::util::grove_operations::{BatchInsertApplyType, QueryTarget};
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use grovedb::{TransactionArg, TreeType};
use platform_version::version::PlatformVersion;

/// Average size of nonce stored with balance (8 bytes for u64)
const AVERAGE_NONCE_SIZE: u32 = 8;

impl Drive {
    /// Version 0 implementation of adding a balance for an address.
    /// This operation directly adds the balance for the address.
    /// The nonce stays the same. If there is no address the nonce becomes 0.
    ///
    /// # Parameters
    /// * `address`: The platform address
    /// * `amount_to_add`: The balance value to add
    /// * `estimated_costs_only_with_layer_info`: If `Some`, only estimates costs without applying.
    /// * `transaction`: The database transaction.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    /// * `Ok(Vec<LowLevelDriveOperation>)` - The operations to add balance.
    /// * `Err(Error)` if the operation fails.
    pub(super) fn add_balance_to_address_operations_v0(
        &self,
        address: PlatformAddress,
        amount_to_add: Credits,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let path = Drive::clear_addresses_path();
        let key = address.to_bytes();

        let apply_type = if let Some(estimated_costs_only_with_layer_info) =
            estimated_costs_only_with_layer_info
        {
            Self::add_estimation_costs_for_address_balance_update(
                estimated_costs_only_with_layer_info,
                &platform_version.drive,
            )?;
            // CLEAR_ADDRESS_POOL is a sum tree containing ItemWithSumItem elements
            BatchInsertApplyType::StatelessBatchInsert {
                in_tree_type: TreeType::SumTree,
                target: QueryTarget::QueryTargetValue(AVERAGE_NONCE_SIZE + AVERAGE_BALANCE_SIZE),
            }
        } else {
            BatchInsertApplyType::StatefulBatchInsert
        };

        let mut drive_operations = vec![];
        self.batch_keep_item_insert_sum_item_or_add_to_if_already_exists::<[u8; 4]>(
            &path,
            key.as_slice(),
            amount_to_add,
            0u32.to_be_bytes(),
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
    use crate::util::batch::drive_op_batch::{AddressFundsOperationType, DriveOperation};
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::address_funds::PlatformAddress;
    use dpp::block::block_info::BlockInfo;
    use dpp::fee::Credits;
    use dpp::version::PlatformVersion;

    /// The storage fee of a balance written to `address`, which holds nothing yet.
    fn storage_fee_of_a_new_address(
        address: PlatformAddress,
        platform_version: &PlatformVersion,
    ) -> Credits {
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        drive
            .apply_drive_operations(
                vec![DriveOperation::AddressFundsOperation(
                    AddressFundsOperationType::AddBalanceToAddress {
                        address,
                        balance_to_add: 1_000_000_000,
                    },
                )],
                true,
                &BlockInfo::default(),
                None,
                platform_version,
            )
            .expect("expected to add the balance")
            .storage_fee
    }

    /// What an `Unshield` is charged, flat, for the balance it writes: the allowance of its
    /// protocol version at the full storage rate.
    fn unshield_address_allowance(platform_version: &PlatformVersion) -> Credits {
        let storage = &platform_version.fee_version.storage;
        platform_version
            .drive_abci
            .validation_and_processing
            .event_constants
            .shielded_unshield_address_storage_bytes
            * (storage.storage_disk_usage_credit_per_byte
                + storage.storage_processing_credit_per_byte)
    }

    /// The pool pays an unshield's flat fee and the storage written is booked from it first,
    /// so the allowance has to cover the largest balance write there is: a new address of the
    /// type with the longest key.
    #[test]
    fn should_cover_a_balance_written_to_a_new_address_with_the_unshield_allowance() {
        let platform_version = PlatformVersion::latest();
        let allowance = unshield_address_allowance(platform_version);
        for address in [
            PlatformAddress::P2pkh([1; 20]),
            PlatformAddress::P2sh([1; 20]),
            PlatformAddress::P2pqkh([1; 32]),
            PlatformAddress::P2pqsh([1; 32]),
        ] {
            let storage_fee = storage_fee_of_a_new_address(address, platform_version);
            assert!(
                storage_fee <= allowance,
                "{address:?} takes {storage_fee} of storage, the allowance is {allowance}"
            );
        }
    }

    /// PROTOCOL_VERSION_15: the address types of the shipped version have a 21 byte key, and
    /// its allowance covers them as it did.
    #[test]
    fn should_cover_a_balance_written_to_a_new_address_with_the_unshield_allowance_protocol_version_15(
    ) {
        let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
        let allowance = unshield_address_allowance(platform_version);
        for address in [
            PlatformAddress::P2pkh([1; 20]),
            PlatformAddress::P2sh([1; 20]),
        ] {
            let storage_fee = storage_fee_of_a_new_address(address, platform_version);
            assert!(
                storage_fee <= allowance,
                "{address:?} takes {storage_fee} of storage, the allowance is {allowance}"
            );
        }
    }
}
