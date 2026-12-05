use crate::drive::address_funds::estimated_costs::for_address_balance_update::v0::AVERAGE_NONCE_SIZE;
use crate::drive::constants::AVERAGE_BALANCE_SIZE;
use crate::drive::Drive;
use crate::util::estimated_layers::EstimatedLayers;
use grovedb::batch::KeyInfoPath;
use grovedb::EstimatedLayerCount::{EstimatedLevel, PotentiallyAtMaxElements};
use grovedb::EstimatedLayerSizes::{AllItemsWithSumItem, AllSubtrees};
use grovedb::EstimatedSumTrees::SomeSumTrees;
use grovedb::{EstimatedLayerInformation, TreeType};

/// The size of the key an address is stored under, as the estimate describes it from
/// protocol version 16: 1 byte of type and the 32 byte hash of a `P2pqkh` address, the longest
/// address key. A `P2pkh` or a `P2sh` address has a 21 byte key and is estimated at this size.
pub const MAX_PLATFORM_ADDRESS_KEY_SIZE: u32 = 33;

impl Drive {
    /// Adds estimation costs for address balance updates in version 2 (protocol version 16).
    ///
    /// Differs from v1 in the two layers post-quantum platform addresses change:
    ///
    /// - the leaves at `CLEAR_ADDRESS_POOL` are described with a
    ///   [`MAX_PLATFORM_ADDRESS_KEY_SIZE`] byte key, where v1 describes the 21 byte key of the
    ///   two address types it was written for;
    /// - the `AddressBalances` layer is described as it is from this version: the tree of
    ///   the balances and the tree of the stored public keys, two levels
    ///   ([`Drive::add_estimation_costs_for_address_balances_layers_v2`]).
    ///
    /// The root layer is described as in v1.
    pub(super) fn add_estimation_costs_for_address_balance_update_v2(
        estimated_costs_only_with_layer_info: &mut EstimatedLayers,
    ) {
        Self::add_estimation_costs_for_address_balances_layers_v2(
            estimated_costs_only_with_layer_info,
        );

        estimated_costs_only_with_layer_info.insert(
            KeyInfoPath::from_known_owned_path(Self::clear_addresses_path()),
            EstimatedLayerInformation {
                tree_type: TreeType::CountSumTree,
                estimated_layer_count: PotentiallyAtMaxElements,
                estimated_layer_sizes: AllItemsWithSumItem(
                    MAX_PLATFORM_ADDRESS_KEY_SIZE as u8,
                    AVERAGE_NONCE_SIZE + AVERAGE_BALANCE_SIZE,
                    None,
                ),
            },
        );
    }

    /// The root layer and the `AddressBalances` layer as they are estimated from protocol
    /// version 16, for a write to either tree under the address balances: the balances and
    /// the stored public keys. Both estimators call this, so a batch that writes to both
    /// describes the two layers one way.
    pub(in crate::drive::address_funds::estimated_costs) fn add_estimation_costs_for_address_balances_layers_v2(
        estimated_costs_only_with_layer_info: &mut EstimatedLayers,
    ) {
        // Root level estimation (identical to v1).
        estimated_costs_only_with_layer_info.insert(
            KeyInfoPath::from_known_path([]),
            EstimatedLayerInformation {
                tree_type: TreeType::NormalTree,
                estimated_layer_count: EstimatedLevel(3, false),
                estimated_layer_sizes: AllSubtrees(
                    1,
                    SomeSumTrees {
                        sum_trees_weight: 2, // AddressBalances and Pools are sum trees
                        big_sum_trees_weight: 0,
                        count_trees_weight: 0,
                        count_sum_trees_weight: 0,
                        non_sum_trees_weight: 2, // Other root trees
                        provable_sum_trees_weight: 0,
                        provable_count_trees_weight: 0,
                        provable_count_sum_trees_weight: 0,
                        provable_count_provable_sum_trees_weight: 0,
                        provable_count_provable_big_sum_trees_weight: 0,
                        count_big_sum_trees_weight: 0,
                        provable_big_sum_trees_weight: 0,
                    },
                    None,
                ),
            },
        );

        // AddressBalances level estimation, as the layer is from protocol version 16: the
        // tree of the balances, a provable count sum tree, and the tree of the stored public
        // keys, which keeps no sum. Two elements are two levels of the Merk: a write under
        // either passes through both. v1 describes the one tree it had, as one level.
        estimated_costs_only_with_layer_info.insert(
            KeyInfoPath::from_known_owned_path(Self::addresses_path()),
            EstimatedLayerInformation {
                tree_type: TreeType::SumTree,
                estimated_layer_count: EstimatedLevel(2, false),
                estimated_layer_sizes: AllSubtrees(
                    1,
                    SomeSumTrees {
                        sum_trees_weight: 0,
                        big_sum_trees_weight: 0,
                        count_trees_weight: 0,
                        count_sum_trees_weight: 0,
                        non_sum_trees_weight: 1,
                        provable_sum_trees_weight: 0,
                        provable_count_trees_weight: 0,
                        provable_count_sum_trees_weight: 1,
                        provable_count_provable_sum_trees_weight: 0,
                        provable_count_provable_big_sum_trees_weight: 0,
                        count_big_sum_trees_weight: 0,
                        provable_big_sum_trees_weight: 0,
                    },
                    None,
                ),
            },
        );
    }
}
