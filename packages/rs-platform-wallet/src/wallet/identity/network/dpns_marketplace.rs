//! DPNS username marketplace: wallet-level search / sell / delist /
//! purchase / transfer orchestration, per-name trade history, and the
//! local name-state bookkeeping behind them.

use super::gated_signer::GatedSigner;
use crate::WalletResult;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use dpp::document::property_names::PRICE;
use dpp::document::{Document, DocumentV0Getters};
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::platform_value::btreemap_extensions::BTreeValueMapHelper;
use dpp::platform_value::Value;
use dpp::prelude::{DataContract, Identifier};

use dash_sdk::dapi_grpc::platform::v0::get_documents_request::get_documents_request_v0::Start;
use dash_sdk::drive::query::{OrderClause, SelectProjection, WhereClause, WhereOperator};
use dash_sdk::platform::dpns_usernames::{convert_to_homograph_safe_chars, is_contested_username};
use dash_sdk::platform::{DocumentQuery, FetchMany};

use crate::changeset::{
    DpnsNameSaleStatus, DpnsNameStateChangeSet, DpnsNameStateEntry, DpnsNameStateKey,
    IdentityChangeSet, Merge, PersistenceError, PlatformWalletChangeSet,
};
use crate::error::PlatformWalletError;
use crate::wallet::identity::types::key_storage::DpnsNameInfo;
use crate::write_evidence::Written;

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

/// Conservative fee reserve (credits) required ON TOP of the purchase price before a purchase is
/// attempted: Platform deducts the purchase amount as principal first and the processing fee must
/// fit in the remainder (`validate_fees_of_event`). The observed document-batch transition fee is
/// well under 0.0005 DASH; 0.001 DASH (1 duff = 1000 credits) keeps a ~2x margin. The actual fee is
/// metered at execution from the buyer identity's credits; this constant only gates the pre-flight,
/// it is never broadcast.
pub const DOCUMENT_TRANSITION_FEE_RESERVE_CREDITS: Credits = 100_000_000;

const DEFAULT_SEARCH_LIMIT: u32 = 25;
const SYNC_QUERY_LIMIT: u32 = 100;
const SYNC_DEPARTURE_LIMIT: usize = 25;
const HISTORY_QUERY_LIMIT: u32 = 100;

/// A DPNS `domain` document read straight off Platform, keeping the marketplace-relevant system
/// fields the SDK's `DpnsUsername` drops: the document id (the handle every trade transition needs)
/// and `$price` (the sale state).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DpnsDomainState {
    /// The domain document id — stable across transfers and purchases.
    pub document_id: Identifier,
    /// Display label (e.g. "Alice").
    pub label: String,
    /// Homograph-normalized label (e.g. "a11ce").
    pub normalized_label: String,
    /// Normalized parent domain ("dash").
    pub normalized_parent_domain_name: String,
    /// The document's `$ownerId` — the identity that owns (and may sell)
    /// the name.
    pub owner_id: Identifier,
    /// `records.identity` — the identity the name points at. The
    /// protocol rewrites this to the new owner on purchase/transfer.
    pub records_identity_id: Option<Identifier>,
    /// Listed sale price in credits (`$price`). `None` = not for sale.
    pub price: Option<Credits>,
    /// Document `$createdAt` in ms, when carried.
    pub created_at_ms: Option<u64>,
    /// Document `$updatedAt` in ms — bumps on price changes.
    pub updated_at_ms: Option<u64>,
    /// Document `$transferredAt` in ms — set on purchase/transfer.
    pub transferred_at_ms: Option<u64>,
}

impl DpnsDomainState {
    fn from_document(doc: &Document) -> WalletResult<Self> {
        let properties = doc.properties();
        let text = |key: &str| -> WalletResult<String> {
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
            // A listing on a name that left the identity is the new owner's.
            price: match status {
                DpnsNameSaleStatus::Owned => self.price,
                DpnsNameSaleStatus::Sold { .. } | DpnsNameSaleStatus::Transferred { .. } => None,
            },
            status,
            created_at_ms: self.created_at_ms,
            updated_at_ms: self.updated_at_ms,
            transferred_at_ms: self.transferred_at_ms,
            last_synced_at_ms: now_ms,
        }
    }
}

/// One event in a name's trade timeline, assembled from the Document
/// History system contract plus the domain document's own `$createdAt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DpnsNameHistoryEvent {
    pub kind: DpnsNameHistoryEventKind,
    /// Block time of the event in ms (`$createdAt` of the history
    /// document; registration uses the domain document's `$createdAt`).
    pub at_ms: u64,
    /// Block height of the event, when carried.
    pub block_height: Option<u64>,
}

/// What happened at a point in a name's trade timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DpnsNameHistoryEventKind {
    /// The domain document was registered (its `$createdAt`).
    Registered,
    /// The owner listed / re-priced the name (`priceUpdate` history doc).
    PriceSet { price: Credits },
    /// The name was purchased: `seller` received `price` credits from
    /// `buyer`, who became the owner (`purchase` history doc).
    Purchased {
        price: Credits,
        seller: Identifier,
        buyer: Identifier,
    },
    /// The name was transferred without payment — a gift/handover, or a
    /// transfer-to-self delist when `from == to` (`transfer` history doc).
    Transferred { from: Identifier, to: Identifier },
}

/// One name that left a wallet identity, observed by
/// [`IdentityWallet::sync_dpns_marketplace`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepartedDpnsName {
    pub identity_id: Identifier,
    pub label: String,
    pub document_id: Option<Identifier>,
    /// `Some(Sold { to })` or `Some(Transferred { to })` only when a direct history event names
    /// this identity as the departing party. `None` means the document was deleted or no direct
    /// event could be resolved — unknown is never reported with a fabricated counterparty.
    pub status: Option<DpnsNameSaleStatus>,
}

/// A listed-price change observed between two sync passes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DpnsPriceChange {
    pub document_id: Identifier,
    pub label: String,
    pub previous: Option<Credits>,
    pub current: Option<Credits>,
}

/// A queued departure whose resolution failed terminally this pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedDpnsDeparture {
    pub identity_id: Identifier,
    pub label: String,
    /// Rendered [`PersistenceError`] (the typed error is not cloneable).
    pub error: String,
}

/// Summary of one [`IdentityWallet::sync_dpns_marketplace`] pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DpnsMarketplaceSyncSummary {
    /// Name-state rows written this pass (owned names refreshed).
    pub names_tracked: u32,
    /// Labels newly observed on a wallet identity: `(identity, label)`.
    pub names_added: Vec<(Identifier, String)>,
    /// Names that left a wallet identity since the local snapshot.
    pub names_departed: Vec<DepartedDpnsName>,
    /// Departures whose resolution failed terminally this pass; their labels and durable rows are
    /// untouched, so a later pass retries. See [`FailedDpnsDeparture`].
    pub departures_failed: Vec<FailedDpnsDeparture>,
    /// Listed-price changes since the local snapshot.
    pub prices_changed: Vec<DpnsPriceChange>,
    /// Wall-clock ms at which the pass completed.
    pub sync_unix_ms: u64,
}

impl DpnsMarketplaceSyncSummary {
    pub fn is_empty_delta(&self) -> bool {
        self.names_added.is_empty()
            && self.names_departed.is_empty()
            && self.prices_changed.is_empty()
    }
}

/// Incremental scan state shared by every clone of one wallet handle.
#[derive(Debug, Clone, Default)]
pub(crate) struct DpnsMarketplaceSyncProgress {
    pub(crate) cursor: Option<Identifier>,
    pub(crate) seen_normalized_labels: BTreeSet<String>,
    pub(crate) pending_departures: VecDeque<DpnsNameInfo>,
}

fn departure_candidates(
    identity_id: &Identifier,
    previous_labels: &[DpnsNameInfo],
    previous_rows: &BTreeMap<DpnsNameStateKey, DpnsNameStateEntry>,
    seen_normalized_labels: &BTreeSet<String>,
) -> VecDeque<DpnsNameInfo> {
    let mut queued: BTreeSet<String> = BTreeSet::new();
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
        if seen_normalized_labels.contains(&normalized) || !queued.insert(normalized) {
            continue;
        }
        departures.push_back(name);
    }
    departures
}

fn dpns_contract_id() -> Identifier {
    dpp::data_contracts::SystemDataContract::DPNS.id()
}

fn document_history_contract_id() -> Identifier {
    dpp::data_contracts::SystemDataContract::DocumentHistory.id()
}

impl IdentityWallet {
    async fn system_contract(
        &self,
        contract_id: Identifier,
        document_type_name: &str,
    ) -> WalletResult<Arc<DataContract>> {
        self.fetch_contract_arc_for_document_op(&contract_id, document_type_name)
            .await
    }

    pub(crate) async fn dpns_contract(&self) -> WalletResult<Arc<DataContract>> {
        self.system_contract(dpns_contract_id(), DPNS_DOCUMENT_TYPE)
            .await
    }

    pub(crate) async fn document_history_contract(&self) -> WalletResult<Arc<DataContract>> {
        self.system_contract(document_history_contract_id(), HISTORY_TYPE_TRANSFER)
            .await
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn dpns_label(name: &str) -> &str {
    name.strip_suffix(".dash").unwrap_or(name)
}

/// Orders the rows of one name so the greatest is the current one: owned before departed, then the
/// latest synced, then the document id. The order `get_dpns_name_state` documents.
fn current_row_rank(entry: &DpnsNameStateEntry) -> (bool, u64, Identifier) {
    (
        matches!(entry.status, DpnsNameSaleStatus::Owned),
        entry.last_synced_at_ms,
        entry.document_id,
    )
}

/// What a trade or a sync pass changes about the wallet's names, stored together.
#[derive(Default)]
struct DpnsNameUpdate {
    entries: Vec<DpnsNameStateEntry>,
    removed: Vec<DpnsNameStateKey>,
    /// Labels of names that left the identity.
    labels_dropped: Vec<(Identifier, String)>,
    /// Labels of names the identity received.
    labels_added: Vec<(Identifier, DpnsNameInfo)>,
}

fn insert_sync_row(
    rows: &mut BTreeMap<DpnsNameStateKey, DpnsNameStateEntry>,
    entry: DpnsNameStateEntry,
) {
    let should_replace = rows
        .get(&entry.key())
        .map(|existing| {
            matches!(entry.status, DpnsNameSaleStatus::Owned)
                || !matches!(existing.status, DpnsNameSaleStatus::Owned)
        })
        .unwrap_or(true);
    if should_replace {
        rows.insert(entry.key(), entry);
    }
}

fn previous_document_id_for(
    persister: &crate::wallet::persister::WalletPersister,
    identity_id: &Identifier,
    label: &str,
    previous_rows: &BTreeMap<DpnsNameStateKey, DpnsNameStateEntry>,
) -> Result<Option<Identifier>, PersistenceError> {
    let normalized_label = convert_to_homograph_safe_chars(label);
    let in_memory = previous_rows
        .values()
        .filter(|entry| {
            entry.wallet_identity_id == *identity_id && entry.normalized_label == normalized_label
        })
        .max_by_key(|entry| current_row_rank(entry))
        .map(|entry| entry.document_id);
    if in_memory.is_some() {
        return Ok(in_memory);
    }
    Ok(persister
        .get_dpns_name_state(identity_id, &normalized_label)?
        .map(|entry| entry.document_id))
}

pub(super) fn domain_by_normalized_label_query(
    contract: Arc<DataContract>,
    normalized_label: String,
) -> DocumentQuery {
    DocumentQuery {
        select: SelectProjection::documents(),
        data_contract: contract,
        document_type_name: DPNS_DOCUMENT_TYPE.to_string(),
        where_clauses: vec![
            WhereClause {
                field: "normalizedParentDomainName".to_string(),
                operator: WhereOperator::Equal,
                value: Value::Text(DPNS_PARENT_DOMAIN.to_string()),
            },
            WhereClause {
                field: "normalizedLabel".to_string(),
                operator: WhereOperator::Equal,
                value: Value::Text(normalized_label),
            },
        ],
        time_range_clauses: vec![],
        integer_range_clauses: vec![],
        sub_queries: vec![],
        group_by: vec![],
        having: vec![],
        order_by_clauses: vec![],
        limit: 1,
        offset: None,
        start: None,
    }
}

fn history_by_source_document_query(
    contract: Arc<DataContract>,
    history_doc_type: &str,
    source_contract_id: &Identifier,
    source_document_id: &Identifier,
    start: Option<Start>,
) -> DocumentQuery {
    DocumentQuery {
        select: SelectProjection::documents(),
        data_contract: contract,
        document_type_name: history_doc_type.to_string(),
        where_clauses: vec![
            WhereClause {
                field: "dataContractId".to_string(),
                operator: WhereOperator::Equal,
                value: Value::Identifier(source_contract_id.to_buffer()),
            },
            WhereClause {
                field: "documentId".to_string(),
                operator: WhereOperator::Equal,
                value: Value::Identifier(source_document_id.to_buffer()),
            },
        ],
        time_range_clauses: vec![],
        integer_range_clauses: vec![],
        sub_queries: vec![],
        group_by: vec![],
        having: vec![],
        order_by_clauses: vec![OrderClause {
            field: "$createdAt".to_string(),
            ascending: true,
        }],
        limit: HISTORY_QUERY_LIMIT,
        offset: None,
        start,
    }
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

/// How [`IdentityWallet::resolve_departed_name`] left one queued
/// departure, and therefore what the sync loop is allowed to do with it.
#[derive(Debug)]
enum DepartureResolution {
    /// Fully resolved: the caller may drop the identity's label and
    /// apply the row deltas.
    Resolved,
    /// Transient failure (network read, history classification, or a retryable persistence read):
    /// the caller requeues the departure at the front and breaks; the next pass retries with the
    /// label and the durable row untouched.
    Retry,
    /// Terminal per-item failure: a NON-retryable persistence read failure at a point where the
    /// recovered document id is load-bearing (a confirmed-absent document's removal delta, a live
    /// history-unrelated document's choice of WHICH row departs, or a classified departure's
    /// prior-incarnation retirement), so the right deltas are unknown and will not become known by
    /// retrying. The caller MUST NOT take the successful-departure path — no label drop, no deltas,
    /// no entry in `names_departed` — because the retained label is the only trigger that lets a
    /// later pass re-detect the departure and finish the removal once the backend is repaired.
    /// Surfaced on the summary as a [`FailedDpnsDeparture`] rather than silently swallowed.
    Failed(PersistenceError),
}

struct ResolvedDepartedName {
    summary: DepartedDpnsName,
    entry: Option<DpnsNameStateEntry>,
    remove_document_id: Option<Identifier>,
    resolution: DepartureResolution,
}

impl IdentityWallet {
    /// Search DPNS names by prefix, returning full domain state (document
    /// id, owner, `$price`, timestamps) ordered by normalized label.
    pub async fn search_dpns_names_with_state(
        &self,
        prefix: &str,
        limit: Option<u32>,
        start_after: Option<Identifier>,
    ) -> WalletResult<Vec<DpnsDomainState>> {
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
        let query = DocumentQuery {
            select: SelectProjection::documents(),
            data_contract: contract,
            document_type_name: DPNS_DOCUMENT_TYPE.to_string(),
            where_clauses,
            time_range_clauses: vec![],
            integer_range_clauses: vec![],
            sub_queries: vec![],
            group_by: vec![],
            having: vec![],
            order_by_clauses: vec![OrderClause {
                field: "normalizedLabel".to_string(),
                ascending: true,
            }],
            limit: limit.unwrap_or(DEFAULT_SEARCH_LIMIT),
            offset: None,
            start: start_after.map(|id| Start::StartAfter(id.to_vec())),
        };
        self.fetch_domain_states(query).await
    }

    /// Fetch the single DPNS domain document for `name` ("alice" or
    /// "alice.dash"), or `None` when no such document is in the tree.
    pub async fn dpns_name_state(&self, name: &str) -> WalletResult<Option<DpnsDomainState>> {
        let contract = self.dpns_contract().await?;
        self.dpns_name_state_in_contract(contract, name).await
    }

    async fn dpns_name_state_in_contract(
        &self,
        contract: Arc<DataContract>,
        name: &str,
    ) -> WalletResult<Option<DpnsDomainState>> {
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

    /// Fetch the domain documents associated with `identity_id` via the `records.identity` index
    /// (the only identity-keyed index; the protocol rewrites `records.identity` to the new owner on
    /// purchase/transfer, so this stays authoritative across sales). `None` drains every server
    /// page; `Some(n)` returns at most `n` documents while still respecting the server's per-page
    /// limit.
    pub async fn dpns_domain_states_for_identity(
        &self,
        identity_id: &Identifier,
        limit: Option<u32>,
    ) -> WalletResult<Vec<DpnsDomainState>> {
        if limit == Some(0) {
            return Ok(Vec::new());
        }
        let contract = self.dpns_contract().await?;
        let maximum = limit.map(|value| value as usize);
        let mut states = Vec::new();
        let mut cursor: Option<Identifier> = None;

        loop {
            let remaining = maximum.map(|value| value.saturating_sub(states.len()));
            let page_limit = remaining
                .map(|value| value.min(SYNC_QUERY_LIMIT as usize))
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

            if complete || maximum.is_some_and(|value| states.len() >= value) {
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

    /// Fetch exactly one identity-owned DPNS page. The returned cursor is retained by marketplace
    /// sync so one pass never drains an unbounded document set.
    async fn dpns_domain_states_page(
        &self,
        contract: Arc<DataContract>,
        identity_id: &Identifier,
        start_after: Option<Identifier>,
        page_limit: u32,
    ) -> WalletResult<(Vec<DpnsDomainState>, Option<Identifier>, bool)> {
        let query = DocumentQuery {
            select: SelectProjection::documents(),
            data_contract: contract,
            document_type_name: DPNS_DOCUMENT_TYPE.to_string(),
            where_clauses: vec![WhereClause {
                field: "records.identity".to_string(),
                operator: WhereOperator::Equal,
                value: Value::Identifier(identity_id.to_buffer()),
            }],
            time_range_clauses: vec![],
            integer_range_clauses: vec![],
            sub_queries: vec![],
            group_by: vec![],
            having: vec![],
            order_by_clauses: vec![],
            limit: page_limit,
            offset: None,
            start: start_after.map(|id| Start::StartAfter(id.to_vec())),
        };
        let documents = Document::fetch_many(&self.core.sdk, query).await.map_err(
            PlatformWalletError::identity_failure("Failed to fetch DPNS domain documents"),
        )?;
        let page_len = documents.len();
        let next_cursor = documents.keys().last().copied();
        let states = documents
            .into_iter()
            .filter_map(|(_, document)| document)
            .map(|document| DpnsDomainState::from_document(&document))
            .collect::<Result<Vec<_>, _>>()?;
        let complete = page_len < page_limit as usize;
        if !complete && next_cursor.is_none() {
            return Err(PlatformWalletError::InvalidIdentityData(
                "full DPNS identity query page did not provide a pagination cursor".to_string(),
            ));
        }
        Ok((states, next_cursor, complete))
    }

    /// The tracked marketplace rows (owned names with sale state, plus retained
    /// `Sold`/`Transferred` rows), optionally filtered to one wallet identity.
    ///
    /// **Session-scoped.** This map starts EMPTY on every process start
    /// and is repopulated by the first
    /// [`sync_dpns_marketplace`](Self::sync_dpns_marketplace) pass; the
    /// wallet load path does not rehydrate it. That mirrors the
    /// invitations store — `SqlitePersister`'s `WALLET_RESTORE` attests
    /// the Core wallet snapshot only, and its `load()` rebuilds neither
    /// this map nor invitations. The durable
    /// copy a host should render after a restart is the persister mirror
    /// (Swift `PersistentDPNSName`), which the changeset feeds; treat an
    /// empty return here as "not synced yet", never as "no names".
    pub async fn local_dpns_name_states(
        &self,
        identity_id: Option<&Identifier>,
    ) -> WalletResult<Vec<DpnsNameStateEntry>> {
        let info = self.core.ledger().read().await?;
        Ok(info
            .dpns_name_states
            .values()
            .filter(|entry| identity_id.is_none_or(|id| entry.wallet_identity_id == *id))
            .cloned()
            .collect())
    }

    async fn fetch_domain_states(
        &self,
        query: DocumentQuery,
    ) -> WalletResult<Vec<DpnsDomainState>> {
        let documents = Document::fetch_many(&self.core.sdk, query).await.map_err(
            PlatformWalletError::identity_failure("Failed to fetch DPNS domain documents"),
        )?;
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
    ) -> WalletResult<DpnsDomainState> {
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
                .core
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

    async fn record_dpns_name_states(
        &self,
        entries: Vec<DpnsNameStateEntry>,
        removed: Vec<DpnsNameStateKey>,
    ) {
        self.record_dpns_names(DpnsNameUpdate {
            entries,
            removed,
            ..Default::default()
        })
        .await;
    }

    /// Apply `update` and store it as one changeset, so a host never holds a label dropped without
    /// the row that says where the name went. Rows of an identity the wallet no longer holds are
    /// left out: it may have been removed while the update was being fetched.
    ///
    /// If the store fails and the write is lost, the labels go back to what they were: the next sync finds a departure by
    /// a label that is still there, and stores an owned name again only when its label is missing.
    async fn record_dpns_names(&self, update: DpnsNameUpdate) {
        let Ok(mut info) = self.core.ledger().write().await else {
            return;
        };
        let wallet_id = &self.core.wallet_id;
        let mut names_before = BTreeMap::new();
        let mut identities = IdentityChangeSet::default();
        for (identity_id, label) in update.labels_dropped {
            let Some(managed) = info
                .identity_manager
                .wallet_identity_mut(wallet_id, &identity_id)
            else {
                continue;
            };
            let before = managed.dpns_names.clone();
            managed.dpns_names.retain(|name| name.label != label);
            if managed.dpns_names.len() != before.len() {
                names_before.entry(identity_id).or_insert(before);
                identities.merge(managed.snapshot_changeset());
            }
        }
        for (identity_id, name) in update.labels_added {
            let Some(managed) = info
                .identity_manager
                .wallet_identity_mut(wallet_id, &identity_id)
            else {
                continue;
            };
            if managed.dpns_names.iter().all(|n| n.label != name.label) {
                names_before
                    .entry(identity_id)
                    .or_insert_with(|| managed.dpns_names.clone());
                managed.dpns_names.push(name);
                identities.merge(managed.snapshot_changeset());
            }
        }
        let rows = DpnsNameStateChangeSet {
            names: update
                .entries
                .into_iter()
                .filter(|entry| {
                    info.identity_manager
                        .wallet_identity(wallet_id, &entry.wallet_identity_id)
                        .is_some()
                })
                .map(|entry| (entry.key(), entry))
                .collect(),
            removed: update.removed.into_iter().collect(),
        };
        if rows.is_empty() && identities.is_empty() {
            return;
        }
        info.dpns_name_states.extend(rows.names.clone());
        for key in &rows.removed {
            info.dpns_name_states.remove(key);
        }
        let changeset = PlatformWalletChangeSet {
            identities: (!identities.is_empty()).then_some(identities),
            dpns_name_states: (!rows.is_empty()).then_some(rows),
            ..Default::default()
        };
        if let Err(e) = self.persister.store_or_owe(changeset) {
            tracing::error!("Failed to persist DPNS names: {e}");
            // Stored later: an identity snapshot with the old labels would land over it.
            if e.is_reissuable() {
                return;
            }
            for (identity_id, names) in names_before {
                if let Some(managed) = info
                    .identity_manager
                    .wallet_identity_mut(wallet_id, &identity_id)
                {
                    managed.dpns_names = names;
                }
            }
        }
    }

    /// Record a confirmed purchase or transfer of `state` from `from` to `to` for whichever side
    /// is an identity of this wallet: the label moves, `from` keeps a row with the `departed`
    /// status and `to` gets an owned one.
    async fn record_dpns_handover(
        &self,
        state: &DpnsDomainState,
        from: &Identifier,
        to: &Identifier,
        departed: DpnsNameSaleStatus,
    ) {
        let now = now_ms();
        self.record_dpns_names(DpnsNameUpdate {
            entries: vec![
                state.to_entry(*from, departed, now),
                state.to_entry(*to, DpnsNameSaleStatus::Owned, now),
            ],
            removed: vec![],
            labels_dropped: vec![(*from, state.label.clone())],
            labels_added: vec![(
                *to,
                DpnsNameInfo {
                    label: state.label.clone(),
                    acquired_at: state.transferred_at_ms.or(Some(now)),
                },
            )],
        })
        .await;
    }

    async fn add_dpns_label_if_missing(
        &self,
        identity_id: &Identifier,
        label: &str,
        acquired_at: Option<u64>,
    ) {
        let Ok(mut info) = self.core.ledger().write().await else {
            return;
        };
        let Some(managed) = info
            .identity_manager
            .wallet_identity_mut(&self.core.wallet_id, identity_id)
        else {
            return;
        };
        if managed.dpns_names.iter().any(|n| n.label == label) {
            return;
        }
        managed.add_dpns_name(
            DpnsNameInfo {
                label: label.to_string(),
                acquired_at,
            },
            &self.persister,
        );
    }

    pub(super) fn removed_while_signing<S: ?Sized>(
        &self,
        gated: &GatedSigner<'_, S, crate::broadcaster::SpvBroadcaster>,
        error: PlatformWalletError,
    ) -> PlatformWalletError {
        if gated.removed() {
            PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.core.wallet_id))
        } else {
            error
        }
    }

    async fn is_wallet_identity(&self, identity_id: &Identifier) -> bool {
        self.core
            .ledger()
            .read()
            .await
            .map(|info| {
                info.identity_manager
                    .wallet_identity(&self.core.wallet_id, identity_id)
                    .is_some()
            })
            .unwrap_or(false)
    }

    /// Best-effort identity refresh after a trade moved credits or ownership: failures are logged,
    /// never propagated — the trade already executed on Platform and must be reported as such.
    async fn refresh_identity_after_trade(&self, identity_id: &Identifier, context: &str) {
        if let Err(e) = self.refresh_identity(identity_id, None).await {
            tracing::warn!(
                identity = %identity_id,
                "post-{context} identity refresh failed (will self-heal on next sync): {e}"
            );
        }
    }

    /// List (or re-price) `name` for sale at `price` credits.
    ///
    /// Pre-flight: `price` must be non-zero (see below); the name must resolve to a domain document
    /// owned by `owner_identity_id` (typed contested/not-found errors otherwise). The signing key
    /// is auto-selected on the owner. On success the local sale state is persisted from the
    /// confirmed document and the updated state returned, with what the wait for the price
    /// update established (`WriteStep::DocumentSetPrice`: the name is a document).
    pub async fn set_dpns_name_price<S>(
        &self,
        owner_identity_id: &Identifier,
        name: &str,
        price: Credits,
        signer: &S,
    ) -> WalletResult<Written<DpnsDomainState>>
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
        let _operation = self.operations.dpns_operation_gate.lock().await;
        let contract = self.dpns_contract().await?;
        let state = self
            .fetch_dpns_domain_state_required(&contract, name)
            .await?;
        if state.owner_id != *owner_identity_id {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "DPNS name {name:?} is owned by {}, not by {owner_identity_id}",
                state.owner_id
            )));
        }
        let gated = GatedSigner::new(signer, self);
        let Written {
            value: confirmed,
            evidence,
        } = self
            .set_document_price_in_contract(
                owner_identity_id,
                contract,
                DPNS_DOCUMENT_TYPE,
                &state.document_id,
                price,
                None,
                &gated,
            )
            .await
            .map_err(|error| self.removed_while_signing(&gated, error))?;
        let confirmed_state = DpnsDomainState::from_document(&confirmed)?;
        self.record_dpns_name_states(
            vec![confirmed_state.to_entry(*owner_identity_id, DpnsNameSaleStatus::Owned, now_ms())],
            vec![],
        )
        .await;
        Ok(Written {
            value: confirmed_state,
            evidence,
        })
    }

    /// Delist `name` — a transfer to the owner's own identity, which consensus strips `$price` from
    /// while leaving ownership unchanged (DPNS has no dedicated remove-price transition and
    /// `documentsMutable=false` rules out a replace). The evidence is the transfer's
    /// (`WriteStep::DocumentTransfer`).
    pub async fn delist_dpns_name<S>(
        &self,
        owner_identity_id: &Identifier,
        name: &str,
        signer: &S,
    ) -> WalletResult<Written<DpnsDomainState>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let _operation = self.operations.dpns_operation_gate.lock().await;
        let contract = self.dpns_contract().await?;
        let state = self
            .fetch_dpns_domain_state_required(&contract, name)
            .await?;
        if state.owner_id != *owner_identity_id {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "DPNS name {name:?} is owned by {}, not by {owner_identity_id}",
                state.owner_id
            )));
        }
        if state.price.is_none() {
            return Err(PlatformWalletError::DocumentNotForSale {
                document_id: state.document_id,
            }
            .before_dispatch());
        }
        let gated = GatedSigner::new(signer, self);
        let Written {
            value: confirmed,
            evidence,
        } = self
            .transfer_document_in_contract(
                owner_identity_id,
                contract,
                DPNS_DOCUMENT_TYPE,
                &state.document_id,
                owner_identity_id,
                None,
                &gated,
            )
            .await
            .map_err(|error| self.removed_while_signing(&gated, error))?;
        let confirmed_state = DpnsDomainState::from_document(&confirmed)?;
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
        Ok(Written {
            value: confirmed_state,
            evidence,
        })
    }

    /// Transfer `name` to `recipient_id` (gift / off-market handover).
    /// Consensus strips any `$price` on transfer, so this also delists. The evidence is the
    /// transfer's (`WriteStep::DocumentTransfer`).
    pub async fn transfer_dpns_name<S>(
        &self,
        owner_identity_id: &Identifier,
        name: &str,
        recipient_id: &Identifier,
        signer: &S,
    ) -> WalletResult<Written<DpnsDomainState>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let _operation = self.operations.dpns_operation_gate.lock().await;
        if recipient_id == owner_identity_id {
            return Err(PlatformWalletError::InvalidParameter(
                "transfer recipient is the current owner — use delist_dpns_name for a \
                 transfer-to-self delist"
                    .to_string(),
            ));
        }
        let contract = self.dpns_contract().await?;
        let state = self
            .fetch_dpns_domain_state_required(&contract, name)
            .await?;
        if state.owner_id != *owner_identity_id {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "DPNS name {name:?} is owned by {}, not by {owner_identity_id}",
                state.owner_id
            )));
        }
        let gated = GatedSigner::new(signer, self);
        let Written {
            value: confirmed,
            evidence,
        } = self
            .transfer_document_in_contract(
                owner_identity_id,
                contract,
                DPNS_DOCUMENT_TYPE,
                &state.document_id,
                recipient_id,
                None,
                &gated,
            )
            .await
            .map_err(|error| self.removed_while_signing(&gated, error))?;
        let confirmed_state = DpnsDomainState::from_document(&confirmed)?;
        self.record_dpns_handover(
            &confirmed_state,
            owner_identity_id,
            recipient_id,
            DpnsNameSaleStatus::Transferred { to: *recipient_id },
        )
        .await;
        Ok(Written {
            value: confirmed_state,
            evidence,
        })
    }

    /// Purchase `name` at exactly `expected_price` credits (the price the
    /// user confirmed) for `purchaser_identity_id`. The evidence is the purchase's
    /// (`WriteStep::DocumentPurchase`).
    ///
    /// The broadcast transition carries `expected_price` — NEVER the re-read price — so a listing
    /// change between pre-flight and broadcast is rejected by consensus (code 40109) and surfaces
    /// as the same typed `DocumentPriceChanged`, unwrapped (`MaybeSent`).
    pub async fn purchase_dpns_name<S>(
        &self,
        purchaser_identity_id: &Identifier,
        name: &str,
        expected_price: Credits,
        signer: &S,
    ) -> WalletResult<Written<DpnsDomainState>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let _operation = self.operations.dpns_operation_gate.lock().await;
        let contract = self.dpns_contract().await?;
        let state = self
            .fetch_dpns_domain_state_required(&contract, name)
            .await?;
        if state.owner_id == *purchaser_identity_id {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "identity {purchaser_identity_id} already owns DPNS name {name:?}"
            )));
        }
        preflight_purchase_price(&state, name, expected_price)?;
        let available = {
            let info = self.core.ledger().read().await?;
            info.identity_manager
                .wallet_identity(&self.core.wallet_id, purchaser_identity_id)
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
        let gated = GatedSigner::new(signer, self);
        let Written {
            value: (confirmed, seller_id),
            evidence,
        } = self
            .purchase_document_in_contract(
                contract,
                DPNS_DOCUMENT_TYPE,
                &state.document_id,
                purchaser_identity_id,
                expected_price,
                None,
                &gated,
            )
            .await
            .map_err(|error| self.removed_while_signing(&gated, error))?;
        let confirmed_state = DpnsDomainState::from_document(&confirmed)?;

        self.record_dpns_handover(
            &confirmed_state,
            &seller_id,
            purchaser_identity_id,
            DpnsNameSaleStatus::Sold {
                to: *purchaser_identity_id,
            },
        )
        .await;
        self.refresh_identity_after_trade(purchaser_identity_id, "purchase (buyer)")
            .await;

        if self.is_wallet_identity(&seller_id).await {
            self.refresh_identity_after_trade(&seller_id, "purchase (seller)")
                .await;
        }
        Ok(Written {
            value: confirmed_state,
            evidence,
        })
    }

    /// The trade timeline of `name`: registration, price changes, purchases (with price +
    /// counterparties), and transfers — read from the Document History system contract's
    /// `priceUpdate` / `purchase` / `transfer` documents (`byDocument` index), merged and ordered
    /// by block time ascending.
    pub async fn dpns_name_history(&self, name: &str) -> WalletResult<Vec<DpnsNameHistoryEvent>> {
        let contract = self.dpns_contract().await?;
        let live = self
            .dpns_name_state_in_contract(Arc::clone(&contract), name)
            .await?;
        let (document_id, registered_at_ms) = match &live {
            Some(state) => (state.document_id, state.created_at_ms),
            None => {
                let normalized = convert_to_homograph_safe_chars(dpns_label(name));
                let local = self
                    .local_dpns_name_states(None)
                    .await?
                    .into_iter()
                    .filter(|entry| entry.normalized_label == normalized)
                    .max_by_key(current_row_rank);
                match local {
                    Some(entry) => (entry.document_id, entry.created_at_ms),
                    None => match self.fetch_dpns_domain_state_required(&contract, name).await {
                        Ok(state) => (state.document_id, state.created_at_ms),
                        Err(e) => return Err(e),
                    },
                }
            }
        };
        self.dpns_document_history(&document_id, registered_at_ms)
            .await
    }

    /// History timeline for a known domain `document_id`. See
    /// [`Self::dpns_name_history`].
    pub async fn dpns_document_history(
        &self,
        document_id: &Identifier,
        registered_at_ms: Option<u64>,
    ) -> WalletResult<Vec<DpnsNameHistoryEvent>> {
        let dpns_contract_id = dpns_contract_id();
        let mut events: Vec<DpnsNameHistoryEvent> = Vec::new();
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
            let docs = self
                .fetch_history_documents(&dpns_contract_id, document_id, doc_type)
                .await?;
            for doc in docs {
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
    ) -> WalletResult<Vec<Document>> {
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
            let documents = Document::fetch_many(&self.core.sdk, query)
                .await
                .map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to fetch {history_doc_type} history documents: {e}"
                    ))
                })?;
            let page_len = documents.len();
            let last_id = documents.keys().last().copied();
            all_documents.extend(documents.into_iter().filter_map(|(_, document)| document));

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

    /// One marketplace sync pass over every identity in this wallet: refreshes owned-name rows
    /// (price/sale state), adds newly observed names to the legacy label list, detects names that
    /// LEFT an identity (sold or transferred away — classified through the history contract),
    /// removes their labels, and refreshes the balances of identities that sold a name.
    ///
    /// All network reads happen before the wallet-manager write lock is taken; per-identity
    /// failures are logged and skipped, never aborting the pass.
    pub async fn sync_dpns_marketplace(&self) -> WalletResult<DpnsMarketplaceSyncSummary> {
        let _operation = self.operations.dpns_operation_gate.lock().await;
        self.save_owed_identity_records().await;
        let (identity_ids, labels_by_identity, previous_rows) = {
            let info = self.core.ledger().read().await?;
            let ids = info
                .identity_manager
                .wallet_identity_ids(&self.core.wallet_id);
            let labels: BTreeMap<Identifier, Vec<DpnsNameInfo>> = info
                .identity_manager
                .wallet_managed_identities(&self.core.wallet_id)
                .map(|managed| (managed.identity.id(), managed.dpns_names.clone()))
                .collect();
            (ids, labels, info.dpns_name_states.clone())
        };

        let mut summary = DpnsMarketplaceSyncSummary::default();
        let mut rows_to_write: BTreeMap<DpnsNameStateKey, DpnsNameStateEntry> = BTreeMap::new();
        let mut rows_to_remove: BTreeSet<DpnsNameStateKey> = BTreeSet::new();
        let mut labels_dropped: Vec<(Identifier, String)> = Vec::new();
        let mut sellers_to_refresh: Vec<Identifier> = Vec::new();
        let now = now_ms();
        let contract = self.dpns_contract().await?;

        for identity_id in identity_ids {
            let previous_labels = labels_by_identity
                .get(&identity_id)
                .cloned()
                .unwrap_or_default();

            let mut progress = self
                .operations
                .dpns_sync_progress
                .lock()
                .map_err(|_| {
                    PlatformWalletError::InvalidIdentityData(
                        "DPNS marketplace sync progress lock was poisoned".to_string(),
                    )
                })?
                .get(&identity_id)
                .cloned()
                .unwrap_or_default();

            if progress.pending_departures.is_empty() {
                let (states, next_cursor, complete) = match self
                    .dpns_domain_states_page(
                        Arc::clone(&contract),
                        &identity_id,
                        progress.cursor,
                        SYNC_QUERY_LIMIT,
                    )
                    .await
                {
                    Ok(page) => page,
                    Err(e) => {
                        tracing::warn!(
                            identity = %identity_id,
                            "DPNS marketplace sync: domain-state page failed, retaining cursor: {e}"
                        );
                        continue;
                    }
                };
                let owned: Vec<&DpnsDomainState> = states
                    .iter()
                    .filter(|state| state.owner_id == identity_id)
                    .collect();

                progress
                    .seen_normalized_labels
                    .extend(owned.iter().map(|state| state.normalized_label.clone()));

                for state in &owned {
                    if let Some(prev) = previous_rows.get(&(identity_id, state.document_id)) {
                        if prev.price != state.price {
                            summary.prices_changed.push(DpnsPriceChange {
                                document_id: state.document_id,
                                label: state.label.clone(),
                                previous: prev.price,
                                current: state.price,
                            });
                        }
                    }
                    insert_sync_row(
                        &mut rows_to_write,
                        state.to_entry(identity_id, DpnsNameSaleStatus::Owned, now),
                    );
                    summary.names_tracked += 1;
                }

                for state in &owned {
                    let known = previous_labels.iter().any(|name| {
                        convert_to_homograph_safe_chars(&name.label) == state.normalized_label
                    });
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
                        &previous_labels,
                        &previous_rows,
                        &progress.seen_normalized_labels,
                    );
                    progress.seen_normalized_labels.clear();
                } else {
                    progress.cursor = next_cursor;
                }
            }

            let mut departures_processed = 0;
            while departures_processed < SYNC_DEPARTURE_LIMIT {
                let Some(previous_name) = progress.pending_departures.pop_front() else {
                    break;
                };
                let resolved = self
                    .resolve_departed_name(&identity_id, &previous_name.label, &previous_rows, now)
                    .await;
                match resolved.resolution {
                    DepartureResolution::Retry => {
                        progress.pending_departures.push_front(previous_name);
                        break;
                    }
                    DepartureResolution::Failed(error) => {
                        departures_processed += 1;
                        summary.departures_failed.push(FailedDpnsDeparture {
                            identity_id,
                            label: previous_name.label,
                            error: error.to_string(),
                        });
                        continue;
                    }
                    DepartureResolution::Resolved => {}
                }
                departures_processed += 1;
                labels_dropped.push((identity_id, previous_name.label));
                if let Some(entry) = resolved.entry {
                    insert_sync_row(&mut rows_to_write, entry);
                }
                if let Some(document_id) = resolved.remove_document_id {
                    rows_to_remove.insert((identity_id, document_id));
                }
                if matches!(
                    resolved.summary.status,
                    Some(DpnsNameSaleStatus::Sold { .. })
                ) {
                    sellers_to_refresh.push(identity_id);
                }
                summary.names_departed.push(resolved.summary);
            }

            let mut sync_progress = self.operations.dpns_sync_progress.lock().map_err(|_| {
                PlatformWalletError::InvalidIdentityData(
                    "DPNS marketplace sync progress lock was poisoned".to_string(),
                )
            })?;
            if progress.cursor.is_none()
                && progress.seen_normalized_labels.is_empty()
                && progress.pending_departures.is_empty()
            {
                sync_progress.remove(&identity_id);
            } else {
                sync_progress.insert(identity_id, progress);
            }
        }

        rows_to_remove.retain(|key| !rows_to_write.contains_key(key));
        self.record_dpns_names(DpnsNameUpdate {
            entries: rows_to_write.into_values().collect(),
            removed: rows_to_remove.into_iter().collect(),
            labels_dropped,
            labels_added: vec![],
        })
        .await;
        sellers_to_refresh.sort();
        sellers_to_refresh.dedup();
        for seller in sellers_to_refresh {
            self.refresh_identity_after_trade(&seller, "marketplace sync (sold name)")
                .await;
        }
        {
            self.core.ledger().read().await?;
        }
        summary.sync_unix_ms = now_ms();
        Ok(summary)
    }

    async fn resolve_departed_name(
        &self,
        identity_id: &Identifier,
        label: &str,
        previous_rows: &BTreeMap<DpnsNameStateKey, DpnsNameStateEntry>,
        now: u64,
    ) -> ResolvedDepartedName {
        let previous_document_id =
            match previous_document_id_for(&self.persister, identity_id, label, previous_rows) {
                Ok(document_id) => Ok(document_id),
                Err(error) if error.is_transient() => {
                    tracing::warn!(
                        identity = %identity_id,
                        name = label,
                        "persisted DPNS row lookup failed transiently for a departed name; \
                         retaining the departure for the next sync pass rather than \
                         resolving it without a removal delta: {error}"
                    );
                    return ResolvedDepartedName {
                        summary: DepartedDpnsName {
                            identity_id: *identity_id,
                            label: label.to_string(),
                            document_id: None,
                            status: None,
                        },
                        entry: None,
                        remove_document_id: None,
                        resolution: DepartureResolution::Retry,
                    };
                }
                Err(error) => Err(error),
            };
        let state = match self.dpns_name_state(label).await {
            Ok(Some(state)) => state,
            Ok(None) => {
                let previous_document_id = match previous_document_id {
                    Ok(document_id) => document_id,
                    Err(error) => {
                        tracing::warn!(
                            identity = %identity_id,
                            name = label,
                            "persisted DPNS row lookup failed unrecoverably for a departed \
                             name whose domain document is confirmed absent; preserving the \
                             label and any durable row rather than resolving the departure \
                             without a removal delta: {error}"
                        );
                        return ResolvedDepartedName {
                            summary: DepartedDpnsName {
                                identity_id: *identity_id,
                                label: label.to_string(),
                                document_id: None,
                                status: None,
                            },
                            entry: None,
                            remove_document_id: None,
                            resolution: DepartureResolution::Failed(error),
                        };
                    }
                };
                return ResolvedDepartedName {
                    summary: DepartedDpnsName {
                        identity_id: *identity_id,
                        label: label.to_string(),
                        document_id: previous_document_id,
                        status: None,
                    },
                    entry: None,
                    remove_document_id: previous_document_id,
                    resolution: DepartureResolution::Resolved,
                };
            }
            Err(error) => {
                tracing::warn!(
                    identity = %identity_id,
                    name = label,
                    "DPNS departed-name lookup failed; retaining local state for retry: {error}"
                );
                return ResolvedDepartedName {
                    summary: DepartedDpnsName {
                        identity_id: *identity_id,
                        label: label.to_string(),
                        document_id: previous_document_id.ok().flatten(),
                        status: None,
                    },
                    entry: None,
                    remove_document_id: None,
                    resolution: DepartureResolution::Retry,
                };
            }
        };
        let status = match self
            .classify_departure(&state.document_id, identity_id)
            .await
        {
            Ok(status) => status,
            Err(error) => {
                tracing::warn!(
                    identity = %identity_id,
                    name = label,
                    document = %state.document_id,
                    "DPNS departure-history classification failed; retaining local state for retry: {error}"
                );
                return ResolvedDepartedName {
                    summary: DepartedDpnsName {
                        identity_id: *identity_id,
                        label: label.to_string(),
                        document_id: Some(state.document_id),
                        status: None,
                    },
                    entry: None,
                    remove_document_id: None,
                    resolution: DepartureResolution::Retry,
                };
            }
        };
        let Some(sale_status) = status else {
            let departed_document_id = match previous_document_id {
                Ok(previous_id) => previous_id.unwrap_or(state.document_id),
                // The held non-retryable persistence error turns out to
                // be load-bearing: with a live, history-unrelated
                // document on the label, WHICH row departs depends on
                // the recovered id, so resolving without it would
                // either remove the replacement's document id or orphan
                // the identity's durable row. Fail this one departure
                // exactly like the confirmed-absent branch: the label
                // and the durable row survive, the failure is surfaced
                // on the summary, and a later pass finishes the removal
                // once the backend is repaired.
                Err(error) => {
                    tracing::warn!(
                        identity = %identity_id,
                        name = label,
                        document = %state.document_id,
                        "persisted DPNS row lookup failed unrecoverably for a departed \
                         name whose label carries a live, history-unrelated domain \
                         document; preserving the label and any durable row rather \
                         than guessing which row the removal delta targets: {error}"
                    );
                    return ResolvedDepartedName {
                        summary: DepartedDpnsName {
                            identity_id: *identity_id,
                            label: label.to_string(),
                            document_id: None,
                            status: None,
                        },
                        entry: None,
                        remove_document_id: None,
                        resolution: DepartureResolution::Failed(error),
                    };
                }
            };
            return ResolvedDepartedName {
                summary: DepartedDpnsName {
                    identity_id: *identity_id,
                    label: label.to_string(),
                    document_id: Some(departed_document_id),
                    status: None,
                },
                entry: None,
                remove_document_id: Some(departed_document_id),
                resolution: DepartureResolution::Resolved,
            };
        };
        let previous_document_id = match previous_document_id {
            Ok(document_id) => document_id,
            // The recovered id decides whether a prior incarnation must
            // be retired with this entry, so the held non-retryable
            // persistence error is load-bearing here exactly as in the
            // other id-consuming branches: resolving without it could
            // orphan an unknown prior row. Fail this one departure; the
            // label and any durable row survive, and a later pass
            // completes the retirement once the backend is repaired.
            Err(error) => {
                tracing::warn!(
                    identity = %identity_id,
                    name = label,
                    document = %state.document_id,
                    "persisted DPNS row lookup failed unrecoverably for a classified \
                     departure; preserving the label and any prior durable row rather \
                     than resolving without knowing which incarnation to retire: {error}"
                );
                return ResolvedDepartedName {
                    summary: DepartedDpnsName {
                        identity_id: *identity_id,
                        label: label.to_string(),
                        document_id: None,
                        status: None,
                    },
                    entry: None,
                    remove_document_id: None,
                    resolution: DepartureResolution::Failed(error),
                };
            }
        };
        let remove_document_id = match previous_document_id {
            Some(document_id) if document_id != state.document_id => Some(document_id),
            _ => None,
        };
        ResolvedDepartedName {
            summary: DepartedDpnsName {
                identity_id: *identity_id,
                label: label.to_string(),
                document_id: Some(state.document_id),
                status: Some(sale_status),
            },
            entry: Some(state.to_entry(*identity_id, sale_status, now)),
            remove_document_id,
            resolution: DepartureResolution::Resolved,
        }
    }

    /// Find the latest history event whose *departing side* is the wallet
    /// identity. This is intentionally independent of the live domain's
    /// current owner: after S→A→B, S's departure must remain S→A.
    async fn classify_departure(
        &self,
        document_id: &Identifier,
        departing_identity: &Identifier,
    ) -> WalletResult<Option<DpnsNameSaleStatus>> {
        let mut candidates: Vec<(u64, DpnsNameSaleStatus)> = Vec::new();
        for document_type in [HISTORY_TYPE_PURCHASE, HISTORY_TYPE_TRANSFER] {
            let documents = self
                .fetch_history_documents(&dpns_contract_id(), document_id, document_type)
                .await?;
            for document in documents {
                match history_event_from_document(document_type, &document) {
                    Ok(event) => {
                        if let Some(candidate) =
                            direct_departure_candidate(event, departing_identity)
                        {
                            candidates.push(candidate);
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

/// Decode one Document History contract document into a timeline event. Errors on missing/mistyped
/// required fields rather than fabricating values (`priceUpdate`/`purchase` must carry `price`,
/// `transfer` must carry `toIdentityId`, all must carry `$createdAt`).
fn history_event_from_document(
    doc_type: &str,
    doc: &Document,
) -> WalletResult<DpnsNameHistoryEvent> {
    let properties = doc.properties();
    let at_ms = doc.created_at().ok_or_else(|| {
        PlatformWalletError::InvalidIdentityData(format!(
            "history document {} ({doc_type}) is missing $createdAt",
            doc.id()
        ))
    })?;
    let price = || -> WalletResult<Credits> {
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
    let identifier = |key: &str| -> WalletResult<Identifier> {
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
) -> WalletResult<()> {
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

fn required_purchase_credits(expected_price: Credits) -> WalletResult<Credits> {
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
pub(super) mod tests;
