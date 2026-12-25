mod transformer;

use dpp::address_funds::{AddressFundsFeeStrategy, AddressPublicKey, PlatformAddress};
use dpp::fee::Credits;
use dpp::prelude::{AddressNonce, UserFeeIncrease};
use std::collections::BTreeMap;

/// action v0
#[derive(Default, Debug, Clone)]
pub struct AddressFundsTransferTransitionActionV0 {
    /// inputs
    pub inputs_with_remaining_balance: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    /// The public keys to store for input addresses: the key each `P2pqkh` witness that asked
    /// for it carries (protocol version 16). Empty before that version, where no such witness
    /// decodes.
    pub input_public_keys_to_store: BTreeMap<PlatformAddress, AddressPublicKey>,
    /// outputs
    pub outputs: BTreeMap<PlatformAddress, Credits>,
    /// fee strategy
    pub fee_strategy: AddressFundsFeeStrategy,
    /// fee multiplier, this is already taken into account in the action
    pub user_fee_increase: UserFeeIncrease,
}
