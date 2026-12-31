use crate::drive::contract::fee_pots::types::{decode_fee_share_holding, ContractFeeShareHolding};
use crate::drive::contract::paths::contract_fee_share_holdings_path;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::grove_operations::DirectQueryType;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    #[inline(always)]
    pub(super) fn fetch_contract_fee_share_holding_add_to_operations_v0(
        &self,
        contract_id: Identifier,
        identity_id: Identifier,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ContractFeeShareHolding>, Error> {
        let holdings_path = contract_fee_share_holdings_path(contract_id.as_slice());
        self.grove_get_raw_optional_item(
            (&holdings_path).into(),
            identity_id.as_slice(),
            DirectQueryType::StatefulDirectQuery,
            transaction,
            drive_operations,
            &platform_version.drive,
        )?
        .map(|value| {
            decode_fee_share_holding(&value).map_err(|description| {
                Error::Drive(DriveError::CorruptedDriveState(format!(
                    "fee share holding of identity {} in contract {} is malformed: {}",
                    identity_id, contract_id, description
                )))
            })
        })
        .transpose()
    }
}
