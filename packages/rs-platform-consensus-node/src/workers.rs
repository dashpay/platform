//! Threads that verify signatures ahead of the one that needs them. They only fill the memory of
//! the signature scheme, so nothing depends on what they do or when.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;

use platform_consensus::machine::{Input, Peer};
use platform_consensus::proto::types as pb;
use platform_consensus::{decode, ChainState, Commit, Message, SignatureScheme, Vote};
use platform_consensus_p2p::Place;

use crate::inbox::{Inbox, Item};

/// How many tasks wait at most. Beyond that the thread that needs them verifies them itself.
const MAX_WAITING: usize = 4096;
const MAX_THREADS: usize = 16;

/// A message that waits until its signatures are verified.
pub(crate) struct Parcel {
    pub(crate) peer: u64,
    pub(crate) input: Box<Input>,
    pub(crate) place: Option<Place>,
}

enum Task {
    /// A vote, which many peers may send at a time.
    Vote(Arc<Vote>, Arc<ChainState>),
    /// The commit of a block to come, which the validators of the next block probably made.
    Commit(Vec<u8>, Arc<ChainState>),
}

#[derive(Default)]
struct State {
    tasks: VecDeque<Task>,
    /// The messages that wait for a vote to be verified, by its signature.
    parcels: HashMap<Vec<u8>, Vec<Parcel>>,
    is_closed: bool,
}

struct Shared {
    state: Mutex<State>,
    news: Condvar,
    bls: Arc<dyn SignatureScheme>,
    inbox: Arc<Inbox>,
}

/// The threads. They end when this goes.
pub(crate) struct Workers(Arc<Shared>);

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn next(&self) -> Option<Task> {
        let mut state = self.state();
        loop {
            if state.is_closed {
                return None;
            }
            if let Some(task) = state.tasks.pop_front() {
                return Some(task);
            }
            state = self
                .news
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn work(&self) {
        while let Some(task) = self.next() {
            match task {
                Task::Vote(vote, chain) => {
                    self.verify_vote(&vote, &chain);
                    let parcels = self.state().parcels.remove(&vote.signature);
                    for parcel in parcels.into_iter().flatten() {
                        self.deliver(parcel);
                    }
                }
                Task::Commit(commit, chain) => self.verify_commit(&commit, &chain),
            }
        }
    }

    fn verify_vote(&self, vote: &Vote, chain: &ChainState) {
        let validators = &chain.validators;
        let voter = usize::try_from(vote.index)
            .ok()
            .and_then(|index| validators.validators.get(index))
            .filter(|voter| voter.pro_tx_hash == vote.pro_tx_hash);
        if let Some(voter) = voter {
            // Whoever handles the vote finds out what is wrong with it.
            let _ = vote.verify(
                self.bls.as_ref(),
                &chain.chain_id,
                validators,
                voter.public_key.as_deref(),
            );
        }
    }

    fn verify_commit(&self, commit: &[u8], chain: &ChainState) {
        let commit = decode::<pb::Commit>(commit).and_then(|commit| Commit::from_proto(&commit));
        let Ok(commit) = commit else { return };
        // The next block holds this commit too, and gets the same answer from memory.
        let _ = chain.validators.verify_commit(
            self.bls.as_ref(),
            &chain.chain_id,
            &commit.block_id,
            commit.height,
            &commit,
        );
    }

    fn deliver(&self, parcel: Parcel) {
        self.inbox
            .push(parcel.peer, Item::Input(parcel.input), parcel.place);
    }
}

impl Workers {
    /// Starts the threads. What they verify is remembered by `bls`.
    pub(crate) fn start(bls: Arc<dyn SignatureScheme>, inbox: Arc<Inbox>) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            news: Condvar::new(),
            bls,
            inbox,
        });
        let threads = thread::available_parallelism().map_or(1, usize::from);
        let started = (0..threads.min(MAX_THREADS)).filter(|number| {
            let shared = shared.clone();
            let thread = thread::Builder::new().name(format!("verify-{number}"));
            thread.spawn(move || shared.work()).is_ok()
        });
        if started.count() == 0 {
            // Everything takes the way without them.
            shared.state().is_closed = true;
        }
        Self(shared)
    }

    /// Hands a message to the state machine, after its signatures are verified when that is worth
    /// it: for votes of the current height, whose order does not matter.
    pub(crate) fn pass(&self, parcel: Parcel, chain: Option<&Arc<ChainState>>) {
        let vote = match parcel.input.as_ref() {
            Input::Message {
                message: Message::Vote(vote),
                from: Some(Peer { .. }),
                ..
            } => vote.clone(),
            _ => return self.0.deliver(parcel),
        };
        let Some(chain) = chain.filter(|chain| chain.next_height() == vote.height) else {
            return self.0.deliver(parcel);
        };
        let mut state = self.0.state();
        if let Some(parcels) = state.parcels.get_mut(&vote.signature) {
            parcels.push(parcel);
            return;
        }
        if state.is_closed || state.tasks.len() >= MAX_WAITING {
            drop(state);
            return self.0.deliver(parcel);
        }
        state.parcels.insert(vote.signature.clone(), vec![parcel]);
        state.tasks.push_back(Task::Vote(vote, chain.clone()));
        drop(state);
        self.0.news.notify_one();
    }

    /// Verifies the commits of blocks that are to be applied soon.
    pub(crate) fn prepare(&self, commits: Vec<Vec<u8>>, chain: &Arc<ChainState>) {
        let mut state = self.0.state();
        for commit in commits {
            if state.tasks.len() < MAX_WAITING {
                state.tasks.push_back(Task::Commit(commit, chain.clone()));
            }
        }
        drop(state);
        self.0.news.notify_all();
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        self.0.state().is_closed = true;
        self.0.news.notify_all();
    }
}
