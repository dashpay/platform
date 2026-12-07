mod address_credit_withdrawal_transition;
mod address_funding_from_asset_lock_transition;
mod address_funds_transfer_transition;

use crate::util::batch::drive_op_batch::AddressFundsOperationType;
use crate::util::batch::DriveOperation;
use dpp::address_funds::{AddressPublicKey, PlatformAddress};
use std::collections::BTreeMap;

/// The operations that store the public keys the witnesses of a transition asked to have
/// stored for its input addresses, one for each key. Every converter of an action that spends
/// from addresses adds them after the writes of its inputs. An action of a protocol version
/// before 16 holds no such key and gets no operation.
pub(in crate::state_transition_action::action_convert_to_operations) fn store_input_public_keys_operations<
    'a,
>(
    input_public_keys_to_store: BTreeMap<PlatformAddress, AddressPublicKey>,
) -> impl Iterator<Item = DriveOperation<'a>> {
    input_public_keys_to_store
        .into_iter()
        .map(|(address, public_key)| {
            DriveOperation::AddressFundsOperation(
                AddressFundsOperationType::StoreAddressPublicKey {
                    address,
                    public_key,
                },
            )
        })
}

#[cfg(test)]
pub(in crate::state_transition_action::action_convert_to_operations) mod test_helpers {
    use crate::util::batch::drive_op_batch::AddressFundsOperationType;
    use crate::util::batch::DriveOperation;
    use dpp::address_funds::{AddressPublicKey, PlatformAddress};
    use dpp::identity::KeyType;

    /// A `P2pqkh` address and the public key it is the hash of, for an action to carry as a
    /// key to store.
    pub fn key_to_store() -> (PlatformAddress, AddressPublicKey) {
        let public_key = AddressPublicKey::new(KeyType::SLH_DSA_SHA2_128S, vec![7; 32])
            .expect("expected a public key");
        (public_key.address(), public_key)
    }

    /// The public keys `operations` store, in order.
    pub fn stored_keys(operations: &[DriveOperation]) -> Vec<(PlatformAddress, AddressPublicKey)> {
        operations
            .iter()
            .filter_map(|operation| match operation {
                DriveOperation::AddressFundsOperation(
                    AddressFundsOperationType::StoreAddressPublicKey {
                        address,
                        public_key,
                    },
                ) => Some((*address, public_key.clone())),
                _ => None,
            })
            .collect()
    }
}
