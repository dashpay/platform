use crate::drive::contract::fee_pots::types::decode_fee_shares_paid_out;
use crate::drive::contract::paths::{contract_fee_shares_path, CONTRACT_FEE_SHARES_PAID_OUT_KEY};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::grove_operations::DirectQueryType;
use dpp::data_contract::config::fee_shares::FeeSharesPaidOut;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    #[inline(always)]
    pub(super) fn fetch_contract_fee_shares_paid_out_add_to_operations_v0(
        &self,
        contract_id: Identifier,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<FeeSharesPaidOut>, Error> {
        let fee_shares_path = contract_fee_shares_path(contract_id.as_slice());
        self.grove_get_raw_optional_item(
            (&fee_shares_path).into(),
            CONTRACT_FEE_SHARES_PAID_OUT_KEY,
            DirectQueryType::StatefulDirectQuery,
            transaction,
            drive_operations,
            &platform_version.drive,
        )?
        .map(|value| {
            decode_fee_shares_paid_out(&value).map_err(|description| {
                Error::Drive(DriveError::CorruptedDriveState(format!(
                    "what the shareholders of contract {} were paid out is malformed: {}",
                    contract_id, description
                )))
            })
        })
        .transpose()
    }
}
