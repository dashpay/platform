//! Fetches decided blocks from peers, and gives peers the ones they ask for.
//!
//! [`BlockSync`] only decides. Peers' messages and a tick now and then go in, and what it sends
//! goes through a [`SyncWire`]. Whoever applies the blocks takes them with
//! [`BlockSync::next_block`] and reports back.

use std::collections::{BTreeMap, VecDeque};
use std::io;

use platform_consensus::proto::blocksync::{
    BlockRequest, BlockResponse, NoBlockResponse, StatusRequest, StatusResponse,
};
use platform_consensus::proto::p2p::envelope::Sum;
use prost::Message;

use crate::store::Store;

/// The channel of blocks to catch up with.
pub const BLOCK_CHANNEL: u8 = 0x40;

/// How many blocks to fetch ahead of the one to apply, and the bytes of them to hold.
const AHEAD: i64 = 64;
const MAX_HELD: usize = 256 << 20;
/// How many requests one peer answers at a time. Tenderdash drops more than that.
const MAX_REQUESTS: usize = 20;
const MAX_FAILURES: u32 = 5;
/// How many of a peer's requests wait for room in its queue.
const MAX_WAITING: usize = 100;
const HIGHEST: i64 = 1 << 60;

// Times are in milliseconds.
const ANSWER_TIME: i64 = 10_000;
const STATUS_INTERVAL: i64 = 10_000;
/// How long to wait for someone to have the next block.
const PATIENCE: i64 = 60_000;

/// The way to the peers of the block channel.
pub trait SyncWire {
    /// Asks a peer. Gives `false` when too many messages wait.
    fn ask(&mut self, peer: u64, request_id: &str, message: Sum) -> bool;
    /// Answers a peer's request.
    fn answer(&mut self, peer: u64, request_id: &str, message: Sum);
    /// Whether an answer would be sent.
    fn has_room(&self, peer: u64) -> bool;
    /// Tells of a peer that misbehaves.
    fn condemn(&mut self, peer: u64, reason: &str);
}

#[derive(Debug, Default)]
struct SyncPeer {
    /// The first and last block the peer says it has.
    range: Option<(i64, i64)>,
    requests: usize,
    failures: u32,
    /// The blocks it said it does not have after all.
    lacks: Vec<i64>,
    /// The blocks it asked for, by the IDs of the requests.
    waiting: VecDeque<(String, i64)>,
}

#[derive(Debug)]
struct Request {
    peer: u64,
    height: i64,
    until: i64,
}

/// A decided block from a peer. Nothing in it is checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedBlock {
    /// The height that was asked for.
    pub height: i64,
    /// The connection it came from.
    pub peer: u64,
    /// The encoded block.
    pub block: Vec<u8>,
    /// The encoded commit for it.
    pub commit: Vec<u8>,
}

/// How far a node got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncState {
    /// There are blocks to fetch, or it is not known yet whether there are.
    Behind,
    /// No peer has more blocks.
    CaughtUp,
    /// Nobody gives the next block.
    Stalled,
}

/// Fetches and serves blocks.
pub struct BlockSync {
    store: Store,
    /// The next block to apply, while this node fetches blocks.
    next: Option<i64>,
    peers: BTreeMap<u64, SyncPeer>,
    /// The requests by their IDs.
    requests: BTreeMap<String, Request>,
    fetched: BTreeMap<i64, FetchedBlock>,
    /// The size of the largest block so far.
    largest: usize,
    /// The block that is being applied.
    applying: Option<FetchedBlock>,
    /// The peers whose blocks were refused, with the reasons.
    refused: Vec<(u64, String)>,
    count: u64,
    next_status: i64,
    /// When the last block was applied, or fetching began.
    advanced: i64,
}

impl BlockSync {
    /// Serves the blocks of a store. With `next`, it also fetches the blocks from there on.
    pub fn new(store: Store, next: Option<i64>, now: i64) -> Self {
        Self {
            store,
            next,
            peers: BTreeMap::new(),
            requests: BTreeMap::new(),
            fetched: BTreeMap::new(),
            largest: 0,
            applying: None,
            refused: Vec::new(),
            count: 0,
            next_status: now,
            advanced: now,
        }
    }

    fn status(&self) -> io::Result<Sum> {
        let (base, height) = self.store.range()?.unwrap_or((0, 0));
        Ok(Sum::StatusResponse(StatusResponse { height, base }))
    }

    /// A peer connected.
    pub fn peer_up(&mut self, peer: u64, wire: &mut dyn SyncWire) -> io::Result<()> {
        self.peers.insert(peer, SyncPeer::default());
        // Tenderdash sends its status without being asked, too.
        wire.answer(peer, "", self.status()?);
        if self.next.is_some() {
            self.count += 1;
            let id = format!("{:016x}", self.count);
            wire.ask(peer, &id, Sum::StatusRequest(StatusRequest {}));
        }
        Ok(())
    }

    /// A peer is gone. Its requests go to others.
    pub fn peer_down(&mut self, peer: u64) {
        self.peers.remove(&peer);
        self.requests.retain(|_, request| request.peer != peer);
    }

    /// Handles a peer's message.
    pub fn receive(
        &mut self,
        peer: u64,
        request_id: Option<&str>,
        response_id: Option<&str>,
        message: Sum,
        wire: &mut dyn SyncWire,
    ) -> io::Result<()> {
        match message {
            Sum::StatusRequest(_) => {
                wire.answer(peer, request_id.unwrap_or_default(), self.status()?);
            }
            Sum::BlockRequest(BlockRequest { height }) => {
                let Some(state) = self.peers.get_mut(&peer) else {
                    return Ok(());
                };
                // A peer that asks for more asks again later.
                if state.waiting.len() < MAX_WAITING {
                    let id = request_id.unwrap_or_default().to_string();
                    state.waiting.push_back((id, height));
                }
                self.serve(peer, wire)?;
            }
            Sum::StatusResponse(StatusResponse { height, base }) => {
                let is_fit = base >= 0 && (base..=HIGHEST).contains(&height);
                if let Some(state) = self.peers.get_mut(&peer).filter(|_| is_fit) {
                    state.range = Some((base, height));
                    state.lacks.clear();
                }
            }
            Sum::BlockResponse(response) => self.take_block(peer, response_id, response, wire),
            Sum::NoBlockResponse(_) => {
                if let Some(height) = self.close(peer, response_id) {
                    if let Some(state) = self.peers.get_mut(&peer) {
                        state.lacks.push(height);
                    }
                }
            }
            _ => wire.condemn(peer, "a message of another channel"),
        }
        Ok(())
    }

    /// Sends a peer the blocks it waits for, while there is room for them.
    fn serve(&mut self, peer: u64, wire: &mut dyn SyncWire) -> io::Result<()> {
        while wire.has_room(peer) {
            let state = self.peers.get_mut(&peer);
            let Some((id, height)) = state.and_then(|state| state.waiting.pop_front()) else {
                break;
            };
            wire.answer(peer, &id, self.block_response(height)?);
        }
        Ok(())
    }

    fn block_response(&self, height: i64) -> io::Result<Sum> {
        let missing = Sum::NoBlockResponse(NoBlockResponse { height });
        let Some((_, parts)) = self.store.block(height)? else {
            return Ok(missing);
        };
        let commit = self.store.seen_commit(height)?;
        let (Some(block), Some(commit)) = (parts.bytes(), commit) else {
            return Ok(missing);
        };
        Ok(Sum::BlockResponse(BlockResponse {
            block,
            commit: Some(commit.to_proto()),
        }))
    }

    /// Ends the request that a peer answers. Gives its height.
    fn close(&mut self, peer: u64, response_id: Option<&str>) -> Option<i64> {
        let id = response_id?;
        self.requests
            .get(id)
            .filter(|request| request.peer == peer)?;
        let request = self.requests.remove(id)?;
        if let Some(state) = self.peers.get_mut(&peer) {
            state.requests = state.requests.saturating_sub(1);
        }
        Some(request.height)
    }

    fn take_block(
        &mut self,
        peer: u64,
        response_id: Option<&str>,
        response: BlockResponse,
        wire: &mut dyn SyncWire,
    ) {
        // An answer that comes too late is of no use, and no crime.
        let Some(height) = self.close(peer, response_id) else {
            return;
        };
        let Some(commit) = response.commit else {
            wire.condemn(peer, "a block without its commit");
            return;
        };
        if let Some(state) = self.peers.get_mut(&peer) {
            state.failures = 0;
        }
        // The next block is worth any space. Another one that does not fit is fetched again.
        let fits = self.held() + response.block.len() <= MAX_HELD;
        let is_wanted = |next| height == next || (height > next && fits);
        if self.next.is_some_and(is_wanted) {
            self.largest = self.largest.max(response.block.len());
            self.fetched.entry(height).or_insert(FetchedBlock {
                height,
                peer,
                block: response.block,
                commit: commit.encode_to_vec(),
            });
        }
    }

    /// The bytes of the blocks that wait to be applied.
    fn held(&self) -> usize {
        self.fetched.values().map(|block| block.block.len()).sum()
    }

    /// Sends what peers wait for, asks for more blocks and gives up on answers that take too long.
    pub fn tick(&mut self, now: i64, wire: &mut dyn SyncWire) -> io::Result<()> {
        let waiting = self
            .peers
            .iter()
            .filter(|(_, peer)| !peer.waiting.is_empty());
        let waiting: Vec<u64> = waiting.map(|(peer, _)| *peer).collect();
        for peer in waiting {
            self.serve(peer, wire)?;
        }
        for (peer, reason) in std::mem::take(&mut self.refused) {
            wire.condemn(peer, &reason);
        }
        if now >= self.next_status {
            self.next_status = now + STATUS_INTERVAL;
            for peer in self.peers.keys() {
                self.count += 1;
                let id = format!("{:016x}", self.count);
                wire.ask(*peer, &id, Sum::StatusRequest(StatusRequest {}));
            }
        }
        let Some(next) = self.next else {
            return Ok(());
        };
        let late: Vec<_> = self
            .requests
            .iter()
            .filter(|(_, request)| request.until <= now)
            .map(|(id, request)| (id.clone(), request.peer))
            .collect();
        for (id, peer) in late {
            self.close(peer, Some(&id));
            if let Some(state) = self.peers.get_mut(&peer) {
                state.failures += 1;
                if state.failures >= MAX_FAILURES {
                    wire.condemn(peer, "it does not answer requests for blocks");
                    state.range = None;
                }
            }
        }
        // The blocks that were asked for may be as large as any so far.
        let mut held = self.held() + self.requests.len() * self.largest;
        for height in next..next + AHEAD {
            if held > MAX_HELD && height > next {
                break;
            }
            let is_applying = self
                .applying
                .as_ref()
                .is_some_and(|block| block.height == height);
            let is_known = is_applying
                || self.fetched.contains_key(&height)
                || self
                    .requests
                    .values()
                    .any(|request| request.height == height);
            if is_known {
                continue;
            }
            if !self.request(height, now, wire) {
                break;
            }
            held += self.largest;
        }
        Ok(())
    }

    /// Asks the least busy peer that has a block. Gives `false` when there is none.
    fn request(&mut self, height: i64, now: i64, wire: &mut dyn SyncWire) -> bool {
        let peer = self
            .peers
            .iter()
            .filter(|(_, state)| {
                let has_it = state
                    .range
                    .is_some_and(|(first, last)| (first..=last).contains(&height));
                has_it && state.requests < MAX_REQUESTS && !state.lacks.contains(&height)
            })
            .min_by_key(|(_, state)| (state.failures, state.requests))
            .map(|(peer, _)| *peer);
        let Some(peer) = peer else { return false };
        self.count += 1;
        let id = format!("{:016x}", self.count);
        if !wire.ask(peer, &id, Sum::BlockRequest(BlockRequest { height })) {
            return false;
        }
        if let Some(state) = self.peers.get_mut(&peer) {
            state.requests += 1;
        }
        let until = now + ANSWER_TIME;
        self.requests.insert(
            id,
            Request {
                peer,
                height,
                until,
            },
        );
        true
    }

    /// The next block to apply, once it is here.
    pub fn next_block(&mut self) -> Option<FetchedBlock> {
        if self.applying.is_some() {
            return None;
        }
        let block = self.fetched.remove(&self.next?)?;
        self.applying = Some(block.clone());
        Some(block)
    }

    /// The block was applied.
    pub fn applied(&mut self, now: i64) {
        if let Some(block) = self.applying.take() {
            self.next = Some(block.height + 1);
            self.advanced = now;
        }
    }

    /// The block was no good. Another peer has to give it, and the next tick condemns this one.
    pub fn refused(&mut self, reason: &str) {
        if let Some(block) = self.applying.take() {
            self.refused.push((block.peer, reason.to_string()));
            if let Some(state) = self.peers.get_mut(&block.peer) {
                state.range = None;
            }
        }
    }

    /// The highest block a peer has.
    pub fn highest(&self) -> Option<i64> {
        let ranges = self.peers.values().filter_map(|peer| peer.range);
        ranges.map(|(_, last)| last).max()
    }

    /// Whether to go on fetching.
    pub fn state(&self, now: i64) -> SyncState {
        let Some(next) = self.next else {
            return SyncState::CaughtUp;
        };
        if self.applying.is_none() && self.highest().is_some_and(|highest| highest < next) {
            return SyncState::CaughtUp;
        }
        if self.applying.is_none() && now - self.advanced > PATIENCE {
            return SyncState::Stalled;
        }
        SyncState::Behind
    }

    /// Fetches the blocks from a height on.
    pub fn begin(&mut self, next: i64, now: i64) {
        self.next = Some(next);
        self.advanced = now;
        self.next_status = now;
    }

    /// Stops fetching. Peers still get the blocks they ask for.
    pub fn stop(&mut self) {
        self.next = None;
        self.requests.clear();
        self.fetched.clear();
        self.applying = None;
    }
}
