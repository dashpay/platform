use crate::drive::contract::fee_pots::types::{encode_fee_share_offer, ContractFeeShareOffer};
use crate::drive::contract::paths::contract_fee_share_offers_path_vec;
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
    pub(super) fn set_contract_fee_share_offer_operations_v0(
        &self,
        contract_id: Identifier,
        seller_id: Identifier,
        offer: &ContractFeeShareOffer,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        if let Some(estimated_costs_only_with_layer_info) = estimated_costs_only_with_layer_info {
            Drive::add_estimation_costs_for_contract_fee_share_offers(
                contract_id.to_buffer(),
                platform_version.system_limits.max_contract_fee_shares,
                estimated_costs_only_with_layer_info,
                &platform_version.drive,
            )?;
        }
        // No storage flags, as a holding: every offer has one size, so the one that replaces
        // it adds no bytes for anyone to own, and its removal refunds nobody.
        let op = QualifiedGroveDbOp::insert_or_replace_op(
            contract_fee_share_offers_path_vec(contract_id.as_slice()),
            seller_id.to_vec(),
            Element::new_item(encode_fee_share_offer(offer)),
        )
        .dont_check_for_backwards_references();
        Ok(vec![GroveOperation(op)])
    }
}
