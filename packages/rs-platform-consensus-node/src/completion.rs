//! The votes that complete blocks. Once a validator ran an ordered block, it builds the block that
//! clients see, with its results, and signs that as an ordinary precommit of round 0. The commit
//! that the quorum's votes make is the only one that anybody outside of the ordering ever sees.
//!
//! These votes belong to no round and can be two heights behind the ordering, so they do not go
//! through the state machine.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use platform_consensus::proto::consensus as pb;
use platform_consensus::proto::p2p::envelope::Sum;
use platform_consensus::proto::types::VoteExtension;
use platform_consensus::{
    BlockId, Commit, Electorate, SignatureScheme, ValidatorSet, Vote, VoteSet, VoteType,
};
use platform_consensus_p2p::{Channel, Event, Peer, Sent};
use tokio::sync::{mpsc, Notify};
use tokio::time::{interval, MissedTickBehavior};

/// The channel of completion votes and commits.
pub const COMPLETION_CHANNEL: u8 = 0x70;
/// The round that completion votes name. No order vote has their request ID.
pub const COMPLETION_ROUND: i32 = 0;
/// How many heights are kept for peers that are behind.
pub(crate) const KEPT: i64 = 8;
/// How far ahead of this node votes are kept.
const AHEAD: i64 = 4;
/// How often to repeat what peers may have missed.
const REPEAT: Duration = Duration::from_millis(250);

/// What a withdrawal or another extension asks the quorum to sign.
type Extended = (i32, Vec<u8>, Option<Vec<u8>>);

fn extended<'a>(extensions: impl IntoIterator<Item = &'a VoteExtension>) -> Vec<Extended> {
    let content = |one: &VoteExtension| {
        let request = one.sign_request_id.clone();
        (one.r#type, one.extension.clone(), request)
    };
    // A commit holds none of the default type.
    let is_recovered = |one: &&VoteExtension| one.r#type != 0;
    extensions
        .into_iter()
        .filter(is_recovered)
        .map(content)
        .collect()
}

/// How a wait for a commit ends.
pub(crate) enum Waited {
    Commit(Arc<Commit>),
    /// Not yet.
    Later,
    /// The node stops.
    Closed,
}

struct Height {
    validators: ValidatorSet,
    /// This node's own block, and the extensions that belong to it. The signature on a block does
    /// not cover those, so a peer could leave them out.
    own: Option<(BlockId, Vec<Extended>)>,
    votes: VoteSet,
    commit: Option<Arc<Commit>>,
}

#[derive(Default)]
struct State {
    heights: BTreeMap<i64, Height>,
    /// The votes and commits for heights whose validators this node does not know yet: one vote
    /// each, not verified.
    early_votes: BTreeMap<(i64, [u8; 32]), Arc<Vote>>,
    early_commits: BTreeMap<i64, Arc<Commit>>,
    own: BTreeMap<i64, Arc<Vote>>,
    is_closed: bool,
}

struct Shared {
    chain_id: String,
    bls: Arc<dyn SignatureScheme>,
    state: Mutex<State>,
    /// Something was completed, or nothing will be any more.
    completed: Condvar,
    /// There is something to send.
    news: Notify,
}

/// The votes that complete the last blocks. Clones share them.
#[derive(Clone)]
pub struct Completions(Arc<Shared>);

impl Completions {
    /// The completion votes of a chain, by the name that clients know it by.
    pub fn new(chain_id: &str, bls: Arc<dyn SignatureScheme>) -> Self {
        Self(Arc::new(Shared {
            chain_id: chain_id.to_string(),
            bls,
            state: Mutex::default(),
            completed: Condvar::new(),
            news: Notify::new(),
        }))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Begins to count the votes for a height.
    pub(crate) fn expect(
        &self,
        height: i64,
        validators: &ValidatorSet,
        own: Option<(&BlockId, &[VoteExtension])>,
    ) {
        let mut state = self.state();
        state.heights.entry(height).or_insert_with(|| Height {
            validators: validators.clone(),
            own: own.map(|(block_id, extensions)| (block_id.clone(), extended(extensions))),
            votes: VoteSet::new(height, COMPLETION_ROUND, VoteType::Precommit, validators),
            commit: None,
        });
        state.heights.retain(|kept, _| *kept > height - KEPT);
        state.own.retain(|kept, _| *kept > height - KEPT);
        let early = state.early_votes.split_off(&(height + 1, [0; 32]));
        let due = std::mem::replace(&mut state.early_votes, early);
        let commit = state.early_commits.remove(&height);
        state.early_commits.retain(|kept, _| *kept > height);
        for vote in due.into_values().filter(|vote| vote.height == height) {
            self.count(&mut state, &vote);
        }
        if let Some(commit) = commit {
            self.take(&mut state, &commit);
        }
    }

    fn count(&self, state: &mut State, vote: &Arc<Vote>) {
        let Some(height) = state.heights.get_mut(&vote.height) else {
            return;
        };
        let lacks_extensions = height.own.as_ref().is_some_and(|(block_id, extensions)| {
            vote.block_id == *block_id && extended(&vote.extensions) != *extensions
        });
        if height.commit.is_some() || lacks_extensions {
            return;
        }
        let electorate = Electorate {
            bls: self.0.bls.as_ref(),
            chain_id: &self.0.chain_id,
            validators: &height.validators,
        };
        // A bad vote changes nothing, and whoever sent it need not have made it.
        let _ = height.votes.add(electorate, vote, false);
        if let Some(commit) = height.votes.commit(&height.validators) {
            height.commit = Some(Arc::new(commit));
            self.0.completed.notify_all();
            self.0.news.notify_one();
        }
    }

    fn take(&self, state: &mut State, commit: &Arc<Commit>) {
        let Some(height) = state.heights.get_mut(&commit.height) else {
            return;
        };
        let has_extensions = height.own.as_ref().is_none_or(|(block_id, extensions)| {
            commit.block_id != *block_id
                || extended(&commit.threshold_vote_extensions) == *extensions
        });
        let is_good = height.commit.is_none()
            && has_extensions
            && commit.round == COMPLETION_ROUND
            && height
                .validators
                .verify_commit(
                    self.0.bls.as_ref(),
                    &self.0.chain_id,
                    &commit.block_id,
                    commit.height,
                    commit,
                )
                .is_ok();
        if is_good {
            height.commit = Some(commit.clone());
            self.0.completed.notify_all();
        }
    }

    /// Takes a commit that an order carries. A node that comes back completes the blocks with those
    /// in its own orders: it may have no peers yet, or all of them may wait for the same votes.
    pub(crate) fn offer(&self, commit: Commit) {
        let commit = Arc::new(commit);
        let mut state = self.state();
        if state.heights.contains_key(&commit.height) {
            self.take(&mut state, &commit);
        } else {
            state.early_commits.insert(commit.height, commit);
        }
    }

    /// Adds this validator's own vote, which goes to all peers.
    pub(crate) fn add_own(&self, vote: Vote) {
        let vote = Arc::new(vote);
        let mut state = self.state();
        state.own.insert(vote.height, vote.clone());
        self.count(&mut state, &vote);
        drop(state);
        self.0.news.notify_one();
    }

    /// Waits a while for the commit that completes a height.
    pub(crate) fn wait(&self, height: i64, patience: Duration) -> Waited {
        let state = self.state();
        let is_open = |state: &mut State| {
            let commit = state.heights.get(&height).map(|at| at.commit.is_none());
            !state.is_closed && commit.unwrap_or(true)
        };
        let woken = self
            .0
            .completed
            .wait_timeout_while(state, patience, is_open);
        let (state, _) = woken.unwrap_or_else(PoisonError::into_inner);
        let commit = state.heights.get(&height).and_then(|at| at.commit.clone());
        match (state.is_closed, commit) {
            (true, _) => Waited::Closed,
            (false, Some(commit)) => Waited::Commit(commit),
            (false, None) => Waited::Later,
        }
    }

    /// Wakes whoever waits, as the node stops.
    pub(crate) fn close(&self) {
        self.state().is_closed = true;
        self.0.completed.notify_all();
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.state().is_closed
    }

    pub(crate) fn open(&self) {
        self.state().is_closed = false;
    }

    /// Handles a message of a peer. Gives the answer, for a peer that lacks a commit.
    fn receive(&self, message: Sum) -> Result<Option<Sum>, &'static str> {
        let mut state = self.state();
        let newest = state.heights.keys().last().copied().unwrap_or(0);
        match message {
            Sum::Vote(pb::Vote { vote: Some(vote) }) => {
                let vote = Vote::from_proto(&vote).map_err(|_| "a malformed vote")?;
                if vote.vote_type != VoteType::Precommit || vote.round != COMPLETION_ROUND {
                    return Err("a vote that completes nothing");
                }
                let vote = Arc::new(vote);
                if vote.height > newest && vote.height <= newest + AHEAD {
                    let key = (vote.height, vote.pro_tx_hash);
                    state.early_votes.entry(key).or_insert(vote);
                    return Ok(None);
                }
                let known = state.heights.get(&vote.height);
                if let Some(commit) = known.and_then(|height| height.commit.clone()) {
                    return Ok(Some(commit_message(&commit)));
                }
                self.count(&mut state, &vote);
                Ok(None)
            }
            Sum::Commit(pb::Commit {
                commit: Some(commit),
            }) => {
                let commit = Commit::from_proto(&commit).map_err(|_| "a malformed commit")?;
                let commit = Arc::new(commit);
                if commit.height > newest && commit.height <= newest + AHEAD {
                    state.early_commits.entry(commit.height).or_insert(commit);
                } else {
                    self.take(&mut state, &commit);
                }
                Ok(None)
            }
            _ => Err("a message of another channel"),
        }
    }

    /// This validator's votes that no commit made needless, and the newest commit.
    fn to_send(&self) -> Vec<Sum> {
        let state = self.state();
        let has_commit = |height: &i64| {
            let known = state.heights.get(height);
            known.is_some_and(|height| height.commit.is_some())
        };
        let own = state.own.iter().filter(|(height, _)| !has_commit(height));
        let votes = own.map(|(_, vote)| {
            Sum::Vote(pb::Vote {
                vote: Some(vote.to_proto()),
            })
        });
        let last = state
            .heights
            .values()
            .rev()
            .find_map(|at| at.commit.clone());
        votes
            .chain(last.map(|commit| commit_message(&commit)))
            .collect()
    }
}

fn commit_message(commit: &Commit) -> Sum {
    Sum::Commit(pb::Commit {
        commit: Some(commit.to_proto()),
    })
}

pub(crate) fn completion_channel() -> Channel {
    Channel {
        id: COMPLETION_CHANNEL,
        priority: 21,
        send_capacity: 64,
        max_message: 1 << 20,
    }
}

fn send(peer: &Peer, message: Sum) -> bool {
    peer.try_send(COMPLETION_CHANNEL, message) == Sent::Queued
}

/// Passes completion votes and commits on: what is new at once, and again until it is not needed.
pub(crate) async fn run_completions(
    completions: Completions,
    mut events: mpsc::Receiver<Event>,
) -> io::Result<()> {
    let mut peers: BTreeMap<u64, Peer> = BTreeMap::new();
    let mut ticks = interval(REPEAT);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let is_news = tokio::select! {
            _ = ticks.tick() => true,
            () = completions.0.news.notified() => true,
            event = events.recv() => match event {
                None => return Ok(()),
                Some(Event::Up(peer)) => {
                    peers.insert(peer.number(), peer);
                    true
                }
                Some(Event::Down(peer)) => {
                    peers.remove(&peer.number());
                    false
                }
                Some(Event::Message { from, message, .. }) => {
                    match completions.receive(message.body) {
                        Ok(answer) => {
                            answer.map(|answer| send(&from, answer));
                        }
                        Err(reason) => from.condemn(&reason),
                    }
                    false
                }
            },
        };
        if is_news {
            for message in completions.to_send() {
                for peer in peers.values() {
                    send(peer, message.clone());
                }
            }
        }
    }
}
