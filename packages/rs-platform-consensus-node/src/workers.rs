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
/// So few votes that one thread takes them all: together they take little longer than one.
const FEW: usize = 8;
/// How many votes a thread takes at most. Together they cost much less than one by one.
const MAX_TOGETHER: usize = 64;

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
    threads: usize,
    bls: Arc<dyn SignatureScheme>,
    inbox: Arc<Inbox>,
}

/// The threads. They end when this goes.
pub(crate) struct Workers(Arc<Shared>);

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The next task, and an even share of the votes that wait when it is a vote.
    fn next(&self) -> Option<Vec<Task>> {
        let mut state = self.state();
        loop {
            if state.is_closed {
                return None;
            }
            if !state.tasks.is_empty() {
                let is_vote = |task: &&Task| matches!(task, Task::Vote(..));
                let waiting = state.tasks.iter().take(self.threads * MAX_TOGETHER);
                let votes = waiting.take_while(is_vote).count();
                let share = votes.div_ceil(self.threads).max(votes.min(FEW)).max(1);
                return Some(state.tasks.drain(..share).collect());
            }
            state = self
                .news
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn work(&self) {
        while let Some(tasks) = self.next() {
            self.verify_votes(&tasks);
            for task in tasks {
                match task {
                    Task::Vote(vote, _) => {
                        let parcels = self.state().parcels.remove(&vote.signature);
                        for parcel in parcels.into_iter().flatten() {
                            self.deliver(parcel);
                        }
                    }
                    Task::Commit(commit, chain) => self.verify_commit(&commit, &chain),
                }
            }
        }
    }

    /// Verifies the votes that sign the same together. Whoever handles a vote finds out what is
    /// wrong with it.
    fn verify_votes(&self, tasks: &[Task]) {
        let mut signatures: HashMap<_, Vec<_>> = HashMap::new();
        for task in tasks {
            let Task::Vote(vote, chain) = task else {
                continue;
            };
            let validators = &chain.validators;
            let key = usize::try_from(vote.index)
                .ok()
                .and_then(|index| validators.validators.get(index))
                .filter(|voter| voter.pro_tx_hash == vote.pro_tx_hash)
                .and_then(|voter| voter.public_key.as_deref());
            let Some(key) = key else { continue };
            let signed = vote.signatures(&chain.chain_id, validators);
            for (hash, signature) in signed.into_iter().flatten() {
                signatures.entry(hash).or_default().push((key, signature));
            }
        }
        for (hash, signatures) in signatures {
            self.bls.verify_all(&hash, &signatures);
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
        let threads = thread::available_parallelism().map_or(1, usize::from);
        let threads = threads.min(MAX_THREADS);
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            news: Condvar::new(),
            threads,
            bls,
            inbox,
        });
        let started = (0..threads).filter(|number| {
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
