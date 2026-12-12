//! DPNS username marketplace: search, sell, delist, purchase, transfer,
//! per-name trade history, and local name-state reconciliation.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use dash_sdk::dapi_grpc::platform::v0::get_documents_request::get_documents_request_v0::Start;
use dash_sdk::drive::query::{OrderClause, SelectProjection, WhereClause, WhereOperator};
use dash_sdk::platform::dpns_usernames::{convert_to_homograph_safe_chars, is_contested_username};
use dash_sdk::platform::{DocumentQuery, FetchMany};
use dpp::data_contracts::SystemDataContract;
use dpp::document::property_names::PRICE;
use dpp::document::{Document, DocumentV0Getters};
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::platform_value::btreemap_extensions::BTreeValueMapHelper;
use dpp::platform_value::Value;
use dpp::prelude::{DataContract, Identifier};

use crate::broadcaster::SpvBroadcaster;
use crate::changeset::{
    DpnsNameSaleStatus, DpnsNameStateChangeSet, DpnsNameStateEntry, PersistenceError,
};
use crate::error::PlatformWalletError;
use crate::util::now_ms;
use crate::wallet::identity::types::key_storage::DpnsNameInfo;
use crate::wallet::persister::WalletPersister;

use super::contact_requests::GatedSigner;
use super::*;

mod give_up;

pub(crate) use give_up::DpnsOperationGate;
pub use give_up::{
    give_up_clears_main_dpns_name, DpnsNameGiveUpChoices, DpnsNameGiveUpMethod,
    DpnsNameGiveUpOutcome, DpnsNameGivenUp,
};

const DPNS_DOCUMENT_TYPE: &str = "domain";
const DPNS_PARENT_DOMAIN: &str = "dash";

const HISTORY_TYPE_TRANSFER: &str = "transfer";
const HISTORY_TYPE_PURCHASE: &str = "purchase";
const HISTORY_TYPE_PRICE_UPDATE: &str = "priceUpdate";

/// Conservative fee reserve (credits) required on top of the purchase price
/// during pre-flight; Platform deducts principal first, then meters fees.
pub const DOCUMENT_TRANSITION_FEE_RESERVE_CREDITS: Credits = 100_000_000;

const DEFAULT_SEARCH_LIMIT: u32 = 25;
const SYNC_QUERY_LIMIT: u32 = 100;
const SYNC_DEPARTURE_LIMIT: usize = 25;
const HISTORY_QUERY_LIMIT: u32 = 100;

/// DPNS `domain` document state preserving document id and `$price`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DpnsDomainState {
    pub document_id: Identifier,
    pub label: String,
    pub normalized_label: String,
    pub normalized_parent_domain_name: String,
    pub owner_id: Identifier,
    pub records_identity_id: Option<Identifier>,
    pub price: Option<Credits>,
    pub created_at_ms: Option<u64>,
    pub updated_at_ms: Option<u64>,
    pub transferred_at_ms: Option<u64>,
}

impl DpnsDomainState {
    fn from_document(doc: &Document) -> Result<Self, PlatformWalletError> {
        let properties = doc.properties();
        let text = |key: &str| -> Result<String, PlatformWalletError> {
            properties
                .get(key)
                .and_then(|v| v.as_text())
                .map(str::to_string)
                .ok_or_else(|| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "DPNS domain document {} is missing required text field {key:?}",
                        doc.id()
                    ))
                })
        };
        let price = properties
            .get_optional_integer::<Credits>(PRICE)
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "DPNS domain document {} carries a malformed $price: {e}",
                    doc.id()
                ))
            })?;
        let records_identity_id = if let Some(Value::Map(records)) = properties.get("records") {
            records
                .iter()
                .find(|(k, _)| k.as_text() == Some("identity"))
                .and_then(|(_, v)| v.to_identifier().ok())
        } else {
            None
        };
        Ok(Self {
            document_id: doc.id(),
            label: text("label")?,
            normalized_label: text("normalizedLabel")?,
            normalized_parent_domain_name: text("normalizedParentDomainName")?,
            owner_id: doc.owner_id(),
            records_identity_id,
            price,
            created_at_ms: doc.created_at(),
            updated_at_ms: doc.updated_at(),
            transferred_at_ms: doc.transferred_at(),
        })
    }

    fn to_entry(
        &self,
        wallet_identity_id: Identifier,
        status: DpnsNameSaleStatus,
        now_ms: u64,
    ) -> DpnsNameStateEntry {
        DpnsNameStateEntry {
            document_id: self.document_id,
            wallet_identity_id,
            label: self.label.clone(),
            normalized_label: self.normalized_label.clone(),
            normalized_parent_domain_name: self.normalized_parent_domain_name.clone(),
            price: self.price,
            status,
            created_at_ms: self.created_at_ms,
            updated_at_ms: self.updated_at_ms,
            transferred_at_ms: self.transferred_at_ms,
            last_synced_at_ms: now_ms,
        }
    }
}

/// One event in a name's trade timeline from Document History + `$createdAt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DpnsNameHistoryEvent {
    pub kind: DpnsNameHistoryEventKind,
    pub at_ms: u64,
    pub block_height: Option<u64>,
}

/// Trade-timeline event variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DpnsNameHistoryEventKind {
    Registered,
    PriceSet {
        price: Credits,
    },
    Purchased {
        price: Credits,
        seller: Identifier,
        buyer: Identifier,
    },
    Transferred {
        from: Identifier,
        to: Identifier,
    },
}

/// One name that left a wallet identity during [`IdentityWallet::sync_dpns_marketplace`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepartedDpnsName {
    pub identity_id: Identifier,
    pub label: String,
    pub document_id: Option<Identifier>,
    pub status: Option<DpnsNameSaleStatus>,
}

/// A listed-price change observed between sync passes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DpnsPriceChange {
    pub document_id: Identifier,
    pub label: String,
    pub previous: Option<Credits>,
    pub current: Option<Credits>,
}

/// A queued departure whose resolution failed terminally (label preserved for later retry).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedDpnsDeparture {
    pub identity_id: Identifier,
    pub label: String,
    pub error: String,
}

/// Summary of one [`IdentityWallet::sync_dpns_marketplace`] pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DpnsMarketplaceSyncSummary {
    pub names_tracked: u32,
    pub names_added: Vec<(Identifier, String)>,
    pub names_departed: Vec<DepartedDpnsName>,
    pub departures_failed: Vec<FailedDpnsDeparture>,
    pub prices_changed: Vec<DpnsPriceChange>,
    pub sync_unix_ms: u64,
}

impl DpnsMarketplaceSyncSummary {
    pub fn is_empty_delta(&self) -> bool {
        self.names_added.is_empty()
            && self.names_departed.is_empty()
            && self.prices_changed.is_empty()
    }
}

/// Incremental scan state shared across clones of one wallet handle.
#[derive(Debug, Clone, Default)]
pub(crate) struct DpnsMarketplaceSyncProgress {
    pub(crate) cursor: Option<Identifier>,
    pub(crate) seen_normalized_labels: BTreeSet<String>,
    pub(crate) pending_departures: VecDeque<DpnsNameInfo>,
}

fn departure_candidates(
    identity_id: &Identifier,
    previous_labels: &[DpnsNameInfo],
    previous_rows: &BTreeMap<Identifier, DpnsNameStateEntry>,
    seen_normalized_labels: &BTreeSet<String>,
) -> VecDeque<DpnsNameInfo> {
    let mut queued = BTreeSet::new();
    let mut departures = VecDeque::new();
    let from_labels = previous_labels
        .iter()
        .map(|name| (convert_to_homograph_safe_chars(&name.label), name.clone()));
    let from_rows = previous_rows
        .values()
        .filter(|row| {
            row.wallet_identity_id == *identity_id
                && matches!(row.status, DpnsNameSaleStatus::Owned)
        })
        .map(|row| {
            (
                row.normalized_label.clone(),
                DpnsNameInfo {
                    label: row.label.clone(),
                    acquired_at: row.transferred_at_ms.or(row.created_at_ms),
                },
            )
        });
    for (normalized, name) in from_labels.chain(from_rows) {
        if !seen_normalized_labels.contains(&normalized) && queued.insert(normalized) {
            departures.push_back(name);
        }
    }
    departures
}

fn dpns_contract_id() -> Identifier {
    SystemDataContract::DPNS.id()
}

fn document_history_contract_id() -> Identifier {
    SystemDataContract::DocumentHistory.id()
}

fn dpns_label(name: &str) -> &str {
    name.strip_suffix(".dash").unwrap_or(name)
}

fn insert_sync_row(rows: &mut BTreeMap<Identifier, DpnsNameStateEntry>, entry: DpnsNameStateEntry) {
    let should_replace = rows
        .get(&entry.document_id)
        .map(|existing| {
            matches!(entry.status, DpnsNameSaleStatus::Owned)
                || !matches!(existing.status, DpnsNameSaleStatus::Owned)
        })
        .unwrap_or(true);
    if should_replace {
        rows.insert(entry.document_id, entry);
    }
}

/// Resolve the previously tracked `document_id` for `(identity_id, label)`:
/// in-memory snapshot first (`Owned` ahead of retained history, then latest
/// `last_synced_at_ms`, then greatest `document_id`), then persister fallback.
fn previous_document_id_for(
    persister: &WalletPersister,
    identity_id: &Identifier,
    label: &str,
    previous_rows: &BTreeMap<Identifier, DpnsNameStateEntry>,
) -> Result<Option<Identifier>, PersistenceError> {
    let normalized_label = convert_to_homograph_safe_chars(label);
    let in_memory = previous_rows
        .values()
        .filter(|e| e.wallet_identity_id == *identity_id && e.normalized_label == normalized_label)
        .max_by_key(|e| {
            (
                matches!(e.status, DpnsNameSaleStatus::Owned),
                e.last_synced_at_ms,
                e.document_id,
            )
        })
        .map(|e| e.document_id);
    if in_memory.is_some() {
        return Ok(in_memory);
    }
    Ok(persister
        .get_dpns_name_state(identity_id, &normalized_label)?
        .map(|entry| entry.document_id))
}

fn eq_clause(field: &str, value: Value) -> WhereClause {
    WhereClause {
        field: field.to_string(),
        operator: WhereOperator::Equal,
        value,
    }
}

fn base_document_query(
    contract: Arc<DataContract>,
    document_type_name: &str,
    where_clauses: Vec<WhereClause>,
    order_by_clauses: Vec<OrderClause>,
    limit: u32,
    start: Option<Start>,
) -> DocumentQuery {
    DocumentQuery {
        select: SelectProjection::documents(),
        data_contract: contract,
        document_type_name: document_type_name.to_string(),
        where_clauses,
        time_range_clauses: vec![],
        integer_range_clauses: vec![],
        sub_queries: vec![],
        group_by: vec![],
        having: vec![],
        order_by_clauses,
        limit,
        offset: None,
        start,
    }
}

fn domain_by_normalized_label_query(
    contract: Arc<DataContract>,
    normalized_label: String,
) -> DocumentQuery {
    base_document_query(
        contract,
        DPNS_DOCUMENT_TYPE,
        vec![
            eq_clause(
                "normalizedParentDomainName",
                Value::Text(DPNS_PARENT_DOMAIN.to_string()),
            ),
            eq_clause("normalizedLabel", Value::Text(normalized_label)),
        ],
        vec![],
        1,
        None,
    )
}

fn history_by_source_document_query(
    contract: Arc<DataContract>,
    history_doc_type: &str,
    source_contract_id: &Identifier,
    source_document_id: &Identifier,
    start: Option<Start>,
) -> DocumentQuery {
    base_document_query(
        contract,
        history_doc_type,
        vec![
            eq_clause(
                "dataContractId",
                Value::Identifier(source_contract_id.to_buffer()),
            ),
            eq_clause(
                "documentId",
                Value::Identifier(source_document_id.to_buffer()),
            ),
        ],
        vec![OrderClause {
            field: "$createdAt".to_string(),
            ascending: true,
        }],
        HISTORY_QUERY_LIMIT,
        start,
    )
}

fn direct_departure_candidate(
    event: DpnsNameHistoryEvent,
    departing_identity: &Identifier,
) -> Option<(u64, DpnsNameSaleStatus)> {
    match event.kind {
        DpnsNameHistoryEventKind::Purchased { seller, buyer, .. }
            if seller == *departing_identity =>
        {
            Some((event.at_ms, DpnsNameSaleStatus::Sold { to: buyer }))
        }
        DpnsNameHistoryEventKind::Transferred { from, to } if from == *departing_identity => {
            Some((event.at_ms, DpnsNameSaleStatus::Transferred { to }))
        }
        _ => None,
    }
}

#[derive(Debug)]
enum DepartureResolution {
    Resolved,
    Retry,
    Failed(PersistenceError),
}

struct ResolvedDepartedName {
    summary: DepartedDpnsName,
    entry: Option<DpnsNameStateEntry>,
    remove_document_id: Option<Identifier>,
    resolution: DepartureResolution,
}

impl ResolvedDepartedName {
    fn resolved(
        identity_id: Identifier,
        label: &str,
        document_id: Option<Identifier>,
        status: Option<DpnsNameSaleStatus>,
        entry: Option<DpnsNameStateEntry>,
        remove_document_id: Option<Identifier>,
    ) -> Self {
        Self {
            summary: DepartedDpnsName {
                identity_id,
                label: label.to_string(),
                document_id,
                status,
            },
            entry,
            remove_document_id,
            resolution: DepartureResolution::Resolved,
        }
    }

    fn retry(identity_id: Identifier, label: &str, document_id: Option<Identifier>) -> Self {
        Self {
            resolution: DepartureResolution::Retry,
            ..Self::resolved(identity_id, label, document_id, None, None, None)
        }
    }

    fn failed(identity_id: Identifier, label: &str, error: PersistenceError) -> Self {
        Self {
            resolution: DepartureResolution::Failed(error),
            ..Self::resolved(identity_id, label, None, None, None, None)
        }
    }
}

/// Run a generation-gated DPNS document write and decode the confirmed state.
macro_rules! execute_dpns_trade {
    ($self:expr, $signer:expr, |$gated:ident| $write:expr) => {{
        let $gated = GatedSigner::new($signer, $self);
        let confirmed = $write
            .await
            .map_err(|error| $self.removed_while_signing(&$gated, error))?;
        DpnsDomainState::from_document(&confirmed)
    }};
}

impl IdentityWallet {
    async fn system_contract(
        &self,
        contract_id: Identifier,
        document_type_name: &str,
    ) -> Result<Arc<DataContract>, PlatformWalletError> {
        self.fetch_contract_arc_for_document_op(&contract_id, document_type_name)
            .await
    }

    /// Fetch and register the DPNS data contract for this SDK context.
    pub(crate) async fn dpns_contract(&self) -> Result<Arc<DataContract>, PlatformWalletError> {
        self.system_contract(dpns_contract_id(), DPNS_DOCUMENT_TYPE)
            .await
    }

    /// Fetch and register the Document History system contract.
    pub(crate) async fn document_history_contract(
        &self,
    ) -> Result<Arc<DataContract>, PlatformWalletError> {
        self.system_contract(document_history_contract_id(), HISTORY_TYPE_TRANSFER)
            .await
    }

    /// Search DPNS names by prefix, returning full domain state ordered by normalized label.
    pub async fn search_dpns_names_with_state(
        &self,
        prefix: &str,
        limit: Option<u32>,
        start_after: Option<Identifier>,
    ) -> Result<Vec<DpnsDomainState>, PlatformWalletError> {
        let contract = self.dpns_contract().await?;
        let normalized_prefix = convert_to_homograph_safe_chars(dpns_label(prefix));
        let mut where_clauses = vec![WhereClause {
            field: "normalizedParentDomainName".to_string(),
            operator: WhereOperator::Equal,
            value: Value::Text(DPNS_PARENT_DOMAIN.to_string()),
        }];
        if !normalized_prefix.is_empty() {
            where_clauses.push(WhereClause {
                field: "normalizedLabel".to_string(),
                operator: WhereOperator::StartsWith,
                value: Value::Text(normalized_prefix),
            });
        }
        let query = base_document_query(
            contract,
            DPNS_DOCUMENT_TYPE,
            where_clauses,
            vec![OrderClause {
                field: "normalizedLabel".to_string(),
                ascending: true,
            }],
            limit.unwrap_or(DEFAULT_SEARCH_LIMIT),
            start_after.map(|id| Start::StartAfter(id.to_vec())),
        );
        self.fetch_domain_states(query).await
    }

    /// Fetch the single DPNS domain document for `name`, or `None` if absent.
    pub async fn dpns_name_state(
        &self,
        name: &str,
    ) -> Result<Option<DpnsDomainState>, PlatformWalletError> {
        let contract = self.dpns_contract().await?;
        self.dpns_name_state_in_contract(contract, name).await
    }

    async fn dpns_name_state_in_contract(
        &self,
        contract: Arc<DataContract>,
        name: &str,
    ) -> Result<Option<DpnsDomainState>, PlatformWalletError> {
        let normalized = convert_to_homograph_safe_chars(dpns_label(name));
        if normalized.is_empty() {
            return Err(PlatformWalletError::InvalidParameter(
                "DPNS name must not be empty".to_string(),
            ));
        }
        Ok(self
            .fetch_domain_states(domain_by_normalized_label_query(contract, normalized))
            .await?
            .into_iter()
            .next())
    }

    /// Fetch domain documents associated with `identity_id` via `records.identity`.
    pub async fn dpns_domain_states_for_identity(
        &self,
        identity_id: &Identifier,
        limit: Option<u32>,
    ) -> Result<Vec<DpnsDomainState>, PlatformWalletError> {
        if limit == Some(0) {
            return Ok(Vec::new());
        }
        let contract = self.dpns_contract().await?;
        let maximum = limit.map(|v| v as usize);
        let mut states = Vec::new();
        let mut cursor = None;
        loop {
            let page_limit = maximum
                .map(|m| {
                    m.saturating_sub(states.len())
                        .min(SYNC_QUERY_LIMIT as usize)
                })
                .unwrap_or(SYNC_QUERY_LIMIT as usize);
            if page_limit == 0 {
                break;
            }
            let (page, next_cursor, complete) = self
                .dpns_domain_states_page(
                    Arc::clone(&contract),
                    identity_id,
                    cursor,
                    page_limit as u32,
                )
                .await?;
            states.extend(page);
            if complete || maximum.is_some_and(|m| states.len() >= m) {
                break;
            }
            if cursor == next_cursor {
                return Err(PlatformWalletError::InvalidIdentityData(
                    "DPNS identity query pagination cursor did not advance".to_string(),
                ));
            }
            cursor = next_cursor;
        }
        Ok(states)
    }

    async fn dpns_domain_states_page(
        &self,
        contract: Arc<DataContract>,
        identity_id: &Identifier,
        start_after: Option<Identifier>,
        page_limit: u32,
    ) -> Result<(Vec<DpnsDomainState>, Option<Identifier>, bool), PlatformWalletError> {
        let query = base_document_query(
            contract,
            DPNS_DOCUMENT_TYPE,
            vec![WhereClause {
                field: "records.identity".to_string(),
                operator: WhereOperator::Equal,
                value: Value::Identifier(identity_id.to_buffer()),
            }],
            vec![],
            page_limit,
            start_after.map(|id| Start::StartAfter(id.to_vec())),
        );
        let documents = Document::fetch_many(&self.sdk, query).await.map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to fetch DPNS domain documents: {e}"
            ))
        })?;
        let page_len = documents.len();
        let next_cursor = documents.keys().last().copied();
        let states = documents
            .into_iter()
            .filter_map(|(_, doc)| doc)
            .map(|doc| DpnsDomainState::from_document(&doc))
            .collect::<Result<Vec<_>, _>>()?;
        let complete = page_len < page_limit as usize;
        if !complete && next_cursor.is_none() {
            return Err(PlatformWalletError::InvalidIdentityData(
                "full DPNS identity query page did not provide a pagination cursor".to_string(),
            ));
        }
        Ok((states, next_cursor, complete))
    }

    /// Return session-scoped tracked marketplace rows, optionally filtered to one identity.
    pub async fn local_dpns_name_states(
        &self,
        identity_id: Option<&Identifier>,
    ) -> Result<Vec<DpnsNameStateEntry>, PlatformWalletError> {
        self.read_wallet_info(|info| {
            info.dpns_name_states
                .values()
                .filter(|e| identity_id.is_none_or(|id| e.wallet_identity_id == *id))
                .cloned()
                .collect()
        })
        .await
    }

    async fn fetch_domain_states(
        &self,
        query: DocumentQuery,
    ) -> Result<Vec<DpnsDomainState>, PlatformWalletError> {
        let documents = Document::fetch_many(&self.sdk, query).await.map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to fetch DPNS domain documents: {e}"
            ))
        })?;
        documents
            .into_iter()
            .filter_map(|(_, doc)| doc)
            .map(|doc| DpnsDomainState::from_document(&doc))
            .collect()
    }

    async fn fetch_dpns_domain_state_required(
        &self,
        contract: &Arc<DataContract>,
        name: &str,
    ) -> Result<DpnsDomainState, PlatformWalletError> {
        if let Some(state) = self
            .dpns_name_state_in_contract(Arc::clone(contract), name)
            .await?
        {
            return Ok(state);
        }
        let label = dpns_label(name);
        if is_contested_username(label) {
            let normalized = convert_to_homograph_safe_chars(label);
            let contests = self
                .sdk
                .get_current_dpns_contests(None, None, None)
                .await
                .map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to check contested-name votes for {label:?}: {e}"
                    ))
                })?;
            if let Some(end_time_ms) = contests.get(&normalized) {
                return Err(PlatformWalletError::ContestedNameNotTradable {
                    label: label.to_string(),
                    ends_at_ms: *end_time_ms,
                });
            }
        }
        Err(PlatformWalletError::DpnsNameNotFound {
            name: name.to_string(),
        })
    }

    /// Resolve contract + domain state and enforce ownership when `required_owner` is given.
    async fn prepare_dpns_trade(
        &self,
        name: &str,
        required_owner: Option<&Identifier>,
    ) -> Result<(Arc<DataContract>, DpnsDomainState), PlatformWalletError> {
        let contract = self.dpns_contract().await?;
        let state = self
            .fetch_dpns_domain_state_required(&contract, name)
            .await?;
        if let Some(owner_id) = required_owner {
            if state.owner_id != *owner_id {
                return Err(PlatformWalletError::InvalidParameter(format!(
                    "DPNS name {name:?} is owned by {}, not by {owner_id}",
                    state.owner_id
                )));
            }
        }
        Ok((contract, state))
    }

    async fn record_dpns_name_states(
        &self,
        entries: Vec<DpnsNameStateEntry>,
        removed: Vec<Identifier>,
    ) {
        if entries.is_empty() && removed.is_empty() {
            return;
        }
        let mut cs = DpnsNameStateChangeSet::default();
        for entry in entries {
            cs.names.insert(entry.document_id, entry);
        }
        cs.removed.extend(removed);
        let _ = self
            .write_wallet_info(|info| {
                info.dpns_name_states.extend(cs.names.clone());
                for document_id in &cs.removed {
                    info.dpns_name_states.remove(document_id);
                }
                if let Err(e) = self.persister.store(cs.into()) {
                    tracing::error!("Failed to persist DPNS name states: {e}");
                }
            })
            .await;
    }

    async fn add_dpns_label_if_missing(
        &self,
        identity_id: &Identifier,
        label: &str,
        acquired_at: Option<u64>,
    ) {
        let _ = self
            .write_wallet_info(|info| {
                if let Some(managed) = info
                    .identity_manager
                    .wallet_identity_mut(&self.wallet_id, identity_id)
                {
                    if !managed.dpns_names.iter().any(|n| n.label == label) {
                        managed.add_dpns_name(
                            DpnsNameInfo {
                                label: label.to_string(),
                                acquired_at,
                            },
                            &self.persister,
                        );
                    }
                }
            })
            .await;
    }

    async fn remove_dpns_label(&self, identity_id: &Identifier, label: &str) {
        let _ = self
            .write_wallet_info(|info| {
                if let Some(managed) = info
                    .identity_manager
                    .wallet_identity_mut(&self.wallet_id, identity_id)
                {
                    managed.remove_dpns_name(label, &self.persister);
                }
            })
            .await;
    }

    pub(super) fn removed_while_signing<S: ?Sized>(
        &self,
        gated: &GatedSigner<'_, S, SpvBroadcaster>,
        error: PlatformWalletError,
    ) -> PlatformWalletError {
        if gated.removed() {
            PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id))
        } else {
            error
        }
    }

    async fn is_wallet_identity(&self, identity_id: &Identifier) -> bool {
        self.read_wallet_info(|info| {
            info.identity_manager
                .wallet_identity(&self.wallet_id, identity_id)
                .is_some()
        })
        .await
        .unwrap_or(false)
    }

    async fn refresh_identity_after_trade(&self, identity_id: &Identifier, context: &str) {
        if let Err(e) = self.refresh_identity(identity_id).await {
            tracing::warn!(
                identity = %identity_id,
                "post-{context} identity refresh failed (will self-heal on next sync): {e}"
            );
        }
    }

    /// List or re-price `name` for sale at `price` credits (rejects `price == 0`).
    pub async fn set_dpns_name_price<S>(
        &self,
        owner_identity_id: &Identifier,
        name: &str,
        price: Credits,
        signer: &S,
    ) -> Result<DpnsDomainState, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        if price == 0 {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "DPNS name {name:?} cannot be listed at 0 credits — a zero price is not a \
                 sale, it lets anyone take the name for free. Use transfer_dpns_name to \
                 hand it over deliberately, or list at a non-zero price."
            )));
        }
        let _operation = self.dpns_operation_gate.lock().await;
        let (contract, state) = self
            .prepare_dpns_trade(name, Some(owner_identity_id))
            .await?;
        let confirmed_state = execute_dpns_trade!(self, signer, |gated| {
            self.set_document_price_in_contract(
                owner_identity_id,
                contract,
                DPNS_DOCUMENT_TYPE,
                &state.document_id,
                price,
                &gated,
            )
        })?;
        self.record_dpns_name_states(
            vec![confirmed_state.to_entry(*owner_identity_id, DpnsNameSaleStatus::Owned, now_ms())],
            vec![],
        )
        .await;
        Ok(confirmed_state)
    }

    /// Delist `name` via self-transfer (which clears `$price` in consensus).
    pub async fn delist_dpns_name<S>(
        &self,
        owner_identity_id: &Identifier,
        name: &str,
        signer: &S,
    ) -> Result<DpnsDomainState, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let _operation = self.dpns_operation_gate.lock().await;
        let (contract, state) = self
            .prepare_dpns_trade(name, Some(owner_identity_id))
            .await?;
        if state.price.is_none() {
            return Err(PlatformWalletError::DocumentNotForSale {
                document_id: state.document_id,
            }
            .before_dispatch());
        }
        let confirmed_state = execute_dpns_trade!(self, signer, |gated| {
            self.transfer_document_in_contract(
                owner_identity_id,
                contract,
                DPNS_DOCUMENT_TYPE,
                &state.document_id,
                owner_identity_id,
                &gated,
            )
        })?;
        if confirmed_state.price.is_some() || confirmed_state.owner_id != *owner_identity_id {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "delist of {name:?} broadcast a self-transfer but the confirmed document \
                 still carries price={:?} owner={} — transfer-to-self no longer clears \
                 $price; do not trust the local delist state",
                confirmed_state.price, confirmed_state.owner_id
            )));
        }
        self.record_dpns_name_states(
            vec![confirmed_state.to_entry(*owner_identity_id, DpnsNameSaleStatus::Owned, now_ms())],
            vec![],
        )
        .await;
        Ok(confirmed_state)
    }

    /// Transfer `name` to `recipient_id` (gift / off-market handover; strips `$price`).
    pub async fn transfer_dpns_name<S>(
        &self,
        owner_identity_id: &Identifier,
        name: &str,
        recipient_id: &Identifier,
        signer: &S,
    ) -> Result<DpnsDomainState, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let _operation = self.dpns_operation_gate.lock().await;
        if recipient_id == owner_identity_id {
            return Err(PlatformWalletError::InvalidParameter(
                "transfer recipient is the current owner — use delist_dpns_name for a \
                 transfer-to-self delist"
                    .to_string(),
            ));
        }
        let (contract, state) = self
            .prepare_dpns_trade(name, Some(owner_identity_id))
            .await?;
        let confirmed_state = execute_dpns_trade!(self, signer, |gated| {
            self.transfer_document_in_contract(
                owner_identity_id,
                contract,
                DPNS_DOCUMENT_TYPE,
                &state.document_id,
                recipient_id,
                &gated,
            )
        })?;
        let now = now_ms();
        self.remove_dpns_label(owner_identity_id, &confirmed_state.label)
            .await;
        let entry = if self.is_wallet_identity(recipient_id).await {
            self.add_dpns_label_if_missing(
                recipient_id,
                &confirmed_state.label,
                confirmed_state.transferred_at_ms.or(Some(now)),
            )
            .await;
            confirmed_state.to_entry(*recipient_id, DpnsNameSaleStatus::Owned, now)
        } else {
            confirmed_state.to_entry(
                *owner_identity_id,
                DpnsNameSaleStatus::Transferred { to: *recipient_id },
                now,
            )
        };
        self.record_dpns_name_states(vec![entry], vec![]).await;
        Ok(confirmed_state)
    }

    /// Purchase `name` at `expected_price` credits for `purchaser_identity_id`.
    pub async fn purchase_dpns_name<S>(
        &self,
        purchaser_identity_id: &Identifier,
        name: &str,
        expected_price: Credits,
        signer: &S,
    ) -> Result<DpnsDomainState, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let _operation = self.dpns_operation_gate.lock().await;
        let (contract, state) = self.prepare_dpns_trade(name, None).await?;
        if state.owner_id == *purchaser_identity_id {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "identity {purchaser_identity_id} already owns DPNS name {name:?}"
            )));
        }
        preflight_purchase_price(&state, name, expected_price)?;
        let available = {
            let wm = self.wallet_manager.read().await;
            self.current_wallet_info(&wm)?
                .identity_manager
                .wallet_identity(&self.wallet_id, purchaser_identity_id)
                .map(|m| m.balance())
                .ok_or(PlatformWalletError::IdentityNotFound(
                    *purchaser_identity_id,
                ))?
        };
        let required = required_purchase_credits(expected_price)?;
        if available < required {
            return Err(PlatformWalletError::InsufficientIdentityCredits {
                identity_id: *purchaser_identity_id,
                required,
                available,
            }
            .before_dispatch());
        }
        let confirmed_state = execute_dpns_trade!(self, signer, |gated| {
            self.purchase_document_in_contract(
                contract,
                DPNS_DOCUMENT_TYPE,
                &state.document_id,
                purchaser_identity_id,
                expected_price,
                &gated,
            )
        })?;
        let now = now_ms();
        let seller_id = state.owner_id;
        self.add_dpns_label_if_missing(
            purchaser_identity_id,
            &confirmed_state.label,
            confirmed_state.transferred_at_ms.or(Some(now)),
        )
        .await;
        self.record_dpns_name_states(
            vec![confirmed_state.to_entry(*purchaser_identity_id, DpnsNameSaleStatus::Owned, now)],
            vec![],
        )
        .await;
        self.refresh_identity_after_trade(purchaser_identity_id, "purchase (buyer)")
            .await;
        if self.is_wallet_identity(&seller_id).await {
            self.remove_dpns_label(&seller_id, &confirmed_state.label)
                .await;
            self.refresh_identity_after_trade(&seller_id, "purchase (seller)")
                .await;
        }
        Ok(confirmed_state)
    }

    /// Trade timeline for `name` (falls back to local rows for departed names).
    pub async fn dpns_name_history(
        &self,
        name: &str,
    ) -> Result<Vec<DpnsNameHistoryEvent>, PlatformWalletError> {
        let contract = self.dpns_contract().await?;
        let live = self
            .dpns_name_state_in_contract(Arc::clone(&contract), name)
            .await?;
        let (document_id, registered_at_ms) = match live {
            Some(state) => (state.document_id, state.created_at_ms),
            None => {
                let normalized = convert_to_homograph_safe_chars(dpns_label(name));
                match self
                    .local_dpns_name_states(None)
                    .await?
                    .into_iter()
                    .find(|entry| entry.normalized_label == normalized)
                {
                    Some(entry) => (entry.document_id, entry.created_at_ms),
                    None => {
                        let state = self
                            .fetch_dpns_domain_state_required(&contract, name)
                            .await?;
                        (state.document_id, state.created_at_ms)
                    }
                }
            }
        };
        self.dpns_document_history(&document_id, registered_at_ms)
            .await
    }

    /// Trade timeline for a known domain `document_id`.
    pub async fn dpns_document_history(
        &self,
        document_id: &Identifier,
        registered_at_ms: Option<u64>,
    ) -> Result<Vec<DpnsNameHistoryEvent>, PlatformWalletError> {
        let dpns_id = dpns_contract_id();
        let mut events = Vec::new();
        if let Some(at_ms) = registered_at_ms {
            events.push(DpnsNameHistoryEvent {
                kind: DpnsNameHistoryEventKind::Registered,
                at_ms,
                block_height: None,
            });
        }
        for doc_type in [
            HISTORY_TYPE_PRICE_UPDATE,
            HISTORY_TYPE_PURCHASE,
            HISTORY_TYPE_TRANSFER,
        ] {
            for doc in self
                .fetch_history_documents(&dpns_id, document_id, doc_type)
                .await?
            {
                events.push(history_event_from_document(doc_type, &doc)?);
            }
        }
        events.sort_by_key(|e| e.at_ms);
        Ok(events)
    }

    async fn fetch_history_documents(
        &self,
        source_contract_id: &Identifier,
        source_document_id: &Identifier,
        history_doc_type: &str,
    ) -> Result<Vec<Document>, PlatformWalletError> {
        let contract = self.document_history_contract().await?;
        let mut all_documents = Vec::new();
        let mut cursor: Option<Identifier> = None;
        loop {
            let query = history_by_source_document_query(
                Arc::clone(&contract),
                history_doc_type,
                source_contract_id,
                source_document_id,
                cursor.map(|id| Start::StartAfter(id.to_vec())),
            );
            let documents = Document::fetch_many(&self.sdk, query).await.map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to fetch {history_doc_type} history documents: {e}"
                ))
            })?;
            let page_len = documents.len();
            let last_id = documents.keys().last().copied();
            all_documents.extend(documents.into_iter().filter_map(|(_, doc)| doc));
            if page_len < HISTORY_QUERY_LIMIT as usize {
                break;
            }
            let Some(last_id) = last_id else {
                break;
            };
            if cursor == Some(last_id) {
                return Err(PlatformWalletError::InvalidIdentityData(format!(
                    "{history_doc_type} history pagination cursor did not advance"
                )));
            }
            cursor = Some(last_id);
        }
        Ok(all_documents)
    }

    fn lock_sync_progress(
        &self,
    ) -> Result<
        std::sync::MutexGuard<'_, BTreeMap<Identifier, DpnsMarketplaceSyncProgress>>,
        PlatformWalletError,
    > {
        self.dpns_sync_progress.lock().map_err(|_| {
            PlatformWalletError::InvalidIdentityData(
                "DPNS marketplace sync progress lock was poisoned".to_string(),
            )
        })
    }

    /// Reconcile owned DPNS domain states, price changes, and departed names
    /// across every identity in this wallet.
    pub async fn sync_dpns_marketplace(
        &self,
    ) -> Result<DpnsMarketplaceSyncSummary, PlatformWalletError> {
        let _operation = self.dpns_operation_gate.lock().await;
        let (identity_ids, labels_by_identity, previous_rows) = {
            let wm = self.wallet_manager.read().await;
            let info = self.current_wallet_info(&wm)?;
            let ids = info.identity_manager.wallet_identity_ids(&self.wallet_id);
            let labels: BTreeMap<Identifier, Vec<DpnsNameInfo>> = info
                .identity_manager
                .wallet_managed_identities(&self.wallet_id)
                .map(|m| (m.identity.id(), m.dpns_names.clone()))
                .collect();
            (ids, labels, info.dpns_name_states.clone())
        };

        let mut summary = DpnsMarketplaceSyncSummary::default();
        let mut rows_to_write = BTreeMap::new();
        let mut rows_to_remove = BTreeSet::new();
        let mut sellers_to_refresh = Vec::new();
        let now = now_ms();
        let contract = self.dpns_contract().await?;

        for identity_id in identity_ids {
            let previous_labels = labels_by_identity
                .get(&identity_id)
                .cloned()
                .unwrap_or_default();
            let mut progress = self
                .lock_sync_progress()?
                .get(&identity_id)
                .cloned()
                .unwrap_or_default();

            if progress.pending_departures.is_empty()
                && !Box::pin(self.sync_identity_page(
                    Arc::clone(&contract),
                    identity_id,
                    &previous_labels,
                    &previous_rows,
                    now,
                    &mut progress,
                    &mut rows_to_write,
                    &mut summary,
                ))
                .await
            {
                continue;
            }

            Box::pin(self.drain_pending_departures(
                identity_id,
                &previous_rows,
                now,
                &mut progress,
                &mut rows_to_write,
                &mut rows_to_remove,
                &mut sellers_to_refresh,
                &mut summary,
            ))
            .await;

            let mut sync_progress = self.lock_sync_progress()?;
            if progress.cursor.is_none()
                && progress.seen_normalized_labels.is_empty()
                && progress.pending_departures.is_empty()
            {
                sync_progress.remove(&identity_id);
            } else {
                sync_progress.insert(identity_id, progress);
            }
        }

        rows_to_remove.retain(|id| !rows_to_write.contains_key(id));
        self.record_dpns_name_states(
            rows_to_write.into_values().collect(),
            rows_to_remove.into_iter().collect(),
        )
        .await;
        sellers_to_refresh.sort();
        sellers_to_refresh.dedup();
        for seller in sellers_to_refresh {
            self.refresh_identity_after_trade(&seller, "marketplace sync (sold name)")
                .await;
        }
        {
            let wm = self.wallet_manager.read().await;
            self.current_wallet_info(&wm)?;
        }
        summary.sync_unix_ms = now_ms();
        Ok(summary)
    }

    #[allow(clippy::too_many_arguments)]
    async fn sync_identity_page(
        &self,
        contract: Arc<DataContract>,
        identity_id: Identifier,
        previous_labels: &[DpnsNameInfo],
        previous_rows: &BTreeMap<Identifier, DpnsNameStateEntry>,
        now: u64,
        progress: &mut DpnsMarketplaceSyncProgress,
        rows_to_write: &mut BTreeMap<Identifier, DpnsNameStateEntry>,
        summary: &mut DpnsMarketplaceSyncSummary,
    ) -> bool {
        let (states, next_cursor, complete) = match self
            .dpns_domain_states_page(contract, &identity_id, progress.cursor, SYNC_QUERY_LIMIT)
            .await
        {
            Ok(page) => page,
            Err(e) => {
                tracing::warn!(
                    identity = %identity_id,
                    "DPNS marketplace sync: domain-state page failed, retaining cursor: {e}"
                );
                return false;
            }
        };
        let owned: Vec<&DpnsDomainState> = states
            .iter()
            .filter(|s| s.owner_id == identity_id)
            .collect();
        progress
            .seen_normalized_labels
            .extend(owned.iter().map(|s| s.normalized_label.clone()));

        for state in &owned {
            if let Some(prev) = previous_rows.get(&state.document_id) {
                if prev.wallet_identity_id == identity_id && prev.price != state.price {
                    summary.prices_changed.push(DpnsPriceChange {
                        document_id: state.document_id,
                        label: state.label.clone(),
                        previous: prev.price,
                        current: state.price,
                    });
                }
            }
            insert_sync_row(
                rows_to_write,
                state.to_entry(identity_id, DpnsNameSaleStatus::Owned, now),
            );
            summary.names_tracked += 1;

            let known = previous_labels
                .iter()
                .any(|name| convert_to_homograph_safe_chars(&name.label) == state.normalized_label);
            if !known {
                self.add_dpns_label_if_missing(
                    &identity_id,
                    &state.label,
                    state
                        .transferred_at_ms
                        .or(state.created_at_ms)
                        .or(Some(now)),
                )
                .await;
                summary.names_added.push((identity_id, state.label.clone()));
            }
        }

        if complete {
            progress.cursor = None;
            progress.pending_departures = departure_candidates(
                &identity_id,
                previous_labels,
                previous_rows,
                &progress.seen_normalized_labels,
            );
            progress.seen_normalized_labels.clear();
        } else {
            progress.cursor = next_cursor;
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    async fn drain_pending_departures(
        &self,
        identity_id: Identifier,
        previous_rows: &BTreeMap<Identifier, DpnsNameStateEntry>,
        now: u64,
        progress: &mut DpnsMarketplaceSyncProgress,
        rows_to_write: &mut BTreeMap<Identifier, DpnsNameStateEntry>,
        rows_to_remove: &mut BTreeSet<Identifier>,
        sellers_to_refresh: &mut Vec<Identifier>,
        summary: &mut DpnsMarketplaceSyncSummary,
    ) {
        let mut processed = 0;
        while processed < SYNC_DEPARTURE_LIMIT {
            let Some(previous_name) = progress.pending_departures.pop_front() else {
                break;
            };
            let resolved = self
                .resolve_departed_name(&identity_id, &previous_name.label, previous_rows, now)
                .await;
            match resolved.resolution {
                DepartureResolution::Retry => {
                    progress.pending_departures.push_front(previous_name);
                    break;
                }
                DepartureResolution::Failed(error) => {
                    processed += 1;
                    summary.departures_failed.push(FailedDpnsDeparture {
                        identity_id,
                        label: previous_name.label,
                        error: error.to_string(),
                    });
                    continue;
                }
                DepartureResolution::Resolved => {}
            }
            processed += 1;
            self.remove_dpns_label(&identity_id, &previous_name.label)
                .await;
            if let Some(entry) = resolved.entry {
                insert_sync_row(rows_to_write, entry);
            }
            if let Some(document_id) = resolved.remove_document_id {
                rows_to_remove.insert(document_id);
            }
            if matches!(
                resolved.summary.status,
                Some(DpnsNameSaleStatus::Sold { .. })
            ) {
                sellers_to_refresh.push(identity_id);
            }
            summary.names_departed.push(resolved.summary);
        }
    }

    /// Classify a departed name via its live domain state + Document History.
    async fn resolve_departed_name(
        &self,
        identity_id: &Identifier,
        label: &str,
        previous_rows: &BTreeMap<Identifier, DpnsNameStateEntry>,
        now: u64,
    ) -> ResolvedDepartedName {
        let previous_document_id = match previous_document_id_for(
            &self.persister,
            identity_id,
            label,
            previous_rows,
        ) {
            Ok(id) => Ok(id),
            Err(error) if error.is_transient() => {
                tracing::warn!(identity = %identity_id, name = label, "persisted DPNS row lookup failed transiently: {error}");
                return ResolvedDepartedName::retry(*identity_id, label, None);
            }
            Err(error) => Err(error),
        };
        let state = match self.dpns_name_state(label).await {
            Ok(Some(state)) => state,
            Ok(None) => {
                return match previous_document_id {
                    Ok(prev) => {
                        ResolvedDepartedName::resolved(*identity_id, label, prev, None, None, prev)
                    }
                    Err(error) => {
                        tracing::warn!(identity = %identity_id, name = label, "unrecoverable DPNS row lookup for absent name: {error}");
                        ResolvedDepartedName::failed(*identity_id, label, error)
                    }
                };
            }
            Err(error) => {
                tracing::warn!(identity = %identity_id, name = label, "DPNS departed-name lookup failed: {error}");
                return ResolvedDepartedName::retry(
                    *identity_id,
                    label,
                    previous_document_id.ok().flatten(),
                );
            }
        };
        let status = match self
            .classify_departure(&state.document_id, identity_id)
            .await
        {
            Ok(status) => status,
            Err(error) => {
                tracing::warn!(identity = %identity_id, name = label, document = %state.document_id, "DPNS departure-history failed: {error}");
                return ResolvedDepartedName::retry(*identity_id, label, Some(state.document_id));
            }
        };
        let previous_id = match previous_document_id {
            Ok(id) => id,
            Err(error) => {
                tracing::warn!(identity = %identity_id, name = label, document = %state.document_id, "unrecoverable DPNS row lookup for live name: {error}");
                return ResolvedDepartedName::failed(*identity_id, label, error);
            }
        };
        match status {
            None => {
                let departed_id = previous_id.unwrap_or(state.document_id);
                ResolvedDepartedName::resolved(
                    *identity_id,
                    label,
                    Some(departed_id),
                    None,
                    None,
                    Some(departed_id),
                )
            }
            Some(sale_status) => ResolvedDepartedName::resolved(
                *identity_id,
                label,
                Some(state.document_id),
                Some(sale_status),
                Some(state.to_entry(*identity_id, sale_status, now)),
                previous_id.filter(|id| *id != state.document_id),
            ),
        }
    }

    async fn classify_departure(
        &self,
        document_id: &Identifier,
        departing_identity: &Identifier,
    ) -> Result<Option<DpnsNameSaleStatus>, PlatformWalletError> {
        let mut candidates = Vec::new();
        for document_type in [HISTORY_TYPE_PURCHASE, HISTORY_TYPE_TRANSFER] {
            for document in self
                .fetch_history_documents(&dpns_contract_id(), document_id, document_type)
                .await?
            {
                match history_event_from_document(document_type, &document) {
                    Ok(event) => {
                        if let Some(c) = direct_departure_candidate(event, departing_identity) {
                            candidates.push(c);
                        }
                    }
                    Err(error) => tracing::warn!(
                        document = %document.id(),
                        history_type = document_type,
                        "ignoring malformed DPNS departure-history document: {error}"
                    ),
                }
            }
        }
        Ok(candidates
            .into_iter()
            .max_by_key(|(at_ms, _)| *at_ms)
            .map(|(_, status)| status))
    }
}

fn history_event_from_document(
    doc_type: &str,
    doc: &Document,
) -> Result<DpnsNameHistoryEvent, PlatformWalletError> {
    let properties = doc.properties();
    let at_ms = doc.created_at().ok_or_else(|| {
        PlatformWalletError::InvalidIdentityData(format!(
            "history document {} ({doc_type}) is missing $createdAt",
            doc.id()
        ))
    })?;
    let price = || -> Result<Credits, PlatformWalletError> {
        properties
            .get_optional_integer::<Credits>("price")
            .ok()
            .flatten()
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "history document {} ({doc_type}) is missing its price field",
                    doc.id()
                ))
            })
    };
    let identifier = |key: &str| -> Result<Identifier, PlatformWalletError> {
        properties
            .get(key)
            .and_then(|v| v.to_identifier().ok())
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "history document {} ({doc_type}) is missing identifier field {key:?}",
                    doc.id()
                ))
            })
    };
    let kind = match doc_type {
        HISTORY_TYPE_PRICE_UPDATE => DpnsNameHistoryEventKind::PriceSet { price: price()? },
        HISTORY_TYPE_PURCHASE => DpnsNameHistoryEventKind::Purchased {
            price: price()?,
            seller: identifier("sellerId")?,
            buyer: doc.owner_id(),
        },
        HISTORY_TYPE_TRANSFER => DpnsNameHistoryEventKind::Transferred {
            from: doc.owner_id(),
            to: identifier("toIdentityId")?,
        },
        other => {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "unknown history document type {other:?}"
            )))
        }
    };
    Ok(DpnsNameHistoryEvent {
        kind,
        at_ms,
        block_height: doc.created_at_block_height(),
    })
}

fn preflight_purchase_price(
    state: &DpnsDomainState,
    name: &str,
    expected_price: Credits,
) -> Result<(), PlatformWalletError> {
    let listed_price = state.price.ok_or_else(|| {
        PlatformWalletError::DocumentNotForSale {
            document_id: state.document_id,
        }
        .before_dispatch()
    })?;
    if listed_price == 0 {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "DPNS name {name:?} carries a listed price of 0 credits, which is not a \
             valid sale listing and will not be purchased by this wallet"
        )));
    }
    if listed_price != expected_price {
        return Err(PlatformWalletError::DocumentPriceChanged {
            document_id: state.document_id,
            expected: expected_price,
            actual: listed_price,
        }
        .before_dispatch());
    }
    Ok(())
}

fn required_purchase_credits(expected_price: Credits) -> Result<Credits, PlatformWalletError> {
    expected_price
        .checked_add(DOCUMENT_TRANSITION_FEE_RESERVE_CREDITS)
        .ok_or_else(|| {
            PlatformWalletError::InvalidParameter(
                "DPNS purchase price is too large to reserve the document transition fee"
                    .to_string(),
            )
        })
}

#[cfg(test)]
mod tests {
    mod give_up;

    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    use dash_sdk::query_types::Documents;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::document::DocumentV0;
    use dpp::identity::accessors::IdentitySettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
    use dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::version::PlatformVersion;
    use dpp::ProtocolError;
    use simple_signer::signer::SimpleSigner;

    use crate::changeset::traits::PersistenceErrorKind;
    use crate::changeset::{ClientStartState, PlatformWalletChangeSet, PlatformWalletPersistence};
    use crate::error::{PaymentDelivery, SIGNER_KEY_UNAVAILABLE_PREFIX};
    use crate::test_support::doubles::StaticContractProvider;
    use crate::util::lock_unpoisoned;
    use crate::wallet::core::WalletGeneration;
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::wallet::platform_wallet::WalletId;

    use super::super::signing_key::tests::{identity, lock_checking_signer, KeyFilter};
    use super::super::tx_pipeline::test_helpers::{empty_wallet_on, identity_with_keys};
    use super::*;

    const MIRROR_WALLET_ID: WalletId = [0x42; 32];
    const DEPARTED_LABEL: &str = "Alice";
    const WATCHED_IDENTITY: [u8; 32] = [0xD1; 32];

    fn dpns_contract_fixture() -> DataContract {
        load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest()).unwrap()
    }

    fn name_state_entry(
        document_id: Identifier,
        wallet_identity_id: Identifier,
        status: DpnsNameSaleStatus,
    ) -> DpnsNameStateEntry {
        DpnsNameStateEntry {
            document_id,
            wallet_identity_id,
            label: "alice".to_string(),
            normalized_label: "a11ce".to_string(),
            normalized_parent_domain_name: DPNS_PARENT_DOMAIN.to_string(),
            price: None,
            status,
            created_at_ms: Some(100),
            updated_at_ms: Some(100),
            transferred_at_ms: None,
            last_synced_at_ms: 100,
        }
    }

    fn mirrored_row(document_id: Identifier, identity_id: Identifier) -> DpnsNameStateEntry {
        let mut entry = name_state_entry(document_id, identity_id, DpnsNameSaleStatus::Owned);
        entry.label = DEPARTED_LABEL.to_string();
        entry.normalized_label = convert_to_homograph_safe_chars(DEPARTED_LABEL);
        entry
    }

    #[derive(Default)]
    struct MirrorPersister {
        rows: BTreeMap<(Identifier, String), DpnsNameStateEntry>,
        lookups: Mutex<Vec<(WalletId, Identifier, String)>>,
        fail: Mutex<Option<PersistenceErrorKind>>,
        stored_dpns: Mutex<Vec<DpnsNameStateChangeSet>>,
        stored_identity_labels: Mutex<Vec<(Identifier, Vec<String>)>>,
        fail_stores: AtomicBool,
        fail_identity_stores: AtomicBool,
        fail_flushes: AtomicBool,
        store_order: Mutex<Vec<&'static str>>,
    }

    impl MirrorPersister {
        fn hydrated(rows: Vec<DpnsNameStateEntry>) -> Self {
            Self {
                rows: rows
                    .into_iter()
                    .map(|e| ((e.wallet_identity_id, e.normalized_label.clone()), e))
                    .collect(),
                ..Default::default()
            }
        }
        fn hydrated_but_failing(rows: Vec<DpnsNameStateEntry>, kind: PersistenceErrorKind) -> Self {
            let m = Self::hydrated(rows);
            *lock_unpoisoned(&m.fail) = Some(kind);
            m
        }
        fn failing_with(kind: PersistenceErrorKind) -> Self {
            Self::hydrated_but_failing(Vec::new(), kind)
        }
        fn heal(&self) {
            *lock_unpoisoned(&self.fail) = None;
        }
        fn fail_stores(&self) {
            self.fail_stores.store(true, Ordering::SeqCst);
        }
        fn fail_identity_stores(&self) {
            self.fail_identity_stores.store(true, Ordering::SeqCst);
        }
        fn fail_flushes(&self) {
            self.fail_flushes.store(true, Ordering::SeqCst);
        }
        fn store_order(&self) -> Vec<&'static str> {
            lock_unpoisoned(&self.store_order).clone()
        }
        fn lookups(&self) -> Vec<(WalletId, Identifier, String)> {
            lock_unpoisoned(&self.lookups).clone()
        }
        fn stored_dpns_removals(&self) -> Vec<Identifier> {
            lock_unpoisoned(&self.stored_dpns)
                .iter()
                .flat_map(|cs| cs.removed.iter().copied())
                .collect()
        }
        fn stored_label_lists(&self, identity_id: &Identifier) -> Vec<Vec<String>> {
            lock_unpoisoned(&self.stored_identity_labels)
                .iter()
                .filter(|(id, _)| id == identity_id)
                .map(|(_, l)| l.clone())
                .collect()
        }
    }

    impl PlatformWalletPersistence for MirrorPersister {
        fn store(&self, _: WalletId, cs: PlatformWalletChangeSet) -> Result<(), PersistenceError> {
            if self.fail_stores.load(Ordering::SeqCst)
                || (cs.identities.is_some() && self.fail_identity_stores.load(Ordering::SeqCst))
            {
                return Err(PersistenceError::backend_with_kind(
                    PersistenceErrorKind::Fatal,
                    "simulated store failure",
                ));
            }
            if let Some(dpns) = cs.dpns_name_states {
                lock_unpoisoned(&self.store_order).push("rows");
                lock_unpoisoned(&self.stored_dpns).push(dpns);
            }
            if let Some(ids) = cs.identities {
                lock_unpoisoned(&self.store_order).push("identity");
                let mut log = lock_unpoisoned(&self.stored_identity_labels);
                for (id, entry) in ids.identities {
                    log.push((id, entry.dpns_names.into_iter().map(|n| n.label).collect()));
                }
            }
            Ok(())
        }
        fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
            if self.fail_flushes.load(Ordering::SeqCst) {
                return Err(PersistenceError::backend_with_kind(
                    PersistenceErrorKind::Fatal,
                    "simulated commit failure",
                ));
            }
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
        fn get_dpns_name_state(
            &self,
            wid: WalletId,
            iid: &Identifier,
            label: &str,
        ) -> Result<Option<DpnsNameStateEntry>, PersistenceError> {
            lock_unpoisoned(&self.lookups).push((wid, *iid, label.to_string()));
            if let Some(kind) = *lock_unpoisoned(&self.fail) {
                return Err(PersistenceError::backend_with_kind(
                    kind,
                    "simulated mirror read failure",
                ));
            }
            Ok(self.rows.get(&(*iid, label.to_string())).cloned())
        }
    }

    fn mirror_wallet_persister(mirror: Arc<MirrorPersister>) -> WalletPersister {
        WalletPersister::new(MIRROR_WALLET_ID, mirror)
    }

    async fn mirror_backed_identity_wallet_with_sdk(
        mirror: Arc<MirrorPersister>,
        sdk: dash_sdk::Sdk,
    ) -> IdentityWallet {
        empty_wallet_on(sdk, mirror).await.identity().clone()
    }

    async fn mirror_backed_identity_wallet(mirror: Arc<MirrorPersister>) -> IdentityWallet {
        mirror_backed_identity_wallet_with_sdk(
            mirror,
            dash_sdk::SdkBuilder::new_mock().build().unwrap(),
        )
        .await
    }

    async fn mock_sdk_answering_dpns_domain_query(
        label: &str,
        documents: Documents,
    ) -> dash_sdk::Sdk {
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        let contract = dpns_contract_fixture();
        sdk.mock()
            .expect_fetch(dpns_contract_id(), Some(contract.clone()))
            .await
            .unwrap();
        let query = domain_by_normalized_label_query(
            Arc::new(contract),
            convert_to_homograph_safe_chars(dpns_label(label)),
        );
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(query, Some(documents))
            .await
            .unwrap();
        sdk
    }

    async fn sdk_with_dpns_domain_history(
        label: &str,
        documents: Documents,
        history_document_id: Identifier,
        purchase_documents: Documents,
        transfer_documents: Documents,
    ) -> dash_sdk::Sdk {
        let mut sdk = mock_sdk_answering_dpns_domain_query(label, documents).await;
        let history_contract = load_system_data_contract(
            SystemDataContract::DocumentHistory,
            PlatformVersion::latest(),
        )
        .unwrap();
        sdk.mock()
            .expect_fetch(
                document_history_contract_id(),
                Some(history_contract.clone()),
            )
            .await
            .unwrap();
        let hc = Arc::new(history_contract);
        for (doc_type, page) in [
            (HISTORY_TYPE_PURCHASE, purchase_documents),
            (HISTORY_TYPE_TRANSFER, transfer_documents),
        ] {
            let query = history_by_source_document_query(
                Arc::clone(&hc),
                doc_type,
                &dpns_contract_id(),
                &history_document_id,
                None,
            );
            sdk.mock()
                .expect_fetch_many::<Identifier, Document, _, Documents>(query, Some(page))
                .await
                .unwrap();
        }
        sdk
    }

    async fn sdk_for_departed_identity_sync(
        identity_id: &Identifier,
        label: &str,
    ) -> dash_sdk::Sdk {
        let mut sdk = mock_sdk_answering_dpns_domain_query(label, Documents::new()).await;
        let contract = Arc::new(dpns_contract_fixture());
        let page_query = base_document_query(
            contract,
            DPNS_DOCUMENT_TYPE,
            vec![WhereClause {
                field: "records.identity".to_string(),
                operator: WhereOperator::Equal,
                value: Value::Identifier(identity_id.to_buffer()),
            }],
            vec![],
            SYNC_QUERY_LIMIT,
            None,
        );
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(
                page_query,
                Some(Documents::new()),
            )
            .await
            .unwrap();
        sdk
    }

    fn listed_domain_document(
        document_id: Identifier,
        owner: Identifier,
        price: Option<Credits>,
    ) -> Document {
        let mut properties = BTreeMap::from([
            ("label".to_string(), Value::Text(DEPARTED_LABEL.to_string())),
            (
                "normalizedLabel".to_string(),
                Value::Text(convert_to_homograph_safe_chars(DEPARTED_LABEL)),
            ),
            (
                "normalizedParentDomainName".to_string(),
                Value::Text(DPNS_PARENT_DOMAIN.to_string()),
            ),
        ]);
        if let Some(p) = price {
            properties.insert(PRICE.to_string(), Value::U64(p));
        }
        Document::V0(DocumentV0 {
            id: document_id,
            owner_id: owner,
            properties,
            revision: Some(1),
            created_at: Some(1_700_000_000_000),
            ..Default::default()
        })
    }

    fn transfer_history_document(
        history_document_id: Identifier,
        from: Identifier,
        to: Identifier,
        at_ms: u64,
    ) -> Document {
        Document::V0(DocumentV0 {
            id: history_document_id,
            owner_id: from,
            properties: BTreeMap::from([(
                "toIdentityId".to_string(),
                Value::Identifier(to.to_buffer()),
            )]),
            revision: Some(1),
            created_at: Some(at_ms),
            ..Default::default()
        })
    }

    async fn dpns_labels(wallet: &IdentityWallet, identity_id: &Identifier) -> Vec<String> {
        let wm = wallet.wallet_manager.read().await;
        wm.get_wallet_info(&wallet.wallet_id)
            .unwrap()
            .identity_manager
            .wallet_identity(&wallet.wallet_id, identity_id)
            .unwrap()
            .dpns_names
            .iter()
            .map(|n| n.label.clone())
            .collect()
    }

    #[test]
    fn should_enforce_pure_marketplace_invariants() {
        assert_eq!(dpns_label("alice.dash"), "alice");
        assert_eq!(dpns_label("alice"), "alice");
        assert_eq!(dpns_label("alice.dash.dash"), "alice.dash");
        assert_eq!(DOCUMENT_TRANSITION_FEE_RESERVE_CREDITS, 100_000_000);
        assert!(required_purchase_credits(u64::MAX).is_err());
        assert_eq!(
            required_purchase_credits(500).unwrap(),
            500 + DOCUMENT_TRANSITION_FEE_RESERVE_CREDITS
        );
        assert_ne!(
            convert_to_homograph_safe_chars(DEPARTED_LABEL),
            DEPARTED_LABEL
        );

        // Owned row wins regardless of insertion order
        let doc = Identifier::from([1; 32]);
        let seller = Identifier::from([2; 32]);
        let buyer = Identifier::from([3; 32]);
        let owned = name_state_entry(doc, buyer, DpnsNameSaleStatus::Owned);
        let sold = name_state_entry(doc, seller, DpnsNameSaleStatus::Sold { to: buyer });
        for pair in [[owned.clone(), sold.clone()], [sold, owned.clone()]] {
            let mut rows = BTreeMap::new();
            for entry in pair {
                insert_sync_row(&mut rows, entry);
            }
            assert_eq!(rows.get(&doc), Some(&owned));
        }

        // Multi-hop departure attribution ignores later hop S -> A -> B
        let s = Identifier::from([1; 32]);
        let a = Identifier::from([2; 32]);
        let b = Identifier::from([3; 32]);
        let events = [
            DpnsNameHistoryEvent {
                kind: DpnsNameHistoryEventKind::Purchased {
                    price: 1_000,
                    seller: s,
                    buyer: a,
                },
                at_ms: 100,
                block_height: Some(10),
            },
            DpnsNameHistoryEvent {
                kind: DpnsNameHistoryEventKind::Transferred { from: a, to: b },
                at_ms: 200,
                block_height: Some(20),
            },
        ];
        let chosen = events
            .into_iter()
            .filter_map(|e| direct_departure_candidate(e, &s))
            .max_by_key(|(at, _)| *at)
            .map(|(_, st)| st);
        assert_eq!(chosen, Some(DpnsNameSaleStatus::Sold { to: a }));
    }

    #[test]
    fn should_resolve_previous_document_id_with_deterministic_precedence_and_fallback() {
        let (doc, id, buyer) = (
            Identifier::from([0x11; 32]),
            Identifier::from([0x22; 32]),
            Identifier::from([0x99; 32]),
        );
        let row_at = |doc_id: u8, owner: Identifier, status: DpnsNameSaleStatus, ts: u64| {
            let mut r = mirrored_row(Identifier::from([doc_id; 32]), owner);
            r.status = status;
            r.last_synced_at_ms = ts;
            r
        };

        // In-memory hit skips persister
        let mirror = Arc::new(MirrorPersister::hydrated(vec![mirrored_row(
            Identifier::from([0xEE; 32]),
            id,
        )]));
        let persister = mirror_wallet_persister(Arc::clone(&mirror));
        let rows = BTreeMap::from([(doc, mirrored_row(doc, id))]);
        assert_eq!(
            previous_document_id_for(&persister, &id, DEPARTED_LABEL, &rows).unwrap(),
            Some(doc)
        );
        assert!(mirror.lookups().is_empty());

        // Owned wins over fresher retained history in both doc-id orders; tie-breaks by ts then max doc id
        let failing = mirror_wallet_persister(Arc::new(MirrorPersister::failing_with(
            PersistenceErrorKind::Fatal,
        )));
        for (hist_b, owned_b) in [(0x01, 0x02), (0x03, 0x02)] {
            let map: BTreeMap<_, _> = [
                row_at(hist_b, id, DpnsNameSaleStatus::Sold { to: buyer }, 2_000),
                row_at(owned_b, id, DpnsNameSaleStatus::Owned, 1_000),
                row_at(
                    0xFE,
                    Identifier::from([0xFD; 32]),
                    DpnsNameSaleStatus::Owned,
                    9_000,
                ),
            ]
            .into_iter()
            .map(|e| (e.document_id, e))
            .collect();
            assert_eq!(
                previous_document_id_for(&failing, &id, DEPARTED_LABEL, &map).unwrap(),
                Some(Identifier::from([owned_b; 32]))
            );
        }
        let stale = row_at(0x0A, id, DpnsNameSaleStatus::Sold { to: buyer }, 1_000);
        let fresh = row_at(
            0x09,
            id,
            DpnsNameSaleStatus::Transferred { to: buyer },
            2_000,
        );
        let twin = row_at(0x0B, id, DpnsNameSaleStatus::Sold { to: buyer }, 1_000);
        let map1: BTreeMap<_, _> = [stale.clone(), fresh.clone()]
            .into_iter()
            .map(|e| (e.document_id, e))
            .collect();
        assert_eq!(
            previous_document_id_for(&failing, &id, DEPARTED_LABEL, &map1).unwrap(),
            Some(fresh.document_id)
        );
        let map2: BTreeMap<_, _> = [stale, twin.clone()]
            .into_iter()
            .map(|e| (e.document_id, e))
            .collect();
        assert_eq!(
            previous_document_id_for(&failing, &id, DEPARTED_LABEL, &map2).unwrap(),
            Some(twin.document_id)
        );

        // Post-restart persister fallback, NoPlatformPersistence, and transient error
        let (doc2, id2) = (Identifier::from([0x33; 32]), Identifier::from([0x44; 32]));
        let mirror2 = Arc::new(MirrorPersister::hydrated(vec![mirrored_row(doc2, id2)]));
        let p2 = mirror_wallet_persister(Arc::clone(&mirror2));
        assert_eq!(
            previous_document_id_for(&p2, &id2, DEPARTED_LABEL, &BTreeMap::new()).unwrap(),
            Some(doc2)
        );
        assert_eq!(
            mirror2.lookups(),
            vec![(
                MIRROR_WALLET_ID,
                id2,
                convert_to_homograph_safe_chars(DEPARTED_LABEL)
            )]
        );
        assert_eq!(
            previous_document_id_for(
                &p2,
                &Identifier::from([0x55; 32]),
                DEPARTED_LABEL,
                &BTreeMap::new()
            )
            .unwrap(),
            None
        );
        let noop = WalletPersister::new(MIRROR_WALLET_ID, Arc::new(NoPlatformPersistence));
        assert_eq!(
            previous_document_id_for(&noop, &id2, DEPARTED_LABEL, &BTreeMap::new()).unwrap(),
            None
        );
        let transient = mirror_wallet_persister(Arc::new(MirrorPersister::failing_with(
            PersistenceErrorKind::Transient,
        )));
        assert!(
            previous_document_id_for(&transient, &id2, DEPARTED_LABEL, &BTreeMap::new())
                .unwrap_err()
                .is_transient()
        );
    }

    #[tokio::test]
    async fn should_resolve_departed_dpns_names_across_network_and_persistence_failures() {
        let (doc, id, other) = (
            Identifier::from([0xA1; 32]),
            Identifier::from([0xA2; 32]),
            Identifier::from([0xA7; 32]),
        );

        // 1. Network failure retries with persisted id; absent resolves / retries / fails + heals
        let w =
            mirror_backed_identity_wallet(Arc::new(MirrorPersister::hydrated(vec![mirrored_row(
                doc, id,
            )])))
            .await;
        let res = w
            .resolve_departed_name(&id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
            .await;
        assert!(
            matches!(res.resolution, DepartureResolution::Retry)
                && res.summary.document_id == Some(doc)
        );

        let w = mirror_backed_identity_wallet_with_sdk(
            Arc::new(MirrorPersister::hydrated(vec![mirrored_row(doc, id)])),
            mock_sdk_answering_dpns_domain_query(DEPARTED_LABEL, Documents::new()).await,
        )
        .await;
        let res = w
            .resolve_departed_name(&id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
            .await;
        assert!(
            matches!(res.resolution, DepartureResolution::Resolved)
                && res.remove_document_id == Some(doc)
        );

        for (kind, expect_retry) in [
            (PersistenceErrorKind::Transient, true),
            (PersistenceErrorKind::Fatal, false),
        ] {
            let m = Arc::new(MirrorPersister::hydrated_but_failing(
                vec![mirrored_row(doc, id)],
                kind,
            ));
            let w = mirror_backed_identity_wallet_with_sdk(
                Arc::clone(&m),
                mock_sdk_answering_dpns_domain_query(DEPARTED_LABEL, Documents::new()).await,
            )
            .await;
            let res = w
                .resolve_departed_name(&id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
                .await;
            assert!(if expect_retry {
                matches!(res.resolution, DepartureResolution::Retry)
            } else {
                matches!(res.resolution, DepartureResolution::Failed(ref e) if !e.is_transient())
            });
            assert_eq!(
                (res.remove_document_id, res.summary.document_id),
                (None, None)
            );
            m.heal();
            let healed = w
                .resolve_departed_name(&id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
                .await;
            assert!(
                matches!(healed.resolution, DepartureResolution::Resolved)
                    && healed.remove_document_id == Some(doc)
            );
        }

        // Fatal error deferred when history fetch fails; re-registration retires prior incarnation
        let live_docs = Documents::from([(doc, Some(listed_domain_document(doc, other, None)))]);
        let w = mirror_backed_identity_wallet_with_sdk(
            Arc::new(MirrorPersister::hydrated_but_failing(
                vec![mirrored_row(doc, id)],
                PersistenceErrorKind::Fatal,
            )),
            mock_sdk_answering_dpns_domain_query(DEPARTED_LABEL, live_docs).await,
        )
        .await;
        let res = w
            .resolve_departed_name(&id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
            .await;
        assert!(
            matches!(res.resolution, DepartureResolution::Retry)
                && res.summary.document_id == Some(doc)
        );

        let (prior, repl, tx_id) = (
            Identifier::from([0xC1; 32]),
            Identifier::from([0xC3; 32]),
            Identifier::from([0xD5; 32]),
        );
        let repl_docs = Documents::from([(repl, Some(listed_domain_document(repl, other, None)))]);
        let transfers = Documents::from([(
            tx_id,
            Some(transfer_history_document(tx_id, id, other, 900)),
        )]);
        for (txs, classified) in [(Documents::new(), false), (transfers, true)] {
            let m = Arc::new(MirrorPersister::hydrated_but_failing(
                vec![mirrored_row(prior, id)],
                PersistenceErrorKind::Fatal,
            ));
            let w = mirror_backed_identity_wallet_with_sdk(
                Arc::clone(&m),
                sdk_with_dpns_domain_history(
                    DEPARTED_LABEL,
                    repl_docs.clone(),
                    repl,
                    Documents::new(),
                    txs,
                )
                .await,
            )
            .await;
            let failed = w
                .resolve_departed_name(&id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
                .await;
            assert!(
                matches!(failed.resolution, DepartureResolution::Failed(_))
                    && failed.remove_document_id.is_none()
                    && failed.entry.is_none()
            );
            m.heal();
            let resolved = w
                .resolve_departed_name(&id, DEPARTED_LABEL, &BTreeMap::new(), 1_000)
                .await;
            assert!(
                matches!(resolved.resolution, DepartureResolution::Resolved)
                    && resolved.remove_document_id == Some(prior)
            );
            if classified {
                assert_eq!(
                    (
                        resolved.summary.status,
                        resolved.entry.as_ref().unwrap().document_id
                    ),
                    (Some(DpnsNameSaleStatus::Transferred { to: other }), repl)
                );
            } else {
                assert!(resolved.summary.document_id == Some(prior) && resolved.entry.is_none());
            }
        }
    }

    #[tokio::test]
    async fn should_sync_dpns_marketplace_departures_and_fence_stale_generations() {
        // 2. Sync terminal failure + heal + pruned-label discovery
        let (doc_b, id_b) = (Identifier::from([0xB1; 32]), Identifier::from([0xB2; 32]));
        let mirror = Arc::new(MirrorPersister::hydrated_but_failing(
            vec![mirrored_row(doc_b, id_b)],
            PersistenceErrorKind::Fatal,
        ));
        let w = mirror_backed_identity_wallet_with_sdk(
            Arc::clone(&mirror),
            sdk_for_departed_identity_sync(&id_b, DEPARTED_LABEL).await,
        )
        .await;
        w.write_wallet_info(|info| {
            info.identity_manager
                .add_identity(identity_with_keys(id_b, []), 0, w.wallet_id, &w.persister)
                .unwrap();
            info.identity_manager
                .wallet_identity_mut(&w.wallet_id, &id_b)
                .unwrap()
                .dpns_names
                .push(DpnsNameInfo {
                    label: DEPARTED_LABEL.into(),
                    acquired_at: Some(500),
                });
        })
        .await
        .unwrap();
        let s = w.sync_dpns_marketplace().await.unwrap();
        assert_eq!(
            (
                s.departures_failed.len(),
                s.departures_failed[0].identity_id,
                s.departures_failed[0].label.as_str()
            ),
            (1, id_b, DEPARTED_LABEL)
        );
        assert!(
            s.is_empty_delta()
                && dpns_labels(&w, &id_b).await == vec![DEPARTED_LABEL]
                && mirror.stored_dpns_removals().is_empty()
                && w.lock_sync_progress().unwrap().get(&id_b).is_none()
        );
        mirror.heal();
        let h = w.sync_dpns_marketplace().await.unwrap();
        assert!(
            h.departures_failed.is_empty()
                && h.names_departed.len() == 1
                && h.names_departed[0].document_id == Some(doc_b)
        );
        assert!(
            dpns_labels(&w, &id_b).await.is_empty() && mirror.stored_dpns_removals() == vec![doc_b]
        );

        let (doc2, id2) = (Identifier::from([0xC1; 32]), Identifier::from([0xC2; 32]));
        let row2 = mirrored_row(doc2, id2);
        let m2 = Arc::new(MirrorPersister::hydrated(vec![row2.clone()]));
        let w2 = mirror_backed_identity_wallet_with_sdk(
            Arc::clone(&m2),
            sdk_for_departed_identity_sync(&id2, DEPARTED_LABEL).await,
        )
        .await;
        w2.write_wallet_info(|info| {
            info.identity_manager
                .add_identity(identity_with_keys(id2, []), 0, w2.wallet_id, &w2.persister)
                .unwrap();
            info.dpns_name_states.insert(doc2, row2);
        })
        .await
        .unwrap();
        let s2 = w2.sync_dpns_marketplace().await.unwrap();
        assert!(
            s2.names_departed.len() == 1
                && s2.names_departed[0].document_id == Some(doc2)
                && m2.stored_dpns_removals() == vec![doc2]
        );

        // 3. Replaced generation fencing + foreign-bound key skipped
        let id_e = Identifier::from([0xE4; 32]);
        let mirror = Arc::new(MirrorPersister::hydrated(vec![]));
        let w = mirror_backed_identity_wallet_with_sdk(
            Arc::clone(&mirror),
            sdk_for_departed_identity_sync(&id_e, DEPARTED_LABEL).await,
        )
        .await;
        let mut own_e = identity(
            Purpose::AUTHENTICATION,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
        );
        own_e.set_id(id_e);
        w.write_wallet_info(|info| {
            info.identity_manager
                .add_identity(own_e, 0, w.wallet_id, &w.persister)
                .unwrap();
            info.identity_manager
                .managed_identity_mut(&id_e)
                .unwrap()
                .set_dpns_names(
                    vec![DpnsNameInfo {
                        label: DEPARTED_LABEL.into(),
                        acquired_at: Some(1),
                    }],
                    &w.persister,
                );
            info.generation = Arc::new(WalletGeneration::new());
        })
        .await
        .unwrap();
        let before = mirror.store_order().len();
        assert!(matches!(
            w.sync_dpns_marketplace().await.unwrap_err(),
            PlatformWalletError::WalletNotFound(_)
        ));
        w.record_dpns_name_states(
            vec![mirrored_row(Identifier::from([0xE2; 32]), id_e)],
            vec![],
        )
        .await;
        w.remove_dpns_label(&id_e, DEPARTED_LABEL).await;
        w.add_dpns_label_if_missing(&id_e, "Bob", Some(2)).await;
        assert_eq!(mirror.store_order().len(), before);
        assert!(!w.is_wallet_identity(&id_e).await);

        let w = mirror_backed_identity_wallet(Arc::new(MirrorPersister::hydrated(vec![]))).await;
        let owner_id = Identifier::from([0xE3; 32]);
        let mut owner = identity(
            Purpose::AUTHENTICATION,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
        );
        owner.set_id(owner_id);
        let mut bound = owner.public_keys()[&1].clone();
        if let IdentityPublicKey::V0(k) = &mut bound {
            k.contract_bounds = Some(ContractBounds::SingleContract {
                id: Identifier::from([0x0E; 32]),
            });
        }
        owner.add_public_key(bound);
        w.write_wallet_info(|info| {
            info.identity_manager
                .add_identity(owner, 0, w.wallet_id, &w.persister)
                .unwrap()
        })
        .await
        .unwrap();
        let contract = dpns_contract_fixture();
        let domain = contract
            .document_type_cloned_for_name(DPNS_DOCUMENT_TYPE)
            .unwrap();
        let chosen = w
            .select_document_signing_key(
                &owner_id,
                &domain,
                SigningScope::DocumentType {
                    contract_id: contract.id(),
                    document_type_name: DPNS_DOCUMENT_TYPE,
                },
                &KeyFilter(|_| true),
            )
            .await
            .unwrap();
        assert_eq!(chosen.id(), 2);
    }

    #[tokio::test]
    async fn should_enforce_dpns_zero_price_guards_and_preserve_unavailable_signer() {
        // 4. Zero-price guards & unavailable signer preservation
        let (doc, seller, buyer) = (
            Identifier::from([0xB1; 32]),
            Identifier::from([0xB2; 32]),
            Identifier::from([0xB3; 32]),
        );
        let state =
            |p| DpnsDomainState::from_document(&listed_domain_document(doc, seller, p)).unwrap();
        let err = preflight_purchase_price(&state(None), DEPARTED_LABEL, 5_000).unwrap_err();
        assert!(
            err.payment_delivery() == PaymentDelivery::NotSent
                && matches!(err.dispatched_source(), PlatformWalletError::DocumentNotForSale { document_id } if *document_id == doc)
        );
        assert!(
            matches!(preflight_purchase_price(&state(Some(0)), DEPARTED_LABEL, 5_000).unwrap_err(), PlatformWalletError::InvalidParameter(m) if m.contains("0 credits"))
        );
        let err = preflight_purchase_price(&state(Some(7_000)), DEPARTED_LABEL, 5_000).unwrap_err();
        assert!(
            err.payment_delivery() == PaymentDelivery::NotSent
                && matches!(
                    err.dispatched_source(),
                    PlatformWalletError::DocumentPriceChanged {
                        expected: 5_000,
                        actual: 7_000,
                        ..
                    }
                )
        );
        assert!(preflight_purchase_price(&state(Some(5_000)), DEPARTED_LABEL, 5_000).is_ok());

        let signer = SimpleSigner::default();
        let w = mirror_backed_identity_wallet_with_sdk(
            Arc::new(MirrorPersister::hydrated(vec![])),
            mock_sdk_answering_dpns_domain_query(
                DEPARTED_LABEL,
                Documents::from([(doc, Some(listed_domain_document(doc, seller, Some(0))))]),
            )
            .await,
        )
        .await;
        for exp in [5_000, 0] {
            assert!(
                matches!(w.purchase_dpns_name(&buyer, DEPARTED_LABEL, exp, &signer).await.unwrap_err(), PlatformWalletError::InvalidParameter(m) if m.contains("0 credits"))
            );
        }
        let w = mirror_backed_identity_wallet_with_sdk(
            Arc::new(MirrorPersister::hydrated(vec![])),
            mock_sdk_answering_dpns_domain_query(
                DEPARTED_LABEL,
                Documents::from([(doc, Some(listed_domain_document(doc, seller, Some(5_000))))]),
            )
            .await,
        )
        .await;
        assert!(
            matches!(w.purchase_dpns_name(&buyer, DEPARTED_LABEL, 5_000, &signer).await.unwrap_err(), PlatformWalletError::IdentityNotFound(i) if i == buyer)
        );

        let w = mirror_backed_identity_wallet(Arc::new(MirrorPersister::hydrated(vec![]))).await;
        assert!(
            matches!(w.set_dpns_name_price(&seller, DEPARTED_LABEL, 0, &signer).await.unwrap_err(), PlatformWalletError::InvalidParameter(m) if m.contains("0 credits"))
        );
        assert!(!matches!(
            w.set_dpns_name_price(&seller, DEPARTED_LABEL, 1, &signer)
                .await
                .unwrap_err(),
            PlatformWalletError::InvalidParameter(_)
        ));

        let listed = listed_domain_document(doc, seller, None);
        let mut sdk = mock_sdk_answering_dpns_domain_query(
            DEPARTED_LABEL,
            Documents::from([(doc, Some(listed.clone()))]),
        )
        .await;
        sdk.mock()
            .expect_fetch(
                DocumentQuery::new(Arc::new(dpns_contract_fixture()), DPNS_DOCUMENT_TYPE)
                    .unwrap()
                    .with_document_id(&doc),
                Some(listed),
            )
            .await
            .unwrap();
        let w = mirror_backed_identity_wallet_with_sdk(
            Arc::new(MirrorPersister::hydrated(vec![])),
            sdk,
        )
        .await;
        let mut s_id = identity(
            Purpose::AUTHENTICATION,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
        );
        s_id.set_id(seller);
        w.write_wallet_info(|info| {
            info.identity_manager
                .add_identity(s_id, 0, w.wallet_id, &w.persister)
                .unwrap()
        })
        .await
        .unwrap();
        let err = w
            .set_dpns_name_price(&seller, DEPARTED_LABEL, 1_000, &lock_checking_signer(&w))
            .await
            .unwrap_err();
        assert!(
            matches!(err, PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(ref m))) if m.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX))
        );
    }

    fn fetched_username(n: u32) -> (String, Identifier) {
        let mut id = [0xE0; 32];
        id[28..].copy_from_slice(&n.to_be_bytes());
        (format!("name-{n:04}"), Identifier::from(id))
    }

    fn fetched_username_document(
        identity_id: Identifier,
        n: u32,
    ) -> (Identifier, Option<Document>) {
        let (label, id) = fetched_username(n);
        let properties = BTreeMap::from([
            (
                "normalizedLabel".to_string(),
                Value::Text(convert_to_homograph_safe_chars(&label)),
            ),
            ("label".to_string(), Value::Text(label)),
            (
                "normalizedParentDomainName".to_string(),
                Value::Text(DPNS_PARENT_DOMAIN.to_string()),
            ),
            (
                "records".to_string(),
                Value::Map(vec![(
                    Value::Text("identity".to_string()),
                    Value::Identifier(identity_id.to_buffer()),
                )]),
            ),
        ]);
        (
            id,
            Some(Document::V0(DocumentV0 {
                id,
                owner_id: identity_id,
                properties,
                revision: Some(1),
                ..Default::default()
            })),
        )
    }

    async fn sdk_answering_username_pages(
        version: &'static PlatformVersion,
        identity_id: Identifier,
        page_sizes: &[u32],
    ) -> dash_sdk::Sdk {
        let contract = Arc::new(dpns_contract_fixture());
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(version)
            .with_context_provider(
                StaticContractProvider::new().with_contract(Arc::clone(&contract)),
            )
            .build()
            .unwrap();
        let mut start_after = None;
        let mut next = 0u32;
        for &size in page_sizes {
            let range = next..next + size;
            next += size;
            let query = base_document_query(
                Arc::clone(&contract),
                DPNS_DOCUMENT_TYPE,
                vec![WhereClause {
                    field: "records.identity".to_string(),
                    operator: WhereOperator::Equal,
                    value: Value::Identifier(identity_id.to_buffer()),
                }],
                vec![],
                DPNS_USERNAMES_PAGE_LIMIT,
                start_after.map(|id: Identifier| Start::StartAfter(id.to_vec())),
            );
            let page: Documents = range
                .clone()
                .map(|n| fetched_username_document(identity_id, n))
                .collect();
            start_after = range.last().map(|n| fetched_username(n).1);
            sdk.mock()
                .expect_fetch_many::<Identifier, Document, _, Documents>(query, Some(page))
                .await
                .unwrap();
        }
        sdk
    }

    async fn wallet_watching_identity_with(
        sdk: dash_sdk::Sdk,
        known: &[&str],
    ) -> (IdentityWallet, Arc<MirrorPersister>, Identifier) {
        let id = Identifier::from(WATCHED_IDENTITY);
        let mirror = Arc::new(MirrorPersister::hydrated(Vec::new()));
        let wallet = mirror_backed_identity_wallet_with_sdk(Arc::clone(&mirror), sdk).await;
        {
            let mut wm = wallet.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet.wallet_id).unwrap();
            info.identity_manager
                .add_out_of_wallet_identity(identity_with_keys(id, []), &wallet.persister)
                .unwrap();
            info.identity_manager
                .managed_identity_mut(&id)
                .unwrap()
                .set_dpns_names(
                    known
                        .iter()
                        .map(|l| DpnsNameInfo {
                            label: l.to_string(),
                            acquired_at: Some(1),
                        })
                        .collect(),
                    &wallet.persister,
                );
        }
        (wallet, mirror, id)
    }

    async fn watched_labels(wallet: &IdentityWallet, identity_id: &Identifier) -> Vec<String> {
        wallet
            .read_managed(identity_id, |m| {
                m.dpns_names.iter().map(|n| n.label.clone()).collect()
            })
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn should_forward_complete_vs_partial_dpns_fetch_on_sync_and_refresh() {
        let limit = DPNS_USERNAMES_PAGE_LIMIT;
        let max_pages = DPNS_USERNAMES_MAX_PAGES as u32;
        let id = Identifier::from(WATCHED_IDENTITY);
        let first = fetched_username(0).0;
        let labels = |r: std::ops::Range<u32>| r.map(|n| fetched_username(n).0).collect::<Vec<_>>();

        // Short second page -> Complete (replaces watched list in 1 snapshot)
        let sdk = sdk_answering_username_pages(PlatformVersion::latest(), id, &[limit, 1]).await;
        let (wallet, mirror, id) = wallet_watching_identity_with(sdk, &["departed", &first]).await;
        let before = mirror.stored_label_lists(&id).len();
        assert_eq!(wallet.sync_dpns_names(&id).await.unwrap(), limit);
        let expected = labels(0..limit + 1);
        assert_eq!(watched_labels(&wallet, &id).await, expected);
        assert_eq!(&mirror.stored_label_lists(&id)[before..], [expected]);

        // Page budget exhausted -> Partial (only grows)
        let sdk = sdk_answering_username_pages(
            PlatformVersion::latest(),
            id,
            &vec![limit; max_pages as usize],
        )
        .await;
        let (wallet, mirror, id) = wallet_watching_identity_with(sdk, &["kept", &first]).await;
        let before = mirror.stored_label_lists(&id).len();
        assert_eq!(
            wallet.sync_dpns_names(&id).await.unwrap(),
            max_pages * limit - 1
        );
        let mut expected = vec!["kept".to_string()];
        expected.extend(labels(0..max_pages * limit));
        assert_eq!(watched_labels(&wallet, &id).await, expected);
        assert_eq!(mirror.stored_label_lists(&id).len(), before + 1);

        // PV 13 v0 lowering -> Partial after 1 full page
        let v13 = PlatformVersion::get(13).unwrap();
        let sdk = sdk_answering_username_pages(v13, id, &[limit]).await;
        let (wallet, _mirror, id) = wallet_watching_identity_with(sdk, &["kept"]).await;
        assert_eq!(wallet.sync_dpns_names(&id).await.unwrap(), limit);
        let mut expected = vec!["kept".to_string()];
        expected.extend(labels(0..limit));
        assert_eq!(watched_labels(&wallet, &id).await, expected);

        // refresh_dpns_names replaces watched list on Complete
        let sdk = sdk_answering_username_pages(PlatformVersion::latest(), id, &[2]).await;
        let (wallet, mirror, id) = wallet_watching_identity_with(sdk, &["departed", &first]).await;
        let before = mirror.stored_label_lists(&id).len();
        wallet.refresh_dpns_names().await.unwrap();
        let expected = labels(0..2);
        assert_eq!(watched_labels(&wallet, &id).await, expected);
        assert_eq!(&mirror.stored_label_lists(&id)[before..], [expected]);
    }
}
