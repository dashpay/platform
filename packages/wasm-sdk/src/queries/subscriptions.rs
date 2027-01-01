//! Subscriptions to committed state transitions: `WasmSdk.subscribeToEvents` and the
//! `StateTransitionSubscription` it returns.
//!
//! This module marshals. The filters are read from plain JS objects into the SDK's filter
//! types, the where clauses with the parser `getDocuments` uses; counts, sizes and
//! combinations are checked by the SDK and the nodes. Events are handed to JS as plain objects
//! with a `type` discriminant. What a subscription delivers, and how far its parts are proved,
//! is the Rust SDK's contract (`dash_sdk::platform::subscriptions`).

use crate::queries::document::parse_where_clause;
use crate::queries::utils::refuse_unknown_keys;
use crate::sdk::WasmSdk;
use crate::WasmSdkError;
use dash_sdk::dash_platform_queries::subscriptions::{
    DocumentAction, DocumentActionMatch, DocumentFilter, Role, StateTransitionFilter,
};
use dash_sdk::dpp::address_funds::PlatformAddress;
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::dpp::state_transition::split_form::RawStateTransition;
use dash_sdk::platform::subscriptions::{
    StateTransitionEvent, StateTransitionSubscription, SubscriptionConfig, SubscriptionEvent,
};
use dash_sdk::Error as SdkError;
use drive::query::{ValueClause, WhereClause};
use futures::channel::oneshot;
use futures::future::{select, Either, FutureExt, Shared};
use js_sys::{Array, BigInt, Object, Promise, Uint8Array};
use serde_json::Value as JsonValue;
use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::Rc;
use std::time::Duration;
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::future_to_promise;
use wasm_dpp2::error::WasmDppError;
use wasm_dpp2::identifier::IdentifierWasm;
use wasm_dpp2::platform_address::PlatformAddressWasm;
use wasm_dpp2::serialization::conversions::from_object;
use wasm_dpp2::state_transitions::base::StateTransitionWasm;
use wasm_dpp2::utils::{
    define_own_property, try_from_options_optional_with, try_from_options_with, try_to_array,
    try_to_string, try_to_u32, try_to_u64,
};

#[wasm_bindgen(typescript_custom_section)]
const SUBSCRIPTIONS_TS: &'static str = r#"
/** A document transition's action, as a document filter names it. */
export type DocumentActionName =
  | 'create'
  | 'replace'
  | 'delete'
  | 'transfer'
  | 'updatePrice'
  | 'purchase';

/**
 * A clause on an `updatePrice` transition's new price: `[operator, value]`, the operators and
 * values of a `DocumentWhereClause` without its field.
 */
export type DocumentPriceClause = [DocumentWhereOperator, unknown];

/** One action a document filter matches, narrowed by every constraint it carries (ANDed). */
export interface DocumentActionMatch {
  action: DocumentActionName;
  /**
   * `create` and `replace`: clauses on the document data the transition carries, in the
   * format `getDocuments` takes (`[field, operator, value]`).
   */
  newDocumentWhere?: DocumentWhereClause[];
  /**
   * Clauses on the document as it was before the transition. A transition names only its
   * `$id`, except the delete of an indexOnly document, which carries its values.
   */
  originalDocumentWhere?: DocumentWhereClause[];
  /** `transfer`: the recipient, `purchase`: the buyer, must be one of these identities. */
  ownerIds?: IdentifierLike[];
  /** `updatePrice`: a constraint on the new price. */
  price?: DocumentPriceClause;
}

/** Document transitions, in batch transitions, on one data contract. */
export interface DocumentEventsFilter {
  dataContractId: IdentifierLike;
  /** Absent: every document type of the contract; the actions may then carry no clauses. */
  documentTypeName?: string;
  /** Only batches owned (signed) by this identity. */
  batchOwnerId?: IdentifierLike;
  /**
   * Absent: every document transition, including an erase (the purge of a deleted
   * document's retained revisions). A filter that lists actions never delivers an erase, as no
   * action names one.
   */
  actions?: DocumentActionMatch[];
}

/** Which side of a transition a watched address must be on. */
export type AddressRole = 'any' | 'sender' | 'recipient';

/** Transitions that name one of these Platform addresses on the `role` side. */
export interface AddressEventsFilter {
  addresses: PlatformAddressLike[];
  /**
   * `sender`: an address input the transition spends from. `recipient`: an address the
   * transition names as an output or change output, credited what execution leaves for it,
   * which can be nothing.
   * @default 'any'
   */
  role?: AddressRole;
}

/**
 * One filter of a subscription, told apart by `type`: `documents` or `addresses`. A
 * transition is delivered when it matches any filter of the subscription.
 */
export type StateTransitionFilter =
  | ({ type: 'documents' } & DocumentEventsFilter)
  | ({ type: 'addresses' } & AddressEventsFilter);

/** Settings of a subscription. Every field left out takes the Rust SDK's default. */
export interface SubscribeToEventsOptions {
  /**
   * The first block height to scan (inclusive). To resume after a restart, pass the
   * `resumeHeight` saved from the last subscription. Absent: a live start, after the newest
   * block a proved read of the network shows. A `number` is taken only up to
   * `Number.MAX_SAFE_INTEGER`; a larger height must be a `bigint`.
   */
  fromBlockHeight?: bigint | number;
  /**
   * Streams read at once, 1 to 4, each from its own node as far as the SDK finds distinct
   * ones. A node can leave a match out, which no proof shows; a match is delivered as long as
   * one honest node that scanned its block sends it. Every stream sends its node the whole
   * list of filters.
   */
  sources?: number;
  /** A stream that sends nothing for a whole window of this many milliseconds is resumed. */
  idleTimeoutMs?: bigint | number;
  /** The longest wait between reconnects, in milliseconds. */
  maxBackoffMs?: bigint | number;
  /**
   * Each source counts consecutive failed attempts and, separately, messages refused
   * for missing Platform quorum keys. When every source reaches this limit on either
   * count, the subscription gives an `interrupted` event. Minimum 1, default 3.
   */
  interruptedAfterFailures?: number;
}

/**
 * A committed state transition that matched. Only transitions that executed successfully are
 * delivered: a failed one never is, even one that was charged a fee (which can still change
 * the balance of an address it names).
 *
 * When the SDK verifies proofs (the default), the transition executed in the block the quorum
 * signed at `blockHeight`, and `blockTimeMs` and `protocolVersion` are that block's.
 * `matchedFilters` and `matchedBatchPositions` are the node's word and are not proved: code
 * that relies on a particular filter evaluates the proved `stateTransition` itself.
 *
 * Delivery is at least once, so key what is done with a transition by `blockHeight` and
 * `stateTransitionHash`. A transition shows what executed, not the state now: read that with
 * a proved query before acting on it.
 */
export interface StateTransitionSubscriptionEvent {
  type: 'stateTransition';
  /** Height of the block the transition executed in. */
  blockHeight: bigint;
  /** Block time, in milliseconds since the Unix epoch. */
  blockTimeMs: bigint;
  /** The protocol version the block executed under. */
  protocolVersion: number;
  /**
   * SHA-256 of `stateTransitionBytes` (the Tenderdash hash), computed by the SDK: the id the
   * network knows the transition by. From protocol version 16 a signature can travel beside the
   * transition, and `stateTransition.hash(false)` then throws instead of giving another value.
   */
  stateTransitionHash: Uint8Array;
  /** The transition, decoded under the block's protocol version. */
  stateTransition: StateTransition;
  /**
   * The serialized transition as the block holds it, the bytes `stateTransitionHash` is the
   * hash of. `stateTransition.toBytes()` encodes the decoded transition again, which need not
   * give these bytes back.
   */
  stateTransitionBytes: Uint8Array;
  /** Indexes, in the subscription's filters, of the filters the node matched. Not proved. */
  matchedFilters: number[];
  /** For a batch: positions of the document transitions the node matched. Not proved. */
  matchedBatchPositions: number[];
}

/**
 * Every match through `blockHeight` was delivered, as long as every height through it was
 * scanned by at least one honest node. Checkpoints only rise. To resume after a restart, save
 * the subscription's `resumeHeight` (here `blockHeight + 1`) and pass it as `fromBlockHeight`.
 */
export interface CheckpointSubscriptionEvent {
  type: 'checkpoint';
  /** The highest fully scanned height. */
  blockHeight: bigint;
}

/**
 * Every source reached `interruptedAfterFailures`. Keep calling `next()` to reconnect
 * and poll the watched state until `resumed`. A lagging node can still deliver matches
 * at or below the last checkpoint while the subscription is interrupted.
 *
 * It can stay interrupted because the quorum key of an old block is not available. `next()`
 * throws once every source has been refused that key for 5 minutes, a proved read of a later
 * block has verified, and the block has been refused again after it. Without such a read it
 * stays interrupted, so do not wait for the error to catch up: read the current state with a
 * proof and subscribe from the height after that read's.
 */
export interface InterruptedSubscriptionEvent {
  type: 'interrupted';
}

/**
 * A source recovered after an interruption. A valid message resets consecutive failures.
 * A source stalled on missing keys must advance its resume height or verify a message at
 * or above its highest refused block. A newly remembered match above the last checkpoint
 * also resumes the subscription and follows this event.
 */
export interface ResumedSubscriptionEvent {
  type: 'resumed';
}

/** One item of a state transition subscription, told apart by `type`. */
export type SubscriptionEvent =
  | StateTransitionSubscriptionEvent
  | CheckpointSubscriptionEvent
  | InterruptedSubscriptionEvent
  | ResumedSubscriptionEvent;
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "StateTransitionFilter[]")]
    pub type StateTransitionFiltersJs;

    #[wasm_bindgen(typescript_type = "SubscribeToEventsOptions")]
    pub type SubscribeToEventsOptionsJs;
}

const DOCUMENT_FILTER_KEYS: &[&str] = &[
    "type",
    "dataContractId",
    "documentTypeName",
    "batchOwnerId",
    "actions",
];
const ACTION_MATCH_KEYS: &[&str] = &[
    "action",
    "newDocumentWhere",
    "originalDocumentWhere",
    "ownerIds",
    "price",
];
const ADDRESS_FILTER_KEYS: &[&str] = &["type", "addresses", "role"];
const OPTION_KEYS: &[&str] = &[
    "fromBlockHeight",
    "sources",
    "idleTimeoutMs",
    "maxBackoffMs",
    "interruptedAfterFailures",
];

/// The largest integer a JS `number` holds exactly.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// Refuses a value that is not a plain object, naming it `what`.
fn require_object(value: &JsValue, what: &str) -> Result<(), WasmSdkError> {
    if value.is_object() && !Array::is_array(value) {
        Ok(())
    } else {
        Err(WasmSdkError::invalid_argument(format!(
            "{what} must be an object"
        )))
    }
}

/// The property `key` of `object`, `None` when it is undefined or null.
fn optional(object: &JsValue, key: &str) -> Result<Option<JsValue>, WasmSdkError> {
    Ok(try_from_options_optional_with(object, key, |value| {
        Ok(value.clone())
    })?)
}

/// An exact u64 of a `bigint` or a `number`: a number past `Number.MAX_SAFE_INTEGER` was
/// rounded before it got here, so it is refused rather than taken as another height.
fn exact_u64(value: &JsValue, field: &str) -> Result<u64, WasmSdkError> {
    if let Some(number) = value.as_f64() {
        if number.fract() == 0.0 && number.abs() > MAX_SAFE_INTEGER {
            return Err(WasmSdkError::invalid_argument(format!(
                "'{field}' is past Number.MAX_SAFE_INTEGER, where a number is not exact: pass a \
                 bigint"
            )));
        }
    }
    Ok(try_to_u64(value, field)?)
}

/// The filters of `subscribeToEvents`, in order: their indexes are the ones `matchedFilters`
/// names.
pub(crate) fn parse_filters(filters: &JsValue) -> Result<Vec<StateTransitionFilter>, WasmSdkError> {
    try_to_array(filters, "filters")?
        .iter()
        .enumerate()
        .map(|(index, filter)| {
            parse_filter(&filter).map_err(|error| {
                WasmSdkError::invalid_argument(format!("filters[{index}]: {}", error.message()))
            })
        })
        .collect()
}

fn parse_filter(filter: &JsValue) -> Result<StateTransitionFilter, WasmSdkError> {
    require_object(filter, "a filter")?;
    let kind = try_from_options_with(filter, "type", |value| try_to_string(value, "type"))?;
    match kind.as_str() {
        "documents" => Ok(StateTransitionFilter::Documents(parse_document_filter(
            filter,
        )?)),
        "addresses" => parse_address_filter(filter),
        other => Err(WasmSdkError::invalid_argument(format!(
            "unknown filter type {other:?}; expected \"documents\" or \"addresses\""
        ))),
    }
}

fn parse_document_filter(filter: &JsValue) -> Result<DocumentFilter, WasmSdkError> {
    require_object(filter, "documents")?;
    refuse_unknown_keys(filter, DOCUMENT_FILTER_KEYS, "documents key")?;
    let data_contract_id = try_from_options_with(filter, "dataContractId", identifier)?;
    let document_type_name = try_from_options_optional_with(filter, "documentTypeName", |value| {
        try_to_string(value, "documentTypeName")
    })?;
    let batch_owner_id = try_from_options_optional_with(filter, "batchOwnerId", identifier)?;
    let actions = match optional(filter, "actions")? {
        Some(actions) => try_to_array(&actions, "actions")?
            .iter()
            .enumerate()
            .map(|(index, action)| {
                parse_action_match(&action).map_err(|error| {
                    WasmSdkError::invalid_argument(format!("actions[{index}]: {}", error.message()))
                })
            })
            .collect::<Result<_, _>>()?,
        None => Vec::new(),
    };
    Ok(DocumentFilter {
        data_contract_id,
        document_type_name,
        actions,
        batch_owner_id,
    })
}

fn parse_action_match(action: &JsValue) -> Result<DocumentActionMatch, WasmSdkError> {
    require_object(action, "an action match")?;
    refuse_unknown_keys(action, ACTION_MATCH_KEYS, "action match key")?;
    let kind = document_action(&try_from_options_with(action, "action", |value| {
        try_to_string(value, "action")
    })?)?;
    let new_document_where = where_clauses(action, "newDocumentWhere")?;
    let original_document_where = where_clauses(action, "originalDocumentWhere")?;
    let owner_ids = match optional(action, "ownerIds")? {
        Some(ids) => try_to_array(&ids, "ownerIds")?
            .iter()
            .map(|id| identifier(&id))
            .collect::<Result<_, _>>()?,
        None => Vec::new(),
    };
    let price = optional(action, "price")?
        .map(|price| price_clause(&price))
        .transpose()?;
    Ok(DocumentActionMatch {
        action: Some(kind),
        new_document_where,
        original_document_where,
        owner_ids,
        price,
    })
}

fn document_action(name: &str) -> Result<DocumentAction, WasmSdkError> {
    Ok(match name {
        "create" => DocumentAction::Create,
        "replace" => DocumentAction::Replace,
        "delete" => DocumentAction::Delete,
        "transfer" => DocumentAction::Transfer,
        "updatePrice" => DocumentAction::UpdatePrice,
        "purchase" => DocumentAction::Purchase,
        other => {
            return Err(WasmSdkError::invalid_argument(format!(
                "unknown action {other:?}; expected one of create, replace, delete, transfer, \
                 updatePrice, purchase"
            )))
        }
    })
}

/// The where clauses under `field`, read as `getDocuments` reads its `where`: converted to JSON
/// as a query object is, then each parsed by the same parser.
fn where_clauses(action: &JsValue, field: &str) -> Result<Vec<WhereClause>, WasmSdkError> {
    let Some(clauses) = optional(action, field)? else {
        return Ok(Vec::new());
    };
    let clauses: Vec<JsonValue> = from_object(try_to_array(&clauses, field)?.into())
        .map_err(|error| WasmSdkError::invalid_argument(format!("Invalid {field}: {error}")))?;
    clauses
        .iter()
        .map(|clause| {
            parse_where_clause(clause).map_err(|error| {
                WasmSdkError::invalid_argument(format!("{field}: {}", error.message()))
            })
        })
        .collect()
}

/// A price clause `[operator, value]`, parsed as the where clause `["price", operator, value]`
/// would be, so it takes the same operators and values.
fn price_clause(price: &JsValue) -> Result<ValueClause, WasmSdkError> {
    let clause: JsonValue = from_object(price.clone())
        .map_err(|error| WasmSdkError::invalid_argument(format!("Invalid price: {error}")))?;
    let JsonValue::Array(parts) = clause else {
        return Err(WasmSdkError::invalid_argument(
            "price must be an array: [operator, value]",
        ));
    };
    if parts.len() != 2 {
        return Err(WasmSdkError::invalid_argument(
            "price must have exactly 2 elements: [operator, value]",
        ));
    }
    let mut clause = vec![JsonValue::String("price".to_string())];
    clause.extend(parts);
    let clause = JsonValue::Array(clause);
    let WhereClause {
        operator, value, ..
    } = parse_where_clause(&clause)
        .map_err(|error| WasmSdkError::invalid_argument(format!("price: {}", error.message())))?;
    Ok(ValueClause { operator, value })
}

fn parse_address_filter(filter: &JsValue) -> Result<StateTransitionFilter, WasmSdkError> {
    require_object(filter, "addresses")?;
    refuse_unknown_keys(filter, ADDRESS_FILTER_KEYS, "addresses key")?;
    let addresses = try_from_options_with(filter, "addresses", |value| {
        try_to_array(value, "addresses")
    })?
    .iter()
    .map(|address| {
        PlatformAddressWasm::try_from(address)
            .map(PlatformAddress::from)
            .map_err(WasmSdkError::from)
    })
    .collect::<Result<_, _>>()?;
    let role =
        match try_from_options_optional_with(filter, "role", |value| try_to_string(value, "role"))?
        {
            Some(role) => address_role(&role)?,
            None => Role::default(),
        };
    Ok(StateTransitionFilter::Addresses { addresses, role })
}

fn address_role(name: &str) -> Result<Role, WasmSdkError> {
    Ok(match name {
        "any" => Role::Any,
        "sender" => Role::Sender,
        "recipient" => Role::Recipient,
        other => {
            return Err(WasmSdkError::invalid_argument(format!(
                "unknown role {other:?}; expected one of any, sender, recipient"
            )))
        }
    })
}

/// An `IdentifierLike`, as every other call of this SDK takes one.
fn identifier(value: &JsValue) -> Result<Identifier, WasmDppError> {
    IdentifierWasm::try_from(value).map(Identifier::from)
}

/// The start height and settings of `subscribeToEvents`. Each setting left out keeps the
/// Rust SDK's default.
pub(crate) fn parse_options(
    options: &JsValue,
) -> Result<(Option<u64>, SubscriptionConfig), WasmSdkError> {
    let mut config = SubscriptionConfig::default();
    if options.is_undefined() || options.is_null() {
        return Ok((None, config));
    }
    require_object(options, "options")?;
    refuse_unknown_keys(options, OPTION_KEYS, "option")?;
    let from_block_height = optional(options, "fromBlockHeight")?
        .map(|value| exact_u64(&value, "fromBlockHeight"))
        .transpose()?;
    if let Some(sources) =
        try_from_options_optional_with(options, "sources", |value| try_to_u32(value, "sources"))?
    {
        config.sources = usize::try_from(sources).map_err(|_| {
            WasmSdkError::invalid_argument(format!("'sources' {sources} does not fit"))
        })?;
    }
    if let Some(idle_timeout_ms) = optional(options, "idleTimeoutMs")?
        .map(|value| exact_u64(&value, "idleTimeoutMs"))
        .transpose()?
    {
        config.idle_timeout = Duration::from_millis(idle_timeout_ms);
    }
    if let Some(max_backoff_ms) = optional(options, "maxBackoffMs")?
        .map(|value| exact_u64(&value, "maxBackoffMs"))
        .transpose()?
    {
        config.max_backoff = Duration::from_millis(max_backoff_ms);
    }
    if let Some(failures) =
        try_from_options_optional_with(options, "interruptedAfterFailures", |value| {
            try_to_u32(value, "interruptedAfterFailures")
        })?
    {
        config.interrupted_after_failures = failures;
    }
    Ok((from_block_height, config))
}

fn set(object: &Object, key: &str, value: JsValue) -> Result<(), WasmSdkError> {
    Ok(define_own_property(object, key, value)?)
}

fn u32_array(values: &[u32]) -> Array {
    values.iter().map(|&value| JsValue::from(value)).collect()
}

/// The JS value of one event: a plain object told apart by `type`, its heights and times as
/// exact `bigint`s.
pub(crate) fn event_to_js(event: SubscriptionEvent) -> Result<JsValue, WasmSdkError> {
    let object = Object::new();
    match event {
        SubscriptionEvent::StateTransition(event) => {
            let StateTransitionEvent {
                block_height,
                block_time_ms,
                protocol_version,
                state_transition_hash,
                state_transition,
                state_transition_bytes,
                matched_filters,
                matched_batch_positions,
            } = *event;
            set(&object, "type", "stateTransition".into())?;
            set(&object, "blockHeight", BigInt::from(block_height).into())?;
            set(&object, "blockTimeMs", BigInt::from(block_time_ms).into())?;
            set(&object, "protocolVersion", protocol_version.into())?;
            set(
                &object,
                "stateTransitionHash",
                Uint8Array::from(state_transition_hash.as_slice()).into(),
            )?;
            let committed = RawStateTransition {
                transaction: state_transition_bytes,
                witness: None,
            };
            set(
                &object,
                "stateTransition",
                StateTransitionWasm::in_form(state_transition, committed.form()).into(),
            )?;
            set(
                &object,
                "stateTransitionBytes",
                Uint8Array::from(committed.transaction.as_slice()).into(),
            )?;
            set(
                &object,
                "matchedFilters",
                u32_array(&matched_filters).into(),
            )?;
            set(
                &object,
                "matchedBatchPositions",
                u32_array(&matched_batch_positions).into(),
            )?;
        }
        SubscriptionEvent::Checkpoint { block_height } => {
            set(&object, "type", "checkpoint".into())?;
            set(&object, "blockHeight", BigInt::from(block_height).into())?;
        }
        SubscriptionEvent::Interrupted => set(&object, "type", "interrupted".into())?,
        SubscriptionEvent::Resumed => set(&object, "type", "resumed".into())?,
    }
    Ok(object.into())
}

/// What a subscription handle reads: the SDK's subscription, or a test's stand-in.
trait EventSource {
    async fn next(&mut self) -> Result<SubscriptionEvent, SdkError>;
    fn resume_height(&self) -> u64;
}

impl EventSource for StateTransitionSubscription {
    async fn next(&mut self) -> Result<SubscriptionEvent, SdkError> {
        StateTransitionSubscription::next(self).await
    }

    fn resume_height(&self) -> u64 {
        StateTransitionSubscription::resume_height(self)
    }
}

/// What the JS object and every read it started share. Reads hold it, not the JS object, so
/// freeing the object closes the subscription even while a read waits.
struct Handle<S> {
    /// The subscription, between reads; a read holds it while it runs, and it is dropped,
    /// streams and all, once the subscription is closed.
    source: RefCell<Option<S>>,
    /// The subscription's resume height when a read last ended, or when it was closed.
    resume_height: Cell<u64>,
    closed: Cell<bool>,
    /// Dropped on close, which completes `on_close`.
    close_sender: RefCell<Option<oneshot::Sender<()>>>,
    on_close: Shared<oneshot::Receiver<()>>,
    /// Completes once the read started last has ended: the next one waits for it, so reads
    /// run one at a time, in the order `next()` was called.
    last_read: RefCell<Option<Shared<oneshot::Receiver<()>>>>,
}

/// The subscription a read holds: given back when the read ends, or dropped when the
/// subscription was closed meanwhile, whether the read completed or was dropped by the close.
struct Lease<'a, S: EventSource> {
    handle: &'a Handle<S>,
    source: Option<S>,
}

impl<S: EventSource> Drop for Lease<'_, S> {
    fn drop(&mut self) {
        let Some(source) = self.source.take() else {
            return;
        };
        self.handle.resume_height.set(source.resume_height());
        if !self.handle.closed.get() {
            self.handle.source.replace(Some(source));
        }
    }
}

impl<S: EventSource + 'static> Handle<S> {
    fn new(source: S) -> Self {
        let (close_sender, on_close) = oneshot::channel();
        Self {
            resume_height: Cell::new(source.resume_height()),
            source: RefCell::new(Some(source)),
            closed: Cell::new(false),
            close_sender: RefCell::new(Some(close_sender)),
            on_close: on_close.shared(),
            last_read: RefCell::new(None),
        }
    }

    /// The next event, or `None` once the subscription is closed, before or during the read.
    /// The read takes its turn here, when it is called: reads run one at a time, in the order
    /// they were called, whenever each is first polled.
    fn read(
        self: &Rc<Self>,
    ) -> impl Future<Output = Result<Option<SubscriptionEvent>, WasmSdkError>> + 'static {
        let (ended, read_ended) = oneshot::channel::<()>();
        let previous = self.last_read.replace(Some(read_ended.shared()));
        let handle = Rc::clone(self);
        async move {
            let turn = async {
                if let Some(previous) = previous {
                    // Ended or dropped, the read before this one no longer holds the
                    // subscription.
                    let _ = previous.await;
                }
                let source = handle.source.borrow_mut().take();
                let mut lease = Lease {
                    handle: &handle,
                    source,
                };
                let Some(source) = lease.source.as_mut() else {
                    // Closed.
                    return Ok(None);
                };
                let event = source.next().await;
                drop(lease);
                event.map(Some).map_err(WasmSdkError::from)
            };
            // The close is polled first, so a read settles with nothing once the subscription
            // is closed, even when an event became ready in the same wake.
            let outcome = match select(handle.on_close.clone(), Box::pin(turn)).await {
                // Closed: the read is dropped here, and its lease with it, which drops the
                // subscription.
                Either::Left(_) => Ok(None),
                Either::Right((outcome, _)) => outcome,
            };
            drop(ended);
            outcome
        }
    }

    fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        self.close_sender.borrow_mut().take();
        let source = self.source.borrow_mut().take();
        if let Some(source) = source {
            self.resume_height.set(source.resume_height());
        }
    }
}

/// A running subscription to committed state transitions, from `WasmSdk.subscribeToEvents`.
///
/// Call `next()` for each event. Calls made while one is pending wait their turn and settle in
/// the order they were made. `close()`, or freeing the object, ends the subscription: its
/// streams are dropped, a pending `next()` resolves `undefined` at once, and so does every
/// later one. A `next()` that rejects carries the error that ended the subscription, and every
/// later one rejects too. `resumeHeight` stays readable after either, which is when to save it.
#[wasm_bindgen(js_name = StateTransitionSubscription)]
pub struct StateTransitionSubscriptionWasm {
    handle: Rc<Handle<StateTransitionSubscription>>,
}

impl StateTransitionSubscriptionWasm {
    pub(crate) fn new(subscription: StateTransitionSubscription) -> Self {
        Self {
            handle: Rc::new(Handle::new(subscription)),
        }
    }
}

impl Drop for StateTransitionSubscriptionWasm {
    fn drop(&mut self) {
        self.handle.close();
    }
}

#[wasm_bindgen(js_class = StateTransitionSubscription)]
impl StateTransitionSubscriptionWasm {
    /// The next event: a matching transition, a checkpoint, or the news that streaming was
    /// interrupted or resumed. Resolves `undefined` once the subscription is closed, which is
    /// not a failure. Rejects with a `WasmSdkError` when the subscription cannot continue
    /// (a refused request, a transition this SDK cannot decode, an SDK configuration
    /// that cannot verify the requested proofs, or node after node passed over).
    /// Every later call rejects too. Broken streams are resumed without an error.
    #[wasm_bindgen(unchecked_return_type = "Promise<SubscriptionEvent | undefined>")]
    pub fn next(&self) -> Promise {
        let read = self.handle.read();
        future_to_promise(async move {
            match read.await {
                Ok(Some(event)) => event_to_js(event).map_err(Into::into),
                Ok(None) => Ok(JsValue::UNDEFINED),
                Err(error) => Err(error.into()),
            }
        })
    }

    /// End the subscription: drop its streams and settle a pending `next()` with `undefined`.
    /// Calling it again does nothing.
    pub fn close(&self) {
        self.handle.close();
    }

    /// Whether `close()` was called, or the object freed.
    #[wasm_bindgen(getter)]
    pub fn closed(&self) -> bool {
        self.handle.closed.get()
    }

    /// The height a new subscription would start from, to pass as `fromBlockHeight` after a
    /// restart: the last checkpoint + 1, at first the height the subscription started at. It
    /// never goes down. It is the value when the last `next()` settled, or when the
    /// subscription was closed, and stays readable after either.
    #[wasm_bindgen(getter = resumeHeight)]
    pub fn resume_height(&self) -> u64 {
        self.handle.resume_height.get()
    }
}

#[wasm_bindgen]
impl WasmSdk {
    /// Subscribe to committed state transitions that match any of `filters` (1 to 16), block
    /// by block. The filters and options are read before anything is sent. The first stream
    /// is opened before the promise resolves: a request the network refuses rejects here, and
    /// a transient failure is retried by `next()`.
    ///
    /// Nodes serve the stream from protocol version 16. Until the network is proven to run it,
    /// the call rejects with a `ProtocolVersionNotActive` error and opens no stream. When the
    /// SDK verifies proofs (the default), every transition and checkpoint it delivers is
    /// checked against the block the quorum signed.
    #[wasm_bindgen(js_name = "subscribeToEvents")]
    pub async fn subscribe_to_events(
        &self,
        filters: StateTransitionFiltersJs,
        options: Option<SubscribeToEventsOptionsJs>,
    ) -> Result<StateTransitionSubscriptionWasm, WasmSdkError> {
        let filters = parse_filters(&filters.into())?;
        let options: JsValue = options.map(Into::into).unwrap_or(JsValue::UNDEFINED);
        let (from_block_height, config) = parse_options(&options)?;
        let subscription = self
            .inner_sdk()
            .subscribe_to_events(filters, from_block_height, Some(config))
            .await?;
        Ok(StateTransitionSubscriptionWasm::new(subscription))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WasmSdkErrorKind;
    use futures::channel::mpsc;
    use futures::executor::block_on;
    use futures::{poll, StreamExt};
    use std::task::Poll;

    /// A source that gives what the test sends it, waits while nothing is sent, and says when it
    /// was dropped.
    struct Scripted {
        events: mpsc::UnboundedReceiver<Result<SubscriptionEvent, SdkError>>,
        resume_height: Rc<Cell<u64>>,
        dropped: Rc<Cell<bool>>,
    }

    impl EventSource for Scripted {
        async fn next(&mut self) -> Result<SubscriptionEvent, SdkError> {
            match self.events.next().await {
                Some(event) => event,
                None => futures::future::pending().await,
            }
        }

        fn resume_height(&self) -> u64 {
            self.resume_height.get()
        }
    }

    impl Drop for Scripted {
        fn drop(&mut self) {
            self.dropped.set(true);
        }
    }

    struct Fixture {
        handle: Rc<Handle<Scripted>>,
        send: mpsc::UnboundedSender<Result<SubscriptionEvent, SdkError>>,
        resume_height: Rc<Cell<u64>>,
        dropped: Rc<Cell<bool>>,
    }

    fn fixture(resume_height: u64) -> Fixture {
        let (send, events) = mpsc::unbounded();
        let resume_height = Rc::new(Cell::new(resume_height));
        let dropped = Rc::new(Cell::new(false));
        let handle = Rc::new(Handle::new(Scripted {
            events,
            resume_height: Rc::clone(&resume_height),
            dropped: Rc::clone(&dropped),
        }));
        Fixture {
            handle,
            send,
            resume_height,
            dropped,
        }
    }

    fn checkpoint(block_height: u64) -> SubscriptionEvent {
        SubscriptionEvent::Checkpoint { block_height }
    }

    fn height_of(event: Option<SubscriptionEvent>) -> Option<u64> {
        match event {
            Some(SubscriptionEvent::Checkpoint { block_height }) => Some(block_height),
            _ => None,
        }
    }

    #[test]
    fn should_settle_overlapping_reads_in_the_order_they_were_called() {
        let fixture = fixture(1);
        block_on(async {
            let first = fixture.handle.read();
            let second = fixture.handle.read();
            let third = fixture.handle.read();
            fixture.send.unbounded_send(Ok(checkpoint(10))).unwrap();
            fixture.send.unbounded_send(Ok(checkpoint(11))).unwrap();
            fixture.send.unbounded_send(Ok(checkpoint(12))).unwrap();
            // Polled last to first: each still waits for the one called before it.
            let (third, second, first) = futures::join!(third, second, first);
            assert_eq!(height_of(first.unwrap()), Some(10));
            assert_eq!(height_of(second.unwrap()), Some(11));
            assert_eq!(height_of(third.unwrap()), Some(12));
        });
    }

    #[test]
    fn should_settle_a_pending_read_with_nothing_on_close_and_drop_the_source() {
        let fixture = fixture(5);
        block_on(async {
            let mut pending = Box::pin(fixture.handle.read());
            let mut queued = Box::pin(fixture.handle.read());
            assert!(poll!(pending.as_mut()).is_pending());
            assert!(poll!(queued.as_mut()).is_pending());
            fixture.resume_height.set(7);

            fixture.handle.close();

            assert!(matches!(poll!(pending.as_mut()), Poll::Ready(Ok(None))));
            assert!(matches!(poll!(queued.as_mut()), Poll::Ready(Ok(None))));
            assert!(
                fixture.dropped.get(),
                "the close drops the source a read held"
            );
            assert_eq!(fixture.handle.resume_height.get(), 7);
            assert!(fixture.handle.closed.get());
        });
    }

    #[test]
    fn should_settle_a_read_with_nothing_when_closed_as_its_event_arrives() {
        let fixture = fixture(5);
        block_on(async {
            let mut pending = Box::pin(fixture.handle.read());
            assert!(poll!(pending.as_mut()).is_pending());
            fixture.send.unbounded_send(Ok(checkpoint(9))).unwrap();
            fixture.handle.close();
            assert!(matches!(poll!(pending.as_mut()), Poll::Ready(Ok(None))));
        });
        assert!(fixture.dropped.get());
    }

    #[test]
    fn should_settle_every_read_after_close_with_nothing() {
        let fixture = fixture(5);
        fixture.handle.close();
        assert!(
            fixture.dropped.get(),
            "closed between reads, the source is dropped at once"
        );
        fixture.send.unbounded_send(Ok(checkpoint(10))).ok();
        block_on(async {
            for _ in 0..2 {
                let mut read = Box::pin(fixture.handle.read());
                assert!(matches!(poll!(read.as_mut()), Poll::Ready(Ok(None))));
            }
        });
        fixture.handle.close();
        assert_eq!(fixture.handle.resume_height.get(), 5);
    }

    #[test]
    fn should_keep_the_resume_height_of_the_last_read() {
        let fixture = fixture(1);
        block_on(async {
            fixture.resume_height.set((1 << 53) + 1);
            fixture
                .send
                .unbounded_send(Ok(checkpoint(1 << 53)))
                .unwrap();
            let event = fixture.handle.read().await.unwrap();
            assert_eq!(height_of(event), Some(1 << 53));
        });
        assert_eq!(fixture.handle.resume_height.get(), (1 << 53) + 1);
        fixture.handle.close();
        assert_eq!(fixture.handle.resume_height.get(), (1 << 53) + 1);
    }

    #[test]
    fn should_return_an_error_and_keep_the_resume_height_readable() {
        let fixture = fixture(3);
        block_on(async {
            fixture.resume_height.set(4);
            fixture
                .send
                .unbounded_send(Err(SdkError::Generic("ended".to_string())))
                .unwrap();
            let error = fixture.handle.read().await.unwrap_err();
            assert_eq!(error.kind(), WasmSdkErrorKind::Generic);
            assert!(error.message().contains("ended"), "{}", error.message());
        });
        assert_eq!(fixture.handle.resume_height.get(), 4);
        assert!(
            !fixture.dropped.get(),
            "an error alone does not close the subscription"
        );
    }
}

/// Run on wasm32 (see the crate's Cargo.toml): values crossing to and from JS.
#[cfg(all(test, target_arch = "wasm32"))]
mod wasm_tests {
    use super::*;
    use crate::WasmSdkErrorKind;
    use dash_sdk::dapi_grpc::platform::v0::subscribe_to_events_request::{
        SubscribeToEventsRequestV0, Version as RequestVersion,
    };
    use dash_sdk::dapi_grpc::platform::v0::subscribe_to_events_response::subscribe_to_events_response_v0::{
        Checkpoint, Responses,
    };
    use dash_sdk::dapi_grpc::platform::v0::subscribe_to_events_response::{
        SubscribeToEventsResponseV0, Version as ResponseVersion,
    };
    use dash_sdk::dapi_grpc::platform::v0::{SubscribeToEventsRequest, SubscribeToEventsResponse};
    use dash_sdk::dapi_grpc::Message;
    use dash_sdk::dpp::dashcore::Network;
    use dash_sdk::dpp::platform_value::Value;
    use dash_sdk::dpp::serialization::PlatformSerializable;
    use dash_sdk::dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
    use dash_sdk::dpp::state_transition::StateTransition;
    use dash_sdk::dpp::version::PlatformVersion;
    use drive::query::WhereOperator;
    use js_sys::{global, Function, Reflect};
    use rs_dapi_client::{Address, AddressList, DapiClient, DapiRequestExecutor, RequestSettings};
    use sha2::{Digest, Sha256};
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    use wasm_bindgen_test::wasm_bindgen_test;
    use wasm_dpp2::utils::IntoWasm;

    const PAST_SAFE: u64 = (1 << 53) + 1;

    /// The value of a JS expression; `args` are bound to `a`, `b`, `c`.
    fn js(source: &str, args: &[JsValue]) -> JsValue {
        let function = Function::new_with_args("a, b, c", &format!("return ({source});"));
        let arg = |index: usize| args.get(index).cloned().unwrap_or(JsValue::UNDEFINED);
        function
            .call3(&JsValue::UNDEFINED, &arg(0), &arg(1), &arg(2))
            .expect("the expression evaluates")
    }

    fn get(object: &JsValue, key: &str) -> JsValue {
        Reflect::get(object, &JsValue::from_str(key)).expect("readable")
    }

    fn exact(value: JsValue) -> u64 {
        u64::try_from(value.dyn_into::<BigInt>().expect("a bigint")).expect("a u64")
    }

    fn refused(filters: &JsValue) -> String {
        match parse_filters(filters) {
            Ok(filters) => panic!("expected a refusal, got {filters:?}"),
            Err(error) => {
                assert_eq!(error.kind(), WasmSdkErrorKind::InvalidArgument);
                error.message()
            }
        }
    }

    #[wasm_bindgen_test]
    fn should_read_a_document_filter_with_every_field() {
        let owner = IdentifierWasm::from([3; 32]);
        let filters = js(
            "[{ type: 'documents',
                dataContractId: '0101010101010101010101010101010101010101010101010101010101010101',
                documentTypeName: 'note',
                batchOwnerId: a,
                actions: [
                  { action: 'create', newDocumentWhere: [['label', '==', 'x'], ['size', '>', 5]] },
                  { action: 'replace', newDocumentWhere: [['label', 'in', ['x', 'y']]] },
                  { action: 'delete', originalDocumentWhere: [['$id', '==', b]] },
                  { action: 'transfer', ownerIds: [b, new Uint8Array(32).fill(4)] },
                  { action: 'updatePrice', price: ['>=', 100] },
                  { action: 'purchase', ownerIds: [b] },
                ],
            }]",
            &[owner.into(), JsValue::from_str(&"2".repeat(64))],
        );
        let parsed = parse_filters(&filters).expect("valid filters");
        let two = Identifier::new([0x22; 32]);
        let expected = StateTransitionFilter::Documents(DocumentFilter {
            data_contract_id: Identifier::new([1; 32]),
            document_type_name: Some("note".to_string()),
            batch_owner_id: Some(Identifier::new([3; 32])),
            actions: vec![
                DocumentActionMatch::new(DocumentAction::Create)
                    .with_new_document_where(WhereClause {
                        field: "label".to_string(),
                        operator: WhereOperator::Equal,
                        value: Value::Text("x".to_string()),
                    })
                    .with_new_document_where(WhereClause {
                        field: "size".to_string(),
                        operator: WhereOperator::GreaterThan,
                        value: Value::I64(5),
                    }),
                DocumentActionMatch::new(DocumentAction::Replace).with_new_document_where(
                    WhereClause {
                        field: "label".to_string(),
                        operator: WhereOperator::In,
                        value: Value::Array(vec![
                            Value::Text("x".to_string()),
                            Value::Text("y".to_string()),
                        ]),
                    },
                ),
                DocumentActionMatch::new(DocumentAction::Delete).with_original_document_where(
                    WhereClause {
                        field: "$id".to_string(),
                        operator: WhereOperator::Equal,
                        value: Value::Text("2".repeat(64)),
                    },
                ),
                DocumentActionMatch::new(DocumentAction::Transfer)
                    .with_owner_ids([two, Identifier::new([4; 32])]),
                DocumentActionMatch::new(DocumentAction::UpdatePrice).with_price(ValueClause {
                    operator: WhereOperator::GreaterThanOrEquals,
                    value: Value::I64(100),
                }),
                DocumentActionMatch::new(DocumentAction::Purchase).with_owner_ids([two]),
            ],
        });
        assert_eq!(parsed, vec![expected]);
    }

    #[wasm_bindgen_test]
    fn should_read_a_document_filter_without_its_optional_fields() {
        let filters = js(
            "[{ type: 'documents', dataContractId: a }, \
              { type: 'documents', dataContractId: a, actions: [{ action: 'create' }] }]",
            &[js("new Uint8Array(32).fill(9)", &[])],
        );
        let parsed = parse_filters(&filters).expect("valid filters");
        assert_eq!(
            parsed,
            vec![
                StateTransitionFilter::Documents(DocumentFilter::new(Identifier::new([9; 32]))),
                StateTransitionFilter::Documents(
                    DocumentFilter::new(Identifier::new([9; 32]))
                        .with_action(DocumentActionMatch::new(DocumentAction::Create))
                ),
            ]
        );
    }

    #[wasm_bindgen_test]
    fn should_read_an_address_filter_for_each_role() {
        let p2pkh = PlatformAddress::P2pkh([1; 20]);
        let p2sh = PlatformAddress::P2sh([2; 20]);
        let address_object = PlatformAddressWasm::from(PlatformAddress::P2pkh([5; 20]));
        let filters = js(
            "[{ type: 'addresses', addresses: [a, b] },
              { type: 'addresses', addresses: [a], role: 'any' },
              { type: 'addresses', addresses: [b], role: 'sender' },
              { type: 'addresses', addresses: [c], role: 'recipient' }]",
            &[
                Uint8Array::from(p2pkh.to_bytes().as_slice()).into(),
                JsValue::from_str(&p2sh.to_bech32m_string(Network::Testnet)),
                address_object.into(),
            ],
        );
        let parsed = parse_filters(&filters).expect("valid filters");
        let addresses = |addresses: Vec<PlatformAddress>, role: Role| {
            StateTransitionFilter::Addresses { addresses, role }
        };
        assert_eq!(
            parsed,
            vec![
                addresses(vec![p2pkh, p2sh], Role::Any),
                addresses(vec![p2pkh], Role::Any),
                addresses(vec![p2sh], Role::Sender),
                addresses(vec![PlatformAddress::P2pkh([5; 20])], Role::Recipient),
            ]
        );
    }

    #[wasm_bindgen_test]
    fn should_refuse_malformed_filters_naming_what_is_wrong() {
        let id = "'0101010101010101010101010101010101010101010101010101010101010101'";
        let cases: &[(String, &str)] = &[
            ("'not an array'".to_string(), "'filters' must be an array"),
            ("[[]]".to_string(), "filters[0]: a filter must be an object"),
            ("[{}]".to_string(), "'type' is required"),
            ("[{ type: 5 }]".to_string(), "'type' must be a string"),
            (
                "[{ type: 'events' }]".to_string(),
                "unknown filter type \"events\"",
            ),
            (
                format!("[{{ type: 'documents', dataContractId: {id}, addresses: [] }}]"),
                "unknown documents key \"addresses\"",
            ),
            ("[{ type: 'documents' }]".to_string(), "dataContractId"),
            ("[{ type: 'documents', dataContractId: 'nope' }]".to_string(), "filters[0]"),
            (
                format!("[{{ type: 'documents', dataContractId: {id}, documentType: 'note' }}]"),
                "unknown documents key \"documentType\"",
            ),
            (
                format!("[{{ type: 'documents', dataContractId: {id}, actions: {{}} }}]"),
                "'actions' must be an array",
            ),
            (
                format!("[{{ type: 'documents', dataContractId: {id}, actions: [{{}}] }}]"),
                "actions[0]",
            ),
            (
                format!("[{{ type: 'documents', dataContractId: {id}, actions: [{{ action: 'erase' }}] }}]"),
                "unknown action \"erase\"",
            ),
            (
                format!("[{{ type: 'documents', dataContractId: {id}, actions: [{{ action: 'create', where: [] }}] }}]"),
                "unknown action match key \"where\"",
            ),
            (
                format!("[{{ type: 'documents', dataContractId: {id}, actions: [{{ action: 'create', newDocumentWhere: [['a', '~', 1]] }}] }}]"),
                "Unknown operator",
            ),
            (
                format!("[{{ type: 'documents', dataContractId: {id}, actions: [{{ action: 'create', newDocumentWhere: [['a', '==']] }}] }}]"),
                "exactly 3 elements",
            ),
            (
                format!("[{{ type: 'documents', dataContractId: {id}, actions: [{{ action: 'updatePrice', price: 5 }}] }}]"),
                "price must be an array",
            ),
            (
                format!("[{{ type: 'documents', dataContractId: {id}, actions: [{{ action: 'updatePrice', price: ['>', 1, 2] }}] }}]"),
                "exactly 2 elements",
            ),
            (
                format!("[{{ type: 'documents', dataContractId: {id}, actions: [{{ action: 'transfer', ownerIds: ['x'] }}] }}]"),
                "actions[0]",
            ),
            ("[{ type: 'addresses' }]".to_string(), "addresses"),
            ("[{ type: 'addresses', addresses: ['x'] }]".to_string(), "filters[0]"),
            (
                "[{ type: 'addresses', addresses: [], role: 'both' }]".to_string(),
                "unknown role \"both\"",
            ),
            (
                "[{ type: 'addresses', addresses: [], side: 'any' }]".to_string(),
                "unknown addresses key \"side\"",
            ),
        ];
        for (source, expected) in cases {
            let message = refused(&js(source, &[]));
            assert!(
                message.contains(expected),
                "{source}: expected {expected:?} in {message:?}"
            );
        }
    }

    #[wasm_bindgen_test]
    fn should_leave_every_option_not_given_at_the_sdk_default() {
        let defaults = SubscriptionConfig::default();
        for options in [JsValue::UNDEFINED, JsValue::NULL, js("{}", &[])] {
            let (from_block_height, config) = parse_options(&options).expect("valid options");
            assert_eq!(from_block_height, None);
            assert_eq!(config.sources, defaults.sources);
            assert_eq!(config.idle_timeout, defaults.idle_timeout);
            assert_eq!(config.max_backoff, defaults.max_backoff);
            assert_eq!(
                config.interrupted_after_failures,
                defaults.interrupted_after_failures
            );
        }
        let (_, config) = parse_options(&js("{ sources: 3 }", &[])).expect("valid options");
        assert_eq!(config.sources, 3);
        assert_eq!(config.idle_timeout, defaults.idle_timeout);
        assert_eq!(config.max_backoff, defaults.max_backoff);
    }

    #[wasm_bindgen_test]
    fn should_read_every_option_and_keep_heights_exact() {
        let (from_block_height, config) = parse_options(&js(
            "{ fromBlockHeight: 9007199254740993n, sources: 3, idleTimeoutMs: 1500, \
               maxBackoffMs: 2500n, interruptedAfterFailures: 5 }",
            &[],
        ))
        .expect("valid options");
        assert_eq!(from_block_height, Some(PAST_SAFE));
        assert_eq!(config.sources, 3);
        assert_eq!(config.idle_timeout, Duration::from_millis(1500));
        assert_eq!(config.max_backoff, Duration::from_millis(2500));
        assert_eq!(config.interrupted_after_failures, 5);

        let (from_block_height, _) =
            parse_options(&js("{ fromBlockHeight: 42 }", &[])).expect("valid options");
        assert_eq!(from_block_height, Some(42));
    }

    #[wasm_bindgen_test]
    fn should_refuse_malformed_options() {
        for (source, expected) in [
            ("{ fromBlockHeight: 9007199254740993 }", "MAX_SAFE_INTEGER"),
            ("{ fromBlockHeight: -1 }", "non-negative"),
            ("{ fromBlockHeight: 1.5 }", "integer"),
            ("{ sources: 'many' }", "sources"),
            ("{ idleTimeout: 5 }", "unknown option \"idleTimeout\""),
            ("[]", "options must be an object"),
        ] {
            match parse_options(&js(source, &[])) {
                Ok(_) => panic!("{source}: expected a refusal"),
                Err(error) => assert!(
                    error.message().contains(expected),
                    "{source}: expected {expected:?} in {:?}",
                    error.message()
                ),
            }
        }
    }

    #[wasm_bindgen_test]
    fn should_hand_a_matched_transition_to_js_with_exact_heights_and_its_bytes() {
        let transition: StateTransition = IdentityCreditTransferTransitionV0 {
            identity_id: Identifier::new([2; 32]),
            recipient_id: Identifier::new([4; 32]),
            nonce: 1,
            amount: 1_000_000,
            ..Default::default()
        }
        .into();
        let bytes = transition.serialize_to_bytes().expect("serializes");
        let hash: [u8; 32] = Sha256::digest(&bytes).into();
        let event = event_to_js(SubscriptionEvent::StateTransition(Box::new(
            StateTransitionEvent {
                block_height: PAST_SAFE,
                block_time_ms: u64::MAX,
                protocol_version: 16,
                state_transition_hash: hash,
                state_transition: transition,
                state_transition_bytes: bytes.clone(),
                matched_filters: vec![0, 3],
                matched_batch_positions: vec![],
            },
        )))
        .expect("converts");

        assert_eq!(
            get(&event, "type").as_string().as_deref(),
            Some("stateTransition")
        );
        assert_eq!(exact(get(&event, "blockHeight")), PAST_SAFE);
        assert_eq!(exact(get(&event, "blockTimeMs")), u64::MAX);
        assert_eq!(get(&event, "protocolVersion").as_f64(), Some(16.0));
        assert_eq!(
            Uint8Array::new(&get(&event, "stateTransitionHash")).to_vec(),
            hash.to_vec()
        );
        assert_eq!(
            Uint8Array::new(&get(&event, "stateTransitionBytes")).to_vec(),
            bytes
        );
        let wasm = get(&event, "stateTransition")
            .to_wasm::<StateTransitionWasm>("StateTransition")
            .expect("a StateTransition");
        assert_eq!(wasm.to_bytes().expect("serializes"), bytes);
        assert_eq!(wasm.get_hash(false).expect("the id"), hex::encode(hash));
        let matched: Vec<f64> = Array::from(&get(&event, "matchedFilters"))
            .iter()
            .filter_map(|index| index.as_f64())
            .collect();
        assert_eq!(matched, vec![0.0, 3.0]);
        assert_eq!(
            Array::from(&get(&event, "matchedBatchPositions")).length(),
            0
        );
    }

    /// The block holds a transition whose signature travelled beside it without that signature.
    /// The event gives the id of what the block holds, and its transition gives no other one.
    #[wasm_bindgen_test]
    fn should_give_the_id_of_a_transition_signed_beside_only_as_the_hash_of_the_event() {
        let version = PlatformVersion::get(16).expect("protocol version 16");
        let transition: StateTransition = IdentityCreditTransferTransitionV0 {
            identity_id: Identifier::new([2; 32]),
            recipient_id: Identifier::new([4; 32]),
            nonce: 1,
            amount: 1_000_000,
            signature: vec![1; 65].into(),
            ..Default::default()
        }
        .into();
        let raw = RawStateTransition::split(&transition, None, version).expect("splits");
        let event = event_to_js(SubscriptionEvent::StateTransition(Box::new(
            StateTransitionEvent {
                block_height: 1,
                block_time_ms: 1,
                protocol_version: 16,
                state_transition_hash: raw.id(),
                state_transition: StateTransition::deserialize_committed_in_version(
                    &raw.transaction,
                    version,
                )
                .expect("decodes"),
                state_transition_bytes: raw.transaction.clone(),
                matched_filters: vec![0],
                matched_batch_positions: vec![],
            },
        )))
        .expect("converts");

        assert_eq!(
            Uint8Array::new(&get(&event, "stateTransitionHash")).to_vec(),
            raw.id()
        );
        assert_eq!(
            Uint8Array::new(&get(&event, "stateTransitionBytes")).to_vec(),
            raw.transaction
        );
        let wasm = get(&event, "stateTransition")
            .to_wasm::<StateTransitionWasm>("StateTransition")
            .expect("a StateTransition");
        let error = wasm.get_hash(false).expect_err("no id of its own");
        assert!(error.message().contains("stateTransitionHash"), "{error}");
    }

    #[wasm_bindgen_test]
    fn should_hand_the_other_events_to_js_by_type() {
        let checkpoint = event_to_js(SubscriptionEvent::Checkpoint {
            block_height: PAST_SAFE,
        })
        .expect("converts");
        assert_eq!(
            get(&checkpoint, "type").as_string().as_deref(),
            Some("checkpoint")
        );
        assert_eq!(exact(get(&checkpoint, "blockHeight")), PAST_SAFE);
        for (event, name) in [
            (SubscriptionEvent::Interrupted, "interrupted"),
            (SubscriptionEvent::Resumed, "resumed"),
        ] {
            let event = event_to_js(event).expect("converts");
            assert_eq!(get(&event, "type").as_string().as_deref(), Some(name));
            assert_eq!(Object::keys(event.unchecked_ref()).length(), 1);
        }
    }

    fn checkpoint_frame(block_height: u64) -> Uint8Array {
        let message = SubscribeToEventsResponse {
            version: Some(ResponseVersion::V0(SubscribeToEventsResponseV0 {
                responses: Some(Responses::Checkpoint(Checkpoint {
                    block_height,
                    block_proof: None,
                })),
            })),
        }
        .encode_to_vec();
        let mut frame = vec![0];
        frame.extend_from_slice(&(message.len() as u32).to_be_bytes());
        frame.extend_from_slice(&message);
        Uint8Array::from(frame.as_slice())
    }

    /// Resolves after `ms` milliseconds.
    async fn after(ms: u32) {
        let promise = js(
            "new Promise((resolve) => setTimeout(resolve, a))",
            &[JsValue::from(ms)],
        );
        JsFuture::from(Promise::from(promise))
            .await
            .expect("the timer resolves");
    }

    /// The browser transport streams a server-streaming call: each message of
    /// `subscribeToEvents` is read as soon as its bytes arrive, while the response body is still
    /// open, and dropping the stream aborts the request. The global `fetch` serves a body the
    /// test feeds, so no network is touched.
    #[wasm_bindgen_test]
    async fn should_read_each_stream_message_as_it_arrives_through_the_web_transport() {
        let global = global();
        let original = get(&global, "fetch");
        js(
            "(globalThis.__subscriptionStream = { aborted: false, controller: undefined }, \
              globalThis.fetch = async (input, init) => { \
                const request = input instanceof Request ? input : new Request(input, init); \
                const state = globalThis.__subscriptionStream; \
                state.url = request.url; \
                const signal = (init && init.signal) || request.signal; \
                signal.addEventListener('abort', () => { state.aborted = true; }); \
                const body = new ReadableStream({ start(controller) { state.controller = controller; } }); \
                const response = new Response(body, { headers: { 'content-type': 'application/grpc-web+proto' } }); \
                Object.defineProperty(response, 'url', { value: request.url }); \
                return response; \
              })",
            &[],
        );
        let state = get(&global, "__subscriptionStream");
        let send = |frame: Uint8Array| {
            js("a.controller.enqueue(b)", &[state.clone(), frame.into()]);
        };

        let address: Address = "https://dapi.test:1443".parse().expect("an address");
        let client = DapiClient::new(
            AddressList::from_iter([address]),
            RequestSettings::default(),
        );
        let request = SubscribeToEventsRequest {
            version: Some(RequestVersion::V0(SubscribeToEventsRequestV0 {
                filters: vec![],
                from_block_height: Some(42),
            })),
        };
        let mut messages = client
            .execute(request, RequestSettings::default())
            .await
            .expect("the stream opens")
            .inner;
        assert_eq!(
            get(&state, "url").as_string().as_deref(),
            Some("https://dapi.test:1443/org.dash.platform.dapi.v0.Platform/subscribeToEvents")
        );

        for height in [41, 42] {
            send(checkpoint_frame(height));
            let read = Box::pin(messages.message());
            let message = match select(read, Box::pin(after(5_000))).await {
                Either::Left((message, _)) => message.expect("a message").expect("not the end"),
                Either::Right(_) => {
                    panic!("message {height} did not arrive while the stream was open")
                }
            };
            let Some(ResponseVersion::V0(SubscribeToEventsResponseV0 {
                responses: Some(Responses::Checkpoint(checkpoint)),
            })) = message.version
            else {
                panic!("expected a checkpoint, got {message:?}");
            };
            assert_eq!(checkpoint.block_height, height);
        }

        assert_eq!(get(&state, "aborted").as_bool(), Some(false));
        drop(messages);
        assert_eq!(
            get(&state, "aborted").as_bool(),
            Some(true),
            "dropping the stream aborts the request"
        );
        Reflect::set(&global, &JsValue::from_str("fetch"), &original).expect("restore the fetch");
    }
}
