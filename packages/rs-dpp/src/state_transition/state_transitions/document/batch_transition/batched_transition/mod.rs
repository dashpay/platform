use self::{
    document_transition::DocumentTransitionSplitContent,
    share_transition::ShareTransitionSplitContent, token_transition::TokenTransitionSplitContent,
};
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::From;
use platform_serialization_derive::PlatformSplitContent;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

pub mod document_base_transition;
pub mod document_create_transition;
pub mod document_delete_transition;
pub mod document_erase_transition;
pub mod document_index_only_delete_transition;
pub mod document_purchase_transition;
pub mod document_replace_transition;
pub mod document_transfer_transition;
pub mod document_transition;
pub mod document_transition_action_type;
pub mod document_update_price_transition;
pub mod multi_party_action;
mod resolvers;
pub mod share_base_transition;
pub mod share_purchase_transition;
pub mod share_set_price_transition;
pub mod share_transfer_transition;
pub mod share_transition;
pub mod token_base_transition;
pub mod token_burn_from_pool_transition;
pub mod token_burn_transition;
pub mod token_claim_to_pool_transition;
pub mod token_claim_transition;
pub mod token_config_update_transition;
pub mod token_destroy_frozen_funds_transition;
pub mod token_direct_purchase_to_pool_transition;
pub mod token_direct_purchase_transition;
pub mod token_emergency_action_transition;
pub mod token_freeze_transition;
pub mod token_mint_to_pool_transition;
pub mod token_mint_transition;
pub mod token_set_price_for_direct_purchase_transition;
pub mod token_shield_transition;
pub mod token_shielded_transfer_transition;
pub mod token_transfer_transition;
pub mod token_transition;
pub mod token_transition_action_type;
pub mod token_unfreeze_transition;
pub mod token_unshield_transition;

use crate::prelude::IdentityNonce;
#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
use crate::serialization::JsonConvertible;
#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
use crate::serialization::ValueConvertible;
use crate::shielded::SerializedAction;
use crate::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
use crate::state_transition::batch_transition::batched_transition::share_transition::ShareTransitionV0Methods;
use crate::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
use crate::state_transition::batch_transition::document_base_transition::v1::v1_methods::DocumentBaseTransitionV1Methods;
use crate::tokens::token_payment_info::v1::v1_accessors::TokenPaymentInfoAccessorsV1;
use derive_more::Display;
pub use document_create_transition::DocumentCreateTransition;
pub use document_delete_transition::DocumentDeleteTransition;
pub use document_erase_transition::DocumentEraseTransition;
pub use document_index_only_delete_transition::DocumentIndexOnlyDeleteTransition;
pub use document_purchase_transition::DocumentPurchaseTransition;
pub use document_replace_transition::DocumentReplaceTransition;
pub use document_transfer_transition::DocumentTransferTransition;
pub use document_transition::DocumentTransition;
pub use document_update_price_transition::DocumentUpdatePriceTransition;
use platform_value::Identifier;
pub use share_transition::ShareTransition;
pub use token_transition::TokenTransition;

pub const PROPERTY_ACTION: &str = "$action";

#[derive(Debug, Clone, Encode, Decode, From, PartialEq, Display, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    // Internal tagging with the system-field key `$transition` — distinct
    // from the inner umbrellas' `$type` discriminator so both flatten into
    // the same wire shape without collision. Per the wasm-dpp2 convention
    // (no `data` wrapper), the inner umbrella's fields appear at the top
    // level alongside `$transition`. Resulting wire shape:
    //   { "$transition": "document", "$type": "create", "$formatVersion": "0", ... }
    serde(tag = "$transition", rename_all = "camelCase")
)]
#[derive(PlatformSplitContent)]
#[platform_split(embedded)]
pub enum BatchedTransition {
    #[display("DocumentTransition({})", "_0")]
    Document(DocumentTransition),
    #[display("TokenTransition({})", "_0")]
    Token(TokenTransition),
    // A fee share transition (`config.feeShares`). Appended last, so the encoding of a
    // document or token item does not move. Fee shares exist from protocol version 16: before
    // it a batch carrying one is refused as not active when it is decoded
    // (`StateTransition::check_active_version`).
    #[display("ShareTransition({})", "_0")]
    Share(ShareTransition),
}

#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
impl JsonConvertible for BatchedTransition {}

#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
impl ValueConvertible for BatchedTransition {}

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
pub(crate) mod json_convertible_tests {
    use super::*;
    use crate::state_transition::batch_transition::batched_transition::{
        document_create_transition, document_erase_transition, share_purchase_transition,
        share_set_price_transition, share_transfer_transition, token_burn_transition,
    };
    use document_transition::DocumentTransition;
    use token_transition::TokenTransition;

    /// Internally tagged with `$transition` — wire shape is
    /// `{"$transition": "<variant>", "$type": "<inner>", ...inner fields}`.
    /// Both discriminators sit at the top level (no envelope nesting).
    fn assert_umbrella_round_trip(transition: BatchedTransition, expected_transition: &str) {
        use crate::serialization::{JsonConvertible, ValueConvertible};

        let json = transition.to_json().expect("to_json");
        let json_obj = json.as_object().expect("json object");
        assert_eq!(
            json_obj.get("$transition").and_then(|v| v.as_str()),
            Some(expected_transition),
            "json `$transition` discriminator mismatch"
        );
        assert!(
            json_obj.get("$action").and_then(|v| v.as_str()).is_some(),
            "json inner `$action` discriminator missing"
        );
        let recovered_json = BatchedTransition::from_json(json).expect("from_json");
        assert_eq!(transition, recovered_json);

        let value = transition.to_object().expect("to_object");
        let value_map = value.as_map().expect("value map");
        let kv = value_map
            .iter()
            .find(|(k, _)| matches!(k, platform_value::Value::Text(s) if s == "$transition"))
            .expect("$transition key present");
        assert_eq!(
            kv.1,
            platform_value::Value::Text(expected_transition.to_string()),
            "value `$transition` discriminator mismatch"
        );
        let recovered_value = BatchedTransition::from_object(value).expect("from_object");
        assert_eq!(transition, recovered_value);
    }

    #[test]
    fn umbrella_document() {
        let inner = DocumentTransition::Create(
            document_create_transition::json_convertible_tests::fixture(),
        );
        assert_umbrella_round_trip(BatchedTransition::Document(inner), "document");
    }

    #[test]
    fn umbrella_document_erase() {
        let inner =
            DocumentTransition::Erase(document_erase_transition::json_convertible_tests::fixture());
        assert_umbrella_round_trip(BatchedTransition::Document(inner), "document");
    }

    #[test]
    fn umbrella_token() {
        let inner = TokenTransition::Burn(token_burn_transition::json_convertible_tests::fixture());
        assert_umbrella_round_trip(BatchedTransition::Token(inner), "token");
    }

    #[test]
    fn should_round_trip_a_share_item_tagged_as_share() {
        let inner =
            ShareTransition::Transfer(share_transfer_transition::json_convertible_tests::fixture());
        assert_umbrella_round_trip(BatchedTransition::Share(inner), "share");
    }

    /// The whole JSON of a share item of a batch, as a client reads and writes it.
    #[test]
    fn should_give_a_share_transfer_item_its_full_json_shape() {
        use crate::serialization::JsonConvertible;
        use platform_value::Identifier;
        use serde_json::json;

        let item = BatchedTransition::Share(ShareTransition::Transfer(
            share_transfer_transition::json_convertible_tests::fixture(),
        ));
        assert_eq!(
            item.to_json().expect("to_json"),
            json!({
                "$transition": "share",
                "$action": "transfer",
                "$formatVersion": "0",
                "$baseFormatVersion": "0",
                "$identity-contract-nonce": 14,
                "$dataContractId": Identifier::new([0xa1; 32]),
                "recipientId": Identifier::new([0xc3; 32]),
                "shares": 250_000,
            })
        );
    }

    /// The whole JSON of the two items that sell fee shares, as a client reads and writes
    /// them.
    #[test]
    fn should_give_a_share_set_price_and_a_share_purchase_item_their_full_json_shape() {
        use crate::serialization::JsonConvertible;
        use platform_value::Identifier;
        use serde_json::json;

        let set_price = BatchedTransition::Share(ShareTransition::SetPrice(
            share_set_price_transition::json_convertible_tests::fixture(),
        ));
        assert_eq!(
            set_price.to_json().expect("to_json"),
            json!({
                "$transition": "share",
                "$action": "setPrice",
                "$formatVersion": "0",
                "$baseFormatVersion": "0",
                "$identity-contract-nonce": 15,
                "$dataContractId": Identifier::new([0xa1; 32]),
                "offer": {
                    "shares": 250_000,
                    "pricePerShare": "9007199254740993",
                },
            })
        );
        assert_umbrella_round_trip(set_price, "share");

        let purchase = BatchedTransition::Share(ShareTransition::Purchase(
            share_purchase_transition::json_convertible_tests::fixture(),
        ));
        assert_eq!(
            purchase.to_json().expect("to_json"),
            json!({
                "$transition": "share",
                "$action": "purchase",
                "$formatVersion": "0",
                "$baseFormatVersion": "0",
                "$identity-contract-nonce": 16,
                "$dataContractId": Identifier::new([0xa1; 32]),
                "sellerId": Identifier::new([0xd4; 32]),
                "shares": 250_000,
                "totalAgreedPrice": "9007199254740993",
            })
        );
        assert_umbrella_round_trip(purchase, "share");
    }
}

#[derive(Debug, From, Clone, Copy, PartialEq, Display)]
pub enum BatchedTransitionRef<'a> {
    #[display("DocumentTransition({})", "_0")]
    Document(&'a DocumentTransition),
    #[display("TokenTransition({})", "_0")]
    Token(&'a TokenTransition),
    #[display("ShareTransition({})", "_0")]
    Share(&'a ShareTransition),
}

#[derive(Debug, From, PartialEq, Display)]
pub enum BatchedTransitionMutRef<'a> {
    #[display("DocumentTransition({})", "_0")]
    Document(&'a mut DocumentTransition),
    #[display("TokenTransition({})", "_0")]
    Token(&'a mut TokenTransition),
    #[display("ShareTransition({})", "_0")]
    Share(&'a mut ShareTransition),
}

impl<'a> BatchedTransitionRef<'a> {
    /// Actions of the token pool operation or the document's shielded token payment.
    /// A document whose token cost is paid from the token's shielded pool
    /// (`TokenPaymentInfo::V1`) spends pool notes exactly as an unshield does.
    /// An empty bundle is still present and must be checked by the caller.
    pub fn shielded_actions(&self) -> Option<&'a [SerializedAction]> {
        match *self {
            Self::Token(token) => token.shielded_pool_actions(),
            Self::Document(doc) => doc
                .base()
                .token_payment_info_ref()
                .as_ref()
                .and_then(|info| info.shielded_payment())
                .map(|payment| payment.actions.as_slice()),
            // A fee share transition touches no shielded pool
            Self::Share(_) => None,
        }
    }

    pub fn to_owned_transition(&self) -> BatchedTransition {
        match self {
            BatchedTransitionRef::Document(doc_ref) => {
                BatchedTransition::Document((*doc_ref).clone())
            }
            BatchedTransitionRef::Token(tok_ref) => BatchedTransition::Token((*tok_ref).clone()),
            BatchedTransitionRef::Share(share_ref) => {
                BatchedTransition::Share((*share_ref).clone())
            }
        }
    }

    pub fn identity_contract_nonce(&self) -> IdentityNonce {
        match self {
            BatchedTransitionRef::Document(document_transition) => {
                document_transition.identity_contract_nonce()
            }
            BatchedTransitionRef::Token(token_transition) => {
                token_transition.identity_contract_nonce()
            }
            BatchedTransitionRef::Share(share_transition) => {
                share_transition.identity_contract_nonce()
            }
        }
    }

    pub fn data_contract_id(&self) -> Identifier {
        match self {
            BatchedTransitionRef::Document(document_transition) => {
                document_transition.data_contract_id()
            }
            BatchedTransitionRef::Token(token_transition) => token_transition.data_contract_id(),
            BatchedTransitionRef::Share(share_transition) => share_transition.data_contract_id(),
        }
    }
}

impl BatchedTransition {
    /// The shielded actions carried by this item, if any.
    pub fn shielded_actions(&self) -> Option<&[SerializedAction]> {
        self.borrow_as_ref().shielded_actions()
    }

    pub fn borrow_as_ref(&self) -> BatchedTransitionRef<'_> {
        match self {
            BatchedTransition::Document(doc) => {
                // Create a reference to a DocumentTransition
                BatchedTransitionRef::Document(doc)
            }
            BatchedTransition::Token(tok) => {
                // Create a reference to a TokenTransition
                BatchedTransitionRef::Token(tok)
            }
            BatchedTransition::Share(share) => BatchedTransitionRef::Share(share),
        }
    }

    pub fn borrow_as_mut(&mut self) -> BatchedTransitionMutRef<'_> {
        match self {
            BatchedTransition::Document(doc) => {
                // Create a reference to a DocumentTransition
                BatchedTransitionMutRef::Document(doc)
            }
            BatchedTransition::Token(tok) => {
                // Create a reference to a TokenTransition
                BatchedTransitionMutRef::Token(tok)
            }
            BatchedTransition::Share(share) => BatchedTransitionMutRef::Share(share),
        }
    }

    pub fn set_identity_contract_nonce(&mut self, identity_contract_nonce: IdentityNonce) {
        match self {
            BatchedTransition::Document(document_transition) => {
                document_transition.set_identity_contract_nonce(identity_contract_nonce)
            }
            BatchedTransition::Token(token_transition) => {
                token_transition.set_identity_contract_nonce(identity_contract_nonce)
            }
            BatchedTransition::Share(share_transition) => {
                share_transition.set_identity_contract_nonce(identity_contract_nonce)
            }
        }
    }
}
