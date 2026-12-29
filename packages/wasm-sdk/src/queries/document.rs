use crate::queries::utils::deserialize_required_query;
use crate::queries::ProofMetadataResponseWasm;
use crate::sdk::WasmSdk;
use crate::WasmSdkError;
use dash_sdk::dpp::data_contract::accessors::v0::DataContractV0Getters;
use dash_sdk::dpp::document::Document;
use dash_sdk::dpp::platform_value::Value;
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::drive::query::SelectProjection;
use dash_sdk::platform::documents::document_history_query::{
    DocumentHistoryFilter, DocumentHistoryQuery,
};
use dash_sdk::platform::documents::document_query::DocumentQuery;
use dash_sdk::platform::proto::{Proof, ResponseMetadata};
use dash_sdk::platform::Fetch;
use dash_sdk::platform::FetchMany;
use drive::query::{
    IntegerRangeGridSpec, OrderClause, TimeRangeGridSpec, TimeRangeSelector, WhereClause,
    WhereOperator,
};
use drive_proof_verifier::types::DocumentHistory;
use drive_proof_verifier::{DocumentSplitAverages, DocumentSplitCounts, DocumentSplitSums};
use js_sys::{BigInt, Map};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::sync::Arc;
use std::time::Duration;
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen::JsValue;
use wasm_dpp2::data_contract::document::DocumentWasm;
use wasm_dpp2::identifier::{IdentifierLikeJs, IdentifierWasm};
use wasm_dpp2::serialization;
use wasm_dpp2::utils::IntoWasm;

#[wasm_bindgen(typescript_custom_section)]
const DOCUMENTS_QUERY_TS: &'static str = r#"
/**
 * Supported operators for document query where clauses.
 */
export type DocumentWhereOperator =
  | '=='
  | '='
  | '>'
  | '>='
  | '<'
  | '<='
  | 'Between'
  | 'between'
  | 'BetweenExcludeBounds'
  | 'BetweenExcludeLeft'
  | 'BetweenExcludeRight'
  | 'in'
  | 'In'
  | 'startsWith'
  | 'StartsWith'
  | 'contains'
  | 'Contains'
  | 'containsAny'
  | 'ContainsAny';

/**
 * Document query filtering clause represented as [field, operator, value].
 */
export type DocumentWhereClause = [string, DocumentWhereOperator, unknown];

/**
 * Document ordering clause represented as [field, direction].
 */
export type DocumentOrderByClause = [string, 'asc' | 'desc'];

/**
 * Query parameters for retrieving documents.
 */
export interface DocumentsQuery {
  /**
   * Data contract identifier.
   */
  dataContractId: IdentifierLike

  /**
   * Document type name.
   */
  documentTypeName: string;

  /**
   * Optional filter clauses expressed as [field, operator, value].
   * @default []
   */
  where?: DocumentWhereClause[];

  /**
   * Optional sorting clauses expressed as [field, direction].
   * @default []
   */
  orderBy?: DocumentOrderByClause[];

  /**
   * Maximum number of documents to return.
   * @default 100
   */
  limit?: number;

  /**
   * Exclusive document ID to resume from.
   * @default undefined
   */
  startAfter?: IdentifierLike

  /**
   * Inclusive document ID to start from.
   * @default undefined
   */
  startAt?: IdentifierLike

  /**
   * Aggregate-query option: SQL-shaped `GROUP BY` field list. Mirrors
   * the v1 wire's `group_by: repeated string` directly. The regular
   * document fetch (`getDocuments`) refuses it: it returns the documents
   * themselves, which cannot be grouped.
   *
   * - `[]` or omitted → one ungrouped result entry, keyed by the
   *   empty string. Its value is the total count for
   *   `getDocumentsCount`, total sum for `getDocumentsSum`, or
   *   `{count, sum}` for `getDocumentsAverage`.
   * - `["<in_field>"]` where `<in_field>` matches an `In`
   *   constraint → per-`In`-value entries (PerInValue).
   * - `["<range_field>"]` where `<range_field>` matches a range
   *   constraint → per-distinct-value entries within the range
   *   (RangeDistinct).
   * - `["<in_field>", "<range_field>"]` for compound `In + range`
   *   queries → compound distinct entries.
   *
   * Entry direction comes from the first `orderBy` clause's
   * direction (which also drives walk order on the materialize +
   * prove path); set `orderBy: [["<range_field>", "asc"|"desc"]]`
   * alongside `groupBy: ["<range_field>"]` to control sort.
   * @default []
   */
  groupBy?: string[];

  /**
   * Time-range bucket selections for "trending"-style queries. Each entry
   * picks a single bucket of a timestamp field covered by a `timeRange`
   * index. For the relative selectors the server resolves the bucket from
   * the current block time and the proof verifier re-derives it from the
   * signed response metadata; `"byStart"` names the bucket absolutely, so
   * both sides read it straight from the query. Provable either way.
   * Requires protocol version 14+ (the first version whose contract
   * grammar hosts `timeRange` indexes): on a network not yet proven to run
   * it, the SDK refuses the query without sending it
   * (`ProtocolVersionNotActive`).
   *
   * - `selector: "oldest"` → the oldest still-active range (a near-full
   *   trailing window of ~`range`; best for "trending over the last window").
   * - `selector: "newest"` → the freshest started range (latest partial slice).
   * - `selector: "byStart"` → the range starting exactly at `startMs` — any
   *   window, current or historic. `startMs` is then required and must be a
   *   window start on the grid (`phase + k * step`, in milliseconds); an
   *   off-grid start is rejected rather than snapped, and an empty window
   *   is a provable empty answer. The relative selectors must not carry
   *   `startMs`.
   *
   * `grid` names one of the field's grids in the contract's own declared
   * seconds (`{ range, step, phase? }`) — required when the contract buckets
   * the field with more than one `timeRange` grid, where the bare selector
   * is ambiguous and rejected. A zero phase is spelled by omission.
   * @default []
   */
  timeRange?: {
    field: string;
    selector: "newest" | "oldest" | "byStart";
    startMs?: number;
    grid?: { range: number; step: number; phase?: number };
  }[];

  /**
   * Integer-range window selections. Each entry picks one window of an
   * integer field covered by an `integerRange` index, named by its start:
   * `start` must be a window start on the grid (`phase + k * step`, within
   * the field's integer type, or the type's minimum for a clamped bottom
   * window). An off-grid start is rejected rather than snapped, and an
   * empty window is a provable empty answer. The server and the proof
   * verifier resolve the same window from the query alone. Requires
   * protocol version 14+, as `timeRange` does.
   *
   * `start` is a number, or a decimal string for values beyond
   * `Number.MAX_SAFE_INTEGER`. `grid` names one of the field's grids
   * verbatim (`{ range, step, phase? }`) and is required when the contract
   * buckets the field with more than one `integerRange` grid.
   * @default []
   */
  integerRange?: {
    field: string;
    start: number | string;
    grid?: { range: number; step: number; phase?: number };
  }[];
}

/**
 * Query parameters for retrieving document history.
 */
export interface DocumentHistoryQuery {
  /**
   * Data contract identifier.
   */
  dataContractId: IdentifierLike

  /**
   * Document type name.
   */
  documentTypeName: string;

  /**
   * Document identifier.
   */
  documentId: IdentifierLike

  /**
   * Inclusive lower time bound. Supply at most one selector. A query without one reads a
   * page from the first retained revision, as `startAtMs: 0` does, up to `limit` entries.
   *
   * Every selector is an exact u64: a `number` is accepted only up to
   * `Number.MAX_SAFE_INTEGER`, and anything larger must be a `bigint`, since
   * JavaScript would have rounded it before the query is built.
   */
  startAtMs?: bigint | number;
  /**
   * Complete exclusive cursor returned by a previous page.
   *
   * `startAfter`, `startAtRevision` and `revision` need Platform protocol version 15.
   * Below it only `startAtMs` is served, and the others are refused before sending.
   */
  startAfter?: { timeMs: bigint | number; revision: bigint | number } | DocumentHistoryEntry;
  startAtRevision?: bigint | number;
  revision?: bigint | number;
  /** Maximum ten entries. A single revision requires limit one. */
  limit?: number;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "DocumentsQuery")]
    pub type DocumentsQueryJs;

    #[wasm_bindgen(typescript_type = "DocumentHistoryQuery")]
    pub type DocumentHistoryQueryJs;

    #[wasm_bindgen(method, getter = startAfter)]
    fn start_after(this: &DocumentHistoryQueryJs) -> JsValue;
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DocumentsQueryInput {
    pub(super) data_contract_id: IdentifierWasm,
    pub(super) document_type_name: String,
    #[serde(rename = "where", default)]
    pub(super) where_clauses: Option<Vec<JsonValue>>,
    #[serde(rename = "orderBy", default)]
    pub(super) order_by: Option<Vec<JsonValue>>,
    #[serde(default)]
    pub(super) limit: Option<u32>,
    #[serde(rename = "startAfter", default)]
    pub(super) start_after: Option<IdentifierWasm>,
    #[serde(rename = "startAt", default)]
    pub(super) start_at: Option<IdentifierWasm>,
    /// Aggregate-query option: SQL-shaped `GROUP BY` field list,
    /// mirroring the v1 wire `group_by: repeated string` field
    /// one-to-one. The regular document fetch refuses it.
    /// See the TypeScript declaration for the supported shapes.
    /// Default empty (one ungrouped aggregate result entry).
    #[serde(rename = "groupBy", default)]
    pub(super) group_by: Option<Vec<String>>,
    // Order direction for aggregate results (count, sum, average)
    // flows through the existing `orderBy` field — the first clause's
    // direction controls split-mode entry ordering and `(In + prove)`
    // walk order. No separate `orderByAscending` knob.
    /// Time-range bucket selections (`IN_TIME_RANGE`), each `{ field,
    /// selector }`. v1-only; resolved server-side from block time.
    #[serde(rename = "timeRange", default)]
    pub(super) time_range: Option<Vec<JsonValue>>,
    /// Integer-range window selections (`IN_INTEGER_RANGE`), each
    /// `{ field, start, grid? }`. v1-only; resolved from the query alone.
    #[serde(rename = "integerRange", default)]
    pub(super) integer_range: Option<Vec<JsonValue>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DocumentHistoryQueryInput {
    data_contract_id: IdentifierWasm,
    document_type_name: String,
    document_id: IdentifierWasm,
    start_at_ms: Option<u64>,
    start_after: Option<serde::de::IgnoredAny>,
    start_at_revision: Option<u64>,
    revision: Option<u64>,
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DocumentHistoryCursorInput {
    time_ms: u64,
    revision: u64,
}

fn parse_document_history_query(
    query: DocumentHistoryQueryJs,
) -> Result<DocumentHistoryQuery, WasmSdkError> {
    let input: DocumentHistoryQueryInput = deserialize_required_query(
        query.clone(),
        "Query object is required",
        "document history query",
    )?;
    let start_after = input
        .start_after
        .map(|_| parse_document_history_cursor(query.start_after()))
        .transpose()?;
    let filters = [
        input.start_at_ms.is_some(),
        start_after.is_some(),
        input.start_at_revision.is_some(),
        input.revision.is_some(),
    ];
    if filters.into_iter().filter(|present| *present).count() > 1 {
        return Err(WasmSdkError::invalid_argument(
            "at most one history filter may be given",
        ));
    }
    let filter = if let Some(time) = input.start_at_ms {
        DocumentHistoryFilter::StartAtTime(time)
    } else if let Some(cursor) = start_after {
        DocumentHistoryFilter::StartAfter {
            time_ms: cursor.time_ms,
            revision: cursor.revision,
        }
    } else if let Some(revision) = input.start_at_revision {
        DocumentHistoryFilter::StartAtRevision(revision)
    } else if let Some(revision) = input.revision {
        DocumentHistoryFilter::Revision(revision)
    } else {
        // No selector: the first page, as the Rust query API defines it.
        DocumentHistoryQuery::FIRST_PAGE_FILTER
    };
    Ok(DocumentHistoryQuery {
        data_contract_id: input.data_contract_id.into(),
        document_type_name: input.document_type_name,
        document_id: input.document_id.into(),
        filter,
        limit: input.limit,
    })
}

fn parse_document_history_cursor(
    value: JsValue,
) -> Result<DocumentHistoryCursorInput, WasmSdkError> {
    if let Ok(entry) = value.to_wasm::<DocumentHistoryEntryWasm>("DocumentHistoryEntry") {
        return Ok(DocumentHistoryCursorInput {
            time_ms: entry.time_ms,
            revision: entry.revision,
        });
    }
    serialization::from_object(value)
        .map_err(|error| WasmSdkError::invalid_argument(format!("Invalid history cursor: {error}")))
}

#[wasm_bindgen(js_name = "DocumentHistoryEntry")]
#[derive(Clone)]
pub struct DocumentHistoryEntryWasm {
    time_ms: u64,
    revision: u64,
    document: DocumentWasm,
}

wasm_dpp2::impl_wasm_type_info!(DocumentHistoryEntryWasm, DocumentHistoryEntry);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DocumentHistoryEntrySerde {
    time_ms: String,
    revision: String,
    document: JsonValue,
}

#[wasm_bindgen(js_class = DocumentHistoryEntry)]
impl DocumentHistoryEntryWasm {
    #[wasm_bindgen(getter = "timeMs")]
    pub fn time_ms(&self) -> BigInt {
        BigInt::from(self.time_ms)
    }

    #[wasm_bindgen(getter)]
    pub fn revision(&self) -> BigInt {
        BigInt::from(self.revision)
    }

    #[wasm_bindgen(getter)]
    pub fn document(&self) -> DocumentWasm {
        self.document.clone()
    }

    #[wasm_bindgen(js_name = toJSON)]
    pub fn to_json(&self) -> Result<JsValue, WasmSdkError> {
        serialization::to_json(&self.to_serde()?).map_err(WasmSdkError::from)
    }
}

impl DocumentHistoryEntryWasm {
    fn to_serde(&self) -> Result<DocumentHistoryEntrySerde, WasmSdkError> {
        Ok(DocumentHistoryEntrySerde {
            time_ms: self.time_ms.to_string(),
            revision: self.revision.to_string(),
            document: serialization::js_value_to_json(&JsValue::from(self.document.clone()))
                .map_err(WasmSdkError::from)?,
        })
    }
}

#[wasm_bindgen(js_name = "DocumentHistoryLifecycle")]
#[derive(Clone)]
pub struct DocumentHistoryLifecycleWasm {
    state: String,
    remaining_revisions: u64,
    deleted_at_ms: u64,
    erasing_started_at_ms: u64,
    erasing_from_time_ms: u64,
    erasing_from_revision: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DocumentHistoryLifecycleSerde {
    state: String,
    remaining_revisions: String,
    deleted_at_ms: String,
    erasing_started_at_ms: String,
    erasing_from_time_ms: String,
    erasing_from_revision: String,
}

#[wasm_bindgen(js_class = DocumentHistoryLifecycle)]
impl DocumentHistoryLifecycleWasm {
    /// `ACTIVE` while the document is visible to ordinary reads, `DELETED`
    /// once it has been deleted and its revisions are retained, `ERASING` once
    /// an authorized erasure has begun, `ABSENT` when nothing is left.
    #[wasm_bindgen(
        getter,
        unchecked_return_type = "\"ACTIVE\" | \"DELETED\" | \"ERASING\" | \"ABSENT\""
    )]
    pub fn state(&self) -> String {
        self.state.clone()
    }

    #[wasm_bindgen(getter = "remainingRevisions")]
    pub fn remaining_revisions(&self) -> BigInt {
        BigInt::from(self.remaining_revisions)
    }

    /// Zero unless the document has been deleted.
    #[wasm_bindgen(getter = "deletedAtMs")]
    pub fn deleted_at_ms(&self) -> BigInt {
        BigInt::from(self.deleted_at_ms)
    }

    /// Zero unless an authorized erasure has begun.
    #[wasm_bindgen(getter = "erasingStartedAtMs")]
    pub fn erasing_started_at_ms(&self) -> BigInt {
        BigInt::from(self.erasing_started_at_ms)
    }

    /// Timestamp of the newest revision retained when the erasure began.
    #[wasm_bindgen(getter = "erasingFromTimeMs")]
    pub fn erasing_from_time_ms(&self) -> BigInt {
        BigInt::from(self.erasing_from_time_ms)
    }

    /// History sequence of the newest revision retained when the erasure began.
    #[wasm_bindgen(getter = "erasingFromRevision")]
    pub fn erasing_from_revision(&self) -> BigInt {
        BigInt::from(self.erasing_from_revision)
    }

    #[wasm_bindgen(js_name = toJSON)]
    pub fn to_json(&self) -> Result<JsValue, WasmSdkError> {
        serialization::to_json(&self.to_serde()).map_err(WasmSdkError::from)
    }
}

impl DocumentHistoryLifecycleWasm {
    fn to_serde(&self) -> DocumentHistoryLifecycleSerde {
        DocumentHistoryLifecycleSerde {
            state: self.state.clone(),
            remaining_revisions: self.remaining_revisions.to_string(),
            deleted_at_ms: self.deleted_at_ms.to_string(),
            erasing_started_at_ms: self.erasing_started_at_ms.to_string(),
            erasing_from_time_ms: self.erasing_from_time_ms.to_string(),
            erasing_from_revision: self.erasing_from_revision.to_string(),
        }
    }
}

#[wasm_bindgen(js_name = "DocumentHistoryResult")]
#[derive(Clone)]
pub struct DocumentHistoryResultWasm {
    entries: Vec<DocumentHistoryEntryWasm>,
    lifecycle: Option<DocumentHistoryLifecycleWasm>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DocumentHistoryResultSerde {
    entries: Vec<DocumentHistoryEntrySerde>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lifecycle: Option<DocumentHistoryLifecycleSerde>,
}

#[wasm_bindgen(js_class = DocumentHistoryResult)]
impl DocumentHistoryResultWasm {
    #[wasm_bindgen(getter)]
    pub fn entries(&self) -> Vec<DocumentHistoryEntryWasm> {
        self.entries.clone()
    }

    /// Missing when the legacy storage generation cannot authenticate lifecycle
    /// metadata: always below Platform protocol version 15, whose history proofs
    /// carry revisions only.
    #[wasm_bindgen(getter)]
    pub fn lifecycle(&self) -> Option<DocumentHistoryLifecycleWasm> {
        self.lifecycle.clone()
    }

    #[wasm_bindgen(js_name = toJSON)]
    pub fn to_json(&self) -> Result<JsValue, WasmSdkError> {
        serialization::to_json(&self.to_serde()?).map_err(WasmSdkError::from)
    }
}

impl DocumentHistoryResultWasm {
    fn to_serde(&self) -> Result<DocumentHistoryResultSerde, WasmSdkError> {
        Ok(DocumentHistoryResultSerde {
            entries: self
                .entries
                .iter()
                .map(DocumentHistoryEntryWasm::to_serde)
                .collect::<Result<Vec<_>, _>>()?,
            lifecycle: self
                .lifecycle
                .as_ref()
                .map(DocumentHistoryLifecycleWasm::to_serde),
        })
    }

    fn from_history(
        history: DocumentHistory,
        contract_id: Identifier,
        document_type_name: &str,
    ) -> Result<Self, WasmSdkError> {
        use drive_proof_verifier::types::DocumentHistoryState;

        let entries = history
            .entries
            .into_iter()
            .map(|entry| DocumentHistoryEntryWasm {
                time_ms: entry.time_ms,
                revision: entry.revision,
                document: DocumentWasm::new(
                    entry.document,
                    contract_id,
                    document_type_name.to_owned(),
                    None,
                ),
            })
            .collect();
        Ok(Self {
            entries,
            lifecycle: history
                .lifecycle
                .map(|lifecycle| DocumentHistoryLifecycleWasm {
                    state: match lifecycle.state {
                        DocumentHistoryState::Active => "ACTIVE",
                        DocumentHistoryState::Deleted => "DELETED",
                        DocumentHistoryState::Erasing => "ERASING",
                        DocumentHistoryState::Absent => "ABSENT",
                    }
                    .to_owned(),
                    remaining_revisions: lifecycle.remaining_revisions,
                    deleted_at_ms: lifecycle.times.deleted_at_ms,
                    erasing_started_at_ms: lifecycle.times.erasing_started_at_ms,
                    erasing_from_time_ms: lifecycle.times.erasing_from_time_ms,
                    erasing_from_revision: lifecycle.times.erasing_from_revision,
                }),
        })
    }
}

pub(super) async fn build_documents_query(
    sdk: &WasmSdk,
    input: DocumentsQueryInput,
) -> Result<DocumentQuery, WasmSdkError> {
    // `group_by` on the shared input struct is applied by the callers
    // that read it, after the shared clauses.
    let DocumentsQueryInput {
        data_contract_id,
        document_type_name,
        where_clauses,
        order_by,
        limit,
        start_after,
        start_at,
        group_by: _,
        time_range,
        integer_range,
    } = input;

    let contract_id: Identifier = data_contract_id.into();

    // Fetch contract using cache
    let data_contract = sdk.get_or_fetch_contract(contract_id).await?;

    let mut query = DocumentQuery::new(data_contract, &document_type_name)?;

    query.limit = limit.unwrap_or(100);

    if let Some(start_after_id) = start_after {
        let document_id: Identifier = start_after_id.into();
        query.start = Some(
            dash_sdk::dapi_grpc::platform::v0::get_documents_request::get_documents_request_v0::Start::StartAfter(
                document_id.to_vec(),
            ),
        );
    } else if let Some(start_at_id) = start_at {
        let document_id: Identifier = start_at_id.into();
        query.start = Some(
            dash_sdk::dapi_grpc::platform::v0::get_documents_request::get_documents_request_v0::Start::StartAt(
                document_id.to_vec(),
            ),
        );
    }

    if let Some(where_values) = where_clauses {
        for clause_json in where_values.iter() {
            let where_clause = parse_where_clause(clause_json)?;
            query = query.with_where(where_clause);
        }
    }

    if let Some(time_range_values) = time_range {
        for clause_json in time_range_values.iter() {
            let (field, selector, grid) = parse_time_range_clause(clause_json)?;
            query = match grid {
                Some(grid) => query.with_time_range_grid(field, selector, grid),
                None => query.with_time_range(field, selector),
            };
        }
    }

    query = apply_integer_range_selections(query, integer_range.as_deref())?;

    if let Some(order_values) = order_by {
        for clause_json in order_values.iter() {
            let order_clause = parse_order_clause(clause_json)?;
            query = query.with_order_by(order_clause);
        }
    }

    Ok(query)
}

async fn parse_documents_query(
    sdk: &WasmSdk,
    query: DocumentsQueryJs,
) -> Result<DocumentQuery, WasmSdkError> {
    let input: DocumentsQueryInput =
        deserialize_required_query(query, "Query object is required", "documents query")?;

    // A documents select cannot be grouped. The grouping is kept so that the SDK refuses
    // it before sending, instead of the fetch quietly answering an ungrouped page.
    let group_by = input.group_by.clone().unwrap_or_default();
    Ok(build_documents_query(sdk, input)
        .await?
        .with_group_by_fields(group_by))
}

/// Parse a JS query object into a [`DocumentQuery`] configured
/// for the count surface (`select = Count`, with `group_by`
/// taken directly from the input — no implicit translation).
///
/// The JS `groupBy` field mirrors the wire's `group_by: repeated
/// string` one-to-one. Callers ask for exactly the per-group
/// shape they want; the server rejects unsupported
/// `(select, group_by, where)` combinations with
/// `QuerySyntaxError::Unsupported`.
///
/// `orderBy` clauses are consumed by `build_documents_query` and
/// stored on `DocumentQuery.order_by_clauses`, which the SDK
/// request builder serializes into the wire `order_by` field —
/// the first clause's direction controls split-mode entry
/// ordering and is load-bearing for `(In + prove)` walk
/// determinism.
async fn parse_documents_count_query(
    sdk: &WasmSdk,
    query: DocumentsQueryJs,
) -> Result<DocumentQuery, WasmSdkError> {
    let input: DocumentsQueryInput =
        deserialize_required_query(query, "Query object is required", "documents count query")?;

    let group_by = input.group_by.clone().unwrap_or_default();
    // DocumentQuery `limit: u32` uses `0` as the "unset" sentinel
    // (translated to `None` on the V1 wire's `optional uint32`).
    // `None` from the JS input maps to that sentinel.
    let limit = input.limit.unwrap_or(0);

    let base_query = build_documents_query(sdk, input).await?;

    Ok(base_query
        .with_select(SelectProjection::count_star())
        .with_group_by_fields(group_by)
        .with_limit(limit))
}

/// Parse a JS query object into a [`DocumentQuery`] configured for
/// the SUM surface (`select = Sum(field)`, with `group_by` taken
/// directly from the input). Sum analog of
/// [`parse_documents_count_query`].
///
/// `sum_property` names the integer document property to aggregate;
/// must match the doctype-level `documentsSummable` OR a per-index
/// `summable: "<prop>"` declaration covering the where-clause shape
/// (the server's index picker enforces this). Empty `sum_property`
/// is rejected here — `SUM()` with no field has no meaning.
async fn parse_documents_sum_query(
    sdk: &WasmSdk,
    query: DocumentsQueryJs,
    sum_property: &str,
) -> Result<DocumentQuery, WasmSdkError> {
    if sum_property.is_empty() {
        return Err(WasmSdkError::invalid_argument(
            "sumProperty must be a non-empty string naming the integer document property \
             to sum (matches the doctype's `documentsSummable` or a covering index's \
             `summable: \"<prop>\"`)",
        ));
    }
    let input: DocumentsQueryInput =
        deserialize_required_query(query, "Query object is required", "documents sum query")?;

    let group_by = input.group_by.clone().unwrap_or_default();
    let limit = input.limit.unwrap_or(0);

    let base_query = build_documents_query(sdk, input).await?;

    Ok(base_query
        .with_select(SelectProjection::sum(sum_property))
        .with_group_by_fields(group_by)
        .with_limit(limit))
}

/// Parse a JS query object into a [`DocumentQuery`] configured for
/// the AVG surface (`select = Avg(field)`, with `group_by` taken
/// directly from the input). Average analog of
/// [`parse_documents_count_query`].
///
/// The `sum_property` arg names the integer property to average —
/// AVG reuses the sum-tree indexes (no separate `averageable` flag
/// is needed at parse time; the server's picker pairs `summable` +
/// `countable` for the `(count, sum)` shape).
async fn parse_documents_average_query(
    sdk: &WasmSdk,
    query: DocumentsQueryJs,
    sum_property: &str,
) -> Result<DocumentQuery, WasmSdkError> {
    if sum_property.is_empty() {
        return Err(WasmSdkError::invalid_argument(
            "sumProperty must be a non-empty string naming the integer document property \
             to average (matches the doctype's `documentsSummable` / \
             `documentsAverageable`, or a covering index's `summable: \"<prop>\"`)",
        ));
    }
    let input: DocumentsQueryInput =
        deserialize_required_query(query, "Query object is required", "documents average query")?;

    let group_by = input.group_by.clone().unwrap_or_default();
    let limit = input.limit.unwrap_or(0);

    let base_query = build_documents_query(sdk, input).await?;

    Ok(base_query
        .with_select(SelectProjection::avg(sum_property))
        .with_group_by_fields(group_by)
        .with_limit(limit))
}

/// Parse JSON where clause into WhereClause
///
/// `pub(super)` so the ranked / having-range surface in
/// [`super::document_ranked`] can reuse the same `[field, operator, value]`
/// spelling a caller already learned here, rather than growing a second
/// where-clause dialect.
pub(super) fn parse_where_clause(json_clause: &JsonValue) -> Result<WhereClause, WasmSdkError> {
    let clause_array = json_clause
        .as_array()
        .ok_or_else(|| WasmSdkError::invalid_argument("where clause must be an array"))?;

    if clause_array.len() != 3 {
        return Err(WasmSdkError::invalid_argument(
            "where clause must have exactly 3 elements: [field, operator, value]",
        ));
    }

    let field = clause_array[0]
        .as_str()
        .ok_or_else(|| WasmSdkError::invalid_argument("where clause field must be a string"))?
        .to_string();

    let operator_str = clause_array[1]
        .as_str()
        .ok_or_else(|| WasmSdkError::invalid_argument("where clause operator must be a string"))?;

    let operator = match operator_str {
        "==" | "=" => WhereOperator::Equal,
        ">" => WhereOperator::GreaterThan,
        ">=" => WhereOperator::GreaterThanOrEquals,
        "<" => WhereOperator::LessThan,
        "<=" => WhereOperator::LessThanOrEquals,
        "Between" | "between" => WhereOperator::Between,
        "BetweenExcludeBounds" => WhereOperator::BetweenExcludeBounds,
        "BetweenExcludeLeft" => WhereOperator::BetweenExcludeLeft,
        "BetweenExcludeRight" => WhereOperator::BetweenExcludeRight,
        "in" | "In" => WhereOperator::In,
        "startsWith" | "StartsWith" => WhereOperator::StartsWith,
        // The elements of a typed array an index keys (protocol version 14).
        "contains" | "Contains" => WhereOperator::Contains,
        "containsAny" | "ContainsAny" => WhereOperator::ContainsAny,
        _ => {
            return Err(WasmSdkError::invalid_argument(format!(
                "Unknown operator: {}",
                operator_str
            )));
        }
    };

    // Convert JSON value to platform Value
    let value = json_to_platform_value(&clause_array[2])?;

    Ok(WhereClause {
        field,
        operator,
        value,
    })
}

/// Parse a JSON time-range clause `{ field, selector, startMs?, grid? }`
/// for [`DocumentQuery::with_time_range`] / `with_time_range_grid`.
///
/// `selector` is `"newest"`, `"oldest"`, or `"byStart"`. The relative
/// selectors resolve their window from block time and must not carry
/// `startMs`; `"byStart"` names a window absolutely — `startMs` is then
/// required and must be a window start on the grid (`phase + k * step`,
/// milliseconds), which the server validates against the contract.
///
/// `grid` is `{ range, step, phase? }` in the contract's own declared
/// seconds, naming one of the field's grids — required when the contract
/// buckets the field with more than one `timeRange` grid (the bare selector
/// is ambiguous there and the server rejects it). Like the contract grammar
/// and the wire, a zero phase is spelled by omission.
pub(super) fn parse_time_range_clause(
    json_clause: &JsonValue,
) -> Result<(String, TimeRangeSelector, Option<TimeRangeGridSpec>), WasmSdkError> {
    let object = json_clause.as_object().ok_or_else(|| {
        WasmSdkError::invalid_argument(
            "timeRange clause must be an object { field, selector, startMs?, grid? }",
        )
    })?;
    let field = object
        .get("field")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| {
            WasmSdkError::invalid_argument("timeRange clause requires a string `field`")
        })?
        .to_string();
    let selector_text = object
        .get("selector")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| {
            WasmSdkError::invalid_argument(
                "timeRange clause `selector` must be \"newest\", \"oldest\" or \"byStart\"",
            )
        })?;
    let start_ms = match object.get("startMs") {
        None | Some(JsonValue::Null) => None,
        Some(value) => Some(value.as_u64().ok_or_else(|| {
            WasmSdkError::invalid_argument(
                "timeRange clause `startMs` must be an unsigned integer millisecond timestamp",
            )
        })?),
    };
    let selector = match (selector_text, start_ms) {
        ("byStart", Some(start_ms)) => TimeRangeSelector::ByStart { start_ms },
        ("byStart", None) => {
            return Err(WasmSdkError::invalid_argument(
                "timeRange clause `selector: \"byStart\"` requires `startMs` naming the \
                 window's start (a millisecond timestamp on the grid)",
            ));
        }
        (other, start_ms) => {
            let selector = TimeRangeSelector::from_string(other).ok_or_else(|| {
                WasmSdkError::invalid_argument(
                    "timeRange clause `selector` must be \"newest\", \"oldest\" or \"byStart\"",
                )
            })?;
            if start_ms.is_some() {
                return Err(WasmSdkError::invalid_argument(
                    "timeRange clause `startMs` is only meaningful with `selector: \
                     \"byStart\"`; the relative selectors resolve their window from block \
                     time",
                ));
            }
            selector
        }
    };
    let grid = match object.get("grid") {
        None | Some(JsonValue::Null) => None,
        Some(grid_json) => {
            let grid_object = grid_json.as_object().ok_or_else(|| {
                WasmSdkError::invalid_argument(
                    "timeRange clause `grid` must be an object { range, step, phase? } in \
                     the contract's declared seconds",
                )
            })?;
            let grid_number = |key: &str| -> Result<u64, WasmSdkError> {
                grid_object
                    .get(key)
                    .and_then(JsonValue::as_u64)
                    .ok_or_else(|| {
                        WasmSdkError::invalid_argument(format!(
                            "timeRange clause `grid.{}` must be an unsigned integer of seconds, \
                         exactly as the contract declares it",
                            key
                        ))
                    })
            };
            let range_seconds = grid_number("range")?;
            let step_seconds = grid_number("step")?;
            let phase_seconds = match grid_object.get("phase") {
                None | Some(JsonValue::Null) => 0,
                Some(_) => grid_number("phase")?,
            };
            Some(TimeRangeGridSpec {
                range_seconds,
                step_seconds,
                phase_seconds,
            })
        }
    };
    Ok((field, selector, grid))
}

/// Attach integer-range window selections (`{ field, start, grid? }`) to a
/// query, for [`DocumentQuery::with_integer_range`] /
/// `with_integer_range_grid`.
pub(super) fn apply_integer_range_selections(
    mut query: DocumentQuery,
    entries: Option<&[JsonValue]>,
) -> Result<DocumentQuery, WasmSdkError> {
    for entry in entries.unwrap_or(&[]) {
        let (field, start, grid) = parse_integer_range_clause(entry)?;
        query = match grid {
            Some(grid) => query.with_integer_range_grid(field, start, grid),
            None => query.with_integer_range(field, start),
        };
    }
    Ok(query)
}

/// Parse a JSON integer-range clause `{ field, start, grid? }`.
///
/// `start` is the selected window's start: a JSON integer, or a decimal
/// string for values a JS number cannot hold exactly. Whether it is a window
/// start of the grid is the server's check (and the verifier's), since only
/// they see the contract. `grid` is `{ range, step, phase? }`, verbatim from
/// the contract's `integerRange`; a zero phase is spelled by omission.
pub(super) fn parse_integer_range_clause(
    json_clause: &JsonValue,
) -> Result<(String, Value, Option<IntegerRangeGridSpec>), WasmSdkError> {
    let object = json_clause.as_object().ok_or_else(|| {
        WasmSdkError::invalid_argument(
            "integerRange clause must be an object { field, start, grid? }",
        )
    })?;
    let field = object
        .get("field")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| {
            WasmSdkError::invalid_argument("integerRange clause requires a string `field`")
        })?
        .to_string();
    let start_error = || {
        WasmSdkError::invalid_argument(
            "integerRange clause `start` must be an integer, or a decimal string of one",
        )
    };
    let start = match object.get("start") {
        Some(JsonValue::Number(number)) => match (number.as_i64(), number.as_u64()) {
            (Some(signed), _) => Value::I64(signed),
            (None, Some(unsigned)) => Value::U64(unsigned),
            _ => return Err(start_error()),
        },
        Some(JsonValue::String(text)) => match text.parse::<i64>() {
            Ok(signed) => Value::I64(signed),
            Err(_) => Value::U64(text.parse::<u64>().map_err(|_| start_error())?),
        },
        _ => return Err(start_error()),
    };
    let grid = match object.get("grid") {
        None | Some(JsonValue::Null) => None,
        Some(grid_json) => {
            let grid_object = grid_json.as_object().ok_or_else(|| {
                WasmSdkError::invalid_argument(
                    "integerRange clause `grid` must be an object { range, step, phase? }",
                )
            })?;
            let grid_number = |key: &str| -> Result<u64, WasmSdkError> {
                grid_object
                    .get(key)
                    .and_then(JsonValue::as_u64)
                    .ok_or_else(|| {
                        WasmSdkError::invalid_argument(format!(
                            "integerRange clause `grid.{}` must be an unsigned integer, exactly \
                             as the contract declares it",
                            key
                        ))
                    })
            };
            let range = grid_number("range")?;
            let step = grid_number("step")?;
            let phase = match grid_object.get("phase") {
                None | Some(JsonValue::Null) => 0,
                Some(_) => grid_number("phase")?,
            };
            Some(IntegerRangeGridSpec { range, step, phase })
        }
    };
    Ok((field, start, grid))
}

/// Parse JSON order by clause into OrderClause
pub(super) fn parse_order_clause(json_clause: &JsonValue) -> Result<OrderClause, WasmSdkError> {
    let clause_array = json_clause
        .as_array()
        .ok_or_else(|| WasmSdkError::invalid_argument("order by clause must be an array"))?;

    if clause_array.len() != 2 {
        return Err(WasmSdkError::invalid_argument(
            "order by clause must have exactly 2 elements: [field, direction]",
        ));
    }

    let field = clause_array[0]
        .as_str()
        .ok_or_else(|| WasmSdkError::invalid_argument("order by field must be a string"))?
        .to_string();

    let direction = clause_array[1]
        .as_str()
        .ok_or_else(|| WasmSdkError::invalid_argument("order by direction must be a string"))?;

    let ascending = match direction {
        "asc" => true,
        "desc" => false,
        _ => {
            return Err(WasmSdkError::invalid_argument(
                "order by direction must be 'asc' or 'desc'",
            ));
        }
    };

    Ok(OrderClause { field, ascending })
}

/// Convert JSON value to platform Value
///
/// `pub(super)` for [`super::document_ranked`], which needs the same
/// conversion for a HAVING clause's right-hand operand.
pub(super) fn json_to_platform_value(json_val: &JsonValue) -> Result<Value, WasmSdkError> {
    match json_val {
        JsonValue::Null => Ok(Value::Null),
        JsonValue::Bool(b) => Ok(Value::Bool(*b)),
        JsonValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(Value::I64(i))
            } else if let Some(u) = n.as_u64() {
                Ok(Value::U64(u))
            } else if let Some(f) = n.as_f64() {
                Ok(Value::Float(f))
            } else {
                Err(WasmSdkError::invalid_argument("Unsupported number type"))
            }
        }
        JsonValue::String(s) => Ok(Value::Text(s.clone())),
        JsonValue::Array(arr) => {
            let values: Result<Vec<Value>, WasmSdkError> =
                arr.iter().map(json_to_platform_value).collect();
            Ok(Value::Array(values?))
        }
        JsonValue::Object(obj) => {
            let mut map = Vec::new();
            for (key, val) in obj {
                map.push((Value::Text(key.clone()), json_to_platform_value(val)?));
            }
            Ok(Value::Map(map))
        }
    }
}

fn document_history_proof_response(
    (history, metadata, proof): (DocumentHistory, ResponseMetadata, Proof),
    contract_id: Identifier,
    document_type_name: &str,
) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
    Ok(ProofMetadataResponseWasm::from_sdk_parts(
        DocumentHistoryResultWasm::from_history(history, contract_id, document_type_name)?,
        metadata,
        proof,
    ))
}

#[wasm_bindgen]
impl WasmSdk {
    #[wasm_bindgen(js_name = "getDocumentHistory")]
    pub async fn get_document_history(
        &self,
        query: DocumentHistoryQueryJs,
    ) -> Result<DocumentHistoryResultWasm, WasmSdkError> {
        let query = parse_document_history_query(query)?;
        let contract_id = query.data_contract_id;
        let document_type_name = query.document_type_name.clone();
        let contract = self.get_or_fetch_contract(contract_id).await?;
        contract
            .document_type_for_name(&document_type_name)
            .map_err(|error| {
                WasmSdkError::not_found(format!("Document type not found: {error}"))
            })?;
        let history = DocumentHistory::fetch(self.as_ref(), query)
            .await?
            .ok_or_else(|| WasmSdkError::not_found("document history response is missing"))?;
        DocumentHistoryResultWasm::from_history(history, contract_id, &document_type_name)
    }

    #[wasm_bindgen(
        js_name = "getDocumentHistoryWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<DocumentHistoryResult>"
    )]
    pub async fn get_document_history_with_proof_info(
        &self,
        query: DocumentHistoryQueryJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        let query = parse_document_history_query(query)?;
        let contract_id = query.data_contract_id;
        let document_type_name = query.document_type_name.clone();
        let contract = self.get_or_fetch_contract(contract_id).await?;
        contract
            .document_type_for_name(&document_type_name)
            .map_err(|error| {
                WasmSdkError::not_found(format!("Document type not found: {error}"))
            })?;
        let (history, metadata, proof) =
            DocumentHistory::fetch_with_metadata_and_proof(self.as_ref(), query, None).await?;
        let history = history
            .ok_or_else(|| WasmSdkError::not_found("document history response is missing"))?;
        document_history_proof_response(
            (history, metadata, proof),
            contract_id,
            &document_type_name,
        )
    }

    #[wasm_bindgen(
        js_name = "getDocuments",
        unchecked_return_type = "Map<string, Document | undefined>"
    )]
    pub async fn get_documents(&self, query: DocumentsQueryJs) -> Result<Map, WasmSdkError> {
        use dash_sdk::platform::FetchMany;
        use drive_proof_verifier::types::Documents;

        let mut query = parse_documents_query(self, query).await?;
        let contract_id = query.data_contract.id();
        let document_type_name = query.document_type_name.clone();

        let mut documents_result: Documents =
            Document::fetch_many(self.as_ref(), query.clone()).await?;
        // A cached contract the network has since updated: refetch it and run
        // the query once more against the current layout.
        if self.drop_stale_contract(&query.data_contract, documents_result.values().flatten()) {
            query.data_contract = std::sync::Arc::new(self.refresh_contract(contract_id).await?);
            documents_result = Document::fetch_many(self.as_ref(), query).await?;
        }

        let documents_map = Map::new();
        let doc_type_name = document_type_name;

        for (doc_id, doc_opt) in documents_result {
            let key: JsValue = IdentifierWasm::from(doc_id).to_base58().into();

            match doc_opt {
                Some(doc) => {
                    let wasm_doc = DocumentWasm::new(doc, contract_id, doc_type_name.clone(), None);
                    documents_map.set(&key, &JsValue::from(wasm_doc));
                }
                None => {
                    documents_map.set(&key, &JsValue::NULL);
                }
            }
        }

        Ok(documents_map)
    }

    #[wasm_bindgen(
        js_name = "getDocumentsWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<Map<string, Document | undefined>>"
    )]
    pub async fn get_documents_with_proof_info(
        &self,
        query: DocumentsQueryJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        let mut query = parse_documents_query(self, query).await?;
        let contract_id = query.data_contract.id();
        let document_type_name = query.document_type_name.clone();

        let (mut documents_result, mut metadata, mut proof) =
            Document::fetch_many_with_metadata_and_proof(self.as_ref(), query.clone(), None)
                .await?;
        if self.drop_stale_contract(&query.data_contract, documents_result.values().flatten()) {
            query.data_contract = std::sync::Arc::new(self.refresh_contract(contract_id).await?);
            (documents_result, metadata, proof) =
                Document::fetch_many_with_metadata_and_proof(self.as_ref(), query, None).await?;
        }

        let documents_map = Map::new();
        let doc_type_name = document_type_name;

        for (doc_id, doc_opt) in documents_result {
            let key: JsValue = IdentifierWasm::from(doc_id).to_base58().into();

            match doc_opt {
                Some(doc) => {
                    let wasm_doc = DocumentWasm::new(doc, contract_id, doc_type_name.clone(), None);
                    documents_map.set(&key, &JsValue::from(wasm_doc));
                }
                None => {
                    documents_map.set(&key, &JsValue::NULL);
                }
            }
        }

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            documents_map,
            metadata,
            proof,
        ))
    }

    #[wasm_bindgen(js_name = "getDocument")]
    pub async fn get_document(
        &self,
        #[wasm_bindgen(js_name = "dataContractId")] data_contract_id: IdentifierLikeJs,
        #[wasm_bindgen(js_name = "documentType")] document_type: &str,
        #[wasm_bindgen(js_name = "documentId")] document_id: IdentifierLikeJs,
    ) -> Result<Option<DocumentWasm>, WasmSdkError> {
        // Parse IDs
        let contract_id: Identifier = data_contract_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid data contract ID: {}", err))
        })?;

        let doc_id: Identifier = document_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid document ID: {}", err))
        })?;

        // Fetch the data contract (using cache)
        let data_contract = self.get_or_fetch_contract(contract_id).await?;

        // Validate document type exists
        data_contract
            .document_type_for_name(document_type)
            .map_err(|e| WasmSdkError::not_found(format!("Document type not found: {}", e)))?;

        // Create document query using the already-fetched contract
        let query = DocumentQuery::new(data_contract, document_type)?.with_document_id(&doc_id);

        // Execute query
        let document = Document::fetch(self.as_ref(), query)
            .await?
            .map(|doc| DocumentWasm::new(doc, contract_id, document_type.to_string(), None));

        Ok(document)
    }

    /// Fetch a document with the values Platform draws for it at random (`sys.random`), as
    /// soon as they can be known, which is before the next block writes them. Values given
    /// early hold once that block is committed, which writes the same ones into the document, or
    /// none at all where it cannot: fetch the document again then and compare it.
    ///
    /// Call it as soon as the document was created: asked later about one that lost its values,
    /// it can only tell if the document says when it was created (`$createdAt` or
    /// `$createdAtBlockHeight`).
    ///
    /// Fails when they cannot be read within `timeoutMs`, when the document lost them
    /// (`RandomValuesNotWritten`), and when they are not written yet and the network runs a
    /// protocol version newer than this SDK knows.
    #[wasm_bindgen(js_name = "waitForRandomValues")]
    pub async fn wait_for_random_values(
        &self,
        #[wasm_bindgen(js_name = "dataContractId")] data_contract_id: IdentifierLikeJs,
        #[wasm_bindgen(js_name = "documentType")] document_type: &str,
        #[wasm_bindgen(js_name = "documentId")] document_id: IdentifierLikeJs,
        #[wasm_bindgen(js_name = "timeoutMs")] timeout_ms: u32,
    ) -> Result<DocumentWasm, WasmSdkError> {
        let contract_id: Identifier = data_contract_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid data contract ID: {}", err))
        })?;

        let doc_id: Identifier = document_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid document ID: {}", err))
        })?;

        let data_contract = self.get_or_fetch_contract(contract_id).await?;

        let document = self
            .as_ref()
            .wait_for_random_values(
                Arc::new(data_contract),
                document_type,
                doc_id,
                // A timer of the browser takes no longer one
                Duration::from_millis(timeout_ms.min(i32::MAX as u32).into()),
                None,
            )
            .await?;

        Ok(DocumentWasm::new(
            document,
            contract_id,
            document_type.to_string(),
            None,
        ))
    }

    #[wasm_bindgen(
        js_name = "getDocumentWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<Document | undefined>"
    )]
    pub async fn get_document_with_proof_info(
        &self,
        #[wasm_bindgen(js_name = "dataContractId")] data_contract_id: IdentifierLikeJs,
        #[wasm_bindgen(js_name = "documentType")] document_type: &str,
        #[wasm_bindgen(js_name = "documentId")] document_id: IdentifierLikeJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        // Parse IDs
        let contract_id: Identifier = data_contract_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid data contract ID: {}", err))
        })?;

        let doc_id: Identifier = document_id.try_into().map_err(|err| {
            WasmSdkError::invalid_argument(format!("Invalid document ID: {}", err))
        })?;

        // Fetch the data contract (using cache)
        let data_contract = self.get_or_fetch_contract(contract_id).await?;

        // Validate document type exists
        data_contract
            .document_type_for_name(document_type)
            .map_err(|e| WasmSdkError::not_found(format!("Document type not found: {}", e)))?;

        // Create document query using the already-fetched contract
        let query = DocumentQuery::new(data_contract, document_type)?.with_document_id(&doc_id);

        // Execute query with proof
        let (document_result, metadata, proof) =
            Document::fetch_with_metadata_and_proof(self.as_ref(), query, None).await?;

        let document_js = document_result
            .map(|doc| DocumentWasm::new(doc, contract_id, document_type.to_string(), None));

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            JsValue::from(document_js),
            metadata,
            proof,
        ))
    }

    /// Count documents matching a query.
    ///
    /// Returns a `Map<string, bigint>` keyed by the platform-value-
    /// encoded property value (hex-encoded). For simple total counts
    /// (empty / omitted `groupBy`) the map has a single entry with
    /// empty-string key — `result.get("")` is the total. For
    /// per-group modes (non-empty `groupBy`), each key maps to its
    /// count.
    ///
    /// Query-object knobs (all camelCase on the JS side):
    /// - `where: [[field, op, value], ...]`
    /// - `orderBy?: [[field, "asc"|"desc"], ...]` — first clause's
    ///   direction controls per-key entry ordering. On the
    ///   `RangeDistinctProof` prove path the direction is part of
    ///   the path-query bytes the SDK reconstructs to verify the
    ///   proof; empty `orderBy` defaults to ascending on both
    ///   sides. The `PointLookupProof` path (`In` + `prove`, no
    ///   range) doesn't read `orderBy` — its builder sorts In keys
    ///   lex-ascending unconditionally for prove/no-proof parity.
    /// - `limit?: number` — caps the number of entries returned in
    ///   per-group modes. On no-proof paths the server clamps to
    ///   its `max_query_limit`. On the prove-distinct path the
    ///   server rejects oversized requests with `InvalidLimit`
    ///   rather than silently clamping (silent clamping would break
    ///   proof verification); unset falls back to a compile-time
    ///   constant the SDK verifier reads, so proof bytes are
    ///   deterministic across operators regardless of their runtime
    ///   config.
    /// - `groupBy?: string[]` — SQL-shaped GROUP BY, mirroring the
    ///   wire `group_by` field one-to-one. See the `DocumentsQuery`
    ///   TypeScript declaration for the supported shapes (aggregate
    ///   / per-`In`-value / per-distinct-range / compound). The
    ///   server rejects unsupported `(select, group_by, where)`
    ///   combinations with `QuerySyntaxError::Unsupported`.
    ///
    /// One entry point per `[plain | withProofInfo]` variant covers
    /// every count mode because `DocumentSplitCounts::fetch` (which
    /// this wraps) dispatches on the request shape internally. For
    /// compound `In + range` queries with a 2-field `groupBy` the
    /// per-`(in_key, key)` entries are summed by `key` into the flat
    /// map; callers needing the unmerged compound shape should use a
    /// richer binding (not yet exposed here).
    #[wasm_bindgen(
        js_name = "getDocumentsCount",
        unchecked_return_type = "Map<string, bigint>"
    )]
    pub async fn get_documents_count(&self, query: DocumentsQueryJs) -> Result<Map, WasmSdkError> {
        let count_query = parse_documents_count_query(self, query).await?;
        let splits = DocumentSplitCounts::fetch(self.as_ref(), count_query).await?;
        Ok(split_counts_to_js_map(splits))
    }

    #[wasm_bindgen(
        js_name = "getDocumentsCountWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<Map<string, bigint>>"
    )]
    pub async fn get_documents_count_with_proof_info(
        &self,
        query: DocumentsQueryJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        let count_query = parse_documents_count_query(self, query).await?;
        let (splits_opt, metadata, proof) =
            DocumentSplitCounts::fetch_with_metadata_and_proof(self.as_ref(), count_query, None)
                .await?;
        let map = split_counts_to_js_map(splits_opt);

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            map, metadata, proof,
        ))
    }

    /// Get aggregated sums of an integer property across documents
    /// matching a query, optionally grouped by an index field.
    ///
    /// Sum-side analog of [`Self::get_documents_count`]. One entry
    /// point per `[plain | withProofInfo]` variant covers every sum
    /// mode (`Aggregate` / `GroupByIn` / `GroupByRange` /
    /// `GroupByCompound`); `DocumentSplitSums::fetch` dispatches
    /// internally on the request shape.
    ///
    /// The map values are `bigint` (signed, up to 128 bits from
    /// protocol version 15, when a type keeps its sums in 128 bits); the
    /// `Aggregate` mode emits a single entry with empty-string key
    /// carrying the total. `GroupByIn` / `GroupByRange` emit one
    /// entry per matched group keyed by the hex-encoded canonical
    /// bytes of the splitting property's value (same convention as
    /// count's per-In / per-distinct-range maps).
    ///
    /// `sumProperty` names the integer document property to
    /// aggregate. Must match the doctype's `documentsSummable` OR a
    /// covering index's `summable: "<prop>"` declaration — the
    /// server's index picker rejects mismatches with a typed
    /// request error.
    #[wasm_bindgen(
        js_name = "getDocumentsSum",
        unchecked_return_type = "Map<string, bigint>"
    )]
    pub async fn get_documents_sum(
        &self,
        query: DocumentsQueryJs,
        sum_property: String,
    ) -> Result<Map, WasmSdkError> {
        let sum_query = parse_documents_sum_query(self, query, &sum_property).await?;
        let splits = DocumentSplitSums::fetch(self.as_ref(), sum_query).await?;
        split_sums_to_js_map(splits)
    }

    #[wasm_bindgen(
        js_name = "getDocumentsSumWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<Map<string, bigint>>"
    )]
    pub async fn get_documents_sum_with_proof_info(
        &self,
        query: DocumentsQueryJs,
        sum_property: String,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        let sum_query = parse_documents_sum_query(self, query, &sum_property).await?;
        let (splits_opt, metadata, proof) =
            DocumentSplitSums::fetch_with_metadata_and_proof(self.as_ref(), sum_query, None)
                .await?;
        let map = split_sums_to_js_map(splits_opt)?;

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            map, metadata, proof,
        ))
    }

    /// Get the `(count, sum)` pair for the documents matching a query,
    /// optionally grouped by an index field. Client computes
    /// `avg = sum / count`.
    ///
    /// Average-side analog of [`Self::get_documents_sum`]. Returned
    /// map values are `{count: bigint, sum: bigint}` per entry; the
    /// `Aggregate` mode emits a single entry with empty-string key
    /// carrying the totals. JS callers can divide with whichever
    /// representation they want (`Number(sum) / Number(count)`,
    /// BigInt division for integer-truncated, etc.) — the server
    /// intentionally doesn't pre-divide.
    ///
    /// `sumProperty` names the integer document property to
    /// average. AVG reuses the same `documentsSummable` /
    /// `documentsAverageable` index machinery as SUM — no separate
    /// `averageable` flag exists; the server pairs the named
    /// property's `summable` index with a countable terminator to
    /// produce the `(count, sum)` shape.
    #[wasm_bindgen(
        js_name = "getDocumentsAverage",
        unchecked_return_type = "Map<string, {count: bigint, sum: bigint}>"
    )]
    pub async fn get_documents_average(
        &self,
        query: DocumentsQueryJs,
        sum_property: String,
    ) -> Result<Map, WasmSdkError> {
        let avg_query = parse_documents_average_query(self, query, &sum_property).await?;
        let splits = DocumentSplitAverages::fetch(self.as_ref(), avg_query).await?;
        split_averages_to_js_map(splits)
    }

    #[wasm_bindgen(
        js_name = "getDocumentsAverageWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<Map<string, {count: bigint, sum: bigint}>>"
    )]
    pub async fn get_documents_average_with_proof_info(
        &self,
        query: DocumentsQueryJs,
        sum_property: String,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        let avg_query = parse_documents_average_query(self, query, &sum_property).await?;
        let (splits_opt, metadata, proof) =
            DocumentSplitAverages::fetch_with_metadata_and_proof(self.as_ref(), avg_query, None)
                .await?;
        let map = split_averages_to_js_map(splits_opt)?;

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            map, metadata, proof,
        ))
    }
}

/// Convert an `Option<DocumentSplitCounts>` into a JS `Map<string, bigint>`.
///
/// Keys are hex-encoded so the JS side can match them against the
/// platform-value-encoded property values returned in proofs. None →
/// empty map. For compound (`In + range + distinct`) queries entries
/// carry an `in_key` alongside `key` — to keep this helper's flat-map
/// shape we sum across forks via `into_flat_map`. Callers that need
/// the unmerged per-(in_key, key) view should consume
/// `DocumentSplitCounts.0` directly via a dedicated WASM binding.
fn split_counts_to_js_map(splits: Option<DocumentSplitCounts>) -> Map {
    let map = Map::new();
    if let Some(split_counts) = splits {
        for (key_bytes, count) in split_counts.into_flat_map() {
            let key: JsValue = hex::encode(key_bytes).into();
            map.set(&key, &JsValue::from(count));
        }
    }
    map
}

/// Convert an `Option<DocumentSplitSums>` into a JS `Map<string, bigint>`.
///
/// Sum analog of [`split_counts_to_js_map`]. Same hex-encoded keys,
/// same flat-map fork-merging via
/// `DocumentSplitSums::try_into_flat_map` (which combines
/// per-(in_key, key) entries into per-key sums for compound queries
/// — callers needing the unmerged view should consume
/// `DocumentSplitSums.0` directly).
///
/// Values are `i128`: from protocol version 15 a document type may
/// keep its sums in 128 bits. `bigint` on the JS side preserves the
/// full range that
/// `Number` can't — avoids the silent precision loss past
/// `Number.MAX_SAFE_INTEGER` (2^53 - 1) that an `f64` conversion
/// would introduce.
///
/// Returns a `WasmSdkError` if the fold across In-fork branches
/// crosses the i128 range at any terminator key
/// (`try_into_flat_map` does `checked_add` on each step). JS sees
/// a structured error rather than a debug-build panic or a
/// release-build wrap.
fn split_sums_to_js_map(splits: Option<DocumentSplitSums>) -> Result<Map, WasmSdkError> {
    let map = Map::new();
    if let Some(split_sums) = splits {
        // `try_into_flat_map` uses `i128::checked_add` and surfaces
        // overflow as `drive_proof_verifier::Error::RequestError`.
        // Convert to `WasmSdkError::generic` so JS callers see a
        // structured error (rather than the debug-build panic /
        // release-build wrap that the previous unchecked `+=`
        // would produce on a compound-In merge crossing i128::MAX).
        let flat = split_sums
            .try_into_flat_map()
            .map_err(|e| WasmSdkError::generic(format!("{e}")))?;
        for (key_bytes, sum) in flat {
            let key: JsValue = hex::encode(key_bytes).into();
            map.set(&key, &JsValue::from(sum));
        }
    }
    Ok(map)
}

/// Convert an `Option<DocumentSplitAverages>` into a JS `Map<string,
/// {count: bigint, sum: bigint}>`.
///
/// Average analog of [`split_counts_to_js_map`]. Per-entry values
/// are JS objects with `count` (`u64` → `bigint`) and `sum` (`i128`
/// → `bigint`) fields; the JS caller divides with whichever
/// representation it prefers (`Number(sum) / Number(count)` for
/// f64-precision arithmetic, BigInt division for integer-truncated,
/// or its own arbitrary-precision math). The server intentionally
/// doesn't pre-divide — `count` and `sum` are independently
/// load-bearing for downstream filters.
///
/// Hex-encoded keys + `try_into_flat_map` fork-merging match the
/// count and sum helpers' conventions exactly. Returns a
/// `WasmSdkError` if either the u64 count or the i128 sum fold
/// crosses its range at any terminator key, matching the
/// hardening on [`split_sums_to_js_map`].
fn split_averages_to_js_map(splits: Option<DocumentSplitAverages>) -> Result<Map, WasmSdkError> {
    let map = Map::new();
    if let Some(split_averages) = splits {
        // Same overflow hardening rationale as `split_sums_to_js_map`
        // above — `try_into_flat_map` uses `u64::checked_add` (count
        // axis) and `i128::checked_add` (sum axis); either overflow
        // surfaces as a typed JS error instead of a panic / wrap.
        let flat = split_averages
            .try_into_flat_map()
            .map_err(|e| WasmSdkError::generic(format!("{e}")))?;
        for (key_bytes, (count, sum)) in flat {
            let key: JsValue = hex::encode(key_bytes).into();
            let entry = js_sys::Object::new();
            // `unwrap` here is safe in WASM — `js_sys::Reflect::set`
            // only fails on frozen targets, and a freshly-constructed
            // Object is never frozen. Same pattern existing
            // ProofMetadataResponseWasm uses internally.
            js_sys::Reflect::set(&entry, &JsValue::from_str("count"), &JsValue::from(count))
                .expect("set count on fresh Object");
            js_sys::Reflect::set(&entry, &JsValue::from_str("sum"), &JsValue::from(sum))
                .expect("set sum on fresh Object");
            map.set(&key, &entry);
        }
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_legacy_history_without_lifecycle_metadata() {
        let history = DocumentHistory {
            entries: vec![],
            lifecycle: None,
        };

        let result = DocumentHistoryResultWasm::from_history(history, [1; 32].into(), "note")
            .expect("the legacy history layout has no lifecycle metadata");

        assert!(result.lifecycle.is_none());
    }

    /// This parser is the only boundary turning the public JavaScript
    /// `{ field, selector, startMs?, grid? }` shape into a typed time-range
    /// clause — native and protobuf tests construct their queries after it,
    /// so a parser that dropped the grid or mis-typed a member would not
    /// fail them. Pin every branch here.
    #[test]
    fn parses_a_bare_selector_without_a_grid() {
        let (field, selector, grid) =
            parse_time_range_clause(&json!({ "field": "$createdAt", "selector": "newest" }))
                .expect("the bare shape parses");
        assert_eq!(field, "$createdAt");
        assert_eq!(selector, TimeRangeSelector::Newest);
        assert_eq!(grid, None, "no grid member means the field's sole grid");
    }

    #[test]
    fn parses_a_grid_with_zero_phase_spelled_by_omission() {
        let (_, selector, grid) = parse_time_range_clause(&json!({
            "field": "$createdAt",
            "selector": "oldest",
            "grid": { "range": 21_600, "step": 7_200 },
        }))
        .expect("the grid shape parses");
        assert_eq!(selector, TimeRangeSelector::Oldest);
        assert_eq!(
            grid,
            Some(TimeRangeGridSpec {
                range_seconds: 21_600,
                step_seconds: 7_200,
                phase_seconds: 0,
            }),
            "an omitted (or null) phase is the canonical zero"
        );
    }

    #[test]
    fn parses_a_grid_with_an_explicit_phase() {
        let (_, _, grid) = parse_time_range_clause(&json!({
            "field": "$createdAt",
            "selector": "newest",
            "grid": { "range": 86_400, "step": 86_400, "phase": 3_600 },
        }))
        .expect("the phased grid shape parses");
        assert_eq!(
            grid,
            Some(TimeRangeGridSpec {
                range_seconds: 86_400,
                step_seconds: 86_400,
                phase_seconds: 3_600,
            })
        );
    }

    #[test]
    fn rejects_an_invalid_selector() {
        parse_time_range_clause(&json!({ "field": "$createdAt", "selector": "latest" }))
            .expect_err("only \"newest\", \"oldest\" and \"byStart\" are selectors");
    }

    #[test]
    fn parses_by_start_with_its_window_start() {
        let (field, selector, grid) = parse_time_range_clause(&json!({
            "field": "$createdAt",
            "selector": "byStart",
            "startMs": 1_756_684_800_000u64,
        }))
        .expect("the absolute shape parses");
        assert_eq!(field, "$createdAt");
        assert_eq!(
            selector,
            TimeRangeSelector::ByStart {
                start_ms: 1_756_684_800_000
            }
        );
        assert_eq!(grid, None);
    }

    #[test]
    fn by_start_requires_a_start_and_relative_selectors_refuse_one() {
        parse_time_range_clause(&json!({ "field": "$createdAt", "selector": "byStart" }))
            .expect_err("byStart without startMs names no window");
        parse_time_range_clause(&json!({
            "field": "$createdAt",
            "selector": "newest",
            "startMs": 1_756_684_800_000u64,
        }))
        .expect_err("a relative selector resolves its window from block time, not startMs");
        // and startMs must be an unsigned integer of milliseconds
        parse_time_range_clause(&json!({
            "field": "$createdAt",
            "selector": "byStart",
            "startMs": -5,
        }))
        .expect_err("a negative start is not a millisecond timestamp");
    }

    #[test]
    fn rejects_a_missing_field() {
        parse_time_range_clause(&json!({ "selector": "newest" }))
            .expect_err("the field is required");
    }

    #[test]
    fn rejects_a_malformed_grid() {
        // not an object
        parse_time_range_clause(&json!({
            "field": "$createdAt",
            "selector": "newest",
            "grid": [21_600, 7_200],
        }))
        .expect_err("a grid must be an object");
        // missing step
        parse_time_range_clause(&json!({
            "field": "$createdAt",
            "selector": "newest",
            "grid": { "range": 21_600 },
        }))
        .expect_err("range and step are both required");
    }

    #[test]
    fn rejects_non_unsigned_grid_members() {
        // negative — the contract's declared units are unsigned seconds
        parse_time_range_clause(&json!({
            "field": "$createdAt",
            "selector": "newest",
            "grid": { "range": -21_600, "step": 7_200 },
        }))
        .expect_err("a negative range is not a contract-declared value");
        // fractional — sub-second grids don't exist in the grammar
        parse_time_range_clause(&json!({
            "field": "$createdAt",
            "selector": "newest",
            "grid": { "range": 21_600, "step": 7_200.5 },
        }))
        .expect_err("a fractional step is not a contract-declared value");
        // fractional phase through the optional member
        parse_time_range_clause(&json!({
            "field": "$createdAt",
            "selector": "newest",
            "grid": { "range": 21_600, "step": 7_200, "phase": 0.5 },
        }))
        .expect_err("a fractional phase is not a contract-declared value");
    }

    #[test]
    fn integer_range_clause_parses_a_numeric_start_and_an_optional_grid() {
        let (field, start, grid) =
            parse_integer_range_clause(&json!({ "field": "price", "start": 600 }))
                .expect("a numeric start parses");
        assert_eq!(field, "price");
        assert_eq!(start, Value::I64(600));
        assert_eq!(grid, None);

        let (_, start, grid) = parse_integer_range_clause(&json!({
            "field": "price",
            "start": -128,
            "grid": { "range": 300, "step": 100 },
        }))
        .expect("a negative start and a phaseless grid parse");
        assert_eq!(start, Value::I64(-128));
        assert_eq!(
            grid,
            Some(IntegerRangeGridSpec {
                range: 300,
                step: 100,
                phase: 0,
            })
        );
    }

    #[test]
    fn integer_range_clause_reads_a_decimal_string_beyond_js_number_precision() {
        let (_, start, _) = parse_integer_range_clause(&json!({
            "field": "balance",
            "start": "18446744073709551600",
        }))
        .expect("a u64 start parses from a decimal string");
        assert_eq!(start, Value::U64(18_446_744_073_709_551_600));
    }

    #[test]
    fn integer_range_clause_refuses_malformed_shapes() {
        for clause in [
            json!(["price", 600]),
            json!({ "start": 600 }),
            json!({ "field": "price" }),
            json!({ "field": "price", "start": 1.5 }),
            json!({ "field": "price", "start": "six hundred" }),
            json!({ "field": "price", "start": 600, "grid": { "range": 300 } }),
            json!({ "field": "price", "start": 600, "grid": { "range": 300, "step": -1 } }),
        ] {
            parse_integer_range_clause(&clause).expect_err(&format!("{clause} should be refused"));
        }
    }
}

#[cfg(all(test, target_arch = "wasm32"))]
mod history_wasm_tests {
    use super::*;
    use drive_proof_verifier::types::{
        DocumentHistoryEntry, DocumentHistoryLifecycle, DocumentHistoryLifecycleTimes,
        DocumentHistoryState,
    };
    use js_sys::{Array, Reflect};
    use wasm_bindgen::JsCast;
    use wasm_bindgen_test::wasm_bindgen_test;

    fn returned_history_entry(time_ms: u64, revision: u64) -> JsValue {
        let history = DocumentHistory {
            entries: vec![DocumentHistoryEntry {
                time_ms,
                revision,
                document: Document::V0(Default::default()),
            }],
            lifecycle: None,
        };
        let result = JsValue::from(
            DocumentHistoryResultWasm::from_history(history, [1; 32].into(), "note").unwrap(),
        );
        Array::from(&Reflect::get(&result, &"entries".into()).unwrap()).get(0)
    }

    fn history_query_with_cursor(cursor: &JsValue) -> DocumentHistoryQueryJs {
        let query = js_sys::JSON::parse(
            r#"{"dataContractId":"GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec","documentTypeName":"note","documentId":"4mZmxva49PBb7BE7srw9o3gixvDfj1dAx1K6z4A7P9Ah"}"#,
        )
        .unwrap();
        Reflect::set(&query, &"startAfter".into(), cursor).unwrap();
        query.unchecked_into()
    }

    /// A query that names no selector reads a page from the document's first retained
    /// revision, as `startAtMs: 0` does.
    #[wasm_bindgen_test]
    fn should_start_at_the_first_retained_revision_when_no_selector_is_given() {
        let input = js_sys::JSON::parse(
            r#"{"dataContractId":"GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec","documentTypeName":"note","documentId":"4mZmxva49PBb7BE7srw9o3gixvDfj1dAx1K6z4A7P9Ah"}"#,
        )
        .unwrap();

        let query = parse_document_history_query(input.unchecked_into())
            .expect("a history query needs no selector");

        assert_eq!(query.filter, DocumentHistoryFilter::StartAtTime(0));
    }

    #[wasm_bindgen_test]
    fn should_accept_a_returned_history_entry_as_the_next_page_cursor() {
        let time_ms = (1u64 << 53) + 1;
        let revision = 22;
        let entry = returned_history_entry(time_ms, revision);
        for _ in 0..2 {
            let query = parse_document_history_query(history_query_with_cursor(&entry))
                .expect("the last returned entry is a valid cursor for the next page");
            assert_eq!(
                query.filter,
                DocumentHistoryFilter::StartAfter { time_ms, revision }
            );
        }
    }

    #[wasm_bindgen_test]
    fn should_accept_plain_history_cursors_with_numbers_and_exact_bigints() {
        for (cursor, time_ms) in [
            (
                js_sys::JSON::parse(r#"{"timeMs":2000,"revision":22}"#).unwrap(),
                2000,
            ),
            (
                serialization::to_object(&DocumentHistoryCursorInputForTest {
                    time_ms: (1u64 << 53) + 1,
                    revision: 22,
                })
                .unwrap(),
                (1u64 << 53) + 1,
            ),
        ] {
            let query = parse_document_history_query(history_query_with_cursor(&cursor)).unwrap();
            assert_eq!(
                query.filter,
                DocumentHistoryFilter::StartAfter {
                    time_ms,
                    revision: 22
                }
            );
        }
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct DocumentHistoryCursorInputForTest {
        time_ms: u64,
        revision: u64,
    }

    #[wasm_bindgen_test]
    fn should_reject_history_cursor_pointer_and_constructor_impostors() {
        let entry = returned_history_entry(2000, 22);
        let pointer = Reflect::get(&entry, &"__wbg_ptr".into()).unwrap();
        let constructor = Reflect::get(&entry, &"constructor".into()).unwrap();
        for copy_constructor in [false, true] {
            let impostor = js_sys::Object::new();
            Reflect::set(&impostor, &"__wbg_ptr".into(), &pointer).unwrap();
            if copy_constructor {
                Reflect::set(&impostor, &"constructor".into(), &constructor).unwrap();
            }
            assert!(parse_document_history_query(history_query_with_cursor(&impostor)).is_err());
        }
    }

    #[wasm_bindgen_test]
    fn should_reject_a_freed_history_cursor_and_accept_a_later_live_entry() {
        let entry = returned_history_entry(2000, 22);
        let free = Reflect::get(&entry, &"free".into())
            .unwrap()
            .dyn_into::<js_sys::Function>()
            .unwrap();
        free.call0(&entry).unwrap();
        assert!(parse_document_history_query(history_query_with_cursor(&entry)).is_err());

        let live_entry = returned_history_entry(2000, 23);
        let query = parse_document_history_query(history_query_with_cursor(&live_entry)).unwrap();
        assert_eq!(
            query.filter,
            DocumentHistoryFilter::StartAfter {
                time_ms: 2000,
                revision: 23
            }
        );
    }

    #[wasm_bindgen_test]
    fn should_export_the_history_proof_as_one_proof_object() {
        let result = ProofMetadataResponseWasm::from_sdk_parts(
            JsValue::NULL,
            dash_sdk::platform::proto::ResponseMetadata::default(),
            dash_sdk::platform::proto::Proof {
                grovedb_proof: vec![1, 2, 3],
                ..Default::default()
            },
        );
        let result = JsValue::from(result);
        let proof = Reflect::get(&result, &"proof".into()).unwrap();
        assert_eq!(
            js_sys::Uint8Array::new(&Reflect::get(&proof, &"grovedbProof".into()).unwrap())
                .to_vec(),
            vec![1, 2, 3]
        );
    }

    /// A `u64` selector crosses from JavaScript exactly or not at all: the
    /// deserializer takes a `number` only while it is a safe integer, since a
    /// larger one was rounded before it reached Rust, and takes a `bigint` at
    /// any `u64`. Nothing in this crate adds to that; this pins that it holds.
    #[wasm_bindgen_test]
    fn should_take_history_selectors_as_exact_integers_only() {
        let query = |start_at_ms: JsValue| {
            let object = js_sys::Object::new();
            let id = IdentifierWasm::from([1u8; 32]).to_base58();
            Reflect::set(&object, &"dataContractId".into(), &id.clone().into()).unwrap();
            Reflect::set(&object, &"documentTypeName".into(), &"note".into()).unwrap();
            Reflect::set(&object, &"documentId".into(), &id.into()).unwrap();
            Reflect::set(&object, &"startAtMs".into(), &start_at_ms).unwrap();
            parse_document_history_query(JsValue::from(object).unchecked_into())
        };
        let past_safe = (1u64 << 53) + 1;

        let parsed = query(JsValue::from(js_sys::BigInt::from(past_safe)))
            .expect("a bigint carries the exact value");
        assert_eq!(
            parsed.filter,
            DocumentHistoryFilter::StartAtTime(past_safe),
            "the selector must be the value the caller passed"
        );

        query(JsValue::from(past_safe as f64))
            .expect_err("a number past Number.MAX_SAFE_INTEGER was already rounded and is refused");
        query(JsValue::from(-1.0)).expect_err("a negative number is refused");
        query(JsValue::from(1.5)).expect_err("a fractional number is refused");
    }

    #[wasm_bindgen_test]
    fn should_preserve_same_time_revisions_and_exact_lifecycle_counts_in_javascript() {
        let count = (1u64 << 53) + 1;
        let history = DocumentHistory {
            entries: [1, 2]
                .into_iter()
                .map(|revision| DocumentHistoryEntry {
                    time_ms: 2000,
                    revision,
                    document: Document::V0(Default::default()),
                })
                .collect(),
            lifecycle: Some(DocumentHistoryLifecycle {
                state: DocumentHistoryState::Active,
                remaining_revisions: count,
                times: Default::default(),
            }),
        };
        let result = JsValue::from(
            DocumentHistoryResultWasm::from_history(history, [1; 32].into(), "note").unwrap(),
        );
        let entries = Array::from(&Reflect::get(&result, &"entries".into()).unwrap());
        assert_eq!(entries.length(), 2);
        for (index, revision) in [1u64, 2].into_iter().enumerate() {
            assert_eq!(
                Reflect::get(&entries.get(index as u32), &"revision".into()).unwrap(),
                JsValue::from(revision)
            );
        }
        let lifecycle = Reflect::get(&result, &"lifecycle".into()).unwrap();
        assert_eq!(
            Reflect::get(&lifecycle, &"remainingRevisions".into()).unwrap(),
            JsValue::from(count)
        );
        assert_eq!(
            Reflect::get(&lifecycle, &"state".into()).unwrap(),
            JsValue::from_str("ACTIVE")
        );
    }

    /// Every lifecycle time crosses into JavaScript as an exact BigInt, like
    /// the counts and revisions beside them: a millisecond timestamp does not
    /// survive a JavaScript number.
    #[wasm_bindgen_test]
    fn should_report_the_erasing_state_and_its_times_exactly_in_javascript() {
        let started_at = (1u64 << 53) + 3;
        let history = DocumentHistory {
            entries: vec![],
            lifecycle: Some(DocumentHistoryLifecycle {
                state: DocumentHistoryState::Erasing,
                remaining_revisions: 7,
                times: DocumentHistoryLifecycleTimes {
                    deleted_at_ms: 1_700_000_000_001,
                    erasing_started_at_ms: started_at,
                    erasing_from_time_ms: 1_700_000_000_002,
                    erasing_from_revision: 42,
                },
            }),
        };
        let result = JsValue::from(
            DocumentHistoryResultWasm::from_history(history, [1; 32].into(), "note").unwrap(),
        );
        let lifecycle = Reflect::get(&result, &"lifecycle".into()).unwrap();
        assert_eq!(
            Reflect::get(&lifecycle, &"state".into()).unwrap(),
            JsValue::from_str("ERASING")
        );
        for (key, expected) in [
            ("deletedAtMs", 1_700_000_000_001u64),
            ("erasingStartedAtMs", started_at),
            ("erasingFromTimeMs", 1_700_000_000_002),
            ("erasingFromRevision", 42),
        ] {
            assert_eq!(
                Reflect::get(&lifecycle, &key.into()).unwrap(),
                JsValue::from(expected),
                "{key} must survive as an exact BigInt"
            );
        }
    }

    /// Below protocol 15 the SDK sends request V0, whose proof carries revisions only: the
    /// page reaches JavaScript with its entries, metadata and proof, and no `lifecycle`.
    #[wasm_bindgen_test]
    fn should_return_a_protocol_14_history_page_without_lifecycle() {
        let history = DocumentHistory {
            entries: vec![DocumentHistoryEntry {
                time_ms: 2000,
                revision: 2,
                document: Document::V0(Default::default()),
            }],
            lifecycle: None,
        };
        let metadata = ResponseMetadata {
            protocol_version: 14,
            ..Default::default()
        };
        let proof = Proof {
            grovedb_proof: vec![7, 8, 9],
            ..Default::default()
        };
        let response =
            document_history_proof_response((history, metadata, proof), [1; 32].into(), "note")
                .unwrap();

        assert_eq!(response.metadata().protocol_version(), 14);
        assert_eq!(response.proof().grovedb_proof().to_vec(), vec![7, 8, 9]);
        let json = response.to_json().unwrap();
        let data = Reflect::get(&json, &"data".into()).unwrap();
        let entries = Array::from(&Reflect::get(&data, &"entries".into()).unwrap());
        assert_eq!(entries.length(), 1);
        assert_eq!(
            Reflect::get(&entries.get(0), &"revision".into()).unwrap(),
            JsValue::from_str("2")
        );
        assert!(Reflect::get(&data, &"lifecycle".into())
            .unwrap()
            .is_undefined());
    }

    #[wasm_bindgen_test]
    fn should_serialize_history_data_in_a_proof_metadata_response() {
        let history = DocumentHistory {
            entries: vec![DocumentHistoryEntry {
                time_ms: 2000,
                revision: 1,
                document: Document::V0(Default::default()),
            }],
            lifecycle: Some(DocumentHistoryLifecycle {
                state: DocumentHistoryState::Active,
                remaining_revisions: (1u64 << 53) + 1,
                times: Default::default(),
            }),
        };
        let response = document_history_proof_response(
            (history, Default::default(), Default::default()),
            [1; 32].into(),
            "note",
        )
        .unwrap();

        let json = response.to_json().unwrap();
        let data = Reflect::get(&json, &"data".into()).unwrap();
        let entries = Array::from(&Reflect::get(&data, &"entries".into()).unwrap());
        assert_eq!(entries.length(), 1);
        assert_eq!(
            Reflect::get(&entries.get(0), &"timeMs".into()).unwrap(),
            JsValue::from_str("2000")
        );
        assert_eq!(
            Reflect::get(&entries.get(0), &"revision".into()).unwrap(),
            JsValue::from_str("1")
        );
        let document = Reflect::get(&entries.get(0), &"document".into()).unwrap();
        assert!(Reflect::has(&document, &"$dataContractId".into()).unwrap());
        let lifecycle = Reflect::get(&data, &"lifecycle".into()).unwrap();
        assert_eq!(
            Reflect::get(&lifecycle, &"remainingRevisions".into()).unwrap(),
            JsValue::from_str("9007199254740993")
        );
    }

    #[wasm_bindgen_test]
    fn should_expose_legacy_history_without_lifecycle_metadata() {
        let history = DocumentHistory {
            entries: vec![],
            lifecycle: None,
        };
        let result = JsValue::from(
            DocumentHistoryResultWasm::from_history(history, [1; 32].into(), "note").unwrap(),
        );

        assert!(Reflect::get(&result, &"lifecycle".into())
            .unwrap()
            .is_undefined());
    }

    #[wasm_bindgen_test]
    fn should_reject_conflicting_selectors_and_public_offsets() {
        let base = r#"{"dataContractId":"GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec","documentTypeName":"note","documentId":"4mZmxva49PBb7BE7srw9o3gixvDfj1dAx1K6z4A7P9Ah""#;
        for fields in [
            ",\"startAtMs\":0,\"revision\":1",
            ",\"startAtMs\":0,\"offset\":1",
        ] {
            let input = js_sys::JSON::parse(&format!("{base}{fields}}}")).unwrap();
            assert!(parse_document_history_query(input.unchecked_into()).is_err());
        }
        let input = js_sys::JSON::parse(&format!(
            "{base},\"startAfter\":{{\"timeMs\":2000,\"revision\":22}}}}"
        ))
        .unwrap();
        let query = parse_document_history_query(input.unchecked_into()).unwrap();
        assert_eq!(
            query.filter,
            DocumentHistoryFilter::StartAfter {
                time_ms: 2000,
                revision: 22
            }
        );
    }
}
