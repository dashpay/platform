//! The incoming credit watch's decisions: a pure state machine over the stream's events and
//! the stores' answers. See the [module documentation](super#resume-heights-and-gaps).

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Debug;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dash_sdk::dash_platform_queries::subscriptions::{
    identity_credit, IdentityCreditKind, DEFAULT_REPLAY_BLOCKS, MAX_FILTERS,
    MAX_IDENTITIES_PER_FILTER,
};
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::dpp::version::PlatformVersion;
use dash_sdk::platform::subscriptions::StateTransitionEvent;
use tokio::time::Instant;

use crate::changeset::{IncomingCreditChangeSet, IncomingCreditEntry, IncomingCreditGap, Merge};

/// How long the watch waits before it reads which identities the wallets hold again, when
/// there is nothing to stream.
pub(super) const RECHECK_INTERVAL: Duration = Duration::from_secs(15);

/// First wait after a subscription could not be opened or ended without progress, and after a
/// wallet's write was not durable; doubles each time, up to [`MAX_BACKOFF`].
pub(super) const FIRST_BACKOFF: Duration = Duration::from_secs(5);

/// Longest wait between attempts.
pub(super) const MAX_BACKOFF: Duration = Duration::from_secs(600);

/// Shortest time between two raises of one wallet's resume heights while no row came.
pub(super) const RAISE_INTERVAL: Duration = Duration::from_secs(60);

/// How far below the proved tip the replay window starts: under the [`DEFAULT_REPLAY_BLOCKS`] a
/// node replays by default, leaving room for the tip to move and for a node that keeps fewer.
pub(super) const REPLAY_BLOCKS: u64 = 45_000;

/// Refusals for want of the heights (`FailedPrecondition`) at one start inside the replay
/// window after which the nodes are taken not to serve it, when they span at least
/// [`MIN_STRIKE_SPAN`].
pub(super) const MAX_STRIKES: u32 = 3;

/// Shortest time the strikes at one start must span.
pub(super) const MIN_STRIKE_SPAN: Duration = Duration::from_secs(900);

/// Most identities one subscription watches: the rest are left out.
pub(super) const MAX_WATCHED_IDENTITIES: usize = MAX_FILTERS * MAX_IDENTITIES_PER_FILTER;

/// A wallet generation: what the watch keys its state by. A wallet removed and registered
/// again under its id is another generation, which starts fresh.
pub(super) trait Generation: Ord + Clone + Debug {}

/// Which wallet generations hold each watched identity.
pub(super) type Watched<G> = BTreeMap<Identifier, BTreeSet<G>>;

/// Every registered wallet generation, with every identity it holds and that identity's
/// incarnation: how many times its wallet's identity manager removed it
/// (`IdentityManager::removals_of`), read under the wallet manager's lock. An identity removed
/// and added again is another incarnation, whose state starts fresh.
pub(super) type Held<G> = BTreeMap<G, BTreeMap<Identifier, u64>>;

/// At most [`MAX_WATCHED_IDENTITIES`] identities, the lowest ids. It drives the subscription,
/// the placements and the raises alike; an identity left out keeps its height.
pub(super) fn capped<G>(mut watched: Watched<G>) -> Watched<G> {
    if let Some(first_left_out) = watched.keys().nth(MAX_WATCHED_IDENTITIES).copied() {
        watched.split_off(&first_left_out);
    }
    watched
}

/// The resume heights the host keeps, per wallet generation, as the load or a registration read
/// them before the generation was published. A generation seen for the first time takes its
/// own; each identity takes its height when the generation first holds it, at its first
/// incarnation only: one removed since is new.
pub(super) type HostHeights<G> = Arc<Mutex<BTreeMap<G, BTreeMap<Identifier, u64>>>>;

/// Why a subscription could not be opened or ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Failure {
    /// Its start is behind the replay window of the node that answered (`OutOfRange`).
    BehindWindow,
    /// Every node was passed over for not serving the heights (`FailedPrecondition`: a
    /// block it does not hold, a start ahead of its tip, a block it cannot decode).
    HeightsUnavailable,
    /// Anything else: waited out.
    Other,
}

/// The rows `event` adds: one per generation in `watched` that holds the identity it
/// transfers to. Nothing for a top-up, or when the proved transition credits no watched
/// identity, whatever the node said. Whoever sent it: the reader hides the user's own.
pub(super) fn on_match<G: Generation>(
    watched: &Watched<G>,
    event: &StateTransitionEvent,
) -> BTreeMap<G, IncomingCreditEntry> {
    let mut rows = BTreeMap::new();
    let Some(credit) = identity_credit(&event.state_transition) else {
        return rows;
    };
    let sender = match credit.kind {
        IdentityCreditKind::CreditTransfer { sender, .. } => sender,
        IdentityCreditKind::TopUpFromAssetLock
        | IdentityCreditKind::TopUpFromAddresses
        | IdentityCreditKind::TopUpFromShieldedPool => return rows,
    };
    let Some(generations) = watched.get(&credit.identity_id) else {
        return rows;
    };
    // The block's version says what Drive credited; one this build does not know, no amount.
    let amount = PlatformVersion::get(event.protocol_version)
        .ok()
        .and_then(|version| credit.credited_amount(version));
    let entry = IncomingCreditEntry {
        identity_id: credit.identity_id,
        state_transition_hash: event.state_transition_hash,
        block_height: event.block_height,
        block_time_ms: event.block_time_ms,
        sender,
        amount,
    };
    for generation in generations {
        rows.insert(generation.clone(), entry.clone());
    }
    rows
}

/// A generation's write waiting for its store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Write {
    /// Resume heights moved to a start, with the gaps they skip.
    Placement(IncomingCreditChangeSet),
    /// A row.
    Rows(IncomingCreditChangeSet),
    /// A raise of resume heights past rows already durable.
    Raise(IncomingCreditChangeSet),
}

impl Write {
    fn changeset(&self) -> &IncomingCreditChangeSet {
        match self {
            Write::Placement(changeset) | Write::Rows(changeset) | Write::Raise(changeset) => {
                changeset
            }
        }
    }

    fn changeset_mut(&mut self) -> &mut IncomingCreditChangeSet {
        match self {
            Write::Placement(changeset) | Write::Rows(changeset) | Write::Raise(changeset) => {
                changeset
            }
        }
    }

    fn is_placement(&self) -> bool {
        match self {
            Write::Placement(_) => true,
            Write::Rows(_) | Write::Raise(_) => false,
        }
    }
}

/// A pending write and its number, which a store's answer names.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Queued {
    seq: u64,
    write: Write,
}

/// One wallet generation's state.
#[derive(Debug)]
struct GenerationState {
    /// The host's heights not taken yet, each for an identity the generation has not held
    /// yet; taken once, by the identity's first incarnation. They go with the generation.
    seed: BTreeMap<Identifier, u64>,
    /// The durable height each identity resumes from.
    heights: BTreeMap<Identifier, u64>,
    /// The last checkpoint at which the generation had no write waiting: every credit through
    /// it has a durable row. Where a raise or a gap starts from, never a subscription's start.
    scanned: BTreeMap<Identifier, u64>,
    /// The rows pending or stored since recording was turned on, by key: one sent again makes
    /// no write. Nothing else drops a row, its height included: below a resume height a row
    /// can still be new (in a gap, or left out by the node that scanned its block). It holds
    /// one key per distinct proved transfer the generation was sent, however often: a node
    /// cannot make one up, so its size is bounded by what the chain holds.
    recorded: BTreeSet<(Identifier, [u8; 32])>,
    /// Rows the generation was sent proved and dropped without a durable row, at or above
    /// their identity's durable height, with their block height. No checkpoint takes `scanned`
    /// to such a block, so no raise passes it, whichever node serves the stream, until the row
    /// is durable or a placement's gap covers it. A row below the durable height is not owed:
    /// it comes again only if a lower start covers it.
    owed: BTreeMap<(Identifier, [u8; 32]), u64>,
    /// The write not durable yet. The driver stores each write before it reads the next
    /// stream event, so there is at most one: a row or a raise whose store failed is dropped
    /// and the generation streamed again from its durable heights after its backoff, and a
    /// placement whose store failed is kept and retried as it was made.
    pending: Option<Queued>,
    /// A store of the pending write is on its way to the driver.
    store_pending: bool,
    backoff: Duration,
    retry_at: Option<Instant>,
    /// Rows became durable since the last raise.
    rows_since_raise: bool,
    /// When the next raise may be tried, stamped at each attempt.
    next_raise_at: Option<Instant>,
}

impl GenerationState {
    fn new(seed: BTreeMap<Identifier, u64>) -> Self {
        Self {
            seed,
            heights: BTreeMap::new(),
            scanned: BTreeMap::new(),
            recorded: BTreeSet::new(),
            owed: BTreeMap::new(),
            pending: None,
            store_pending: false,
            backoff: FIRST_BACKOFF,
            retry_at: None,
            rows_since_raise: false,
            next_raise_at: None,
        }
    }

    /// Streamed: no placement waiting, and no store failed whose backoff is still running.
    fn streamable(&self) -> bool {
        self.retry_at.is_none()
            && !self
                .pending
                .as_ref()
                .is_some_and(|queued| queued.write.is_placement())
    }

    /// Drop a pending row or raise: a stream that scans its block sends the row again. A
    /// pending placement stays. Whether one was dropped.
    fn drop_pending_rows(&mut self) -> bool {
        let Some(queued) = self.pending.take_if(|queued| !queued.write.is_placement()) else {
            return false;
        };
        for entry in &queued.write.changeset().entries {
            self.recorded.remove(&entry.key());
            self.owe(entry);
        }
        // A raise that did not land is tried at the next checkpoint, not an interval later.
        if matches!(queued.write, Write::Raise(_)) {
            self.next_raise_at = None;
        }
        self.store_pending = false;
        true
    }

    /// `entry` was seen proved and has no durable row: owed, unless it lies below its
    /// identity's durable height.
    fn owe(&mut self, entry: &IncomingCreditEntry) {
        if self
            .heights
            .get(&entry.identity_id)
            .is_some_and(|held| entry.block_height < *held)
        {
            return;
        }
        self.owed.insert(entry.key(), entry.block_height);
        let below = entry.block_height.saturating_sub(1);
        if let Some(scanned) = self.scanned.get_mut(&entry.identity_id) {
            *scanned = (*scanned).min(below);
        }
    }

    /// The highest checkpoint `identity` may take as scanned: below its lowest owed row.
    fn scan_limit(&self, identity: &Identifier) -> u64 {
        self.owed
            .range((*identity, [0; 32])..=(*identity, [u8::MAX; 32]))
            .map(|(_, height)| height.saturating_sub(1))
            .min()
            .unwrap_or(u64::MAX)
    }

    /// Forget every identity the generation no longer holds: its heights, its scanned
    /// checkpoint and its part of the pending write. One added again is new. Whether the
    /// pending write went.
    fn keep_only(&mut self, identities: &BTreeSet<Identifier>) -> bool {
        self.heights
            .retain(|identity, _| identities.contains(identity));
        self.scanned
            .retain(|identity, _| identities.contains(identity));
        self.recorded
            .retain(|(identity, _)| identities.contains(identity));
        self.owed
            .retain(|(identity, _), _| identities.contains(identity));
        if let Some(queued) = &mut self.pending {
            let changeset = queued.write.changeset_mut();
            changeset
                .entries
                .retain(|entry| identities.contains(&entry.identity_id));
            changeset
                .resume_heights
                .retain(|identity, _| identities.contains(identity));
            changeset
                .gaps
                .retain(|gap| identities.contains(&gap.identity_id));
        }
        // A write left with nothing goes: an answer to its store names it and is then
        // ignored, and its store and retry go with it.
        let head_went = self
            .pending
            .take_if(|queued| queued.write.changeset().is_empty())
            .is_some();
        if head_went {
            self.store_pending = false;
            self.retry_at = None;
        }
        head_went
    }

    /// The first height not covered by durable rows.
    fn covered_to(&self, identity: &Identifier) -> Option<u64> {
        let scanned_next = self
            .scanned
            .get(identity)
            .map(|height| height.saturating_add(1));
        self.heights.get(identity).copied().max(scanned_next)
    }
}

/// What the driver tells the machine.
#[derive(Debug)]
pub(super) enum Event<G> {
    /// Start over with the identities the wallets hold now ([`capped`]), and every registered
    /// wallet generation with every identity it holds (not capped).
    Start { watched: Watched<G>, held: Held<G> },
    /// Recording was turned off.
    Disabled,
    /// The driver reached a [`Action::Restart`].
    Restart,
    /// The height after the proved tip, or `None` when it could not be read.
    Tip(Option<u64>),
    /// The subscription opened at `from`, or failed to.
    Opened {
        from: Option<u64>,
        result: Result<(), Failure>,
    },
    /// A checkpoint of the open subscription.
    Checkpoint(u64),
    /// A transition of the open subscription.
    Match(Box<StateTransitionEvent>),
    /// The subscription opened at `from` ended.
    Ended { from: Option<u64>, failure: Failure },
    /// The answer to the store of `generation`'s write `seq`. `absent`: identities the store
    /// found the generation no longer holds, or holds under another incarnation than
    /// [`Machine::incarnations`] says, whose parts it left out; their state goes, and the next
    /// read of the wallets takes one held again as new.
    Stored {
        generation: G,
        seq: u64,
        durable: bool,
        absent: Vec<Identifier>,
    },
    /// A generation's retry time came.
    Due,
}

/// What the machine asks the driver to do, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Action<G> {
    /// Read the proved tip; answered by [`Event::Tip`].
    ReadTip,
    /// Open a subscription on `identities` from `from`; answered by [`Event::Opened`].
    Open {
        from: Option<u64>,
        identities: Vec<Identifier>,
    },
    /// Store `generation`'s write `seq` durably, refused when it is no longer the wallet's
    /// current generation; answered by [`Event::Stored`]. `changeset` is the write as it was
    /// queued: the driver stores what [`Machine::head_write`] holds when it runs the store.
    Store {
        generation: G,
        seq: u64,
        changeset: IncomingCreditChangeSet,
    },
    /// Wait, unless a store's answer asks to restart, then read the identities again and
    /// answer [`Event::Start`].
    Wait(Duration),
    /// Close the open subscription, if any.
    Close,
    /// Answer [`Event::Restart`]: the subscription is opened again once, with what the writes
    /// before it left streamable.
    Restart,
}

/// Why the tip is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TipFor {
    /// Identities without a durable height need a start.
    Start,
    /// The subscription opened at `from` was refused: the proved tip decides what that says.
    Refused { kind: Failure, from: Option<u64> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase<G> {
    Idle,
    Waiting,
    ReadingTip(TipFor),
    Opening {
        from: Option<u64>,
        streamed: Watched<G>,
    },
    Streaming {
        from: Option<u64>,
        streamed: Watched<G>,
    },
}

/// The watch's state machine. See the [module documentation](super#resume-heights-and-gaps).
#[derive(Debug)]
pub(super) struct Machine<G> {
    host_heights: HostHeights<G>,
    /// The identities the wallets hold, capped.
    watched: Watched<G>,
    /// Every registered generation, with the identities it holds.
    held: Held<G>,
    generations: BTreeMap<G, GenerationState>,
    phase: Phase<G>,
    /// A [`Action::Restart`] is on its way to the driver.
    restart_queued: bool,
    /// Strikes at one start: the start, their count, the first one's time. Only progress and
    /// turning off clear them.
    strikes: Option<(u64, u32, Instant)>,
    /// A refusal with every streamed height above the proved tip was logged since the last
    /// progress.
    above_tip_logged: bool,
    /// A refused or failed subscription was logged since the last progress.
    refusal_logged: bool,
    /// The generations whose placement of this round has not been answered: the restart waits
    /// for them.
    placing: Option<BTreeSet<G>>,
    /// The next write's number.
    next_seq: u64,
    backoff: Duration,
}

impl<G: Generation> Machine<G> {
    pub(super) fn new(host_heights: HostHeights<G>) -> Self {
        Self {
            host_heights,
            watched: Watched::new(),
            held: BTreeMap::new(),
            generations: BTreeMap::new(),
            phase: Phase::Idle,
            restart_queued: false,
            strikes: None,
            above_tip_logged: false,
            refusal_logged: false,
            placing: None,
            next_seq: 0,
            backoff: FIRST_BACKOFF,
        }
    }

    /// Whether `watched` and `held` are what the machine watches now.
    pub(super) fn watches(&self, watched: &Watched<G>, held: &Held<G>) -> bool {
        self.watched == *watched && self.held == *held
    }

    /// When a generation's retry is due.
    pub(super) fn next_due(&self) -> Option<Instant> {
        self.generations
            .values()
            .filter_map(|state| state.retry_at)
            .min()
    }

    /// The incarnation of each identity `generation` holds, as the last read of the wallets saw
    /// it: a store writes for an identity only while it is still that one.
    pub(super) fn incarnations(&self, generation: &G) -> BTreeMap<Identifier, u64> {
        self.held.get(generation).cloned().unwrap_or_default()
    }

    /// The durable height `generation` resumes `identity` from.
    pub(super) fn held(&self, generation: &G, identity: &Identifier) -> Option<u64> {
        self.generations
            .get(generation)
            .and_then(|state| state.heights.get(identity))
            .copied()
    }

    /// `generation`'s write `seq` as it is now, while it is the first; `None` once it went.
    pub(super) fn head_write(&self, generation: &G, seq: u64) -> Option<IncomingCreditChangeSet> {
        self.generations
            .get(generation)
            .and_then(|state| state.pending.as_ref())
            .filter(|head| head.seq == seq)
            .map(|head| head.write.changeset().clone())
    }

    /// The number of `generation`'s first write.
    #[cfg(test)]
    pub(super) fn head_seq(&self, generation: &G) -> Option<u64> {
        self.generations
            .get(generation)
            .and_then(|state| state.pending.as_ref())
            .map(|queued| queued.seq)
    }

    /// The write `generation` has waiting.
    #[cfg(test)]
    pub(super) fn pending(&self, generation: &G) -> Option<Write> {
        self.generations
            .get(generation)
            .and_then(|state| state.pending.as_ref())
            .map(|queued| queued.write.clone())
    }

    /// The actions `event` gives at `now`.
    pub(super) fn on(&mut self, event: Event<G>, now: Instant) -> Vec<Action<G>> {
        let mut actions = VecDeque::new();
        match event {
            Event::Start { watched, held } => {
                self.watched = watched;
                self.generations
                    .retain(|generation, _| held.contains_key(generation));
                let mut host = self.host_heights.lock().unwrap_or_else(|e| e.into_inner());
                for (generation, identities) in &held {
                    // The state of an identity no longer held, or held under another
                    // incarnation than the one it was kept for, goes: held again, it is new.
                    let kept = self.held.get(generation);
                    let same: BTreeSet<Identifier> = identities
                        .iter()
                        .filter(|(identity, incarnation)| {
                            kept.and_then(|kept| kept.get(*identity)) == Some(*incarnation)
                        })
                        .map(|(identity, _)| *identity)
                        .collect();
                    let state = match self.generations.entry(generation.clone()) {
                        Entry::Vacant(vacant) => {
                            let seed = host.remove(vacant.key()).unwrap_or_default();
                            vacant.insert(GenerationState::new(seed))
                        }
                        Entry::Occupied(occupied) => {
                            let state = occupied.into_mut();
                            state.keep_only(&same);
                            state
                        }
                    };
                    // An identity the generation holds for the first time takes the host's
                    // height once, at its first incarnation only: one removed since is new. A
                    // re-registered wallet finds its identities again later, so the seed waits.
                    for (identity, incarnation) in identities {
                        if same.contains(identity) {
                            continue;
                        }
                        if let Some(height) = state.seed.remove(identity) {
                            if *incarnation == 0 {
                                state.heights.insert(*identity, height);
                            }
                        }
                    }
                    // The driver dropped what it had not done. A row or raise goes: the
                    // restart streams it again when its start is at or below the row's block,
                    // as it is unless the row was first served below its durable height. A
                    // placement is re-armed below.
                    state.drop_pending_rows();
                    state.store_pending = false;
                }
                drop(host);
                self.held = held;
                // Strikes stay: they belong to a start, which a fresh read does not change.
                self.restart_queued = false;
                self.placing = None;
                self.restart(&mut actions);
            }
            Event::Disabled => {
                for state in self.generations.values_mut() {
                    // What was dropped stays owed, and what was scanned stays: a row seen
                    // proved is not passed when recording is on again.
                    state.drop_pending_rows();
                    state.pending = None;
                    state.recorded.clear();
                    state.store_pending = false;
                    state.retry_at = None;
                    state.backoff = FIRST_BACKOFF;
                }
                self.strikes = None;
                self.above_tip_logged = false;
                self.refusal_logged = false;
                self.restart_queued = false;
                self.placing = None;
                self.backoff = FIRST_BACKOFF;
                self.phase = Phase::Idle;
                actions.push_back(Action::Close);
            }
            Event::Restart => {
                self.restart_queued = false;
                self.restart(&mut actions);
            }
            Event::Tip(tip_next) => self.on_tip(tip_next, now, &mut actions),
            Event::Opened { from, result } => self.on_opened(from, result, &mut actions),
            Event::Ended { from, failure } => match &self.phase {
                Phase::Streaming {
                    from: open_from, ..
                } if *open_from == from => {
                    actions.push_back(Action::Close);
                    self.failed(from, failure, &mut actions);
                }
                Phase::Streaming { .. }
                | Phase::Idle
                | Phase::Waiting
                | Phase::ReadingTip(_)
                | Phase::Opening { .. } => {}
            },
            Event::Checkpoint(height) => self.on_checkpoint(height, now, &mut actions),
            Event::Match(event) => self.on_match(&event, &mut actions),
            Event::Stored {
                generation,
                seq,
                durable,
                absent,
            } => {
                for identity in &absent {
                    self.on_forget(&generation, identity, &mut actions);
                }
                self.on_stored(&generation, seq, durable, now, &mut actions)
            }
            Event::Due => self.on_due(now, &mut actions),
        }
        self.rearm(&mut actions);
        actions.into()
    }

    /// The invariant every event restores: a pending write has a store on its way or a retry
    /// time.
    fn rearm(&mut self, actions: &mut VecDeque<Action<G>>) {
        for (generation, state) in &mut self.generations {
            if state.store_pending || state.retry_at.is_some() {
                continue;
            }
            if let Some(head) = &state.pending {
                state.store_pending = true;
                actions.push_back(Action::Store {
                    generation: generation.clone(),
                    seq: head.seq,
                    changeset: head.write.changeset().clone(),
                });
            }
        }
    }

    /// Ask the driver to restart once the actions before it are done; coalesced.
    fn request_restart(&mut self, actions: &mut VecDeque<Action<G>>) {
        // A placement round restarts once, when its last placement is answered.
        if self.placing.is_some() {
            return;
        }
        if !self.restart_queued {
            self.restart_queued = true;
            actions.push_back(Action::Restart);
        }
    }

    fn wait(&mut self, delay: Duration, actions: &mut VecDeque<Action<G>>) {
        self.phase = Phase::Waiting;
        actions.push_back(Action::Close);
        actions.push_back(Action::Wait(delay));
    }

    fn back_off(&mut self, actions: &mut VecDeque<Action<G>>) {
        let delay = self.backoff;
        self.backoff = self.backoff.saturating_mul(2).min(MAX_BACKOFF);
        self.wait(delay, actions);
    }

    /// The watched identities of the generations that are streamed.
    fn streamable(&self) -> Watched<G> {
        self.watched
            .iter()
            .filter_map(|(identity, generations)| {
                let generations: BTreeSet<G> = generations
                    .iter()
                    .filter(|generation| {
                        self.generations
                            .get(*generation)
                            .is_some_and(GenerationState::streamable)
                    })
                    .cloned()
                    .collect();
                (!generations.is_empty()).then_some((*identity, generations))
            })
            .collect()
    }

    fn needs_start(&self, streamed: &Watched<G>) -> bool {
        streamed.iter().any(|(identity, generations)| {
            generations
                .iter()
                .any(|generation| self.held(generation, identity).is_none())
        })
    }

    /// Place what needs a start, then open; or wait when nothing is streamable.
    fn restart(&mut self, actions: &mut VecDeque<Action<G>>) {
        actions.push_back(Action::Close);
        let streamed = self.streamable();
        if streamed.is_empty() {
            self.wait(RECHECK_INTERVAL, actions);
        } else if self.needs_start(&streamed) {
            self.phase = Phase::ReadingTip(TipFor::Start);
            actions.push_back(Action::ReadTip);
        } else {
            let from = self.lowest_height(&streamed);
            actions.push_back(Action::Open {
                from,
                identities: streamed.keys().copied().collect(),
            });
            self.phase = Phase::Opening { from, streamed };
        }
    }

    /// The lowest durable height of the identities of `streamed`.
    fn lowest_height(&self, streamed: &Watched<G>) -> Option<u64> {
        streamed
            .iter()
            .flat_map(|(identity, generations)| {
                generations
                    .iter()
                    .filter_map(move |generation| self.held(generation, identity))
            })
            .min()
    }

    /// What moves to `target` the identities of `streamed` that `moves` picks by their durable
    /// height and that are not there yet, with the heights not covered by durable rows as a
    /// gap. A gap that covers no block is left out.
    fn place(
        &self,
        streamed: &Watched<G>,
        target: u64,
        moves: impl Fn(Option<u64>) -> bool,
    ) -> BTreeMap<G, IncomingCreditChangeSet> {
        let mut changes: BTreeMap<G, IncomingCreditChangeSet> = BTreeMap::new();
        for (identity, generations) in streamed {
            for generation in generations {
                let Some(state) = self.generations.get(generation) else {
                    continue;
                };
                let held = state.heights.get(identity).copied();
                if !moves(held) || held.is_some_and(|held| held >= target) {
                    continue;
                }
                let changeset = changes.entry(generation.clone()).or_default();
                changeset.raise_resume_height(*identity, target);
                let from_height = state.covered_to(identity);
                if from_height.unwrap_or(1) < target {
                    changeset.record_gap(IncomingCreditGap {
                        identity_id: *identity,
                        from_height,
                        to_height: target,
                    });
                }
            }
        }
        changes
    }

    /// Make `write` `generation`'s pending write; [`Self::rearm`] stores it. Whether it was
    /// taken: never over a write still pending.
    fn enqueue(&mut self, generation: &G, write: Write, actions: &mut VecDeque<Action<G>>) -> bool {
        let Some(state) = self.generations.get_mut(generation) else {
            return false;
        };
        if state.pending.is_some() {
            return false;
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        let was_streamable = state.streamable();
        state.pending = Some(Queued { seq, write });
        if was_streamable && !state.streamable() {
            self.request_restart(actions);
        }
        true
    }

    /// Take `generation` out of the open subscription: no checkpoint raises its heights and
    /// no transition writes its rows until a restart opens one with it again.
    fn leave_stream(&mut self, generation: &G) {
        if let Phase::Opening { streamed, .. } | Phase::Streaming { streamed, .. } = &mut self.phase
        {
            streamed.retain(|_, generations| {
                generations.remove(generation);
                !generations.is_empty()
            });
        }
    }

    fn on_tip(&mut self, tip_next: Option<u64>, now: Instant, actions: &mut VecDeque<Action<G>>) {
        let reason = match self.phase {
            Phase::ReadingTip(reason) => reason,
            Phase::Idle | Phase::Waiting | Phase::Opening { .. } | Phase::Streaming { .. } => {
                return
            }
        };
        let Some(tip_next) = tip_next else {
            self.back_off(actions);
            return;
        };
        let window = tip_next.saturating_sub(REPLAY_BLOCKS).max(1);
        let streamed = self.streamable();
        let changes = match reason {
            TipFor::Start => self.place(&streamed, window, |held| held.is_none()),
            TipFor::Refused { kind, from } => {
                self.refused(kind, from, tip_next, window, &streamed, now)
            }
        };
        if changes.is_empty() {
            match reason {
                // Nothing needed a start after all.
                TipFor::Start => self.restart(actions),
                TipFor::Refused { .. } => self.back_off(actions),
            }
            return;
        }
        self.phase = Phase::Idle;
        // One restart, once every placement stored now is answered.
        self.placing = Some(BTreeSet::new());
        let mut placing = BTreeSet::new();
        for (generation, changeset) in changes {
            if self.enqueue(&generation, Write::Placement(changeset), actions) {
                placing.insert(generation);
            }
        }
        if placing.is_empty() {
            self.placing = None;
            self.request_restart(actions);
        } else {
            self.placing = Some(placing);
        }
    }

    /// What the refusal of the subscription opened at `from` moves, decided by the proved
    /// tip and the lowest durable height streamed; a node's refusal alone is not evidence.
    /// Nothing to store: the caller backs off.
    fn refused(
        &mut self,
        kind: Failure,
        from: Option<u64>,
        tip_next: u64,
        window: u64,
        streamed: &Watched<G>,
        now: Instant,
    ) -> BTreeMap<G, IncomingCreditChangeSet> {
        let Some(lowest) = self.lowest_height(streamed) else {
            return BTreeMap::new();
        };
        // Further behind the proved tip than any node replays by default.
        let behind =
            |height: u64| height.saturating_add(DEFAULT_REPLAY_BLOCKS) < tip_next.saturating_sub(1);
        // Above the newest tip the proved read shows: the read may be old, a node may refuse
        // what it should serve, or the chain was reset. Nothing durable changes, and the
        // start is tried again.
        if lowest > tip_next {
            if !self.above_tip_logged {
                self.above_tip_logged = true;
                tracing::warn!(
                    resume_height = lowest,
                    tip = tip_next.saturating_sub(1),
                    "an incoming credit subscription was refused with every resume height above \
                     the newest proved tip read; nothing is written, and it is retried (after a \
                     chain reset the host can clear its heights and load again)"
                );
            }
            return BTreeMap::new();
        }
        if behind(lowest) {
            return self.place(streamed, window, |held| held.is_some_and(behind));
        }
        match kind {
            // One node can claim this of any start: a start inside the window is waited out.
            Failure::BehindWindow | Failure::Other => BTreeMap::new(),
            // A strike only at the start that was refused: `lowest` may have changed since.
            Failure::HeightsUnavailable => {
                if from != Some(lowest) {
                    return BTreeMap::new();
                }
                self.strike(lowest, now);
                if self.strikes_exhausted(now) {
                    self.place(streamed, tip_next, |held| held == Some(lowest))
                } else {
                    BTreeMap::new()
                }
            }
        }
    }

    /// A strike at `from`: a different start begins a new count.
    fn strike(&mut self, from: u64, now: Instant) {
        self.strikes = Some(match self.strikes {
            Some((at, count, first)) if at == from => (at, count + 1, first),
            Some(_) | None => (from, 1, now),
        });
    }

    fn strikes_exhausted(&self, now: Instant) -> bool {
        self.strikes.is_some_and(|(_, count, first)| {
            count >= MAX_STRIKES && now.duration_since(first) >= MIN_STRIKE_SPAN
        })
    }

    fn on_opened(
        &mut self,
        from: Option<u64>,
        result: Result<(), Failure>,
        actions: &mut VecDeque<Action<G>>,
    ) {
        let streamed = match &self.phase {
            Phase::Opening {
                from: open_from,
                streamed,
            } if *open_from == from => streamed.clone(),
            Phase::Opening { .. }
            | Phase::Idle
            | Phase::Waiting
            | Phase::ReadingTip(_)
            | Phase::Streaming { .. } => return,
        };
        match result {
            Ok(()) => self.phase = Phase::Streaming { from, streamed },
            Err(failure) => self.failed(from, failure, actions),
        }
    }

    fn failed(&mut self, from: Option<u64>, failure: Failure, actions: &mut VecDeque<Action<G>>) {
        if !self.refusal_logged {
            self.refusal_logged = true;
            tracing::warn!(
                ?failure,
                ?from,
                "incoming credit subscription could not go on; retrying"
            );
        }
        match failure {
            Failure::BehindWindow | Failure::HeightsUnavailable => {
                self.phase = Phase::ReadingTip(TipFor::Refused {
                    kind: failure,
                    from,
                });
                actions.push_back(Action::ReadTip);
            }
            Failure::Other => self.back_off(actions),
        }
    }

    fn on_checkpoint(&mut self, height: u64, now: Instant, actions: &mut VecDeque<Action<G>>) {
        let (from, streamed) = match &self.phase {
            Phase::Streaming { from, streamed } => (*from, streamed.clone()),
            Phase::Idle | Phase::Waiting | Phase::ReadingTip(_) | Phase::Opening { .. } => return,
        };
        // The opening checkpoint, below the start, says nothing of the start.
        if from.is_some_and(|from| height < from) {
            return;
        }
        self.backoff = FIRST_BACKOFF;
        self.strikes = None;
        self.refusal_logged = false;
        self.above_tip_logged = false;
        let generations: BTreeSet<G> = streamed.values().flatten().cloned().collect();
        for generation in generations {
            let held = self.held.get(&generation).cloned().unwrap_or_default();
            let Some(state) = self.generations.get_mut(&generation) else {
                continue;
            };
            if state.pending.is_some() {
                continue;
            }
            let mut raise = IncomingCreditChangeSet::default();
            for (identity, holders) in &streamed {
                if !holders.contains(&generation) || !held.contains_key(identity) {
                    continue;
                }
                let limit = state.scan_limit(identity);
                let scanned = state.scanned.entry(*identity).or_insert(height);
                *scanned = (*scanned).max(height).min(limit);
                let resume = scanned.saturating_add(1);
                if state
                    .heights
                    .get(identity)
                    .is_none_or(|held| resume > *held)
                {
                    raise.raise_resume_height(*identity, resume);
                }
            }
            if !state.rows_since_raise && state.next_raise_at.is_some_and(|at| now < at) {
                continue;
            }
            state.next_raise_at = Some(now + RAISE_INTERVAL);
            state.rows_since_raise = false;
            if !raise.resume_heights.is_empty() {
                self.enqueue(&generation, Write::Raise(raise), actions);
            }
        }
    }

    fn on_match(&mut self, event: &StateTransitionEvent, actions: &mut VecDeque<Action<G>>) {
        let rows = match &self.phase {
            Phase::Streaming { streamed, .. } => on_match(streamed, event),
            Phase::Idle | Phase::Waiting | Phase::ReadingTip(_) | Phase::Opening { .. } => return,
        };
        for (generation, row) in rows {
            if !self.holds(&generation, &row.identity_id) {
                continue;
            }
            let Some(state) = self.generations.get_mut(&generation) else {
                continue;
            };
            if state.recorded.contains(&row.key()) {
                continue;
            }
            // The driver stores each write before the next event, so this does not happen;
            // if it did, the row is not dropped silently: the stream starts over from the
            // durable heights.
            if state.pending.is_some() {
                state.owe(&row);
                self.leave_stream(&generation);
                self.request_restart(actions);
                continue;
            }
            state.recorded.insert(row.key());
            let mut changeset = IncomingCreditChangeSet::default();
            changeset.record(row);
            self.enqueue(&generation, Write::Rows(changeset), actions);
        }
    }

    fn on_stored(
        &mut self,
        generation: &G,
        seq: u64,
        durable: bool,
        now: Instant,
        actions: &mut VecDeque<Action<G>>,
    ) {
        let held = self.held.get(generation).cloned().unwrap_or_default();
        let Some(state) = self.generations.get_mut(generation) else {
            return;
        };
        // An answer for a write that is no longer pending, as one stored twice.
        if state.pending.as_ref().is_none_or(|head| head.seq != seq) {
            return;
        }
        state.store_pending = false;
        let was_streamable = state.streamable();
        if durable {
            if let Some(head) = state.pending.take() {
                match &head.write {
                    Write::Placement(changeset) | Write::Raise(changeset) => {
                        // Only for identities still held: one forgotten meanwhile stays new.
                        for (identity, height) in &changeset.resume_heights {
                            if !held.contains_key(identity) {
                                continue;
                            }
                            let resume = state.heights.entry(*identity).or_insert(*height);
                            *resume = (*resume).max(*height);
                        }
                        // A placement passes an owed row only with a gap over it.
                        let heights = &state.heights;
                        state.owed.retain(|(identity, _), owed| {
                            heights.get(identity).is_none_or(|held| *owed >= *held)
                        });
                    }
                    Write::Rows(changeset) => {
                        state.rows_since_raise = true;
                        for entry in &changeset.entries {
                            state.owed.remove(&entry.key());
                        }
                    }
                }
            }
            state.backoff = FIRST_BACKOFF;
            state.retry_at = None;
        } else {
            state.retry_at = Some(now + state.backoff);
            state.backoff = state.backoff.saturating_mul(2).min(MAX_BACKOFF);
            // A row or raise goes; the generation is streamed again from its durable heights
            // once its backoff ran out, and the rows come again. A placement is retried as it
            // was made.
            if state.drop_pending_rows() {
                self.leave_stream(generation);
                self.request_restart(actions);
                return;
            }
        }
        let streamable_again = !was_streamable && state.streamable();
        if self.placed(generation, actions) {
            return;
        }
        if streamable_again {
            self.request_restart(actions);
        }
    }

    /// `generation`'s placement of this round is answered, or went: the round restarts once
    /// the last one is. Whether this was the last.
    fn placed(&mut self, generation: &G, actions: &mut VecDeque<Action<G>>) -> bool {
        let Some(placing) = &mut self.placing else {
            return false;
        };
        if placing.remove(generation) && placing.is_empty() {
            self.placing = None;
            self.request_restart(actions);
            return true;
        }
        false
    }

    /// Whether `generation` holds `identity` as the last read of the wallets saw, less what
    /// was forgotten since.
    fn holds(&self, generation: &G, identity: &Identifier) -> bool {
        self.held
            .get(generation)
            .is_some_and(|identities| identities.contains_key(identity))
    }

    /// `identity` left `generation`, as a store found: its state goes now.
    fn on_forget(
        &mut self,
        generation: &G,
        identity: &Identifier,
        actions: &mut VecDeque<Action<G>>,
    ) {
        let Some(identities) = self.held.get_mut(generation) else {
            return;
        };
        identities.remove(identity);
        let identities: BTreeSet<Identifier> = identities.keys().copied().collect();
        let (head_went, streamable_again) = match self.generations.get_mut(generation) {
            Some(state) => {
                let was_streamable = state.streamable();
                let head_went = state.keep_only(&identities);
                (head_went, !was_streamable && state.streamable())
            }
            None => (false, false),
        };
        if let Some(generations) = self.watched.get_mut(identity) {
            generations.remove(generation);
            if generations.is_empty() {
                self.watched.remove(identity);
            }
        }
        let streamed = match &self.phase {
            Phase::Opening { streamed, .. } | Phase::Streaming { streamed, .. } => streamed
                .get(identity)
                .is_some_and(|generations| generations.contains(generation)),
            Phase::Idle | Phase::Waiting | Phase::ReadingTip(_) => false,
        };
        // A placement the identity emptied went like an answered one: its round does not
        // wait for it. A generation the dropped writes let stream again restarts, as after a
        // store; one whose identity was streamed restarts without it.
        if head_went {
            self.placed(generation, actions);
        }
        if streamable_again || streamed {
            self.request_restart(actions);
        }
    }

    /// Clear the retries that are due: [`Self::rearm`] stores a pending placement, and a
    /// generation with nothing pending is streamed again.
    fn on_due(&mut self, now: Instant, actions: &mut VecDeque<Action<G>>) {
        let mut streamable_again = false;
        for state in self.generations.values_mut() {
            if state.retry_at.is_some_and(|at| at <= now) {
                state.retry_at = None;
                streamable_again |= state.streamable();
            }
        }
        if streamable_again {
            self.request_restart(actions);
        }
    }
}

#[cfg(test)]
pub(super) mod fixtures;
#[cfg(test)]
mod tests;
