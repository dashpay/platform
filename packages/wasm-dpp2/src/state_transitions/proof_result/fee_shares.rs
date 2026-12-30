//! The proof results of the fee share transitions: the state the proof of a claim of a shared
//! owner pot, of a transfer, of the setting of a price and of a purchase shows.
//!
//! Each is the state of the keys the transition names, at the block the proof is of. It is the
//! affected state, not evidence that the transition executed: whether it did is what the
//! receipt of its transaction says. None of them names an amount a claim paid or a purchase
//! charged, which no proof gives.

use crate::IdentifierWasm;
use crate::data_contract::{
    ContractFeeShareHoldingJs, ContractFeeShareOfferJs, fee_share_holding_to_js,
    fee_share_offer_to_js,
};
use crate::error::{WasmDppError, WasmDppResult};
use crate::impl_wasm_type_info;
use crate::serialization::conversions::{
    from_json, js_value_to_platform_value, to_json, to_object,
};
use dpp::data_contract::config::fee_shares::{
    ContractFeeShareClaimState, ContractFeeShareHolding, ContractFeeShareOffer,
    ContractFeeShareOfferState, ContractFeeSharePurchaseState, ContractFeeShareTransferState,
};
use dpp::data_contract::document_type::action_fees::ContractFeePotLastClaim;
use dpp::platform_value;
use js_sys::{BigInt, Object, Reflect};
use serde::{Deserialize, Serialize};
use wasm_bindgen::JsCast;
use wasm_bindgen::JsValue;
use wasm_bindgen::prelude::wasm_bindgen;

#[wasm_bindgen(typescript_custom_section)]
const FEE_SHARE_PROOF_RESULTS_TS: &str = r#"
/** The last payout of a whole fee pot: its epoch, the time of its block and who signed it. */
export interface ContractFeePotLastClaim {
  epochIndex: number;
  /** The time of the block that paid the pot out, in milliseconds. */
  timeMs: bigint;
  claimantId: Identifier;
}

/** `ContractFeePotLastClaim` as a plain object. */
export interface ContractFeePotLastClaimObject {
  epochIndex: number;
  timeMs: bigint;
  claimantId: Uint8Array;
}

/** `ContractFeePotLastClaim` as JSON. */
export interface ContractFeePotLastClaimJSON {
  epochIndex: number;
  timeMs: number | string;
  claimantId: string;
}

/** `VerifiedContractFeeShareClaim` as a plain object. A key of what is absent holds `undefined`. */
export interface VerifiedContractFeeShareClaimObject {
  contractId: Uint8Array;
  claimantId: Uint8Array;
  balance: bigint;
  holding?: ContractFeeShareHolding;
  potCredits: bigint;
  paidOut: bigint;
  owed: bigint;
  lastClaim?: ContractFeePotLastClaimObject;
}

/**
 * `VerifiedContractFeeShareClaim` as JSON. An amount is a number up to
 * `Number.MAX_SAFE_INTEGER` and a decimal string above it: `BigInt(value)` reads both. What is
 * absent is `null`.
 */
export interface VerifiedContractFeeShareClaimJSON {
  contractId: string;
  claimantId: string;
  balance: number | string;
  holding: ContractFeeShareHoldingJSON | null;
  potCredits: number | string;
  paidOut: number | string;
  owed: number | string;
  lastClaim: ContractFeePotLastClaimJSON | null;
}

/** `VerifiedContractFeeShareTransfer` as a plain object. A key of what is absent holds `undefined`. */
export interface VerifiedContractFeeShareTransferObject {
  contractId: Uint8Array;
  senderId: Uint8Array;
  senderHolding?: ContractFeeShareHolding;
  senderOffer?: ContractFeeShareOffer;
  recipientId: Uint8Array;
  recipientHolding?: ContractFeeShareHolding;
}

/** `VerifiedContractFeeShareTransfer` as JSON. What is absent is `null`. */
export interface VerifiedContractFeeShareTransferJSON {
  contractId: string;
  senderId: string;
  senderHolding: ContractFeeShareHoldingJSON | null;
  senderOffer: ContractFeeShareOfferJSON | null;
  recipientId: string;
  recipientHolding: ContractFeeShareHoldingJSON | null;
}

/** `VerifiedContractFeeShareOffer` as a plain object. A key of what is absent holds `undefined`. */
export interface VerifiedContractFeeShareOfferObject {
  contractId: Uint8Array;
  sellerId: Uint8Array;
  offer?: ContractFeeShareOffer;
}

/** `VerifiedContractFeeShareOffer` as JSON. What is absent is `null`. */
export interface VerifiedContractFeeShareOfferJSON {
  contractId: string;
  sellerId: string;
  offer: ContractFeeShareOfferJSON | null;
}

/** `VerifiedContractFeeSharePurchase` as a plain object. A key of what is absent holds `undefined`. */
export interface VerifiedContractFeeSharePurchaseObject {
  contractId: Uint8Array;
  buyerId: Uint8Array;
  buyerHolding?: ContractFeeShareHolding;
  buyerBalance: bigint;
  sellerId: Uint8Array;
  sellerHolding?: ContractFeeShareHolding;
  sellerOffer?: ContractFeeShareOffer;
  sellerBalance?: bigint;
}

/** `VerifiedContractFeeSharePurchase` as JSON. What is absent is `null`. */
export interface VerifiedContractFeeSharePurchaseJSON {
  contractId: string;
  buyerId: string;
  buyerHolding: ContractFeeShareHoldingJSON | null;
  buyerBalance: number | string;
  sellerId: string;
  sellerHolding: ContractFeeShareHoldingJSON | null;
  sellerOffer: ContractFeeShareOfferJSON | null;
  sellerBalance: number | string | null;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "ContractFeePotLastClaim")]
    pub type ContractFeePotLastClaimJs;

    #[wasm_bindgen(typescript_type = "VerifiedContractFeeShareClaimObject")]
    pub type VerifiedContractFeeShareClaimObjectJs;

    #[wasm_bindgen(typescript_type = "VerifiedContractFeeShareClaimJSON")]
    pub type VerifiedContractFeeShareClaimJSONJs;

    #[wasm_bindgen(typescript_type = "VerifiedContractFeeShareTransferObject")]
    pub type VerifiedContractFeeShareTransferObjectJs;

    #[wasm_bindgen(typescript_type = "VerifiedContractFeeShareTransferJSON")]
    pub type VerifiedContractFeeShareTransferJSONJs;

    #[wasm_bindgen(typescript_type = "VerifiedContractFeeShareOfferObject")]
    pub type VerifiedContractFeeShareOfferObjectJs;

    #[wasm_bindgen(typescript_type = "VerifiedContractFeeShareOfferJSON")]
    pub type VerifiedContractFeeShareOfferJSONJs;

    #[wasm_bindgen(typescript_type = "VerifiedContractFeeSharePurchaseObject")]
    pub type VerifiedContractFeeSharePurchaseObjectJs;

    #[wasm_bindgen(typescript_type = "VerifiedContractFeeSharePurchaseJSON")]
    pub type VerifiedContractFeeSharePurchaseJSONJs;
}

/// `toObject`, `fromObject`, `toJSON` and `fromJSON` of a proof result that wraps a state dpp
/// serializes: each is dpp's own shape. `fromObject` reads a `bigint` over the whole 128 bits,
/// which the totals of a fee shares state take.
macro_rules! impl_fee_share_state_conversions {
    ($wasm_ty:ty, $js_class:ident, $object_type:ty, $json_type:ty) => {
        #[wasm_bindgen(js_class = $js_class)]
        impl $wasm_ty {
            #[wasm_bindgen(js_name = "toObject")]
            pub fn to_object(&self) -> WasmDppResult<$object_type> {
                to_object(self).map(Into::into)
            }

            #[wasm_bindgen(js_name = "fromObject")]
            pub fn from_object(object: $object_type) -> WasmDppResult<$wasm_ty> {
                let value = js_value_to_platform_value(&object.into())?;
                platform_value::from_value(value)
                    .map_err(|e| WasmDppError::serialization(format!("fromObject: {}", e)))
            }

            #[wasm_bindgen(js_name = "toJSON")]
            pub fn to_json(&self) -> WasmDppResult<$json_type> {
                to_json(self).map(Into::into)
            }

            #[wasm_bindgen(js_name = "fromJSON")]
            pub fn from_json(json: $json_type) -> WasmDppResult<$wasm_ty> {
                from_json(json.into())
            }
        }
    };
}

fn holding(
    holding: &Option<ContractFeeShareHolding>,
) -> WasmDppResult<Option<ContractFeeShareHoldingJs>> {
    holding.as_ref().map(fee_share_holding_to_js).transpose()
}

fn offer(offer: &Option<ContractFeeShareOffer>) -> WasmDppResult<Option<ContractFeeShareOfferJs>> {
    offer.as_ref().map(fee_share_offer_to_js).transpose()
}

/// `last_claim` as `ContractFeePotLastClaim` declares it, with its claimant as an `Identifier`.
fn last_claim(last_claim: &ContractFeePotLastClaim) -> ContractFeePotLastClaimJs {
    let result = Object::new();
    for (key, value) in [
        ("epochIndex", JsValue::from(last_claim.epoch_index)),
        ("timeMs", BigInt::from(last_claim.time_ms).into()),
        (
            "claimantId",
            IdentifierWasm::from(last_claim.claimant_id).into(),
        ),
    ] {
        // Setting a property of an object made here cannot fail.
        let _ = Reflect::set(&result, &key.into(), &value);
    }
    JsValue::from(result).unchecked_into()
}

/// `VerifiedContractFeeShareClaim` proof-result wrapper: the state the proof of a
/// `ContractFeeClaim` of the owner pot of a contract that declares fee shares shows, at the
/// block the proof is of.
///
/// It is the affected state, not evidence that the claim executed, and it does not say how many
/// credits the claim paid: no proof does. Right after a claim `owed` is 0, but a fee that
/// reaches the pot later in the same block is owed to the same holding again, and a holding
/// that earned nothing since an earlier claim is owed 0 without any claim. What a holding is
/// owed before a claim is what the holding query reads.
#[wasm_bindgen(js_name = "VerifiedContractFeeShareClaim")]
#[derive(Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VerifiedContractFeeShareClaimWasm(ContractFeeShareClaimState);

impl From<ContractFeeShareClaimState> for VerifiedContractFeeShareClaimWasm {
    fn from(state: ContractFeeShareClaimState) -> Self {
        Self(state)
    }
}

#[wasm_bindgen(js_class = VerifiedContractFeeShareClaim)]
impl VerifiedContractFeeShareClaimWasm {
    /// The contract whose fee shares are claimed
    #[wasm_bindgen(getter = "contractId")]
    pub fn contract_id(&self) -> IdentifierWasm {
        self.0.contract_id.into()
    }

    /// The identity that signed the claim
    #[wasm_bindgen(getter = "claimantId")]
    pub fn claimant_id(&self) -> IdentifierWasm {
        self.0.claimant_id.into()
    }

    /// The claimant's credit balance
    #[wasm_bindgen(getter = "balance")]
    pub fn balance(&self) -> u64 {
        self.0.balance
    }

    /// The claimant's holding; undefined when it holds none: an identity that never held any,
    /// or one whose holding had no shares left and was removed by the claim that paid what it
    /// had unclaimed
    #[wasm_bindgen(getter = "holding")]
    pub fn holding(&self) -> WasmDppResult<Option<ContractFeeShareHoldingJs>> {
        holding(&self.0.holding)
    }

    /// The credits in the contract's owner fee pot
    #[wasm_bindgen(getter = "potCredits")]
    pub fn pot_credits(&self) -> u64 {
        self.0.pot_credits
    }

    /// What the holders of the contract's fee shares were ever paid out of the pot, up to 128
    /// bits
    #[wasm_bindgen(getter = "paidOut")]
    pub fn paid_out(&self) -> BigInt {
        BigInt::from(self.0.paid_out)
    }

    /// What the holding is owed out of the pot in this state: 0 without a holding, and right
    /// after a claim. Not what the claim paid
    #[wasm_bindgen(getter = "owed")]
    pub fn owed(&self) -> u64 {
        self.0.owed
    }

    /// The last payout of the whole pot, from before the contract declared fee shares;
    /// undefined when there was none. A claim of a holding neither reads nor writes it
    #[wasm_bindgen(getter = "lastClaim")]
    pub fn last_claim(&self) -> Option<ContractFeePotLastClaimJs> {
        self.0.last_claim.as_ref().map(last_claim)
    }
}

impl_fee_share_state_conversions!(
    VerifiedContractFeeShareClaimWasm,
    VerifiedContractFeeShareClaim,
    VerifiedContractFeeShareClaimObjectJs,
    VerifiedContractFeeShareClaimJSONJs
);
impl_wasm_type_info!(
    VerifiedContractFeeShareClaimWasm,
    VerifiedContractFeeShareClaim
);

/// `VerifiedContractFeeShareTransfer` proof-result wrapper: the state the proof of a transfer
/// of fee shares shows, at the block the proof is of: the holdings of the two identities the
/// transfer names, and the sender's offer of shares for sale, which a transfer lowers when it
/// leaves the sender with fewer free shares than it offers.
///
/// It is the affected state, not evidence that the transfer executed: a later transfer or claim
/// of either identity changes the same holdings again, and a holding names neither a nonce nor
/// how many shares moved.
#[wasm_bindgen(js_name = "VerifiedContractFeeShareTransfer")]
#[derive(Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VerifiedContractFeeShareTransferWasm(ContractFeeShareTransferState);

impl From<ContractFeeShareTransferState> for VerifiedContractFeeShareTransferWasm {
    fn from(state: ContractFeeShareTransferState) -> Self {
        Self(state)
    }
}

#[wasm_bindgen(js_class = VerifiedContractFeeShareTransfer)]
impl VerifiedContractFeeShareTransferWasm {
    /// The contract whose fee shares the transfer names
    #[wasm_bindgen(getter = "contractId")]
    pub fn contract_id(&self) -> IdentifierWasm {
        self.0.contract_id.into()
    }

    /// The identity that signed the transfer
    #[wasm_bindgen(getter = "senderId")]
    pub fn sender_id(&self) -> IdentifierWasm {
        self.0.sender_id.into()
    }

    /// The sender's holding; undefined when it holds none: a sender left with no shares and
    /// nothing unclaimed is removed
    #[wasm_bindgen(getter = "senderHolding")]
    pub fn sender_holding(&self) -> WasmDppResult<Option<ContractFeeShareHoldingJs>> {
        holding(&self.0.sender_holding)
    }

    /// The sender's offer of shares for sale; undefined when it has none
    #[wasm_bindgen(getter = "senderOffer")]
    pub fn sender_offer(&self) -> WasmDppResult<Option<ContractFeeShareOfferJs>> {
        offer(&self.0.sender_offer)
    }

    /// The identity the transfer names as its recipient
    #[wasm_bindgen(getter = "recipientId")]
    pub fn recipient_id(&self) -> IdentifierWasm {
        self.0.recipient_id.into()
    }

    /// The recipient's holding; undefined when it holds none
    #[wasm_bindgen(getter = "recipientHolding")]
    pub fn recipient_holding(&self) -> WasmDppResult<Option<ContractFeeShareHoldingJs>> {
        holding(&self.0.recipient_holding)
    }
}

impl_fee_share_state_conversions!(
    VerifiedContractFeeShareTransferWasm,
    VerifiedContractFeeShareTransfer,
    VerifiedContractFeeShareTransferObjectJs,
    VerifiedContractFeeShareTransferJSONJs
);
impl_wasm_type_info!(
    VerifiedContractFeeShareTransferWasm,
    VerifiedContractFeeShareTransfer
);

/// `VerifiedContractFeeShareOffer` proof-result wrapper: the state the proof of a `setPrice`
/// of fee shares shows, at the block the proof is of: the signer's offer.
///
/// It is the affected state, not evidence that the transition executed: a later `setPrice`, a
/// purchase from the offer or a transfer by the seller changes the offer again.
#[wasm_bindgen(js_name = "VerifiedContractFeeShareOffer")]
#[derive(Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VerifiedContractFeeShareOfferWasm(ContractFeeShareOfferState);

impl From<ContractFeeShareOfferState> for VerifiedContractFeeShareOfferWasm {
    fn from(state: ContractFeeShareOfferState) -> Self {
        Self(state)
    }
}

#[wasm_bindgen(js_class = VerifiedContractFeeShareOffer)]
impl VerifiedContractFeeShareOfferWasm {
    /// The contract whose fee shares the offer is of
    #[wasm_bindgen(getter = "contractId")]
    pub fn contract_id(&self) -> IdentifierWasm {
        self.0.contract_id.into()
    }

    /// The identity that signed the transition, whose offer this is
    #[wasm_bindgen(getter = "sellerId")]
    pub fn seller_id(&self) -> IdentifierWasm {
        self.0.seller_id.into()
    }

    /// The seller's offer; undefined when it has none: one it withdrew, one that was bought up
    /// or lowered to nothing, or one it never made
    #[wasm_bindgen(getter = "offer")]
    pub fn offer(&self) -> WasmDppResult<Option<ContractFeeShareOfferJs>> {
        offer(&self.0.offer)
    }
}

impl_fee_share_state_conversions!(
    VerifiedContractFeeShareOfferWasm,
    VerifiedContractFeeShareOffer,
    VerifiedContractFeeShareOfferObjectJs,
    VerifiedContractFeeShareOfferJSONJs
);
impl_wasm_type_info!(
    VerifiedContractFeeShareOfferWasm,
    VerifiedContractFeeShareOffer
);

/// `VerifiedContractFeeSharePurchase` proof-result wrapper: the state the proof of a purchase
/// of fee shares shows, at the block the proof is of: the holdings and the credit balances of
/// the buyer and of the seller, and the seller's offer.
///
/// It is the affected state, not evidence that the purchase executed, and it does not say what
/// was charged: the buyer pays the seller's price, which may be less than it agreed to. What
/// the block moved is the difference between this state and the state before the block.
#[wasm_bindgen(js_name = "VerifiedContractFeeSharePurchase")]
#[derive(Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VerifiedContractFeeSharePurchaseWasm(ContractFeeSharePurchaseState);

impl From<ContractFeeSharePurchaseState> for VerifiedContractFeeSharePurchaseWasm {
    fn from(state: ContractFeeSharePurchaseState) -> Self {
        Self(state)
    }
}

#[wasm_bindgen(js_class = VerifiedContractFeeSharePurchase)]
impl VerifiedContractFeeSharePurchaseWasm {
    /// The contract whose fee shares the purchase names
    #[wasm_bindgen(getter = "contractId")]
    pub fn contract_id(&self) -> IdentifierWasm {
        self.0.contract_id.into()
    }

    /// The identity that signed the purchase
    #[wasm_bindgen(getter = "buyerId")]
    pub fn buyer_id(&self) -> IdentifierWasm {
        self.0.buyer_id.into()
    }

    /// The buyer's holding; undefined when it holds none
    #[wasm_bindgen(getter = "buyerHolding")]
    pub fn buyer_holding(&self) -> WasmDppResult<Option<ContractFeeShareHoldingJs>> {
        holding(&self.0.buyer_holding)
    }

    /// The buyer's credit balance
    #[wasm_bindgen(getter = "buyerBalance")]
    pub fn buyer_balance(&self) -> u64 {
        self.0.buyer_balance
    }

    /// The identity the purchase names as its seller
    #[wasm_bindgen(getter = "sellerId")]
    pub fn seller_id(&self) -> IdentifierWasm {
        self.0.seller_id.into()
    }

    /// The seller's holding; undefined when it holds none: a seller the purchase left with no
    /// shares and nothing unclaimed is removed
    #[wasm_bindgen(getter = "sellerHolding")]
    pub fn seller_holding(&self) -> WasmDppResult<Option<ContractFeeShareHoldingJs>> {
        holding(&self.0.seller_holding)
    }

    /// The seller's offer; undefined when it has none: the purchase that takes the last
    /// offered share removes it
    #[wasm_bindgen(getter = "sellerOffer")]
    pub fn seller_offer(&self) -> WasmDppResult<Option<ContractFeeShareOfferJs>> {
        offer(&self.0.seller_offer)
    }

    /// The seller's credit balance; undefined when the seller named is no identity
    #[wasm_bindgen(getter = "sellerBalance")]
    pub fn seller_balance(&self) -> Option<u64> {
        self.0.seller_balance
    }
}

impl_fee_share_state_conversions!(
    VerifiedContractFeeSharePurchaseWasm,
    VerifiedContractFeeSharePurchase,
    VerifiedContractFeeSharePurchaseObjectJs,
    VerifiedContractFeeSharePurchaseJSONJs
);
impl_wasm_type_info!(
    VerifiedContractFeeSharePurchaseWasm,
    VerifiedContractFeeSharePurchase
);
