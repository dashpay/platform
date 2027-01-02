use crate::drive::contract::DataContractFetchInfo;
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::fees::op::LowLevelDriveOperation::PreCalculatedFeeResult;
use dpp::block::epoch::Epoch;
use dpp::fee::fee_result::FeeResult;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;
use std::sync::Arc;

impl Drive {
    /// The contract with its fetch info. See
    /// [`Self::get_contract_with_fetch_info_and_add_to_operations_v2`].
    pub(super) fn get_contract_with_fetch_info_v2(
        &self,
        contract_id: [u8; 32],
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Arc<DataContractFetchInfo>>, Error> {
        self.get_contract_with_fetch_info_and_add_to_operations_v2(
            contract_id,
            None,
            transaction,
            &mut vec![],
            platform_version,
        )
    }

    /// The contract with its fetch info, and with an epoch what reading and building it costs. See
    /// [`Self::get_contract_with_fetch_info_and_add_to_operations_v2`].
    pub(super) fn get_contract_with_fetch_info_and_fee_v2(
        &self,
        contract_id: [u8; 32],
        epoch: Option<&Epoch>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(Option<FeeResult>, Option<Arc<DataContractFetchInfo>>), Error> {
        let mut drive_operations = vec![];
        let contract = self.get_contract_with_fetch_info_and_add_to_operations_v2(
            contract_id,
            epoch,
            transaction,
            &mut drive_operations,
            platform_version,
        )?;
        let fee = epoch
            .map(|epoch| self.calculate_fee(None, Some(drive_operations), epoch, platform_version))
            .transpose()?;
        Ok((fee, contract))
    }

    /// Generation 1 with two changes. A contract that is read is always kept in memory, so that a
    /// block builds it once, however many of its transitions are about it or refer to it. And with
    /// an epoch, what building it costs is billed beside the read, whether or not this node still
    /// had it in memory.
    pub(super) fn get_contract_with_fetch_info_and_add_to_operations_v2(
        &self,
        contract_id: [u8; 32],
        epoch: Option<&Epoch>,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Arc<DataContractFetchInfo>>, Error> {
        let fetched = self.get_contract_with_fetch_info_and_add_to_operations_v1(
            contract_id,
            epoch,
            true,
            transaction,
            drive_operations,
            platform_version,
        )?;
        if let (Some(fetch_info), Some(_)) = (&fetched, epoch) {
            let cost = Self::billed_cost_to_build_contract(&fetch_info.contract, platform_version)?;
            drive_operations.push(PreCalculatedFeeResult(FeeResult::new_from_processing_fee(
                cost,
            )));
        }
        Ok(fetched)
    }
}
