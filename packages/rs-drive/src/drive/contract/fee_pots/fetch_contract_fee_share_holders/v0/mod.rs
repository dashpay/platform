use crate::drive::contract::fee_pots::types::{
    ContractFeeShareHolder, ContractFeeShareHoldersQuery,
};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::query_result_type::QueryResultType;
use grovedb::TransactionArg;

impl Drive {
    #[inline(always)]
    pub(super) fn fetch_contract_fee_share_holders_v0(
        &self,
        contract_id: Identifier,
        query: &ContractFeeShareHoldersQuery,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<ContractFeeShareHolder>, Error> {
        Self::check_contract_fee_share_holders_query(query, platform_version)?;
        let path_query = Self::contract_fee_share_holders_query(contract_id.to_buffer(), query);
        let (results, _) = self.grove_get_raw_path_query(
            &path_query,
            transaction,
            QueryResultType::QueryKeyElementPairResultType,
            &mut vec![],
            &platform_version.drive,
        )?;
        results
            .to_key_elements()
            .into_iter()
            .map(|(key, element)| {
                ContractFeeShareHolder::from_key_element(&key, &element).map_err(|description| {
                    Error::Drive(DriveError::CorruptedDriveState(format!(
                        "the fee share holders of contract {} are malformed: {}",
                        contract_id, description
                    )))
                })
            })
            .collect()
    }
}
