//! Starts a node in the middle of a chain: from a snapshot that peers have, or from the state the
//! application has already.
//!
//! What peers say is checked against quorums that this node's own Dash Core knows. The headers of
//! a height and of the next one give the state between them.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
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
    ChunkRequest, LightBlockRequest, LightBlockResponse, ParamsRequest, SnapshotsRequest,
    SnapshotsResponse,
};
use platform_consensus::proto::types as pb;
use platform_consensus::{
    BlockId, ChainState, ConsensusParams, KnownQuorum, LightBlock, SignatureScheme, Time,
    ValidatorSet,
};
use platform_consensus_p2p::{Event, Letter, Peer, Sent};
use platform_consensus_safety::CoreRpc;
use tokio::sync::mpsc;
use tokio::time::{timeout_at, Instant};
use tracing::{info, warn};

use crate::app::{Application, Genesis};
use crate::archive::{CHUNK_CHANNEL, LIGHT_BLOCK_CHANNEL, PARAMS_CHANNEL, SNAPSHOT_CHANNEL};
use crate::node::NodeError;
use crate::store::{MissingHeaders, Store};

/// What this node's own Dash Core knows of quorums.
pub trait QuorumSource: Send + Sync {
    /// A quorum, unless Dash Core does not know it.
    fn quorum(
        &self,
        quorum_type: u8,
        quorum_hash: &[u8; 32],
    ) -> Result<Option<KnownQuorum>, String>;
}

impl QuorumSource for CoreRpc {
    fn quorum(
        &self,
        quorum_type: u8,
        quorum_hash: &[u8; 32],
    ) -> Result<Option<KnownQuorum>, String> {
        let quorum = CoreRpc::quorum(self, quorum_type, quorum_hash)?;
        Ok(Some(KnownQuorum {
            quorum_type,
            quorum_hash: *quorum_hash,
            threshold_public_key: quorum.public_key,
            members: quorum.members.into_iter().collect(),
        }))
    }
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
/// The snapshots to hear of from one peer, and the size of their hash and metadata.
const SNAPSHOTS_PER_PEER: usize = 10;
const MAX_DESCRIPTION: usize = 1 << 16;
/// How often to try a chunk that the application wants again.
const MAX_ATTEMPTS: usize = 20;
/// The headers to ask a peer for at a time.
const HEADERS_PER_PEER: usize = 4;
/// The headers to fetch before checking that they make a chain.
const HEADERS_AT_A_TIME: i64 = 1000;
/// The answers a peer can fail to give, one after the other.
const MAX_MISSED: usize = 3;
/// How long to wait before asking again for a block that nobody has yet.
const PAUSE: Duration = Duration::from_secs(2);
const LONG_PAUSE: Duration = Duration::from_secs(30);

/// How long to wait before sending to a peer whose connection is full.
const SHORT_PAUSE: Duration = Duration::from_millis(200);

/// The connected peers by their numbers.
pub(crate) type SyncPeers = BTreeMap<u64, Peer>;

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

impl From<NodeError> for Failure {
    fn from(error: NodeError) -> Self {
        Self::Stop(error)
    }
}

/// Why a header is not taken.
enum Doubt {
    /// Dash Core cannot tell yet, which is not the peer's fault.
    Unknown(String),
    Bad(String),
}

fn halt(reason: impl ToString) -> NodeError {
    NodeError(Halt(reason.to_string()))
}

fn app_failed(error: String) -> NodeError {
    halt(format!("the application: {error}"))
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Offer {
    height: u64,
    version: u32,
    hash: Vec<u8>,
    metadata: Vec<u8>,
}

/// What this node asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Wanted {
    Header(i64),
    Params(i64),
    Chunk(Vec<u8>),
}

impl Wanted {
    /// Whether a message without the ID of a request can be the answer to this.
    fn is_met_by(&self, body: &Sum) -> bool {
        match (self, body) {
            (Self::Header(wanted), Sum::LightBlockResponse(LightBlockResponse { light_block })) => {
                // Without a header it does not say which one is missing.
                light_block.as_ref().is_none_or(|light| {
                    let signed = light.signed_header.as_ref();
                    let header = signed.and_then(|signed| signed.header.as_ref());
                    header.is_some_and(|header| header.height == *wanted)
                })
            }
            (Self::Params(wanted), Sum::ParamsResponse(response)) => {
                response.height == wanted.unsigned_abs()
            }
            (Self::Chunk(wanted), Sum::ChunkResponse(response)) => response.chunk_id == *wanted,
            _ => false,
        }
    }
}

struct Asked {
    /// The ID of the request.
    id: String,
    peer: u64,
    wanted: Wanted,
    deadline: Instant,
}

/// What came of a request. Without a body the peer is gone or did not answer in time.
struct Answer {
    peer: u64,
    wanted: Wanted,
    body: Option<Sum>,
}

/// The connections, and what came on them.
struct Mailbox<'a> {
    events: &'a mut mpsc::UnboundedReceiver<Event>,
    answer_time: Duration,
    peers: BTreeMap<u64, Peer>,
    /// The snapshots, and who has them.
    offers: BTreeMap<Offer, BTreeSet<u64>>,
    /// The open requests, in order. Nothing else is kept of what peers send.
    asked: Vec<Asked>,
    answers: VecDeque<Answer>,
    /// The requests in a row that a peer did not answer.
    missed: BTreeMap<u64, usize>,
    turn: usize,
}

impl Mailbox<'_> {
    /// The next answer. Gives nothing when none came until the deadline.
    async fn next(&mut self, until: Instant) -> Result<Option<Answer>, NodeError> {
        loop {
            if let Some(answer) = self.answers.pop_front() {
                return Ok(Some(answer));
            }
            let now = Instant::now();
            // They all have the same time to answer, so the first one is the next that is late.
            let first = self.asked.first().map(|asked| asked.deadline);
            if first.is_some_and(|deadline| deadline <= now) {
                self.miss();
                continue;
            }
            if until <= now {
                return Ok(None);
            }
            let deadline = first.map_or(until, |deadline| deadline.min(until));
            match timeout_at(deadline, self.events.recv()).await {
                Err(_) => {}
                Ok(None) => return Err(halt("the router is gone")),
                Ok(Some(event)) => self.take(event),
            }
        }
    }

    /// Takes in what comes until the deadline, which answers nothing.
    async fn listen(&mut self, until: Instant) -> Result<(), NodeError> {
        while self.next(until).await?.is_some() {}
        Ok(())
    }

    fn take(&mut self, event: Event) {
        match event {
            Event::Up(peer) => {
                self.ask_for_snapshots(&peer);
                self.peers.insert(peer.number(), peer);
            }
            Event::Down(peer) => self.forget(peer.number()),
            Event::Message { from, message, .. } => {
                let number = from.number();
                if let Sum::SnapshotsResponse(response) = message.body {
                    self.take_offer(number, response);
                    return;
                }
                // Tenderdash does not name the request, but answers in order.
                let position = self.asked.iter().position(|asked| {
                    asked.peer == number
                        && match &message.response_id {
                            Some(id) => asked.id == *id,
                            None => asked.wanted.is_met_by(&message.body),
                        }
                });
                // An answer can be too late.
                let Some(position) = position else { return };
                let Asked { wanted, .. } = self.asked.remove(position);
                self.missed.remove(&number);
                self.answers.push_back(Answer {
                    peer: number,
                    wanted,
                    body: Some(message.body),
                });
            }
        }
    }

    fn take_offer(&mut self, peer: u64, response: SnapshotsResponse) {
        let SnapshotsResponse {
            height,
            version,
            hash,
            metadata,
        } = response;
        let offer = Offer {
            height,
            version,
            hash,
            metadata,
        };
        let size = offer.hash.len() + offer.metadata.len();
        let theirs = self.offers.values().filter(|peers| peers.contains(&peer));
        let has_room = self.offers.len() < MAX_SNAPSHOTS && theirs.count() < SNAPSHOTS_PER_PEER;
        if size <= MAX_DESCRIPTION && (has_room || self.offers.contains_key(&offer)) {
            self.offers.entry(offer).or_default().insert(peer);
        }
    }

    fn ask_for_snapshots(&self, peer: &Peer) {
        let request = Letter::request(Sum::SnapshotsRequest(SnapshotsRequest {}));
        peer.try_send(SNAPSHOT_CHANNEL, request);
    }

    /// Gives up on the first request. A peer that answers nothing has to connect anew.
    fn miss(&mut self) {
        let Asked { peer, wanted, .. } = self.asked.remove(0);
        self.answers.push_back(Answer {
            peer,
            wanted,
            body: None,
        });
        let missed = self.missed.entry(peer).or_default();
        *missed += 1;
        if *missed >= MAX_MISSED {
            if let Some(peer) = self.peers.get(&peer) {
                peer.part();
            }
            self.forget(peer);
        }
    }

    fn forget(&mut self, peer: u64) {
        self.peers.remove(&peer);
        self.missed.remove(&peer);
        self.offers.retain(|_, peers| {
            peers.remove(&peer);
            !peers.is_empty()
        });
        for asked in self.asked.extract_if(.., |asked| asked.peer == peer) {
            self.answers.push_back(Answer {
                peer,
                wanted: asked.wanted,
                body: None,
            });
        }
    }

    fn condemn(&mut self, peer: u64, reason: &dyn fmt::Display) {
        if let Some(peer) = self.peers.get(&peer) {
            peer.condemn(reason);
        }
        self.forget(peer);
    }

    /// Asks a peer. Gives `false` when nothing was sent.
    fn ask(&mut self, peer: u64, channel: u8, wanted: Wanted, request: Sum) -> bool {
        let letter = Letter::request(request);
        let id = letter.request_id.clone().unwrap_or_default();
        let is_sent = self
            .peers
            .get(&peer)
            .is_some_and(|peer| peer.try_send(channel, letter) == Sent::Queued);
        if is_sent {
            self.asked.push(Asked {
                id,
                peer,
                wanted,
                deadline: Instant::now() + self.answer_time,
            });
        }
        is_sent
    }

    /// Forgets the open requests, whose answers nobody wants any more.
    fn start_over(&mut self) {
        self.asked.clear();
        self.answers.clear();
    }

    /// Lets the peers' connections empty a little. The answers that come meanwhile are kept.
    async fn give_way(&mut self) -> Result<(), NodeError> {
        let until = Instant::now() + SHORT_PAUSE;
        while let Ok(event) = timeout_at(until, self.events.recv()).await {
            self.take(event.ok_or_else(|| halt("the router is gone"))?);
        }
        Ok(())
    }

    /// Whether no request is open and no answer is left to take.
    fn is_idle(&self) -> bool {
        self.asked.is_empty() && self.answers.is_empty()
    }

    fn count(&self, peer: u64) -> usize {
        let theirs = self.asked.iter().filter(|asked| asked.peer == peer);
        theirs.count()
    }

    /// The peer among some whose turn it is.
    fn pick(&mut self, peers: &[u64]) -> Option<u64> {
        self.turn = self.turn.wrapping_add(1);
        peers.get(self.turn % peers.len().max(1)).copied()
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
}

impl<'a> StateSync<'a> {
    pub(crate) fn new(
        settings: &'a StateSyncSettings,
        genesis: &'a Genesis,
        store: &'a Store,
        bls: &'a dyn SignatureScheme,
        threshold: Option<u64>,
        events: &'a mut mpsc::UnboundedReceiver<Event>,
    ) -> Self {
        Self {
            settings,
            genesis,
            store,
            bls,
            threshold,
            mailbox: Mailbox {
                events,
                answer_time: settings.answer_time,
                peers: BTreeMap::new(),
                offers: BTreeMap::new(),
                asked: Vec::new(),
                answers: VecDeque::new(),
                missed: BTreeMap::new(),
                turn: 0,
            },
            quorum: None,
        }
    }

    /// Takes over peers that connected before this could hear of it.
    pub(crate) fn meet(&mut self, peers: SyncPeers) {
        self.mailbox.peers.extend(peers);
    }

    pub(crate) fn into_peers(self) -> SyncPeers {
        self.mailbox.peers
    }

    /// Restores a snapshot into the application. Gives `false` when no peer has a good one. The
    /// application has to undo what it restored of a bad one.
    pub(crate) async fn restore(&mut self, app: &mut dyn Application) -> Result<bool, NodeError> {
        let mut rejected: BTreeSet<Offer> = BTreeSet::new();
        let mut versions: BTreeSet<u32> = BTreeSet::new();
        for round in 0..self.settings.rounds {
            let deadline = Instant::now() + self.settings.discovery;
            if round > 0 {
                for peer in self.mailbox.peers.values() {
                    self.mailbox.ask_for_snapshots(peer);
                }
            }
            self.mailbox.listen(deadline).await?;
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
                    self.mailbox.listen(Instant::now() + PAUSE).await?;
                }
            }
        };
        if state.last_app_hash != info.app_hash {
            return Err(halt(
                "the application's state is not the one the chain has at its height",
            ));
        }
        self.begin(app, state, &last).await
    }

    /// The state after a height, with the height's header.
    async fn state(&mut self, height: i64) -> Result<(ChainState, LightBlock), Failure> {
        let next = height
            .checked_add(1)
            .ok_or_else(|| Failure::Snapshot("no chain is that long".to_string()))?;
        let next = self.header(next).await?;
        let last = self.header(height).await?;
        // A peer that did not have the next block yet can give another commit.
        last.leads_to(&next)
            .map_err(|error| Failure::Later(error.to_string()))?;
        let state = self.join(&last, &next).await?;
        Ok((state, last))
    }

    /// Asks all peers for the parameters. The headers have a hash of some of them only, so for the
    /// others the word of most peers counts.
    async fn join(&mut self, last: &LightBlock, next: &LightBlock) -> Result<ChainState, Failure> {
        let height = next.header.height;
        self.mailbox.start_over();
        let peers: Vec<_> = self.mailbox.peers.keys().copied().collect();
        for peer in peers {
            let request = Sum::ParamsRequest(ParamsRequest {
                height: height.unsigned_abs(),
            });
            self.mailbox
                .ask(peer, PARAMS_CHANNEL, Wanted::Params(height), request);
        }
        let deadline = Instant::now() + 2 * self.settings.answer_time;
        let mut states: Vec<(ChainState, usize)> = Vec::new();
        while !self.mailbox.is_idle() {
            let Some(answer) = self.mailbox.next(deadline).await? else {
                break;
            };
            let Some(Sum::ParamsResponse(response)) = answer.body else {
                continue;
            };
            let Some(params) = response.consensus_params else {
                continue;
            };
            match self.state_with(last, next, &params) {
                Ok(state) => match states.iter_mut().find(|(known, _)| *known == state) {
                    Some((_, count)) => *count += 1,
                    None => states.push((state, 1)),
                },
                Err(reason) => self.mailbox.condemn(answer.peer, &reason),
            }
        }
        let total: usize = states.iter().map(|(_, count)| count).sum();
        states
            .into_iter()
            .find(|(_, count)| 2 * count > total)
            .map(|(state, _)| state)
            .ok_or_else(|| Failure::Later("no peers agree on the parameters".to_string()))
    }

    fn state_with(
        &self,
        last: &LightBlock,
        next: &LightBlock,
        params: &pb::ConsensusParams,
    ) -> Result<ChainState, String> {
        let params = ConsensusParams::from_proto(params).map_err(|error| error.to_string())?;
        // Once headers commit to it, nobody can change it.
        let is_committed = params.commits_to_all();
        if !is_committed && params.voting_power_threshold != self.threshold {
            return Err("it changed the voting threshold".to_string());
        }
        let threshold = params.voting_power_threshold.unwrap_or_default();
        let mut state = last
            .state(next, params, self.genesis.chain.initial_height)
            .map_err(|error| error.to_string())?;
        if is_committed {
            state.validators.voting_power_threshold = threshold;
        }
        Ok(state)
    }

    async fn header(&mut self, height: i64) -> Result<LightBlock, Failure> {
        let mut found = self.headers(vec![height]).await?;
        found
            .remove(&height)
            .ok_or_else(|| Failure::Later(format!("no peer has the header of height {height}")))
    }

    /// Fetches headers from one peer or another. Those that nobody has are left out.
    async fn headers(&mut self, heights: Vec<i64>) -> Result<BTreeMap<i64, LightBlock>, Failure> {
        self.mailbox.start_over();
        let mut found = BTreeMap::new();
        let mut wanted = VecDeque::from(heights);
        // Each peer is asked once for a height.
        let mut asked: BTreeMap<i64, BTreeSet<u64>> = BTreeMap::new();
        loop {
            while let Some(height) = wanted.pop_front() {
                let before = asked.entry(height).or_default();
                let mailbox = &self.mailbox;
                let peers = mailbox.peers.keys().copied();
                let left: Vec<_> = peers.filter(|peer| !before.contains(peer)).collect();
                if left.is_empty() && !mailbox.peers.is_empty() {
                    continue;
                }
                let free = |peer: &u64| mailbox.count(*peer) < HEADERS_PER_PEER;
                let free: Vec<_> = left.into_iter().filter(free).collect();
                let Some(peer) = self.mailbox.pick(&free) else {
                    wanted.push_front(height);
                    break;
                };
                let request = Sum::LightBlockRequest(LightBlockRequest {
                    height: height.unsigned_abs(),
                });
                let wants = Wanted::Header(height);
                if self.mailbox.ask(peer, LIGHT_BLOCK_CHANNEL, wants, request) {
                    before.insert(peer);
                } else {
                    wanted.push_front(height);
                    self.mailbox.give_way().await?;
                }
            }
            let is_idle = self.mailbox.is_idle();
            if is_idle && wanted.is_empty() {
                return Ok(found);
            }
            let deadline = Instant::now() + self.settings.answer_time;
            let Some(answer) = self.mailbox.next(deadline).await? else {
                if is_idle && self.mailbox.peers.is_empty() {
                    // Nobody came to be asked.
                    return Ok(found);
                }
                continue;
            };
            let Wanted::Header(height) = answer.wanted else {
                continue;
            };
            let Some(Sum::LightBlockResponse(LightBlockResponse {
                light_block: Some(light),
            })) = answer.body
            else {
                wanted.push_back(height);
                continue;
            };
            match self.verify(height, light) {
                Ok(header) => {
                    found.insert(height, header);
                }
                Err(Doubt::Unknown(reason)) => {
                    warn!(height, %reason, "a header cannot be checked");
                    wanted.push_back(height);
                }
                Err(Doubt::Bad(reason)) => {
                    warn!(height, %reason, "a peer gave a bad header");
                    self.mailbox.condemn(answer.peer, &reason);
                    wanted.push_back(height);
                }
            }
        }
    }

    fn verify(&mut self, height: i64, light: pb::LightBlock) -> Result<LightBlock, Doubt> {
        let quorum_hash = LightBlock::quorum_hash(&light)
            .ok_or_else(|| Doubt::Bad("it names no quorum".to_string()))?;
        let quorum = match &self.quorum {
            Some(known) if known.quorum_hash == quorum_hash => known,
            _ => {
                let quorums = &self.settings.quorums;
                let found = quorums
                    .quorum(self.genesis.quorum_type, &quorum_hash)
                    .map_err(Doubt::Unknown)?;
                let unknown = || Doubt::Unknown("Dash Core does not know its quorum".to_string());
                self.quorum.insert(found.ok_or_else(unknown)?)
            }
        };
        let chain_id = &self.genesis.chain.chain_id;
        LightBlock::verify(self.bls, chain_id, height, light, quorum, self.threshold)
            .map_err(|error| Doubt::Bad(error.to_string()))
    }

    async fn restore_one(
        &mut self,
        app: &mut dyn Application,
        offer: &Offer,
    ) -> Result<(), Failure> {
        let first = self.genesis.chain.initial_height;
        let height = i64::try_from(offer.height)
            .ok()
            .filter(|height| (first..i64::MAX).contains(height))
            .ok_or_else(|| Failure::Snapshot("the chain has no such height".to_string()))?;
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
            .map_err(app_failed)?;
        let refused = || "the application does not want it".to_string();
        match response.result() {
            OfferResult::Accept => {}
            OfferResult::Reject => return Err(Failure::Snapshot(refused())),
            OfferResult::RejectFormat => return Err(Failure::Version(refused())),
            OfferResult::RejectSender => return Err(Failure::Senders(refused())),
            OfferResult::Abort | OfferResult::Unknown => {
                return Err(halt("the application gives up on snapshots").into())
            }
        }
        let mut attempts = 1;
        while !self.apply_chunks(app, offer).await? {
            attempts += 1;
            if attempts > MAX_ATTEMPTS {
                let reason = "the application starts over again and again".to_string();
                return Err(Failure::Snapshot(reason));
            }
        }

        let info = app.info().map_err(app_failed)?;
        if info.height != height || info.app_hash != state.last_app_hash {
            return Err(halt("the snapshot leads to another state than the chain").into());
        }
        Ok(self.begin(app, state, &last).await?)
    }

    /// Fetches and applies the chunks of a snapshot. Gives `false` when the application wants to
    /// start over.
    async fn apply_chunks(
        &mut self,
        app: &mut dyn Application,
        offer: &Offer,
    ) -> Result<bool, Failure> {
        let mut wanted = VecDeque::from([offer.hash.clone()]);
        let mut attempts: BTreeMap<Vec<u8>, usize> = BTreeMap::new();
        self.mailbox.start_over();
        loop {
            while self.mailbox.asked.len() < self.settings.fetchers.max(1) {
                let Some(id) = wanted.pop_front() else { break };
                let wants = Wanted::Chunk(id.clone());
                if self.mailbox.asked.iter().any(|asked| asked.wanted == wants) {
                    continue;
                }
                let count = attempts.entry(id.clone()).or_default();
                *count += 1;
                let peers = self.mailbox.offers.get(offer).into_iter().flatten();
                let peers: Vec<_> = peers.copied().collect();
                let peer = self.mailbox.pick(&peers);
                let Some(peer) = peer.filter(|_| *count <= MAX_ATTEMPTS) else {
                    return Err(Failure::Snapshot("nobody has a chunk of it".to_string()));
                };
                let request = Sum::ChunkRequest(ChunkRequest {
                    height: offer.height,
                    version: offer.version,
                    chunk_id: id.clone(),
                });
                if !self.mailbox.ask(peer, CHUNK_CHANNEL, wants, request) {
                    // The peer takes no more for now.
                    wanted.push_back(id);
                    self.mailbox.give_way().await?;
                }
            }
            if self.mailbox.is_idle() {
                return Err(Failure::Snapshot(
                    "the application is not done after the last chunk".to_string(),
                ));
            }
            let deadline = Instant::now() + self.settings.answer_time;
            let Some(answer) = self.mailbox.next(deadline).await? else {
                continue;
            };
            let Wanted::Chunk(id) = answer.wanted else {
                continue;
            };
            let Some(Sum::ChunkResponse(chunk)) = answer.body else {
                wanted.push_back(id);
                continue;
            };
            let is_it = chunk.height == offer.height
                && chunk.version == offer.version
                && chunk.chunk_id == id;
            if chunk.missing || !is_it {
                // It is gone there, and maybe everywhere.
                if let Some(peers) = self.mailbox.offers.get_mut(offer) {
                    peers.remove(&answer.peer);
                }
                wanted.push_back(id);
                continue;
            }
            let name = self.mailbox.peers.get(&answer.peer).map(Peer::id);
            let response = app
                .apply_snapshot_chunk(RequestApplySnapshotChunk {
                    chunk_id: id.clone(),
                    chunk: chunk.chunk,
                    sender: name.map(|id| id.to_string()).unwrap_or_default(),
                })
                .map_err(app_failed)?;
            wanted.extend(response.refetch_chunks.iter().cloned());
            self.reject(&response.reject_senders);
            match response.result() {
                ChunkResult::Accept => {
                    attempts.remove(&id);
                    wanted.extend(response.next_chunks);
                }
                ChunkResult::CompleteSnapshot => return Ok(true),
                ChunkResult::Retry => wanted.push_back(id),
                ChunkResult::RetrySnapshot => return Ok(false),
                ChunkResult::RejectSnapshot => {
                    return Err(Failure::Snapshot(
                        "the application finds fault with it".to_string(),
                    ))
                }
                ChunkResult::Abort | ChunkResult::Unknown => {
                    return Err(halt("the application gives up on snapshots").into())
                }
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
    async fn begin(
        &mut self,
        app: &mut dyn Application,
        mut state: ChainState,
        last: &LightBlock,
    ) -> Result<(), NodeError> {
        if let Some(mut update) = app.validators().map_err(app_failed)? {
            update
                .validator_updates
                .retain(|validator| validator.power > 0);
            let quorum_type = self.genesis.quorum_type;
            let validators =
                ValidatorSet::from_update(self.bls, &update, quorum_type, &state.params);
            let validators = validators.map_err(halt)?;
            if validators.hash() != state.validators.hash() {
                return Err(halt(
                    "the application has other validators than the chain at its height",
                ));
            }
            state.validators = validators;
        }
        self.store.save_light_block(last).map_err(halt)?;
        let max_age = state.params.evidence_max_age.saturating_neg();
        let missing = MissingHeaders {
            oldest: state.last_height,
            from: state.last_height - state.params.evidence_max_age_blocks,
            since: Some(Time::from(state.last_block_time).plus(max_age).into()),
        };
        // The state goes last. Without it the node starts over.
        self.store
            .begin_at(&state, &last.commit, &missing)
            .map_err(halt)?;
        info!(height = state.last_height, "starting from here");
        Ok(())
    }

    /// Fetches the headers that evidence may refer to, from the newest to the oldest. It goes on
    /// where an earlier start stopped. It tells when nobody seems to have the next one, and goes
    /// on asking, but not as often.
    pub(crate) async fn fetch_older(&mut self, give_up: impl Fn()) -> Result<(), NodeError> {
        let Some(mut missing) = self.store.missing_headers().map_err(halt)? else {
            return Ok(());
        };
        let mut failures = 0;
        loop {
            let oldest = missing.oldest;
            match self.fetch_some_older(&mut missing).await? {
                Fetched::All => break,
                Fetched::Some => failures = 0,
                Fetched::Nothing(height) => {
                    failures += 1;
                    if failures == MAX_ATTEMPTS {
                        warn!(
                            height,
                            "no peer has this header, so this node may refuse evidence that \
                             others take"
                        );
                        give_up();
                    }
                    let pause = match failures < MAX_ATTEMPTS {
                        true => PAUSE,
                        false => LONG_PAUSE,
                    };
                    self.mailbox.listen(Instant::now() + pause).await?;
                }
            }
            if missing.oldest != oldest {
                info!(
                    oldest = missing.oldest,
                    until = missing.from,
                    "fetched headers that evidence may refer to"
                );
                self.store
                    .note_missing_headers(Some(&missing))
                    .map_err(halt)?;
            }
        }
        self.store.note_missing_headers(None).map_err(halt)
    }

    async fn fetch_some_older(
        &mut self,
        missing: &mut MissingHeaders,
    ) -> Result<Fetched, NodeError> {
        let known = self.store.meta(missing.oldest).map_err(halt)?;
        let mut before = known
            .and_then(|meta| meta.header)
            .ok_or_else(|| halt("the oldest header is gone"))?;
        let initial_height = self.genesis.chain.initial_height;
        let since = Time::from(missing.since.unwrap_or_default());
        let to = missing.oldest - 1;
        if to < initial_height {
            return Ok(Fetched::All);
        }
        let from = to.saturating_sub(HEADERS_AT_A_TIME - 1).max(initial_height);
        let mut headers = match self.headers((from..=to).rev().collect()).await {
            Ok(headers) => headers,
            Err(Failure::Stop(error)) => return Err(error),
            Err(_) => BTreeMap::new(),
        };
        for height in (from..=to).rev() {
            let expected = BlockId::from_proto(before.last_block_id.as_ref()).map_err(halt)?;
            let header = headers.remove(&height);
            let Some(header) = header.filter(|header| header.id == expected) else {
                return Ok(match height == to {
                    true => Fetched::Nothing(height),
                    false => Fetched::Some,
                });
            };
            self.store.save_light_block(&header).map_err(halt)?;
            missing.oldest = height;
            before = header.header;
            // Evidence expires when it is too old by its height and by its time.
            let is_old = before.time.is_some_and(|time| Time::from(time) < since);
            if height < missing.from && is_old {
                return Ok(Fetched::All);
            }
        }
        Ok(Fetched::Some)
    }
}

/// What came of asking for older headers.
enum Fetched {
    /// No more of them are needed.
    All,
    Some,
    /// Nobody had the first one, of this height.
    Nothing(i64),
}
