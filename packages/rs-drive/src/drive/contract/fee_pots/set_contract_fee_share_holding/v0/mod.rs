use crate::drive::contract::fee_pots::types::{encode_fee_share_holding, ContractFeeShareHolding};
use crate::drive::contract::paths::contract_fee_share_holdings_path_vec;
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::fees::op::LowLevelDriveOperation::GroveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::batch::QualifiedGroveDbOp;
use grovedb::Element;

impl Drive {
    #[inline(always)]
    pub(super) fn set_contract_fee_share_holding_operations_v0(
        &self,
        contract_id: Identifier,
        identity_id: Identifier,
        holding: &ContractFeeShareHolding,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        if let Some(estimated_costs_only_with_layer_info) = estimated_costs_only_with_layer_info {
            // Nothing else in the batch of a claim describes the layers above the holdings.
            // A contract has at most as many holdings with shares as it has shares.
            Drive::add_estimation_costs_for_contract_fee_shares(
                contract_id.to_buffer(),
                platform_version.system_limits.max_contract_fee_shares,
                estimated_costs_only_with_layer_info,
                &platform_version.drive,
            )?;
        }
        // No storage flags, as the holdings the declaration starts with: every holding has
        // one size, so the one that replaces it adds no bytes for anyone to own.
        let op = QualifiedGroveDbOp::insert_or_replace_op(
            contract_fee_share_holdings_path_vec(contract_id.as_slice()),
            identity_id.to_vec(),
            Element::new_item(encode_fee_share_holding(holding)),
        )
        .dont_check_for_backwards_references();
        Ok(vec![GroveOperation(op)])
    }
}
