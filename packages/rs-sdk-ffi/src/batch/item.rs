//! The items of a batch as a host describes them: one JSON list of tagged items, each with
//! the inputs its single-item call takes, in wire order.
//!
//! An item is an object whose `kind` names it (`document_create`, `token_mint`, ...).
//! Identifiers are base58 strings and byte strings hex. A field an item does not take is
//! refused, so a misspelled optional field never passes unnoticed. The contract nonce is
//! never an input: the SDK reserves the nonces of a batch as one range.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dash_sdk::dpp::balances::credits::TokenAmount;
use dash_sdk::dpp::data_contract::accessors::v0::DataContractV0Getters;
use dash_sdk::dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType;
use dash_sdk::dpp::data_contract::document_type::methods::DocumentTypeV0Methods;
use dash_sdk::dpp::data_contract::TokenContractPosition;
use dash_sdk::dpp::document::document_methods::DocumentMethodsV0;
use dash_sdk::dpp::document::{Document, DocumentV0Setters};
use dash_sdk::dpp::fee::Credits;
use dash_sdk::dpp::group::GroupStateTransitionInfo;
use dash_sdk::dpp::platform_value::string_encoding::Encoding;
use dash_sdk::dpp::platform_value::Value;
use dash_sdk::dpp::prelude::{DataContract, Identifier};
use dash_sdk::dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransition;
use dash_sdk::dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dash_sdk::dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
use dash_sdk::dpp::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
use dash_sdk::dpp::state_transition::batch_transition::{
    token_burn_transition::TokenBurnTransitionV0, token_claim_transition::TokenClaimTransitionV0,
    token_destroy_frozen_funds_transition::TokenDestroyFrozenFundsTransitionV0,
    token_direct_purchase_transition::TokenDirectPurchaseTransitionV0,
    token_emergency_action_transition::TokenEmergencyActionTransitionV0,
    token_freeze_transition::TokenFreezeTransitionV0, token_mint_transition::TokenMintTransitionV0,
    token_set_price_for_direct_purchase_transition::TokenSetPriceForDirectPurchaseTransitionV0,
    token_transfer_transition::TokenTransferTransitionV0,
    token_unfreeze_transition::TokenUnfreezeTransitionV0,
};
use dash_sdk::dpp::tokens::calculate_token_id;
use dash_sdk::dpp::tokens::emergency_action::TokenEmergencyAction;
use dash_sdk::dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
use dash_sdk::dpp::tokens::token_payment_info::v0::TokenPaymentInfoV0;
use dash_sdk::dpp::tokens::token_payment_info::TokenPaymentInfo;
use dash_sdk::dpp::tokens::token_pricing_schedule::TokenPricingSchedule;
use dash_sdk::platform::transition::batch::{BatchItem, DocumentAction};
use dash_sdk::platform::{ContextProvider, DocumentQuery, Fetch};
use dash_sdk::Sdk;
use serde::{de::Error as _, Deserialize, Deserializer};

use crate::document::build_document_from_properties;
use crate::FFIError;

/// The fewest items a batch call takes. One item keeps the typed result of its single-item
/// call, which a batch result does not carry.
pub const MIN_BATCH_ITEMS: usize = 2;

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
    },
    DocumentDelete {
        #[serde(deserialize_with = "base58")]
        contract_id: Identifier,
        document_type: String,
        #[serde(deserialize_with = "base58")]
        document_id: Identifier,
        #[serde(default)]
        payment: Option<TokenPaymentJson>,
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

impl BatchItemJson {
    /// The contract of the token a document item pays in, when it is not the document's own.
    fn payment_contract_id(&self) -> Option<Identifier> {
        match self {
            Self::DocumentCreate { payment, .. }
            | Self::DocumentReplace { payment, .. }
            | Self::DocumentDelete { payment, .. }
            | Self::DocumentTransfer { payment, .. }
            | Self::DocumentUpdatePrice { payment, .. }
            | Self::DocumentPurchase { payment, .. } => payment
                .as_ref()
                .and_then(|payment| payment.payment_token_contract_id),
            _ => None,
        }
    }

    fn contract_id(&self) -> Identifier {
        match self {
            Self::DocumentCreate { contract_id, .. }
            | Self::DocumentReplace { contract_id, .. }
            | Self::DocumentDelete { contract_id, .. }
            | Self::DocumentTransfer { contract_id, .. }
            | Self::DocumentUpdatePrice { contract_id, .. }
            | Self::DocumentPurchase { contract_id, .. }
            | Self::TokenMint { contract_id, .. }
            | Self::TokenBurn { contract_id, .. }
            | Self::TokenTransfer { contract_id, .. }
            | Self::TokenFreeze { contract_id, .. }
            | Self::TokenUnfreeze { contract_id, .. }
            | Self::TokenDestroyFrozenFunds { contract_id, .. }
            | Self::TokenClaim { contract_id, .. }
            | Self::TokenEmergencyAction { contract_id, .. }
            | Self::TokenSetPrice { contract_id, .. }
            | Self::TokenDirectPurchase { contract_id, .. } => *contract_id,
        }
    }
}

/// Read the JSON list of batch items. Refuses text that is not a list of known, complete
/// items, and an empty list, before anything is fetched or signed.
pub fn batch_items_from_json(json: &str) -> Result<Vec<BatchItemJson>, FFIError> {
    let items: Vec<BatchItemJson> = serde_json::from_str(json)
        .map_err(|e| FFIError::InvalidParameter(format!("invalid batch items: {e}")))?;
    if items.is_empty() {
        return Err(FFIError::InvalidParameter(
            "a batch takes at least one item".to_string(),
        ));
    }
    for (index, item) in items.iter().enumerate() {
        let group = match item {
            BatchItemJson::TokenMint { group, .. }
            | BatchItemJson::TokenBurn { group, .. }
            | BatchItemJson::TokenFreeze { group, .. }
            | BatchItemJson::TokenUnfreeze { group, .. }
            | BatchItemJson::TokenDestroyFrozenFunds { group, .. }
            | BatchItemJson::TokenEmergencyAction { group, .. }
            | BatchItemJson::TokenSetPrice { group, .. } => group.as_ref(),
            _ => None,
        };
        if group.is_some_and(|group| !group.proposer && group.action_id.is_none()) {
            return Err(FFIError::InvalidParameter(format!(
                "batch item {index}: a group confirmation names the action it signs"
            )));
        }
    }
    Ok(items)
}

/// A batch item with what it needs from Platform: the current document it changes.
#[derive(Debug)]
enum ResolvedItem {
    Document {
        contract_id: Identifier,
        document_type: String,
        action: DocumentAction,
        document: Box<Document>,
        payment: Option<TokenPaymentInfo>,
        options: StateTransitionCreationOptions,
    },
    Token(TokenTransition),
}

/// The items of a batch, resolved against Platform, and the contracts they name. The SDK's
/// [`BatchItem`]s borrow from it.
#[derive(Debug)]
pub struct ResolvedBatch {
    contracts: BTreeMap<Identifier, Arc<DataContract>>,
    items: Vec<ResolvedItem>,
}

fn payment_info(payment: Option<TokenPaymentJson>) -> Option<TokenPaymentInfo> {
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

fn token_base(
    contract_id: Identifier,
    position: TokenContractPosition,
    group: Option<TokenGroupJson>,
) -> TokenBaseTransition {
    TokenBaseTransitionV0 {
        identity_contract_nonce: 0,
        token_contract_position: position,
        data_contract_id: contract_id,
        token_id: calculate_token_id(contract_id.as_bytes(), position).into(),
        using_group_info: group.map(|group| GroupStateTransitionInfo {
            group_contract_position: group.position,
            action_id: group.action_id.unwrap_or_default(),
            action_is_proposer: group.proposer,
        }),
    }
    .into()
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

/// The token transition a token item describes, with its nonce left for the SDK.
fn token_transition(item: BatchItemJson) -> Option<TokenTransition> {
    Some(match item {
        BatchItemJson::TokenMint {
            contract_id,
            token_position,
            amount,
            recipient_id,
            public_note,
            group,
        } => TokenTransition::Mint(
            TokenMintTransitionV0 {
                base: token_base(contract_id, token_position, group),
                issued_to_identity_id: recipient_id,
                amount,
                public_note,
            }
            .into(),
        ),
        BatchItemJson::TokenBurn {
            contract_id,
            token_position,
            amount,
            public_note,
            group,
        } => TokenTransition::Burn(
            TokenBurnTransitionV0 {
                base: token_base(contract_id, token_position, group),
                burn_amount: amount,
                public_note,
            }
            .into(),
        ),
        BatchItemJson::TokenTransfer {
            contract_id,
            token_position,
            amount,
            recipient_id,
            public_note,
        } => TokenTransition::Transfer(
            TokenTransferTransitionV0 {
                base: token_base(contract_id, token_position, None),
                amount,
                recipient_id,
                public_note,
                shared_encrypted_note: None,
                private_encrypted_note: None,
            }
            .into(),
        ),
        BatchItemJson::TokenFreeze {
            contract_id,
            token_position,
            identity_id,
            public_note,
            group,
        } => TokenTransition::Freeze(
            TokenFreezeTransitionV0 {
                base: token_base(contract_id, token_position, group),
                identity_to_freeze_id: identity_id,
                public_note,
            }
            .into(),
        ),
        BatchItemJson::TokenUnfreeze {
            contract_id,
            token_position,
            identity_id,
            public_note,
            group,
        } => TokenTransition::Unfreeze(
            TokenUnfreezeTransitionV0 {
                base: token_base(contract_id, token_position, group),
                frozen_identity_id: identity_id,
                public_note,
            }
            .into(),
        ),
        BatchItemJson::TokenDestroyFrozenFunds {
            contract_id,
            token_position,
            identity_id,
            public_note,
            group,
        } => TokenTransition::DestroyFrozenFunds(
            TokenDestroyFrozenFundsTransitionV0 {
                base: token_base(contract_id, token_position, group),
                frozen_identity_id: identity_id,
                public_note,
            }
            .into(),
        ),
        BatchItemJson::TokenClaim {
            contract_id,
            token_position,
            distribution,
            public_note,
        } => TokenTransition::Claim(
            TokenClaimTransitionV0 {
                base: token_base(contract_id, token_position, None),
                distribution_type: match distribution {
                    TokenDistributionJson::PreProgrammed => TokenDistributionType::PreProgrammed,
                    TokenDistributionJson::Perpetual => TokenDistributionType::Perpetual,
                    TokenDistributionJson::OncePerIdentity => {
                        TokenDistributionType::OncePerIdentity
                    }
                },
                public_note,
            }
            .into(),
        ),
        BatchItemJson::TokenEmergencyAction {
            contract_id,
            token_position,
            action,
            public_note,
            group,
        } => TokenTransition::EmergencyAction(
            TokenEmergencyActionTransitionV0 {
                base: token_base(contract_id, token_position, group),
                emergency_action: match action {
                    TokenEmergencyActionJson::Pause => TokenEmergencyAction::Pause,
                    TokenEmergencyActionJson::Resume => TokenEmergencyAction::Resume,
                },
                public_note,
            }
            .into(),
        ),
        BatchItemJson::TokenSetPrice {
            contract_id,
            token_position,
            pricing: price,
            public_note,
            group,
        } => TokenTransition::SetPriceForDirectPurchase(
            TokenSetPriceForDirectPurchaseTransitionV0 {
                base: token_base(contract_id, token_position, group),
                price: pricing(price),
                public_note,
            }
            .into(),
        ),
        BatchItemJson::TokenDirectPurchase {
            contract_id,
            token_position,
            amount,
            total_agreed_price,
        } => TokenTransition::DirectPurchase(
            TokenDirectPurchaseTransitionV0 {
                base: token_base(contract_id, token_position, None),
                token_count: amount,
                total_agreed_price,
            }
            .into(),
        ),
        BatchItemJson::DocumentCreate { .. }
        | BatchItemJson::DocumentReplace { .. }
        | BatchItemJson::DocumentDelete { .. }
        | BatchItemJson::DocumentTransfer { .. }
        | BatchItemJson::DocumentUpdatePrice { .. }
        | BatchItemJson::DocumentPurchase { .. } => return None,
    })
}

fn random_entropy() -> Result<[u8; 32], FFIError> {
    let mut entropy = [0u8; 32];
    getrandom::getrandom(&mut entropy)
        .map_err(|e| FFIError::InternalError(format!("document entropy: {e}")))?;
    Ok(entropy)
}

impl ResolvedBatch {
    /// Fetch every contract the items name and register it with the SDK's context provider,
    /// which verifies the batch's proofs; fetch the current document an item changes; and
    /// build each item the way its single-item call does. Nothing is signed.
    pub async fn resolve(
        sdk: &Sdk,
        owner_id: Identifier,
        items: Vec<BatchItemJson>,
    ) -> Result<Self, FFIError> {
        let platform_version = sdk.version();
        // A document paid in another contract's token is verified against that contract too.
        let contract_ids: BTreeSet<Identifier> = items
            .iter()
            .flat_map(|item| [Some(item.contract_id()), item.payment_contract_id()])
            .flatten()
            .collect();
        let mut contracts = BTreeMap::new();
        for contract_id in contract_ids {
            let contract = DataContract::fetch(sdk, contract_id)
                .await
                .map_err(|e| FFIError::sdk_call_failed(format!("fetch contract {contract_id}"), e))?
                .ok_or_else(|| FFIError::NotFound(format!("data contract {contract_id}")))?;
            let contract = Arc::new(contract);
            if let Some(provider) = sdk.context_provider() {
                provider.register_data_contract(Arc::clone(&contract));
            }
            contracts.insert(contract_id, contract);
        }

        let mut resolved = Vec::with_capacity(items.len());
        for (index, item) in items.into_iter().enumerate() {
            let contract_id = item.contract_id();
            let contract = contracts.get(&contract_id).ok_or_else(|| {
                FFIError::InternalError(format!("batch item {index}: contract not fetched"))
            })?;
            let document_item = |document_type: &str| {
                contract
                    .document_type_for_name(document_type)
                    .map_err(|e| FFIError::InvalidParameter(format!("batch item {index}: {e}")))
            };
            let current = |document_type: String, document_id: Identifier| {
                let contract = Arc::clone(contract);
                async move {
                    let query = DocumentQuery::new(contract, &document_type)
                        .map_err(|e| {
                            FFIError::InvalidParameter(format!("batch item {index}: {e}"))
                        })?
                        .with_document_id(&document_id);
                    Document::fetch(sdk, query)
                        .await
                        .map_err(|e| {
                            FFIError::sdk_call_failed(format!("fetch document {document_id}"), e)
                        })?
                        .ok_or_else(|| FFIError::NotFound(format!("document {document_id}")))
                }
            };
            let bump = |document: &mut Document| {
                document
                    .increment_revision()
                    .map_err(|e| FFIError::InvalidParameter(format!("batch item {index}: {e}")))
            };
            let properties = |value: serde_json::Value| {
                serde_json::from_value::<BTreeMap<String, Value>>(value).map_err(|e| {
                    FFIError::InvalidParameter(format!("batch item {index}: properties: {e}"))
                })
            };
            let document = |document_type: String,
                            action: DocumentAction,
                            document: Document,
                            payment: Option<TokenPaymentJson>,
                            options: StateTransitionCreationOptions| {
                ResolvedItem::Document {
                    contract_id,
                    document_type,
                    action,
                    document: Box::new(document),
                    payment: payment_info(payment),
                    options,
                }
            };
            resolved.push(match item {
                BatchItemJson::DocumentCreate {
                    document_type,
                    properties: values,
                    entropy,
                    payment,
                    contest_fund,
                    ..
                } => {
                    let ty = document_item(&document_type)?;
                    let entropy = match entropy {
                        Some(entropy) => entropy,
                        None => random_entropy()?,
                    };
                    let created = build_document_from_properties(
                        ty,
                        properties(values)?,
                        owner_id,
                        entropy,
                        platform_version,
                    )
                    .map_err(|e| FFIError::InvalidParameter(format!("batch item {index}: {e}")))?;
                    document(
                        document_type,
                        DocumentAction::Create { entropy },
                        created,
                        payment,
                        StateTransitionCreationOptions {
                            contest_fund,
                            ..Default::default()
                        },
                    )
                }
                BatchItemJson::DocumentReplace {
                    document_type,
                    document_id,
                    properties: values,
                    payment,
                    ..
                } => {
                    let ty = document_item(&document_type)?;
                    let mut values = properties(values)?;
                    ty.sanitize_document_properties(&mut values);
                    let mut stored = current(document_type.clone(), document_id).await?;
                    stored.set_properties(values);
                    bump(&mut stored)?;
                    document(
                        document_type,
                        DocumentAction::Replace,
                        stored,
                        payment,
                        Default::default(),
                    )
                }
                BatchItemJson::DocumentDelete {
                    document_type,
                    document_id,
                    payment,
                    ..
                } => {
                    document_item(&document_type)?;
                    let stored = current(document_type.clone(), document_id).await?;
                    document(
                        document_type,
                        DocumentAction::Delete,
                        stored,
                        payment,
                        Default::default(),
                    )
                }
                BatchItemJson::DocumentTransfer {
                    document_type,
                    document_id,
                    recipient_id,
                    payment,
                    ..
                } => {
                    document_item(&document_type)?;
                    let mut stored = current(document_type.clone(), document_id).await?;
                    bump(&mut stored)?;
                    document(
                        document_type,
                        DocumentAction::Transfer {
                            recipient: recipient_id,
                        },
                        stored,
                        payment,
                        Default::default(),
                    )
                }
                BatchItemJson::DocumentUpdatePrice {
                    document_type,
                    document_id,
                    price,
                    payment,
                    ..
                } => {
                    document_item(&document_type)?;
                    let mut stored = current(document_type.clone(), document_id).await?;
                    bump(&mut stored)?;
                    document(
                        document_type,
                        DocumentAction::UpdatePrice { price },
                        stored,
                        payment,
                        Default::default(),
                    )
                }
                BatchItemJson::DocumentPurchase {
                    document_type,
                    document_id,
                    price,
                    payment,
                    ..
                } => {
                    document_item(&document_type)?;
                    let mut stored = current(document_type.clone(), document_id).await?;
                    bump(&mut stored)?;
                    document(
                        document_type,
                        DocumentAction::Purchase { price },
                        stored,
                        payment,
                        Default::default(),
                    )
                }
                token => ResolvedItem::Token(token_transition(token).ok_or_else(|| {
                    FFIError::InternalError(format!("batch item {index} is not a token item"))
                })?),
            });
        }
        Ok(Self {
            contracts,
            items: resolved,
        })
    }

    /// The number of items.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether the batch has no item.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The SDK's items, in wire order, borrowing the contracts this batch holds.
    pub fn batch_items(&self) -> Result<Vec<BatchItem<'_>>, FFIError> {
        self.items
            .iter()
            .map(|item| match item {
                ResolvedItem::Token(token) => Ok(BatchItem::Token(token.clone())),
                ResolvedItem::Document {
                    contract_id,
                    document_type,
                    action,
                    document,
                    payment,
                    options,
                } => {
                    let contract = self.contracts.get(contract_id).ok_or_else(|| {
                        FFIError::InternalError(format!("contract {contract_id} not held"))
                    })?;
                    let document_type = contract
                        .document_type_for_name(document_type)
                        .map_err(|e| FFIError::InvalidParameter(e.to_string()))?;
                    Ok(BatchItem::Document {
                        action: *action,
                        document: document.clone(),
                        document_type,
                        payment: payment.clone(),
                        options: *options,
                    })
                }
            })
            .collect()
    }
}
