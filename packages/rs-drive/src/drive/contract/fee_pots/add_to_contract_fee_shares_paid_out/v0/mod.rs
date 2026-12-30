use crate::drive::contract::fee_pots::types::{
    decode_fee_shares_paid_out, encode_fee_shares_paid_out,
};
use crate::drive::contract::paths::{
    contract_fee_shares_path, contract_fee_shares_path_vec, CONTRACT_FEE_SHARES_PAID_OUT_KEY,
};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::fees::op::LowLevelDriveOperation::GroveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use crate::util::grove_operations::DirectQueryType;
use dpp::balances::credits::Credits;
use dpp::data_contract::config::fee_shares::accounting::fee_shares_paid_out_after;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::batch::QualifiedGroveDbOp;
use grovedb::EstimatedLayerCount::PotentiallyAtMaxElements;
use grovedb::{Element, TransactionArg};

impl Drive {
    #[inline(always)]
    pub(super) fn add_to_contract_fee_shares_paid_out_operations_v0(
        &self,
        contract_id: Identifier,
        amount: Credits,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let mut drive_operations = vec![];
        if let Some(estimated_costs_only_with_layer_info) = estimated_costs_only_with_layer_info {
            Drive::add_estimation_costs_for_contract_fee_shares(
                contract_id.to_buffer(),
                PotentiallyAtMaxElements,
                estimated_costs_only_with_layer_info,
                &platform_version.drive,
            )?;
        }
        let fee_shares_path = contract_fee_shares_path(contract_id.as_slice());
        // The item is written with the fee shares tree, so a contract without it declares no
        // fee shares, and nothing pays its shareholders.
        let previous = self
            .grove_get_raw_optional_item(
                (&fee_shares_path).into(),
                CONTRACT_FEE_SHARES_PAID_OUT_KEY,
                DirectQueryType::StatefulDirectQuery,
                transaction,
                &mut drive_operations,
                &platform_version.drive,
            )?
            .ok_or(Error::Drive(DriveError::CorruptedCodeExecution(
                "paying out the shareholders of a contract that has no fee shares tree",
            )))?;
        let previous = decode_fee_shares_paid_out(&previous).map_err(|description| {
            Error::Drive(DriveError::CorruptedDriveState(format!(
                "what the shareholders of contract {} were paid out is malformed: {}",
                contract_id, description
            )))
        })?;
        // 128 bits: what was paid out grows for the contract's whole life, and no number of
        // claims fills it. A sum that does not fit is therefore state nothing writes.
        let new_total = fee_shares_paid_out_after(previous, amount).map_err(|error| {
            Error::Drive(DriveError::CorruptedDriveState(format!(
                "adding to what the shareholders of contract {} were paid out: {}",
                contract_id, error
            )))
        })?;
        // No storage flags, as when the item was created: it has one size for good.
        let op = QualifiedGroveDbOp::replace_op(
            contract_fee_shares_path_vec(contract_id.as_slice()),
            CONTRACT_FEE_SHARES_PAID_OUT_KEY.to_vec(),
            Element::new_item(encode_fee_shares_paid_out(new_total)),
        )
        .dont_check_for_backwards_references();
        drive_operations.push(GroveOperation(op));
        Ok(drive_operations)
    }
}
