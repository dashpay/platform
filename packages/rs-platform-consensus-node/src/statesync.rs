//! Starts a node in the middle of a chain: from a snapshot that peers have, or from the state the
//! application has already.
//!
//! What peers say is checked against quorums that this node's own Dash Core knows. The headers of
//! a height and of the next one give the state between them.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use platform_consensus::machine::Halt;
use platform_consensus::proto::abci::{
    response_apply_snapshot_chunk::Result as ChunkResult,
    response_offer_snapshot::Result as OfferResult, RequestApplySnapshotChunk,
    RequestOfferSnapshot, Snapshot,
};
use platform_consensus::proto::p2p::envelope::Sum;
use platform_consensus::proto::statesync::{
    ChunkRequest, ChunkResponse, LightBlockRequest, LightBlockResponse, ParamsRequest,
    ParamsResponse, SnapshotsRequest, SnapshotsResponse,
};
use platform_consensus::proto::types as pb;
use platform_consensus::{
    ChainState, ConsensusParams, KnownQuorum, LightBlock, SignatureScheme, Time,
};
use platform_consensus_p2p::{Event, Letter, Peer, Sent};
use tokio::sync::mpsc;
use tokio::time::{timeout_at, Instant};
use tracing::{info, warn};

use crate::app::{Application, Genesis};
use crate::archive::{CHUNK_CHANNEL, LIGHT_BLOCK_CHANNEL, PARAMS_CHANNEL, SNAPSHOT_CHANNEL};
use crate::node::NodeError;
use crate::store::Store;

/// What this node's own Dash Core knows of quorums.
pub trait QuorumSource: Send + Sync {
    /// A quorum, unless Dash Core does not know it.
    fn quorum(
        &self,
        quorum_type: u8,
        quorum_hash: &[u8; 32],
    ) -> Result<Option<KnownQuorum>, String>;
}

/// How a node without blocks starts.
#[derive(Clone)]
pub struct StateSyncSettings {
    /// The quorums to trust.
    pub quorums: Arc<dyn QuorumSource>,
    /// How long to wait for peers to tell of their snapshots.
    pub discovery: Duration,
    /// How often to ask for snapshots before fetching all blocks instead.
    pub rounds: usize,
    /// How long a peer has to answer.
    pub answer_time: Duration,
    /// How many chunks to fetch at a time.
    pub fetchers: usize,
}

impl StateSyncSettings {
    /// Tenderdash's settings.
    pub fn new(quorums: Arc<dyn QuorumSource>) -> Self {
        Self {
            quorums,
            discovery: Duration::from_secs(15),
            rounds: 3,
            answer_time: Duration::from_secs(15),
            fetchers: 4,
        }
    }
}

const MAX_SNAPSHOTS: usize = 100;
/// How often to ask for something before giving up on it.
const MAX_ATTEMPTS: usize = 20;
/// The headers to ask a peer for at a time.
const HEADERS_PER_PEER: usize = 4;

/// How long to wait before asking again for a block that nobody has yet.
const PAUSE: Duration = Duration::from_secs(2);

/// Why a snapshot was not restored.
enum Failure {
    /// The chain is not that far yet, or no peer that knows is there.
    Later(String),
    /// Another one may do.
    Snapshot(String),
    /// None of this version will do.
    Version(String),
    /// None of the peers that have it are to be trusted.
    Senders(String),
    /// The node cannot go on.
    Stop(NodeError),
}

/// Why a header is not taken.
enum Doubt {
    /// Dash Core cannot tell yet, which is not the peer's fault.
    Unknown(String),
    Bad(String),
}

fn stop(reason: impl ToString) -> Failure {
    Failure::Stop(NodeError(Halt(reason.to_string())))
}

fn app_failed(error: String) -> NodeError {
    NodeError(Halt(format!("the application: {error}")))
}

fn store_failed(error: io::Error) -> NodeError {
    NodeError(Halt(error.to_string()))
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Offer {
    height: u64,
    version: u32,
    hash: Vec<u8>,
    metadata: Vec<u8>,
}

/// The connections, and what came on them.
struct Mailbox<'a> {
    events: &'a mut mpsc::Receiver<Event>,
    peers: BTreeMap<u64, Peer>,
    /// The snapshots, and who has them.
    offers: BTreeMap<Offer, BTreeSet<u64>>,
    headers: VecDeque<(u64, Option<pb::LightBlock>)>,
    params: VecDeque<(u64, ParamsResponse)>,
    chunks: VecDeque<(u64, ChunkResponse)>,
}

impl Mailbox<'_> {
    /// Takes in what comes next. Gives `false` when nothing came until the deadline.
    async fn wait(&mut self, deadline: Instant) -> Result<bool, NodeError> {
        let event = match timeout_at(deadline, self.events.recv()).await {
            Err(_) => return Ok(false),
            Ok(None) => return Err(NodeError(Halt("the router is gone".to_string()))),
            Ok(Some(event)) => event,
        };
        match event {
            Event::Up(peer) => {
                peer.try_send(
                    SNAPSHOT_CHANNEL,
                    Letter::request(Sum::SnapshotsRequest(SnapshotsRequest {})),
                );
                self.peers.insert(peer.number(), peer);
            }
            Event::Down(peer) => self.forget(peer.number()),
            Event::Message { from, message, .. } => {
                let number = from.number();
                match message.body {
                    Sum::SnapshotsResponse(SnapshotsResponse {
                        height,
                        version,
                        hash,
                        metadata,
                    }) => {
                        let offer = Offer {
                            height,
                            version,
                            hash,
                            metadata,
                        };
                        if self.offers.len() < MAX_SNAPSHOTS || self.offers.contains_key(&offer) {
                            self.offers.entry(offer).or_default().insert(number);
                        }
                    }
                    Sum::LightBlockResponse(LightBlockResponse { light_block }) => {
                        self.headers.push_back((number, light_block));
                    }
                    Sum::ParamsResponse(params) => self.params.push_back((number, params)),
                    Sum::ChunkResponse(chunk) => self.chunks.push_back((number, chunk)),
                    _ => {}
                }
            }
        }
        Ok(true)
    }

    fn forget(&mut self, peer: u64) {
        self.peers.remove(&peer);
        self.offers.retain(|_, peers| {
            peers.remove(&peer);
            !peers.is_empty()
        });
    }

    fn condemn(&mut self, peer: u64, reason: &dyn fmt::Display) {
        if let Some(peer) = self.peers.get(&peer) {
            peer.condemn(reason);
        }
        self.forget(peer);
    }

    fn ask(&self, peer: u64, channel: u8, request: Sum) -> bool {
        self.peers
            .get(&peer)
            .is_some_and(|peer| peer.try_send(channel, Letter::request(request)) == Sent::Queued)
    }

    /// The peer whose turn it is.
    fn peer(&self, turn: usize) -> Option<u64> {
        let count = self.peers.len().max(1);
        self.peers.keys().nth(turn % count).copied()
    }
}

/// Brings a node into the middle of a chain.
pub(crate) struct StateSync<'a> {
    settings: &'a StateSyncSettings,
    genesis: &'a Genesis,
    store: &'a Store,
    bls: &'a dyn SignatureScheme,
    /// The threshold that the genesis file or the application set, which no header holds.
    threshold: Option<u64>,
    mailbox: Mailbox<'a>,
    quorum: Option<KnownQuorum>,
    turn: usize,
}

impl<'a> StateSync<'a> {
    pub(crate) fn new(
        settings: &'a StateSyncSettings,
        genesis: &'a Genesis,
        store: &'a Store,
        bls: &'a dyn SignatureScheme,
        threshold: Option<u64>,
        events: &'a mut mpsc::Receiver<Event>,
    ) -> Self {
        Self {
            settings,
            genesis,
            store,
            bls,
            threshold,
            mailbox: Mailbox {
                events,
                peers: BTreeMap::new(),
                offers: BTreeMap::new(),
                headers: VecDeque::new(),
                params: VecDeque::new(),
                chunks: VecDeque::new(),
            },
            quorum: None,
            turn: 0,
        }
    }

    /// Restores a snapshot into the application. Gives `false` when no peer has a good one, and
    /// the application is as it was.
    pub(crate) async fn restore(&mut self, app: &mut dyn Application) -> Result<bool, NodeError> {
        let mut rejected: BTreeSet<Offer> = BTreeSet::new();
        let mut versions: BTreeSet<u32> = BTreeSet::new();
        for round in 0..self.settings.rounds {
            let deadline = Instant::now() + self.settings.discovery;
            if round > 0 {
                for peer in self.mailbox.peers.keys() {
                    let request = Sum::SnapshotsRequest(SnapshotsRequest {});
                    self.mailbox.ask(*peer, SNAPSHOT_CHANNEL, request);
                }
            }
            while self.mailbox.wait(deadline).await? {}
            let mut later: BTreeSet<Offer> = BTreeSet::new();
            loop {
                let best = self
                    .mailbox
                    .offers
                    .iter()
                    .filter(|(offer, _)| {
                        let is_left = !rejected.contains(offer) && !later.contains(offer);
                        is_left && !versions.contains(&offer.version)
                    })
                    .max_by_key(|(offer, peers)| (offer.height, offer.version, peers.len()));
                let Some((offer, _)) = best else { break };
                let offer = offer.clone();
                info!(height = offer.height, "restoring a snapshot");
                match self.restore_one(app, &offer).await {
                    Ok(()) => return Ok(true),
                    Err(Failure::Later(reason)) => {
                        info!(height = offer.height, %reason, "a snapshot is of no use yet");
                        later.insert(offer);
                    }
                    Err(Failure::Snapshot(reason)) => {
                        warn!(height = offer.height, %reason, "a snapshot is no good");
                        rejected.insert(offer);
                    }
                    Err(Failure::Version(reason)) => {
                        warn!(version = offer.version, %reason, "a kind of snapshot is no good");
                        versions.insert(offer.version);
                    }
                    Err(Failure::Senders(reason)) => {
                        let senders = self.mailbox.offers.get(&offer).cloned();
                        for peer in senders.unwrap_or_default() {
                            self.mailbox.condemn(peer, &reason);
                        }
                        rejected.insert(offer);
                    }
                    Err(Failure::Stop(error)) => return Err(error),
                }
            }
        }
        Ok(false)
    }

    /// Takes over the chain from an application that has it already, as after another program
    /// decided its blocks.
    pub(crate) async fn adopt(&mut self, app: &mut dyn Application) -> Result<(), NodeError> {
        let info = app.info().map_err(app_failed)?;
        info!(
            height = info.height,
            "looking for the state that the application belongs to"
        );
        let (state, last) = loop {
            match self.state(info.height).await {
                Ok(found) => break found,
                Err(Failure::Stop(error)) => return Err(error),
                Err(
                    Failure::Later(reason)
                    | Failure::Snapshot(reason)
                    | Failure::Version(reason)
                    | Failure::Senders(reason),
                ) => {
                    info!(%reason, "waiting for the chain to go on");
                    let deadline = Instant::now() + PAUSE;
                    while self.mailbox.wait(deadline).await? {}
                }
            }
        };
        if state.last_app_hash != info.app_hash {
            return Err(NodeError(Halt(
                "the application's state is not the one the chain has at its height".to_string(),
            )));
        }
        self.begin(&state, &last).await
    }

    /// The state after a height, with the height's header.
    async fn state(&mut self, height: i64) -> Result<(ChainState, LightBlock), Failure> {
        let last = self.header(height).await?;
        let next = self.header(height + 1).await?;
        let mut failure = None;
        for _ in 0..MAX_ATTEMPTS {
            let Some(params) = self.params(height + 1).await? else {
                continue;
            };
            match self.join(&last, &next, params) {
                Ok(state) => return Ok((state, last)),
                Err(error) => failure = Some(error),
            }
        }
        Err(failure.map_or_else(
            || Failure::Later("no peer tells the consensus parameters".to_string()),
            Failure::Snapshot,
        ))
    }

    fn join(
        &self,
        last: &LightBlock,
        next: &LightBlock,
        params: pb::ConsensusParams,
    ) -> Result<ChainState, String> {
        let params = ConsensusParams::from_proto(&params).map_err(|error| error.to_string())?;
        if params.voting_power_threshold != self.threshold {
            return Err("a peer changed the voting threshold".to_string());
        }
        last.state(next, params, self.genesis.chain.initial_height)
            .map_err(|error| error.to_string())
    }

    /// Asks one peer after the other for a header until one is good.
    async fn header(&mut self, height: i64) -> Result<LightBlock, Failure> {
        let mut found = Vec::new();
        self.headers(vec![height], |header| {
            found.push(header.clone());
            Ok(())
        })
        .await?;
        found
            .pop()
            .ok_or_else(|| Failure::Later(format!("no peer has the header of height {height}")))
    }

    /// Fetches headers and hands each to `keep`, in any order. Those that nobody has are left
    /// out.
    async fn headers(
        &mut self,
        heights: Vec<i64>,
        mut keep: impl FnMut(&LightBlock) -> Result<(), NodeError>,
    ) -> Result<(), Failure> {
        let mut wanted: VecDeque<(i64, usize)> =
            heights.into_iter().map(|height| (height, 0)).collect();
        let mut asked: Vec<(u64, i64, usize, Instant)> = Vec::new();
        self.mailbox.headers.clear();
        while !wanted.is_empty() || !asked.is_empty() {
            let most = HEADERS_PER_PEER * self.mailbox.peers.len();
            while asked.len() < most {
                let Some((height, attempts)) = wanted.pop_front() else {
                    break;
                };
                if attempts >= MAX_ATTEMPTS {
                    continue;
                }
                self.turn += 1;
                let Some(peer) = self.mailbox.peer(self.turn) else {
                    break;
                };
                let request = Sum::LightBlockRequest(LightBlockRequest {
                    height: height.unsigned_abs(),
                });
                let deadline = Instant::now() + self.settings.answer_time;
                self.mailbox.ask(peer, LIGHT_BLOCK_CHANNEL, request);
                asked.push((peer, height, attempts + 1, deadline));
            }
            let first = asked.iter().map(|(_, _, _, deadline)| *deadline).min();
            let deadline = first.unwrap_or_else(|| Instant::now() + self.settings.answer_time);
            if !self.mailbox.wait(deadline).await.map_err(Failure::Stop)? && asked.is_empty() {
                // Nobody is there to ask.
                wanted.iter_mut().for_each(|(_, attempts)| *attempts += 1);
                wanted.retain(|(_, attempts)| *attempts < MAX_ATTEMPTS);
            }
            while let Some((peer, light)) = self.mailbox.headers.pop_front() {
                let height = light
                    .as_ref()
                    .and_then(|light| light.signed_header.as_ref()?.header.as_ref())
                    .map(|header| header.height);
                // An answer without a header does not say which height it is for.
                let at = asked.iter().position(|(asked, wanted, _, _)| {
                    *asked == peer && height.is_none_or(|height| height == *wanted)
                });
                let Some(at) = at else { continue };
                let (_, height, attempts, _) = asked.remove(at);
                let Some(light) = light else {
                    wanted.push_back((height, attempts));
                    continue;
                };
                match self.verify(height, light) {
                    Ok(header) => keep(&header).map_err(Failure::Stop)?,
                    Err(Doubt::Unknown(reason)) => {
                        warn!(height, %reason, "a header cannot be checked");
                        wanted.push_back((height, attempts));
                    }
                    Err(Doubt::Bad(reason)) => {
                        warn!(height, %reason, "a peer gave a bad header");
                        self.mailbox.condemn(peer, &reason);
                        wanted.push_back((height, attempts));
                    }
                }
            }
            let now = Instant::now();
            let peers = &self.mailbox.peers;
            asked.retain(|(peer, height, attempts, deadline)| {
                let is_waiting = *deadline > now && peers.contains_key(peer);
                if !is_waiting {
                    wanted.push_back((*height, *attempts));
                }
                is_waiting
            });
        }
        Ok(())
    }

    fn verify(&mut self, height: i64, light: pb::LightBlock) -> Result<LightBlock, Doubt> {
        let quorum_hash = LightBlock::quorum_hash(&light)
            .ok_or_else(|| Doubt::Bad("it names no quorum".to_string()))?;
        let known = self.quorum.take();
        let known = match known.filter(|known| known.quorum_hash == quorum_hash) {
            Some(known) => known,
            None => self
                .settings
                .quorums
                .quorum(self.genesis.quorum_type, &quorum_hash)
                .map_err(Doubt::Unknown)?
                .ok_or_else(|| Doubt::Unknown("Dash Core does not know its quorum".to_string()))?,
        };
        let quorum = self.quorum.insert(known);
        let chain_id = &self.genesis.chain.chain_id;
        LightBlock::verify(self.bls, chain_id, height, light, quorum, self.threshold)
            .map_err(|error| Doubt::Bad(error.to_string()))
    }

    async fn params(&mut self, height: i64) -> Result<Option<pb::ConsensusParams>, Failure> {
        self.mailbox.params.clear();
        self.turn += 1;
        let deadline = Instant::now() + self.settings.answer_time;
        let asked = self.mailbox.peer(self.turn);
        let height = height.unsigned_abs();
        if let Some(peer) = asked {
            let request = Sum::ParamsRequest(ParamsRequest { height });
            self.mailbox.ask(peer, PARAMS_CHANNEL, request);
        }
        while self.mailbox.wait(deadline).await.map_err(Failure::Stop)? {
            while let Some((peer, response)) = self.mailbox.params.pop_front() {
                if Some(peer) == asked && response.height == height {
                    return Ok(response.consensus_params);
                }
            }
        }
        Ok(None)
    }

    async fn restore_one(
        &mut self,
        app: &mut dyn Application,
        offer: &Offer,
    ) -> Result<(), Failure> {
        let height = i64::try_from(offer.height)
            .ok()
            .filter(|height| (1..i64::MAX).contains(height))
            .ok_or_else(|| Failure::Snapshot("no chain is that long".to_string()))?;
        // The state comes first: it is of no use to restore what does not lead anywhere.
        let (state, last) = self.state(height).await?;
        let response = app
            .offer_snapshot(RequestOfferSnapshot {
                snapshot: Some(Snapshot {
                    height: offer.height,
                    version: offer.version,
                    hash: offer.hash.clone(),
                    metadata: offer.metadata.clone(),
                }),
                app_hash: state.last_app_hash.clone(),
            })
            .map_err(|error| Failure::Stop(app_failed(error)))?;
        let refused = || "the application does not want it".to_string();
        match response.result() {
            OfferResult::Accept => {}
            OfferResult::Reject => return Err(Failure::Snapshot(refused())),
            OfferResult::RejectFormat => return Err(Failure::Version(refused())),
            OfferResult::RejectSender => return Err(Failure::Senders(refused())),
            OfferResult::Abort | OfferResult::Unknown => {
                return Err(stop("the application gives up on snapshots"))
            }
        }
        while !self.apply_chunks(app, offer).await? {}

        let info = app
            .info()
            .map_err(|error| Failure::Stop(app_failed(error)))?;
        if info.height != height || info.app_hash != state.last_app_hash {
            return Err(stop("the snapshot leads to another state than the chain"));
        }
        self.begin(&state, &last).await.map_err(Failure::Stop)
    }

    /// Fetches and applies the chunks of a snapshot. Gives `false` when the application wants to
    /// start over.
    async fn apply_chunks(
        &mut self,
        app: &mut dyn Application,
        offer: &Offer,
    ) -> Result<bool, Failure> {
        let mut wanted = VecDeque::from([offer.hash.clone()]);
        let mut asked: BTreeMap<Vec<u8>, (u64, Instant)> = BTreeMap::new();
        let mut attempts: BTreeMap<Vec<u8>, usize> = BTreeMap::new();
        self.mailbox.chunks.clear();
        loop {
            while asked.len() < self.settings.fetchers.max(1) {
                let Some(id) = wanted.pop_front() else { break };
                if asked.contains_key(&id) {
                    continue;
                }
                let count = attempts.entry(id.clone()).or_default();
                *count += 1;
                let peers = self.mailbox.offers.get(offer);
                self.turn += 1;
                let peer = peers.and_then(|peers| peers.iter().nth(self.turn % peers.len().max(1)));
                let Some(peer) = peer.copied().filter(|_| *count <= MAX_ATTEMPTS) else {
                    return Err(Failure::Snapshot("nobody has a chunk of it".to_string()));
                };
                let request = Sum::ChunkRequest(ChunkRequest {
                    height: offer.height,
                    version: offer.version,
                    chunk_id: id.clone(),
                });
                self.mailbox.ask(peer, CHUNK_CHANNEL, request);
                asked.insert(id, (peer, Instant::now() + self.settings.answer_time));
            }
            let Some(deadline) = asked.values().map(|(_, deadline)| *deadline).min() else {
                return Err(Failure::Snapshot(
                    "the application is not done after the last chunk".to_string(),
                ));
            };
            self.mailbox.wait(deadline).await.map_err(Failure::Stop)?;
            while let Some((sender, chunk)) = self.mailbox.chunks.pop_front() {
                let is_wanted = chunk.height == offer.height
                    && chunk.version == offer.version
                    && asked.contains_key(&chunk.chunk_id);
                if !is_wanted {
                    continue;
                }
                asked.remove(&chunk.chunk_id);
                if chunk.missing {
                    // It is gone there, and maybe everywhere.
                    if let Some(peers) = self.mailbox.offers.get_mut(offer) {
                        peers.remove(&sender);
                    }
                    wanted.push_back(chunk.chunk_id);
                    continue;
                }
                let name = self.mailbox.peers.get(&sender).map(|peer| peer.id());
                let response = app
                    .apply_snapshot_chunk(RequestApplySnapshotChunk {
                        chunk_id: chunk.chunk_id.clone(),
                        chunk: chunk.chunk,
                        sender: name.map(|id| id.to_string()).unwrap_or_default(),
                    })
                    .map_err(|error| Failure::Stop(app_failed(error)))?;
                wanted.extend(response.refetch_chunks.iter().cloned());
                self.reject(&response.reject_senders);
                match response.result() {
                    ChunkResult::Accept => {
                        attempts.remove(&chunk.chunk_id);
                        wanted.extend(response.next_chunks);
                    }
                    ChunkResult::CompleteSnapshot => return Ok(true),
                    ChunkResult::Retry => wanted.push_back(chunk.chunk_id),
                    ChunkResult::RetrySnapshot => return Ok(false),
                    ChunkResult::RejectSnapshot => {
                        return Err(Failure::Snapshot(
                            "the application finds fault with it".to_string(),
                        ))
                    }
                    ChunkResult::Abort | ChunkResult::Unknown => {
                        return Err(stop("the application gives up on snapshots"))
                    }
                }
            }
            let now = Instant::now();
            let late: Vec<_> = asked
                .iter()
                .filter(|(_, (_, deadline))| *deadline <= now)
                .map(|(id, _)| id.clone())
                .collect();
            for id in late {
                asked.remove(&id);
                wanted.push_back(id);
            }
        }
    }

    fn reject(&mut self, senders: &[String]) {
        let rejected: Vec<u64> = self
            .mailbox
            .peers
            .iter()
            .filter(|(_, peer)| senders.contains(&peer.id().to_string()))
            .map(|(number, _)| *number)
            .collect();
        for peer in rejected {
            self.mailbox
                .condemn(peer, &"the application finds fault with its chunks");
        }
    }

    /// Stores the state to go on from, and what evidence against validators may refer to.
    async fn begin(&mut self, state: &ChainState, last: &LightBlock) -> Result<(), NodeError> {
        self.store.save_light_block(last).map_err(store_failed)?;
        let first = self.oldest(state);
        let heights: Vec<i64> = (first..state.last_height).rev().collect();
        let oldest = Time::from(state.last_block_time).plus(-state.params.evidence_max_age);
        let total = heights.len();
        info!(total, "fetching the headers that evidence may refer to");
        let (mut kept, mut is_done) = (0, false);
        for some in heights.chunks(1000) {
            if is_done {
                break;
            }
            let store = self.store;
            let fetched = self.headers(some.to_vec(), |header| {
                store.save_light_block(header).map_err(store_failed)?;
                kept += 1;
                let time = header.header.time.map(Time::from);
                is_done |= time.is_some_and(|time| time < oldest);
                Ok(())
            });
            if let Err(Failure::Stop(error)) = fetched.await {
                return Err(error);
            }
        }
        if !is_done && kept < total {
            let missing = total - kept;
            warn!(
                missing,
                "some headers are missing, so this node may refuse evidence that others take"
            );
        }
        // The state goes last. Without it the node starts over.
        self.store
            .begin_at(state, &last.commit)
            .map_err(store_failed)?;
        info!(height = state.last_height, "starting from here");
        Ok(())
    }

    fn oldest(&self, state: &ChainState) -> i64 {
        let age = state.params.evidence_max_age_blocks;
        let first = state.last_height.saturating_sub(age);
        first.max(state.initial_height)
    }
}
