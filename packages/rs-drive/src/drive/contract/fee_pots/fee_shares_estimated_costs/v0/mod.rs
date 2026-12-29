use crate::drive::contract::fee_pots::types::{
    CONTRACT_FEE_SHARES_PAID_OUT_SIZE, CONTRACT_FEE_SHARE_HOLDING_SIZE,
};
use crate::drive::contract::paths::{contract_fee_share_holdings_path, contract_fee_shares_path};
use crate::drive::Drive;
use crate::error::Error;
use crate::util::estimated_layers::EstimatedLayers;
use crate::util::storage_flags::StorageFlags;
use crate::util::type_constants::DEFAULT_HASH_SIZE_U8;
use dpp::version::drive_versions::DriveVersion;
use grovedb::batch::KeyInfoPath;
use grovedb::EstimatedLayerCount::{ApproximateElements, EstimatedLevel};
use grovedb::EstimatedLayerSizes::{AllItems, Mix};
use grovedb::EstimatedSumTrees::NoSumTrees;
use grovedb::{EstimatedLayerInformation, TreeType};

impl Drive {
    #[inline(always)]
    pub(super) fn add_estimation_costs_for_contract_fee_shares_v0(
        contract_id: [u8; 32],
        holdings: u32,
        estimated_costs_only_with_layer_info: &mut EstimatedLayers,
        drive_version: &DriveVersion,
    ) -> Result<(), Error> {
        Self::add_estimation_costs_for_levels_up_to_contract(
            estimated_costs_only_with_layer_info,
            drive_version,
        )?;

        // The contract's other tree (`[64, id, 2]`), which the fee shares tree goes under.
        Drive::add_estimation_costs_for_contract_other_tree(
            contract_id,
            estimated_costs_only_with_layer_info,
        );

        // The fee shares tree (`[64, id, 2, 80]`): the holdings and the offers, two trees with
        // the contract's flags, and what was paid out, a sixteen byte item without flags.
        estimated_costs_only_with_layer_info.insert(
            KeyInfoPath::from_known_path(contract_fee_shares_path(&contract_id)),
            EstimatedLayerInformation {
                tree_type: TreeType::NormalTree,
                estimated_layer_count: EstimatedLevel(1, false),
                estimated_layer_sizes: Mix {
                    subtrees_size: Some((
                        1,
                        NoSumTrees,
                        Some(StorageFlags::approximate_size(true, None)),
                        2,
                    )),
                    items_size: Some((1, CONTRACT_FEE_SHARES_PAID_OUT_SIZE as u32, None, 1)),
                    items_with_sum_item_size: None,
                    references_size: None,
                    references_with_sum_item_size: None,
                },
            },
        );

        // The holdings (`[64, id, 2, 80, H]`): one item per holder, keyed by identity id, of a
        // fixed size and without flags.
        estimated_costs_only_with_layer_info.insert(
            KeyInfoPath::from_known_path(contract_fee_share_holdings_path(&contract_id)),
            EstimatedLayerInformation {
                tree_type: TreeType::NormalTree,
                estimated_layer_count: ApproximateElements(holdings),
                estimated_layer_sizes: AllItems(
                    DEFAULT_HASH_SIZE_U8,
                    CONTRACT_FEE_SHARE_HOLDING_SIZE as u32,
                    None,
                ),
            },
        );

        Ok(())
    }
}
