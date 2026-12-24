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
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    use dash_sdk::drive::query::DriveDocumentQuery;
    use dash_sdk::error::ContextProviderError;
    use dash_sdk::platform::ContextProvider;
    use dash_sdk::query_types::Documents;
    use dash_sdk::Error as SdkError;
    use dash_sdk::SdkBuilder;
    use dpp::block::block_info::BlockInfo;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::associated_token::token_configuration::TokenConfiguration;
    use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
    use dpp::document::DocumentV0Setters;
    use dpp::prelude::CoreBlockHeight;
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::version::PlatformVersion;

    const BLOCK_TIME_MS: u64 = 1_700_000_000_000;
    const BLOCK_HEIGHT: u64 = 4_200;

    fn id(byte: u8) -> Identifier {
        Identifier::from([byte; 32])
    }

    fn token_id() -> Identifier {
        id(0x70)
    }

    fn actor() -> Identifier {
        id(0x0A)
    }

    fn history_contract() -> Arc<DataContract> {
        Arc::new(
            load_system_data_contract(SystemDataContract::TokenHistory, PlatformVersion::latest())
                .expect("the token history contract loads"),
        )
    }

    /// The document Drive writes for `event` of `actor()` with identity contract nonce `nonce`.
    fn history_document(event: TokenEvent, nonce: u64) -> Document {
        let block_info = BlockInfo {
            time_ms: BLOCK_TIME_MS + nonce,
            height: BLOCK_HEIGHT + nonce,
            ..Default::default()
        };
        event
            .build_historical_document_owned(
                token_id(),
                actor(),
                nonce,
                None,
                &block_info,
                PlatformVersion::latest(),
            )
            .expect("builds the history document")
    }

    /// An event of every shape each kind is written in.
    fn events() -> Vec<(TokenHistoryKind, TokenEvent)> {
        let note = || Some("a note".to_string());
        let claim = |recipient| TokenEvent::Claim(recipient, 5, None);
        vec![
            (TokenHistoryKind::Mint, TokenEvent::Mint(100, id(1), note())),
            (
                TokenHistoryKind::Mint,
                TokenEvent::Mint(u64::MAX, id(1), None),
            ),
            (TokenHistoryKind::Burn, TokenEvent::Burn(7, id(2), note())),
            (
                TokenHistoryKind::Transfer,
                TokenEvent::Transfer(id(3), None, None, None, 9),
            ),
            (
                TokenHistoryKind::Transfer,
                TokenEvent::Transfer(
                    id(3),
                    note(),
                    Some((1, 2, vec![0xAA; 32])),
                    Some((3, 4, vec![0xBB; 48])),
                    9,
                ),
            ),
            (
                TokenHistoryKind::Claim,
                TokenEvent::Claim(
                    TokenDistributionTypeWithResolvedRecipient::PreProgrammed(id(4)),
                    5,
                    note(),
                ),
            ),
            (
                TokenHistoryKind::Claim,
                claim(TokenDistributionTypeWithResolvedRecipient::Perpetual(
                    TokenDistributionResolvedRecipient::ContractOwnerIdentity(id(4)),
                )),
            ),
            (
                TokenHistoryKind::Claim,
                claim(TokenDistributionTypeWithResolvedRecipient::Perpetual(
                    TokenDistributionResolvedRecipient::Identity(id(4)),
                )),
            ),
            (
                TokenHistoryKind::Claim,
                claim(TokenDistributionTypeWithResolvedRecipient::Perpetual(
                    TokenDistributionResolvedRecipient::Evonode(id(4)),
                )),
            ),
            (
                TokenHistoryKind::Claim,
                claim(TokenDistributionTypeWithResolvedRecipient::OncePerIdentity(
                    id(4),
                )),
            ),
            (
                TokenHistoryKind::DirectPricing,
                TokenEvent::ChangePriceForDirectPurchase(
                    Some(TokenPricingSchedule::SinglePrice(25)),
                    note(),
                ),
            ),
            (
                TokenHistoryKind::DirectPricing,
                TokenEvent::ChangePriceForDirectPurchase(
                    Some(TokenPricingSchedule::SetPrices(BTreeMap::from([
                        (1, 30),
                        (100, 20),
                    ]))),
                    None,
                ),
            ),
            (
                TokenHistoryKind::DirectPricing,
                TokenEvent::ChangePriceForDirectPurchase(None, None),
            ),
            (
                TokenHistoryKind::DirectPurchase,
                TokenEvent::DirectPurchase(3, 75),
            ),
            (TokenHistoryKind::Freeze, TokenEvent::Freeze(id(5), note())),
            (TokenHistoryKind::Freeze, TokenEvent::Freeze(id(5), None)),
            (
                TokenHistoryKind::Unfreeze,
                TokenEvent::Unfreeze(id(5), note()),
            ),
            (
                TokenHistoryKind::DestroyFrozenFunds,
                TokenEvent::DestroyFrozenFunds(id(5), 11, note()),
            ),
            (
                TokenHistoryKind::EmergencyAction,
                TokenEvent::EmergencyAction(TokenEmergencyAction::Pause, note()),
            ),
            (
                TokenHistoryKind::EmergencyAction,
                TokenEvent::EmergencyAction(TokenEmergencyAction::Resume, None),
            ),
            (
                TokenHistoryKind::ConfigUpdate,
                TokenEvent::ConfigUpdate(max_supply_change(), note()),
            ),
            (
                TokenHistoryKind::ConfigUpdate,
                TokenEvent::ConfigUpdate(
                    TokenConfigurationChangeItem::NewTokensDestinationIdentity(Some(id(6))),
                    None,
                ),
            ),
        ]
    }

    fn max_supply_change() -> TokenConfigurationChangeItem {
        TokenConfigurationChangeItem::MaxSupply(Some(1_000))
    }

    fn identity(id: Identifier) -> Value {
        Value::Identifier(id.to_buffer())
    }

    #[test]
    fn should_read_every_event_back_from_the_document_drive_writes_for_it() {
        let events = events();
        for kind in TokenHistoryKind::ALL {
            assert!(events.iter().any(|(covered, _)| *covered == kind));
        }
        for (nonce, (kind, event)) in events.into_iter().enumerate() {
            let nonce = nonce as u64;
            assert_eq!(
                kind.document_type_name(),
                event.associated_document_type_name()
            );
            let document = history_document(event.clone(), nonce);
            assert_eq!(
                entry_from_document(kind, &document).expect("decodes"),
                TokenHistoryEntry {
                    document_id: document.id(),
                    actor_id: actor(),
                    created_at_ms: BLOCK_TIME_MS + nonce,
                    block_height: BLOCK_HEIGHT + nonce,
                    event,
                }
            );
        }
    }

    #[test]
    fn should_refuse_a_document_that_lacks_a_required_property() {
        let mut document = history_document(TokenEvent::Mint(100, id(1), None), 0);
        let mut properties = document.properties().clone();
        properties.remove("recipientId");
        document.set_properties(properties);

        let error = entry_from_document(TokenHistoryKind::Mint, &document).expect_err("refuses");
        assert!(
            matches!(&error, PlatformWalletError::TokenError(message)
                if message.contains("malformed mint history document")
                    && message.contains("recipientId")),
            "{error:?}"
        );
    }

    #[test]
    fn should_refuse_an_encrypted_note_without_its_key_indices() {
        let mut document = history_document(
            TokenEvent::Transfer(id(3), None, Some((1, 2, vec![0xAA; 32])), None, 9),
            0,
        );
        let mut properties = document.properties().clone();
        properties.remove("recipientKeyIndex");
        document.set_properties(properties);

        let error =
            entry_from_document(TokenHistoryKind::Transfer, &document).expect_err("refuses");
        assert!(
            matches!(&error, PlatformWalletError::TokenError(message)
                if message.contains("recipientKeyIndex")),
            "{error:?}"
        );
    }

    #[test]
    fn should_refuse_a_claim_of_an_unknown_recipient_and_distribution_type() {
        let mut document = history_document(
            TokenEvent::Claim(
                TokenDistributionTypeWithResolvedRecipient::PreProgrammed(id(4)),
                5,
                None,
            ),
            0,
        );
        let mut properties = document.properties().clone();
        properties.insert("distributionType".to_string(), Value::U8(9));
        document.set_properties(properties);

        let error = entry_from_document(TokenHistoryKind::Claim, &document).expect_err("refuses");
        assert!(
            matches!(&error, PlatformWalletError::TokenError(message)
                if message.contains("distributionType 9")),
            "{error:?}"
        );
    }

    #[test]
    fn should_refuse_an_emergency_action_the_contract_does_not_know() {
        let mut document = history_document(
            TokenEvent::EmergencyAction(TokenEmergencyAction::Pause, None),
            0,
        );
        let mut properties = document.properties().clone();
        properties.insert(ACTION.to_string(), Value::U8(7));
        document.set_properties(properties);

        let error =
            entry_from_document(TokenHistoryKind::EmergencyAction, &document).expect_err("refuses");
        assert!(
            matches!(&error, PlatformWalletError::TokenError(message)
                if message.contains("unknown action 7")),
            "{error:?}"
        );
    }

    #[test]
    fn should_refuse_a_configuration_update_whose_item_does_not_decode() {
        let mut document = history_document(TokenEvent::ConfigUpdate(max_supply_change(), None), 0);
        let mut properties = document.properties().clone();
        properties.insert("changeItem".to_string(), Value::Bytes(vec![0xFF; 3]));
        document.set_properties(properties);

        let error =
            entry_from_document(TokenHistoryKind::ConfigUpdate, &document).expect_err("refuses");
        assert!(
            matches!(&error, PlatformWalletError::TokenError(message)
                if message.contains("changeItem does not decode")),
            "{error:?}"
        );
    }

    /// The second property of each index of `kind` that is the token's id, one more property
    /// and the date: what the contract lists a token's `kind` events by, newest first.
    fn properties_indexed_before_the_date(
        contract: &DataContract,
        kind: TokenHistoryKind,
    ) -> BTreeSet<String> {
        contract
            .document_type_for_name(kind.document_type_name())
            .expect("the kind is a document type of the contract")
            .indexes()
            .values()
            .filter_map(|index| match index.properties.as_slice() {
                [token, second, date] if token.name == TOKEN_ID && date.name == CREATED_AT => {
                    Some(second.name.clone())
                }
                _ => None,
            })
            .collect()
    }

    /// No read asks for an index the contract lacks, and none of its indexes by an identity
    /// and the date is left without a read.
    #[test]
    fn should_offer_each_read_exactly_where_the_contract_has_the_index_for_it() {
        let contract = history_contract();
        for kind in TokenHistoryKind::ALL {
            let has_by_date = contract
                .document_type_for_name(kind.document_type_name())
                .expect("the kind is a document type of the contract")
                .indexes()
                .values()
                .any(|index| {
                    index
                        .properties
                        .iter()
                        .map(|property| property.name.as_str())
                        .eq([TOKEN_ID, CREATED_AT])
                });
            assert_eq!(kind.is_indexed_by_date(), has_by_date, "{kind:?}");

            let by_identity = [TokenHistoryRole::Actor, TokenHistoryRole::Subject]
                .into_iter()
                .filter_map(|role| kind.identity_property(role));
            // What else a kind is indexed by before the date: the emergency action and the
            // configuration item their own reads select, and the amount of a purchase, which
            // is no identity.
            let by_other = match kind {
                TokenHistoryKind::EmergencyAction => Some(ACTION),
                TokenHistoryKind::ConfigUpdate => Some(CHANGE_ITEM_TYPE),
                TokenHistoryKind::DirectPurchase => Some("tokenAmount"),
                TokenHistoryKind::Mint
                | TokenHistoryKind::Burn
                | TokenHistoryKind::Transfer
                | TokenHistoryKind::Claim
                | TokenHistoryKind::DirectPricing
                | TokenHistoryKind::Freeze
                | TokenHistoryKind::Unfreeze
                | TokenHistoryKind::DestroyFrozenFunds => None,
            };
            let read: BTreeSet<String> = by_identity.chain(by_other).map(str::to_string).collect();
            assert_eq!(
                properties_indexed_before_the_date(&contract, kind),
                read,
                "{kind:?}"
            );
        }
    }

    #[test]
    fn should_query_a_selection_by_equality_after_the_token_id_newest_first() {
        let page = DocumentsPage {
            limit: Some(10),
            start_after: Some(id(0x55)),
        };
        let query = history_query(
            history_contract(),
            token_id(),
            TokenHistoryKind::Freeze,
            Some(("frozenIdentityId", identity(id(5)))),
            page,
        )
        .expect("builds the query");

        assert_eq!(query.document_type_name, "freeze");
        assert_eq!(
            query.where_clauses,
            [
                WhereClause {
                    field: TOKEN_ID.to_string(),
                    operator: WhereOperator::Equal,
                    value: identity(token_id()),
                },
                WhereClause {
                    field: "frozenIdentityId".to_string(),
                    operator: WhereOperator::Equal,
                    value: identity(id(5)),
                },
            ]
        );
        assert_eq!(
            query.order_by_clauses,
            [OrderClause {
                field: CREATED_AT.to_string(),
                ascending: false,
            }]
        );
        assert_eq!(query.limit, 10);
        assert_eq!(
            query.start,
            Some(Start::StartAfter(id(0x55).to_buffer().to_vec()))
        );
    }

    #[test]
    fn should_query_each_dated_kind_by_its_date_index_newest_first() {
        let contract = history_contract();
        for kind in TokenHistoryKind::ALL
            .into_iter()
            .filter(|kind| kind.is_indexed_by_date())
        {
            let page = DocumentsPage {
                limit: Some(10),
                start_after: Some(id(0x55)),
            };
            let query = history_query(Arc::clone(&contract), token_id(), kind, None, page)
                .expect("builds the query");
            assert_eq!(query.document_type_name, kind.document_type_name());
            assert_eq!(
                query.where_clauses,
                [WhereClause {
                    field: TOKEN_ID.to_string(),
                    operator: WhereOperator::Equal,
                    value: Value::Identifier(token_id().to_buffer()),
                }]
            );
            assert_eq!(
                query.order_by_clauses,
                [OrderClause {
                    field: CREATED_AT.to_string(),
                    ascending: false,
                }]
            );
            assert_eq!(query.limit, 10);
            assert_eq!(
                query.start,
                Some(Start::StartAfter(id(0x55).to_buffer().to_vec()))
            );
        }
    }

    /// Every read there is: the kind, and the equality it adds after the token's id.
    fn every_read() -> Vec<(TokenHistoryKind, Option<Selection>)> {
        let mut reads = Vec::new();
        for kind in TokenHistoryKind::ALL {
            if kind.is_indexed_by_date() {
                reads.push((kind, None));
            }
            for role in [TokenHistoryRole::Actor, TokenHistoryRole::Subject] {
                if let Some(property) = kind.identity_property(role) {
                    reads.push((kind, Some((property, identity(id(5))))));
                }
            }
        }
        for action in [TokenEmergencyAction::Pause, TokenEmergencyAction::Resume] {
            reads.push((
                TokenHistoryKind::EmergencyAction,
                Some((ACTION, Value::U8(action as u8))),
            ));
        }
        reads.push((
            TokenHistoryKind::ConfigUpdate,
            Some((
                CHANGE_ITEM_TYPE,
                Value::U8(max_supply_change().u8_item_index()),
            )),
        ));
        reads
    }

    /// Drive's own index selection and lowering, the ones a node answers with and the proof
    /// is checked against, take each read's query and serve it from the index the read is
    /// built for.
    #[test]
    fn should_have_drive_serve_every_read_from_the_index_it_is_built_for() {
        let platform_version = PlatformVersion::latest();
        let reads = every_read();
        assert_eq!(reads.len(), 23);
        for (kind, selection) in reads {
            let served_by: Vec<&str> = [TOKEN_ID]
                .into_iter()
                .chain(selection.as_ref().map(|(property, _)| *property))
                .chain([CREATED_AT])
                .collect();
            let page = DocumentsPage {
                limit: Some(10),
                start_after: None,
            };
            let query = history_query(history_contract(), token_id(), kind, selection, page)
                .expect("builds the query");
            let drive_query = DriveDocumentQuery::try_from(&query).expect("is a Drive query");

            let index = drive_query
                .find_best_index(platform_version)
                .unwrap_or_else(|error| panic!("no index serves {kind:?} {served_by:?}: {error}"));
            let indexed: Vec<&str> = index
                .properties
                .iter()
                .map(|property| property.name.as_str())
                .collect();
            assert_eq!(indexed, served_by, "{kind:?}");
            drive_query
                .construct_path_query(None, platform_version)
                .unwrap_or_else(|error| panic!("{kind:?} {served_by:?} does not lower: {error}"));
        }
    }

    /// A host's context provider that holds the contracts in `0` and nothing else.
    struct HeldContracts(Vec<Arc<DataContract>>);

    impl ContextProvider for HeldContracts {
        fn get_data_contract(
            &self,
            id: &Identifier,
            _platform_version: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            Ok(self.0.iter().find(|held| held.id() == *id).cloned())
        }

        fn get_token_configuration(
            &self,
            _token_id: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }

        fn get_quorum_public_key(
            &self,
            _quorum_type: u32,
            _quorum_hash: [u8; 32],
            _core_chain_locked_height: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            Err(ContextProviderError::Config(
                "no quorum keys in this test".to_string(),
            ))
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            Ok(1)
        }
    }

    fn mock_sdk(held: Vec<Arc<DataContract>>) -> Sdk {
        mock_sdk_at(PlatformVersion::latest(), held)
    }

    fn mock_sdk_at(version: &'static PlatformVersion, held: Vec<Arc<DataContract>>) -> Sdk {
        SdkBuilder::new_mock()
            .with_version(version)
            .with_context_provider(HeldContracts(held))
            .build()
            .expect("mock sdk")
    }

    /// Has `sdk` answer the read of `page` of the `kind` documents of `token_id()` that match
    /// `selection` with `documents`.
    async fn expect_page(
        sdk: &mut Sdk,
        kind: TokenHistoryKind,
        selection: Option<Selection>,
        page: DocumentsPage,
        documents: &[Document],
    ) {
        let query = history_query(history_contract(), token_id(), kind, selection, page)
            .expect("builds the query");
        let answer: Documents = documents
            .iter()
            .map(|document| (document.id(), Some(document.clone())))
            .collect();
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(query, Some(answer))
            .await
            .expect("expects the history read");
    }

    /// A mock SDK whose context provider holds the token history contract, answering the first
    /// page of two `kind` documents of `token_id()` with `documents`.
    async fn sdk_answering(kind: TokenHistoryKind, documents: &[Document]) -> (Sdk, DocumentsPage) {
        sdk_answering_selection(kind, None, documents).await
    }

    /// [`sdk_answering`] for the documents that match `selection`.
    async fn sdk_answering_selection(
        kind: TokenHistoryKind,
        selection: Option<Selection>,
        documents: &[Document],
    ) -> (Sdk, DocumentsPage) {
        let page = DocumentsPage {
            limit: Some(2),
            start_after: None,
        };
        let mut sdk = mock_sdk(vec![history_contract()]);
        expect_page(&mut sdk, kind, selection, page, documents).await;
        (sdk, page)
    }

    #[tokio::test]
    async fn should_walk_the_events_about_an_identity_page_by_page() {
        let frozen = id(5);
        let subject = || Some(("frozenIdentityId", identity(frozen)));
        let [newest, newer, oldest] = [3, 2, 1].map(|nonce| {
            history_document(
                TokenEvent::Freeze(frozen, Some(format!("freeze {nonce}"))),
                nonce,
            )
        });
        let (mut sdk, first_page) = sdk_answering_selection(
            TokenHistoryKind::Freeze,
            subject(),
            &[newest.clone(), newer.clone()],
        )
        .await;
        let second_page = DocumentsPage {
            limit: Some(2),
            start_after: Some(newer.id()),
        };
        expect_page(
            &mut sdk,
            TokenHistoryKind::Freeze,
            subject(),
            second_page,
            std::slice::from_ref(&oldest),
        )
        .await;
        let read = |page| {
            token_history_by_identity(
                &sdk,
                token_id(),
                TokenHistoryKind::Freeze,
                TokenHistoryRole::Subject,
                frozen,
                page,
            )
        };

        let first = read(first_page).await.expect("reads the first page");
        assert_eq!(first.next, Some(second_page));
        let second = read(second_page).await.expect("reads the second page");
        assert_eq!(second.next, None);

        let read: Vec<Identifier> = first
            .entries
            .iter()
            .chain(&second.entries)
            .map(|entry| entry.document_id)
            .collect();
        assert_eq!(read, [newest.id(), newer.id(), oldest.id()]);
    }

    #[tokio::test]
    async fn should_read_the_events_an_identity_caused_by_the_owner_of_their_documents() {
        let burn = history_document(TokenEvent::Burn(7, id(2), None), 1);
        let (sdk, page) = sdk_answering_selection(
            TokenHistoryKind::Burn,
            Some((OWNER_ID, identity(actor()))),
            std::slice::from_ref(&burn),
        )
        .await;

        let history = token_history_by_identity(
            &sdk,
            token_id(),
            TokenHistoryKind::Burn,
            TokenHistoryRole::Actor,
            actor(),
            page,
        )
        .await
        .expect("reads");

        assert_eq!(history.entries.len(), 1);
        assert_eq!(history.entries[0].actor_id, actor());
        assert_eq!(history.next, None);
    }

    #[tokio::test]
    async fn should_read_the_pauses_of_a_token_by_the_number_of_the_action() {
        let pause = TokenEvent::EmergencyAction(TokenEmergencyAction::Pause, None);
        let document = history_document(pause.clone(), 1);
        let (sdk, page) = sdk_answering_selection(
            TokenHistoryKind::EmergencyAction,
            Some((ACTION, Value::U8(0))),
            std::slice::from_ref(&document),
        )
        .await;

        let history =
            token_emergency_action_history(&sdk, token_id(), TokenEmergencyAction::Pause, page)
                .await
                .expect("reads");

        assert_eq!(history.entries.len(), 1);
        assert_eq!(history.entries[0].event, pause);
    }

    #[tokio::test]
    async fn should_read_the_updates_of_one_configuration_item_by_its_number() {
        let update = TokenEvent::ConfigUpdate(max_supply_change(), None);
        let document = history_document(update.clone(), 1);
        let (sdk, page) = sdk_answering_selection(
            TokenHistoryKind::ConfigUpdate,
            Some((CHANGE_ITEM_TYPE, Value::U8(4))),
            std::slice::from_ref(&document),
        )
        .await;

        let history = token_config_update_history(
            &sdk,
            token_id(),
            max_supply_change().u8_item_index(),
            page,
        )
        .await
        .expect("reads");

        assert_eq!(history.entries.len(), 1);
        assert_eq!(history.entries[0].event, update);
    }

    /// The mock answers no request here: a read the contract has no index for sends none.
    #[tokio::test]
    async fn should_refuse_a_read_the_contract_has_no_index_for() {
        let sdk = mock_sdk(vec![history_contract()]);

        let by_date = token_history_by_date(
            &sdk,
            token_id(),
            TokenHistoryKind::Freeze,
            DocumentsPage::default(),
        )
        .await
        .expect_err("freezes are not indexed by date alone");
        assert!(
            matches!(&by_date, PlatformWalletError::TokenError(message)
                if message.contains("freeze events by date alone")),
            "{by_date:?}"
        );

        let by_actor = token_history_by_identity(
            &sdk,
            token_id(),
            TokenHistoryKind::Claim,
            TokenHistoryRole::Actor,
            actor(),
            DocumentsPage::default(),
        )
        .await
        .expect_err("claims are not indexed by their actor");
        assert!(
            matches!(&by_actor, PlatformWalletError::TokenError(message)
                if message.contains("claim events by the identity that caused them")),
            "{by_actor:?}"
        );
    }

    #[tokio::test]
    async fn should_walk_the_history_page_by_page_through_the_page_each_read_hands_out() {
        let [newest, newer, oldest] =
            [3, 2, 1].map(|nonce| history_document(TokenEvent::Mint(nonce, id(1), None), nonce));
        let (mut sdk, first_page) =
            sdk_answering(TokenHistoryKind::Mint, &[newest.clone(), newer.clone()]).await;
        let second_page = DocumentsPage {
            limit: Some(2),
            start_after: Some(newer.id()),
        };
        expect_page(
            &mut sdk,
            TokenHistoryKind::Mint,
            None,
            second_page,
            std::slice::from_ref(&oldest),
        )
        .await;

        let first = token_history_by_date(&sdk, token_id(), TokenHistoryKind::Mint, first_page)
            .await
            .expect("reads the first page");
        assert_eq!(first.next, Some(second_page));
        let second = token_history_by_date(
            &sdk,
            token_id(),
            TokenHistoryKind::Mint,
            first.next.expect("a next page"),
        )
        .await
        .expect("reads the second page");
        assert_eq!(second.next, None);

        let read: Vec<(Identifier, &TokenEvent)> = first
            .entries
            .iter()
            .chain(&second.entries)
            .map(|entry| (entry.document_id, &entry.event))
            .collect();
        assert_eq!(
            read,
            [
                (newest.id(), &TokenEvent::Mint(3, id(1), None)),
                (newer.id(), &TokenEvent::Mint(2, id(1), None)),
                (oldest.id(), &TokenEvent::Mint(1, id(1), None)),
            ]
        );
    }

    /// Below protocol version 14 Drive walks this listing in the wrong order, so nothing is
    /// read: the mock answers no request here.
    #[tokio::test]
    async fn should_refuse_the_read_on_a_network_below_protocol_version_14() {
        let version = PlatformVersion::get(TOKEN_HISTORY_INITIAL_PROTOCOL_VERSION - 1)
            .expect("protocol version 13");
        let sdk = mock_sdk_at(version, vec![history_contract()]);

        let error = token_history_by_date(
            &sdk,
            token_id(),
            TokenHistoryKind::Mint,
            DocumentsPage::default(),
        )
        .await
        .expect_err("refuses");
        assert!(
            matches!(
                &error,
                PlatformWalletError::TokenOperationFailed {
                    source: SdkError::ProtocolVersionNotActive {
                        required: TOKEN_HISTORY_INITIAL_PROTOCOL_VERSION,
                        ..
                    },
                    ..
                }
            ),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn should_end_the_history_at_a_page_that_is_not_full() {
        let only = history_document(TokenEvent::Burn(7, id(2), None), 1);
        let (sdk, page) = sdk_answering(TokenHistoryKind::Burn, &[only]).await;

        let history = token_history_by_date(&sdk, token_id(), TokenHistoryKind::Burn, page)
            .await
            .expect("reads");

        assert_eq!(history.entries.len(), 1);
        assert_eq!(history.next, None);
    }

    #[tokio::test]
    async fn should_read_a_token_without_history_as_an_empty_page() {
        let (sdk, page) = sdk_answering(TokenHistoryKind::Transfer, &[]).await;

        let history = token_history_by_date(&sdk, token_id(), TokenHistoryKind::Transfer, page)
            .await
            .expect("reads");

        assert_eq!(
            history,
            TokenHistoryPage {
                entries: vec![],
                next: None,
            }
        );
    }

    #[tokio::test]
    async fn should_fail_the_read_when_neither_the_host_nor_the_network_has_the_contract() {
        let mut sdk = mock_sdk(vec![]);
        sdk.mock()
            .expect_fetch::<DataContract, _>(SystemDataContract::TokenHistory.id(), None)
            .await
            .expect("expects the contract read");

        let error = token_history_by_date(
            &sdk,
            token_id(),
            TokenHistoryKind::Mint,
            DocumentsPage::default(),
        )
        .await
        .expect_err("no contract");
        assert!(
            matches!(&error, PlatformWalletError::TokenError(message)
                if message.contains("no token history contract")),
            "{error:?}"
        );
    }
}
