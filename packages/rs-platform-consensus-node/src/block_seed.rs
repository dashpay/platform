//! Obtains the seed of a block: a signature of its quorum that nobody can know before the block is
//! decided. When the application asks for one, the members sign their shares once the block and its
//! commit are on disk, pass them on, and whoever has enough of them recovers the seed.
//!
//! Nothing here goes through the state machine or holds it up. One thread signs, as Dash Core may
//! take its time, and one verifies. They start with the first block that needs a seed.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use platform_consensus::machine::{SignRequest, Step};
use platform_consensus::proto::consensus as pb;
use platform_consensus::proto::consensus::message::Sum;
use platform_consensus::{
    BlockSeed, ChainState, Commit, ConsensusParams, SeedShare, SignatureScheme, Validator,
    ValidatorSet, MILLISECOND, SECOND, VALIDATOR_POWER,
};
use platform_consensus_safety::{Guard, Quorum, QuorumSigner, RecordStore, Refusal};
use tokio::sync::Notify;
use tracing::{debug, error, warn};

use crate::gossip::{Budget, Fault, PeerRound, Wire, STATE_CHANNEL};
use crate::news::{News, Newsroom};
use crate::store::Store;

/// How this validator signs seeds. It is apart from the way to its votes, which must not wait for
/// it, and has a record of its own.
pub type SeedGuard = Guard<Box<dyn RecordStore + Send>, Box<dyn QuorumSigner + Send>>;

/// Opens it. Nothing asks for this before the first block that needs a seed, and it is asked again
/// after a failure.
pub type OpenSeedGuard = Box<dyn FnMut() -> Result<SeedGuard, String> + Send>;

/// How many of the last blocks a node collects seeds for.
pub const SEED_WINDOW: i64 = 1;
/// The shares of each member that are kept unverified for the next block, before this node has it.
const MAX_EARLY_OF_MEMBER: usize = 2;
/// The shares and seeds that all peers together, and each of them, make this node verify in a second
/// and at once.
const ALL_VERIFIED: (f64, f64) = (300.0, 300.0);
const PEER_OFFERS: (f64, f64) = (300.0, 300.0);
/// How many a thread verifies together, and how many of them of one peer: a bad one costs a peer the
/// connection, so none makes this node verify many.
const TOGETHER: usize = 128;
const OF_PEER: usize = 8;
/// How many shares a peer is sent at once, so that they leave room for the steps of the rounds.
const AT_ONCE: usize = 16;
/// The bounds of the time between two sends of the same share, in milliseconds. The propose timeout
/// can be far longer than a message takes.
const MIN_INTERVAL: i64 = 250;
const MAX_INTERVAL: i64 = 1000;
/// How long to wait before a signer that failed is asked again, in milliseconds.
const FIRST_PAUSE: i64 = 250;
const MAX_PAUSE: i64 = 2000;
const SIGN_TIME: i64 = 10 * SECOND;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Offered {
    Share(SeedShare),
    Seed(BlockSeed),
}

impl Offered {
    fn height(&self) -> i64 {
        match self {
            Self::Share(share) => share.height,
            Self::Seed(seed) => seed.height,
        }
    }

    fn member(&self) -> Option<[u8; 32]> {
        match self {
            Self::Share(share) => Some(share.pro_tx_hash),
            Self::Seed(_) => None,
        }
    }
}

struct Counted {
    share: SeedShare,
    /// When it was passed on last, and how long it is not passed on again. Every copy that a node
    /// passes on can set off others, so this doubles.
    passed_on: i64,
    gap: i64,
}

/// What became of this validator's own share.
enum Own {
    /// It is no member, or cannot sign.
    None,
    /// To be signed at a time, and how long to wait after another failure.
    Due { at: i64, pause: i64 },
    /// The thread that signs has it.
    Busy,
    /// To be sent again at a time.
    Signed { share: SeedShare, next: i64 },
}

/// A decided block whose seed this node collects.
struct Target {
    /// What a share signs comes from here, and this comes from the disk.
    commit: Commit,
    validators: ValidatorSet,
    /// The validators of the next height, when they are of the same quorum. They can hold a member
    /// that the block itself brought back.
    next: Option<ValidatorSet>,
    sign_hash: [u8; 32],
    /// The time between two sends of this validator's share.
    interval: i64,
    shares: BTreeMap<[u8; 32], Counted>,
    /// How many shares did not make the seed.
    failed_with: usize,
    own: Own,
    seed: Option<BlockSeed>,
    /// The peers that have the seed, as they sent it.
    holders: BTreeSet<String>,
    /// When the others are sent it again, and how long to wait after that. They forget one that
    /// comes before their block.
    sent: BTreeMap<String, (i64, i64)>,
}

impl Target {
    /// The entry of a member that has its key, if any has. The block itself can bring keys that
    /// this node did not know before.
    fn member(&self, pro_tx_hash: &[u8]) -> Option<&Validator> {
        let sets = [Some(&self.validators), self.next.as_ref()];
        let found = sets
            .into_iter()
            .flatten()
            .filter_map(|set| Some(&set.validators[set.index_of(pro_tx_hash)?]));
        let mut found = found.collect::<Vec<_>>().into_iter();
        let first = found.next()?;
        Some(match first.public_key {
            Some(_) => first,
            None => found
                .find(|entry| entry.public_key.is_some())
                .unwrap_or(first),
        })
    }

    fn has_enough(&self) -> bool {
        let power = self.shares.len() as i64 * VALIDATOR_POWER;
        self.seed.is_none()
            && self.shares.len() > self.failed_with
            && power >= self.validators.recovery_power()
    }
}

/// The shares for a block that this node does not have yet, whose sender was faster.
struct Early {
    height: i64,
    validators: ValidatorSet,
    shares: Vec<(u64, SeedShare)>,
}

/// Something to verify, and the peers that sent it.
struct Check {
    offered: Offered,
    peers: Vec<u64>,
    key: Vec<u8>,
    sign_hash: [u8; 32],
}

struct State {
    window: i64,
    targets: BTreeMap<i64, Target>,
    early: Option<Early>,
    /// What each peer sent and nobody verified yet, and the peers in the order of their turns.
    queues: BTreeMap<u64, VecDeque<Offered>>,
    turns: VecDeque<u64>,
    budget: Budget,
    peers: BTreeMap<u64, Budget>,
    /// The connections whose peers sent something that nobody signed.
    struck: BTreeSet<u64>,
    /// The peers to condemn.
    faults: Vec<u64>,
    /// The shares to pass on, and those that wait for room in the queue of a peer.
    relays: Vec<SeedShare>,
    waiting: BTreeMap<String, VecDeque<SeedShare>>,
    is_closed: bool,
}

impl State {
    fn new(window: i64, now: i64) -> Self {
        Self {
            window,
            targets: BTreeMap::new(),
            early: None,
            queues: BTreeMap::new(),
            turns: VecDeque::new(),
            budget: Budget::new(ALL_VERIFIED.0, ALL_VERIFIED.1, now),
            peers: BTreeMap::new(),
            struck: BTreeSet::new(),
            faults: Vec::new(),
            relays: Vec::new(),
            waiting: BTreeMap::new(),
            is_closed: false,
        }
    }

    fn begin(&mut self, target: Target) {
        let height = target.commit.height;
        if self.targets.contains_key(&height) {
            return;
        }
        self.targets.insert(height, target);
        self.forget(height);
        if let Some(early) = self.early.take_if(|early| early.height == height) {
            for (peer, share) in early.shares {
                self.enqueue(peer, Offered::Share(share));
            }
        }
    }

    /// Forgets the blocks that are out of the window when `last` is decided.
    fn forget(&mut self, last: i64) {
        self.targets
            .retain(|height, _| *height > last - self.window);
    }

    /// Follows the chain to its last block.
    fn follow(&mut self, chain: &ChainState) {
        self.forget(chain.last_height);
        let height = chain.next_height();
        if !chain.params.releases_seeds() {
            self.early = None;
        } else if self.early.as_ref().map(|early| early.height) != Some(height) {
            self.early = Some(Early {
                height,
                validators: chain.validators.clone(),
                shares: Vec::new(),
            });
        }
    }

    /// Queues something for the thread that verifies. A peer has one share of each member there.
    fn enqueue(&mut self, peer: u64, offered: Offered) {
        let queue = self.queues.entry(peer).or_default();
        let place = |one: &Offered| (one.height(), one.member());
        if queue.iter().any(|one| place(one) == place(&offered)) {
            return;
        }
        queue.push_back(offered);
        if queue.len() == 1 {
            self.turns.push_back(peer);
        }
    }

    fn may_offer(&mut self, peer: u64, now: i64) -> bool {
        let budget = self
            .peers
            .entry(peer)
            .or_insert_with(|| Budget::new(PEER_OFFERS.0, PEER_OFFERS.1, now));
        budget.spend(1.0, now) && !self.struck.contains(&peer)
    }

    fn offer_share(&mut self, peer: u64, share: SeedShare, now: i64) -> Result<(), Fault> {
        if !self.may_offer(peer, now) {
            return Ok(());
        }
        let member = share.pro_tx_hash;
        let Some(target) = self.targets.get_mut(&share.height) else {
            self.keep_early(peer, share);
            return Ok(());
        };
        let has_key = target
            .member(&member)
            .ok_or(Fault::Odd("a seed share of no member"))?
            .public_key
            .is_some();
        if target.seed.is_some() {
            return Ok(());
        }
        if let Some(counted) = target.shares.get_mut(&member) {
            // A validator sends its share again until it knows the seed, and what this node passed
            // on may have been lost.
            if now - counted.passed_on >= counted.gap {
                counted.passed_on = now;
                counted.gap *= 2;
                self.relays.push(counted.share.clone());
            }
        } else if has_key {
            self.enqueue(peer, Offered::Share(share));
        }
        Ok(())
    }

    /// Keeps a share for the next block. Two of one member can differ, and one of them is made up:
    /// whoever sends that one first must gain nothing. So one peer cannot take both places.
    fn keep_early(&mut self, peer: u64, share: SeedShare) {
        let Some(early) = &mut self.early else { return };
        let is_member = early.validators.index_of(&share.pro_tx_hash).is_some();
        if early.height != share.height || !is_member {
            return;
        }
        let of_member = early
            .shares
            .iter()
            .filter(|(_, kept)| kept.pro_tx_hash == share.pro_tx_hash);
        if of_member.clone().count() < MAX_EARLY_OF_MEMBER
            && of_member
                .clone()
                .all(|(of, kept)| *of != peer && kept.signature != share.signature)
        {
            early.shares.push((peer, share));
        }
    }

    fn offer_seed(
        &mut self,
        (peer, id): (u64, &str),
        seed: BlockSeed,
        quorum_hash: &[u8],
        now: i64,
    ) {
        if !self.may_offer(peer, now) {
            return;
        }
        let Some(target) = self.targets.get_mut(&seed.height) else {
            return;
        };
        // This decides only what the peer is sent.
        target.holders.insert(id.to_string());
        if target.seed.is_none() && target.validators.quorum_hash == quorum_hash {
            self.enqueue(peer, Offered::Seed(seed));
        }
    }

    /// The next things to verify, a few of each peer in turn. The same share from many peers is
    /// verified once.
    fn take(&mut self, now: i64) -> Vec<Check> {
        let mut checks: Vec<Check> = Vec::new();
        for peer in std::mem::take(&mut self.turns) {
            let mut queue = self.queues.remove(&peer).unwrap_or_default();
            let mut taken = 0;
            while taken < OF_PEER && checks.len() < TOGETHER {
                let Some(offered) = queue.front() else { break };
                let target = self.targets.get(&offered.height());
                let target = target.filter(|target| target.seed.is_none());
                let key = target.and_then(|target| match offered.member() {
                    None => Some(target.validators.threshold_public_key.clone()),
                    Some(member) if target.shares.contains_key(&member) => None,
                    Some(member) => target.member(&member)?.public_key.clone(),
                });
                let Some((target, key)) = target.zip(key) else {
                    queue.pop_front();
                    continue;
                };
                if let Some(check) = checks.iter_mut().find(|check| check.offered == *offered) {
                    check.peers.push(peer);
                } else if self.budget.spend(1.0, now) {
                    checks.push(Check {
                        offered: offered.clone(),
                        peers: vec![peer],
                        key,
                        sign_hash: target.sign_hash,
                    });
                } else {
                    break;
                }
                taken += 1;
                queue.pop_front();
            }
            if !queue.is_empty() {
                self.queues.insert(peer, queue);
                self.turns.push_back(peer);
            }
        }
        checks
    }

    /// Takes in what was verified. Gives the seeds among it.
    fn settle(&mut self, checks: Vec<(Check, bool)>, now: i64) -> Vec<BlockSeed> {
        let mut seeds = Vec::new();
        for (check, is_good) in checks {
            match check.offered {
                // An honest peer passes on only what it verified.
                _ if !is_good => {
                    for peer in check.peers {
                        self.queues.remove(&peer);
                        self.turns.retain(|turn| *turn != peer);
                        if self.struck.insert(peer) {
                            self.faults.push(peer);
                        }
                    }
                }
                Offered::Share(share) => self.count(share, now),
                Offered::Seed(seed) => seeds.push(seed),
            }
        }
        seeds
    }

    /// Counts a verified share, and passes it on.
    fn count(&mut self, share: SeedShare, now: i64) {
        let Some(target) = self.targets.get_mut(&share.height) else {
            return;
        };
        if target.seed.is_some() || target.shares.contains_key(&share.pro_tx_hash) {
            return;
        }
        self.relays.push(share.clone());
        let counted = Counted {
            share: share.clone(),
            passed_on: now,
            gap: target.interval / 2,
        };
        target.shares.insert(share.pro_tx_hash, counted);
    }

    /// Takes in a verified seed. Gives the quorum that signed it when it is news.
    fn learn(&mut self, seed: &BlockSeed) -> Option<[u8; 32]> {
        let target = self.targets.get_mut(&seed.height)?;
        if target.seed.is_some() {
            return None;
        }
        target.seed = Some(seed.clone());
        target.own = Own::None;
        self.relays.retain(|share| share.height != seed.height);
        Some(target.validators.quorum_hash)
    }

    /// The next block to sign for, or how long to wait for one.
    fn next_to_sign(&mut self, now: i64) -> Result<i64, Option<i64>> {
        let mut wait: Option<i64> = None;
        for (height, target) in &mut self.targets {
            let Own::Due { at, .. } = target.own else {
                continue;
            };
            if at <= now {
                return Ok(*height);
            }
            wait = Some(wait.map_or(at - now, |wait| wait.min(at - now)));
        }
        Err(wait)
    }

    fn drop_peer(&mut self, peer: u64, id: &str) {
        self.queues.remove(&peer);
        self.turns.retain(|turn| *turn != peer);
        self.peers.remove(&peer);
        self.struck.remove(&peer);
        for target in self.targets.values_mut() {
            target.holders.remove(id);
            target.sent.remove(id);
        }
        self.waiting.remove(id);
    }

    /// Sends the shares that are due to the members, and the seeds to whoever needs them.
    fn send<'a>(
        &mut self,
        now: i64,
        peers: impl Iterator<Item = (&'a str, &'a [u8], &'a PeerRound)> + Clone,
        wire: &mut dyn Wire,
    ) {
        let mut shares = std::mem::take(&mut self.relays);
        for target in self.targets.values_mut() {
            if let Own::Signed { share, next } = &mut target.own {
                if *next <= now {
                    *next = now + target.interval;
                    shares.push(share.clone());
                }
            }
        }
        for share in shares {
            let Some(target) = self.targets.get(&share.height) else {
                continue;
            };
            for (id, pro_tx_hash, _) in peers.clone() {
                if target.member(pro_tx_hash).is_some() {
                    let waiting = self.waiting.entry(id.to_string()).or_default();
                    if !waiting.contains(&share) {
                        waiting.push_back(share.clone());
                    }
                }
            }
        }
        let targets = &self.targets;
        self.waiting.retain(|id, shares| {
            shares.retain(|share| {
                let target = targets.get(&share.height);
                target.is_some_and(|target| target.seed.is_none())
            });
            for _ in 0..AT_ONCE {
                let Some(share) = shares.front() else { break };
                let message = Sum::SeedShare(pb::SeedShare {
                    share: Some(share.to_proto()),
                });
                if !wire.send(id, STATE_CHANNEL, message) {
                    break;
                }
                shares.pop_front();
            }
            !shares.is_empty()
        });
        for target in self.targets.values_mut() {
            let Some(seed) = &target.seed else { continue };
            let message = Sum::BlockSeed(pb::BlockSeed {
                seed: Some(seed.to_proto()),
                quorum_hash: target.validators.quorum_hash.to_vec(),
            });
            for (id, _, at) in peers.clone() {
                // Others do not have the block yet, and would not know what to do with it.
                let has_block = at.height > seed.height
                    || (at.height == seed.height && at.step == Step::ApplyCommit as u32);
                // One that sent it is told once that this node has it too.
                let has_seed = target.holders.contains(id);
                let (is_due, gap) = match target.sent.get(id) {
                    None => (has_block || has_seed, MIN_INTERVAL),
                    Some((next, gap)) => (has_block && !has_seed && *next <= now, *gap),
                };
                if is_due && wire.send(id, STATE_CHANNEL, message.clone()) {
                    let next = (now + gap, (2 * gap).min(MAX_PAUSE));
                    target.sent.insert(id.to_string(), next);
                }
            }
        }
    }
}

struct Shared {
    chain_id: String,
    store: Store,
    bls: Arc<dyn SignatureScheme>,
    own: Option<[u8; 32]>,
    state: Mutex<State>,
    /// Wakes the threads.
    work: Condvar,
    /// There is something to send.
    news: Notify,
    newsroom: Newsroom,
    /// Tells the state machine that a seed is on disk.
    wake: Box<dyn Fn() + Send + Sync>,
    /// The way to this validator's signature, until the thread that signs starts.
    guard: Mutex<Option<Option<OpenSeedGuard>>>,
    start: Instant,
}

/// Collects the seeds of the last blocks. Clones share them.
#[derive(Clone)]
pub(crate) struct SeedWave(Arc<Shared>);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn now(&self) -> i64 {
        i64::try_from(self.start.elapsed().as_millis()).unwrap_or(i64::MAX)
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State>, millis: Option<i64>) -> MutexGuard<'a, State> {
        match millis {
            None => self
                .work
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner),
            Some(millis) => {
                let time = Duration::from_millis(millis.max(1) as u64);
                let woken = self.work.wait_timeout(state, time);
                woken.unwrap_or_else(PoisonError::into_inner).0
            }
        }
    }

    fn verify_all(&self) {
        while let Some(checks) = self.next_checks() {
            let mut are_good = vec![false; checks.len()];
            let mut by_hash: BTreeMap<_, Vec<usize>> = BTreeMap::new();
            for (place, check) in checks.iter().enumerate() {
                by_hash.entry(check.sign_hash).or_default().push(place);
            }
            for (sign_hash, places) in by_hash {
                let signatures: Vec<(&[u8], &[u8])> = places
                    .iter()
                    .map(|place| {
                        let check = &checks[*place];
                        let signature = match &check.offered {
                            Offered::Share(share) => &share.signature,
                            Offered::Seed(seed) => &seed.signature,
                        };
                        (check.key.as_slice(), signature.as_slice())
                    })
                    .collect();
                let verified = self.bls.verify_each(&sign_hash, &signatures);
                for (place, is_good) in places.into_iter().zip(verified) {
                    are_good[place] = is_good;
                }
            }
            let settled = checks.into_iter().zip(are_good).collect();
            let seeds = lock(&self.state).settle(settled, self.now());
            for seed in seeds {
                self.learn(&seed);
            }
            self.recover();
            self.news.notify_one();
        }
    }

    fn next_checks(&self) -> Option<Vec<Check>> {
        let mut state = lock(&self.state);
        loop {
            if state.is_closed {
                return None;
            }
            let checks = state.take(self.now());
            if !checks.is_empty() || state.targets.values().any(Target::has_enough) {
                return Some(checks);
            }
            // What is left has to wait for the budget.
            let pause = (!state.turns.is_empty()).then_some(20);
            state = self.wait(state, pause);
        }
    }

    /// Makes the seeds for which there are enough shares.
    fn recover(&self) {
        let ready: Vec<_> = {
            let state = lock(&self.state);
            let ready = state.targets.values().filter(|target| target.has_enough());
            ready
                .map(|target| {
                    let shares = target.shares.values().map(|counted| &counted.share);
                    let shares: Vec<_> = shares
                        .map(|share| (share.pro_tx_hash, share.signature))
                        .collect();
                    (target.commit.clone(), target.validators.clone(), shares)
                })
                .collect()
        };
        let fail_with = |commit: &Commit, count| {
            if let Some(target) = lock(&self.state).targets.get_mut(&commit.height) {
                target.failed_with = count;
            }
        };
        for (commit, validators, shares) in ready {
            let seed = BlockSeed::recover(
                self.bls.as_ref(),
                &self.chain_id,
                commit.height,
                &commit.block_id,
                &validators,
                &shares,
            );
            match seed {
                Ok(seed) => {
                    if !self.learn(&seed) {
                        fail_with(&commit, shares.len());
                    }
                }
                Err(error) => {
                    // Another share may help.
                    error!(height = commit.height, shares = shares.len(), %error,
                        "cannot recover the seed of a block");
                    fail_with(&commit, shares.len());
                }
            }
        }
    }

    /// Takes in a seed that is good. Gives `false` when it does not reach the disk: the next block
    /// reads it from there, so it is not known then, and may come again.
    fn learn(&self, seed: &BlockSeed) -> bool {
        let window = lock(&self.state).window;
        if let Err(error) = self.store.save_block_seed(seed, window) {
            warn!(height = seed.height, %error, "cannot store the seed of a block");
            return false;
        }
        let Some(quorum_hash) = lock(&self.state).learn(seed) else {
            return true;
        };
        debug!(height = seed.height, "the seed of a block is known");
        (self.wake)();
        self.newsroom.tell(News::BlockSeed {
            seed: Arc::new(seed.clone()),
            quorum_hash,
        });
        true
    }

    fn sign_all(&self, mut open: OpenSeedGuard) {
        let mut guard: Option<SeedGuard> = None;
        loop {
            let (commit, validators, quorum, index) = {
                let mut state = lock(&self.state);
                let height = loop {
                    if state.is_closed {
                        return;
                    }
                    match state.next_to_sign(self.now()) {
                        Ok(height) => break height,
                        Err(wait) => state = self.wait(state, wait),
                    }
                };
                let Some(target) = state.targets.get_mut(&height) else {
                    continue;
                };
                let member = self.own.and_then(|own| target.member(&own));
                let Some(key) = member.and_then(|member| member.public_key.clone()) else {
                    target.own = Own::None;
                    continue;
                };
                let quorum = Quorum {
                    chain_id: self.chain_id.clone(),
                    quorum_type: target.validators.quorum_type,
                    quorum_hash: target.validators.quorum_hash,
                    public_key: key,
                };
                let index = self.own.and_then(|own| target.validators.index_of(&own));
                let pause = match target.own {
                    Own::Due { pause, .. } => pause,
                    _ => FIRST_PAUSE,
                };
                target.own = Own::Busy;
                let index = (index.unwrap_or(0) as i32, pause);
                (
                    target.commit.clone(),
                    target.validators.clone(),
                    quorum,
                    index,
                )
            };
            let (index, pause) = index;
            let height = commit.height;
            let request = SignRequest::SeedShare {
                commit: &commit,
                validators: &validators,
            };
            if guard.is_none() {
                match open() {
                    Ok(opened) => guard = Some(opened),
                    Err(error) => error!(height, %error, "this node cannot sign seeds now"),
                }
            }
            let signed = match &mut guard {
                Some(guard) => guard.sign(self.bls.as_ref(), &quorum, request, SIGN_TIME),
                None => Ok(Err(Refusal::Invalid("no signer".to_string()))),
            };
            let now = self.now();
            let signature = match signed {
                Ok(Ok(signatures)) => signatures.signature.as_slice().try_into().ok(),
                Ok(Err(refusal)) => {
                    warn!(height, %refusal, "this node does not sign the seed of a block yet");
                    None
                }
                Err(error) => {
                    // Without its record it must not sign, and starts from the one on disk.
                    error!(height, %error, "this node cannot sign seeds now");
                    guard = None;
                    None
                }
            };
            let mut state = lock(&self.state);
            let Some(target) = state.targets.get_mut(&height) else {
                continue;
            };
            if target.seed.is_some() {
                target.own = Own::None;
                continue;
            }
            let Some((signature, own)) = signature.zip(self.own) else {
                target.own = Own::Due {
                    at: now + pause,
                    pause: (2 * pause).min(MAX_PAUSE),
                };
                continue;
            };
            let share = SeedShare {
                height,
                pro_tx_hash: own,
                index,
                signature,
            };
            target.own = Own::Signed {
                share: share.clone(),
                next: now + target.interval,
            };
            state.count(share, now);
            drop(state);
            self.work.notify_all();
            self.news.notify_one();
        }
    }
}

/// The time between two sends of this validator's share, in milliseconds.
fn interval(params: &ConsensusParams) -> i64 {
    (params.propose_timeout(0) / MILLISECOND / 8).clamp(MIN_INTERVAL, MAX_INTERVAL)
}

impl SeedWave {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        chain_id: String,
        store: Store,
        bls: Arc<dyn SignatureScheme>,
        newsroom: Newsroom,
        wake: Box<dyn Fn() + Send + Sync>,
        window: i64,
        own: Option<[u8; 32]>,
        guard: Option<OpenSeedGuard>,
    ) -> Self {
        Self(Arc::new(Shared {
            chain_id,
            store,
            bls,
            own: own.filter(|_| guard.is_some()),
            state: Mutex::new(State::new(window, 0)),
            work: Condvar::new(),
            news: Notify::new(),
            newsroom,
            wake,
            guard: Mutex::new(Some(guard)),
            start: Instant::now(),
        }))
    }

    /// Begins to collect the seed of a block that is on disk with its verified commit. `next` are the
    /// validators of the height after it.
    pub(crate) fn begin(
        &self,
        height: i64,
        params: &ConsensusParams,
        validators: &ValidatorSet,
        next: &ValidatorSet,
    ) -> io::Result<()> {
        let missing = || io::Error::other(format!("no commit of height {height} is stored"));
        let commit = self.0.store.seen_commit(height)?.ok_or_else(missing)?;
        let seed = self.0.store.block_seed(height)?;
        let item = BlockSeed::sign_item(&self.0.chain_id, height, &commit.block_id);
        let now = self.0.now();
        let next = Some(next).filter(|next| next.quorum_hash == validators.quorum_hash);
        let mut target = Target {
            sign_hash: validators.sign_hash(&item),
            commit,
            validators: validators.clone(),
            next: next.cloned(),
            interval: interval(params),
            shares: BTreeMap::new(),
            failed_with: 0,
            own: Own::None,
            seed,
            holders: BTreeSet::new(),
            sent: BTreeMap::new(),
        };
        let is_member = self.0.own.is_some_and(|own| target.member(&own).is_some());
        if is_member && target.seed.is_none() {
            target.own = Own::Due {
                at: now,
                pause: FIRST_PAUSE,
            };
        }
        lock(&self.0.state).begin(target);
        self.start_threads();
        self.0.work.notify_all();
        self.0.news.notify_one();
        Ok(())
    }

    /// Goes on with the last blocks after a start. `is_required` is whether the application says that
    /// it needs the seed of the last one. A node that took over a snapshot knows it from there only.
    pub(crate) fn resume(&self, chain: &ChainState, is_required: bool) -> io::Result<()> {
        let window = lock(&self.0.state).window;
        let store = &self.0.store;
        let first = (chain.last_height - window + 1).max(chain.initial_height);
        for height in first..=chain.last_height {
            let is_last = height == chain.last_height;
            let answer = store.response(height)?.map(|answer| answer.seed_required);
            let params = match store.params(height)? {
                None if is_last => chain.params.clone(),
                None => continue,
                Some(params) => params,
            };
            if !params.releases_seeds() {
                continue;
            }
            if let Some(answer) = answer.filter(|answer| is_last && *answer != is_required) {
                return Err(io::Error::other(format!(
                    "the application says that it needs the seed of block {height}: {is_required}, \
                     and said when it ran it: {answer}"
                )));
            }
            let is_due = answer.unwrap_or(is_last && is_required);
            if !is_due || store.seen_commit(height)?.is_none() {
                continue;
            }
            let (validators, next) = match is_last {
                true => (
                    Some(chain.last_validators.clone()),
                    Some(chain.validators.clone()),
                ),
                false => (
                    store.validators(self.0.bls.as_ref(), height)?,
                    store.validators(self.0.bls.as_ref(), height + 1)?,
                ),
            };
            if let Some((validators, next)) = validators.zip(next) {
                self.begin(height, &params, &validators, &next)?;
            }
        }
        Ok(())
    }

    fn start_threads(&self) {
        let Some(guard) = lock(&self.0.guard).take() else {
            return;
        };
        let shared = self.0.clone();
        let verifies = thread::Builder::new().name("seeds".to_string());
        let verifies = verifies.spawn(move || shared.verify_all());
        let signs = guard.map(|guard| {
            let shared = self.0.clone();
            let thread = thread::Builder::new().name("sign-seeds".to_string());
            thread.spawn(move || shared.sign_all(guard))
        });
        for error in [verifies.err(), signs.and_then(Result::err)]
            .into_iter()
            .flatten()
        {
            error!(%error, "cannot collect seeds without a thread");
        }
    }

    pub(crate) fn follow(&self, chain: &ChainState) {
        lock(&self.0.state).follow(chain);
    }

    /// Takes a share or a seed from a peer.
    pub(crate) fn receive(&self, peer: (u64, &str), message: &Sum) -> Result<(), Fault> {
        let now = self.0.now();
        match message {
            Sum::SeedShare(pb::SeedShare { share }) => {
                let share = SeedShare::from_proto(&share.clone().unwrap_or_default())?;
                lock(&self.0.state).offer_share(peer.0, share, now)?;
            }
            Sum::BlockSeed(pb::BlockSeed { seed, quorum_hash }) => {
                let seed = BlockSeed::from_proto(&seed.clone().unwrap_or_default())?;
                lock(&self.0.state).offer_seed(peer, seed, quorum_hash, now);
            }
            _ => return Ok(()),
        }
        self.0.work.notify_all();
        Ok(())
    }

    pub(crate) fn peer_down(&self, peer: u64, id: &str) {
        lock(&self.0.state).drop_peer(peer, id);
    }

    /// Sends what is due, and gives the connections to end.
    pub(crate) fn send<'a>(
        &self,
        peers: impl Iterator<Item = (&'a str, &'a [u8], &'a PeerRound)> + Clone,
        wire: &mut dyn Wire,
    ) -> Vec<u64> {
        let mut state = lock(&self.0.state);
        if state.targets.is_empty() {
            return Vec::new();
        }
        state.send(self.0.now(), peers, wire);
        std::mem::take(&mut state.faults)
    }

    /// Waits until there is something to send.
    pub(crate) async fn news(&self) {
        self.0.news.notified().await;
    }

    /// Ends the threads.
    pub(crate) fn close(&self) {
        lock(&self.0.state).is_closed = true;
        self.0.work.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use platform_consensus::{BlockId, Bls, PartSetHeader, QuorumKey, Time};
    use platform_consensus_safety::{SeedRecord, SignerError, SigningRequest};

    use super::*;
    use crate::database::{Batch, Database, MemoryDatabase};

    const CHAIN: &str = "chain";
    const HEIGHT: i64 = 7;

    /// Four members, of which three make a signature.
    struct Members {
        key: QuorumKey,
        shares: Vec<QuorumKey>,
        set: ValidatorSet,
    }

    impl Members {
        fn new() -> Self {
            let members: Vec<[u8; 32]> = (1..=4).map(|number| [number; 32]).collect();
            let (key, shares) = QuorumKey::split(&[9; 32], 3, &members).unwrap();
            let shares: Vec<_> = shares.into_iter().collect();
            let validator = |(pro_tx_hash, share): (&[u8; 32], &QuorumKey)| Validator {
                pro_tx_hash: *pro_tx_hash,
                public_key: Some(share.public_key().to_vec()),
                voting_power: VALIDATOR_POWER,
                node_address: String::new(),
                only_votes: false,
            };
            let set = ValidatorSet {
                validators: members.iter().zip(&shares).map(validator).collect(),
                threshold_public_key: key.public_key().to_vec(),
                quorum_hash: [5; 32],
                quorum_type: 100,
                voting_power_threshold: 0,
                has_public_keys: true,
            };
            Self { key, shares, set }
        }

        fn commit(&self, height: i64) -> Commit {
            let mut commit = Commit {
                height,
                round: 0,
                block_id: BlockId {
                    hash: vec![height as u8; 32],
                    part_set_header: PartSetHeader {
                        total: 1,
                        hash: vec![1; 32],
                    },
                    state_id: vec![2; 32],
                },
                quorum_hash: self.set.quorum_hash.to_vec(),
                threshold_block_signature: Vec::new(),
                threshold_vote_extensions: Vec::new(),
            };
            let sign_hash = self.set.sign_hash(&commit.sign_item(CHAIN));
            commit.threshold_block_signature = self.key.sign(&sign_hash).to_vec();
            commit
        }

        fn sign_hash(&self, height: i64) -> [u8; 32] {
            let block_id = self.commit(height).block_id;
            self.set
                .sign_hash(&BlockSeed::sign_item(CHAIN, height, &block_id))
        }

        fn share(&self, member: usize, height: i64) -> SeedShare {
            SeedShare {
                height,
                pro_tx_hash: self.set.validators[member].pro_tx_hash,
                index: member as i32,
                signature: self.shares[member].sign(&self.sign_hash(height)),
            }
        }

        fn target(&self, height: i64) -> Target {
            Target {
                commit: self.commit(height),
                validators: self.set.clone(),
                next: None,
                sign_hash: self.sign_hash(height),
                interval: 400,
                shares: BTreeMap::new(),
                failed_with: 0,
                own: Own::None,
                seed: None,
                holders: BTreeSet::new(),
                sent: BTreeMap::new(),
            }
        }

        fn waiting(&self, height: i64) -> State {
            let mut state = State::new(1, 0);
            state.early = Some(Early {
                height,
                validators: self.set.clone(),
                shares: Vec::new(),
            });
            state
        }
    }

    fn forged(share: &SeedShare, number: u8) -> SeedShare {
        let mut share = share.clone();
        share.signature[95] ^= number;
        share
    }

    fn settle(state: &mut State, now: i64) -> usize {
        let checks = state.take(now);
        let count = checks.len();
        let verify = |check: Check| {
            let signature = match &check.offered {
                Offered::Share(share) => share.signature,
                Offered::Seed(seed) => seed.signature,
            };
            let is_good = Bls.verify(&check.key, &check.sign_hash, &signature);
            (check, is_good)
        };
        let checks = checks.into_iter().map(verify).collect();
        state.settle(checks, now);
        count
    }

    #[test]
    fn should_keep_a_few_shares_that_come_before_the_block() {
        let members = Members::new();
        let mut state = members.waiting(HEIGHT);
        let good = members.share(1, HEIGHT);
        // Somebody makes up shares of the same member, and sends them first.
        for number in 1..=5 {
            state.offer_share(1, forged(&good, number), 0).unwrap();
        }
        state.offer_share(2, good.clone(), 0).unwrap();
        assert_eq!(state.early.as_ref().unwrap().shares.len(), 2);
        // Those of another height or of no member are not kept.
        let of_later = members.share(2, HEIGHT + 1);
        state.offer_share(2, of_later, 0).unwrap();
        let of_nobody = SeedShare {
            pro_tx_hash: [77; 32],
            ..good.clone()
        };
        state.offer_share(2, of_nobody.clone(), 0).unwrap();
        state.offer_share(2, members.share(2, HEIGHT), 0).unwrap();
        assert_eq!(state.early.as_ref().unwrap().shares.len(), 3);

        // Nothing was verified so far. It is as soon as the block is there.
        state.begin(members.target(HEIGHT));
        assert_eq!(settle(&mut state, 0), 3);
        assert_eq!(state.faults, [1]);
        let counted: Vec<_> = state.targets[&HEIGHT].shares.keys().copied().collect();
        assert_eq!(counted, [[2; 32], [3; 32]]);
        // By now it is known who the members are.
        let fault = state.offer_share(2, of_nobody, 1);
        assert!(matches!(fault, Err(Fault::Odd(_))));
    }

    #[test]
    fn should_keep_the_shares_of_others_when_a_peer_makes_up_one_of_each_member() {
        let members = Members::new();
        let mut state = members.waiting(HEIGHT);
        for member in 0..4 {
            for number in 1..=3 {
                let made_up = forged(&members.share(member, HEIGHT), number);
                state.offer_share(1, made_up, 0).unwrap();
            }
        }
        for member in 0..4 {
            let peer = member as u64 + 2;
            let good = members.share(member, HEIGHT);
            state.offer_share(peer, good.clone(), 0).unwrap();
            state.offer_share(9, forged(&good, 9), 0).unwrap();
        }
        assert_eq!(state.early.as_ref().unwrap().shares.len(), 8);
        state.begin(members.target(HEIGHT));
        settle(&mut state, 0);
        assert_eq!(state.faults, [1]);
        assert_eq!(state.targets[&HEIGHT].shares.len(), 4);
    }

    #[test]
    fn should_verify_little_for_a_peer_that_sends_bad_shares() {
        let members = Members::new();
        let mut state = State::new(1, 0);
        let mut target = members.target(HEIGHT);
        let validator = target.validators.validators[3].clone();
        let others = (10..100).map(|number| Validator {
            pro_tx_hash: [number; 32],
            ..validator.clone()
        });
        target.validators.validators.extend(others);
        state.begin(target);
        for number in 10..100 {
            let share = SeedShare {
                pro_tx_hash: [number; 32],
                ..members.share(0, HEIGHT)
            };
            state.offer_share(1, share, 0).unwrap();
        }
        state.offer_share(2, members.share(1, HEIGHT), 0).unwrap();
        assert_eq!(settle(&mut state, 0), OF_PEER + 1);
        assert_eq!(state.faults, [1]);
        assert_eq!(state.targets[&HEIGHT].shares.len(), 1);
        // It is not heard any more, and nothing of it is left.
        assert_eq!(settle(&mut state, 0), 0);
        state.offer_share(1, members.share(2, HEIGHT), 0).unwrap();
        assert_eq!(settle(&mut state, 0), 0);

        // Peers that come back under other numbers do not get more than the budget has.
        let mut verified = 0;
        for peer in 3..200 {
            for number in 10..18 {
                let share = SeedShare {
                    pro_tx_hash: [number; 32],
                    ..forged(&members.share(0, HEIGHT), peer as u8)
                };
                state.offer_share(peer, share, 0).unwrap();
            }
            verified += settle(&mut state, 0);
        }
        assert!(verified <= ALL_VERIFIED.1 as usize, "{verified}");
    }

    #[test]
    fn should_verify_a_share_once_and_pass_it_on_again_only_after_a_while() {
        let members = Members::new();
        let mut state = State::new(1, 0);
        state.begin(members.target(HEIGHT));
        let share = members.share(1, HEIGHT);
        for peer in 1..=3 {
            state.offer_share(peer, share.clone(), 0).unwrap();
        }
        assert_eq!(settle(&mut state, 0), 1);
        assert_eq!(state.relays.pop().as_ref(), Some(&share));
        assert!(state.relays.is_empty());
        state.offer_share(1, share.clone(), 199).unwrap();
        assert!(state.relays.is_empty());
        state.offer_share(1, share.clone(), 200).unwrap();
        state.offer_share(2, share.clone(), 201).unwrap();
        assert_eq!(state.relays, std::slice::from_ref(&share));
        assert_eq!(settle(&mut state, 201), 0);
        // The time in between doubles.
        state.relays.clear();
        for (now, relays) in [(599, 0), (600, 1), (1399, 1), (1400, 2)] {
            state.offer_share(1, share.clone(), now).unwrap();
            assert_eq!(state.relays.len(), relays, "{now}");
        }
    }

    /// Takes a few messages, until somebody makes room.
    struct Narrow {
        room: usize,
        sent: Vec<(String, Sum)>,
    }

    impl Wire for Narrow {
        fn send(&mut self, peer: &str, _: u8, message: Sum) -> bool {
            let has_room = self.room > 0;
            if has_room {
                self.room -= 1;
                self.sent.push((peer.to_string(), message));
            }
            has_room
        }
    }

    #[test]
    fn should_send_shares_later_when_a_peer_has_no_room() {
        let members = Members::new();
        let mut state = State::new(1, 0);
        state.begin(members.target(HEIGHT));
        let at = PeerRound::at_height(HEIGHT);
        let member = members.set.validators[0].pro_tx_hash;
        let peers = || [("a", member.as_slice(), &at)].into_iter();
        let mut wire = Narrow {
            room: 2,
            sent: Vec::new(),
        };
        for number in 0..3 {
            state.count(members.share(number, HEIGHT), 0);
        }
        state.send(0, peers(), &mut wire);
        assert_eq!(wire.sent.len(), 2);
        wire.room = 5;
        state.send(0, peers(), &mut wire);
        state.send(0, peers(), &mut wire);
        assert_eq!(wire.sent.len(), 3);
        assert!(state.waiting.is_empty());
    }

    #[test]
    fn should_send_a_seed_until_the_peer_shows_that_it_has_it() {
        let members = Members::new();
        let mut state = State::new(1, 0);
        state.begin(members.target(HEIGHT));
        let seed = BlockSeed {
            height: HEIGHT,
            signature: members.key.sign(&members.sign_hash(HEIGHT)),
        };
        state.learn(&seed).unwrap();
        let before = PeerRound::at_height(HEIGHT);
        let after = PeerRound::at_height(HEIGHT + 1);
        let sends = |state: &mut State, now: i64, id: &str, at: &PeerRound| {
            let mut sent = Sent::default();
            state.send(now, [(id, &[][..], at)].into_iter(), &mut sent);
            sent.0.len()
        };
        assert_eq!(sends(&mut state, 0, "a", &before), 0);
        // The first one can come before the peer has the block, and is lost then.
        let times = [(0, 1), (249, 0), (250, 1), (749, 0), (750, 1)];
        for (now, count) in times {
            assert_eq!(sends(&mut state, now, "a", &after), count, "{now}");
        }
        state.offer_seed((1, "a"), seed.clone(), &[5; 32], 751);
        assert_eq!(sends(&mut state, 60_000, "a", &after), 0);
        // One that sent its own first is told once.
        state.offer_seed((2, "b"), seed, &[5; 32], 60_000);
        assert_eq!(sends(&mut state, 60_000, "b", &after), 1);
        assert_eq!(sends(&mut state, 90_000, "b", &after), 0);
    }

    #[test]
    fn should_go_on_with_the_last_block_of_a_snapshot() {
        let bench = Bench::new();
        let params = ConsensusParams {
            consensus_version: 4,
            ..ConsensusParams::default()
        };
        let chain = ChainState {
            chain_id: CHAIN.to_string(),
            initial_height: 1,
            last_height: HEIGHT,
            last_block_id: bench.members.commit(HEIGHT).block_id,
            last_block_time: Time(0).into(),
            last_core_chain_locked_height: 1,
            last_validators: bench.members.set.clone(),
            validators: bench.members.set.clone(),
            params,
            last_app_version: 0,
            last_app_hash: Vec::new(),
            last_results_hash: Vec::new(),
            previous: None,
            is_seed_due: false,
        };
        let commit = bench.members.commit(HEIGHT);
        for index in 0..2 {
            bench.stores[index].save_seen_commit(&commit).unwrap();
        }
        bench.waves[0].resume(&chain, true).unwrap();
        assert!(lock(&bench.waves[0].0.state).targets.contains_key(&HEIGHT));
        bench.waves[1].resume(&chain, false).unwrap();
        assert!(lock(&bench.waves[1].0.state).targets.is_empty());

        // What the application said when it ran the block has to agree.
        let (store, wave) = (&bench.stores[1], &bench.waves[1]);
        store.save_response(HEIGHT, &Default::default()).unwrap();
        wave.resume(&chain, false).unwrap();
        assert!(wave.resume(&chain, true).is_err());
    }

    #[test]
    fn should_count_a_member_that_the_block_brought_back() {
        let members = Members::new();
        let mut state = State::new(1, 0);
        let mut target = members.target(HEIGHT);
        target.next = Some(target.validators.clone());
        // An address that differs and a key share that comes only with the block change nothing.
        let back = target.validators.validators.remove(0);
        target.validators.validators[0].node_address = "elsewhere".to_string();
        target.validators.validators[1].public_key = None;
        state.begin(target);
        for member in 0..4 {
            state
                .offer_share(1, members.share(member, HEIGHT), 0)
                .unwrap();
        }
        assert_eq!(settle(&mut state, 0), 4);
        let counted: Vec<_> = state.targets[&HEIGHT].shares.keys().copied().collect();
        assert_eq!(counted, [back.pro_tx_hash, [2; 32], [3; 32], [4; 32]]);
    }

    #[test]
    fn should_keep_the_blocks_of_its_window() {
        let members = Members::new();
        for window in [1, 4] {
            let mut state = State::new(window, 0);
            for height in 1..=9 {
                state.begin(members.target(height));
            }
            let heights: Vec<_> = state.targets.keys().copied().collect();
            assert_eq!(heights, (10 - window..=9).collect::<Vec<_>>());
            state.offer_share(1, members.share(0, 5), 0).unwrap();
            assert_eq!(settle(&mut state, 0), 0);
            state.forget(9 + window);
            assert!(state.targets.is_empty());
        }
    }

    /// Fails twice, and then signs.
    struct Signer {
        key: QuorumKey,
        failures: usize,
        requests: Arc<Mutex<Vec<[u8; 32]>>>,
    }

    impl QuorumSigner for Signer {
        fn sign(&mut self, request: &SigningRequest, _: i64) -> Result<Vec<u8>, SignerError> {
            lock(&self.requests).push(request.sign_hash());
            if self.failures > 0 {
                self.failures -= 1;
                return Err(SignerError::Failed("not now".to_string()));
            }
            Ok(self.key.sign(&request.sign_hash()).to_vec())
        }
    }

    #[derive(Clone, Default)]
    struct Record(Arc<Mutex<Option<SeedRecord>>>);

    impl RecordStore for Record {
        fn load(&mut self) -> io::Result<Option<platform_consensus_safety::Record>> {
            Ok(None)
        }

        fn save(&mut self, _: &platform_consensus_safety::Record) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }

        fn clear(&mut self) -> io::Result<()> {
            Ok(())
        }

        fn load_seeds(&mut self) -> io::Result<Option<SeedRecord>> {
            Ok(lock(&self.0).clone())
        }

        fn save_seeds(&mut self, record: &SeedRecord) -> io::Result<()> {
            *lock(&self.0) = Some(record.clone());
            Ok(())
        }
    }

    /// Hands what is sent to everybody else.
    #[derive(Default)]
    struct Sent(Vec<(String, Sum)>);

    impl Wire for Sent {
        fn send(&mut self, peer: &str, _: u8, message: Sum) -> bool {
            self.0.push((peer.to_string(), message));
            true
        }
    }

    struct Bench {
        members: Members,
        waves: Vec<SeedWave>,
        requests: Arc<Mutex<Vec<[u8; 32]>>>,
        records: Vec<Record>,
        stores: Vec<Store>,
    }

    impl Bench {
        /// The members' waves, and that of a node that is no member.
        fn new() -> Self {
            let members = Members::new();
            let count = members.shares.len() + 1;
            let mut bench = Self {
                members,
                waves: Vec::new(),
                requests: Arc::default(),
                records: (0..count).map(|_| Record::default()).collect(),
                stores: (0..count)
                    .map(|_| Store::new(Arc::new(MemoryDatabase::default())))
                    .collect(),
            };
            bench.waves = (0..count).map(|index| bench.wave(index, 2)).collect();
            bench
        }

        fn wave(&self, index: usize, failures: usize) -> SeedWave {
            let own = self.members.set.validators.get(index);
            let own = own.map(|member| member.pro_tx_hash);
            let guard = own.map(|own| {
                let key = self.members.shares[index].clone();
                let (requests, record) = (self.requests.clone(), self.records[index].clone());
                let mut is_ready = false;
                Box::new(move || {
                    if !std::mem::replace(&mut is_ready, true) {
                        return Err("not yet".to_string());
                    }
                    let signer: Box<dyn QuorumSigner + Send> = Box::new(Signer {
                        key: key.clone(),
                        failures,
                        requests: requests.clone(),
                    });
                    let record: Box<dyn RecordStore + Send> = Box::new(record.clone());
                    Guard::open(record, signer, CHAIN, own, Time(0))
                        .map_err(|error| error.to_string())
                }) as OpenSeedGuard
            });
            SeedWave::new(
                CHAIN.to_string(),
                self.stores[index].clone(),
                Arc::new(Bls),
                Newsroom::default(),
                Box::new(|| ()),
                SEED_WINDOW,
                own,
                guard,
            )
        }

        fn begin(&self, index: usize) {
            let commit = self.members.commit(HEIGHT);
            self.stores[index].save_seen_commit(&commit).unwrap();
            let params = ConsensusParams::default();
            let set = &self.members.set;
            self.waves[index].begin(HEIGHT, &params, set, set).unwrap();
        }

        /// Passes messages around among some nodes until all of them have the seed.
        fn run(&self, nodes: &[usize]) -> Vec<BlockSeed> {
            let at = crate::gossip::PeerRound::at_height(HEIGHT + 1);
            let hash = |index: usize| match self.members.set.validators.get(index) {
                Some(member) => member.pro_tx_hash.to_vec(),
                None => Vec::new(),
            };
            let names: Vec<_> = (0..self.waves.len())
                .map(|index| (index.to_string(), hash(index)))
                .collect();
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                for from in nodes {
                    let mut sent = Sent::default();
                    let others = nodes.iter().filter(|index| *index != from);
                    let peers = others.map(|index| {
                        let (name, hash) = &names[*index];
                        (name.as_str(), hash.as_slice(), &at)
                    });
                    let faults = self.waves[*from].send(peers, &mut sent);
                    assert!(faults.is_empty());
                    for (to, message) in sent.0 {
                        let to = &self.waves[to.parse::<usize>().unwrap()];
                        let peer = (*from as u64, names[*from].0.as_str());
                        to.receive(peer, &message).unwrap();
                    }
                }
                let seeds = nodes
                    .iter()
                    .map(|index| self.stores[*index].block_seed(HEIGHT));
                let seeds: Vec<_> = seeds.filter_map(Result::unwrap).collect();
                if seeds.len() == nodes.len() {
                    return seeds;
                }
                assert!(Instant::now() < deadline, "{} seeds", seeds.len());
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            self.waves.iter().for_each(SeedWave::close);
        }
    }

    #[test]
    fn should_get_one_seed_although_signers_fail_and_a_member_is_away() {
        let bench = Bench::new();
        let nodes = [0, 1, 3, 4];
        nodes.iter().for_each(|index| bench.begin(*index));
        let seeds = bench.run(&nodes);
        let expected = bench.members.key.sign(&bench.members.sign_hash(HEIGHT));
        assert!(seeds.iter().all(|seed| seed.signature == expected));
        let sign_hash = bench.members.sign_hash(HEIGHT);
        let requests = lock(&bench.requests).clone();
        assert!(requests.len() >= 9 && requests.iter().all(|request| *request == sign_hash));
        // One that comes later gets the seed from the others, who send no shares any more.
        bench.begin(2);
        let seeds = bench.run(&[0, 1, 2, 3, 4]);
        assert!(seeds.iter().all(|seed| seed.signature == expected));
    }

    type Entries = Vec<(Vec<u8>, Vec<u8>)>;

    /// Writes nothing while it is full.
    #[derive(Default)]
    struct Disk {
        database: MemoryDatabase,
        is_full: AtomicBool,
    }

    impl Database for Disk {
        fn get(&self, key: &[u8]) -> io::Result<Option<Vec<u8>>> {
            self.database.get(key)
        }

        fn write(&self, batch: Batch, is_synced: bool) -> io::Result<()> {
            match self.is_full.load(Ordering::Relaxed) {
                true => Err(io::Error::other("the disk is full")),
                false => self.database.write(batch, is_synced),
            }
        }

        fn scan(&self, from: &[u8], to: &[u8], count: usize) -> io::Result<Entries> {
            self.database.scan(from, to, count)
        }

        fn scan_back(&self, from: &[u8], to: &[u8], count: usize) -> io::Result<Entries> {
            self.database.scan_back(from, to, count)
        }
    }

    #[test]
    fn should_not_take_a_seed_for_known_that_is_not_on_disk() {
        let mut bench = Bench::new();
        let disk = Arc::new(Disk::default());
        bench.stores[4] = Store::new(disk.clone());
        bench.waves[4].close();
        bench.waves[4] = bench.wave(4, 0);
        bench.begin(4);
        let seed = BlockSeed {
            height: HEIGHT,
            signature: bench.members.key.sign(&bench.members.sign_hash(HEIGHT)),
        };
        let shared = &bench.waves[4].0;
        let is_known = || lock(&shared.state).targets[&HEIGHT].seed.is_some();
        disk.is_full.store(true, Ordering::Relaxed);
        assert!(!shared.learn(&seed) && !is_known());
        disk.is_full.store(false, Ordering::Relaxed);
        assert!(shared.learn(&seed) && is_known());
        assert_eq!(bench.stores[4].block_seed(HEIGHT).unwrap(), Some(seed));
    }

    #[test]
    fn should_sign_again_after_a_restart_in_the_middle() {
        let mut bench = Bench::new();
        // These two are not enough. They signed, or were about to, when they stop.
        for index in [0, 1] {
            bench.begin(index);
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        while lock(&bench.requests).len() < 6 {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        for index in [0, 1] {
            bench.waves[index].close();
            bench.waves[index] = bench.wave(index, 0);
        }
        let nodes = [0, 1, 2];
        nodes.iter().for_each(|index| bench.begin(*index));
        let seeds = bench.run(&nodes);
        let expected = bench.members.key.sign(&bench.members.sign_hash(HEIGHT));
        assert!(seeds.iter().all(|seed| seed.signature == expected));
        let record = lock(&bench.records[0].0).clone().unwrap();
        assert_eq!(record.signed.len(), 1);
    }
}
