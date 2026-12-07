use crate::drive::address_funds::estimated_costs::for_address_balance_update::v2::MAX_PLATFORM_ADDRESS_KEY_SIZE;
use crate::drive::Drive;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::address_funds::AddressPublicKey;
use grovedb::batch::KeyInfoPath;
use grovedb::EstimatedLayerCount::PotentiallyAtMaxElements;
use grovedb::EstimatedLayerSizes::AllItems;
use grovedb::{EstimatedLayerInformation, TreeType};

/// The size of the largest stored public key: the byte of the key type and the largest key an
/// address may use, as dpp names it (an ML_DSA_65_ECDSA_P384 key, 2,001 bytes).
const MAX_STORED_ADDRESS_PUBLIC_KEY_SIZE: u32 =
    1 + AddressPublicKey::LARGEST_PUBLIC_KEY_SIZE as u32;

impl Drive {
    /// Adds estimation costs for storing the public key of an address in version 0.
    ///
    /// The root and `AddressBalances` layers are the ones a balance update describes from
    /// protocol version 16. The stored keys layer holds items under address keys, estimated
    /// at the size of the largest stored key.
    pub(super) fn add_estimation_costs_for_address_public_key_insert_v0(
        estimated_costs_only_with_layer_info: &mut EstimatedLayers,
    ) {
        Self::add_estimation_costs_for_address_balances_layers_v2(
            estimated_costs_only_with_layer_info,
        );

        estimated_costs_only_with_layer_info.insert(
            KeyInfoPath::from_known_owned_path(Self::address_public_keys_path()),
            EstimatedLayerInformation {
                tree_type: TreeType::NormalTree,
                estimated_layer_count: PotentiallyAtMaxElements,
                estimated_layer_sizes: AllItems(
                    MAX_PLATFORM_ADDRESS_KEY_SIZE as u8,
                    MAX_STORED_ADDRESS_PUBLIC_KEY_SIZE,
                    None,
                ),
            },
        );
    }
}
