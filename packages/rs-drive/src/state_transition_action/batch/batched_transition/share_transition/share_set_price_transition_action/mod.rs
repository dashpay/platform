use derive_more::From;
use dpp::data_contract::config::fee_shares::ContractFeeShareOffer;
use dpp::identifier::Identifier;
use dpp::prelude::IdentityNonce;

/// transformer module
pub mod transformer;
/// v0
pub mod v0;

pub use v0::*;

/// The action of a `setPrice` of fee shares: the signer of the batch offers some of its shares
/// of a contract's fee shares for sale at a price, or withdraws its offer.
#[derive(Debug, Clone, From)]
pub enum ShareSetPriceTransitionAction {
    /// v0
    V0(ShareSetPriceTransitionActionV0),
}

impl ShareSetPriceTransitionActionAccessorsV0 for ShareSetPriceTransitionAction {
    fn data_contract_id(&self) -> Identifier {
        match self {
            ShareSetPriceTransitionAction::V0(v0) => v0.data_contract_id,
        }
    }

    fn identity_contract_nonce(&self) -> IdentityNonce {
        match self {
            ShareSetPriceTransitionAction::V0(v0) => v0.identity_contract_nonce,
        }
    }

    fn offer(&self) -> Option<ContractFeeShareOffer> {
        match self {
            ShareSetPriceTransitionAction::V0(v0) => v0.offer,
        }
    }

    fn judged_against_state(&self) -> bool {
        match self {
            ShareSetPriceTransitionAction::V0(v0) => v0.judged_against_state,
        }
    }
}
