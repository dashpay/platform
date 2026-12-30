use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use crate::util::storage_flags::StorageFlags;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::DataContract;
use dpp::fee::fee_result::FeeResult;
use dpp::version::PlatformVersion;
use grovedb::{Element, TransactionArg};

impl Drive {
    /// Generation 4: generation 3, and a contract whose config declares fee shares
    /// (`config.feeShares`) also gets its fee shares tree, under key `80` of the contract's
    /// other tree (`[64, id, 2]`): one holding per allocation, the empty tree of the offers and
    /// what the shareholders were paid out, 0. A contract that declares none is inserted as by
    /// generation 3, operation for operation.
    #[inline(always)]
    pub(super) fn insert_contract_v4(
        &self,
        contract: &DataContract,
        block_info: BlockInfo,
        apply: bool,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];

        let contract_element =
            Self::contract_element_for_insert_v1(contract, &block_info, platform_version)?;

        let mut estimated_costs_only_with_layer_info = (!apply).then(EstimatedLayers::new);
        let batch_operations = self.insert_contract_operations_v4(
            contract_element,
            contract,
            &block_info,
            &mut estimated_costs_only_with_layer_info,
            transaction,
            platform_version,
        )?;
        self.apply_batch_low_level_drive_operations(
            estimated_costs_only_with_layer_info,
            transaction,
            batch_operations,
            &mut drive_operations,
            &platform_version.drive,
        )?;

        self.calculate_fee(
            None,
            Some(drive_operations),
            &block_info.epoch,
            platform_version,
        )
    }

    /// The operations for adding a contract, appended to `drive_operations`.
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn insert_contract_add_operations_v4(
        &self,
        contract_element: Element,
        contract: &DataContract,
        block_info: &BlockInfo,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let batch_operations = self.insert_contract_operations_v4(
            contract_element,
            contract,
            block_info,
            estimated_costs_only_with_layer_info,
            transaction,
            platform_version,
        )?;
        drive_operations.extend(batch_operations);
        Ok(())
    }

    /// The generation 3 operations, then the fee shares tree of a contract that declares fee
    /// shares.
    ///
    /// An update is estimated through here, as an insertion. For a contract whose fee shares
    /// tree exists that prices the tree again, which no applied update writes: the estimate
    /// is then above the fee, never below it.
    fn insert_contract_operations_v4(
        &self,
        contract_element: Element,
        contract: &DataContract,
        block_info: &BlockInfo,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        // Read before the element moves, and only for a contract that declares fee shares, so
        // that every other contract goes through generation 3 untouched.
        let fee_shares = contract.config().fee_shares();
        let storage_flags = match fee_shares {
            Some(_) => StorageFlags::map_some_element_flags_ref(contract_element.get_flags())?,
            None => None,
        };

        let mut operations = vec![];
        self.insert_contract_add_operations_v3(
            contract_element,
            contract,
            block_info,
            estimated_costs_only_with_layer_info,
            &mut operations,
            transaction,
            platform_version,
        )?;

        if let Some(fee_shares) = fee_shares {
            self.insert_contract_fee_shares_operations(
                contract.id().to_buffer(),
                fee_shares,
                storage_flags.as_ref(),
                estimated_costs_only_with_layer_info,
                &mut operations,
                platform_version,
            )?;
        }

        Ok(operations)
    }
}
