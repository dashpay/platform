//! Threads that verify signatures ahead of the one that needs them. They only fill the memory of
//! the signature scheme, so nothing depends on what they do or when.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;

use platform_consensus::machine::{Input, Peer};
use platform_consensus::proto::types as pb;
use platform_consensus::{decode, ChainState, Commit, Message, SignatureScheme, Vote};
use platform_consensus_p2p::{Peer as Sender, Place};
use prost::Message as _;
use sha2::{Digest, Sha256};

use crate::inbox::{Inbox, Item};

/// How many commits wait at most. Beyond that the thread that needs them verifies them itself.
const MAX_COMMITS: usize = 4096;
const MAX_THREADS: usize = 16;
/// So few votes that one thread takes them all: together they take little longer than one.
const FEW: usize = 8;
/// How many votes a thread takes at most. Together they cost much less than one by one.
const MAX_TOGETHER: usize = 64;

/// A message that waits until its signatures are verified.
pub(crate) struct Parcel {
    pub(crate) peer: u64,
    /// Whom to condemn for a vote that nobody signed.
    pub(crate) sender: Option<Sender>,
    pub(crate) input: Box<Input>,
    pub(crate) place: Option<Place>,
}

type Digest32 = [u8; 32];

/// A vote, which many peers may send at a time.
struct Work {
    vote: Arc<Vote>,
    chain: Arc<ChainState>,
    /// The messages that wait for it.
    parcels: Vec<Parcel>,
    is_taken: bool,
}

/// The commit of a block to come, which the validators of the next block probably made.
type EarlyCommit = (Vec<u8>, Arc<ChainState>);

enum Task {
    Votes(Vec<(Digest32, Arc<Vote>, Arc<ChainState>)>),
    Commit(EarlyCommit),
}

#[derive(Default)]
struct State {
    /// The votes that are not verified yet, by their digests.
    votes: HashMap<Digest32, Work>,
    /// How many of them no thread took yet.
    waiting: usize,
    /// What each peer sent of them, and the peers in the order of their turns: one that sends
    /// many bad votes does not hold up the others.
    queues: BTreeMap<u64, VecDeque<Digest32>>,
    turns: VecDeque<u64>,
    commits: VecDeque<EarlyCommit>,
    is_closed: bool,
}

impl State {
    fn enqueue(&mut self, peer: u64, digest: Digest32) {
        let queue = self.queues.entry(peer).or_default();
        queue.push_back(digest);
        if queue.len() == 1 {
            self.turns.push_back(peer);
        }
    }

    fn forget(&mut self, peer: u64) {
        self.turns.retain(|turn| *turn != peer);
        for digest in self.queues.remove(&peer).into_iter().flatten() {
            let work = self.votes.get_mut(&digest).filter(|work| !work.is_taken);
            let Some(work) = work else { continue };
            work.parcels.retain(|parcel| parcel.peer != peer);
            if work.parcels.is_empty() {
                self.votes.remove(&digest);
                self.waiting -= 1;
            }
        }
    }

    /// The next vote that no thread took yet.
    fn take_vote(&mut self) -> Option<(Digest32, Arc<Vote>, Arc<ChainState>)> {
        loop {
            let peer = self.turns.pop_front()?;
            let queue = self.queues.get_mut(&peer)?;
            let digest = queue.pop_front();
            if queue.is_empty() {
                self.queues.remove(&peer);
            } else {
                self.turns.push_back(peer);
            }
            let Some(digest) = digest else { continue };
            // Another peer's turn may have come first.
            if let Some(work) = self.votes.get_mut(&digest).filter(|work| !work.is_taken) {
                work.is_taken = true;
                self.waiting -= 1;
                return Some((digest, work.vote.clone(), work.chain.clone()));
            }
        }
    }
}

struct Shared {
    state: Mutex<State>,
    news: Condvar,
    threads: usize,
    bls: Arc<dyn SignatureScheme>,
    inbox: Arc<Inbox>,
    own: Option<Digest32>,
}

/// The threads. They end when this goes.
pub(crate) struct Workers(Arc<Shared>);

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The next task: an even share of the votes that wait, or a commit.
    fn next(&self) -> Option<Task> {
        let mut state = self.state();
        loop {
            if state.is_closed {
                return None;
            }
            let waiting = state.waiting;
            let share = waiting.div_ceil(self.threads).max(waiting.min(FEW));
            let votes = std::iter::from_fn(|| state.take_vote());
            let votes: Vec<_> = votes.take(share.min(MAX_TOGETHER)).collect();
            if !votes.is_empty() {
                return Some(Task::Votes(votes));
            }
            if let Some(commit) = state.commits.pop_front() {
                return Some(Task::Commit(commit));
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
                Task::Votes(votes) => {
                    let bad = self.verify_votes(&votes);
                    for (digest, ..) in votes {
                        let work = self.state().votes.remove(&digest);
                        let is_bad = bad.contains(&digest);
                        for parcel in work.into_iter().flat_map(|work| work.parcels) {
                            // Whoever passes votes on has verified them.
                            if let Some(sender) = parcel.sender.as_ref().filter(|_| is_bad) {
                                sender.condemn(&"a vote that its validator did not sign");
                            }
                            self.deliver(parcel);
                        }
                    }
                }
                Task::Commit((commit, chain)) => self.verify_commit(&commit, &chain),
            }
        }
    }

    /// Verifies the votes that sign the same together, and then their extensions: only those of
    /// good votes, as anybody can make up the others. Whoever handles a vote finds out what is
    /// wrong with it. Gives the votes of the current height that are not signed.
    fn verify_votes(&self, votes: &[(Digest32, Arc<Vote>, Arc<ChainState>)]) -> HashSet<Digest32> {
        let mut signed = Vec::new();
        for (digest, vote, chain) in votes {
            let validators = &chain.validators;
            let key = usize::try_from(vote.index)
                .ok()
                .and_then(|index| validators.validators.get(index))
                .filter(|voter| voter.pro_tx_hash == vote.pro_tx_hash)
                .and_then(|voter| voter.public_key.as_deref());
            let Some(key) = key else { continue };
            let signatures = vote.signatures(&chain.chain_id, validators);
            let is_current = vote.height == chain.next_height();
            let signatures = signatures.ok();
            signed.extend(signatures.map(|signatures| (key, signatures, digest, is_current)));
        }
        let blocks = signed.iter().filter_map(|(key, signatures, ..)| {
            let (hash, signature) = signatures.first()?;
            Some((*hash, *key, *signature))
        });
        let are_good = self.verify(blocks);
        let bad = signed.iter().zip(&are_good);
        // At a later height the validators can be others.
        let bad = bad.filter(|((.., is_current), is_good)| *is_current && !**is_good);
        let bad = bad.map(|((_, _, digest, _), _)| **digest).collect();
        let good = signed.iter().zip(are_good).filter(|(_, is_good)| *is_good);
        self.verify(good.flat_map(|((key, signatures, ..), _)| {
            let extensions = signatures.iter().skip(1);
            extensions.map(|(hash, signature)| (*hash, *key, *signature))
        }));
        bad
    }

    /// Verifies signatures over the same together. Each is a hash, a key and a signature.
    fn verify<'a>(
        &self,
        signatures: impl Iterator<Item = (Digest32, &'a [u8], &'a [u8])>,
    ) -> Vec<bool> {
        let mut by_hash: HashMap<_, (Vec<_>, Vec<_>)> = HashMap::new();
        let mut count = 0;
        for (hash, key, signature) in signatures {
            let (places, signatures) = by_hash.entry(hash).or_default();
            places.push(count);
            signatures.push((key, signature));
            count += 1;
        }
        let mut are_good = vec![false; count];
        for (hash, (places, signatures)) in by_hash {
            let found = self.bls.verify_each(&hash, &signatures);
            for (place, is_good) in places.into_iter().zip(found) {
                are_good[place] = is_good;
            }
        }
        are_good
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
    /// Starts the threads. What they verify is remembered by `bls`. `own` is this node's validator.
    pub(crate) fn start(
        bls: Arc<dyn SignatureScheme>,
        inbox: Arc<Inbox>,
        own: Option<Digest32>,
    ) -> Self {
        let threads = thread::available_parallelism().map_or(1, usize::from);
        let threads = threads.min(MAX_THREADS);
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            news: Condvar::new(),
            threads,
            bls,
            inbox,
            own,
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
    /// it: for votes of the current height, whose order does not matter, and for later ones that
    /// say they are this validator's, which the guard looks at.
    pub(crate) fn pass(&self, parcel: Parcel, chain: Option<&Arc<ChainState>>) {
        let vote = match parcel.input.as_ref() {
            Input::Message {
                message: Message::Vote(vote),
                from: Some(Peer { .. }),
                ..
            } => vote.clone(),
            _ => return self.0.deliver(parcel),
        };
        let is_own = self.0.own == Some(vote.pro_tx_hash);
        let is_worth_it = |chain: &&Arc<ChainState>| {
            let height = chain.next_height();
            vote.height == height || (is_own && vote.height > height)
        };
        let Some(chain) = chain.filter(is_worth_it) else {
            return self.0.deliver(parcel);
        };
        let digest = Sha256::digest(vote.to_proto().encode_to_vec()).into();
        let peer = parcel.peer;
        let mut state = self.0.state();
        if state.is_closed {
            drop(state);
            return self.0.deliver(parcel);
        }
        if let Some(work) = state.votes.get_mut(&digest) {
            work.parcels.push(parcel);
            if !work.is_taken {
                state.enqueue(peer, digest);
            }
            return;
        }
        let work = Work {
            vote,
            chain: chain.clone(),
            parcels: vec![parcel],
            is_taken: false,
        };
        state.votes.insert(digest, work);
        state.waiting += 1;
        state.enqueue(peer, digest);
        drop(state);
        self.0.news.notify_one();
    }

    /// Forgets what a peer that is gone had to say and no thread took yet. Otherwise one that comes
    /// back again and again would get more turns than the others, and leave ever more behind.
    pub(crate) fn forget(&self, peer: u64) {
        self.0.state().forget(peer);
    }

    /// Verifies the commits of blocks that are to be applied soon.
    pub(crate) fn prepare(&self, commits: Vec<Vec<u8>>, chain: &Arc<ChainState>) {
        let mut state = self.0.state();
        for commit in commits {
            if state.commits.len() < MAX_COMMITS {
                state.commits.push_back((commit, chain.clone()));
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

#[cfg(test)]
mod tests {
    use platform_consensus::proto::types::{VoteExtension, VoteExtensionType};
    use platform_consensus::{
        BlockId, ConsensusError, ConsensusParams, Time, Validator, ValidatorSet, VoteType,
    };

    use super::*;

    /// Takes a signature for good when it starts with a 1, and counts what it is asked.
    #[derive(Default)]
    struct Counting(Mutex<usize>);

    impl SignatureScheme for Counting {
        fn verify(&self, _: &[u8], _: &[u8; 32], signature: &[u8]) -> bool {
            *self.0.lock().unwrap() += 1;
            signature[0] == 1
        }

        fn recover_signature(
            &self,
            _: &[([u8; 32], [u8; 96])],
        ) -> Result<[u8; 96], ConsensusError> {
            Err(ConsensusError::Rejected)
        }

        fn recover_public_key(
            &self,
            _: &[([u8; 32], [u8; 48])],
        ) -> Result<[u8; 48], ConsensusError> {
            Err(ConsensusError::Rejected)
        }
    }

    fn chain() -> Arc<ChainState> {
        let validators = ValidatorSet {
            validators: vec![Validator {
                pro_tx_hash: [7; 32],
                public_key: Some(vec![0; 48]),
                voting_power: 100,
                node_address: String::new(),
                only_votes: false,
            }],
            threshold_public_key: vec![0; 48],
            quorum_hash: [1; 32],
            quorum_type: 106,
            voting_power_threshold: 0,
            has_public_keys: true,
        };
        Arc::new(ChainState {
            chain_id: "chain".to_string(),
            initial_height: 1,
            last_height: 0,
            last_block_id: BlockId::default(),
            last_block_time: Time(0).into(),
            last_core_chain_locked_height: 1,
            last_validators: validators.clone(),
            validators,
            params: ConsensusParams::default(),
            last_app_version: 0,
            last_app_hash: Vec::new(),
            last_results_hash: Vec::new(),
            previous: None,
            is_seed_due: false,
        })
    }

    fn parcel(peer: u64, signature: [u8; 2], extensions: usize) -> Parcel {
        let extension = VoteExtension {
            r#type: VoteExtensionType::ThresholdRecover.into(),
            signature: vec![0],
            ..VoteExtension::default()
        };
        let vote = Vote {
            vote_type: VoteType::Precommit,
            height: 1,
            round: 0,
            block_id: BlockId {
                hash: vec![1; 32],
                ..BlockId::default()
            },
            pro_tx_hash: [7; 32],
            index: 0,
            signature: signature.to_vec(),
            extensions: vec![extension; extensions],
        };
        Parcel {
            peer,
            sender: None,
            input: Box::new(Input::Message {
                message: Message::Vote(Arc::new(vote)),
                from: Some(Peer {
                    id: peer.to_string(),
                    connection: peer,
                }),
                received: Time(0),
            }),
            place: None,
        }
    }

    fn workers() -> (Workers, Arc<Counting>) {
        let bls = Arc::new(Counting::default());
        let shared = Shared {
            state: Mutex::default(),
            news: Condvar::new(),
            threads: 100,
            bls: bls.clone(),
            inbox: Arc::default(),
            own: Some([7; 32]),
        };
        (Workers(Arc::new(shared)), bls)
    }

    #[test]
    fn should_not_let_a_peer_with_many_votes_hold_up_another() {
        let (workers, _) = workers();
        let chain = chain();
        for number in 0..200 {
            workers.pass(parcel(1, [0, number], 0), Some(&chain));
        }
        workers.pass(parcel(2, [1, 0], 0), Some(&chain));
        let Some(Task::Votes(votes)) = workers.0.next() else {
            panic!("no votes")
        };
        assert_eq!(votes.len(), FEW);
        assert!(votes.iter().any(|(_, vote, _)| vote.signature == [1, 0]));
        assert_eq!(workers.0.state().waiting, 201 - FEW);
    }

    #[test]
    fn should_forget_the_votes_of_a_peer_that_is_gone() {
        let (workers, _) = workers();
        let chain = chain();
        workers.pass(parcel(1, [0, 0], 0), Some(&chain));
        let Some(Task::Votes(taken)) = workers.0.next() else {
            panic!("no votes")
        };
        for session in 1..50 {
            for number in 0..20 {
                workers.pass(parcel(session, [0, number], 0), Some(&chain));
            }
            workers.pass(parcel(session, [0, 1], 0), Some(&chain));
            workers.pass(parcel(100, [0, 1], 0), Some(&chain));
            workers.forget(session);
        }
        let mut state = workers.0.state();
        assert_eq!((state.votes.len(), state.waiting), (2, 1));
        assert!(state.votes.contains_key(&taken[0].0));
        assert_eq!(state.turns, [100]);
        let (.., vote, _) = state.take_vote().unwrap();
        assert_eq!(vote.signature, [0, 1]);
        assert!(state.take_vote().is_none());
        assert_eq!(state.waiting, 0);
    }

    #[test]
    fn should_verify_a_vote_once_and_extensions_only_of_good_votes() {
        let (workers, bls) = workers();
        let chain = chain();
        for peer in 1..=3 {
            workers.pass(parcel(peer, [0, 0], 32), Some(&chain));
            workers.pass(parcel(peer, [1, 0], 5), Some(&chain));
        }
        let Some(Task::Votes(votes)) = workers.0.next() else {
            panic!("no votes")
        };
        assert_eq!(votes.len(), 2);
        let bad = workers.0.verify_votes(&votes);
        let is_bad = |(digest, vote, _): &(_, Arc<Vote>, _)| {
            assert_eq!(bad.contains(digest), vote.signature == [0, 0]);
        };
        votes.iter().for_each(is_bad);
        assert_eq!(*bls.0.lock().unwrap(), 2 + 5);
        let mut state = workers.0.state();
        assert_eq!(state.waiting, 0);
        assert!(state.take_vote().is_none());
        assert!(state.queues.is_empty() && state.turns.is_empty());
        assert!(state.votes.values().all(|work| work.parcels.len() == 3));
    }

    #[test]
    fn should_verify_votes_for_later_heights_only_when_they_are_of_its_own_validator() {
        let vote_of = |pro_tx_hash| {
            let mut parcel = parcel(1, [0, 0], 0);
            if let Input::Message {
                message: Message::Vote(vote),
                ..
            } = parcel.input.as_mut()
            {
                let vote = Arc::make_mut(vote);
                (vote.height, vote.pro_tx_hash) = (3, pro_tx_hash);
            }
            parcel
        };
        let (workers, _) = workers();
        let chain = chain();
        workers.pass(vote_of([8; 32]), Some(&chain));
        assert_eq!(workers.0.state().waiting, 0);
        workers.pass(vote_of([7; 32]), Some(&chain));
        assert_eq!(workers.0.state().waiting, 1);
    }
}
