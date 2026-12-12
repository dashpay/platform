//! Read-only token event history from the token history system contract (newest first, proved).

use crate::error::PlatformWalletError;
use dash_sdk::dapi_grpc::platform::v0::get_documents_request::get_documents_request_v0::Start;
use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
use dash_sdk::platform::documents::page::DocumentsPage;
use dash_sdk::platform::query::ProtocolRequirement;
use dash_sdk::platform::{DocumentQuery, FetchMany};
use dash_sdk::Sdk;
use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionTypeWithResolvedRecipient as DistRecipient;
use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_recipient::TokenDistributionResolvedRecipient as ResolvedRecipient;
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
use std::collections::BTreeMap;
use std::sync::Arc;

const TOKEN_ID: &str = "tokenId";
const OWNER_ID: &str = "$ownerId";
const CREATED_AT: &str = "$createdAt";
const ACTION: &str = "action";
const CHANGE_ITEM_TYPE: &str = "changeItemType";

/// Minimum protocol version supporting descending `$createdAt` cursors.
pub const TOKEN_HISTORY_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 14;

/// Kind of token event recorded by the token history contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenHistoryKind {
    Mint,
    Burn,
    Transfer,
    Claim,
    DirectPricing,
    DirectPurchase,
    Freeze,
    Unfreeze,
    DestroyFrozenFunds,
    EmergencyAction,
    ConfigUpdate,
}

/// Role an identity plays in [`token_history_by_identity`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenHistoryRole {
    Actor,
    Subject,
}

impl TokenHistoryKind {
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
    pub fn is_indexed_by_date(self) -> bool {
        matches!(
            self,
            Self::Mint
                | Self::Burn
                | Self::Transfer
                | Self::Claim
                | Self::DirectPricing
                | Self::DirectPurchase
        )
    }
    pub fn is_indexed_by_identity(self, role: TokenHistoryRole) -> bool {
        self.identity_property(role).is_some()
    }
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
            (Self::Mint | Self::Claim, TokenHistoryRole::Subject) => Some("recipientId"),
            (Self::Burn, TokenHistoryRole::Subject) => Some("burnFromId"),
            (Self::Transfer, TokenHistoryRole::Subject) => Some("toIdentityId"),
            (
                Self::Freeze | Self::Unfreeze | Self::DestroyFrozenFunds,
                TokenHistoryRole::Subject,
            ) => Some("frozenIdentityId"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TokenHistoryEntry {
    pub document_id: Identifier,
    pub actor_id: Identifier,
    pub created_at_ms: TimestampMillis,
    pub block_height: BlockHeight,
    pub event: TokenEvent,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TokenHistoryPage {
    pub entries: Vec<TokenHistoryEntry>,
    pub next: Option<DocumentsPage>,
}

/// Read one proved page of `kind` events for `token_id` by date, newest first.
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

/// Read one proved page of `kind` events for `token_id` matching `identity_id` in `role`.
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
    let sel = Some((property, Value::Identifier(identity_id.to_buffer())));
    read_history_page(sdk, token_id, kind, sel, page).await
}

/// Read one proved page of pause/resume emergency actions for `token_id`.
pub async fn token_emergency_action_history(
    sdk: &Sdk,
    token_id: Identifier,
    action: TokenEmergencyAction,
    page: DocumentsPage,
) -> Result<TokenHistoryPage, PlatformWalletError> {
    let sel = Some((ACTION, Value::U8(action as u8)));
    read_history_page(sdk, token_id, TokenHistoryKind::EmergencyAction, sel, page).await
}

/// Read one proved page of configuration updates for one `change_item_type` of `token_id`.
pub async fn token_config_update_history(
    sdk: &Sdk,
    token_id: Identifier,
    change_item_type: u8,
    page: DocumentsPage,
) -> Result<TokenHistoryPage, PlatformWalletError> {
    let sel = Some((CHANGE_ITEM_TYPE, Value::U8(change_item_type)));
    read_history_page(sdk, token_id, TokenHistoryKind::ConfigUpdate, sel, page).await
}
type Selection = (&'static str, Value);
async fn read_history_page(
    sdk: &Sdk,
    token_id: Identifier,
    kind: TokenHistoryKind,
    selection: Option<Selection>,
    page: DocumentsPage,
) -> Result<TokenHistoryPage, PlatformWalletError> {
    let req = ProtocolRequirement {
        protocol_version: TOKEN_HISTORY_INITIAL_PROTOCOL_VERSION,
        method: "get_documents",
        feature: Some("token history listings, newest first"),
    };
    sdk.ensure_protocol_requirement(req)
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
        .map(|doc| entry_from_document(kind, &doc))
        .collect::<Result<_, _>>()?;
    Ok(TokenHistoryPage { entries, next })
}
fn read_failed(error: dash_sdk::Error) -> PlatformWalletError {
    PlatformWalletError::token_operation_failed("history read", error)
}
fn history_query(
    contract: Arc<DataContract>,
    token_id: Identifier,
    kind: TokenHistoryKind,
    selection: Option<Selection>,
    page: DocumentsPage,
) -> Result<DocumentQuery, PlatformWalletError> {
    let eq = |field: &str, value| WhereClause {
        field: field.to_string(),
        operator: WhereOperator::Equal,
        value,
    };
    let mut query = DocumentQuery::new(contract, kind.document_type_name())
        .map_err(|e| read_failed(e.into()))?
        .with_where(eq(TOKEN_ID, Value::Identifier(token_id.to_buffer())));
    if let Some((property, value)) = selection {
        query = query.with_where(eq(property, value));
    }
    let mut query = query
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
fn entry_from_document(
    kind: TokenHistoryKind,
    doc: &Document,
) -> Result<TokenHistoryEntry, PlatformWalletError> {
    let malformed = |what: String| {
        PlatformWalletError::TokenError(format!(
            "malformed {} history document {}: {what}",
            kind.document_type_name(),
            doc.id()
        ))
    };
    Ok(TokenHistoryEntry {
        document_id: doc.id(),
        actor_id: doc.owner_id(),
        created_at_ms: doc
            .created_at()
            .ok_or_else(|| malformed("no $createdAt".into()))?,
        block_height: doc
            .created_at_block_height()
            .ok_or_else(|| malformed("no $createdAtBlockHeight".into()))?,
        event: kind
            .event_from_properties(doc.properties())
            .map_err(malformed)?,
    })
}
fn encrypted_note(
    props: &BTreeMap<String, Value>,
    bytes_key: &str,
    k1: &str,
    k2: &str,
) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
    let err = |e: ValueError| e.to_string();
    props
        .get_optional_bytes(bytes_key)
        .map_err(err)?
        .map(|n| {
            Ok((
                props.get_integer(k1).map_err(err)?,
                props.get_integer(k2).map_err(err)?,
                n,
            ))
        })
        .transpose()
}

impl TokenHistoryKind {
    fn event_from_properties(self, p: &BTreeMap<String, Value>) -> Result<TokenEvent, String> {
        let err = |e: ValueError| e.to_string();
        let note = |k: &str| p.get_optional_string(k).map_err(err);
        let id = |k: &str| p.get_identifier(k).map_err(err);
        let u64v = |k: &str| p.get_integer::<u64>(k).map_err(err);
        Ok(match self {
            Self::Mint => TokenEvent::Mint(u64v("amount")?, id("recipientId")?, note("note")?),
            Self::Burn => TokenEvent::Burn(u64v("amount")?, id("burnFromId")?, note("note")?),
            Self::Transfer => TokenEvent::Transfer(
                id("toIdentityId")?,
                note("publicNote")?,
                encrypted_note(
                    p,
                    "encryptedSharedNote",
                    "senderKeyIndex",
                    "recipientKeyIndex",
                )?,
                encrypted_note(
                    p,
                    "encryptedPersonalNote",
                    "rootEncryptionKeyIndex",
                    "derivationEncryptionKeyIndex",
                )?,
                u64v("amount")?,
            ),
            Self::Claim => {
                let rid = id("recipientId")?;
                let rt: u8 = p.get_integer("recipientType").map_err(err)?;
                let dt: u8 = p.get_integer("distributionType").map_err(err)?;
                let recipient = match (rt, dt) {
                    (1, 0) => DistRecipient::PreProgrammed(rid),
                    (0, 1) => {
                        DistRecipient::Perpetual(ResolvedRecipient::ContractOwnerIdentity(rid))
                    }
                    (1, 1) => DistRecipient::Perpetual(ResolvedRecipient::Identity(rid)),
                    (2, 1) => DistRecipient::Perpetual(ResolvedRecipient::Evonode(rid)),
                    (1, 2) => DistRecipient::OncePerIdentity(rid),
                    _ => {
                        return Err(format!(
                            "unknown recipientType {rt} with distributionType {dt}"
                        ))
                    }
                };
                TokenEvent::Claim(recipient, u64v("amount")?, note("note")?)
            }
            Self::DirectPricing => TokenEvent::ChangePriceForDirectPurchase(
                p.get_optional_bytes("priceSchedule")
                    .map_err(err)?
                    .map(|b| TokenPricingSchedule::deserialize_from_bytes_untrusted(&b))
                    .transpose()
                    .map_err(|e| format!("priceSchedule does not decode: {e}"))?,
                note("note")?,
            ),
            Self::DirectPurchase => {
                TokenEvent::DirectPurchase(u64v("tokenAmount")?, u64v("purchaseCost")?)
            }
            Self::Freeze => TokenEvent::Freeze(id("frozenIdentityId")?, note("note")?),
            Self::Unfreeze => TokenEvent::Unfreeze(id("frozenIdentityId")?, note("note")?),
            Self::DestroyFrozenFunds => TokenEvent::DestroyFrozenFunds(
                id("frozenIdentityId")?,
                u64v("destroyedAmount")?,
                note("note")?,
            ),
            Self::EmergencyAction => {
                let action = match p.get_integer::<u8>(ACTION).map_err(err)? {
                    0 => TokenEmergencyAction::Pause,
                    1 => TokenEmergencyAction::Resume,
                    other => return Err(format!("unknown action {other}")),
                };
                TokenEvent::EmergencyAction(action, note("note")?)
            }
            Self::ConfigUpdate => {
                let item = p
                    .get_optional_bytes("changeItem")
                    .map_err(err)?
                    .ok_or_else(|| "no changeItem".to_string())?;
                let decoded = TokenConfigurationChangeItem::deserialize_from_bytes_untrusted(&item)
                    .map_err(|e| format!("changeItem does not decode: {e}"))?;
                TokenEvent::ConfigUpdate(decoded, note("note")?)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::doubles::StaticContractProvider;
    use dash_sdk::drive::query::DriveDocumentQuery;
    use dash_sdk::query_types::Documents;
    use dash_sdk::{Error as SdkError, SdkBuilder};
    use dpp::block::block_info::BlockInfo;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
    use dpp::document::DocumentV0Setters;
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::version::PlatformVersion;
    use std::collections::BTreeSet;
    use DistRecipient as D;
    use ResolvedRecipient as R;
    use TokenConfigurationChangeItem as Cfg;
    use TokenEmergencyAction as Em;
    use TokenEvent as E;
    use TokenHistoryKind as K;
    use TokenHistoryRole as Role;
    use TokenPricingSchedule as Price;

    const BLOCK_TIME_MS: u64 = 1_700_000_000_000;
    const BLOCK_HEIGHT: u64 = 4_200;
    fn id(b: u8) -> Identifier {
        Identifier::from([b; 32])
    }
    fn tid() -> Identifier {
        id(0x70)
    }
    fn actor() -> Identifier {
        id(0x0A)
    }
    fn max_supply() -> Cfg {
        Cfg::MaxSupply(Some(1_000))
    }
    fn id_val(i: Identifier) -> Value {
        Value::Identifier(i.to_buffer())
    }
    fn contract() -> Arc<DataContract> {
        let pv = PlatformVersion::latest();
        Arc::new(load_system_data_contract(SystemDataContract::TokenHistory, pv).unwrap())
    }
    fn doc(event: TokenEvent, nonce: u64) -> Document {
        let bi = BlockInfo {
            time_ms: BLOCK_TIME_MS + nonce,
            height: BLOCK_HEIGHT + nonce,
            ..Default::default()
        };
        let pv = PlatformVersion::latest();
        event
            .build_historical_document_owned(tid(), actor(), nonce, &bi, pv)
            .unwrap()
    }
    fn sdk_at(v: &'static PlatformVersion, contracts: Vec<Arc<DataContract>>) -> Sdk {
        let provider = StaticContractProvider::new().with_contracts(contracts);
        SdkBuilder::new_mock()
            .with_version(v)
            .with_context_provider(provider)
            .build()
            .unwrap()
    }
    async fn expect_page(
        sdk: &mut Sdk,
        k: K,
        sel: Option<Selection>,
        p: DocumentsPage,
        docs: &[Document],
    ) {
        let q = history_query(contract(), tid(), k, sel, p).unwrap();
        let ans: Documents = docs.iter().map(|d| (d.id(), Some(d.clone()))).collect();
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(q, Some(ans))
            .await
            .unwrap();
    }
    async fn sdk_with(k: K, sel: Option<Selection>, docs: &[Document]) -> (Sdk, DocumentsPage) {
        let page = DocumentsPage {
            limit: Some(2),
            start_after: None,
        };
        let mut sdk = sdk_at(PlatformVersion::latest(), vec![contract()]);
        expect_page(&mut sdk, k, sel, page, docs).await;
        (sdk, page)
    }
    fn assert_bad(kind: K, event: TokenEvent, field: &str, val: Option<Value>, needles: &[&str]) {
        let mut d = doc(event, 0);
        let mut props = d.properties().clone();
        match val {
            Some(v) => {
                props.insert(field.into(), v);
            }
            None => {
                props.remove(field);
            }
        }
        d.set_properties(props);
        let PlatformWalletError::TokenError(msg) = entry_from_document(kind, &d).unwrap_err()
        else {
            panic!()
        };
        for n in needles {
            assert!(msg.contains(n), "expected {n:?} in {msg:?}");
        }
    }
    fn assert_tok_err(res: Result<TokenHistoryPage, PlatformWalletError>, needle: &str) {
        let PlatformWalletError::TokenError(msg) = res.unwrap_err() else {
            panic!()
        };
        assert!(msg.contains(needle), "expected {needle:?} in {msg:?}");
    }

    #[test]
    fn should_round_trip_every_event_shape_and_refuse_malformed_documents() {
        let n = || Some("a note".to_string());
        let sh = Some((1, 2, vec![0xAA; 32]));
        let pe = Some((3, 4, vec![0xBB; 48]));
        let tiers = Price::SetPrices(BTreeMap::from([(1, 30), (100, 20)]));
        let cp = E::ChangePriceForDirectPurchase;
        let per = |r| E::Claim(D::Perpetual(r), 5, None);
        let cases: Vec<(K, TokenEvent)> = vec![
            (K::Mint, E::Mint(100, id(1), n())),
            (K::Mint, E::Mint(u64::MAX, id(1), None)),
            (K::Burn, E::Burn(7, id(2), n())),
            (K::Transfer, E::Transfer(id(3), None, None, None, 9)),
            (K::Transfer, E::Transfer(id(3), n(), sh.clone(), pe, 9)),
            (K::Claim, E::Claim(D::PreProgrammed(id(4)), 5, n())),
            (K::Claim, per(R::ContractOwnerIdentity(id(4)))),
            (K::Claim, per(R::Identity(id(4)))),
            (K::Claim, per(R::Evonode(id(4)))),
            (K::Claim, E::Claim(D::OncePerIdentity(id(4)), 5, None)),
            (K::DirectPricing, cp(Some(Price::SinglePrice(25)), n())),
            (K::DirectPricing, cp(Some(tiers), None)),
            (K::DirectPricing, cp(None, None)),
            (K::DirectPurchase, E::DirectPurchase(3, 75)),
            (K::Freeze, E::Freeze(id(5), n())),
            (K::Freeze, E::Freeze(id(5), None)),
            (K::Unfreeze, E::Unfreeze(id(5), n())),
            (K::DestroyFrozenFunds, E::DestroyFrozenFunds(id(5), 11, n())),
            (K::EmergencyAction, E::EmergencyAction(Em::Pause, n())),
            (K::EmergencyAction, E::EmergencyAction(Em::Resume, None)),
            (K::ConfigUpdate, E::ConfigUpdate(max_supply(), n())),
            (
                K::ConfigUpdate,
                E::ConfigUpdate(Cfg::NewTokensDestinationIdentity(Some(id(6))), None),
            ),
        ];
        for kind in K::ALL {
            assert!(cases.iter().any(|(c, _)| *c == kind));
        }
        for (i, (kind, event)) in cases.into_iter().enumerate() {
            let nonce = i as u64;
            let dt = event.associated_document_type_name();
            assert_eq!(kind.document_type_name(), dt);
            let d = doc(event.clone(), nonce);
            let exp = TokenHistoryEntry {
                document_id: d.id(),
                actor_id: actor(),
                created_at_ms: BLOCK_TIME_MS + nonce,
                block_height: BLOCK_HEIGHT + nonce,
                event,
            };
            assert_eq!(entry_from_document(kind, &d).unwrap(), exp);
        }
        let u8v = |b| Some(Value::U8(b));
        let m_err = &["malformed mint history document", "recipientId"];
        assert_bad(
            K::Mint,
            E::Mint(100, id(1), None),
            "recipientId",
            None,
            m_err,
        );
        let tr = E::Transfer(id(3), None, sh, None, 9);
        assert_bad(
            K::Transfer,
            tr,
            "recipientKeyIndex",
            None,
            &["recipientKeyIndex"],
        );
        let cl = E::Claim(D::PreProgrammed(id(4)), 5, None);
        assert_bad(
            K::Claim,
            cl,
            "distributionType",
            u8v(9),
            &["distributionType 9"],
        );
        let em = E::EmergencyAction(Em::Pause, None);
        assert_bad(
            K::EmergencyAction,
            em,
            ACTION,
            u8v(7),
            &["unknown action 7"],
        );
        let cu = E::ConfigUpdate(max_supply(), None);
        let raw = Some(Value::Bytes(vec![0xFF; 3]));
        assert_bad(
            K::ConfigUpdate,
            cu,
            "changeItem",
            raw,
            &["changeItem does not decode"],
        );
    }

    #[test]
    fn should_match_contract_indexes_and_lower_every_read_through_drive() {
        let c = contract();
        let pv = PlatformVersion::latest();
        let mut reads: Vec<(K, Option<Selection>)> = Vec::new();
        for kind in K::ALL {
            let dt = c.document_type_for_name(kind.document_type_name()).unwrap();
            let has_date = dt.indexes().values().any(|i| {
                i.properties
                    .iter()
                    .map(|p| p.name.as_str())
                    .eq([TOKEN_ID, CREATED_AT])
            });
            assert_eq!(kind.is_indexed_by_date(), has_date, "{kind:?}");
            let indexed: BTreeSet<_> = dt
                .indexes()
                .values()
                .filter_map(|i| match i.properties.as_slice() {
                    [t, s, d] if t.name == TOKEN_ID && d.name == CREATED_AT => Some(s.name.clone()),
                    _ => None,
                })
                .collect();
            let extra = match kind {
                K::EmergencyAction => Some(ACTION),
                K::ConfigUpdate => Some(CHANGE_ITEM_TYPE),
                K::DirectPurchase => Some("tokenAmount"),
                _ => None,
            };
            let id_props: Vec<_> = [Role::Actor, Role::Subject]
                .into_iter()
                .filter_map(|r| kind.identity_property(r))
                .collect();
            let offered: BTreeSet<_> = id_props
                .iter()
                .copied()
                .chain(extra)
                .map(str::to_string)
                .collect();
            assert_eq!(indexed, offered, "{kind:?}");
            if kind.is_indexed_by_date() {
                reads.push((kind, None));
            }
            for p in id_props {
                reads.push((kind, Some((p, id_val(id(5))))));
            }
        }
        for a in [Em::Pause, Em::Resume] {
            reads.push((K::EmergencyAction, Some((ACTION, Value::U8(a as u8)))));
        }
        let cfg_t = Value::U8(max_supply().u8_item_index());
        reads.push((K::ConfigUpdate, Some((CHANGE_ITEM_TYPE, cfg_t))));
        assert_eq!(reads.len(), 23);
        for (kind, sel) in reads {
            let exp: Vec<_> = [TOKEN_ID]
                .into_iter()
                .chain(sel.as_ref().map(|(p, _)| *p))
                .chain([CREATED_AT])
                .collect();
            let page = DocumentsPage {
                limit: Some(10),
                start_after: Some(id(0x55)),
            };
            let mut q = history_query(Arc::clone(&c), tid(), kind, sel, page).unwrap();
            assert_eq!(
                (q.document_type_name.as_str(), q.limit),
                (kind.document_type_name(), 10)
            );
            assert_eq!(
                q.order_by_clauses,
                [OrderClause {
                    field: CREATED_AT.into(),
                    ascending: false
                }]
            );
            assert_eq!(
                q.start,
                Some(Start::StartAfter(id(0x55).to_buffer().to_vec()))
            );
            q.start = None;
            let dq = DriveDocumentQuery::try_from(&q).unwrap();
            let got: Vec<_> = dq
                .find_best_index(pv)
                .unwrap()
                .properties
                .iter()
                .map(|p| p.name.as_str())
                .collect();
            assert_eq!(got, exp, "{kind:?}");
            dq.construct_path_query(None, pv).unwrap();
        }
    }
    async fn by_date(
        sdk: &Sdk,
        k: K,
        p: DocumentsPage,
    ) -> Result<TokenHistoryPage, PlatformWalletError> {
        token_history_by_date(sdk, tid(), k, p).await
    }
    async fn by_id(
        sdk: &Sdk,
        k: K,
        r: Role,
        who: Identifier,
        p: DocumentsPage,
    ) -> Result<TokenHistoryPage, PlatformWalletError> {
        token_history_by_identity(sdk, tid(), k, r, who, p).await
    }

    #[tokio::test]
    async fn should_paginate_read_variants_and_reject_invalid_queries() {
        let check2 = |r1: TokenHistoryPage, r2: TokenHistoryPage, p2, exp: [Identifier; 3]| {
            assert_eq!((r1.next, r2.next), (Some(p2), None));
            let ids: Vec<_> = r1
                .entries
                .iter()
                .chain(&r2.entries)
                .map(|e| e.document_id)
                .collect();
            assert_eq!(ids, exp);
        };
        let page2 = |after: Identifier| DocumentsPage {
            limit: Some(2),
            start_after: Some(after),
        };
        let frozen = id(5);
        let subj = || Some(("frozenIdentityId", id_val(frozen)));
        let [f3, f2, f1] = [3, 2, 1].map(|n| doc(E::Freeze(frozen, Some(format!("f{n}"))), n));
        let (mut sdk, p1) = sdk_with(K::Freeze, subj(), &[f3.clone(), f2.clone()]).await;
        let p2 = page2(f2.id());
        expect_page(&mut sdk, K::Freeze, subj(), p2, std::slice::from_ref(&f1)).await;
        let r1 = by_id(&sdk, K::Freeze, Role::Subject, frozen, p1)
            .await
            .unwrap();
        let r2 = by_id(&sdk, K::Freeze, Role::Subject, frozen, p2)
            .await
            .unwrap();
        check2(r1, r2, p2, [f3.id(), f2.id(), f1.id()]);
        let [m3, m2, m1] = [3, 2, 1].map(|n| doc(E::Mint(n, id(1), None), n));
        let (mut sdk, p1) = sdk_with(K::Mint, None, &[m3.clone(), m2.clone()]).await;
        let p2 = page2(m2.id());
        expect_page(&mut sdk, K::Mint, None, p2, std::slice::from_ref(&m1)).await;
        let r1 = by_date(&sdk, K::Mint, p1).await.unwrap();
        let r2 = by_date(&sdk, K::Mint, r1.next.unwrap()).await.unwrap();
        check2(r1, r2, p2, [m3.id(), m2.id(), m1.id()]);
        let burn = doc(E::Burn(7, id(2), None), 1);
        let b_sel = Some((OWNER_ID, id_val(actor())));
        let (sdk, p) = sdk_with(K::Burn, b_sel, std::slice::from_ref(&burn)).await;
        let res = by_id(&sdk, K::Burn, Role::Actor, actor(), p).await.unwrap();
        assert_eq!(
            (res.entries.len(), res.entries[0].actor_id, res.next),
            (1, actor(), None)
        );
        let pause = E::EmergencyAction(Em::Pause, None);
        let p_sel = Some((ACTION, Value::U8(0)));
        let (sdk, p) = sdk_with(K::EmergencyAction, p_sel, &[doc(pause.clone(), 1)]).await;
        let got = token_emergency_action_history(&sdk, tid(), Em::Pause, p)
            .await
            .unwrap();
        assert_eq!(got.entries[0].event, pause);
        let upd = E::ConfigUpdate(max_supply(), None);
        let c_sel = Some((CHANGE_ITEM_TYPE, Value::U8(4)));
        let (sdk, p) = sdk_with(K::ConfigUpdate, c_sel, &[doc(upd.clone(), 1)]).await;
        let idx = max_supply().u8_item_index();
        let got = token_config_update_history(&sdk, tid(), idx, p)
            .await
            .unwrap();
        assert_eq!(got.entries[0].event, upd);
        let (sdk, p) = sdk_with(K::Burn, None, &[burn]).await;
        let partial = by_date(&sdk, K::Burn, p).await.unwrap();
        assert_eq!((partial.entries.len(), partial.next), (1, None));
        let (sdk, p) = sdk_with(K::Transfer, None, &[]).await;
        let empty = by_date(&sdk, K::Transfer, p).await.unwrap();
        assert_eq!(
            empty,
            TokenHistoryPage {
                entries: vec![],
                next: None
            }
        );
        let def = DocumentsPage::default();
        let sdk = sdk_at(PlatformVersion::latest(), vec![contract()]);
        assert_tok_err(
            by_date(&sdk, K::Freeze, def).await,
            "freeze events by date alone",
        );
        assert_tok_err(
            by_id(&sdk, K::Claim, Role::Actor, actor(), def).await,
            "claim events by the identity that caused them",
        );
        let old_pv = PlatformVersion::get(TOKEN_HISTORY_INITIAL_PROTOCOL_VERSION - 1).unwrap();
        let old_sdk = sdk_at(old_pv, vec![contract()]);
        let e3 = by_date(&old_sdk, K::Mint, def).await.unwrap_err();
        assert!(matches!(
            &e3,
            PlatformWalletError::TokenOperationFailed {
                source: SdkError::ProtocolVersionNotActive {
                    required: TOKEN_HISTORY_INITIAL_PROTOCOL_VERSION,
                    ..
                },
                ..
            }
        ));
        let mut empty_sdk = sdk_at(PlatformVersion::latest(), vec![]);
        let cid = SystemDataContract::TokenHistory.id();
        empty_sdk
            .mock()
            .expect_fetch::<DataContract, _>(cid, None)
            .await
            .unwrap();
        assert_tok_err(
            by_date(&empty_sdk, K::Mint, def).await,
            "no token history contract",
        );
    }
}
