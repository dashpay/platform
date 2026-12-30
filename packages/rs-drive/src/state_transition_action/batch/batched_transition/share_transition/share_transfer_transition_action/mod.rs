use derive_more::From;
use dpp::data_contract::config::fee_shares::{FeeShareOfferChange, FeeShareTransferSettlement};
use dpp::identifier::Identifier;
use dpp::prelude::IdentityNonce;

/// transformer module
pub mod transformer;
/// v0
pub mod v0;

pub use v0::*;

/// The action of a transfer of fee shares: the signer of the batch hands shares of a
/// contract's fee shares to another identity.
#[derive(Debug, Clone, From)]
pub enum ShareTransferTransitionAction {
    /// v0
    V0(ShareTransferTransitionActionV0),
}

impl ShareTransferTransitionActionAccessorsV0 for ShareTransferTransitionAction {
    fn data_contract_id(&self) -> Identifier {
        match self {
            ShareTransferTransitionAction::V0(v0) => v0.data_contract_id,
        }
    }

    fn identity_contract_nonce(&self) -> IdentityNonce {
        match self {
            ShareTransferTransitionAction::V0(v0) => v0.identity_contract_nonce,
        }
    }

    fn recipient_id(&self) -> Identifier {
        match self {
            ShareTransferTransitionAction::V0(v0) => v0.recipient_id,
        }
    }

    fn shares(&self) -> u32 {
        match self {
            ShareTransferTransitionAction::V0(v0) => v0.shares,
        }
    }

    fn settlement(&self) -> Option<&FeeShareTransferSettlement> {
        match self {
            ShareTransferTransitionAction::V0(v0) => v0.settlement.as_ref(),
        }
    }

    fn sender_offer_change(&self) -> Option<FeeShareOfferChange> {
        match self {
            ShareTransferTransitionAction::V0(v0) => v0.sender_offer_change,
        }
    }
}
