use crate::drive::contract::fee_pots::types::{
    encode_fee_share_holding, encode_fee_shares_paid_out, ContractFeeShareHolding,
};
use crate::drive::contract::paths::{
    contract_fee_share_holdings_path, contract_fee_shares_path, contract_other_path,
    CONTRACT_FEE_SHARES_KEY, CONTRACT_FEE_SHARES_PAID_OUT_KEY, CONTRACT_FEE_SHARE_HOLDINGS_KEY,
    CONTRACT_FEE_SHARE_OFFERS_KEY,
};
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use crate::util::object_size_info::DriveKeyInfo;
use crate::util::object_size_info::PathKeyElementInfo::PathFixedSizeKeyRefElement;
use crate::util::storage_flags::StorageFlags;
use dpp::data_contract::config::fee_shares::accessors::v0::ContractFeeSharesV0Getters;
use dpp::data_contract::config::fee_shares::ContractFeeShares;
use dpp::version::PlatformVersion;
use grovedb::Element;
use grovedb::EstimatedLayerCount::ApproximateElements;

impl Drive {
    #[inline(always)]
    pub(super) fn insert_contract_fee_shares_operations_v0(
        &self,
        contract_id: [u8; 32],
        fee_shares: &ContractFeeShares,
        storage_flags: Option<&StorageFlags>,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        batch_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let allocations = fee_shares.allocations();

        if let Some(estimated_costs_only_with_layer_info) = estimated_costs_only_with_layer_info {
            Drive::add_estimation_costs_for_contract_fee_shares(
                contract_id,
                ApproximateElements(u32::try_from(allocations.len()).unwrap_or(u32::MAX)),
                estimated_costs_only_with_layer_info,
                &platform_version.drive,
            )?;
        }

        // Unconditional, like the moderation list trees: an insertion (re)creates the
        // contract's root subtree in the same batch, and an update only gets here for a
        // contract that declared no fee shares, whose fee shares tree can not exist. The trees
        // carry the contract's flags, as every tree of the contract does.
        self.batch_insert_empty_tree(
            contract_other_path(&contract_id),
            DriveKeyInfo::KeyRef(&[CONTRACT_FEE_SHARES_KEY]),
            storage_flags,
            batch_operations,
            &platform_version.drive,
        )?;
        let fee_shares_path = contract_fee_shares_path(&contract_id);
        for key in [
            CONTRACT_FEE_SHARE_HOLDINGS_KEY,
            CONTRACT_FEE_SHARE_OFFERS_KEY,
        ] {
            self.batch_insert_empty_tree(
                fee_shares_path,
                DriveKeyInfo::KeyRef(key),
                storage_flags,
                batch_operations,
                &platform_version.drive,
            )?;
        }

        // What the shareholders were paid out, 0 until the first claim. No flags, like the
        // holdings below: both have one size for good, so a replacement adds no bytes for
        // anyone to own.
        self.batch_insert(
            PathFixedSizeKeyRefElement((
                fee_shares_path,
                CONTRACT_FEE_SHARES_PAID_OUT_KEY,
                Element::new_item(encode_fee_shares_paid_out(0)),
            )),
            batch_operations,
            &platform_version.drive,
        )?;

        // One holding per allocation: its shares, nothing settled and nothing unclaimed. The
        // release rule of an allocation is not stored: it is read from the contract.
        let holdings_path = contract_fee_share_holdings_path(&contract_id);
        for allocation in allocations {
            let holding = ContractFeeShareHolding::new_allocated(allocation.shares);
            self.batch_insert(
                PathFixedSizeKeyRefElement((
                    holdings_path,
                    allocation.identity.as_slice(),
                    Element::new_item(encode_fee_share_holding(&holding)),
                )),
                batch_operations,
                &platform_version.drive,
            )?;
        }

        Ok(())
    }
}
