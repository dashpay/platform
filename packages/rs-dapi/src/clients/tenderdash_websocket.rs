use crate::{
    DAPIResult, DapiError,
    clients::{CONNECT_TIMEOUT, tenderdash_client::ExecTxResult},
    utils::{deserialize_string_or_number, deserialize_to_string, generate_jsonrpc_id},
};
use base64::prelude::{BASE64_STANDARD, Engine as _};
use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::{
    sync::{broadcast, watch},
    time::{Instant, sleep_until, timeout},
};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use tracing::{debug, error, info, trace, warn};

/// A wait can report a result without the payload, but a state proof needs
/// to distinguish an omitted transaction from a corrupt encoding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TransactionBytes {
    Present(Vec<u8>),
    Missing,
    InvalidBase64(String),
}

impl TransactionBytes {
    pub(crate) fn decode(encoded: Option<&str>) -> Self {
        match BASE64_STANDARD.decode(encoded.unwrap_or_default()) {
            Ok(bytes) if !bytes.is_empty() => Self::Present(bytes),
            Ok(_) => Self::Missing,
            Err(error) => Self::InvalidBase64(error.to_string()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransactionEvent {
    pub hash: String,
    pub height: u64,
    pub result: TransactionResult,
    pub tx: TransactionBytes,
}

/// Block event placeholder (TODO)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockEvent {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TransactionResult {
    Success,
    Error {
        code: u32,
        info: String,
        data: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TenderdashWsMessage {
    jsonrpc: String,
    id: Option<serde_json::Value>,
    result: Option<serde_json::Value>,
    error: Option<serde_json::Value>,
}

/// What a message means for the subscriptions.
#[derive(Debug, PartialEq, Eq)]
enum Subscription {
    Kept,
    /// Tenderdash ended the one to transactions, for this reason.
    Ended(String),
    /// Tenderdash did not take the request for transactions, for this reason.
    Refused(String),
    /// Tenderdash refused or ended the one to blocks, for this reason.
    BlocksFailed(String),
}

/// The subscription to transactions, as one connection knows it.
#[derive(Debug, Default)]
struct TransactionsSubscription {
    /// The id of its request, which Tenderdash names in all it sends for it.
    id: String,
    is_confirmed: bool,
    /// Whether a block was announced since the confirmation. Only the events of later blocks are
    /// sure to come: part of that one's can have been sent before the subscription began.
    is_complete: bool,
    /// By height, how many transaction events a block announced since then still owes. Below
    /// zero for events that came before their block.
    missing_events: BTreeMap<u64, i64>,
    /// Whether an event came since the last block.
    has_new_events: bool,
}

impl TransactionsSubscription {
    fn new(id: String) -> Self {
        Self {
            id,
            ..Self::default()
        }
    }

    /// Whether an earlier event got lost: Tenderdash sends the events of a subscription in order,
    /// so none comes any more for a block before this one.
    fn event_arrived(&mut self, height: u64) -> bool {
        *self.missing_events.entry(height).or_default() -= 1;
        self.has_new_events = true;
        self.missing_events
            .range(..height)
            .any(|(_, missing)| *missing > 0)
    }

    /// Whether the events stopped although blocks still owe some. Tenderdash can fail to say that
    /// it ended the subscription, as that message gets no place in a full send buffer. It ends
    /// in the middle of a block when the block holds too many transactions.
    ///
    /// The events of a block can arrive a little after the next block, and later than that only
    /// in an unbroken stream.
    fn is_silent_at(&mut self, height: u64, transactions: usize) -> bool {
        if self.is_complete {
            *self.missing_events.entry(height).or_default() += transactions as i64;
        }
        self.is_complete = self.is_confirmed;
        let is_settled = |block: u64| block + 2 <= height;
        self.missing_events
            .retain(|block, missing| *missing > 0 || !is_settled(*block));
        let owes_events = self
            .missing_events
            .iter()
            .any(|(block, missing)| *missing > 0 && is_settled(*block));
        !std::mem::take(&mut self.has_new_events) && owes_events
    }
}

const TRANSACTIONS_QUERY: &str = "tm.event = 'Tx'";
const BLOCKS_QUERY: &str = "tm.event = 'NewBlock'";

/// A request about the events of a query, after its id.
fn event_request(method: &str, query: &str) -> (String, Message) {
    let id = generate_jsonrpc_id();
    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "method": method,
        "id": id,
        "params": { "query": query }
    });
    (id, Message::Text(request.to_string().into()))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TxEvent {
    #[serde(deserialize_with = "deserialize_string_or_number")]
    height: u64,
    tx: Option<String>,
    result: Option<ExecTxResult>,
    events: Option<Vec<EventAttribute>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EventAttribute {
    key: String,
    #[serde(deserialize_with = "deserialize_to_string")]
    value: String,
}

/// How long to wait before subscribing again after Tenderdash ended a subscription.
const RESUBSCRIBE_DELAY: Duration = Duration::from_millis(200);

/// How long to wait before subscribing again after Tenderdash refused a subscription.
const REFUSED_RESUBSCRIBE_DELAY: Duration = match cfg!(test) {
    true => Duration::from_millis(500),
    false => Duration::from_secs(10),
};

/// When transaction events may have got lost.
#[derive(Debug, Clone, Copy, Default)]
struct EventGaps {
    /// How often events may have got lost so far.
    count: u64,
    /// Whether the last gap goes on. It ends with the second block after Tenderdash confirmed a
    /// new subscription: the index holds every transaction whose event got lost by then.
    is_open: bool,
}

/// Tells one wait whether an event it waits for may have got lost since the wait began.
#[derive(Debug)]
pub(crate) struct LostEvents {
    gaps: watch::Receiver<EventGaps>,
    /// The number of gaps that did not concern this wait. `None` if it began during a gap, which
    /// concerns it even once it is over.
    count_before: Option<u64>,
}

impl LostEvents {
    /// Returns once events may have got lost, which can be the case from the start.
    pub(crate) async fn possible(&mut self) {
        let before = self.count_before;
        // Without the client no event comes any more, so an error means the same.
        let _ = self.gaps.wait_for(|gaps| Some(gaps.count) != before).await;
    }
}

/// The transaction events of one block, by transaction hash.
#[derive(Debug, Default)]
struct BlockTransactionEvents {
    height: u64,
    events: HashMap<String, TransactionEvent>,
}

#[derive(Debug)]
pub struct TenderdashWebSocketClient {
    ws_url: String,
    event_sender: broadcast::Sender<TransactionEvent>,
    /// The events of the newest block that had any, see [`Self::newest_block_event`].
    newest_block_events: Mutex<BlockTransactionEvents>,
    is_connected: Arc<AtomicBool>,
    block_sender: broadcast::Sender<BlockEvent>,
    event_gaps: watch::Sender<EventGaps>,
}

impl TenderdashWebSocketClient {
    /// Create a WebSocket client with broadcast channels for transactions and blocks.
    pub fn new(ws_url: String, buffer_size: usize) -> Self {
        let (event_sender, _) = broadcast::channel(buffer_size);
        let (block_sender, _) = broadcast::channel(buffer_size);

        Self {
            ws_url,
            event_sender,
            newest_block_events: Mutex::default(),
            is_connected: Arc::new(AtomicBool::new(false)),
            block_sender,
            event_gaps: watch::Sender::default(),
        }
    }

    /// Subscribe to transaction event updates emitted by the listener.
    pub fn subscribe(&self) -> broadcast::Receiver<TransactionEvent> {
        self.event_sender.subscribe()
    }

    /// The event of the transaction with this uppercase hex hash, if the newest block with
    /// transactions holds it and its event has arrived.
    ///
    /// These are the transactions Tenderdash's index can still lack after their event was sent.
    /// Tenderdash sends the events of a block one by one, and writes the whole block to the
    /// index just before it sends the last one. It sends nothing of a later block before that,
    /// so the index holds every transaction whose event is no longer kept here. Events that got
    /// lost are the exception, see [`Self::lost_events`].
    pub(crate) fn newest_block_event(&self, hash: &str) -> Option<TransactionEvent> {
        self.newest_block_events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .events
            .get(hash)
            .cloned()
    }

    /// Watch for transaction events that may get lost from now on: Tenderdash ends a
    /// subscription when a block holds more transactions than it buffers for a subscriber, and
    /// a connection can break. What was sent meanwhile does not come again.
    pub(crate) fn lost_events(&self) -> LostEvents {
        let gaps = self.event_gaps.subscribe();
        let count_before = {
            let gaps = gaps.borrow();
            (!gaps.is_open).then_some(gaps.count)
        };
        LostEvents { gaps, count_before }
    }

    /// Events may get lost from now on, until [`Self::close_event_gap`].
    fn open_event_gap(&self) {
        self.event_gaps.send_modify(|gaps| {
            gaps.count += 1;
            gaps.is_open = true;
        });
    }

    /// Report events that got lost on their way to the waits, after they reached this client. Whoever
    /// begins to wait later finds them kept, see [`Self::newest_block_event`].
    pub(crate) fn report_lost_events(&self) {
        self.event_gaps.send_modify(|gaps| gaps.count += 1);
    }

    fn close_event_gap(&self) {
        self.event_gaps
            .send_if_modified(|gaps| std::mem::take(&mut gaps.is_open));
    }

    /// Keep the event for [`Self::newest_block_event`], then send it to the subscribers.
    ///
    /// It is kept first, so that whoever subscribes too late to receive it finds it kept. Only
    /// the listener calls this, one event after another in the order Tenderdash sent them: an
    /// event of another block drops the kept ones, which the index must hold by then.
    fn publish(&self, event: TransactionEvent) {
        {
            let mut newest = self
                .newest_block_events
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            // Any other height starts anew, a lower one too: a chain can be reset
            if newest.height != event.height {
                newest.height = event.height;
                newest.events.clear();
            }
            newest.events.insert(event.hash.clone(), event.clone());
        }

        // Sending fails only when there are no subscribers
        let _ = self.event_sender.send(event);
    }

    /// Indicate whether a WebSocket connection is currently active.
    pub fn is_connected(&self) -> bool {
        self.is_connected.load(Ordering::Relaxed)
    }

    /// Subscribe to Tenderdash new-block notifications.
    pub fn subscribe_blocks(&self) -> broadcast::Receiver<BlockEvent> {
        self.block_sender.subscribe()
    }

    /// Report a connection, for a test that delivers the events itself.
    #[cfg(test)]
    pub(crate) fn set_connected_for_test(&self) {
        self.is_connected.store(true, Ordering::Relaxed);
    }

    /// Lose events as when Tenderdash ends the subscription, for a test without a connection.
    #[cfg(test)]
    pub(crate) fn lose_events_for_test(&self) {
        self.open_event_gap();
    }

    /// Publish an event as the listener does, for a test without a connection.
    #[cfg(test)]
    pub(crate) fn publish_for_test(&self, event: TransactionEvent) {
        self.publish(event);
    }

    /// Test WebSocket connection without establishing a persistent connection
    pub async fn test_connection(ws_url: &str) -> DAPIResult<()> {
        tracing::trace!("Testing WebSocket connection to {}", ws_url);

        // Validate URL format
        let _url = url::Url::parse(ws_url)?;

        // Try to connect
        let (mut ws_stream, _) = timeout(CONNECT_TIMEOUT, connect_async(ws_url))
            .await
            .map_err(|e| {
                DapiError::timeout(format!("WebSocket connection test timed out: {e}"))
            })??;

        ws_stream
            .close(None)
            .await
            .map_err(|e| DapiError::Client(format!("WebSocket connection close failed: {e}")))?;
        tracing::trace!("WebSocket connection test successful");
        Ok(())
    }

    /// Establish a WebSocket connection, subscribe to events, and forward messages to subscribers.
    pub async fn connect_and_listen(&self) -> DAPIResult<()> {
        let result = self.listen().await;
        if self.is_connected.swap(false, Ordering::Relaxed) {
            self.open_event_gap();
        }
        result
    }

    async fn listen(&self) -> DAPIResult<()> {
        tracing::trace!(ws_url = self.ws_url, "Connecting to Tenderdash WebSocket");

        // Validate URL format
        let _url = url::Url::parse(&self.ws_url)?;
        let (ws_stream, _) = timeout(CONNECT_TIMEOUT, connect_async(&self.ws_url))
            .await
            .map_err(|e| DapiError::timeout(format!("WebSocket connect timed out: {e}")))??;

        // Waits can begin from now on, but the subscription begins a little later
        self.open_event_gap();
        self.is_connected.store(true, Ordering::Relaxed);
        tracing::debug!(ws_url = self.ws_url, "Connected to Tenderdash WebSocket");

        let (mut ws_sender, mut ws_receiver) = ws_stream.split();

        // Subscribe to new block events, first in case Tenderdash takes only one more subscription
        let (blocks_id, subscribe_block_msg) = event_request("subscribe", BLOCKS_QUERY);
        ws_sender.send(subscribe_block_msg).await?;

        // Subscribe to transaction events
        let (id, subscribe_msg) = event_request("subscribe", TRANSACTIONS_QUERY);
        let mut transactions = TransactionsSubscription::new(id);
        ws_sender.send(subscribe_msg).await?;

        debug!("Subscribed to Tenderdash transaction events");

        // The block events keep coming meanwhile, as cached answers depend on them
        let mut subscribe_again_at: Option<Instant> = None;

        // Listen for messages
        loop {
            let subscribe_again = async {
                match subscribe_again_at {
                    Some(at) => sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            let msg = tokio::select! {
                msg = ws_receiver.next() => msg,
                _ = subscribe_again => {
                    subscribe_again_at = None;
                    // Tenderdash refuses a second subscription if it still has the first one
                    let (_, unsubscribe_msg) = event_request("unsubscribe", TRANSACTIONS_QUERY);
                    ws_sender.send(unsubscribe_msg).await?;
                    let (id, subscribe_msg) = event_request("subscribe", TRANSACTIONS_QUERY);
                    transactions = TransactionsSubscription::new(id);
                    ws_sender.send(subscribe_msg).await?;
                    continue;
                }
            };
            let Some(msg) = msg else {
                break;
            };
            match msg {
                Ok(Message::Text(text)) => {
                    match self
                        .handle_message(&text, &blocks_id, &mut transactions)
                        .await
                    {
                        Ok(Subscription::Kept) => {}
                        Ok(Subscription::Ended(reason)) => {
                            warn!(
                                reason,
                                "Tenderdash ended the subscription to transactions, \
                                 subscribing again"
                            );
                            self.open_event_gap();
                            transactions = TransactionsSubscription::default();
                            subscribe_again_at = Some(Instant::now() + RESUBSCRIBE_DELAY);
                        }
                        Ok(Subscription::Refused(reason)) => {
                            error!(
                                reason,
                                retry_in_secs = REFUSED_RESUBSCRIBE_DELAY.as_secs(),
                                "Tenderdash refused the subscription to transactions"
                            );
                            self.open_event_gap();
                            transactions = TransactionsSubscription::default();
                            subscribe_again_at = Some(Instant::now() + REFUSED_RESUBSCRIBE_DELAY);
                        }
                        Ok(Subscription::BlocksFailed(reason)) => {
                            // The caller connects again after a while
                            return Err(DapiError::Client(format!(
                                "Tenderdash does not send block events: {reason}"
                            )));
                        }
                        Err(e) => warn!("Failed to handle WebSocket message: {}", e),
                    }
                }
                Ok(Message::Close(_)) => {
                    info!("WebSocket connection closed");
                    break;
                }
                Err(e) => {
                    error!("WebSocket error: {}", e);
                    break;
                }
                _ => {
                    // Ignore other message types (ping, pong, binary)
                }
            }
        }

        info!("Disconnected from Tenderdash WebSocket");

        Ok(())
    }

    /// Process a raw WebSocket message, dispatching block and transaction events. Says what it
    /// means for the subscriptions.
    async fn handle_message(
        &self,
        message: &str,
        blocks_id: &str,
        transactions: &mut TransactionsSubscription,
    ) -> DAPIResult<Subscription> {
        let ws_message: TenderdashWsMessage = serde_json::from_str(message).inspect_err(|e| {
            debug!(
                "Failed to parse WebSocket message as TenderdashWsMessage: {}",
                e
            );
            trace!("Raw message: {}", message);
        })?;

        let id = ws_message.id.as_ref().and_then(|id| id.as_str());
        if let Some(error) = &ws_message.error
            && id == Some(blocks_id)
        {
            return Ok(Subscription::BlocksFailed(error.to_string()));
        }
        let is_about_transactions = id == Some(transactions.id.as_str());
        if let Some(error) = ws_message.error.filter(|_| is_about_transactions) {
            return Ok(match transactions.is_confirmed {
                true => Subscription::Ended(error.to_string()),
                false => Subscription::Refused(error.to_string()),
            });
        }

        // Skip other non-event messages
        let Some(result) = ws_message.result else {
            return Ok(Subscription::Kept);
        };

        if is_about_transactions && result.get("query").is_none() {
            transactions.is_confirmed = true;
            return Ok(Subscription::Kept);
        }

        // NewBlock notifications include a query matching NewBlock
        if let Some(query) = result.get("query").and_then(|q| q.as_str())
            && query.contains("NewBlock")
        {
            if transactions.is_complete {
                self.close_event_gap();
            }
            let _ = self.block_sender.send(BlockEvent {});
            let block = result.pointer("/data/value/block");
            let height = block
                .and_then(|block| block.pointer("/header/height")?.as_str()?.parse().ok())
                .unwrap_or_default();
            let count = block
                .and_then(|block| block.pointer("/data/txs")?.as_array())
                .map_or(0, Vec::len);
            return Ok(match transactions.is_silent_at(height, count) {
                true => Subscription::Ended("its events stopped".to_string()),
                false => Subscription::Kept,
            });
        }

        // Check if this is a tx event message
        if result.get("events").is_some()
            && let Some(data) = result.get("data")
            && let Some(value) = data.get("value")
        {
            let tx_event: TxEvent = serde_json::from_value(value.clone())?;
            let is_one_lost = transactions.event_arrived(tx_event.height);
            self.handle_tx_event(tx_event, &result).await?;
            if is_one_lost {
                return Ok(Subscription::Ended("an event is missing".to_string()));
            }
        }

        Ok(Subscription::Kept)
    }

    /// Convert a Tenderdash transaction event payload into broadcastable events.
    async fn handle_tx_event(
        &self,
        tx_event: TxEvent,
        outer_result: &serde_json::Value,
    ) -> DAPIResult<()> {
        // Extract all transaction hashes from events
        let hashes = self.extract_all_tx_hashes(&tx_event.events, outer_result)?;

        if hashes.is_empty() {
            warn!(
                ?tx_event,
                "No transaction hashes found in event attributes for event.",
            );
            return Err(DapiError::TransactionHashNotFound);
        }

        // Log if we found multiple hashes (unusual case)
        if hashes.len() > 1 {
            warn!(
                "Found {} transaction hashes in single WebSocket message: {:?}",
                hashes.len(),
                hashes
            );
        }

        // Process each hash (typically just one)
        for hash in hashes {
            let height = tx_event.height;

            // Still deliver the result to waiters that do not need the bytes.
            let tx = TransactionBytes::decode(tx_event.tx.as_deref());
            if let TransactionBytes::InvalidBase64(error) = &tx {
                warn!(
                    hash = %hash,
                    %error,
                    "Failed to base64-decode transaction bytes from Tenderdash event"
                );
            }

            // Determine transaction result
            let result = if let Some(tx_result) = &tx_event.result {
                if tx_result.code == 0 {
                    TransactionResult::Success
                } else {
                    TransactionResult::Error {
                        code: tx_result.code,
                        info: tx_result.info.clone(),
                        data: if tx_result.data.is_empty() {
                            None
                        } else {
                            Some(tx_result.data.clone())
                        },
                    }
                }
            } else {
                TransactionResult::Success
            };

            let transaction_event = TransactionEvent {
                hash: hash.clone(),
                height,
                result: result.clone(),
                tx: tx.clone(),
            };

            debug!(hash = %hash, "Broadcasting transaction event for hash");

            self.publish(transaction_event);
        }

        Ok(())
    }

    /// Gather unique transaction hashes from outer and inner event attribute sets.
    fn extract_all_tx_hashes(
        &self,
        inner_events: &Option<Vec<EventAttribute>>,
        outer_result: &serde_json::Value,
    ) -> DAPIResult<Vec<String>> {
        let mut hashes = Vec::new();

        // First extract from outer events (result.events) - this is the primary location
        if let Some(outer_events) = outer_result.get("events").and_then(|e| e.as_array()) {
            for event in outer_events {
                if let Some(event_type) = event.get("type").and_then(|t| t.as_str())
                    && event_type == "tx"
                    && let Some(attributes) = event.get("attributes").and_then(|a| a.as_array())
                {
                    for attr in attributes {
                        if let (Some(key), Some(value)) = (
                            attr.get("key").and_then(|k| k.as_str()),
                            attr.get("value").and_then(|v| v.as_str()),
                        ) && key == "hash"
                        {
                            hashes.push(normalize_event_hash(value));
                        }
                    }
                }
            }
        }

        // Also check inner events (TxEvent.events) as fallback
        if let Some(events) = inner_events {
            for event in events {
                if event.key == "hash" {
                    hashes.push(normalize_event_hash(&event.value));
                }
            }
        }

        // Remove duplicates while preserving order efficiently
        let mut seen = BTreeSet::new();
        let unique_hashes: Vec<String> = hashes
            .into_iter()
            .filter(|hash| seen.insert(hash.clone()))
            .collect();

        Ok(unique_hashes)
    }
}

/// Normalize hash strings by trimming prefixes and uppercasing hexadecimal characters.
fn normalize_event_hash(value: &str) -> String {
    let trimmed = value.trim();
    let without_prefix = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);

    if without_prefix.chars().all(|c| c.is_ascii_hexdigit()) {
        without_prefix.to_uppercase()
    } else {
        without_prefix.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::task::JoinHandle;
    use tokio_tungstenite::{WebSocketStream, accept_async};

    #[test]
    fn test_tx_event_deserialization_with_string_height() {
        let json_data = json!({
            "height": "12345",
            "tx": "dGVzdA==",
            "result": {
                "code": 0,
                "data": null,
                "info": "",
                "log": ""
            },
            "events": []
        });

        let tx_event: TxEvent = serde_json::from_value(json_data).unwrap();
        assert_eq!(tx_event.height, 12345);
    }

    #[test]
    fn test_tx_event_deserialization_with_integer_height() {
        let json_data = json!({
            "height": 12345,
            "tx": "dGVzdA==",
            "result": {
                "code": 0,
                "data": null,
                "info": "",
                "log": ""
            },
            "events": []
        });

        let tx_event: TxEvent = serde_json::from_value(json_data).unwrap();
        assert_eq!(tx_event.height, 12345);
    }

    #[test]
    fn test_tx_result_deserialization_with_string_code() {
        let json_data = json!({
            "code": "1005",
            "data": null,
            "info": "test error",
            "log": ""
        });

        let tx_result: ExecTxResult = serde_json::from_value(json_data).unwrap();
        assert_eq!(tx_result.code, 1005);
    }

    #[test]
    fn test_tx_result_deserialization_with_integer_code() {
        let json_data = json!({
            "code": 1005,
            "data": null,
            "info": "test error",
            "log": ""
        });

        let tx_result: ExecTxResult = serde_json::from_value(json_data).unwrap();
        assert_eq!(tx_result.code, 1005);
    }

    #[test]
    fn test_tx_result_deserialization_with_missing_code() {
        let json_data = json!({
            "gas_used": 905760,
            "data": null,
            "info": "",
            "log": ""
        });

        let tx_result: ExecTxResult = serde_json::from_value(json_data).unwrap();
        assert_eq!(tx_result.code, 0); // Should default to 0 (success)
    }

    #[test]
    fn test_real_websocket_message_deserialization() {
        // This is the actual WebSocket message that was causing the "missing field `code`" error
        let json_data = json!({
            "height": 1087,
            "tx": "BwBKtJbhBYdn6SJx+oezzOb0KjQAhV2vh0pXlAsN3u0soZ1vsfjXvOK0TA6z9UnzQoIRj2entd3N2XUQ8qmFOYML/DuaygABAANBIIBqaHzVMKT/AvClrEuKY6/kwgtQmZmaOGSOrLqGEhrBVf62e/mcTkqIrUruBQ/xdtxDYs0tj/32zt+yVTJH7j8=",
            "result": {
                "gas_used": 905760
                // Note: no "code" field - should default to 0
            },
            "events": [
                {
                    "key": "hash",
                    "value": "13F2EF4097320B234DECCEF063FDAE6A0845AF4380CEC15F2185CE9FACC6EBD5"
                },
                {
                    "key": "height",
                    "value": "1087"
                }
            ]
        });

        let tx_event: TxEvent = serde_json::from_value(json_data).unwrap();

        // Verify all fields are correctly deserialized
        assert_eq!(tx_event.height, 1087);
        assert!(tx_event.tx.is_some());

        // Verify the result has default code of 0 (success)
        let result = tx_event.result.unwrap();
        assert_eq!(result.code, 0);

        // Verify events are correctly parsed
        let events = tx_event.events.unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].key, "hash");
        assert_eq!(
            events[0].value,
            "13F2EF4097320B234DECCEF063FDAE6A0845AF4380CEC15F2185CE9FACC6EBD5"
        );
        assert_eq!(events[1].key, "height");
        assert_eq!(events[1].value, "1087"); // String conversion of integer value
    }

    #[test]
    fn test_full_websocket_message_deserialization() {
        // This is the complete WebSocket message that was failing, including the outer JSON-RPC wrapper
        let full_message = r#"{
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "subscription_id": "",
                "query": "tm.event = 'Tx'",
                "data": {
                    "type": "tendermint/event/Tx",
                    "value": {
                        "height": 1087,
                        "tx": "BwBKtJbhBYdn6SJx+oezzOb0KjQAhV2vh0pXlAsN3u0soZ1vsfjXvOK0TA6z9UnzQoIRj2entd3N2XUQ8qmFOYML/DuaygABAANBIIBqaHzVMKT/AvClrEuKY6/kwgtQmZmaOGSOrLqGEhrBVf62e/mcTkqIrUruBQ/xdtxDYs0tj/32zt+yVTJH7j8=",
                        "result": {
                            "gas_used": 905760
                        }
                    }
                },
                "events": [
                    {
                        "type": "tm",
                        "attributes": [
                            {
                                "key": "event",
                                "value": "Tx",
                                "index": false
                            }
                        ]
                    },
                    {
                        "type": "tx",
                        "attributes": [
                            {
                                "key": "hash",
                                "value": "13F2EF4097320B234DECCEF063FDAE6A0845AF4380CEC15F2185CE9FACC6EBD5",
                                "index": false
                            }
                        ]
                    },
                    {
                        "type": "tx",
                        "attributes": [
                            {
                                "key": "height",
                                "value": "1087",
                                "index": false
                            }
                        ]
                    }
                ]
            }
        }"#;

        // Test that the outer message parses correctly
        let ws_message: TenderdashWsMessage = serde_json::from_str(full_message).unwrap();
        assert_eq!(ws_message.jsonrpc, "2.0");
        assert!(ws_message.result.is_some());

        // Test that we can extract the inner tx event data
        let result = ws_message.result.unwrap();
        let data = result.get("data").unwrap();
        let value = data.get("value").unwrap();

        // This should deserialize without the "missing field `code`" error
        let tx_event: TxEvent = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(tx_event.height, 1087);

        // Verify the result defaults to code 0 when missing
        let tx_result = tx_event.result.unwrap();
        assert_eq!(tx_result.code, 0);
    }

    #[test]
    fn test_hash_in_outer_events_websocket_message() {
        // This reproduces the actual failing WebSocket message structure where the hash
        // is in the outer events array, not in the inner tx_event.events
        let full_message = r#"{
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "subscription_id": "",
                "query": "tm.event = 'Tx'",
                "data": {
                    "type": "tendermint/event/Tx",
                    "value": {
                        "height": 1143,
                        "tx": "AwAEAAACAAAAABRoMDrccS7MNWBQ3j8+Irst5weWvAAAAQIAAQAAFDDoQkib1LvN+VIdf/tBEjPb8tmgAAACAgACAAAUjB/xAqiSZfRjX/0gvUCXATi06uQAAAMCAwEAABSqQPiOK2TfNerKRS3LkaD2x8G6GwAAxgEBcFMtXqPhk3AVd47C+6SSmXWl6BS8ehgBC6CSbbbU8hQBAAAAQCPGVEX1xA4ur9Iz2LdDyyfS8YE4x5Q6mYG/SS0xAGx6v3Gcn7oGsRFemDL+rYN5/cg3CqDLrXIl2SsotyB5BI79o8jb7Nf6MwHM0ZKU3ikwss37YUwNvJkZ57UZPf4txIqg7qN0oEjEynsX4tjv6BWrPlaEWTiyVjuYOCbuvHZBpPQ55cJ4+9ya/05J1C8KdIjaGuyB1r0yA6eLaXNBmu8DAAgAAXBTLV6j4ZNwFXeOwvukkpl1pegUvHoYAQugkm221PIUAQAAAGpHMEQCIC4nPoswVruvuSo5uIMs8vW7N1IowC8PxfjYlTnUy4fXAiAsgVn9e1kGYaunZI+LOeiJ1ghEMAS7u5WPP13tS7L9ZQEhA1xnCKgAxtiWPLxpfBMPmBetAiJKQn//lQLmSMatlduV/////wLA6iEBAAAAAAJqABiPRzkAAAAAGXapFDPxaffrRV2b5uJzofsIIsP3xBWiiKwAAAAAJAEBwOohAQAAAAAZdqkUtQHJZWYFWMlOKQjvCePbD4EAi8CIrAAAQR/5fcqaM3VWmUOBwWHSHQtbDNCKopIN/L6USHBk5jNp+gne/1nL/Cd0UjtaFGkuAkJbdLTgrDEIQU1rbtZQ3lBSMbRnV8B6UIWAY3z9q2tOSeTQ3FybD5iEd0Oo/dzJldM=",
                        "result": {
                            "gas_used": 130192500
                        }
                    }
                },
                "events": [
                    {
                        "type": "tm",
                        "attributes": [
                            {
                                "key": "event",
                                "value": "Tx",
                                "index": false
                            }
                        ]
                    },
                    {
                        "type": "tx",
                        "attributes": [
                            {
                                "key": "hash",
                                "value": "FCF3B0D09B8042B7A41F514107CBE1E09BD33C222005A8669A3EBE4B1D59BDDF",
                                "index": false
                            }
                        ]
                    },
                    {
                        "type": "tx",
                        "attributes": [
                            {
                                "key": "height",
                                "value": "1143",
                                "index": false
                            }
                        ]
                    }
                ]
            }
        }"#;

        // Test that the outer message parses correctly
        let ws_message: TenderdashWsMessage = serde_json::from_str(full_message).unwrap();
        let result = ws_message.result.unwrap();
        let data = result.get("data").unwrap();
        let value = data.get("value").unwrap();

        // The inner tx event should deserialize but won't have events
        let tx_event: TxEvent = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(tx_event.height, 1143);

        // The inner tx_event.events is None, but we should be able to extract hash from outer events
        assert!(tx_event.events.is_none());

        // Test that the modified extract_all_tx_hashes function now works with outer events
        let client = TenderdashWebSocketClient::new("ws://test".to_string(), 100);
        let hashes = client
            .extract_all_tx_hashes(&tx_event.events, &result)
            .unwrap();

        assert_eq!(hashes.len(), 1);
        assert_eq!(
            hashes[0],
            "FCF3B0D09B8042B7A41F514107CBE1E09BD33C222005A8669A3EBE4B1D59BDDF"
        );
    }

    #[test]
    fn test_multiple_hashes_in_websocket_message() {
        // Test case where multiple tx events each contain a hash (edge case)
        let multiple_hash_message = r#"{
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "query": "tm.event = 'Tx'",
                "data": {
                    "type": "tendermint/event/Tx",
                    "value": {
                        "height": "200",
                        "tx": "dGVzdA==",
                        "result": {}
                    }
                },
                "events": [
                    {
                        "type": "tx",
                        "attributes": [
                            {
                                "key": "hash",
                                "value": "HASH1",
                                "index": false
                            }
                        ]
                    },
                    {
                        "type": "tx",
                        "attributes": [
                            {
                                "key": "hash",
                                "value": "HASH2",
                                "index": false
                            }
                        ]
                    },
                    {
                        "type": "tx",
                        "attributes": [
                            {
                                "key": "height",
                                "value": "200",
                                "index": false
                            }
                        ]
                    }
                ]
            }
        }"#;

        let ws_message: TenderdashWsMessage = serde_json::from_str(multiple_hash_message).unwrap();
        let result = ws_message.result.unwrap();
        let data = result.get("data").unwrap();
        let value = data.get("value").unwrap();

        let tx_event: TxEvent = serde_json::from_value(value.clone()).unwrap();
        let client = TenderdashWebSocketClient::new("ws://test".to_string(), 100);
        let hashes = client
            .extract_all_tx_hashes(&tx_event.events, &result)
            .unwrap();

        // Should find both hashes
        assert_eq!(hashes.len(), 2);
        assert_eq!(hashes[0], "HASH1");
        assert_eq!(hashes[1], "HASH2");
    }

    #[test]
    fn test_event_attribute_deserialization_with_integer_value() {
        let json_data = json!({
            "key": "hash",
            "value": 1005
        });

        let event_attr: EventAttribute = serde_json::from_value(json_data).unwrap();
        assert_eq!(event_attr.value, "1005");
    }

    #[test]
    fn test_event_attribute_deserialization_with_string_value() {
        let json_data = json!({
            "key": "hash",
            "value": "abc123"
        });

        let event_attr: EventAttribute = serde_json::from_value(json_data).unwrap();
        assert_eq!(event_attr.value, "abc123");
    }

    #[test]
    fn should_distinguish_missing_and_present_transaction_bytes() {
        assert_eq!(TransactionBytes::decode(None), TransactionBytes::Missing);
        assert_eq!(
            TransactionBytes::decode(Some("")),
            TransactionBytes::Missing
        );
        assert_eq!(
            TransactionBytes::decode(Some("AQI=")),
            TransactionBytes::Present(vec![1, 2])
        );
    }

    #[tokio::test]
    async fn should_dispatch_tx_event_with_decode_error_when_base64_is_invalid() {
        let outer_result = json!({
            "query": "tm.event = 'Tx'",
            "data": {
                "type": "tendermint/event/Tx",
                "value": {
                    "height": "42",
                    "tx": "!!!not-valid-base64!!!",
                    "result": { "code": 0 }
                }
            },
            "events": [
                {
                    "type": "tx",
                    "attributes": [
                        { "key": "hash", "value": "DEAD0001", "index": false }
                    ]
                }
            ]
        });
        let event_data = outer_result["data"]["value"].clone();
        let client = TenderdashWebSocketClient::new("ws://test".to_string(), 100);
        let mut receiver = client.subscribe();

        client
            .handle_tx_event(serde_json::from_value(event_data).unwrap(), &outer_result)
            .await
            .expect("invalid base64 tx must still dispatch event");

        let event = receiver.recv().await.expect("dispatched event");
        assert_eq!(event.hash, "DEAD0001");
        assert_eq!(event.height, 42);
        assert!(matches!(event.result, TransactionResult::Success));
        assert!(matches!(event.tx, TransactionBytes::InvalidBase64(_)));
    }

    /// The message Tenderdash sends for a transaction in the block at `height`.
    fn tx_message(hash: &str, height: u64) -> String {
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "query": "tm.event = 'Tx'",
                "data": {
                    "type": "tendermint/event/Tx",
                    "value": { "height": height.to_string(), "tx": "AQI=", "result": {} },
                },
                "events": [
                    { "type": "tx", "attributes": [{ "key": "hash", "value": hash }] },
                ],
            },
        })
        .to_string()
    }

    #[tokio::test]
    async fn should_keep_the_transaction_events_of_the_newest_block_only() {
        let client = TenderdashWebSocketClient::new("ws://test".to_string(), 100);
        let kept_height = |hash: &str| client.newest_block_event(hash).map(|event| event.height);
        let mut transactions = TransactionsSubscription::default();

        for hash in ["AA01", "AA02"] {
            client
                .handle_message(&tx_message(hash, 7), "", &mut transactions)
                .await
                .unwrap();
        }
        assert_eq!(kept_height("AA01"), Some(7));
        assert_eq!(kept_height("AA02"), Some(7));
        assert_eq!(kept_height("AA03"), None);

        client
            .handle_message(&tx_message("AA03", 8), "", &mut transactions)
            .await
            .unwrap();
        assert_eq!(kept_height("AA01"), None);
        assert_eq!(kept_height("AA02"), None);
        assert_eq!(kept_height("AA03"), Some(8));

        // A chain that starts over sends lower heights
        client
            .handle_message(&tx_message("AA04", 1), "", &mut transactions)
            .await
            .unwrap();
        assert_eq!(kept_height("AA03"), None);
        assert_eq!(kept_height("AA04"), Some(1));
    }

    /// Fails a step that does not end instead of hanging.
    async fn soon<T>(step: &str, act: impl Future<Output = T>) -> T {
        timeout(Duration::from_secs(20), act)
            .await
            .unwrap_or_else(|_| panic!("this did not happen in time: {step}"))
    }

    /// A Tenderdash stand-in with a client that listens to it.
    struct Listening {
        client: Arc<TenderdashWebSocketClient>,
        socket: WebSocketStream<TcpStream>,
        listener: JoinHandle<DAPIResult<()>>,
        transactions: serde_json::Value,
        blocks: serde_json::Value,
    }

    impl Listening {
        /// Both subscriptions are asked for, and only the one to blocks is confirmed.
        async fn start() -> Self {
            let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("ws://{}/websocket", server.local_addr().unwrap());
            let client = Arc::new(TenderdashWebSocketClient::new(url, 100));
            let listener = tokio::spawn({
                let client = Arc::clone(&client);
                async move { client.connect_and_listen().await }
            });
            let (stream, _) = soon("a connection", server.accept()).await.unwrap();
            let mut socket = soon("a handshake", accept_async(stream)).await.unwrap();
            let (_, blocks, query) = next_request(&mut socket).await;
            assert_eq!(query, BLOCKS_QUERY);
            let (_, transactions, query) = next_request(&mut socket).await;
            assert_eq!(query, TRANSACTIONS_QUERY);
            let mut started = Self {
                client,
                socket,
                listener,
                transactions,
                blocks,
            };
            let blocks = started.blocks.clone();
            started.confirm(&blocks).await;
            started
        }

        async fn send(&mut self, message: serde_json::Value) {
            let message = Message::Text(message.to_string().into());
            self.socket.send(message).await.unwrap();
        }

        async fn confirm(&mut self, id: &serde_json::Value) {
            self.send(json!({ "jsonrpc": "2.0", "id": id, "result": {} }))
                .await;
        }

        async fn fail_transactions(&mut self, reason: &str) {
            let error = json!({ "code": -32603, "message": "Internal error", "data": reason });
            let id = self.transactions.clone();
            self.send(json!({ "jsonrpc": "2.0", "id": id, "error": error }))
                .await;
        }

        async fn send_block(&mut self, height: u64, transactions: &[&str]) {
            let block = json!({
                "header": { "height": height.to_string() },
                "data": { "txs": transactions },
            });
            let id = self.blocks.clone();
            self.send(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "query": "tm.event = 'NewBlock'",
                    "data": { "type": "tendermint/event/NewBlock", "value": { "block": block } },
                    "events": [],
                },
            }))
            .await;
        }

        async fn send_transaction(&mut self, hash: &str, height: u64) {
            let message = serde_json::from_str(&tx_message(hash, height)).unwrap();
            self.send(message).await;
        }

        /// The client asks for the transactions once more.
        async fn is_asked_again(&mut self) {
            let (method, _, query) = next_request(&mut self.socket).await;
            assert_eq!(
                (method.as_str(), query.as_str()),
                ("unsubscribe", TRANSACTIONS_QUERY)
            );
            let (method, id, query) = next_request(&mut self.socket).await;
            assert_eq!(
                (method.as_str(), query.as_str()),
                ("subscribe", TRANSACTIONS_QUERY)
            );
            assert_ne!(id, self.transactions);
            self.transactions = id;
        }

        async fn gap_is(&self, is_open: bool) {
            let mut gaps = self.client.event_gaps.subscribe();
            let changed = gaps.wait_for(|gaps| gaps.is_open == is_open);
            soon("the gap", changed).await.unwrap();
        }
    }

    /// Reads the next request a Tenderdash stand-in gets. Returns its method, id and query.
    async fn next_request(
        socket: &mut WebSocketStream<TcpStream>,
    ) -> (String, serde_json::Value, String) {
        let request = soon("a request", socket.next()).await;
        let request = request.unwrap().unwrap().into_text().unwrap();
        let request: serde_json::Value = serde_json::from_str(&request).unwrap();
        let method = request["method"].as_str().unwrap().to_string();
        let query = request["params"]["query"].as_str().unwrap().to_string();
        (method, request["id"].clone(), query)
    }

    #[tokio::test]
    async fn should_subscribe_again_when_tenderdash_ends_the_subscription() {
        let mut tenderdash = Listening::start().await;
        let client = Arc::clone(&tenderdash.client);
        let mut events = client.subscribe();
        let mut lost_events = client.lost_events();
        let first = tenderdash.transactions.clone();
        tenderdash.confirm(&first).await;

        // What it sends when a block holds more transactions than it buffers for a subscriber
        tenderdash
            .fail_transactions("subscription terminated by publisher")
            .await;

        soon("the loss", lost_events.possible()).await;
        tenderdash.is_asked_again().await;
        // This block can still hold transactions whose events got lost
        tenderdash.send_block(8, &["AQI="]).await;
        let again = tenderdash.transactions.clone();
        tenderdash.confirm(&again).await;
        tenderdash.send_transaction("AA05", 9).await;
        let event = soon("an event", events.recv()).await.unwrap();
        assert_eq!(event.hash, "AA05");
        assert!(client.event_gaps.borrow().is_open);
        let mut during_the_gap = client.lost_events();

        // Its lost events may not be in the index yet
        tenderdash.send_block(9, &["AQI="]).await;
        tenderdash.send_transaction("AA06", 9).await;
        soon("an event", events.recv()).await.unwrap();
        assert!(client.event_gaps.borrow().is_open);

        tenderdash.send_block(10, &[]).await;
        tenderdash.gap_is(false).await;

        // Whoever began to wait before the end of the gap still knows of it, also without having
        // looked before. A new wait has nothing to fear.
        soon("the loss before", lost_events.possible()).await;
        soon("the loss meanwhile", during_the_gap.possible()).await;
        let mut later = client.lost_events();
        assert!(futures::poll!(Box::pin(later.possible())).is_pending());

        // Events that get lost inside of rs-dapi concern who waits now
        client.report_lost_events();
        soon("the loss inside", later.possible()).await;

        // A broken connection loses events too
        let mut last = client.lost_events();
        drop(tenderdash.socket);
        let _ = soon("the end", tenderdash.listener).await.unwrap();
        soon("the loss at the end", last.possible()).await;
        assert!(!client.is_connected());
    }

    #[tokio::test]
    async fn should_notice_that_the_events_stopped_without_a_word() {
        let mut tenderdash = Listening::start().await;
        let first = tenderdash.transactions.clone();
        tenderdash.confirm(&first).await;
        tenderdash.send_block(4, &[]).await;
        // Events can come after their block, and blocks can be empty
        tenderdash.send_block(5, &["AQI="]).await;
        tenderdash.send_block(6, &[]).await;
        tenderdash.send_transaction("AA01", 5).await;
        for height in 7..10 {
            tenderdash.send_block(height, &[]).await;
        }
        tenderdash.send_block(10, &["AQI="]).await;
        tenderdash.send_block(11, &["AQI="]).await;
        tenderdash.gap_is(false).await;

        tenderdash.send_block(12, &["AQI="]).await;

        tenderdash.gap_is(true).await;
        assert_eq!(tenderdash.client.event_gaps.borrow().count, 2);
        tenderdash.is_asked_again().await;
    }

    #[tokio::test]
    async fn should_notice_that_an_event_of_an_earlier_block_is_missing() {
        let mut tenderdash = Listening::start().await;
        let mut events = tenderdash.client.subscribe();
        let first = tenderdash.transactions.clone();
        tenderdash.confirm(&first).await;
        tenderdash.send_block(4, &[]).await;
        // One event comes before its block, and all of them come in the end
        tenderdash.send_transaction("AA01", 5).await;
        tenderdash.send_block(5, &["AQI=", "AQM="]).await;
        tenderdash.send_block(6, &[]).await;
        tenderdash.send_transaction("AA02", 5).await;
        tenderdash.send_block(7, &[]).await;
        tenderdash.send_block(8, &["AQI=", "AQM="]).await;
        tenderdash.send_block(9, &[]).await;
        // The stream is late, but goes on
        tenderdash.send_transaction("AA03", 8).await;
        tenderdash.send_block(10, &["AQI="]).await;
        tenderdash.send_transaction("AA04", 8).await;
        tenderdash.send_block(11, &[]).await;
        tenderdash.send_transaction("AA05", 10).await;
        tenderdash.send_block(12, &["AQI=", "AQM="]).await;
        tenderdash.send_block(13, &[]).await;
        tenderdash.send_transaction("AA06", 12).await;
        tenderdash.send_block(14, &[]).await;
        tenderdash.gap_is(false).await;

        tenderdash.send_transaction("AA07", 15).await;

        tenderdash.gap_is(true).await;
        for hash in ["AA01", "AA02", "AA03", "AA04", "AA05", "AA06", "AA07"] {
            assert_eq!(events.try_recv().unwrap().hash, hash);
        }
        assert_eq!(tenderdash.client.event_gaps.borrow().count, 2);
        tenderdash.is_asked_again().await;
    }

    #[tokio::test]
    async fn should_notice_that_no_event_came_after_the_middle_of_a_block() {
        let mut tenderdash = Listening::start().await;
        let first = tenderdash.transactions.clone();
        tenderdash.confirm(&first).await;
        tenderdash.send_block(4, &[]).await;
        tenderdash.send_block(5, &["AQI=", "AQM="]).await;
        tenderdash.gap_is(false).await;
        tenderdash.send_transaction("AA01", 5).await;
        tenderdash.send_block(6, &[]).await;
        tenderdash.send_block(7, &[]).await;

        tenderdash.gap_is(true).await;
        tenderdash.is_asked_again().await;
    }

    #[tokio::test]
    async fn should_connect_anew_when_tenderdash_sends_no_block_events() {
        let mut tenderdash = Listening::start().await;
        let error = json!({ "code": -32603, "message": "Internal error", "data": "limit" });
        let id = tenderdash.blocks.clone();

        tenderdash
            .send(json!({ "jsonrpc": "2.0", "id": id, "error": error }))
            .await;

        let ended = soon("the end", tenderdash.listener).await.unwrap();
        let reason = ended.expect_err("the listener ends with an error");
        assert!(reason.to_string().contains("limit"), "{reason}");
        assert!(!tenderdash.client.is_connected());
    }

    #[tokio::test]
    async fn should_not_expect_events_from_before_the_subscription() {
        let mut tenderdash = Listening::start().await;
        tenderdash.send_block(8, &["AQI="]).await;
        let first = tenderdash.transactions.clone();
        tenderdash.confirm(&first).await;
        // The first of its two events was sent before the subscription began
        tenderdash.send_block(9, &["AQI=", "AQM="]).await;
        tenderdash.send_transaction("AA09", 9).await;
        for height in 10..13 {
            tenderdash.send_block(height, &[]).await;
        }
        tenderdash.gap_is(false).await;

        let mut events = tenderdash.client.subscribe();
        tenderdash.send_transaction("AA13", 13).await;
        while soon("an event", events.recv()).await.unwrap().hash != "AA13" {}

        assert_eq!(tenderdash.client.event_gaps.borrow().count, 1);
    }

    #[tokio::test]
    async fn should_keep_announcing_blocks_while_tenderdash_refuses_the_subscription() {
        let mut tenderdash = Listening::start().await;
        let mut blocks = tenderdash.client.subscribe_blocks();

        tenderdash
            .fail_transactions("max_subscriptions_per_client 5 reached")
            .await;
        tenderdash.gap_is(true).await;
        tenderdash.send_block(5, &["AQI="]).await;

        soon("a block", blocks.recv()).await.unwrap();
        assert!(tenderdash.client.is_connected());

        tenderdash.is_asked_again().await;
        let again = tenderdash.transactions.clone();
        tenderdash.confirm(&again).await;
        tenderdash.send_block(6, &[]).await;
        tenderdash.send_block(7, &[]).await;
        tenderdash.gap_is(false).await;
    }
}
