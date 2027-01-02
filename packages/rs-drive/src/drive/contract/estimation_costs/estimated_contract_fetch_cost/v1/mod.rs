use crate::drive::Drive;
use crate::error::Error;
use dpp::block::epoch::Epoch;
use dpp::data_contract::DataContract;
use dpp::fee::fee_result::FeeResult;
use dpp::version::PlatformVersion;

impl Drive {
    /// Generation 0 and the most that building the contract costs, which
    /// `get_contract_with_fetch_info` 2 bills beside the read.
    #[inline(always)]
    pub(super) fn estimated_contract_fetch_cost_v1(
        &self,
        epoch: &Epoch,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        let mut fee = self.estimated_contract_fetch_cost_v0(epoch, platform_version)?;
        fee.checked_add_assign(FeeResult::new_from_processing_fee(
            DataContract::max_cost_to_build(platform_version),
        ))?;
        Ok(fee)
    }
}
