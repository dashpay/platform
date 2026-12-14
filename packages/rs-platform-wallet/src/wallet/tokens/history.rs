//! A token's event history, read from the token history system contract.
//!
//! Platform records token events as documents of that contract, one document type per kind of
//! event, each carrying the token's id. This module reads one kind at a time, newest first, one
//! proved page at a time, and turns each document back into the [`TokenEvent`] it was written
//! from.
//!
//! Each read is one the contract has an index for, the token's id first and `$createdAt` last:
//!
//! - [`token_history_by_date`]: every event of a kind (`byDate`), for the kinds that have that
//!   index. Freezes, unfreezes, destructions of frozen funds, emergency actions and
//!   configuration updates do not.
//! - [`token_history_by_identity`]: the events of a kind an identity caused or the ones that
//!   name it, see [`TokenHistoryRole`].
//! - [`token_emergency_action_history`]: the token's pauses or its resumptions (`byAction`).
//! - [`token_config_update_history`]: the updates of one configuration item
//!   (`byChangeItemType`).
//!
//! The contract has no index that lists a token's freezes or configuration updates by date
//! alone, or an identity's events across tokens, so nothing here reads those.
//!
//! Which events exist depends on the token: mints, burns, transfers, freezes, unfreezes, price
//! changes and direct purchases are recorded only while the token's `keepsHistory` rules say
//! so; claims, destructions of frozen funds, emergency actions and configuration updates
//! always. A token that records nothing reads as an empty page.
//!
//! Encrypted transfer notes come back as stored (ciphertext and key indices); nothing here
//! decrypts them.
//!
//! Every read needs a network at protocol version 14 or later, see
//! [`TOKEN_HISTORY_INITIAL_PROTOCOL_VERSION`].

use std::collections::BTreeMap;
use std::sync::Arc;

use dash_sdk::dapi_grpc::platform::v0::get_documents_request::get_documents_request_v0::Start;
use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
use dash_sdk::platform::documents::page::DocumentsPage;
use dash_sdk::platform::query::ProtocolRequirement;
use dash_sdk::platform::{DocumentQuery, FetchMany};
use dash_sdk::Sdk;
use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionTypeWithResolvedRecipient;
use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_recipient::TokenDistributionResolvedRecipient;
use dpp::data_contracts::SystemDataContract;
use dpp::document::{Document, DocumentV0Getters};
use dpp::platform_value::btreemap_extensions::BTreeValueMapHelper;
use dpp::platform_value::{Error as ValueError, Value};
use dpp::prelude::{BlockHeight, DataContract, Identifier, TimestampMillis};
use dpp::serialization::PlatformDeserializableUntrusted;
use dpp::tokens::emergency_action::TokenEmergencyAction;
use dpp::tokens::token_event::TokenEvent;
use dpp::tokens::token_pricing_schedule::TokenPricingSchedule;
use dpp::version::ProtocolVersion;

use crate::error::PlatformWalletError;

const TOKEN_ID: &str = "tokenId";
const OWNER_ID: &str = "$ownerId";
const CREATED_AT: &str = "$createdAt";
const ACTION: &str = "action";
const CHANGE_ITEM_TYPE: &str = "changeItemType";

/// The first protocol version whose query lowering serves these reads. Each is equalities on
/// the leading index properties ordered by `$createdAt` descending with a `startAfter` cursor;
/// the lowering before 14 walks the first page in the index's ascending order and the pages
/// after it descending from the cursor, so a walk would end without the newer events. rs-sdk's
/// identity withdrawals listing has the same floor for the same reason.
pub const TOKEN_HISTORY_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 14;

/// What a history read needs of the network. The SDK's own gate does not know these
/// document queries need it, so the wallet states it before the read.
fn history_requirement() -> ProtocolRequirement {
    ProtocolRequirement {
        protocol_version: TOKEN_HISTORY_INITIAL_PROTOCOL_VERSION,
        method: "get_documents",
        feature: Some("token history listings, newest first"),
    }
}

/// A kind of token event the token history contract records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenHistoryKind {
    Mint,
    Burn,
    Transfer,
    Claim,
    /// A change of the token's direct purchase price.
    DirectPricing,
    DirectPurchase,
    Freeze,
    Unfreeze,
    DestroyFrozenFunds,
    /// A pause or a resumption of the token.
    EmergencyAction,
    /// A change of one item of the token's configuration.
    ConfigUpdate,
}

/// What an identity is to the events [`token_history_by_identity`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenHistoryRole {
    /// The identity whose state transition caused the event, [`TokenHistoryEntry::actor_id`].
    Actor,
    /// The identity the event names: the recipient of a mint, a transfer or a claim, the
    /// identity tokens were burned from, the identity frozen, unfrozen or whose frozen funds
    /// were destroyed.
    Subject,
}

impl TokenHistoryKind {
    /// Every kind, in a fixed order.
    pub const ALL: [Self; 11] = [
        Self::Mint,
        Self::Burn,
        Self::Transfer,
        Self::Claim,
        Self::DirectPricing,
        Self::DirectPurchase,
        Self::Freeze,
        Self::Unfreeze,
        Self::DestroyFrozenFunds,
        Self::EmergencyAction,
        Self::ConfigUpdate,
    ];

    /// The token history contract's document type for this kind, the name
    /// [`TokenEvent::associated_document_type_name`] gives the event.
    pub fn document_type_name(self) -> &'static str {
        match self {
            Self::Mint => "mint",
            Self::Burn => "burn",
            Self::Transfer => "transfer",
            Self::Claim => "claim",
            Self::DirectPricing => "directPricing",
            Self::DirectPurchase => "directPurchase",
            Self::Freeze => "freeze",
            Self::Unfreeze => "unfreeze",
            Self::DestroyFrozenFunds => "destroyFrozenFunds",
            Self::EmergencyAction => "emergencyAction",
            Self::ConfigUpdate => "configUpdate",
        }
    }

    /// Whether the contract indexes this kind by date alone (`tokenId`, `$createdAt`), which
    /// [`token_history_by_date`] reads.
    pub fn is_indexed_by_date(self) -> bool {
        match self {
            Self::Mint
            | Self::Burn
            | Self::Transfer
            | Self::Claim
            | Self::DirectPricing
            | Self::DirectPurchase => true,
            Self::Freeze
            | Self::Unfreeze
            | Self::DestroyFrozenFunds
            | Self::EmergencyAction
            | Self::ConfigUpdate => false,
        }
    }

    /// Whether the contract indexes this kind by the identity in `role` and then by date,
    /// which [`token_history_by_identity`] reads.
    pub fn is_indexed_by_identity(self, role: TokenHistoryRole) -> bool {
        self.identity_property(role).is_some()
    }

    /// The document property holding the identity in `role`, when the contract has an index
    /// of (`tokenId`, that property, `$createdAt`) for this kind.
    ///
    /// Emergency actions and configuration updates are indexed by their actor only together
    /// with the action or the item changed, and name no other identity.
    fn identity_property(self, role: TokenHistoryRole) -> Option<&'static str> {
        match (self, role) {
            (
                Self::Mint
                | Self::Burn
                | Self::Transfer
                | Self::DirectPurchase
                | Self::Freeze
                | Self::Unfreeze
                | Self::DestroyFrozenFunds,
                TokenHistoryRole::Actor,
            ) => Some(OWNER_ID),
            (
                Self::Claim | Self::DirectPricing | Self::EmergencyAction | Self::ConfigUpdate,
                TokenHistoryRole::Actor,
            ) => None,
            (Self::Mint | Self::Claim, TokenHistoryRole::Subject) => Some("recipientId"),
            (Self::Burn, TokenHistoryRole::Subject) => Some("burnFromId"),
            (Self::Transfer, TokenHistoryRole::Subject) => Some("toIdentityId"),
            (
                Self::Freeze | Self::Unfreeze | Self::DestroyFrozenFunds,
                TokenHistoryRole::Subject,
            ) => Some("frozenIdentityId"),
            (
                Self::DirectPricing
                | Self::DirectPurchase
                | Self::EmergencyAction
                | Self::ConfigUpdate,
                TokenHistoryRole::Subject,
            ) => None,
        }
    }
}

/// One recorded token event.
#[derive(Debug, Clone, PartialEq)]
pub struct TokenHistoryEntry {
    /// The history document's id.
    pub document_id: Identifier,
    /// The identity whose state transition caused the event (the document's owner): the
    /// minter, the sender of a transfer, the claimant, the purchaser, the identity that froze
    /// another or changed the configuration.
    pub actor_id: Identifier,
    /// The time of the block that recorded the event.
    pub created_at_ms: TimestampMillis,
    /// The height of the block that recorded the event.
    pub block_height: BlockHeight,
    pub event: TokenEvent,
}

/// One page of a token's history, newest first.
#[derive(Debug, Clone, PartialEq)]
pub struct TokenHistoryPage {
    pub entries: Vec<TokenHistoryEntry>,
    /// The page to ask for next; `None` when this was the last one.
    pub next: Option<DocumentsPage>,
}

/// One page of the `kind` events of the token `token_id`, newest first, proved.
///
/// Pass `DocumentsPage::default()` for the first page and the returned
/// [`TokenHistoryPage::next`] for each one after it.
///
/// # Errors
///
/// - [`PlatformWalletError::TokenError`] when the contract has no index of `kind` by date
///   alone ([`TokenHistoryKind::is_indexed_by_date`]; nothing is read), when neither the SDK's
///   context provider nor the network has the token history contract, and when a document of
///   the page does not decode: the whole page is refused then, with no entries and no next
///   page.
/// - [`PlatformWalletError::TokenOperationFailed`] holding the SDK's error when a request or
///   its proof fails, and holding the SDK's `ProtocolVersionNotActive` when the network is not
///   shown to run [`TOKEN_HISTORY_INITIAL_PROTOCOL_VERSION`] or later (nothing is read).
pub async fn token_history_by_date(
    sdk: &Sdk,
    token_id: Identifier,
    kind: TokenHistoryKind,
    page: DocumentsPage,
) -> Result<TokenHistoryPage, PlatformWalletError> {
    if !kind.is_indexed_by_date() {
        return Err(PlatformWalletError::TokenError(format!(
            "the token history contract does not index {} events by date alone",
            kind.document_type_name()
        )));
    }
    read_history_page(sdk, token_id, kind, None, page).await
}

/// One page of the `kind` events of the token `token_id` that the identity `identity_id`
/// caused ([`TokenHistoryRole::Actor`]) or that name it ([`TokenHistoryRole::Subject`]),
/// newest first, proved.
///
/// Pages as [`token_history_by_date`] does.
///
/// # Errors
///
/// As [`token_history_by_date`], with [`PlatformWalletError::TokenError`] when the contract
/// has no index of `kind` by the identity in `role`
/// ([`TokenHistoryKind::is_indexed_by_identity`]; nothing is read).
pub async fn token_history_by_identity(
    sdk: &Sdk,
    token_id: Identifier,
    kind: TokenHistoryKind,
    role: TokenHistoryRole,
    identity_id: Identifier,
    page: DocumentsPage,
) -> Result<TokenHistoryPage, PlatformWalletError> {
    let property = kind.identity_property(role).ok_or_else(|| {
        let by = match role {
            TokenHistoryRole::Actor => "the identity that caused them",
            TokenHistoryRole::Subject => "an identity they name",
        };
        PlatformWalletError::TokenError(format!(
            "the token history contract does not index {} events by {by}",
            kind.document_type_name()
        ))
    })?;
    let identity = Value::Identifier(identity_id.to_buffer());
    read_history_page(sdk, token_id, kind, Some((property, identity)), page).await
}

/// One page of the pauses ([`TokenEmergencyAction::Pause`]) or of the resumptions
/// ([`TokenEmergencyAction::Resume`]) of the token `token_id`, newest first, proved.
///
/// Pages as [`token_history_by_date`] does.
///
/// # Errors
///
/// As [`token_history_by_date`]; the read has an index for either action.
pub async fn token_emergency_action_history(
    sdk: &Sdk,
    token_id: Identifier,
    action: TokenEmergencyAction,
    page: DocumentsPage,
) -> Result<TokenHistoryPage, PlatformWalletError> {
    // The number the event's document holds for the action.
    let action = Value::U8(action as u8);
    let kind = TokenHistoryKind::EmergencyAction;
    read_history_page(sdk, token_id, kind, Some((ACTION, action)), page).await
}

/// One page of the updates of one configuration item of the token `token_id`, newest first,
/// proved. `change_item_type` is the item's number,
/// [`TokenConfigurationChangeItem::u8_item_index`].
///
/// Pages as [`token_history_by_date`] does.
///
/// # Errors
///
/// As [`token_history_by_date`]; an item number no update has reads as an empty page.
pub async fn token_config_update_history(
    sdk: &Sdk,
    token_id: Identifier,
    change_item_type: u8,
    page: DocumentsPage,
) -> Result<TokenHistoryPage, PlatformWalletError> {
    let item_type = Value::U8(change_item_type);
    let kind = TokenHistoryKind::ConfigUpdate;
    read_history_page(
        sdk,
        token_id,
        kind,
        Some((CHANGE_ITEM_TYPE, item_type)),
        page,
    )
    .await
}

/// The equality a read adds after the token's id: the second property of the index that
/// serves it, and the value to match.
type Selection = (&'static str, Value);

/// One page of the `kind` documents of `token_id` that match `selection`, newest first.
async fn read_history_page(
    sdk: &Sdk,
    token_id: Identifier,
    kind: TokenHistoryKind,
    selection: Option<Selection>,
    page: DocumentsPage,
) -> Result<TokenHistoryPage, PlatformWalletError> {
    sdk.ensure_protocol_requirement(history_requirement())
        .await
        .map_err(read_failed)?;
    let contract_id = SystemDataContract::TokenHistory.id();
    let contract = sdk
        .fetch_system_data_contract(contract_id)
        .await
        .map_err(read_failed)?
        .ok_or_else(|| {
            PlatformWalletError::TokenError(format!(
                "the network has no token history contract ({contract_id})"
            ))
        })?;
    let query = history_query(contract, token_id, kind, selection, page)?;
    let documents = Document::fetch_many(sdk, query)
        .await
        .map_err(read_failed)?;
    let next = page.after(&documents);
    let entries = documents
        .into_values()
        .flatten()
        .map(|document| entry_from_document(kind, &document))
        .collect::<Result<_, _>>()?;
    Ok(TokenHistoryPage { entries, next })
}

fn read_failed(error: dash_sdk::Error) -> PlatformWalletError {
    PlatformWalletError::token_operation_failed("history read", error)
}

/// The query for one page of the `kind` documents of `token_id` that match `selection`,
/// served by the type's index of `tokenId`, the selection's property if any, `$createdAt`.
fn history_query(
    contract: Arc<DataContract>,
    token_id: Identifier,
    kind: TokenHistoryKind,
    selection: Option<Selection>,
    page: DocumentsPage,
) -> Result<DocumentQuery, PlatformWalletError> {
    let equal = |field: &str, value| WhereClause {
        field: field.to_string(),
        operator: WhereOperator::Equal,
        value,
    };
    let mut query = DocumentQuery::new(contract, kind.document_type_name())
        .map_err(|error| read_failed(error.into()))?
        .with_where(equal(TOKEN_ID, Value::Identifier(token_id.to_buffer())));
    if let Some((property, value)) = selection {
        query = query.with_where(equal(property, value));
    }
    let mut query = query
        // The order clause pins the index, whose last property is `$createdAt`: the
        // equalities alone are the leading properties of more than one index of a type.
        .with_order_by(OrderClause {
            field: CREATED_AT.to_string(),
            ascending: false,
        })
        .with_limit(page.page_size());
    query.start = page
        .start_after
        .map(|id| Start::StartAfter(id.to_buffer().to_vec()));
    Ok(query)
}

/// The entry a `kind` history document holds.
fn entry_from_document(
    kind: TokenHistoryKind,
    document: &Document,
) -> Result<TokenHistoryEntry, PlatformWalletError> {
    let malformed = |what: String| {
        PlatformWalletError::TokenError(format!(
            "malformed {} history document {}: {what}",
            kind.document_type_name(),
            document.id()
        ))
    };
    Ok(TokenHistoryEntry {
        document_id: document.id(),
        actor_id: document.owner_id(),
        created_at_ms: document
            .created_at()
            .ok_or_else(|| malformed("no $createdAt".to_string()))?,
        block_height: document
            .created_at_block_height()
            .ok_or_else(|| malformed("no $createdAtBlockHeight".to_string()))?,
        event: event_from_properties(kind, document.properties()).map_err(malformed)?,
    })
}

/// The event the properties of a `kind` history document describe: the inverse of
/// [`TokenEvent::build_historical_document_owned`] for the kinds read here.
fn event_from_properties(
    kind: TokenHistoryKind,
    properties: &BTreeMap<String, Value>,
) -> Result<TokenEvent, String> {
    let invalid = |error: ValueError| error.to_string();
    let event = match kind {
        TokenHistoryKind::Mint => TokenEvent::Mint(
            properties.get_integer("amount").map_err(invalid)?,
            properties.get_identifier("recipientId").map_err(invalid)?,
            properties.get_optional_string("note").map_err(invalid)?,
        ),
        TokenHistoryKind::Burn => TokenEvent::Burn(
            properties.get_integer("amount").map_err(invalid)?,
            properties.get_identifier("burnFromId").map_err(invalid)?,
            properties.get_optional_string("note").map_err(invalid)?,
        ),
        TokenHistoryKind::Transfer => {
            let shared_note = properties
                .get_optional_bytes("encryptedSharedNote")
                .map_err(invalid)?
                .map(|note| {
                    Ok::<_, String>((
                        properties.get_integer("senderKeyIndex").map_err(invalid)?,
                        properties
                            .get_integer("recipientKeyIndex")
                            .map_err(invalid)?,
                        note,
                    ))
                })
                .transpose()?;
            let personal_note = properties
                .get_optional_bytes("encryptedPersonalNote")
                .map_err(invalid)?
                .map(|note| {
                    Ok::<_, String>((
                        properties
                            .get_integer("rootEncryptionKeyIndex")
                            .map_err(invalid)?,
                        properties
                            .get_integer("derivationEncryptionKeyIndex")
                            .map_err(invalid)?,
                        note,
                    ))
                })
                .transpose()?;
            TokenEvent::Transfer(
                properties.get_identifier("toIdentityId").map_err(invalid)?,
                properties
                    .get_optional_string("publicNote")
                    .map_err(invalid)?,
                shared_note,
                personal_note,
                properties.get_integer("amount").map_err(invalid)?,
            )
        }
        TokenHistoryKind::Claim => {
            let recipient_id = properties.get_identifier("recipientId").map_err(invalid)?;
            let recipient_type: u8 = properties.get_integer("recipientType").map_err(invalid)?;
            let distribution_type: u8 = properties
                .get_integer("distributionType")
                .map_err(invalid)?;
            let recipient = match (recipient_type, distribution_type) {
                (1, 0) => TokenDistributionTypeWithResolvedRecipient::PreProgrammed(recipient_id),
                (0, 1) => TokenDistributionTypeWithResolvedRecipient::Perpetual(
                    TokenDistributionResolvedRecipient::ContractOwnerIdentity(recipient_id),
                ),
                (1, 1) => TokenDistributionTypeWithResolvedRecipient::Perpetual(
                    TokenDistributionResolvedRecipient::Identity(recipient_id),
                ),
                (2, 1) => TokenDistributionTypeWithResolvedRecipient::Perpetual(
                    TokenDistributionResolvedRecipient::Evonode(recipient_id),
                ),
                (1, 2) => TokenDistributionTypeWithResolvedRecipient::OncePerIdentity(recipient_id),
                _ => {
                    return Err(format!(
                        "unknown recipientType {recipient_type} with distributionType \
                         {distribution_type}"
                    ))
                }
            };
            TokenEvent::Claim(
                recipient,
                properties.get_integer("amount").map_err(invalid)?,
                properties.get_optional_string("note").map_err(invalid)?,
            )
        }
        TokenHistoryKind::DirectPricing => TokenEvent::ChangePriceForDirectPurchase(
            properties
                .get_optional_bytes("priceSchedule")
                .map_err(invalid)?
                .map(|bytes| TokenPricingSchedule::deserialize_from_bytes_untrusted(&bytes))
                .transpose()
                .map_err(|error| format!("priceSchedule does not decode: {error}"))?,
            properties.get_optional_string("note").map_err(invalid)?,
        ),
        TokenHistoryKind::DirectPurchase => TokenEvent::DirectPurchase(
            properties.get_integer("tokenAmount").map_err(invalid)?,
            properties.get_integer("purchaseCost").map_err(invalid)?,
        ),
        TokenHistoryKind::Freeze => TokenEvent::Freeze(
            properties
                .get_identifier("frozenIdentityId")
                .map_err(invalid)?,
            properties.get_optional_string("note").map_err(invalid)?,
        ),
        TokenHistoryKind::Unfreeze => TokenEvent::Unfreeze(
            properties
                .get_identifier("frozenIdentityId")
                .map_err(invalid)?,
            properties.get_optional_string("note").map_err(invalid)?,
        ),
        TokenHistoryKind::DestroyFrozenFunds => TokenEvent::DestroyFrozenFunds(
            properties
                .get_identifier("frozenIdentityId")
                .map_err(invalid)?,
            properties.get_integer("destroyedAmount").map_err(invalid)?,
            properties.get_optional_string("note").map_err(invalid)?,
        ),
        TokenHistoryKind::EmergencyAction => {
            let action: u8 = properties.get_integer(ACTION).map_err(invalid)?;
            let action = match action {
                0 => TokenEmergencyAction::Pause,
                1 => TokenEmergencyAction::Resume,
                _ => return Err(format!("unknown action {action}")),
            };
            TokenEvent::EmergencyAction(
                action,
                properties.get_optional_string("note").map_err(invalid)?,
            )
        }
        TokenHistoryKind::ConfigUpdate => {
            let item = properties
                .get_optional_bytes("changeItem")
                .map_err(invalid)?
                .ok_or_else(|| "no changeItem".to_string())?;
            TokenEvent::ConfigUpdate(
                TokenConfigurationChangeItem::deserialize_from_bytes_untrusted(&item)
                    .map_err(|error| format!("changeItem does not decode: {error}"))?,
                properties.get_optional_string("note").map_err(invalid)?,
            )
        }
    };
    Ok(event)
}

#[cfg(test)]
mod tests;
