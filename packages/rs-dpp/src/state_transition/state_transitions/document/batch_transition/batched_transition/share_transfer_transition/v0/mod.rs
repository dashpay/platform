pub mod v0_methods;

use crate::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::Display;
use platform_value::Identifier;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Encode, Decode, PartialEq, Display, DecodeUntrusted)]
#[cfg_attr(feature = "json-conversion", crate::serialization::json_safe_fields)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
#[display(
    "Base: {}, Recipient: {}, Shares: {}",
    "base",
    "recipient_id",
    "shares"
)]
pub struct ShareTransferTransitionV0 {
    /// The contract and the signer's nonce for it.
    #[cfg_attr(feature = "serde-conversion", serde(flatten))]
    pub base: ShareBaseTransition,
    /// The identity that receives the shares.
    pub recipient_id: Identifier,
    /// How many of the signer's shares move.
    pub shares: u32,
}
