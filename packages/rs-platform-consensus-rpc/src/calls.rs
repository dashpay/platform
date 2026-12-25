//! What each method answers.

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use platform_consensus::machine::Witnessed;
use platform_consensus::merkle::proofs;
use platform_consensus::proto::abci::{
    RequestQuery, ResponseCheckTx, ResponseProcessProposal, ResponseQuery,
};
use platform_consensus::proto::crypto::Proof;
use platform_consensus::{is_envelope, Block, PartSet, SignatureScheme, Witnesses};
use platform_consensus_node::{
    BlockMeta, Dropped, Genesis, NodeHandle, Store, SubmitError, Verdict, WitnessError,
};
use prost::Message;
use serde_json::value::{to_raw_value, RawValue};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use tokio::task::spawn_blocking;
use tokio::time::{sleep, timeout, Instant};
use tracing::warn;

use crate::dump::{peer_state, round_state, short_round_state};
use crate::event_log::EventLog;
use crate::index::{Index, Kind, Limit, Place};
use crate::json;
use crate::params::{Params, FLUSH};
use crate::query::Query;

const DEFAULT_PER_PAGE: usize = 30;
const MAX_PER_PAGE: usize = 100;
/// The longest query to read.
pub(crate) const MAX_QUERY: usize = 512;
/// The most blocks `blockchain` lists.
const MAX_LISTED: i64 = 20;
const GENESIS_CHUNK: usize = 16 << 20;
/// How long to wait for a block with a transaction.
const COMMIT_TIME: Duration = Duration::from_secs(60);
/// The transactions that clients sent without waiting for an answer.
const MAX_ASYNC: usize = 100;
/// How long a call can take, how many are answered at a time, and how many of them can search.
pub(crate) const LOOK_UP_TIME: Duration = Duration::from_secs(60);
const MAX_LOOK_UPS: usize = 16;
const MAX_SEARCHES: usize = 2;
/// The clients that wait for the next event.
const MAX_POLLS: usize = 100;

/// Why a call failed, with JSON-RPC's codes and Tenderdash's own.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}: {data}")]
pub(crate) struct RpcError {
    pub(crate) code: i32,
    pub(crate) message: &'static str,
    pub(crate) data: String,
}

impl RpcError {
    fn new(code: i32, message: &'static str, data: impl ToString) -> Self {
        Self {
            code,
            message,
            data: data.to_string(),
        }
    }

    pub(crate) fn parse(data: impl ToString) -> Self {
        Self::new(-32700, "Parse error", data)
    }

    pub(crate) fn invalid_request(data: impl ToString) -> Self {
        Self::new(-32600, "Invalid request", data)
    }

    pub(crate) fn no_method(name: &str) -> Self {
        Self::new(-32601, "Method not found", name)
    }

    pub(crate) fn invalid_params(data: impl ToString) -> Self {
        Self::new(-32602, "Invalid params", data)
    }

    pub(crate) fn internal(data: impl ToString) -> Self {
        Self::new(-32603, "Internal error", data)
    }

    pub(crate) fn to_json(&self) -> Value {
        let mut value = json!({"code": self.code, "message": self.message});
        if !self.data.is_empty() {
            value["data"] = self.data.as_str().into();
        }
        value
    }
}

impl From<io::Error> for RpcError {
    fn from(error: io::Error) -> Self {
        Self::internal(error)
    }
}

impl From<SubmitError> for RpcError {
    fn from(error: SubmitError) -> Self {
        match error {
            SubmitError::Known | SubmitError::Dropped(Dropped::Known) => {
                Self::new(-32000, "Tx already exists in cache", error)
            }
            SubmitError::Committed(height) | SubmitError::Dropped(Dropped::Committed(height)) => {
                Self::new(-32006, "Tx already committed", height)
            }
            SubmitError::Dropped(Dropped::SameSender) => Self::new(
                -32010,
                "Tx from the same sender already exists in mempool",
                error,
            ),
            SubmitError::Dropped(Dropped::Full { .. }) => {
                Self::new(-32002, "Mempool is full", error)
            }
            SubmitError::Dropped(Dropped::BadWitness(error)) => error.into(),
            SubmitError::Dropped(Dropped::TooBig { .. } | Dropped::TooMuchGas { .. }) => {
                Self::internal(error)
            }
            SubmitError::TooLarge { .. } => Self::new(-32001, "Tx too large", error),
            SubmitError::BadWitness(error) => error.into(),
            SubmitError::Busy => Self::new(-32004, "Too many requests", error),
            SubmitError::Failed(_) => Self::internal(error),
        }
    }
}

impl From<WitnessError> for RpcError {
    fn from(error: WitnessError) -> Self {
        let (code, message) = match error {
            WitnessError::Malformed(_) => (-32007, "Tx malformed"),
            WitnessError::Forbidden => (-32008, "Witnesses forbidden"),
            WitnessError::TooLarge { .. } => (-32001, "Tx too large"),
        };
        Self::new(code, message, error)
    }
}

/// What the application says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppVersion {
    /// The version of the software.
    pub version: String,
    /// The latest version of the protocol it knows.
    pub app_version: u64,
}

/// The application's own queries.
pub trait Queries: Send + Sync {
    /// Answers a query.
    fn query(&self, request: RequestQuery) -> Result<ResponseQuery, String>;
}

/// A node's answers.
pub(crate) struct Calls {
    pub(crate) node: NodeHandle,
    pub(crate) genesis: Genesis,
    pub(crate) app: AppVersion,
    pub(crate) queries: Option<Arc<dyn Queries>>,
    pub(crate) pro_tx_hash: Option<[u8; 32]>,
    pub(crate) bls: Arc<dyn SignatureScheme>,
    pub(crate) index: Index,
    /// What happened lately, on a node that keeps it.
    pub(crate) log: Option<Arc<EventLog>>,
    /// How long to wait for the application to check a transaction, or for as long as it takes.
    pub(crate) check_time: Option<Duration>,
    pub(crate) room: Room,
    pub(crate) recent: Recent,
}

/// The blocks that were looked up last. Clients ask for one transaction after the other, and to
/// read a large block takes long.
#[derive(Default)]
pub(crate) struct Recent(Mutex<VecDeque<(i64, RecentBlock)>>);

type RecentBlock = Arc<(Decided, Witnesses)>;

/// The blocks to keep, and the bytes they can take once there is more than one.
const MAX_RECENT: usize = 4;
const MAX_RECENT_BYTES: usize = 48 << 20;

impl Recent {
    fn read(&self, store: &Store, height: i64) -> io::Result<Option<RecentBlock>> {
        let blocks = || self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, known)) = blocks().iter().find(|(known, _)| *known == height) {
            return Ok(Some(known.clone()));
        }
        let Some(decided) = Decided::read(store, height)? else {
            return Ok(None);
        };
        let witnesses = match &decided.block {
            Some(block) => store.witnesses(block)?,
            None => Witnesses::Omitted,
        };
        let read = Arc::new((decided, witnesses));
        let mut blocks = blocks();
        blocks.push_front((height, read.clone()));
        let mut bytes = 0;
        let mut count = 0;
        blocks.retain(|(_, recent)| {
            let (decided, witnesses) = recent.as_ref();
            bytes += decided.size();
            if let Witnesses::Held(witnesses) = witnesses {
                bytes += witnesses.iter().map(Vec::len).sum::<usize>();
            }
            count += 1;
            count == 1 || (count <= MAX_RECENT && bytes <= MAX_RECENT_BYTES)
        });
        Ok(Some(read))
    }
}

/// How much is done at a time.
pub(crate) struct Room {
    broadcasts: Arc<Semaphore>,
    look_ups: Arc<Semaphore>,
    searches: Arc<Semaphore>,
    evidence: Semaphore,
    polls: Semaphore,
}

impl Default for Room {
    fn default() -> Self {
        Self {
            broadcasts: Arc::new(Semaphore::new(MAX_ASYNC)),
            look_ups: Arc::new(Semaphore::new(MAX_LOOK_UPS)),
            searches: Arc::new(Semaphore::new(MAX_SEARCHES)),
            evidence: Semaphore::new(1),
            polls: Semaphore::new(MAX_POLLS),
        }
    }
}

/// Tells a search that nobody waits for it when this goes.
struct Waiter(Limit);

impl Drop for Waiter {
    fn drop(&mut self) {
        self.0.is_over.store(true, Ordering::Relaxed);
    }
}

type Answer = Result<Value, RpcError>;
/// An answer that is written already, so that nobody has to wait for a large one.
pub(crate) type Written = Result<Box<RawValue>, RpcError>;

pub(crate) fn write(answer: Answer) -> Written {
    to_raw_value(&answer?).map_err(RpcError::internal)
}

fn busy() -> RpcError {
    RpcError::new(-32004, "Too many requests", "too_many_requests")
}

/// The transaction of a call, with its witness.
fn offered(params: &Params) -> Result<Witnessed, RpcError> {
    Ok(Witnessed {
        transaction: params.bytes("tx")?,
        witness: params.bytes("witness")?,
    })
}

fn page<T>(all: Vec<T>, params: &Params) -> Result<Vec<T>, RpcError> {
    let per_page = match params.number("per_page")? {
        Some(number) if number >= 1 => usize::try_from(number)
            .unwrap_or(MAX_PER_PAGE)
            .min(MAX_PER_PAGE),
        _ => DEFAULT_PER_PAGE,
    };
    let pages = all.len().div_ceil(per_page).max(1);
    let page = match params.number("page")? {
        None => 1,
        Some(number) => usize::try_from(number)
            .ok()
            .filter(|number| (1..=pages).contains(number))
            .ok_or_else(|| {
                RpcError::invalid_request(format!(
                    "page should be within range expected range: [1, {pages}], given {number}"
                ))
            })?,
    };
    let skipped = (page - 1) * per_page;
    Ok(all.into_iter().skip(skipped).take(per_page).collect())
}

impl Calls {
    /// Answers a call.
    pub(crate) async fn call(self: &Arc<Self>, method: &str, params: Params) -> Written {
        write(match method {
            "broadcast_tx" | "broadcast_tx_sync" => {
                let offered = offered(&params)?;
                let hash = Sha256::digest(&offered.transaction);
                let answer = self.check_in(offered).await?;
                Ok(broadcast(&hash, &answer))
            }
            "broadcast_tx_async" => self.broadcast_later(offered(&params)?),
            "broadcast_tx_commit" => self.broadcast_and_wait(offered(&params)?).await,
            "broadcast_evidence" => self.broadcast_evidence(&params).await,
            "check_tx" => {
                let (gate, offered) = (self.node.transactions(), offered(&params)?);
                gate.mempool().check_witness(&offered)?;
                let answer = gate.look_at(offered).await;
                Ok(json::check(&answer.map_err(RpcError::internal)?))
            }
            "events" => match &self.log {
                Some(log) => {
                    let place = self.room.polls.try_acquire();
                    let _place = place.map_err(|_| busy())?;
                    log.answer(&params).await
                }
                None => Err(RpcError::internal("the event log is not enabled")),
            },
            "dump_consensus_state" => {
                let dumped = async {
                    let _place = self.room.look_ups.acquire().await;
                    self.dump().await
                };
                let dumped = timeout(LOOK_UP_TIME, dumped).await;
                dumped.map_err(|_| RpcError::internal("context deadline exceeded"))
            }
            FLUSH => {
                self.node.transactions().mempool().clear();
                Ok(json!({}))
            }
            _ => {
                let method = method.to_string();
                let looked_up = self.look_up_in_time(method, params);
                let answer = timeout(LOOK_UP_TIME, looked_up).await;
                return answer.map_err(|_| RpcError::internal("context deadline exceeded"))?;
            }
        })
    }

    async fn look_up_in_time(self: &Arc<Self>, method: String, params: Params) -> Written {
        let limit = Limit {
            deadline: std::time::Instant::now() + LOOK_UP_TIME,
            is_over: Arc::default(),
        };
        let _waiter = Waiter(limit.clone());
        let is_search = method.ends_with("_search");
        let searching = match is_search {
            true => Some(self.room.searches.clone().acquire_owned().await),
            false => None,
        };
        let looking = self.room.look_ups.clone().acquire_owned().await;
        let calls = self.clone();
        let answer = spawn_blocking(move || {
            // The work goes on when the client is gone, and counts until it ends.
            let _places = (searching, looking);
            write(calls.look_up(&method, &params, &limit))
        });
        answer.await.map_err(RpcError::internal)?
    }

    async fn check_in(&self, offered: Witnessed) -> Result<ResponseCheckTx, RpcError> {
        // One that does not go with its witness is no transaction of any block.
        let mempool = self.node.transactions().mempool();
        if let Err(error @ WitnessError::Malformed(_)) = mempool.check_witness(&offered) {
            return Err(error.into());
        }
        let committed = self.index.find(&Sha256::digest(&offered.transaction));
        if let Some((height, _)) = committed.unwrap_or_else(|error| {
            warn!(%error, "cannot look a transaction up in the index");
            None
        }) {
            return Err(SubmitError::Committed(height).into());
        }
        let submitted = self.node.transactions().submit(offered);
        let Some(check_time) = self.check_time else {
            return Ok(submitted.await?);
        };
        let answer = timeout(check_time, submitted).await;
        Ok(answer.map_err(|_| {
            RpcError::new(
                -32003,
                "Timeout",
                "broadcast confirmation not received: context deadline exceeded",
            )
        })??)
    }

    fn broadcast_later(self: &Arc<Self>, offered: Witnessed) -> Answer {
        let place = self
            .room
            .broadcasts
            .clone()
            .try_acquire_owned()
            .map_err(|_| busy())?;
        let hash = Sha256::digest(&offered.transaction);
        let calls = self.clone();
        tokio::spawn(async move {
            let _place = place;
            if let Err(error) = calls.check_in(offered).await {
                warn!(%error, "cannot check a transaction in");
            }
        });
        Ok(broadcast(&hash, &ResponseCheckTx::default()))
    }

    async fn broadcast_and_wait(self: &Arc<Self>, offered: Witnessed) -> Answer {
        let hash = Sha256::digest(&offered.transaction).to_vec();
        let checked = self.check_in(offered).await?;
        if checked.code != 0 {
            let code = checked.code;
            return Err(RpcError::internal(format!(
                "wrong ABCI CodeType, got ({code}) instead of OK"
            )));
        }
        let start = Instant::now();
        while start.elapsed() < COMMIT_TIME {
            let (calls, wanted) = (self.clone(), hash.clone());
            let found = spawn_blocking(move || {
                let Some(place) = calls.index.find(&wanted)? else {
                    return Ok(None);
                };
                let decided = Decided::read(calls.store(), place.0)?;
                Ok::<_, RpcError>(decided.map(|decided| (place, decided)))
            });
            let found = found.await.map_err(RpcError::internal)??;
            if let Some(((height, index), decided)) = found {
                let result = decided.response.tx_results.get(index as usize);
                return Ok(json!({
                    "check_tx": json::check(&checked),
                    "tx_result": result.map(json::result),
                    "hash": json::hex(&hash),
                    "height": height.to_string(),
                }));
            }
            sleep(Duration::from_millis(100)).await;
        }
        let hash = json::hex(&hash);
        Err(RpcError::internal(format!(
            "timeout waiting for commit of tx {hash}"
        )))
    }

    async fn dump(&self) -> Value {
        let peers = self.node.peers().await;
        let known = self.node.router().addresses();
        let peers: Vec<Value> = peers
            .iter()
            .filter_map(|peer| {
                let address = known
                    .iter()
                    .find(|address| address.id.to_string() == peer.id)?;
                Some(json!({"node_address": address.to_string(), "peer_state": peer_state(peer)}))
            })
            .collect();
        let view = self.node.view().borrow().clone();
        json!({"round_state": view.as_deref().map(round_state), "peers": peers})
    }

    fn store(&self) -> &Store {
        self.node.store()
    }

    fn range(&self) -> io::Result<(i64, i64)> {
        Ok(self.store().range()?.unwrap_or((0, 0)))
    }

    /// The height a call asks for, or the latest one. What is known ahead of a block is there for
    /// one height more.
    fn height(&self, params: &Params, is_ahead: bool) -> Result<i64, RpcError> {
        let (_, last) = self.range()?;
        let first = self.store().oldest()?.unwrap_or_default();
        let is_taking_part = self.node.view().borrow().is_some();
        let last = last + i64::from(is_ahead && is_taking_part);
        let Some(height) = params.number("height")? else {
            return Ok(last);
        };
        if height <= 0 {
            return Err(RpcError::invalid_request(format!(
                "height must be greater than zero (requested height: {height})"
            )));
        }
        if height > last {
            return Err(RpcError::internal(format!(
                "height must be less than or equal to the head of the node's blockchain \
                 (requested height: {height}, blockchain height: {last})"
            )));
        }
        if height < first {
            return Err(RpcError::internal(format!(
                "height is not available (requested height: {height}, base height: {first})"
            )));
        }
        Ok(height)
    }

    fn look_up(&self, method: &str, params: &Params, limit: &Limit) -> Answer {
        match method {
            "health" => Ok(json!({})),
            "status" => self.status(),
            "net_info" => Ok(self.net_info()),
            "blockchain" => self.blockchain(params),
            "genesis" => Ok(json!({"genesis": json::genesis(&self.genesis)})),
            "genesis_chunked" => self.genesis_chunk(params),
            "header" => {
                let height = self.height(params, false)?;
                self.header(Some(height))
            }
            "header_by_hash" => {
                let height = self.store().height_of(&params.hash("hash")?)?;
                self.header(height)
            }
            "block" => {
                let height = self.height(params, false)?;
                self.block(Some(height))
            }
            "block_by_hash" => {
                let height = self.store().height_of(&params.hash("hash")?)?;
                self.block(height)
            }
            "block_results" => {
                let height = self.height(params, false)?;
                let response = self.store().response(height)?.ok_or_else(|| {
                    RpcError::internal(format!("could not find results for height #{height}"))
                })?;
                Ok(json::block_results(height, &response))
            }
            "commit" => self.commit(params),
            "block_seed" => self.block_seed(params),
            "block_witness" => self.block_witness(params),
            "remove_tx" => {
                let hash = params.hash("txkey")?.try_into();
                let is_gone = hash.is_ok_and(|hash| {
                    let mempool = self.node.transactions().mempool();
                    mempool.discard(&hash)
                });
                if !is_gone {
                    return Err(RpcError::internal("transaction not found"));
                }
                Ok(Value::Null)
            }
            "tx" => self.transaction_by_hash(params),
            "tx_search" => self.search_transactions(params, limit),
            "block_search" => self.search_blocks(params, limit),
            "validators" => self.validators(params),
            "consensus_params" => {
                let height = self.height(params, true)?;
                let found = self.store().params(height)?.ok_or_else(|| {
                    RpcError::internal(format!(
                        "could not find consensus params for height #{height}"
                    ))
                })?;
                Ok(json!({
                    "block_height": height.to_string(),
                    "consensus_params": json::params(&found.in_effect()),
                }))
            }
            "consensus_state" => {
                let view = self.node.view().borrow().clone();
                Ok(json!({"round_state": view.as_deref().map(short_round_state)}))
            }
            "unconfirmed_txs" => self.unconfirmed(params),
            "unconfirmed_tx" => {
                let hash = params.hash("hash")?;
                let hash: [u8; 32] = hash.try_into().map_err(|_| {
                    RpcError::internal(
                        "you must provide a valid 32-byte transaction hash in hash= argument",
                    )
                })?;
                let found = self.node.transactions().mempool().find(&hash);
                let found = found.ok_or_else(|| {
                    let hash = json::hex(&hash);
                    RpcError::internal(format!("transaction {hash} not found"))
                })?;
                let mut answer = json!({"tx": json::base64(&found.transaction)});
                if !found.witness.is_empty() {
                    answer["witness"] = json::base64(&found.witness).into();
                }
                Ok(answer)
            }
            "num_unconfirmed_txs" => {
                let (count, bytes) = self.node.transactions().mempool().size();
                Ok(json!({
                    "n_txs": count.to_string(),
                    "total": count.to_string(),
                    "total_bytes": bytes.to_string(),
                    "txs": null,
                }))
            }
            "abci_info" => self.app_info(),
            "abci_query" => self.query(params),
            _ => Err(RpcError::no_method(method)),
        }
    }

    fn status(&self) -> Answer {
        let (_, last) = self.range()?;
        let first = self.store().oldest()?.unwrap_or_default().min(last);
        let first_meta = self.store().meta(first)?.unwrap_or_default();
        let last_meta = self.store().meta(last)?.unwrap_or_default();
        let of = |meta: &BlockMeta| {
            let id = meta.block_id.as_ref();
            let hash = id.map(|id| json::hex(&id.hash)).unwrap_or_default();
            match &meta.header {
                Some(header) => (
                    hash,
                    json::hex(&header.app_hash),
                    json::time(header.time.as_ref()),
                ),
                None => (hash, String::new(), "1970-01-01T00:00:00Z".to_string()),
            }
        };
        let (first_hash, first_app_hash, first_time) = of(&first_meta);
        let (last_hash, last_app_hash, last_time) = of(&last_meta);
        // The version of the last block, which is not the one the application wants.
        let version = last_meta.header.and_then(|header| header.version);
        let version = version.unwrap_or_default().app;
        let info = self.node.router().info();
        let mut validator = json!({"pro_tx_hash": "", "voting_power": 100});
        if let Some(own) = self.pro_tx_hash {
            validator["pro_tx_hash"] = json::hex(&own).into();
        }
        let mut status = json!({
            "node_info": {
                "protocol_version": {
                    "p2p": info.p2p_version.to_string(),
                    "block": info.block_version.to_string(),
                    "app": version.to_string(),
                },
                "id": info.id.to_string(),
                "listen_addr": info.listen_address,
                "ProTxHash": json::hex(&info.pro_tx_hash),
                "network": info.network,
                "version": info.version,
                "channels": info.channels,
                "moniker": info.moniker,
                "other": {"tx_index": "on", "rpc_address": info.rpc_address},
            },
            "application_info": {"version": self.app.app_version.to_string()},
            "sync_info": {
                "latest_block_hash": last_hash,
                "latest_app_hash": last_app_hash,
                "latest_block_height": last.to_string(),
                "latest_block_time": last_time,
                "latest_app_version": version.to_string(),
                "earliest_block_hash": first_hash,
                "earliest_app_hash": first_app_hash,
                "earliest_block_height": first.to_string(),
                "earliest_block_time": first_time,
                "max_peer_block_height": self.node.highest_of_peers().to_string(),
                "catching_up": self.node.view().borrow().is_none(),
                "total_synced_time": "0",
                "remaining_time": "0",
                "total_snapshots": "0",
                "chunk_process_avg_time": "0",
                "snapshot_height": "0",
                "snapshot_chunks_count": "0",
                "backfilled_blocks": "0",
                "backfill_blocks_total": "0",
            },
            "validator_info": validator,
            "light_client_info": {
                "primaryID": "",
                "witnessesID": null,
                "number_of_peers": "0",
                "last_trusted_height": "0",
                "last_trusted_hash": "",
                "latest_block_time": "0001-01-01T00:00:00Z",
                "trusting_period": "",
                "trusted_block_expired": false,
            },
        });
        if self.has_witness_rules(last)? {
            if let Some(bases) = self.store().witness_bases()? {
                status["sync_info"]["witness_base"] = bases.held.to_string().into();
                status["sync_info"]["validated_base"] = bases.validated.to_string().into();
            }
        }
        Ok(status)
    }

    /// Whether blocks of a height can have witnesses, as far as this node knows.
    fn has_witness_rules(&self, height: i64) -> io::Result<bool> {
        let params = self.store().params(height)?;
        Ok(params.is_some_and(|params| params.commits_to_all()))
    }

    fn block_witness(&self, params: &Params) -> Answer {
        let not_held = |why: String| {
            let why = format!("witness sidecar not held by this node{why}");
            RpcError::new(-32009, "Witness not held", why)
        };
        let first = self.store().oldest()?.unwrap_or_default();
        if let Some(height) = params.number("height")? {
            if (1..first).contains(&height) {
                return Err(not_held(format!(
                    ": height is not available (requested height: {height}, base height: {first})"
                )));
            }
        }
        let height = self.height(params, false)?;
        let Some((block, _)) = self.store().block(height)? else {
            return Err(not_held(format!(": no block (requested height: {height})")));
        };
        let mut answer = json!({"height": height.to_string()});
        if block.witnesses.is_some() {
            let parts = self.store().witness_parts(height)?;
            let bytes = parts.as_ref().and_then(PartSet::bytes);
            let bytes = bytes.ok_or_else(|| not_held(format!(" (requested height: {height})")))?;
            answer["sidecar"] = json::base64(&bytes).into();
        }
        Ok(answer)
    }

    fn net_info(&self) -> Value {
        let known = self.node.router().addresses();
        let peers: Vec<Value> = self
            .node
            .router()
            .connected()
            .iter()
            .filter_map(|peer| {
                let address = known.iter().find(|address| address.id == peer.id())?;
                Some(json!({"node_id": peer.id().to_string(), "url": address.to_string()}))
            })
            .collect();
        json!({
            "listening": true,
            "listeners": ["Listener(@)"],
            "n_peers": peers.len().to_string(),
            "peers": peers,
        })
    }

    fn blockchain(&self, params: &Params) -> Answer {
        let (_, last) = self.range()?;
        let first = self.store().oldest()?.unwrap_or_default();
        let least = params.number("minHeight")?.unwrap_or(0);
        let most = params.number("maxHeight")?.unwrap_or(0);
        if least < 0 || most < 0 {
            return Err(RpcError::invalid_request(
                "height must be greater than zero",
            ));
        }
        let most = if most == 0 { last } else { most.min(last) };
        let least = least.max(1).max(first).max(most - MAX_LISTED + 1);
        if least > most {
            return Err(RpcError::invalid_request(format!(
                "invalid request: min height {least} can't be greater than max height {most}"
            )));
        }
        let mut metas = Vec::new();
        for height in (least..=most).rev() {
            metas.extend(self.store().meta(height)?.as_ref().map(json::block_meta));
        }
        Ok(json!({"last_height": last.to_string(), "block_metas": metas}))
    }

    fn genesis_chunk(&self, params: &Params) -> Answer {
        let text = json::genesis(&self.genesis).to_string();
        let mut chunks = text.as_bytes().chunks(GENESIS_CHUNK);
        let total = chunks.len();
        let number = params.number("chunk")?.unwrap_or(0);
        let chunk = usize::try_from(number).ok().and_then(|at| chunks.nth(at));
        let chunk = chunk.ok_or_else(|| {
            RpcError::internal(format!("there are {total} chunks, {number} is invalid"))
        })?;
        Ok(json!({
            "chunk": number.to_string(),
            "total": total.to_string(),
            "data": json::base64(chunk),
        }))
    }

    fn header(&self, height: Option<i64>) -> Answer {
        let meta = height.map(|height| self.store().meta(height)).transpose()?;
        let header = meta.flatten().and_then(|meta| meta.header);
        Ok(json!({"header": header.as_ref().map(json::header)}))
    }

    fn block(&self, height: Option<i64>) -> Answer {
        let block = height
            .map(|height| self.store().block(height))
            .transpose()?;
        Ok(match block.flatten() {
            Some((block, _)) => block_answer(&block),
            None => json!({"block_id": json::block_id(&Default::default()), "block": null}),
        })
    }

    /// The seed of a block, with everything that is needed to check it.
    fn block_seed(&self, params: &Params) -> Answer {
        let missing = |height: i64| {
            let reason =
                format!("block has no seed known to this node (requested height: {height})");
            RpcError::new(-32011, "Block seed not available", reason)
        };
        let height = match params.number("height")? {
            Some(height) if height > self.range()?.1 => return Err(missing(height)),
            _ => self.height(params, false)?,
        };
        let store = self.store();
        let seed = store.block_seed(height)?;
        let commit = store.seen_commit(height)?;
        let quorum = store.stored_validators(height)?;
        let ((seed, commit), quorum) = seed
            .zip(commit)
            .zip(quorum)
            .ok_or_else(|| missing(height))?;
        Ok(json!({
            "height": height.to_string(),
            "quorum_type": quorum.quorum_type,
            "quorum_hash": hex::encode_upper(&commit.quorum_hash),
            "block_id_hash": hex::encode_upper(commit.block_id.signed_hash()),
            "signature": hex::encode_upper(seed.signature),
        }))
    }

    fn commit(&self, params: &Params) -> Answer {
        let height = self.height(params, false)?;
        let Some(header) = self.store().meta(height)?.and_then(|meta| meta.header) else {
            return Ok(Value::Null);
        };
        let (_, last) = self.range()?;
        let is_canonical = height < last;
        let commit = if is_canonical {
            self.store().commit(height)?
        } else {
            self.store().seen_commit(height)?
        };
        Ok(commit.map_or(Value::Null, |commit| {
            json!({
                "signed_header": {
                    "header": json::header(&header),
                    "commit": json::commit(&commit),
                },
                "canonical": is_canonical,
            })
        }))
    }

    fn transaction_by_hash(&self, params: &Params) -> Answer {
        let hash = params.hash("hash")?;
        let place = self.index.find(&hash)?.ok_or_else(|| self.missing(&hash))?;
        let is_proven = params.flag("prove")?;
        let gone = || RpcError::internal(format!("the block at height {} is gone", place.0));
        let recent = self.recent.read(self.store(), place.0)?;
        let recent = recent.ok_or_else(gone)?;
        let (decided, witnesses) = recent.as_ref();
        let proofs = decided.proofs(is_proven);
        decided
            .answer(place.1, proofs.as_ref(), witnesses)
            .ok_or_else(gone)
    }

    /// The first and the last height that the index still lacks, except for the latest ones.
    fn not_indexed(&self) -> io::Result<Option<(i64, i64)>> {
        match self.index.last()? {
            Some(_) => self.index.gap(),
            None => self.store().range(),
        }
    }

    /// Why there is no transaction with a hash.
    fn missing(&self, hash: &[u8]) -> RpcError {
        let hash = json::hex(hash);
        match self.not_indexed() {
            Ok(Some((first, last))) => RpcError::internal(format!(
                "tx ({hash}) is not in the index, which lacks heights {first} to {last}"
            )),
            // DAPI looks for these words.
            Ok(None) => RpcError::internal(format!("tx ({hash}) not found, err: %!w(<nil>)")),
            Err(error) => RpcError::internal(error),
        }
    }

    fn search(
        &self,
        kind: Kind,
        params: &Params,
        limit: &Limit,
    ) -> Result<(usize, Vec<Place>), RpcError> {
        let text = params.text("query")?;
        if text.len() > MAX_QUERY {
            return Err(RpcError::invalid_request("maximum query length exceeded"));
        }
        let query = Query::parse(text).map_err(RpcError::internal)?;
        if let Some((first, last)) = self.not_indexed()? {
            return Err(RpcError::internal(format!(
                "the index still lacks heights {first} to {last}"
            )));
        }
        let found = self.index.search(kind, &query, limit)?;
        let mut places: Vec<Place> = found.into_iter().collect();
        match params.text("order_by")? {
            "asc" => {}
            "desc" | "" => places.reverse(),
            _ => {
                return Err(RpcError::invalid_request(
                    "expected order_by to be either `asc` or `desc` or empty: invalid request",
                ))
            }
        }
        Ok((places.len(), page(places, params)?))
    }

    fn search_transactions(&self, params: &Params, limit: &Limit) -> Answer {
        let (total, places) = self.search(Kind::Transactions, params, limit)?;
        let is_proven = params.flag("prove")?;
        let mut found = Vec::new();
        // Those of one block come one after the other.
        for places in places.chunk_by(|one, other| one.0 == other.0) {
            limit.check()?;
            let height = places.first().map_or(0, |(height, _)| *height);
            // A block may be gone, unlike what the index has of it.
            let Some(recent) = self.recent.read(self.store(), height)? else {
                continue;
            };
            let (decided, witnesses) = recent.as_ref();
            let proofs = decided.proofs(is_proven);
            let answers = places
                .iter()
                .filter_map(|(_, index)| decided.answer(*index, proofs.as_ref(), witnesses));
            found.extend(answers);
        }
        Ok(json!({"txs": found, "total_count": total.to_string()}))
    }

    fn search_blocks(&self, params: &Params, limit: &Limit) -> Answer {
        let (total, places) = self.search(Kind::Blocks, params, limit)?;
        let mut blocks = Vec::new();
        for (height, _) in places {
            limit.check()?;
            let block = self.store().block(height)?;
            blocks.extend(block.map(|(block, _)| block_answer(&block)));
        }
        Ok(json!({"blocks": blocks, "total_count": total.to_string()}))
    }

    fn validators(&self, params: &Params) -> Answer {
        let height = self.height(params, true)?;
        let set = self.store().validators(self.bls.as_ref(), height)?;
        let set = set.ok_or_else(|| {
            RpcError::internal(format!("could not find validator set for height #{height}"))
        })?;
        let validators: Vec<Value> = set.validators.iter().map(json::validator).collect();
        let total = validators.len();
        let validators = page(validators, params)?;
        Ok(json!({
            "block_height": height,
            "count": validators.len().to_string(),
            "validators": validators,
            "total": total.to_string(),
            "threshold_public_key": json::bls_key(&set.threshold_public_key),
            "quorum_type": set.quorum_type,
            "quorum_hash": json::hex(&set.quorum_hash),
        }))
    }

    fn unconfirmed(&self, params: &Params) -> Answer {
        let mempool = self.node.transactions().mempool();
        let (total, bytes) = mempool.size();
        let transactions = page(mempool.list(), params)?;
        let mut answer = json!({
            "n_txs": transactions.len().to_string(),
            "total": total.to_string(),
            "total_bytes": bytes.to_string(),
            "txs": json::transactions(transactions.iter().map(|offered| &offered.transaction)),
        });
        if transactions
            .iter()
            .any(|offered| !offered.witness.is_empty())
        {
            let witnesses = transactions.iter().map(|offered| &offered.witness);
            answer["witnesses"] = json::transactions(witnesses);
        }
        Ok(answer)
    }

    async fn broadcast_evidence(&self, params: &Params) -> Answer {
        let evidence = json::read_evidence(params.value("evidence"))
            .ok_or_else(|| RpcError::invalid_params("this is no evidence of two votes"))?;
        let hash = json::hex(&Sha256::digest(evidence.encode_to_vec()));
        // The state machine judges it, which has other things to do.
        let submitted = async {
            let _place = self.room.evidence.acquire().await;
            self.node.submit_evidence(evidence).await
        };
        let verdict = timeout(COMMIT_TIME, submitted).await;
        let verdict = verdict.map_err(|_| RpcError::internal("context deadline exceeded"))?;
        match verdict {
            None => Err(RpcError::internal("this node does not take part yet")),
            Some(Verdict::Bad(reason) | Verdict::Useless(reason)) => Err(RpcError::internal(
                format!("failed to add evidence: {reason}"),
            )),
            Some(_) => Ok(json!({"hash": hash})),
        }
    }

    fn query(&self, params: &Params) -> Answer {
        let queries = self.queries.as_ref();
        let queries =
            queries.ok_or_else(|| RpcError::internal("the application has no queries"))?;
        let response = queries.query(RequestQuery {
            path: params.text("path")?.to_string(),
            data: params.hash("data")?,
            height: params.number("height")?.unwrap_or_default(),
            prove: params.flag("prove")?,
        });
        let response = response.map_err(RpcError::internal)?;
        Ok(json!({"response": json::query(&response)}))
    }

    fn app_info(&self) -> Answer {
        let (_, last) = self.range()?;
        let header = self.store().meta(last)?.and_then(|meta| meta.header);
        let mut response = json!({
            "version": self.app.version,
            "app_version": self.app.app_version,
        });
        if let Some(header) = header {
            response["last_block_height"] = last.into();
            response["last_block_app_hash"] = json::base64(&header.app_hash).into();
        }
        Ok(json!({"response": response}))
    }
}

/// The transactions of a block with what they did.
pub(crate) struct Decided {
    height: i64,
    /// The block, unless it is gone.
    pub(crate) block: Option<Arc<Block>>,
    /// Its transactions, when it is gone.
    kept: Vec<Vec<u8>>,
    pub(crate) response: ResponseProcessProposal,
}

type Proofs = ([u8; 32], Vec<Proof>);

impl Decided {
    /// What the block at a height did. When that is gone and had no transactions, there is nothing.
    pub(crate) fn read(store: &Store, height: i64) -> io::Result<Option<Self>> {
        let block = store.block(height)?.map(|(block, _)| block);
        if let Some((block, response)) = block.zip(store.response(height)?) {
            return Ok(Some(Self {
                height,
                block: Some(block),
                kept: Vec::new(),
                response,
            }));
        }
        let kept = store.kept_transactions(height)?;
        Ok(kept.and_then(|kept| {
            Some(Self {
                height,
                block: None,
                kept: kept.transactions,
                response: kept.response?,
            })
        }))
    }

    pub(crate) fn transactions(&self) -> &[Vec<u8>] {
        match &self.block {
            Some(block) => &block.transactions,
            None => &self.kept,
        }
    }

    /// About how many bytes it takes.
    fn size(&self) -> usize {
        let transactions = self.transactions().iter().map(Vec::len);
        transactions.sum::<usize>() + self.response.encoded_len()
    }

    fn proofs(&self, is_proven: bool) -> Option<Proofs> {
        is_proven.then(|| {
            let hashes: Vec<_> = self.transactions().iter().map(Sha256::digest).collect();
            proofs(&hashes)
        })
    }

    /// A transaction with what it did, and the proof that it is in the block.
    fn answer(&self, index: u32, proofs: Option<&Proofs>, witnesses: &Witnesses) -> Option<Value> {
        let at = index as usize;
        let transaction = self.transactions().get(at)?;
        let result = self.response.tx_results.get(at)?;
        let mut proof = json!({
            "root_hash": "",
            "data": null,
            "proof": {"total": "0", "index": "0", "leaf_hash": null, "aunts": null},
        });
        if let Some((root, found)) = proofs.and_then(|(root, all)| Some((root, all.get(at)?))) {
            let aunts = found.aunts.iter().map(|aunt| json::base64(aunt));
            proof = json!({
                "root_hash": json::hex(root),
                "data": json::base64(transaction),
                "proof": {
                    "total": found.total.to_string(),
                    "index": found.index.to_string(),
                    "leaf_hash": json::base64(&found.leaf_hash),
                    "aunts": aunts.collect::<Vec<_>>(),
                },
            });
        }
        let mut answer = json!({
            "hash": json::hex(&Sha256::digest(transaction)),
            "height": self.height.to_string(),
            "index": index,
            "tx_result": json::result(result),
            "tx": json::base64(transaction),
            "proof": proof,
        });
        match witnesses {
            Witnesses::None => {}
            Witnesses::Held(witnesses) => {
                let witness = witnesses.get(at).filter(|witness| !witness.is_empty());
                if let Some(witness) = witness {
                    answer["witness"] = json::base64(witness).into();
                }
            }
            Witnesses::Omitted if is_envelope(transaction) => {
                answer["witness_not_held"] = true.into();
            }
            Witnesses::Omitted => {}
        }
        Some(answer)
    }
}

fn block_answer(block: &Block) -> Value {
    json!({"block_id": json::block_id(&block.id), "block": json::block(block)})
}

fn broadcast(hash: &[u8], answer: &ResponseCheckTx) -> Value {
    json!({
        "code": answer.code,
        "data": json::hex(&answer.data),
        "codespace": answer.codespace,
        "hash": json::hex(hash),
        "info": answer.info,
    })
}
