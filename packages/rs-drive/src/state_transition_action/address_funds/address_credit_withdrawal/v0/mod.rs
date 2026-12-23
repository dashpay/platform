mod transformer;

use dpp::address_funds::{AddressFundsFeeStrategy, AddressPublicKey, PlatformAddress};
use dpp::document::Document;
use dpp::fee::Credits;
use dpp::prelude::{AddressNonce, UserFeeIncrease};
use std::collections::BTreeMap;

/// action v0
#[derive(Debug, Clone)]
pub struct AddressCreditWithdrawalTransitionActionV0 {
    /// inputs with remaining balance after withdrawal
    pub inputs_with_remaining_balance: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    /// The public keys to store for input addresses: the key each `P2pqkh` witness that asked
    /// for it carries (protocol version 16). Empty before that version, where no such witness
    /// decodes.
    pub input_public_keys_to_store: BTreeMap<PlatformAddress, AddressPublicKey>,
    /// optional output for change
    pub output: Option<(PlatformAddress, Credits)>,
    /// fee strategy
    pub fee_strategy: AddressFundsFeeStrategy,
    /// fee multiplier
    pub user_fee_increase: UserFeeIncrease,
    /// prepared withdrawal document
    pub prepared_withdrawal_document: Document,
    /// the total amount to withdraw
    pub amount: Credits,
}
