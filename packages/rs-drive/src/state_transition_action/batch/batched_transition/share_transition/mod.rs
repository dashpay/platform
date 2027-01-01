use crate::state_transition_action::batch::batched_transition::share_transition::share_purchase_transition_action::{
    SharePurchaseTransitionAction, SharePurchaseTransitionActionAccessorsV0,
};
use crate::state_transition_action::batch::batched_transition::share_transition::share_set_price_transition_action::{
    ShareSetPriceTransitionAction, ShareSetPriceTransitionActionAccessorsV0,
};
use crate::state_transition_action::batch::batched_transition::share_transition::share_transfer_transition_action::{
    ShareTransferTransitionAction, ShareTransferTransitionActionAccessorsV0,
};
use derive_more::From;
use dpp::identifier::Identifier;
use dpp::prelude::IdentityNonce;

/// share_purchase_transition_action
pub mod share_purchase_transition_action;
/// share_set_price_transition_action
pub mod share_set_price_transition_action;
/// share_transfer_transition_action
pub mod share_transfer_transition_action;

/// The action of a fee share transition of a batch: what the identity signing the batch does
/// with fee shares of a contract (`config.feeShares`).
#[derive(Debug, Clone, From)]
pub enum ShareTransitionAction {
    /// The transfer of shares to another identity
    TransferAction(ShareTransferTransitionAction),
    /// The offer of shares for sale at a price, or its withdrawal
    SetPriceAction(ShareSetPriceTransitionAction),
    /// The purchase of shares another identity offers
    PurchaseAction(SharePurchaseTransitionAction),
}

impl ShareTransitionAction {
    /// The contract whose fee shares the action acts on
    pub fn data_contract_id(&self) -> Identifier {
        match self {
            ShareTransitionAction::TransferAction(action) => action.data_contract_id(),
            ShareTransitionAction::SetPriceAction(action) => action.data_contract_id(),
            ShareTransitionAction::PurchaseAction(action) => action.data_contract_id(),
        }
    }

    /// The signer's nonce for the contract
    pub fn identity_contract_nonce(&self) -> IdentityNonce {
        match self {
            ShareTransitionAction::TransferAction(action) => action.identity_contract_nonce(),
            ShareTransitionAction::SetPriceAction(action) => action.identity_contract_nonce(),
            ShareTransitionAction::PurchaseAction(action) => action.identity_contract_nonce(),
        }
    }
}
