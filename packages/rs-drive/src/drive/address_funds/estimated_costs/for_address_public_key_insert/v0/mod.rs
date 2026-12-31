use crate::drive::address_funds::estimated_costs::for_address_balance_update::v2::MAX_PLATFORM_ADDRESS_KEY_SIZE;
use crate::drive::Drive;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::util::ml_dsa_65_ecdsa_p384;
use grovedb::batch::KeyInfoPath;
use grovedb::EstimatedLayerCount::PotentiallyAtMaxElements;
use grovedb::EstimatedLayerSizes::AllItems;
use grovedb::{EstimatedLayerInformation, TreeType};

/// The size of the largest stored public key at the protocol versions that select this
/// generation: the byte of the key type and an ML_DSA_65_ECDSA_P384 public key, 2,001 bytes,
/// the largest key an address may use there.
///
/// It is this generation's own number and does not follow the key types dpp allows: the
/// estimate a transition is admitted on is consensus, so a key type with a larger key, added
/// at a later protocol version, takes a new generation with a number of its own and leaves
/// this one as it is. The test below fails until then.
const MAX_STORED_ADDRESS_PUBLIC_KEY_SIZE: u32 = 1 + ml_dsa_65_ecdsa_p384::PUBLIC_KEY_SIZE as u32;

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

#[cfg(test)]
mod tests {
    use super::MAX_STORED_ADDRESS_PUBLIC_KEY_SIZE;
    use dpp::address_funds::AddressPublicKey;
    use dpp::identity::KeyType;

    /// The stored keys layer is estimated at the size of the largest key an address may use.
    /// A key type added to addresses with a larger key fails here: it needs a generation of the
    /// estimator of its own, selected from the protocol version that adds it.
    #[test]
    fn should_estimate_a_stored_key_at_no_less_than_the_largest_key_an_address_may_use() {
        let largest = KeyType::all_key_types()
            .into_iter()
            .filter(|key_type| AddressPublicKey::is_allowed_key_type(*key_type))
            .map(|key_type| key_type.default_size())
            .max()
            .expect("expected a key type an address may use");
        assert_eq!(MAX_STORED_ADDRESS_PUBLIC_KEY_SIZE as usize, 1 + largest);
        assert_eq!(MAX_STORED_ADDRESS_PUBLIC_KEY_SIZE, 2002);
    }
}
