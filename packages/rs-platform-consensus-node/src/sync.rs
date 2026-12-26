//! Fetches decided blocks from peers, and gives peers the ones they ask for.
//!
//! [`BlockSync`] only decides. Peers' messages and a tick now and then go in, and what it sends
//! goes through a [`SyncWire`]. Whoever applies the blocks takes them with
//! [`BlockSync::next_block`] and reports back.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;

use platform_consensus::proto::blocksync::{
    BlockRequest, BlockResponse, NoBlockResponse, NoWitnessResponse, StatusRequest, StatusResponse,
    WitnessRequest, WitnessResponse,
};
use platform_consensus::proto::p2p::envelope::Sum;
use platform_consensus::{Block, ConsensusParams, Time, MILLISECOND, SECOND};
use prost::Message;
use tracing::warn;

use crate::store::Store;

/// The channel of blocks to catch up with.
pub const BLOCK_CHANNEL: u8 = 0x40;

/// How many blocks to fetch ahead of the one to apply, and the bytes of them to hold.
const AHEAD: i64 = 64;
const MAX_HELD: usize = 256 << 20;
/// How many requests one peer answers at a time. Tenderdash drops more than that.
const MAX_REQUESTS: usize = 20;
/// How many of them are kept for a block that another peer does not give in time.
const RESERVE: usize = 1;
const MAX_FAILURES: u32 = 5;
/// More than the commit of the largest quorum takes with all the extensions it may have.
const MAX_COMMIT: usize = 1 << 20;
/// How many of a peer's requests wait for room in its queue.
const MAX_WAITING: usize = 100;
/// How many blocks that a peer lacks to remember, the last ones.
const MAX_LACKS: usize = 1000;
const HIGHEST: i64 = 1 << 60;

// Times are in milliseconds.
const ANSWER_TIME: i64 = 10_000;
const STATUS_INTERVAL: i64 = 10_000;
/// How long to wait for someone to have the next block.
const PATIENCE: i64 = 60_000;
/// How long to wait for the next block before another peer is asked for it too.
const IMPATIENCE: i64 = 2_000;
/// The same for a node that has to have a block before the next one is made.
const HURRY: i64 = 300;
/// How long to look for peers that have more, before the first ones that have not are believed.
const SETTLING: i64 = 10_000;
/// How long to wait for a block that somebody has, when there are few more after it.
const LONG_PATIENCE: i64 = 600_000;
const FEW_BLOCKS: i64 = 10;
/// A node whose last block is this young is at the tip of the chain, whatever its peers claim. It
/// takes part once that holds for a while in which it does not come closer.
const TIP_AGE: i64 = 300 * SECOND;
const TIP_GRACE: i64 = 2 * PATIENCE;
const TIP_GAIN: i64 = 30 * SECOND;
/// Only far back in the chain it matters how many blocks are missing.
const OLD_AGE: i64 = 86_400 * SECOND;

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
    /// Whether it gave a block that proved to be good.
    is_proven: bool,
    /// When it was asked for something last, as the number of that request.
    asked: u64,
    /// The blocks it said it does not have after all. What it claims later does not count.
    lacks: BTreeSet<i64>,
    /// The first height from which on it says it has all witnesses, or 0.
    witness_base: i64,
    /// What it asked for, by the IDs of the requests.
    waiting: VecDeque<(String, Wanted)>,
}

impl SyncPeer {
    fn has(&self, wanted: Wanted) -> bool {
        let has_block = |height| {
            self.range
                .is_some_and(|(first, last)| (first..=last).contains(&height))
        };
        match wanted {
            Wanted::Block(height) => has_block(height) && !self.lacks.contains(&height),
            Wanted::Witnesses(height) => {
                has_block(height) && self.witness_base > 0 && self.witness_base <= height
            }
        }
    }
}

/// What nodes ask each other for, by height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wanted {
    Block(i64),
    Witnesses(i64),
}

impl Wanted {
    fn height(self) -> i64 {
        match self {
            Self::Block(height) | Self::Witnesses(height) => height,
        }
    }
}

#[derive(Debug)]
struct Request {
    peer: u64,
    wanted: Wanted,
    since: i64,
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
    /// The encoded witnesses of the block, once they are here.
    pub witnesses: Option<Vec<u8>>,
}

/// A block that waits to be applied.
#[derive(Debug, Clone)]
struct Held {
    block: FetchedBlock,
    /// Whether the block says that it has witnesses.
    claims_witnesses: bool,
    /// Whether the block was found to be good, so that its witnesses are really needed.
    is_checked: bool,
    /// Whether a peer did not have the witnesses before the block was checked. A made-up block
    /// can claim witnesses that nobody has.
    is_refused: bool,
    /// Who sent the witnesses.
    witness_peer: Option<u64>,
}

impl Held {
    fn size(&self) -> usize {
        let witnesses = self.block.witnesses.as_ref().map_or(0, Vec::len);
        self.block.block.len() + self.block.commit.len() + witnesses
    }

    fn lacks_witnesses(&self) -> bool {
        self.claims_witnesses && self.block.witnesses.is_none()
    }

    /// Whether only its witnesses keep it from being applied.
    fn needs_witnesses(&self) -> bool {
        self.is_checked && self.lacks_witnesses()
    }
}

/// How far a node got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncState {
    /// There are blocks to fetch, or it is not known yet whether there are.
    Behind,
    /// No peer has more blocks.
    CaughtUp,
    /// The last block is young, although peers claim to have more.
    AtTip,
    /// Nobody gives the next block.
    Stalled,
}

/// The ID of the next request, after `count` of them.
fn next_id(count: &mut u64) -> String {
    *count += 1;
    format!("{count:016x}")
}

/// Fetches and serves blocks.
pub struct BlockSync {
    store: Store,
    /// The next block to apply, while this node fetches blocks.
    next: Option<i64>,
    peers: BTreeMap<u64, SyncPeer>,
    /// The requests by their IDs.
    requests: BTreeMap<String, Request>,
    fetched: BTreeMap<i64, Held>,
    /// The size of the largest block so far.
    largest: usize,
    /// The block that is being applied.
    applying: Option<Held>,
    /// The most bytes of witnesses that a block of this height may have, once there are any.
    max_witness_bytes: Option<usize>,
    /// The last height whose witnesses are not needed.
    trusted: i64,
    /// When to tell again that nobody has the witnesses of the next block.
    next_warning: i64,
    /// The peers whose blocks were refused, with the reasons.
    refused: Vec<(u64, String)>,
    count: u64,
    next_status: i64,
    /// When the last block was applied, or fetching began.
    advanced: i64,
    /// How long to wait for a block before another peer is asked for it too.
    impatience: i64,
    /// The time of the last block, and how far clocks may be apart.
    last_block: (Time, i64),
    last_block_height: i64,
    /// Since when this node is at the tip, and the last block's age then.
    at_tip: (i64, i128),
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
            max_witness_bytes: None,
            trusted: 0,
            next_warning: now,
            refused: Vec::new(),
            count: 0,
            next_status: now,
            advanced: now,
            impatience: IMPATIENCE,
            last_block: (Time(0), 0),
            last_block_height: 0,
            at_tip: (now, 0),
        }
    }

    /// Asks another peer soon, and not only for the next block.
    pub fn in_a_hurry(self) -> Self {
        Self {
            impatience: HURRY,
            ..self
        }
    }

    fn status(&self) -> io::Result<Sum> {
        let (base, height) = self.store.range()?.unwrap_or((0, 0));
        // Older versions do not know the field.
        let params = self.store.params(height)?;
        let has_witnesses = params.is_some_and(|params| params.commits_to_all());
        let witness_base = match has_witnesses {
            true => self.store.witness_bases()?.map_or(0, |bases| bases.held),
            false => 0,
        };
        Ok(Sum::StatusResponse(StatusResponse {
            height,
            base,
            witness_base,
        }))
    }

    /// Does not ask for the witnesses of the blocks up to a height, and stays until it is there.
    pub fn trust(&mut self, height: i64) {
        self.trusted = height;
    }

    /// A peer connected.
    pub fn peer_up(&mut self, peer: u64, wire: &mut dyn SyncWire) -> io::Result<()> {
        self.peers.insert(peer, SyncPeer::default());
        // Tenderdash sends its status without being asked, too.
        wire.answer(peer, "", self.status()?);
        if self.next.is_some() {
            let id = next_id(&mut self.count);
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
                self.queue(peer, request_id, Wanted::Block(height), wire)?;
            }
            Sum::WitnessRequest(WitnessRequest { height }) => {
                self.queue(peer, request_id, Wanted::Witnesses(height), wire)?;
            }
            Sum::StatusResponse(StatusResponse {
                height,
                base,
                witness_base,
            }) => {
                let is_fit = base >= 0 && (base..=HIGHEST).contains(&height);
                if let Some(state) = self.peers.get_mut(&peer).filter(|_| is_fit) {
                    state.range = Some((base, height));
                    state.witness_base = witness_base;
                }
            }
            Sum::BlockResponse(response) => self.take_block(peer, response_id, response, wire),
            Sum::NoBlockResponse(_) => {
                if let Some(Wanted::Block(height)) = self.close(peer, response_id) {
                    if let Some(state) = self.peers.get_mut(&peer) {
                        state.failures += 1;
                        state.lacks.insert(height);
                        while state.lacks.len() > MAX_LACKS {
                            state.lacks.pop_first();
                        }
                    }
                }
            }
            Sum::WitnessResponse(WitnessResponse { witness, .. }) => {
                self.take_witnesses(peer, response_id, witness, wire);
            }
            Sum::NoWitnessResponse(_) => self.lose_witnesses(peer, response_id),
            _ => wire.condemn(peer, "a message of another channel"),
        }
        Ok(())
    }

    /// Remembers what a peer asks for. One that asks for more asks again later.
    fn queue(
        &mut self,
        peer: u64,
        request_id: Option<&str>,
        wanted: Wanted,
        wire: &mut dyn SyncWire,
    ) -> io::Result<()> {
        let Some(state) = self.peers.get_mut(&peer) else {
            return Ok(());
        };
        if state.waiting.len() < MAX_WAITING {
            let id = request_id.unwrap_or_default().to_string();
            state.waiting.push_back((id, wanted));
        }
        self.serve(peer, wire)
    }

    /// Sends a peer what it waits for, while there is room for it.
    fn serve(&mut self, peer: u64, wire: &mut dyn SyncWire) -> io::Result<()> {
        while wire.has_room(peer) {
            let state = self.peers.get_mut(&peer);
            let Some((id, wanted)) = state.and_then(|state| state.waiting.pop_front()) else {
                break;
            };
            // A block that cannot be read is no reason to stop for whoever wants it.
            let (height, read) = match wanted {
                Wanted::Block(height) => (height, self.block_response(height)),
                Wanted::Witnesses(height) => (height, self.witness_response(height)),
            };
            let answer = read.unwrap_or_else(|error| {
                warn!(height, %error, "cannot read what a peer asks for");
                match wanted {
                    Wanted::Block(_) => Sum::NoBlockResponse(NoBlockResponse { height }),
                    Wanted::Witnesses(_) => Sum::NoWitnessResponse(NoWitnessResponse { height }),
                }
            });
            wire.answer(peer, &id, answer);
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

    fn witness_response(&self, height: i64) -> io::Result<Sum> {
        let parts = self.store.witness_parts(height)?;
        Ok(match parts.and_then(|parts| parts.bytes()) {
            Some(witness) => Sum::WitnessResponse(WitnessResponse { height, witness }),
            None => Sum::NoWitnessResponse(NoWitnessResponse { height }),
        })
    }

    /// Ends the request that a peer answers. Gives what it was for.
    fn close(&mut self, peer: u64, response_id: Option<&str>) -> Option<Wanted> {
        let id = response_id?;
        self.requests
            .get(id)
            .filter(|request| request.peer == peer)?;
        let request = self.requests.remove(id)?;
        if let Some(state) = self.peers.get_mut(&peer) {
            state.requests = state.requests.saturating_sub(1);
        }
        Some(request.wanted)
    }

    fn take_witnesses(
        &mut self,
        peer: u64,
        response_id: Option<&str>,
        witnesses: Vec<u8>,
        wire: &mut dyn SyncWire,
    ) {
        let Some(Wanted::Witnesses(height)) = self.close(peer, response_id) else {
            return;
        };
        if witnesses.is_empty() {
            wire.condemn(peer, "witnesses without content");
            return;
        }
        if let Some(state) = self.peers.get_mut(&peer) {
            state.failures = 0;
        }
        let limit = self.max_witness_bytes;
        let Some(held) = self.fetched.get_mut(&height) else {
            return;
        };
        if held.block.witnesses.is_some() {
            return;
        }
        // Their size counted before they came, unless the block needed them anyway.
        if !held.is_checked && limit.is_some_and(|limit| witnesses.len() > limit) {
            held.is_refused = true;
            return;
        }
        held.block.witnesses = Some(witnesses);
        held.witness_peer = Some(peer);
    }

    /// A peer does not have the witnesses it was asked for.
    fn lose_witnesses(&mut self, peer: u64, response_id: Option<&str>) {
        let Some(Wanted::Witnesses(height)) = self.close(peer, response_id) else {
            return;
        };
        match self.fetched.get_mut(&height) {
            Some(held) if !held.is_checked => held.is_refused = true,
            _ => {
                if let Some(state) = self.peers.get_mut(&peer) {
                    state.witness_base = state.witness_base.max(height + 1);
                }
            }
        }
    }

    fn take_block(
        &mut self,
        peer: u64,
        response_id: Option<&str>,
        response: BlockResponse,
        wire: &mut dyn SyncWire,
    ) {
        // An answer that comes too late is of no use, and no crime.
        let Some(Wanted::Block(height)) = self.close(peer, response_id) else {
            return;
        };
        let Some(commit) = response.commit else {
            wire.condemn(peer, "a block without its commit");
            return;
        };
        if commit.encoded_len() > MAX_COMMIT {
            wire.condemn(peer, "a commit that is far too large");
            return;
        }
        if let Some(state) = self.peers.get_mut(&peer) {
            state.failures = 0;
        }
        // The next block is worth any space. Another one that does not fit is fetched again.
        let fits = self.held() + response.block.len() <= MAX_HELD;
        let is_wanted = |next| height == next || (height > next && fits);
        if self.next.is_some_and(is_wanted) {
            self.largest = self.largest.max(response.block.len());
            self.fetched.entry(height).or_insert_with(|| Held {
                claims_witnesses: Block::claimed_witnesses(&response.block).is_some(),
                block: FetchedBlock {
                    height,
                    peer,
                    block: response.block,
                    commit: commit.encode_to_vec(),
                    witnesses: None,
                },
                is_checked: false,
                is_refused: false,
                witness_peer: None,
            });
        }
    }

    /// The bytes of the blocks that wait to be applied.
    fn held(&self) -> usize {
        self.fetched.values().map(Held::size).sum()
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
                let id = next_id(&mut self.count);
                wire.ask(*peer, &id, Sum::StatusRequest(StatusRequest {}));
            }
        }
        let Some(next) = self.next else {
            return Ok(());
        };
        let late: Vec<_> = self
            .requests
            .iter()
            .filter(|(_, request)| request.since + ANSWER_TIME <= now)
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
        let witnesses = self.max_witness_bytes.unwrap_or(0);
        let mut held = self.held() + self.requests.len() * self.largest.max(witnesses);
        for height in next..next + AHEAD {
            if held > MAX_HELD && height > next {
                break;
            }
            let is_applying = self
                .applying
                .as_ref()
                .is_some_and(|held| held.block.height == height);
            let wanted = Wanted::Block(height);
            let is_urgent = height == next || self.impatience < IMPATIENCE;
            let is_late = is_urgent && self.is_late(wanted, now);
            let is_requested = self.is_requested(wanted) && !is_late;
            if is_applying || self.fetched.contains_key(&height) || is_requested {
                continue;
            }
            let most = MAX_REQUESTS - if is_late { 0 } else { RESERVE };
            if !self.request(wanted, most, now, wire) && !is_late {
                break;
            }
            held += self.largest;
        }
        self.ask_for_witnesses(next, held, now, wire);
        Ok(())
    }

    /// Whether whoever was asked for something takes long to answer.
    fn is_late(&self, wanted: Wanted, now: i64) -> bool {
        let requests = self.requests.values();
        let times = requests.filter(|request| request.wanted == wanted);
        let last = times.map(|request| request.since).max();
        last.is_some_and(|since| since + self.impatience <= now)
    }

    fn is_requested(&self, wanted: Wanted) -> bool {
        self.requests
            .values()
            .any(|request| request.wanted == wanted)
    }

    /// Asks for the witnesses of the blocks that are here, as far as there is room for them. The
    /// next block may have them at any cost.
    fn ask_for_witnesses(&mut self, next: i64, mut held: usize, now: i64, wire: &mut dyn SyncWire) {
        let lacking: Vec<(i64, bool)> = self
            .fetched
            .iter()
            .filter(|(height, held)| {
                let is_expected = self.max_witness_bytes.is_some() && !held.is_refused;
                held.lacks_witnesses()
                    && **height > self.trusted
                    && (held.is_checked || is_expected)
            })
            .map(|(height, held)| (*height, held.is_checked))
            .collect();
        for (height, is_checked) in lacking {
            let wanted = Wanted::Witnesses(height);
            let is_late = self.impatience < IMPATIENCE && self.is_late(wanted, now);
            if self.is_requested(wanted) && !is_late {
                continue;
            }
            let size = self.max_witness_bytes.unwrap_or(0);
            if height > next && held + size > MAX_HELD {
                break;
            }
            if self.request(wanted, MAX_REQUESTS - RESERVE, now, wire) {
                held += size;
            } else if is_checked && now >= self.next_warning {
                self.next_warning = now + STATUS_INTERVAL;
                warn!(height, "no peer has the witnesses of the next block");
            }
        }
    }

    /// The height of the next block, when it is good and no peer has its witnesses.
    pub fn lacks_witnesses(&self) -> Option<i64> {
        let next = self.next?;
        let held = self.fetched.get(&next)?;
        let wanted = Wanted::Witnesses(next);
        let is_stuck = held.needs_witnesses()
            && !self.is_requested(wanted)
            && !self.peers.values().any(|peer| peer.has(wanted));
        is_stuck.then_some(next)
    }

    /// Asks the least busy peer that has something, first those that gave good blocks: whoever comes
    /// back under a new name gives none. Among equals it is the one that was not asked
    /// for longest. Gives `false` when there is none that is not asked already, or all of them
    /// have as many requests as they may.
    fn request(&mut self, wanted: Wanted, most: usize, now: i64, wire: &mut dyn SyncWire) -> bool {
        let peer = self
            .peers
            .iter()
            .filter(|(_, state)| state.has(wanted) && state.requests < most)
            .filter(|(peer, _)| {
                let mut requests = self.requests.values();
                !requests.any(|request| request.peer == **peer && request.wanted == wanted)
            })
            .min_by_key(|(_, state)| {
                let is_unknown = !state.is_proven;
                (state.failures, is_unknown, state.requests, state.asked)
            })
            .map(|(peer, _)| *peer);
        let Some(peer) = peer else { return false };
        let id = next_id(&mut self.count);
        let message = match wanted {
            Wanted::Block(height) => Sum::BlockRequest(BlockRequest { height }),
            Wanted::Witnesses(height) => Sum::WitnessRequest(WitnessRequest { height }),
        };
        if !wire.ask(peer, &id, message) {
            return false;
        }
        if let Some(state) = self.peers.get_mut(&peer) {
            state.requests += 1;
            state.asked = self.count;
        }
        self.requests.insert(
            id,
            Request {
                peer,
                wanted,
                since: now,
            },
        );
        true
    }

    /// The next block to apply, once it is here. One that turned out to need its witnesses comes
    /// again when they are here too.
    pub fn next_block(&mut self) -> Option<FetchedBlock> {
        let next = self.next?;
        if self.applying.is_some() {
            return None;
        }
        self.fetched
            .get(&next)
            .filter(|held| !held.needs_witnesses())?;
        let held = self.fetched.remove(&next)?;
        let block = held.block.clone();
        self.applying = Some(held);
        Some(block)
    }

    /// The encoded commits of the blocks after a height that are here, with the last of their
    /// heights.
    pub fn commits_after(&self, height: i64) -> (i64, Vec<Vec<u8>>) {
        let after = || self.fetched.range(height + 1..);
        let last = after().next_back().map_or(height, |(last, _)| *last);
        let commits = after().map(|(_, held)| held.block.commit.clone());
        (last, commits.collect())
    }

    /// The block was applied. It has this time, and these parameters hold for the next one.
    pub fn applied(&mut self, params: &ConsensusParams, time: Time, now: i64) {
        self.follow_params(params);
        self.last_block = (time, params.clock_precision());
        if let Some(held) = self.applying.take() {
            self.last_block_height = held.block.height;
            // One large block must not hold up fetching for good.
            self.largest = (self.largest - self.largest / 16).max(held.block.block.len());
            self.next = Some(held.block.height + 1);
            self.advanced = now;
            if let Some(state) = self.peers.get_mut(&held.block.peer) {
                state.is_proven = true;
            }
            // Another peer may have given it too in the meantime.
            self.fetched.remove(&held.block.height);
        }
    }

    fn follow_params(&mut self, params: &ConsensusParams) {
        self.max_witness_bytes = params
            .commits_to_all()
            .then(|| usize::try_from(params.max_witness_bytes).unwrap_or(0));
    }

    /// The block is good, and waits for its witnesses. With `are_wrong`, the ones that came were
    /// not its own, for which their sender is at fault.
    pub fn needs_witnesses(&mut self, are_wrong: bool) {
        let Some(mut held) = self.applying.take() else {
            return;
        };
        held.is_checked = true;
        held.claims_witnesses = true;
        held.block.witnesses = None;
        if let Some(peer) = held.witness_peer.take().filter(|_| are_wrong) {
            let reason = "the witnesses are another block's".to_string();
            self.refused.push((peer, reason));
            if let Some(state) = self.peers.get_mut(&peer) {
                state.witness_base = 0;
            }
        }
        self.fetched.insert(held.block.height, held);
    }

    /// The block cannot be judged yet, and comes again.
    pub fn postpone(&mut self) {
        if let Some(held) = self.applying.take() {
            self.fetched.insert(held.block.height, held);
        }
    }

    /// The block was no good. Other peers have to give it and all others from this one, which the
    /// next tick condemns.
    pub fn refused(&mut self, reason: &str) {
        if let Some(held) = self.applying.take() {
            let peer = held.block.peer;
            self.refused.push((peer, reason.to_string()));
            self.fetched.retain(|_, held| held.block.peer != peer);
            if let Some(state) = self.peers.get_mut(&peer) {
                state.range = None;
                state.is_proven = false;
            }
        }
    }

    /// The highest block that is probably decided. Only a node whose last block is old believes a
    /// peer that claims many more.
    pub fn decided(&self, time: Time) -> Option<i64> {
        let next = self.last_block_height.checked_add(1)?;
        let is_old = time.since(self.last_block.0) > TIP_AGE;
        let claims = self.peers.values().filter_map(|peer| peer.range);
        let claims = claims.map(|(_, last)| last);
        claims
            .filter(|last| is_old || *last <= next + FEW_BLOCKS)
            .max()
    }

    /// The highest block a peer has.
    pub fn highest(&self) -> Option<i64> {
        let ranges = self.peers.values().filter_map(|peer| peer.range);
        ranges.map(|(_, last)| last).max()
    }

    /// Whether to go on fetching, when it is `time`.
    pub fn state(&mut self, now: i64, time: Time) -> SyncState {
        let Some(next) = self.next else {
            return SyncState::CaughtUp;
        };
        let is_waiting = self.fetched.get(&next).is_some_and(Held::needs_witnesses);
        let (last_time, precision) = self.last_block;
        let age = time.0 - last_time.0;
        let is_younger =
            |age: i128, limit: i64| age <= limit.into() && age >= -i128::from(precision);
        let is_recent = is_younger(age, TIP_AGE);
        if !is_recent || self.at_tip.1 - age > TIP_GAIN.into() {
            self.at_tip = (now, age);
        }
        // Without the block to trust, taking part is no help.
        if next <= self.trusted || self.applying.is_some() {
            return SyncState::Behind;
        }
        // Peers that take part can have the witnesses that those here lack.
        if self.highest().is_some_and(|highest| match is_waiting {
            true => highest <= next && is_recent,
            false => highest < next && (is_recent || now - self.advanced >= SETTLING),
        }) {
            return SyncState::CaughtUp;
        }
        if now - self.at_tip.0 > TIP_GRACE {
            return SyncState::AtTip;
        }
        let stalled = now - self.advanced;
        if is_waiting || stalled <= PATIENCE {
            return SyncState::Behind;
        }
        let ranges = self.peers.values().filter_map(|peer| peer.range);
        let servable = ranges.filter(|(first, last)| (*first..=*last).contains(&next));
        let Some(last) = servable.map(|(_, last)| last).max() else {
            return SyncState::Stalled;
        };
        // A stall does not make a chain that stopped old.
        let was = age - i128::from(stalled) * i128::from(MILLISECOND);
        let is_near = is_younger(was, OLD_AGE) || last - next <= FEW_BLOCKS;
        match stalled > LONG_PATIENCE && is_near {
            true => SyncState::Stalled,
            false => SyncState::Behind,
        }
    }

    /// Fetches the blocks from a height on, after a block of this time. Those of them that are here
    /// or on their way stay so.
    pub fn begin(&mut self, next: i64, params: &ConsensusParams, time: Time, now: i64) {
        self.applying = None;
        self.fetched = self.fetched.split_off(&next);
        self.forget_requests(|height| height < next);
        self.follow_params(params);
        self.last_block = (time, params.clock_precision());
        self.last_block_height = next - 1;
        self.next = Some(next);
        self.advanced = now;
        self.next_status = now;
        self.at_tip = (now, 0);
    }

    /// Stops fetching. Peers still get the blocks they ask for.
    pub fn stop(&mut self) {
        self.next = None;
        self.forget_requests(|_| true);
        self.fetched.clear();
        self.applying = None;
    }

    /// Does not wait for the answers to some requests any more, so their peers can be asked for
    /// something else.
    fn forget_requests(&mut self, is_over: impl Fn(i64) -> bool) {
        let over = self
            .requests
            .iter()
            .filter(|(_, request)| is_over(request.wanted.height()));
        let over: Vec<_> = over
            .map(|(id, request)| (id.clone(), request.peer))
            .collect();
        for (id, peer) in over {
            self.close(peer, Some(&id));
        }
    }
}
