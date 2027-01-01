//! The items of a batch as a host describes them: one JSON list of tagged items, each with
//! the inputs its single-item call takes, in wire order, read into the SDK's
//! [`BatchItemRequest`]s.
//!
//! An item is an object whose `kind` names it (`document_create`, `token_mint`, ...).
//! Identifiers are base58 strings and byte strings hex. A field an item does not take is
//! refused, so a misspelled optional field never passes unnoticed. The contract nonce is
//! never an input: the SDK reserves the nonces of a batch as one range. The text is bounded
//! before it is read: its size, its number of items, its nesting and the properties of a
//! document. What an item means is the SDK's to resolve ([`ResolvedBatch`]).
//!
//! [`ResolvedBatch`]: dash_sdk::platform::transition::batch::ResolvedBatch

use std::collections::BTreeMap;

use dash_sdk::dpp::balances::credits::TokenAmount;
use dash_sdk::dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType;
use dash_sdk::dpp::data_contract::TokenContractPosition;
use dash_sdk::dpp::fee::Credits;
use dash_sdk::dpp::platform_value::string_encoding::Encoding;
use dash_sdk::dpp::platform_value::Value;
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::dpp::tokens::emergency_action::TokenEmergencyAction;
use dash_sdk::dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
use dash_sdk::dpp::tokens::token_payment_info::v0::TokenPaymentInfoV0;
use dash_sdk::dpp::tokens::token_payment_info::TokenPaymentInfo;
use dash_sdk::dpp::tokens::token_pricing_schedule::TokenPricingSchedule;
use dash_sdk::platform::transition::batch::{BatchItemRequest, TokenGroupRequest};
use serde::{de::Error as _, Deserialize, Deserializer};

use crate::document::DocumentActionFeeAgreementJson;
use crate::FFIError;

/// The fewest items a batch call takes. One item keeps the typed result of its single-item
/// call, which a batch result does not carry.
pub const MIN_BATCH_ITEMS: usize = 2;

/// The largest batch item text read, in bytes.
pub const MAX_BATCH_ITEMS_JSON_BYTES: usize = 512 * 1024;

/// The most items the text may list. The active protocol's limit, which the SDK applies
/// before reading anything from Platform, is lower.
pub const MAX_BATCH_JSON_ITEMS: usize = 64;

/// The deepest nesting of arrays and objects the text may hold, the list itself included.
pub const MAX_BATCH_JSON_DEPTH: usize = 16;

/// The most properties a document item may carry.
pub const MAX_BATCH_DOCUMENT_PROPERTIES: usize = 256;

fn base58<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Identifier, D::Error> {
    let text = String::deserialize(deserializer)?;
    Identifier::from_string(&text, Encoding::Base58).map_err(D::Error::custom)
}

fn base58_option<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Identifier>, D::Error> {
    Option::<String>::deserialize(deserializer)?
        .map(|text| Identifier::from_string(&text, Encoding::Base58).map_err(D::Error::custom))
        .transpose()
}

fn hex32_option<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<[u8; 32]>, D::Error> {
    Option::<String>::deserialize(deserializer)?
        .map(|text| {
            let bytes = hex::decode(&text).map_err(D::Error::custom)?;
            <[u8; 32]>::try_from(bytes.as_slice())
                .map_err(|_| D::Error::custom("expected 32 bytes of hex"))
        })
        .transpose()
}

/// Who pays a document's gas fees, as `TokenPaymentInfo` states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GasFeesPaidByJson {
    DocumentOwner,
    ContractOwner,
    PreferContractOwner,
}

/// The token payment a document item agrees to.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenPaymentJson {
    /// The contract of the paying token, when it is not the document's own contract.
    #[serde(default, deserialize_with = "base58_option")]
    pub payment_token_contract_id: Option<Identifier>,
    pub token_contract_position: TokenContractPosition,
    #[serde(default)]
    pub minimum_token_cost: Option<TokenAmount>,
    #[serde(default)]
    pub maximum_token_cost: Option<TokenAmount>,
    #[serde(default = "document_owner")]
    pub gas_fees_paid_by: GasFeesPaidByJson,
}

fn document_owner() -> GasFeesPaidByJson {
    GasFeesPaidByJson::DocumentOwner
}

/// A group action a token item proposes or confirms.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenGroupJson {
    /// The group's position in the token's contract.
    pub position: u16,
    /// Whether this item proposes the action. A proposer's action id is computed by the SDK.
    pub proposer: bool,
    /// The id of the action a confirmation signs.
    #[serde(default, deserialize_with = "base58_option")]
    pub action_id: Option<Identifier>,
}

/// One tier of a token's direct purchase price.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenPriceTierJson {
    pub amount: TokenAmount,
    pub price: Credits,
}

/// A token's direct purchase price: one price for every amount, or a price per tier.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum TokenPricingJson {
    SinglePrice { price: Credits },
    SetPrices { prices: Vec<TokenPriceTierJson> },
}

/// Which distribution a token claim draws from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenDistributionJson {
    PreProgrammed,
    Perpetual,
    OncePerIdentity,
}

/// What a token emergency action does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenEmergencyActionJson {
    Pause,
    Resume,
}

/// One item of a batch, tagged with its kind.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BatchItemJson {
    DocumentCreate {
        #[serde(deserialize_with = "base58")]
        contract_id: Identifier,
        document_type: String,
        /// The new document's properties, as `dash_sdk_document_create` takes them.
        properties: serde_json::Value,
        /// The entropy of the document id; random when absent.
        #[serde(default, deserialize_with = "hex32_option")]
        entropy: Option<[u8; 32]>,
        #[serde(default)]
        payment: Option<TokenPaymentJson>,
        /// What the signer agrees to pay in action fees; required when the document type charges
        /// for the action.
        #[serde(default)]
        action_fee_agreement: Option<DocumentActionFeeAgreementJson>,
        /// The most a contested document pays into the contest it joins.
        #[serde(default)]
        contest_fund: Option<Credits>,
    },
    DocumentReplace {
        #[serde(deserialize_with = "base58")]
        contract_id: Identifier,
        document_type: String,
        #[serde(deserialize_with = "base58")]
        document_id: Identifier,
        /// Every property of the replaced document.
        properties: serde_json::Value,
        #[serde(default)]
        payment: Option<TokenPaymentJson>,
        #[serde(default)]
        action_fee_agreement: Option<DocumentActionFeeAgreementJson>,
    },
    DocumentDelete {
        #[serde(deserialize_with = "base58")]
        contract_id: Identifier,
        document_type: String,
        #[serde(deserialize_with = "base58")]
        document_id: Identifier,
        #[serde(default)]
        payment: Option<TokenPaymentJson>,
        #[serde(default)]
        action_fee_agreement: Option<DocumentActionFeeAgreementJson>,
    },
    DocumentTransfer {
        #[serde(deserialize_with = "base58")]
        contract_id: Identifier,
        document_type: String,
        #[serde(deserialize_with = "base58")]
        document_id: Identifier,
        #[serde(deserialize_with = "base58")]
        recipient_id: Identifier,
        #[serde(default)]
        payment: Option<TokenPaymentJson>,
        #[serde(default)]
        action_fee_agreement: Option<DocumentActionFeeAgreementJson>,
    },
    DocumentUpdatePrice {
        #[serde(deserialize_with = "base58")]
        contract_id: Identifier,
        document_type: String,
        #[serde(deserialize_with = "base58")]
        document_id: Identifier,
        price: Credits,
        #[serde(default)]
        payment: Option<TokenPaymentJson>,
        #[serde(default)]
        action_fee_agreement: Option<DocumentActionFeeAgreementJson>,
    },
    DocumentPurchase {
        #[serde(deserialize_with = "base58")]
        contract_id: Identifier,
        document_type: String,
        #[serde(deserialize_with = "base58")]
        document_id: Identifier,
        price: Credits,
        #[serde(default)]
        payment: Option<TokenPaymentJson>,
        #[serde(default)]
        action_fee_agreement: Option<DocumentActionFeeAgreementJson>,
    },
    TokenMint {
        #[serde(deserialize_with = "base58")]
        contract_id: Identifier,
        token_position: TokenContractPosition,
        amount: TokenAmount,
        #[serde(default, deserialize_with = "base58_option")]
        recipient_id: Option<Identifier>,
        #[serde(default)]
        public_note: Option<String>,
        #[serde(default)]
        group: Option<TokenGroupJson>,
    },
    TokenBurn {
        #[serde(deserialize_with = "base58")]
        contract_id: Identifier,
        token_position: TokenContractPosition,
        amount: TokenAmount,
        #[serde(default)]
        public_note: Option<String>,
        #[serde(default)]
        group: Option<TokenGroupJson>,
    },
    TokenTransfer {
        #[serde(deserialize_with = "base58")]
        contract_id: Identifier,
        token_position: TokenContractPosition,
        amount: TokenAmount,
        #[serde(deserialize_with = "base58")]
        recipient_id: Identifier,
        #[serde(default)]
        public_note: Option<String>,
    },
    TokenFreeze {
        #[serde(deserialize_with = "base58")]
        contract_id: Identifier,
        token_position: TokenContractPosition,
        #[serde(deserialize_with = "base58")]
        identity_id: Identifier,
        #[serde(default)]
        public_note: Option<String>,
        #[serde(default)]
        group: Option<TokenGroupJson>,
    },
    TokenUnfreeze {
        #[serde(deserialize_with = "base58")]
        contract_id: Identifier,
        token_position: TokenContractPosition,
        #[serde(deserialize_with = "base58")]
        identity_id: Identifier,
        #[serde(default)]
        public_note: Option<String>,
        #[serde(default)]
        group: Option<TokenGroupJson>,
    },
    TokenDestroyFrozenFunds {
        #[serde(deserialize_with = "base58")]
        contract_id: Identifier,
        token_position: TokenContractPosition,
        #[serde(deserialize_with = "base58")]
        identity_id: Identifier,
        #[serde(default)]
        public_note: Option<String>,
        #[serde(default)]
        group: Option<TokenGroupJson>,
    },
    TokenClaim {
        #[serde(deserialize_with = "base58")]
        contract_id: Identifier,
        token_position: TokenContractPosition,
        distribution: TokenDistributionJson,
        #[serde(default)]
        public_note: Option<String>,
    },
    TokenEmergencyAction {
        #[serde(deserialize_with = "base58")]
        contract_id: Identifier,
        token_position: TokenContractPosition,
        action: TokenEmergencyActionJson,
        #[serde(default)]
        public_note: Option<String>,
        #[serde(default)]
        group: Option<TokenGroupJson>,
    },
    TokenSetPrice {
        #[serde(deserialize_with = "base58")]
        contract_id: Identifier,
        token_position: TokenContractPosition,
        /// The new price; absent or null stops direct purchases.
        #[serde(default)]
        pricing: Option<TokenPricingJson>,
        #[serde(default)]
        public_note: Option<String>,
        #[serde(default)]
        group: Option<TokenGroupJson>,
    },
    TokenDirectPurchase {
        #[serde(deserialize_with = "base58")]
        contract_id: Identifier,
        token_position: TokenContractPosition,
        amount: TokenAmount,
        total_agreed_price: Credits,
    },
}

fn properties(
    index: usize,
    values: serde_json::Value,
) -> Result<BTreeMap<String, Value>, FFIError> {
    serde_json::from_value(values)
        .map_err(|e| FFIError::InvalidParameter(format!("batch item {index}: properties: {e}")))
}

fn payment(payment: Option<TokenPaymentJson>) -> Option<TokenPaymentInfo> {
    payment.map(|payment| {
        TokenPaymentInfo::V0(TokenPaymentInfoV0 {
            payment_token_contract_id: payment.payment_token_contract_id,
            token_contract_position: payment.token_contract_position,
            minimum_token_cost: payment.minimum_token_cost,
            maximum_token_cost: payment.maximum_token_cost,
            gas_fees_paid_by: match payment.gas_fees_paid_by {
                GasFeesPaidByJson::DocumentOwner => GasFeesPaidBy::DocumentOwner,
                GasFeesPaidByJson::ContractOwner => GasFeesPaidBy::ContractOwner,
                GasFeesPaidByJson::PreferContractOwner => GasFeesPaidBy::PreferContractOwner,
            },
        })
    })
}

fn group(group: Option<TokenGroupJson>) -> Option<TokenGroupRequest> {
    group.map(|group| TokenGroupRequest {
        position: group.position,
        proposer: group.proposer,
        action_id: group.action_id,
    })
}

fn pricing(pricing: Option<TokenPricingJson>) -> Option<TokenPricingSchedule> {
    pricing.map(|pricing| match pricing {
        TokenPricingJson::SinglePrice { price } => TokenPricingSchedule::SinglePrice(price),
        TokenPricingJson::SetPrices { prices } => TokenPricingSchedule::SetPrices(
            prices
                .into_iter()
                .map(|tier| (tier.amount, tier.price))
                .collect(),
        ),
    })
}

impl BatchItemJson {
    /// The SDK's request for this item, the `index`-th of the list.
    fn into_request(self, index: usize) -> Result<BatchItemRequest, FFIError> {
        Ok(match self {
            Self::DocumentCreate {
                contract_id,
                document_type,
                properties: values,
                entropy,
                payment: paid,
                action_fee_agreement,
                contest_fund,
            } => BatchItemRequest::DocumentCreate {
                contract_id,
                document_type,
                properties: properties(index, values)?,
                entropy,
                payment: payment(paid),
                action_fee_agreement: action_fee_agreement.map(Into::into),
                contest_fund,
            },
            Self::DocumentReplace {
                contract_id,
                document_type,
                document_id,
                properties: values,
                payment: paid,
                action_fee_agreement,
            } => BatchItemRequest::DocumentReplace {
                contract_id,
                document_type,
                document_id,
                properties: properties(index, values)?,
                payment: payment(paid),
                action_fee_agreement: action_fee_agreement.map(Into::into),
            },
            Self::DocumentDelete {
                contract_id,
                document_type,
                document_id,
                payment: paid,
                action_fee_agreement,
            } => BatchItemRequest::DocumentDelete {
                contract_id,
                document_type,
                document_id,
                payment: payment(paid),
                action_fee_agreement: action_fee_agreement.map(Into::into),
            },
            Self::DocumentTransfer {
                contract_id,
                document_type,
                document_id,
                recipient_id,
                payment: paid,
                action_fee_agreement,
            } => BatchItemRequest::DocumentTransfer {
                contract_id,
                document_type,
                document_id,
                recipient_id,
                payment: payment(paid),
                action_fee_agreement: action_fee_agreement.map(Into::into),
            },
            Self::DocumentUpdatePrice {
                contract_id,
                document_type,
                document_id,
                price,
                payment: paid,
                action_fee_agreement,
            } => BatchItemRequest::DocumentUpdatePrice {
                contract_id,
                document_type,
                document_id,
                price,
                payment: payment(paid),
                action_fee_agreement: action_fee_agreement.map(Into::into),
            },
            Self::DocumentPurchase {
                contract_id,
                document_type,
                document_id,
                price,
                payment: paid,
                action_fee_agreement,
            } => BatchItemRequest::DocumentPurchase {
                contract_id,
                document_type,
                document_id,
                price,
                payment: payment(paid),
                action_fee_agreement: action_fee_agreement.map(Into::into),
            },
            Self::TokenMint {
                contract_id,
                token_position,
                amount,
                recipient_id,
                public_note,
                group: signers,
            } => BatchItemRequest::TokenMint {
                contract_id,
                token_position,
                amount,
                recipient_id,
                public_note,
                group: group(signers),
            },
            Self::TokenBurn {
                contract_id,
                token_position,
                amount,
                public_note,
                group: signers,
            } => BatchItemRequest::TokenBurn {
                contract_id,
                token_position,
                amount,
                public_note,
                group: group(signers),
            },
            Self::TokenTransfer {
                contract_id,
                token_position,
                amount,
                recipient_id,
                public_note,
            } => BatchItemRequest::TokenTransfer {
                contract_id,
                token_position,
                amount,
                recipient_id,
                public_note,
            },
            Self::TokenFreeze {
                contract_id,
                token_position,
                identity_id,
                public_note,
                group: signers,
            } => BatchItemRequest::TokenFreeze {
                contract_id,
                token_position,
                identity_id,
                public_note,
                group: group(signers),
            },
            Self::TokenUnfreeze {
                contract_id,
                token_position,
                identity_id,
                public_note,
                group: signers,
            } => BatchItemRequest::TokenUnfreeze {
                contract_id,
                token_position,
                identity_id,
                public_note,
                group: group(signers),
            },
            Self::TokenDestroyFrozenFunds {
                contract_id,
                token_position,
                identity_id,
                public_note,
                group: signers,
            } => BatchItemRequest::TokenDestroyFrozenFunds {
                contract_id,
                token_position,
                identity_id,
                public_note,
                group: group(signers),
            },
            Self::TokenClaim {
                contract_id,
                token_position,
                distribution,
                public_note,
            } => BatchItemRequest::TokenClaim {
                contract_id,
                token_position,
                distribution: match distribution {
                    TokenDistributionJson::PreProgrammed => TokenDistributionType::PreProgrammed,
                    TokenDistributionJson::Perpetual => TokenDistributionType::Perpetual,
                    TokenDistributionJson::OncePerIdentity => {
                        TokenDistributionType::OncePerIdentity
                    }
                },
                public_note,
            },
            Self::TokenEmergencyAction {
                contract_id,
                token_position,
                action,
                public_note,
                group: signers,
            } => BatchItemRequest::TokenEmergencyAction {
                contract_id,
                token_position,
                action: match action {
                    TokenEmergencyActionJson::Pause => TokenEmergencyAction::Pause,
                    TokenEmergencyActionJson::Resume => TokenEmergencyAction::Resume,
                },
                public_note,
                group: group(signers),
            },
            Self::TokenSetPrice {
                contract_id,
                token_position,
                pricing: price,
                public_note,
                group: signers,
            } => BatchItemRequest::TokenSetPrice {
                contract_id,
                token_position,
                pricing: pricing(price),
                public_note,
                group: group(signers),
            },
            Self::TokenDirectPurchase {
                contract_id,
                token_position,
                amount,
                total_agreed_price,
            } => BatchItemRequest::TokenDirectPurchase {
                contract_id,
                token_position,
                amount,
                total_agreed_price,
            },
        })
    }
}

/// The deepest nesting of arrays and objects in `value`, itself included.
fn depth(value: &serde_json::Value) -> usize {
    match value {
        serde_json::Value::Array(values) => 1 + values.iter().map(depth).max().unwrap_or(0),
        serde_json::Value::Object(fields) => 1 + fields.values().map(depth).max().unwrap_or(0),
        _ => 0,
    }
}

/// Read the JSON list of batch items into the SDK's requests. Text above the size, item,
/// nesting or property bounds is refused before the items are read, and so is text that is
/// not a non-empty list of known, complete items; nothing is fetched or signed.
pub fn batch_items_from_json(json: &str) -> Result<Vec<BatchItemRequest>, FFIError> {
    if json.len() > MAX_BATCH_ITEMS_JSON_BYTES {
        return Err(FFIError::InvalidParameter(format!(
            "batch items above {MAX_BATCH_ITEMS_JSON_BYTES} bytes"
        )));
    }
    let value: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| FFIError::InvalidParameter(format!("invalid batch items: {e}")))?;
    let serde_json::Value::Array(listed) = &value else {
        return Err(FFIError::InvalidParameter(
            "batch items are not a list".to_string(),
        ));
    };
    if listed.is_empty() {
        return Err(FFIError::InvalidParameter(
            "a batch takes at least one item".to_string(),
        ));
    }
    if listed.len() > MAX_BATCH_JSON_ITEMS {
        return Err(FFIError::InvalidParameter(format!(
            "a batch lists at most {MAX_BATCH_JSON_ITEMS} items"
        )));
    }
    if depth(&value) > MAX_BATCH_JSON_DEPTH {
        return Err(FFIError::InvalidParameter(format!(
            "batch items nest deeper than {MAX_BATCH_JSON_DEPTH} levels"
        )));
    }
    for (index, item) in listed.iter().enumerate() {
        if item
            .get("properties")
            .and_then(serde_json::Value::as_object)
            .is_some_and(|properties| properties.len() > MAX_BATCH_DOCUMENT_PROPERTIES)
        {
            return Err(FFIError::InvalidParameter(format!(
                "batch item {index}: more than {MAX_BATCH_DOCUMENT_PROPERTIES} properties"
            )));
        }
    }
    let items: Vec<BatchItemJson> = serde_json::from_value(value)
        .map_err(|e| FFIError::InvalidParameter(format!("invalid batch items: {e}")))?;
    items
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
            let request = item.into_request(index)?;
            request.group_status().map_err(|message| {
                FFIError::InvalidParameter(format!("batch item {index}: {message}"))
            })?;
            Ok(request)
        })
        .collect()
}
