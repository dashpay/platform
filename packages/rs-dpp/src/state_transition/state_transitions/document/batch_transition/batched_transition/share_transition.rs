//! The fee share transitions of a batch: the third kind of batched transition, beside the
//! document and the token transitions. Each acts on the fee shares a contract declares
//! (`config.feeShares`) in the name of the identity that signs the batch.

use crate::data_contract::config::fee_shares::ContractFeeShareOffer;
use crate::fee::Credits;
use crate::prelude::IdentityNonce;
#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
use crate::serialization::JsonConvertible;
#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
use crate::serialization::ValueConvertible;
use crate::state_transition::batch_transition::share_base_transition::share_base_transition_accessors::ShareBaseTransitionAccessors;
use crate::state_transition::batch_transition::share_base_transition::v0::v0_methods::ShareBaseTransitionV0Methods;
use crate::state_transition::batch_transition::share_base_transition::v0::ShareBaseTransitionV0;
use crate::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
use crate::state_transition::batch_transition::share_purchase_transition::validate_structure::SharePurchaseTransitionStructureValidation;
use crate::state_transition::batch_transition::share_purchase_transition::{
    SharePurchaseTransition, SharePurchaseTransitionV0,
};
use crate::state_transition::batch_transition::share_set_price_transition::validate_structure::ShareSetPriceTransitionStructureValidation;
use crate::state_transition::batch_transition::share_set_price_transition::{
    ShareSetPriceTransition, ShareSetPriceTransitionV0,
};
use crate::state_transition::batch_transition::share_transfer_transition::validate_structure::ShareTransferTransitionStructureValidation;
use crate::state_transition::batch_transition::share_transfer_transition::{
    ShareTransferTransition, ShareTransferTransitionV0,
};
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::{Display, From};
use platform_serialization_derive::PlatformSplitContent;
use platform_value::Identifier;
use platform_version::version::PlatformVersion;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

/// A fee share transition. `Transfer` is the first; `SetPrice` and `Purchase` are appended
/// after it, so the encoding of a transfer did not move when they arrived.
#[derive(Debug, Clone, Encode, Decode, From, PartialEq, Display, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    // Tagged with `$action`, as the document and token umbrellas are, so a reader tells the
    // inner shape apart with the same key whatever `$transition` says.
    serde(tag = "$action", rename_all = "camelCase")
)]
#[derive(PlatformSplitContent)]
#[platform_split(embedded)]
pub enum ShareTransition {
    #[display("ShareTransferTransition({})", "_0")]
    #[platform_split(whole)]
    Transfer(ShareTransferTransition),
    /// Offers some of the signer's shares for sale at a price, or withdraws its offer.
    #[display("ShareSetPriceTransition({})", "_0")]
    #[platform_split(whole)]
    SetPrice(ShareSetPriceTransition),
    /// Buys shares from the offer of another identity.
    #[display("SharePurchaseTransition({})", "_0")]
    #[platform_split(whole)]
    Purchase(SharePurchaseTransition),
}

#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
impl JsonConvertible for ShareTransition {}

#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
impl ValueConvertible for ShareTransition {}

impl ShareTransition {
    /// The transfer of `shares` fee shares of `data_contract_id` from the signer to
    /// `recipient_id`, at the signer's nonce `identity_contract_nonce` for the contract.
    ///
    /// Nothing is checked here: [`ShareTransitionV0Methods::validate_structure`] holds the
    /// item to its rules.
    pub fn new_transfer(
        data_contract_id: Identifier,
        identity_contract_nonce: IdentityNonce,
        recipient_id: Identifier,
        shares: u32,
    ) -> Self {
        Self::Transfer(ShareTransferTransition::V0(ShareTransferTransitionV0 {
            base: Self::new_base(data_contract_id, identity_contract_nonce),
            recipient_id,
            shares,
        }))
    }

    /// The setting of the signer's offer of fee shares of `data_contract_id` for sale:
    /// `offer` in place of the one it has, or the withdrawal of that one when `None`.
    pub fn new_set_price(
        data_contract_id: Identifier,
        identity_contract_nonce: IdentityNonce,
        offer: Option<ContractFeeShareOffer>,
    ) -> Self {
        Self::SetPrice(ShareSetPriceTransition::V0(ShareSetPriceTransitionV0 {
            base: Self::new_base(data_contract_id, identity_contract_nonce),
            offer,
        }))
    }

    /// The purchase of `shares` fee shares of `data_contract_id` from the offer of
    /// `seller_id`, for at most `total_agreed_price` credits in all.
    pub fn new_purchase(
        data_contract_id: Identifier,
        identity_contract_nonce: IdentityNonce,
        seller_id: Identifier,
        shares: u32,
        total_agreed_price: Credits,
    ) -> Self {
        Self::Purchase(SharePurchaseTransition::V0(SharePurchaseTransitionV0 {
            base: Self::new_base(data_contract_id, identity_contract_nonce),
            seller_id,
            shares,
            total_agreed_price,
        }))
    }

    fn new_base(
        data_contract_id: Identifier,
        identity_contract_nonce: IdentityNonce,
    ) -> ShareBaseTransition {
        ShareBaseTransition::V0(ShareBaseTransitionV0 {
            identity_contract_nonce,
            data_contract_id,
        })
    }
}

/// What every fee share transition answers.
pub trait ShareTransitionV0Methods {
    /// The base: the contract and the signer's nonce for it.
    fn base(&self) -> &ShareBaseTransition;
    /// The base, to change it.
    fn base_mut(&mut self) -> &mut ShareBaseTransition;
    /// The contract whose fee shares the transition acts on.
    fn data_contract_id(&self) -> Identifier;
    /// Sets the contract.
    fn set_data_contract_id(&mut self, id: Identifier);
    /// The signer's nonce for the contract.
    fn identity_contract_nonce(&self) -> IdentityNonce;
    /// Sets the signer's nonce for the contract.
    fn set_identity_contract_nonce(&mut self, nonce: IdentityNonce);
    /// The name of the action, as its `$action` tag spells it.
    fn action_name(&self) -> &'static str;
    /// Holds the transition to its pure-data rules.
    ///
    /// # Parameters
    /// * `owner_id`: The identity that signs the batch.
    /// * `platform_version`: Selects the generation of the rules.
    ///
    /// # Returns
    /// * `Ok(SimpleConsensusValidationResult)`: valid, the first rule broken, or not active
    ///   where the platform version does not select fee shares.
    /// * `Err(ProtocolError)` when a generation is unknown.
    fn validate_structure(
        &self,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>;
}

impl ShareTransitionV0Methods for ShareTransition {
    fn base(&self) -> &ShareBaseTransition {
        match self {
            ShareTransition::Transfer(transfer) => transfer.base(),
            ShareTransition::SetPrice(set_price) => set_price.base(),
            ShareTransition::Purchase(purchase) => purchase.base(),
        }
    }

    fn base_mut(&mut self) -> &mut ShareBaseTransition {
        match self {
            ShareTransition::Transfer(transfer) => transfer.base_mut(),
            ShareTransition::SetPrice(set_price) => set_price.base_mut(),
            ShareTransition::Purchase(purchase) => purchase.base_mut(),
        }
    }

    fn data_contract_id(&self) -> Identifier {
        self.base().data_contract_id()
    }

    fn set_data_contract_id(&mut self, id: Identifier) {
        self.base_mut().set_data_contract_id(id);
    }

    fn identity_contract_nonce(&self) -> IdentityNonce {
        self.base().identity_contract_nonce()
    }

    fn set_identity_contract_nonce(&mut self, nonce: IdentityNonce) {
        self.base_mut().set_identity_contract_nonce(nonce);
    }

    fn action_name(&self) -> &'static str {
        match self {
            ShareTransition::Transfer(_) => "transfer",
            ShareTransition::SetPrice(_) => "setPrice",
            ShareTransition::Purchase(_) => "purchase",
        }
    }

    fn validate_structure(
        &self,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match self {
            ShareTransition::Transfer(transfer) => {
                transfer.validate_structure(owner_id, platform_version)
            }
            ShareTransition::SetPrice(set_price) => {
                set_price.validate_structure(owner_id, platform_version)
            }
            ShareTransition::Purchase(purchase) => {
                purchase.validate_structure(owner_id, platform_version)
            }
        }
    }
}

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
pub(crate) mod json_convertible_tests {
    use super::*;
    use crate::state_transition::batch_transition::batched_transition::{
        share_purchase_transition, share_set_price_transition, share_transfer_transition,
    };

    #[test]
    fn should_round_trip_a_share_transition_tagged_with_its_action() {
        for (transition, action) in [
            (
                ShareTransition::Transfer(
                    share_transfer_transition::json_convertible_tests::fixture(),
                ),
                "transfer",
            ),
            (
                ShareTransition::SetPrice(
                    share_set_price_transition::json_convertible_tests::fixture(),
                ),
                "setPrice",
            ),
            (
                ShareTransition::SetPrice(
                    share_set_price_transition::json_convertible_tests::withdrawal(),
                ),
                "setPrice",
            ),
            (
                ShareTransition::Purchase(
                    share_purchase_transition::json_convertible_tests::fixture(),
                ),
                "purchase",
            ),
        ] {
            let json = transition.to_json().expect("to_json");
            assert_eq!(
                json.as_object()
                    .and_then(|object| object.get("$action"))
                    .and_then(|action| action.as_str()),
                Some(action)
            );
            assert_eq!(
                ShareTransition::from_json(json).expect("from_json"),
                transition
            );

            let value = transition.to_object().expect("to_object");
            assert_eq!(
                ShareTransition::from_object(value).expect("from_object"),
                transition
            );
            assert_eq!(transition.action_name(), action);
        }
    }
}
