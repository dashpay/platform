use crate::drive::contract::paths::contract_fee_pots_path;
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::grove_operations::DirectQueryType;
use dpp::balances::credits::Credits;
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    #[inline(always)]
    pub(super) fn fetch_contract_fee_pot_credits_add_to_operations_v0(
        &self,
        contract_id: Identifier,
        pot: ContractFeePot,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, Error> {
        let pots_path = contract_fee_pots_path(pot);
        Ok(self
            .grove_get_raw_value_u64_from_encoded_var_vec(
                (&pots_path).into(),
                contract_id.as_slice(),
                DirectQueryType::StatefulDirectQuery,
                transaction,
                drive_operations,
                &platform_version.drive,
            )?
            .unwrap_or_default())
    }
}
