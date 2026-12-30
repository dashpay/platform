pub mod v0_methods;

use crate::data_contract::config::fee_shares::ContractFeeShareOffer;
use crate::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
use bincode::{Decode, DecodeUntrusted, Encode};
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Default, Encode, Decode, PartialEq, DecodeUntrusted)]
#[cfg_attr(feature = "json-conversion", crate::serialization::json_safe_fields)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct ShareSetPriceTransitionV0 {
    /// The contract and the signer's nonce for it.
    #[cfg_attr(feature = "serde-conversion", serde(flatten))]
    pub base: ShareBaseTransition,
    /// The signer's offer from now on: how many of its shares are for sale and the price of
    /// each. It replaces the offer the signer has. `None` withdraws the offer.
    pub offer: Option<ContractFeeShareOffer>,
}

impl fmt::Display for ShareSetPriceTransitionV0 {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match &self.offer {
            Some(offer) => write!(f, "Base: {}, Offer: {}", self.base, offer),
            None => write!(f, "Base: {}, Offer: None", self.base),
        }
    }
}
