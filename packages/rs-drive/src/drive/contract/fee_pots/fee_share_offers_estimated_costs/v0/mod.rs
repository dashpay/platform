use crate::drive::contract::fee_pots::types::CONTRACT_FEE_SHARE_OFFER_SIZE;
use crate::drive::contract::paths::contract_fee_share_offers_path;
use crate::drive::Drive;
use crate::error::Error;
use crate::util::estimated_layers::EstimatedLayers;
use crate::util::type_constants::DEFAULT_HASH_SIZE_U8;
use dpp::version::drive_versions::DriveVersion;
use grovedb::batch::KeyInfoPath;
use grovedb::EstimatedLayerCount::ApproximateElements;
use grovedb::EstimatedLayerInformation;
use grovedb::EstimatedLayerSizes::AllItems;
use grovedb::TreeType;

impl Drive {
    #[inline(always)]
    pub(super) fn add_estimation_costs_for_contract_fee_share_offers_v0(
        contract_id: [u8; 32],
        offers: u32,
        estimated_costs_only_with_layer_info: &mut EstimatedLayers,
        drive_version: &DriveVersion,
    ) -> Result<(), Error> {
        // The levels up to the fee shares tree, which the holdings and the offers share. The
        // batch of a purchase writes holdings too, and describes the same layers for them.
        Self::add_estimation_costs_for_contract_fee_shares(
            contract_id,
            offers,
            estimated_costs_only_with_layer_info,
            drive_version,
        )?;

        // The offers (`[64, id, 2, 80, O]`): one item per seller, keyed by identity id, of a
        // fixed size and without flags.
        estimated_costs_only_with_layer_info.insert(
            KeyInfoPath::from_known_path(contract_fee_share_offers_path(&contract_id)),
            EstimatedLayerInformation {
                tree_type: TreeType::NormalTree,
                estimated_layer_count: ApproximateElements(offers),
                estimated_layer_sizes: AllItems(
                    DEFAULT_HASH_SIZE_U8,
                    CONTRACT_FEE_SHARE_OFFER_SIZE as u32,
                    None,
                ),
            },
        );

        Ok(())
    }
}
