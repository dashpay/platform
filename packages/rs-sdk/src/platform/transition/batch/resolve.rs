//! Batch items described by their inputs, resolved against Platform into [`BatchItem`]s.
//!
//! A request carries what the single-item call of its kind takes: a contract, a document type
//! and properties or a document id, a token position and amounts. Resolving one fetches and
//! registers the contracts the batch names, reads the current document a change starts from,
//! applies the new properties and revision, and builds each token transition the way the
//! token builders do. Bindings marshal their input into requests and call [`ResolvedBatch::resolve`].

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dpp::balances::credits::TokenAmount;
use dpp::consensus::basic::document::MaxDocumentsTransitionsExceededError;
use dpp::dashcore::key::rand::rngs::StdRng;
use dpp::dashcore::key::rand::{Rng, SeedableRng};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType;
use dpp::data_contract::config::fee_shares::ContractFeeShareOffer;
use dpp::data_contract::document_type::action_fees::agreement::DocumentActionFeeAgreement;
use dpp::data_contract::document_type::methods::DocumentTypeV0Methods;
use dpp::data_contract::{GroupContractPosition, TokenContractPosition};
use dpp::document::document_methods::DocumentMethodsV0;
use dpp::document::{Document, DocumentV0Setters};
use dpp::fee::Credits;
use dpp::group::{GroupStateTransitionInfo, GroupStateTransitionInfoStatus};
use dpp::platform_value::Value;
use dpp::prelude::{DataContract, Identifier};
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransition;
use dpp::state_transition::batch_transition::batched_transition::ShareTransition;
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
use dpp::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
use dpp::state_transition::batch_transition::{
    token_burn_transition::TokenBurnTransitionV0, token_claim_transition::TokenClaimTransitionV0,
    token_destroy_frozen_funds_transition::TokenDestroyFrozenFundsTransitionV0,
    token_direct_purchase_transition::TokenDirectPurchaseTransitionV0,
    token_emergency_action_transition::TokenEmergencyActionTransitionV0,
    token_freeze_transition::TokenFreezeTransitionV0, token_mint_transition::TokenMintTransitionV0,
    token_set_price_for_direct_purchase_transition::TokenSetPriceForDirectPurchaseTransitionV0,
    token_transfer_transition::TokenTransferTransitionV0,
    token_unfreeze_transition::TokenUnfreezeTransitionV0,
};
use dpp::tokens::calculate_token_id;
use dpp::tokens::emergency_action::TokenEmergencyAction;
use dpp::tokens::token_payment_info::TokenPaymentInfo;
use dpp::tokens::token_pricing_schedule::TokenPricingSchedule;

use super::{BatchError, BatchItem, BatchRefusal, DocumentAction};
use crate::platform::tokens::builders::public_note_for_signer;
use crate::platform::transition::fee_shares::fee_shares_requirement;
use crate::platform::{ContextProvider, DocumentQuery, Fetch};
use crate::{Error, Sdk};

/// A group action a token item proposes or co-signs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenGroupRequest {
    /// The group's position in the token's contract.
    pub position: GroupContractPosition,
    /// Whether this item proposes the action; the SDK computes a proposer's action id.
    pub proposer: bool,
    /// The action a co-signer confirms; ignored for a proposer.
    pub action_id: Option<Identifier>,
}

impl TokenGroupRequest {
    fn status(self) -> Result<GroupStateTransitionInfoStatus, &'static str> {
        Ok(if self.proposer {
            GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(self.position)
        } else {
            GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(
                GroupStateTransitionInfo {
                    group_contract_position: self.position,
                    action_id: self
                        .action_id
                        .ok_or("a group confirmation names the action it signs")?,
                    action_is_proposer: false,
                },
            )
        })
    }
}

/// One item of a batch, described by the inputs of its single-item call.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum BatchItemRequest {
    DocumentCreate {
        contract_id: Identifier,
        document_type: String,
        /// The new document's properties; byte arrays and identifiers may still be the
        /// strings a caller wrote, and are read against the document type.
        properties: BTreeMap<String, Value>,
        /// The entropy of the document id; random when absent.
        entropy: Option<[u8; 32]>,
        payment: Option<TokenPaymentInfo>,
        /// What the signer agrees to pay in action fees (protocol version 14), built from
        /// the contract it was shown. Required when the document type charges a fee for the
        /// action: the batch is refused without it, and when it does not match.
        action_fee_agreement: Option<DocumentActionFeeAgreement>,
        /// The most a contested document pays into the contest it joins.
        contest_fund: Option<Credits>,
    },
    DocumentReplace {
        contract_id: Identifier,
        document_type: String,
        document_id: Identifier,
        /// Every property of the replaced document.
        properties: BTreeMap<String, Value>,
        payment: Option<TokenPaymentInfo>,
        action_fee_agreement: Option<DocumentActionFeeAgreement>,
    },
    DocumentDelete {
        contract_id: Identifier,
        document_type: String,
        document_id: Identifier,
        payment: Option<TokenPaymentInfo>,
        action_fee_agreement: Option<DocumentActionFeeAgreement>,
    },
    DocumentTransfer {
        contract_id: Identifier,
        document_type: String,
        document_id: Identifier,
        recipient_id: Identifier,
        payment: Option<TokenPaymentInfo>,
        action_fee_agreement: Option<DocumentActionFeeAgreement>,
    },
    DocumentUpdatePrice {
        contract_id: Identifier,
        document_type: String,
        document_id: Identifier,
        price: Credits,
        payment: Option<TokenPaymentInfo>,
        action_fee_agreement: Option<DocumentActionFeeAgreement>,
    },
    DocumentPurchase {
        contract_id: Identifier,
        document_type: String,
        document_id: Identifier,
        price: Credits,
        payment: Option<TokenPaymentInfo>,
        action_fee_agreement: Option<DocumentActionFeeAgreement>,
    },
    TokenMint {
        contract_id: Identifier,
        token_position: TokenContractPosition,
        amount: TokenAmount,
        recipient_id: Option<Identifier>,
        public_note: Option<String>,
        group: Option<TokenGroupRequest>,
    },
    TokenBurn {
        contract_id: Identifier,
        token_position: TokenContractPosition,
        amount: TokenAmount,
        public_note: Option<String>,
        group: Option<TokenGroupRequest>,
    },
    TokenTransfer {
        contract_id: Identifier,
        token_position: TokenContractPosition,
        amount: TokenAmount,
        recipient_id: Identifier,
        public_note: Option<String>,
    },
    TokenFreeze {
        contract_id: Identifier,
        token_position: TokenContractPosition,
        identity_id: Identifier,
        public_note: Option<String>,
        group: Option<TokenGroupRequest>,
    },
    TokenUnfreeze {
        contract_id: Identifier,
        token_position: TokenContractPosition,
        identity_id: Identifier,
        public_note: Option<String>,
        group: Option<TokenGroupRequest>,
    },
    TokenDestroyFrozenFunds {
        contract_id: Identifier,
        token_position: TokenContractPosition,
        identity_id: Identifier,
        public_note: Option<String>,
        group: Option<TokenGroupRequest>,
    },
    TokenClaim {
        contract_id: Identifier,
        token_position: TokenContractPosition,
        distribution: TokenDistributionType,
        public_note: Option<String>,
    },
    TokenEmergencyAction {
        contract_id: Identifier,
        token_position: TokenContractPosition,
        action: TokenEmergencyAction,
        public_note: Option<String>,
        group: Option<TokenGroupRequest>,
    },
    TokenSetPrice {
        contract_id: Identifier,
        token_position: TokenContractPosition,
        /// The new price; `None` stops direct purchases.
        pricing: Option<TokenPricingSchedule>,
        public_note: Option<String>,
        group: Option<TokenGroupRequest>,
    },
    TokenDirectPurchase {
        contract_id: Identifier,
        token_position: TokenContractPosition,
        amount: TokenAmount,
        total_agreed_price: Credits,
    },
    /// Hands fee shares of the contract from the signer to another identity.
    FeeShareTransfer {
        contract_id: Identifier,
        recipient_id: Identifier,
        shares: u32,
    },
    /// Offers some of the signer's fee shares of the contract for sale.
    FeeShareSetPrice {
        contract_id: Identifier,
        /// The offer that takes the place of the one the signer has; `None` withdraws that
        /// one.
        offer: Option<ContractFeeShareOffer>,
    },
    /// Buys fee shares of the contract from the offer of another identity.
    FeeSharePurchase {
        contract_id: Identifier,
        seller_id: Identifier,
        shares: u32,
        /// The most credits the signer agrees to pay for the shares in all: its own choice,
        /// which nothing fills in.
        total_agreed_price: Credits,
    },
}

impl BatchItemRequest {
    /// Resolve the group role before fetching contracts. A co-signer must name the proposal.
    pub fn group_status(&self) -> Result<Option<GroupStateTransitionInfoStatus>, &'static str> {
        let group = match self {
            Self::TokenMint { group, .. }
            | Self::TokenBurn { group, .. }
            | Self::TokenFreeze { group, .. }
            | Self::TokenUnfreeze { group, .. }
            | Self::TokenDestroyFrozenFunds { group, .. }
            | Self::TokenEmergencyAction { group, .. }
            | Self::TokenSetPrice { group, .. } => *group,
            _ => None,
        };
        group.map(TokenGroupRequest::status).transpose()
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
            | Self::TokenDirectPurchase { contract_id, .. }
            | Self::FeeShareTransfer { contract_id, .. }
            | Self::FeeShareSetPrice { contract_id, .. }
            | Self::FeeSharePurchase { contract_id, .. } => *contract_id,
        }
    }

    /// The contract of the token a document item pays in, when it names one: its proofs are
    /// verified against that contract too.
    fn payment_contract_id(&self) -> Option<Identifier> {
        match self {
            Self::DocumentCreate { payment, .. }
            | Self::DocumentReplace { payment, .. }
            | Self::DocumentDelete { payment, .. }
            | Self::DocumentTransfer { payment, .. }
            | Self::DocumentUpdatePrice { payment, .. }
            | Self::DocumentPurchase { payment, .. } => {
                payment.as_ref().and_then(|payment| match payment {
                    TokenPaymentInfo::V0(info) => info.payment_token_contract_id,
                    TokenPaymentInfo::V1(info) => info.payment_token_contract_id,
                })
            }
            _ => None,
        }
    }
}

/// The base of a token item: its nonce is left for the batch's range reservation.
fn token_base(
    contract_id: Identifier,
    position: TokenContractPosition,
    group: Option<GroupStateTransitionInfoStatus>,
) -> TokenBaseTransition {
    TokenBaseTransitionV0 {
        identity_contract_nonce: 0,
        token_contract_position: position,
        data_contract_id: contract_id,
        token_id: calculate_token_id(contract_id.as_bytes(), position).into(),
        using_group_info: group.map(Into::into),
    }
    .into()
}

/// A note on a group co-sign is the proposer's alone: the token builders leave it off, and
/// so does a batch.
fn note(
    public_note: Option<String>,
    group: Option<GroupStateTransitionInfoStatus>,
) -> Option<String> {
    public_note_for_signer(public_note, group.as_ref())
}

/// The token transition a token item describes, or `None` for a document item.
pub(super) fn token_transition(item: BatchItemRequest) -> Result<Option<TokenTransition>, Error> {
    let group = item
        .group_status()
        .map_err(|message| Error::InvalidRequest(message.into()))?;
    Ok(Some(match item {
        BatchItemRequest::TokenMint {
            contract_id,
            token_position,
            amount,
            recipient_id,
            public_note,
            ..
        } => TokenTransition::Mint(
            TokenMintTransitionV0 {
                base: token_base(contract_id, token_position, group),
                issued_to_identity_id: recipient_id,
                amount,
                public_note: note(public_note, group),
            }
            .into(),
        ),
        BatchItemRequest::TokenBurn {
            contract_id,
            token_position,
            amount,
            public_note,
            ..
        } => TokenTransition::Burn(
            TokenBurnTransitionV0 {
                base: token_base(contract_id, token_position, group),
                burn_amount: amount,
                public_note: note(public_note, group),
            }
            .into(),
        ),
        BatchItemRequest::TokenTransfer {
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
        BatchItemRequest::TokenFreeze {
            contract_id,
            token_position,
            identity_id,
            public_note,
            ..
        } => TokenTransition::Freeze(
            TokenFreezeTransitionV0 {
                base: token_base(contract_id, token_position, group),
                identity_to_freeze_id: identity_id,
                public_note: note(public_note, group),
            }
            .into(),
        ),
        BatchItemRequest::TokenUnfreeze {
            contract_id,
            token_position,
            identity_id,
            public_note,
            ..
        } => TokenTransition::Unfreeze(
            TokenUnfreezeTransitionV0 {
                base: token_base(contract_id, token_position, group),
                frozen_identity_id: identity_id,
                public_note: note(public_note, group),
            }
            .into(),
        ),
        BatchItemRequest::TokenDestroyFrozenFunds {
            contract_id,
            token_position,
            identity_id,
            public_note,
            ..
        } => TokenTransition::DestroyFrozenFunds(
            TokenDestroyFrozenFundsTransitionV0 {
                base: token_base(contract_id, token_position, group),
                frozen_identity_id: identity_id,
                public_note: note(public_note, group),
            }
            .into(),
        ),
        BatchItemRequest::TokenClaim {
            contract_id,
            token_position,
            distribution,
            public_note,
        } => TokenTransition::Claim(
            TokenClaimTransitionV0 {
                base: token_base(contract_id, token_position, None),
                distribution_type: distribution,
                public_note,
            }
            .into(),
        ),
        BatchItemRequest::TokenEmergencyAction {
            contract_id,
            token_position,
            action,
            public_note,
            ..
        } => TokenTransition::EmergencyAction(
            TokenEmergencyActionTransitionV0 {
                base: token_base(contract_id, token_position, group),
                emergency_action: action,
                public_note: note(public_note, group),
            }
            .into(),
        ),
        BatchItemRequest::TokenSetPrice {
            contract_id,
            token_position,
            pricing,
            public_note,
            ..
        } => TokenTransition::SetPriceForDirectPurchase(
            TokenSetPriceForDirectPurchaseTransitionV0 {
                base: token_base(contract_id, token_position, group),
                price: pricing,
                public_note: note(public_note, group),
            }
            .into(),
        ),
        BatchItemRequest::TokenDirectPurchase {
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
        BatchItemRequest::DocumentCreate { .. }
        | BatchItemRequest::DocumentReplace { .. }
        | BatchItemRequest::DocumentDelete { .. }
        | BatchItemRequest::DocumentTransfer { .. }
        | BatchItemRequest::DocumentUpdatePrice { .. }
        | BatchItemRequest::DocumentPurchase { .. }
        | BatchItemRequest::FeeShareTransfer { .. }
        | BatchItemRequest::FeeShareSetPrice { .. }
        | BatchItemRequest::FeeSharePurchase { .. } => return Ok(None),
    }))
}

/// The fee share transition a fee share item describes, or `None` for any other item. Its
/// nonce is left for the batch's range reservation.
pub(super) fn share_transition(item: &BatchItemRequest) -> Option<ShareTransition> {
    match *item {
        BatchItemRequest::FeeShareTransfer {
            contract_id,
            recipient_id,
            shares,
        } => Some(ShareTransition::new_transfer(
            contract_id,
            0,
            recipient_id,
            shares,
        )),
        BatchItemRequest::FeeShareSetPrice { contract_id, offer } => {
            Some(ShareTransition::new_set_price(contract_id, 0, offer))
        }
        BatchItemRequest::FeeSharePurchase {
            contract_id,
            seller_id,
            shares,
            total_agreed_price,
        } => Some(ShareTransition::new_purchase(
            contract_id,
            0,
            seller_id,
            shares,
            total_agreed_price,
        )),
        _ => None,
    }
}

fn random_entropy() -> Result<[u8; 32], Error> {
    let mut rng =
        StdRng::try_from_os_rng().map_err(|e| Error::Generic(format!("document entropy: {e}")))?;
    Ok(rng.random())
}

/// A batch item with what it needs from Platform: the current document a change starts from.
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
    Share(ShareTransition),
}

/// The items of a batch, resolved against Platform, and the contracts they name. The
/// [`BatchItem`]s of [`Self::batch_items`] borrow from it.
#[derive(Debug)]
pub struct ResolvedBatch {
    contracts: BTreeMap<Identifier, Arc<DataContract>>,
    items: Vec<ResolvedItem>,
}

impl ResolvedBatch {
    /// Resolve `requests`, the items of a batch `owner_id` signs, in wire order.
    ///
    /// A batch above the active protocol's item limit is refused first, before anything is
    /// fetched, with the consensus error the builder's count check gives it. Then every contract the items name is fetched and registered with the SDK's
    /// context provider, which verifies the batch's proofs; each document change starts
    /// from the current document, fetched by its id, with its new properties read against the
    /// document type and its revision raised as the single-item calls raise it; and each
    /// token item is built as the token builders build it, its nonce left for the batch.
    /// Nothing is signed.
    pub async fn resolve(
        sdk: &Sdk,
        owner_id: Identifier,
        requests: Vec<BatchItemRequest>,
    ) -> Result<Self, BatchError> {
        // A fee share item is judged with the tables of protocol version 16: the network is
        // asked for its version before this SDK's is read, as the builder asks.
        if requests
            .iter()
            .any(|request| share_transition(request).is_some())
        {
            sdk.establish_protocol_requirement(fee_shares_requirement(), None)
                .await?;
        }
        let platform_version = sdk.version();
        // The count rule the builder checks on the V1 batch, applied before any read: a
        // batch above the active limit is refused with the same consensus error.
        let limit = platform_version
            .system_limits
            .max_transitions_in_documents_batch;
        if requests.len() > usize::from(limit) {
            return Err(BatchError::Refused(Box::new(BatchRefusal {
                error: MaxDocumentsTransitionsExceededError::new(limit).into(),
                item_index: None,
                receipt: None,
                state_around_block: None,
            })));
        }
        for (index, request) in requests.iter().enumerate() {
            request.group_status().map_err(|message| {
                Error::InvalidRequest(format!("batch item {index}: {message}"))
            })?;
        }
        let contract_ids: BTreeSet<Identifier> = requests
            .iter()
            .flat_map(|item| [Some(item.contract_id()), item.payment_contract_id()])
            .flatten()
            .collect();
        let mut contracts = BTreeMap::new();
        for contract_id in contract_ids {
            let contract = DataContract::fetch(sdk, contract_id)
                .await?
                .ok_or_else(|| {
                    Error::MissingDependency("data contract".into(), format!("{contract_id}"))
                })?;
            let contract = Arc::new(contract);
            if let Some(provider) = sdk.context_provider() {
                provider.register_data_contract(Arc::clone(&contract));
            }
            contracts.insert(contract_id, contract);
        }

        let mut items = Vec::with_capacity(requests.len());
        for (index, request) in requests.into_iter().enumerate() {
            let contract_id = request.contract_id();
            let contract = contracts.get(&contract_id).ok_or_else(|| {
                Error::Generic(format!("batch item {index}: contract not fetched"))
            })?;
            let invalid = |e: &dyn std::fmt::Display| {
                Error::InvalidRequest(format!("batch item {index}: {e}"))
            };
            let current = |document_type: &str, document_id: Identifier| {
                let query = DocumentQuery::new(Arc::clone(contract), document_type)
                    .map(|query| query.with_document_id(&document_id));
                async move {
                    Document::fetch(sdk, query.map_err(|e| invalid(&e))?)
                        .await?
                        .ok_or_else(|| {
                            Error::MissingDependency("document".into(), format!("{document_id}"))
                        })
                }
            };
            let document = |document_type: String,
                            action: DocumentAction,
                            document: Document,
                            payment: Option<TokenPaymentInfo>,
                            options: StateTransitionCreationOptions| {
                ResolvedItem::Document {
                    contract_id,
                    document_type,
                    action,
                    document: Box::new(document),
                    payment,
                    options,
                }
            };
            let changed = |mut document: Document| {
                document.increment_revision().map_err(|e| invalid(&e))?;
                Ok::<_, Error>(document)
            };
            items.push(match request {
                BatchItemRequest::DocumentCreate {
                    document_type,
                    mut properties,
                    entropy,
                    payment,
                    action_fee_agreement,
                    contest_fund,
                    ..
                } => {
                    let ty = contract
                        .document_type_for_name(&document_type)
                        .map_err(|e| invalid(&e))?;
                    let entropy = match entropy {
                        Some(entropy) => entropy,
                        None => random_entropy()?,
                    };
                    ty.sanitize_document_properties(&mut properties);
                    let created = ty
                        .create_document_from_data(
                            properties.into(),
                            owner_id,
                            0,
                            0,
                            entropy,
                            platform_version,
                        )
                        .map_err(|e| invalid(&e))?;
                    document(
                        document_type,
                        DocumentAction::Create { entropy },
                        created,
                        payment,
                        StateTransitionCreationOptions {
                            contest_fund,
                            ..StateTransitionCreationOptions::agreeing_to_action_fee(
                                action_fee_agreement,
                            )
                        },
                    )
                }
                BatchItemRequest::DocumentReplace {
                    document_type,
                    document_id,
                    mut properties,
                    payment,
                    action_fee_agreement,
                    ..
                } => {
                    let ty = contract
                        .document_type_for_name(&document_type)
                        .map_err(|e| invalid(&e))?;
                    ty.sanitize_document_properties(&mut properties);
                    let mut stored = current(&document_type, document_id).await?;
                    stored.set_properties(properties);
                    let stored = changed(stored)?;
                    document(
                        document_type,
                        DocumentAction::Replace,
                        stored,
                        payment,
                        StateTransitionCreationOptions::agreeing_to_action_fee(
                            action_fee_agreement,
                        ),
                    )
                }
                BatchItemRequest::DocumentDelete {
                    document_type,
                    document_id,
                    payment,
                    action_fee_agreement,
                    ..
                } => {
                    let stored = current(&document_type, document_id).await?;
                    document(
                        document_type,
                        DocumentAction::Delete,
                        stored,
                        payment,
                        StateTransitionCreationOptions::agreeing_to_action_fee(
                            action_fee_agreement,
                        ),
                    )
                }
                BatchItemRequest::DocumentTransfer {
                    document_type,
                    document_id,
                    recipient_id,
                    payment,
                    action_fee_agreement,
                    ..
                } => {
                    let stored = changed(current(&document_type, document_id).await?)?;
                    document(
                        document_type,
                        DocumentAction::Transfer {
                            recipient: recipient_id,
                        },
                        stored,
                        payment,
                        StateTransitionCreationOptions::agreeing_to_action_fee(
                            action_fee_agreement,
                        ),
                    )
                }
                BatchItemRequest::DocumentUpdatePrice {
                    document_type,
                    document_id,
                    price,
                    payment,
                    action_fee_agreement,
                    ..
                } => {
                    let stored = changed(current(&document_type, document_id).await?)?;
                    document(
                        document_type,
                        DocumentAction::UpdatePrice { price },
                        stored,
                        payment,
                        StateTransitionCreationOptions::agreeing_to_action_fee(
                            action_fee_agreement,
                        ),
                    )
                }
                BatchItemRequest::DocumentPurchase {
                    document_type,
                    document_id,
                    price,
                    payment,
                    action_fee_agreement,
                    ..
                } => {
                    let stored = changed(current(&document_type, document_id).await?)?;
                    document(
                        document_type,
                        DocumentAction::Purchase { price },
                        stored,
                        payment,
                        StateTransitionCreationOptions::agreeing_to_action_fee(
                            action_fee_agreement,
                        ),
                    )
                }
                other => match share_transition(&other) {
                    Some(share) => ResolvedItem::Share(share),
                    None => ResolvedItem::Token(token_transition(other)?.ok_or_else(|| {
                        Error::Generic(format!("batch item {index} is not a token item"))
                    })?),
                },
            });
        }
        Ok(Self { contracts, items })
    }

    /// The number of items.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether the batch has no item.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The items, in wire order, borrowing the contracts this batch holds.
    pub fn batch_items(&self) -> Result<Vec<BatchItem<'_>>, Error> {
        self.items
            .iter()
            .map(|item| match item {
                ResolvedItem::Token(token) => Ok(BatchItem::Token(token.clone())),
                ResolvedItem::Share(share) => Ok(BatchItem::Share(share.clone())),
                ResolvedItem::Document {
                    contract_id,
                    document_type,
                    action,
                    document,
                    payment,
                    options,
                } => {
                    let contract = self.contracts.get(contract_id).ok_or_else(|| {
                        Error::Generic(format!("contract {contract_id} not held"))
                    })?;
                    let document_type = contract
                        .document_type_for_name(document_type)
                        .map_err(|e| Error::InvalidRequest(e.to_string()))?;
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
