//! A token's event history, read from the token history system contract.
//!
//! Platform records token events as documents of that contract, one document type per kind of
//! event, each carrying the token's id. This module reads the kinds the contract indexes by
//! date (`byDate`: `tokenId`, `$createdAt`), newest first, one proved page at a time, and turns
//! each document back into the [`TokenEvent`] it was written from.
//!
//! Which events exist depends on the token: mints, burns, transfers, price changes and direct
//! purchases are recorded only while the token's `keepsHistory` rules say so, claims always. A
//! token that records nothing reads as an empty page.
//!
//! Encrypted transfer notes come back as stored (ciphertext and key indices); nothing here
//! decrypts them.
//!
//! The read needs a network at protocol version 14 or later, see
//! [`TOKEN_HISTORY_INITIAL_PROTOCOL_VERSION`].

use std::collections::BTreeMap;
use std::sync::Arc;

use dash_sdk::dapi_grpc::platform::v0::get_documents_request::get_documents_request_v0::Start;
use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
use dash_sdk::platform::documents::page::DocumentsPage;
use dash_sdk::platform::{DocumentQuery, FetchMany};
use dash_sdk::Sdk;
use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionTypeWithResolvedRecipient;
use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_recipient::TokenDistributionResolvedRecipient;
use dpp::data_contracts::SystemDataContract;
use dpp::document::{Document, DocumentV0Getters};
use dpp::platform_value::btreemap_extensions::BTreeValueMapHelper;
use dpp::platform_value::{Error as ValueError, Value};
use dpp::prelude::{BlockHeight, DataContract, Identifier, TimestampMillis};
use dpp::serialization::PlatformDeserializableUntrusted;
use dpp::tokens::token_event::TokenEvent;
use dpp::tokens::token_pricing_schedule::TokenPricingSchedule;
use dpp::version::ProtocolVersion;

use crate::error::PlatformWalletError;

const TOKEN_ID: &str = "tokenId";
const CREATED_AT: &str = "$createdAt";

/// The first protocol version whose query lowering serves this read. The read is an equality
/// on `tokenId` ordered by `$createdAt` descending with a `startAfter` cursor; the lowering
/// before 14 walks the first page in the index's ascending order and the pages after it
/// descending from the cursor, so a walk would end without the newer events. rs-sdk's
/// identity withdrawals listing has the same floor for the same reason.
pub const TOKEN_HISTORY_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 14;

/// A kind of token event the token history contract indexes by date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenHistoryKind {
    Mint,
    Burn,
    Transfer,
    Claim,
    /// A change of the token's direct purchase price.
    DirectPricing,
    DirectPurchase,
}

impl TokenHistoryKind {
    /// Every kind, in a fixed order.
    pub const ALL: [Self; 6] = [
        Self::Mint,
        Self::Burn,
        Self::Transfer,
        Self::Claim,
        Self::DirectPricing,
        Self::DirectPurchase,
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
        }
    }
}

/// One recorded token event.
#[derive(Debug, Clone, PartialEq)]
pub struct TokenHistoryEntry {
    /// The history document's id.
    pub document_id: Identifier,
    /// The identity whose state transition caused the event (the document's owner): the
    /// minter, the sender of a transfer, the claimant, the purchaser.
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
/// - [`PlatformWalletError::TokenError`] when the network runs a protocol version below
///   [`TOKEN_HISTORY_INITIAL_PROTOCOL_VERSION`] (nothing is read), when neither the SDK's
///   context provider nor the network has the token history contract, and when a document of
///   the page does not decode: the whole page is refused then, with no entries and no next
///   page.
/// - [`PlatformWalletError::TokenOperationFailed`] holding the SDK's error when a request or
///   its proof fails.
pub async fn token_history_by_date(
    sdk: &Sdk,
    token_id: Identifier,
    kind: TokenHistoryKind,
    page: DocumentsPage,
) -> Result<TokenHistoryPage, PlatformWalletError> {
    require_history_protocol_version(sdk).await?;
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
    let documents = Document::fetch_many(sdk, by_date_query(contract, token_id, kind, page)?)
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

/// Fails unless the network runs [`TOKEN_HISTORY_INITIAL_PROTOCOL_VERSION`] or later.
///
/// An unpinned SDK starts below it and only learns a newer version from a verified response,
/// so an SDK still below it first learns the network's version.
async fn require_history_protocol_version(sdk: &Sdk) -> Result<(), PlatformWalletError> {
    if sdk.protocol_version_number() >= TOKEN_HISTORY_INITIAL_PROTOCOL_VERSION {
        return Ok(());
    }
    let version = sdk.refresh_protocol_version().await.map_err(read_failed)?;
    if version < TOKEN_HISTORY_INITIAL_PROTOCOL_VERSION {
        return Err(PlatformWalletError::TokenError(format!(
            "reading a token's history by date needs protocol version \
             {TOKEN_HISTORY_INITIAL_PROTOCOL_VERSION} or later; the network runs protocol \
             version {version}"
        )));
    }
    Ok(())
}

/// The query for one page of the `kind` documents of `token_id`, served by the type's `byDate`
/// index (`tokenId`, `$createdAt`).
fn by_date_query(
    contract: Arc<DataContract>,
    token_id: Identifier,
    kind: TokenHistoryKind,
    page: DocumentsPage,
) -> Result<DocumentQuery, PlatformWalletError> {
    let mut query = DocumentQuery::new(contract, kind.document_type_name())
        .map_err(|error| read_failed(error.into()))?
        .with_where(WhereClause {
            field: TOKEN_ID.to_string(),
            operator: WhereOperator::Equal,
            value: Value::Identifier(token_id.to_buffer()),
        })
        // The order clause pins the index: `tokenId` alone is the first property of every
        // index of the type.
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
    };
    Ok(event)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dash_sdk::error::ContextProviderError;
    use dash_sdk::platform::ContextProvider;
    use dash_sdk::query_types::Documents;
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
        ]
    }

    #[test]
    fn should_read_every_dated_event_back_from_the_document_drive_writes_for_it() {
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
    fn should_query_each_kind_by_its_date_index_newest_first() {
        let contract = history_contract();
        for kind in TokenHistoryKind::ALL {
            let document_type = contract
                .document_type_for_name(kind.document_type_name())
                .expect("the kind is a document type of the contract");
            let by_date = document_type
                .indexes()
                .get("byDate")
                .expect("the kind has a byDate index");
            let indexed: Vec<&str> = by_date
                .properties
                .iter()
                .map(|property| property.name.as_str())
                .collect();
            assert_eq!(indexed, [TOKEN_ID, CREATED_AT], "{kind:?}");

            let page = DocumentsPage {
                limit: Some(10),
                start_after: Some(id(0x55)),
            };
            let query = by_date_query(Arc::clone(&contract), token_id(), kind, page)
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

    /// Has `sdk` answer the read of `page` of the `kind` documents of `token_id()` with
    /// `documents`.
    async fn expect_page(
        sdk: &mut Sdk,
        kind: TokenHistoryKind,
        page: DocumentsPage,
        documents: &[Document],
    ) {
        let query =
            by_date_query(history_contract(), token_id(), kind, page).expect("builds the query");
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
        let page = DocumentsPage {
            limit: Some(2),
            start_after: None,
        };
        let mut sdk = mock_sdk(vec![history_contract()]);
        expect_page(&mut sdk, kind, page, documents).await;
        (sdk, page)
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
            matches!(&error, PlatformWalletError::TokenError(message)
                if message.contains("needs protocol version 14")
                    && message.contains("runs protocol version 13")),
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
