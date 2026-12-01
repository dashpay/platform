//! Admission and the per-subscription scan loop.

use super::CHECKPOINT_INTERVAL;
use super::block_source::{
    BlockSource, CommittedBlock, Execution, HeightMeta, within_read_deadline,
};
use crate::DapiError;
use crate::error::DAPIResult;
use crate::services::platform_service::shielded_proof_failure_budget::SourceKey;
use dapi_grpc::platform::v0::subscribe_to_state_transitions_response::subscribe_to_state_transitions_response_v0::{
    Checkpoint, Responses, StateTransitionMatch,
};
use dapi_grpc::platform::v0::subscribe_to_state_transitions_response::{
    SubscribeToStateTransitionsResponseV0, Version,
};
use bytes::Bytes;
use dapi_grpc::platform::v0::tenderdash_block_proof::Header;
use dapi_grpc::platform::v0::{SubscribeToStateTransitionsResponse, TenderdashBlockProof};
use dapi_grpc::tonic::Status;
use dash_platform_queries::subscriptions::{FilterMatch, MAX_START_ABOVE_TIP, ResolvedFilters};
use dpp::version::PlatformVersion;
use drive_proof_verifier::block_proof::{
    BlockProofError, check_checkpoint, header_time_ms, proof_parts,
};
use futures::Stream;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast, mpsc, watch};
use tokio::time::{Instant, sleep, timeout};
use tracing::{debug, warn};

type Item = Result<SubscribeToStateTransitionsResponse, Status>;

/// What a subscription's stream reads: the buffered messages, then the status the scan ended
/// with, if any. The scan frees the messages of a client that stopped reading.
#[derive(Debug)]
struct Buffer {
    messages: mpsc::Receiver<Item>,
    end: Option<Status>,
}

/// The response stream of one subscription: the buffered messages, then the status the scan
/// ended with, if any.
#[derive(Debug)]
pub struct SubscriptionStream {
    buffer: Arc<Mutex<Buffer>>,
}

impl Stream for SubscriptionStream {
    type Item = Item;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Item>> {
        let mut buffer = self.buffer.lock().unwrap_or_else(|e| e.into_inner());
        match buffer.messages.poll_recv(cx) {
            // The scan sets the status before dropping the sender, so it is there once the
            // channel has ended.
            Poll::Ready(None) => Poll::Ready(buffer.end.take().map(Err)),
            other => other,
        }
    }
}

/// Messages buffered per subscription before the client must read.
const STREAM_BUFFER: usize = 32;
/// How long a full buffer may stay full before the subscription ends.
const SEND_DEADLINE: Duration = Duration::from_secs(60);
/// How often the tip is polled when no new-block event arrives.
const TIP_POLL_INTERVAL: Duration = Duration::from_secs(5);
/// How long the tip may fail to be read before the node says so; see [`Tip::unreadable`].
const TIP_FAILURE_DEADLINE: Duration = Duration::from_secs(30);
/// Blocks that subscriptions hold at once to match them against their filters, each from
/// before it is read until its matches are ready to send. Matching is CPU work on the
/// blocking pool, and this keeps it from taking the node's cores from the requests its async
/// threads serve. A block a subscription holds is also outside the budget of the block
/// cache, so this bounds how many are.
const MAX_CONCURRENT_MATCHES: usize = 2;

/// What the tip tracker last read of the node's chain.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tip {
    /// The highest height whose execution results are saved: every height at or below it is
    /// readable. 0 before the first read.
    pub height: u64,
    /// The tip could not be read for [`TIP_FAILURE_DEADLINE`], so `height` may be behind the
    /// chain. A subscription that has scanned up to it is not caught up with a quiet chain:
    /// it ends, and its client resumes on a node that can read its chain.
    pub unreadable: bool,
}

/// Bounds on what subscriptions may cost one node.
#[derive(Debug, Clone, Copy)]
pub struct SubscriptionLimits {
    /// Concurrent subscriptions on the node.
    pub max_subscriptions: usize,
    /// Concurrent subscriptions from one source (IPv6: per /48).
    pub max_subscriptions_per_source: usize,
    /// How far behind the tip a subscription may start.
    pub max_replay_blocks: u64,
    /// How far ahead of the tip a subscription may ask to start; it starts at the tip.
    pub max_blocks_ahead: u64,
}

impl Default for SubscriptionLimits {
    fn default() -> Self {
        Self {
            max_subscriptions: 256,
            max_subscriptions_per_source: 16,
            max_replay_blocks: 50_000,
            max_blocks_ahead: MAX_START_ABOVE_TIP,
        }
    }
}

/// A subscription's claim on the node's subscription capacity, released on drop.
pub struct Admission {
    _permit: OwnedSemaphorePermit,
    _per_source: Option<PerSourceGuard>,
}

struct PerSourceGuard {
    key: SourceKey,
    counts: Arc<Mutex<HashMap<SourceKey, usize>>>,
}

impl Drop for PerSourceGuard {
    fn drop(&mut self) {
        let mut counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = counts.get_mut(&self.key) {
            *count -= 1;
            if *count == 0 {
                counts.remove(&self.key);
            }
        }
    }
}

/// Serves every subscription of the node from one block source.
pub struct SubscriptionService {
    blocks: Arc<BlockSource>,
    tip: watch::Receiver<Tip>,
    limits: SubscriptionLimits,
    subscriptions: Arc<Semaphore>,
    /// One permit per block a subscription holds to match; see [`MAX_CONCURRENT_MATCHES`].
    matching: Arc<Semaphore>,
    per_source: Arc<Mutex<HashMap<SourceKey, usize>>>,
}

impl SubscriptionService {
    /// `tip` carries the highest readable height; see [`Self::track_tip`].
    pub fn new(
        blocks: Arc<BlockSource>,
        tip: watch::Receiver<Tip>,
        limits: SubscriptionLimits,
    ) -> Self {
        Self {
            blocks,
            tip,
            subscriptions: Arc::new(Semaphore::new(limits.max_subscriptions)),
            matching: Arc::new(Semaphore::new(MAX_CONCURRENT_MATCHES)),
            per_source: Arc::new(Mutex::new(HashMap::new())),
            limits,
        }
    }

    /// Keep `tip` at the highest height whose execution results are saved, checking on every
    /// `new_blocks` event and every few seconds, and mark it unreadable once reading it has
    /// failed for [`TIP_FAILURE_DEADLINE`]. Runs until `tip` has no receivers.
    pub async fn track_tip<T: Clone>(
        blocks: Arc<BlockSource>,
        tip: watch::Sender<Tip>,
        mut new_blocks: broadcast::Receiver<T>,
    ) {
        let mut events_open = true;
        let mut failing_since = None;
        loop {
            let asked = Instant::now();
            match publish_tip(&blocks, &tip).await {
                Ok(()) => failing_since = None,
                Err(error) => {
                    debug!(%error, "cannot advance the state transition subscription tip");
                    // From when the first read to fail was asked: one that Tenderdash never
                    // answers fails only once its own deadline has passed.
                    let since: Instant = *failing_since.get_or_insert(asked);
                    if since.elapsed() >= TIP_FAILURE_DEADLINE {
                        tip.send_if_modified(|tip| !std::mem::replace(&mut tip.unreadable, true));
                    }
                }
            }
            if tip.is_closed() {
                return;
            }
            tokio::select! {
                _ = sleep(TIP_POLL_INTERVAL) => {}
                // A lagged receiver still means new blocks; a closed one leaves only the poll.
                event = new_blocks.recv(), if events_open => {
                    events_open = !matches!(event, Err(RecvError::Closed));
                }
            }
        }
    }

    /// Claim capacity for a new subscription from `source`, or refuse it.
    pub(super) fn admit(&self, source: Option<SourceKey>) -> Result<Admission, Status> {
        let permit = self
            .subscriptions
            .clone()
            .try_acquire_owned()
            .map_err(|_| {
                Status::resource_exhausted("too many state transition subscriptions on this node")
            })?;
        let per_source = match source {
            Some(key) => {
                let mut counts = self.per_source.lock().unwrap_or_else(|e| e.into_inner());
                let count = counts.entry(key).or_insert(0);
                if *count >= self.limits.max_subscriptions_per_source {
                    return Err(Status::resource_exhausted(format!(
                        "at most {} state transition subscriptions per client address",
                        self.limits.max_subscriptions_per_source
                    )));
                }
                *count += 1;
                Some(PerSourceGuard {
                    key,
                    counts: self.per_source.clone(),
                })
            }
            None => None,
        };
        Ok(Admission {
            _permit: permit,
            _per_source: per_source,
        })
    }

    /// Start scanning from `from_block_height`, or after the current tip.
    pub async fn start(
        &self,
        admission: Admission,
        filters: ResolvedFilters,
        from_block_height: Option<u64>,
    ) -> Result<SubscriptionStream, Status> {
        let tip = self.current_tip().await?;
        let start = match from_block_height {
            None => tip + 1,
            Some(height) => {
                if height.saturating_add(self.limits.max_replay_blocks) < tip {
                    return Err(Status::out_of_range(format!(
                        "from_block_height {height} is more than {} blocks behind the tip {tip}",
                        self.limits.max_replay_blocks
                    )));
                }
                // This node lacks the height, as it lacks a pruned one: another node, further
                // along, may serve it. Not `UNAVAILABLE`, which says this node is failing.
                if height > tip.saturating_add(self.limits.max_blocks_ahead) {
                    return Err(Status::failed_precondition(format!(
                        "from_block_height {height} is more than {} blocks ahead of the tip {tip}",
                        self.limits.max_blocks_ahead
                    )));
                }
                // Never above the block after the tip: the opening checkpoint says every
                // height below the start was scanned, and this node cannot say that of a
                // height it has not reached. A client sent here with a checkpoint from a
                // node further along, or from one that named a height the chain had not
                // reached, is served from this node's tip, and may see matches again.
                height.min(tip + 1)
            }
        };

        let (sender, messages) = mpsc::channel(STREAM_BUFFER);
        let buffer = Arc::new(Mutex::new(Buffer {
            messages,
            end: None,
        }));
        let scan = Scan {
            blocks: self.blocks.clone(),
            tip: self.tip.clone(),
            filters: Arc::new(filters),
            matching: self.matching.clone(),
            sender,
            buffer: Arc::downgrade(&buffer),
            next_height: start.max(1),
        };
        // The task ends once the client drops the stream, which closes `sender`.
        tokio::spawn(scan.run(admission));
        Ok(SubscriptionStream { buffer })
    }

    async fn current_tip(&self) -> Result<u64, Status> {
        let tip = *self.tip.borrow();
        if tip.unreadable {
            return Err(tip_unreadable());
        }
        if tip.height > 0 {
            return Ok(tip.height);
        }
        // Not published yet: the height the tracker would publish, read here or published
        // by the tracker, whichever comes first. Streams that open together before the
        // tip is known each ask for it in turn, and the ones still waiting when the
        // tracker has it need not.
        let mut published = self.tip.clone();
        tokio::select! {
            Ok(tip) = published.wait_for(|tip| tip.height > 0 || tip.unreadable) => {
                if tip.unreadable {
                    return Err(tip_unreadable());
                }
                Ok(tip.height)
            }
            read = readable_tip(&self.blocks, 0) => read
                .map(|height| height.unwrap_or(0))
                .map_err(|e| Status::unavailable(format!("cannot read the Tenderdash tip: {e}"))),
        }
    }
}

/// Publish the readable tip, and that it could be read; see [`readable_tip`].
async fn publish_tip(blocks: &BlockSource, tip: &watch::Sender<Tip>) -> DAPIResult<()> {
    let published = tip.borrow().height;
    let height = readable_tip(blocks, published).await?.unwrap_or(published);
    let read = Tip {
        height,
        unreadable: false,
    };
    tip.send_if_modified(|tip| std::mem::replace(tip, read) != read);
    Ok(())
}

/// The refusal of a node that cannot read its chain tip.
fn tip_unreadable() -> Status {
    Status::unavailable(
        "this node cannot read its chain tip; resume from the highest checkpoint on another node",
    )
}

/// The latest stored height once its results are saved, or the one before it while they are
/// not, so fast blocks cannot starve publication: every height at or below it is readable.
/// `None` if it is not above `published`.
async fn readable_tip(blocks: &BlockSource, published: u64) -> DAPIResult<Option<u64>> {
    let height = blocks.latest_height().await?;
    if height <= published {
        return Ok(None);
    }
    match blocks.results_saved(height).await {
        Ok(()) => Ok(Some(height)),
        Err(error) if height - 1 > published => {
            blocks.results_saved(height - 1).await?;
            debug!(%error, height, "tip results not saved yet; using the height before it");
            Ok(Some(height - 1))
        }
        Err(error) => Err(error),
    }
}

/// Why a scan stopped.
enum Stop {
    /// The client went away.
    Closed,
    /// End the stream with this status.
    Fail(Status),
    /// The client did not read for `SEND_DEADLINE`.
    SlowClient,
}

struct Scan {
    blocks: Arc<BlockSource>,
    tip: watch::Receiver<Tip>,
    filters: Arc<ResolvedFilters>,
    matching: Arc<Semaphore>,
    sender: mpsc::Sender<Item>,
    /// The stream's buffer, given the status the stream ends with before `sender` is dropped.
    /// Weak, so a client dropping the stream still closes the channel.
    buffer: Weak<Mutex<Buffer>>,
    /// The next height to scan; every height below it has been fully scanned.
    next_height: u64,
}

impl Scan {
    /// Scan until the subscription ends, then leave the status for the stream to end with, after
    /// what is buffered if the client reads it within `SEND_DEADLINE`. Capacity is given back
    /// only once the buffer is read or discarded, so a stalled client holds both or neither.
    async fn run(mut self, admission: Admission) {
        let (status, drained) = match self.scan().await {
            Ok(()) | Err(Stop::Closed) => return,
            // Its buffer already stayed full for the whole deadline.
            Err(Stop::SlowClient) => (
                Status::resource_exhausted(format!(
                    "the client did not read for {}s; resume from the highest checkpoint",
                    SEND_DEADLINE.as_secs()
                )),
                false,
            ),
            Err(Stop::Fail(status)) => {
                debug!(code = ?status.code(), message = status.message(), "ending state transition subscription");
                // Every slot is free again once the client has read everything buffered.
                let drained = timeout(SEND_DEADLINE, self.sender.reserve_many(STREAM_BUFFER))
                    .await
                    .is_ok_and(|reserved| reserved.is_ok());
                (status, drained)
            }
        };
        if let Some(buffer) = self.buffer.upgrade() {
            let mut buffer = buffer.lock().unwrap_or_else(|e| e.into_inner());
            if !drained {
                while buffer.messages.try_recv().is_ok() {}
            }
            buffer.end = Some(status);
        }
        // Dropping the sender ends the channel; the capacity goes after the buffer.
        drop(self);
        drop(admission);
    }

    async fn scan(&mut self) -> Result<(), Stop> {
        self.opening_checkpoint().await?;
        let mut last_checkpoint = Instant::now();
        loop {
            let Tip {
                height: tip,
                unreadable,
            } = *self.tip.borrow();
            if self.next_height > tip {
                // Checkpoints while waiting here say the chain is quiet. A node that cannot
                // read its tip does not know that.
                if unreadable {
                    return Err(Stop::Fail(tip_unreadable()));
                }
                tokio::select! {
                    _ = self.sender.closed() => return Err(Stop::Closed),
                    changed = self.tip.changed() => {
                        if changed.is_err() {
                            return Err(Stop::Fail(Status::unavailable("the node is shutting down")));
                        }
                    }
                    _ = sleep(CHECKPOINT_INTERVAL.saturating_sub(last_checkpoint.elapsed())) => {
                        self.checkpoint().await?;
                        last_checkpoint = Instant::now();
                    }
                }
                continue;
            }
            if self.sender.is_closed() {
                return Err(Stop::Closed);
            }

            let (page_start, page) =
                unless_closed(&self.sender, self.blocks.meta_page(self.next_height, tip))
                    .await?
                    .map_err(|e| {
                        Stop::Fail(Status::unavailable(format!("cannot read block metas: {e}")))
                    })?;
            let page_end = page_start + page.len() as u64 - 1;
            while self.next_height <= page_end {
                let height = self.next_height;
                match page[(height - page_start) as usize] {
                    HeightMeta::Empty => {}
                    HeightMeta::Unavailable => {
                        return Err(Stop::Fail(Status::failed_precondition(format!(
                            "block {height} is not available on this node"
                        ))));
                    }
                    HeightMeta::HasTxs => {
                        if self.scan_block(height).await? {
                            last_checkpoint = Instant::now();
                        }
                    }
                }
                self.next_height += 1;
                if last_checkpoint.elapsed() >= CHECKPOINT_INTERVAL {
                    self.checkpoint().await?;
                    last_checkpoint = Instant::now();
                }
            }
        }
    }

    /// Send the matches of the block at `height`, each with the proof of the block and its
    /// paths, then a checkpoint at it. Returns whether anything matched.
    async fn scan_block(&mut self, height: u64) -> Result<bool, Stop> {
        // The turn is taken before the block is read, so a scan that waits for its turn
        // holds no block. One deadline covers both waits: a scan that queued behind others
        // waiting on a stalled read has waited too.
        let turn_and_block = within_read_deadline(async {
            let turn = Arc::clone(&self.matching)
                .acquire_owned()
                .await
                .map_err(|_| DapiError::Unavailable("the node is shutting down".to_string()))?;
            Ok((turn, self.blocks.read(height).await?))
        });
        let (turn, block) = unless_closed(&self.sender, turn_and_block)
            .await?
            .map_err(|error| Stop::Fail(read_failure(height, error)))?;
        let matches = self.match_block(Arc::clone(&block)).await?;
        if matches.is_empty() {
            return Ok(false);
        }
        // Keep only what the matches share with the block, so a stalled client, or a slow
        // read of the proof, pins no decoded block and holds no turn to match.
        let facts = BlockFacts::of(&block);
        let pending: Vec<_> = matches
            .into_iter()
            .map(|(position, filter_match)| {
                let tx = &block.txs[position];
                PendingMatch {
                    hash: tx.hash,
                    bytes: tx.bytes.clone(),
                    execution: Arc::clone(&tx.execution),
                    filter_match,
                }
            })
            .collect();
        drop(block);
        drop(turn);

        // The block and its proof are two Tenderdash answers: the header's roots tie them, and
        // every match's paths lead to those roots.
        let proof = self.signed(height).await?;
        proof_parts(&proof)
            .and_then(|(header, _)| facts.check(header))
            .map_err(|error| unsound(height, error))?;
        for matched in pending {
            let response = matched.into_response(&facts, &proof);
            self.send(Responses::StateTransition(response)).await?;
        }
        self.checkpoint_at(height, Some(proof)).await?;
        Ok(true)
    }

    /// The positions, in `block.txs`, of the block's transitions that match, in block order,
    /// with what they matched. Matched on the blocking pool: a full block against document
    /// clauses would hold up the other requests an async thread serves.
    async fn match_block(
        &self,
        block: Arc<CommittedBlock>,
    ) -> Result<Vec<(usize, FilterMatch)>, Stop> {
        let filters = Arc::clone(&self.filters);
        tokio::task::spawn_blocking(move || matches_in(&block, &filters))
            .await
            .map_err(|error| {
                Stop::Fail(Status::internal(format!("cannot match a block: {error}")))
            })?
    }

    /// A checkpoint at the highest fully scanned height, with the proof of its block. Height 0
    /// has no block: a checkpoint there, on a chain without one yet, moves no client past one.
    async fn checkpoint(&mut self) -> Result<(), Stop> {
        let height = self.next_height - 1;
        let proof = match height {
            0 => None,
            _ => Some(self.signed(height).await?),
        };
        self.checkpoint_at(height, proof).await
    }

    /// The first checkpoint of the stream, at the height before its first scanned block. It
    /// says where the stream starts. A client takes it without a proof only as the start of
    /// a stream it asked to open at a height, where it can never move the height to resume
    /// from, or at height 0, so a height this node holds no block at (0, or below its store's
    /// base) is sent without one.
    async fn opening_checkpoint(&mut self) -> Result<(), Stop> {
        let height = self.next_height - 1;
        let proof = if height == 0 {
            None
        } else {
            match unless_closed(&self.sender, self.blocks.block_proof(height)).await? {
                Ok(proof) => Some(proof),
                Err(DapiError::FailedPrecondition(_)) => None,
                Err(error) => return Err(Stop::Fail(read_failure(height, error))),
            }
        };
        self.checkpoint_at(height, proof).await
    }

    async fn checkpoint_at(
        &mut self,
        height: u64,
        proof: Option<Arc<TenderdashBlockProof>>,
    ) -> Result<(), Stop> {
        if let Some(proof) = &proof {
            proof_parts(proof)
                .and_then(|(header, _)| check_checkpoint(header, height))
                .map_err(|error| unsound(height, error))?;
        }
        self.send(Responses::Checkpoint(Checkpoint {
            block_height: height,
            block_proof: proof.map(|proof| TenderdashBlockProof::clone(&proof)),
        }))
        .await
    }

    /// The proof of the block at `height`, or the status that ends the stream.
    async fn signed(&self, height: u64) -> Result<Arc<TenderdashBlockProof>, Stop> {
        unless_closed(&self.sender, self.blocks.block_proof(height))
            .await?
            .map_err(|error| Stop::Fail(read_failure(height, error)))
    }

    async fn send(&mut self, message: Responses) -> Result<(), Stop> {
        let response = SubscribeToStateTransitionsResponse {
            version: Some(Version::V0(SubscribeToStateTransitionsResponseV0 {
                responses: Some(message),
            })),
        };
        match timeout(SEND_DEADLINE, self.sender.send(Ok(response))).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(Stop::Closed),
            Err(_) => Err(Stop::SlowClient),
        }
    }
}

/// The status a failed read of the block at `height` ends a stream with. A block the store
/// no longer keeps is a height this node lacks, which another node may serve; any other
/// failure is this node failing to read.
///
/// The status names the block and no height to resume from, as the statuses of
/// [`matches_in`] do: a stream can start below the height its client asked for, so the
/// client may hold a higher one than the block that ended the stream.
fn read_failure(height: u64, error: DapiError) -> Status {
    match error {
        DapiError::FailedPrecondition(lacking) => Status::failed_precondition(lacking),
        error => Status::unavailable(format!("cannot read block {height}: {error}")),
    }
}

/// What the signed header of a block must carry for the block read.
struct BlockFacts {
    height: u64,
    time_ms: u64,
    protocol_version: u32,
    data_hash: [u8; 32],
    results_hash: [u8; 32],
}

impl BlockFacts {
    fn of(block: &CommittedBlock) -> Self {
        Self {
            height: block.height,
            time_ms: block.time_ms,
            protocol_version: block.protocol_version,
            data_hash: block.data_hash,
            results_hash: block.results_hash,
        }
    }

    /// Check that `header` signs the block read: its height, time and protocol version, and
    /// the roots its transactions and their results hash to. A client checks each match
    /// against the header; once the roots are the same, every match of the block holds.
    fn check(&self, header: &Header) -> Result<(), BlockProofError> {
        let height = header.height;
        let fields = [
            ("height", height == self.height),
            ("time", header_time_ms(header)? == self.time_ms),
            (
                "protocol version",
                header.app_version == u64::from(self.protocol_version),
            ),
        ];
        if let Some((field, _)) = fields.iter().find(|(_, signed)| !signed) {
            return Err(BlockProofError::FieldMismatch { height, field });
        }
        if header.data_hash != self.data_hash {
            return Err(BlockProofError::TransactionsRootMismatch { height });
        }
        if header.results_hash != self.results_hash {
            return Err(BlockProofError::ResultsRootMismatch { height });
        }
        Ok(())
    }
}

/// A match waiting for the proof of its block: what it shares with the block, and what it
/// matched. Its message is built as it is sent.
struct PendingMatch {
    hash: [u8; 32],
    bytes: Bytes,
    execution: Arc<Execution>,
    filter_match: FilterMatch,
}

impl PendingMatch {
    fn into_response(
        self,
        block: &BlockFacts,
        proof: &TenderdashBlockProof,
    ) -> StateTransitionMatch {
        StateTransitionMatch {
            block_height: block.height,
            block_time_ms: block.time_ms,
            protocol_version: block.protocol_version,
            state_transition_hash: self.hash.to_vec(),
            state_transition: self.bytes,
            matched_filters: self.filter_match.matched_filters,
            matched_batch_positions: self.filter_match.matched_batch_positions,
            result_data: self.execution.result_data.clone(),
            gas_used: self.execution.gas_used,
            block_proof: Some(proof.clone()),
            transaction_proof: Some(self.execution.proof.clone()),
        }
    }
}

/// The status that ends a stream when this node's Tenderdash answers for block `height`
/// disagree, so that the proof it would send does not hold: clients would refuse it. Another
/// node may serve the block.
fn unsound(height: u64, error: BlockProofError) -> Stop {
    Stop::Fail(read_failure(
        height,
        DapiError::Internal(format!("its proof does not hold: {error}")),
    ))
}

/// The positions, in `block.txs`, of the transitions of `block` that match `filters`, in block
/// order, with what they matched.
fn matches_in(
    block: &CommittedBlock,
    filters: &ResolvedFilters,
) -> Result<Vec<(usize, FilterMatch)>, Stop> {
    let height = block.height;
    let platform_version = PlatformVersion::get(block.protocol_version).map_err(|_| {
        Stop::Fail(Status::failed_precondition(format!(
            "block {height} executed under protocol version {}, which this node does not \
                 know; resume on an upgraded node",
            block.protocol_version
        )))
    })?;

    let mut matches = Vec::new();
    for (position, tx) in block.txs.iter().enumerate() {
        let state_transition = tx.state_transition.as_ref().map_err(|e| {
                warn!(height, index = tx.index, error = %e, "cannot decode an executed state transition");
                Stop::Fail(Status::failed_precondition(format!(
                    "block {height} transaction {} cannot be decoded by this node ({e}); resume \
                     on an upgraded node",
                    tx.index
                )))
            })?;
        if let Some(filter_match) = filters.matches(state_transition, platform_version) {
            matches.push((position, filter_match));
        }
    }
    Ok(matches)
}

/// `read`, or [`Stop::Closed`] once the client is gone: a read can queue behind other
/// subscriptions' fetches, and a gone client must not hold its admission meanwhile.
async fn unless_closed<T>(
    sender: &mpsc::Sender<Item>,
    read: impl Future<Output = T>,
) -> Result<T, Stop> {
    tokio::select! {
        biased;
        value = read => Ok(value),
        _ = sender.closed() => Err(Stop::Closed),
    }
}

#[cfg(test)]
mod tests;
