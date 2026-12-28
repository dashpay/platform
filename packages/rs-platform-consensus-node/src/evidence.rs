use std::collections::BTreeSet;
use std::io;
use std::sync::Arc;

use platform_consensus::proto::types::evidence::Sum;
use platform_consensus::proto::types::{DuplicateVoteEvidence, Evidence, EvidenceList};
use platform_consensus::{
    duplicate_vote, duplicate_vote_evidence, twin_chain_id, verify_duplicate_vote, ChainState,
    ConsensusError, SignatureScheme, Time, ValidatorSet, Vote,
};
use prost::Message;
use prost_types::Timestamp;
use sha2::{Digest, Sha256};

use crate::database::{Batch, Write};
use crate::store::Store;

const PENDING: &[u8] = b"ep";
const COMMITTED: &[u8] = b"ec";
/// The most extensions of a vote in evidence that comes from outside.
const MAX_EXTENSIONS: usize = 32;

/// The accusations that are remembered.
const MAX_ACCUSATIONS: usize = 1024;

/// What evidence says, however it is written: the height, the round, the type of the votes and the
/// voter.
type Accusation = (i64, i32, i32, Vec<u8>);

/// The proofs that validators voted twice: those that wait for a block, and those in one.
pub struct EvidencePool {
    store: Store,
    bls: Arc<dyn SignatureScheme>,
    chain: Arc<ChainState>,
    /// Conflicting votes from this node's own vote sets, whose block time is not known yet.
    conflicting: Vec<(Arc<Vote>, Arc<Vote>)>,
    /// What proved to be good and nobody was told of yet.
    validated: Vec<DuplicateVoteEvidence>,
    /// What was proven. Peers can write one proof in many ways, and one is enough.
    proven: BTreeSet<Accusation>,
    /// The blocks that a chain of orders goes with. It has none of its own before its first order.
    completed: Option<Store>,
}

/// Whether a piece of evidence is good.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// It is good, and was not known.
    New,
    /// It waits for a block already.
    Pending,
    /// It is in a block already.
    Committed,
    /// This node cannot use it, for a reason that its sender may not know.
    Useless(String),
    /// It proves nothing or is too old.
    Bad(String),
}

pub(crate) fn height_of(evidence: &DuplicateVoteEvidence) -> i64 {
    evidence.vote_a.as_ref().map_or(0, |vote| vote.height)
}

fn key(prefix: &[u8], evidence: &DuplicateVoteEvidence) -> Vec<u8> {
    let hash = Sha256::digest(evidence.encode_to_vec());
    key_of(prefix, height_of(evidence), &hash)
}

fn key_of(prefix: &[u8], height: i64, hash: &[u8]) -> Vec<u8> {
    [prefix, &(height as u64).to_be_bytes(), hash].concat()
}

pub(crate) fn committed_key(height: i64, hash: &[u8]) -> Vec<u8> {
    key_of(COMMITTED, height, hash)
}

pub(crate) fn all_keys() -> Write {
    Write::DeleteRange(COMMITTED.to_vec(), end(PENDING))
}

pub(crate) fn pending_entry(evidence: &DuplicateVoteEvidence) -> Write {
    Write::Put(key(PENDING, evidence), evidence.encode_to_vec())
}

/// Evidence that is in a block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommittedEvidence {
    /// The height it is about.
    pub height: i64,
    /// Its hash.
    pub hash: Vec<u8>,
    /// A note of whoever stored it, or nothing.
    pub note: Vec<u8>,
}

/// The evidence in blocks.
pub(crate) fn committed_evidence(store: &Store) -> io::Result<Vec<CommittedEvidence>> {
    let found = store
        .database()
        .scan(COMMITTED, &end(COMMITTED), usize::MAX)?;
    let read = |(key, note): (Vec<u8>, Vec<u8>)| {
        let (height, hash) = key.get(COMMITTED.len()..)?.split_at_checked(8)?;
        let height = u64::from_be_bytes(height.try_into().ok()?) as i64;
        Some(CommittedEvidence {
            height,
            hash: hash.to_vec(),
            note,
        })
    };
    Ok(found.into_iter().filter_map(read).collect())
}

/// The end of the keys with a prefix.
fn end(prefix: &[u8]) -> Vec<u8> {
    let mut end = prefix.to_vec();
    if let Some(last) = end.last_mut() {
        *last += 1;
    }
    end
}

fn accusation(evidence: &DuplicateVoteEvidence) -> Option<Accusation> {
    let vote = evidence.vote_a.as_ref()?;
    let voter = vote.validator_pro_tx_hash.clone();
    Some((vote.height, vote.round, vote.r#type, voter))
}

fn has_too_many_extensions(evidence: &DuplicateVoteEvidence) -> bool {
    let votes = [&evidence.vote_a, &evidence.vote_b];
    votes
        .into_iter()
        .flatten()
        .any(|vote| vote.vote_extensions.len() > MAX_EXTENSIONS)
}

/// Whether evidence from a peer may be worth a check of its signatures: it accuses one validator
/// of voting twice, is not known, and is about a block that this node has.
pub(crate) fn may_be_news(store: &Store, evidence: &DuplicateVoteEvidence) -> io::Result<bool> {
    let vote_b = evidence.vote_b.as_ref();
    let accuses_one = accusation(evidence).is_some_and(|(height, round, vote_type, voter)| {
        vote_b.is_some_and(|vote| {
            (vote.height, vote.round, vote.r#type) == (height, round, vote_type)
                && vote.validator_pro_tx_hash == voter
        })
    });
    if !accuses_one || duplicate_vote(evidence).is_err() {
        return Ok(false);
    }
    let has_block = store
        .range()?
        .is_some_and(|(first, last)| (first..=last).contains(&height_of(evidence)));
    Ok(has_block && !has_too_many_extensions(evidence) && !is_held(store, evidence)?)
}

/// Whether evidence waits for a block or is in one.
pub(crate) fn is_held(store: &Store, evidence: &DuplicateVoteEvidence) -> io::Result<bool> {
    let database = store.database();
    Ok(database.get(&key(PENDING, evidence))?.is_some()
        || database.get(&key(COMMITTED, evidence))?.is_some())
}

/// Up to `limit` pieces of evidence that wait for a block.
pub(crate) fn pending_evidence(
    store: &Store,
    limit: usize,
) -> io::Result<Vec<DuplicateVoteEvidence>> {
    decode(store.database().scan(PENDING, &end(PENDING), limit)?)
}

fn decode(found: Vec<(Vec<u8>, Vec<u8>)>) -> io::Result<Vec<DuplicateVoteEvidence>> {
    let decode = |(_, evidence): (Vec<u8>, Vec<u8>)| {
        DuplicateVoteEvidence::decode(evidence.as_slice()).map_err(io::Error::other)
    };
    found.into_iter().map(decode).collect()
}

impl EvidencePool {
    /// The pool of a node whose chain is in this state.
    pub fn new(store: Store, bls: Arc<dyn SignatureScheme>, chain: Arc<ChainState>) -> Self {
        Self {
            store,
            bls,
            chain,
            conflicting: Vec::new(),
            validated: Vec::new(),
            proven: BTreeSet::new(),
            completed: None,
        }
    }

    /// Lets the pool of a chain of orders look at the blocks it goes with, for heights that it does
    /// not have.
    pub fn look_at(&mut self, completed: Store) {
        self.completed = Some(completed);
    }

    fn stores(&self) -> impl Iterator<Item = &Store> {
        [Some(&self.store), self.completed.as_ref()]
            .into_iter()
            .flatten()
    }

    /// The chains whose votes the evidence can be about. A validator that votes on orders and on
    /// blocks can vote twice on either, and both count at once.
    fn accused_chains(&self) -> Vec<String> {
        let chain_id = &self.chain.chain_id;
        let twin = self.chain.params.fixes_validators();
        let twin = twin.then(|| twin_chain_id(chain_id));
        [Some(chain_id.clone()), twin]
            .into_iter()
            .flatten()
            .collect()
    }

    /// The evidence that proved to be good since the last time.
    pub(crate) fn take_validated(&mut self) -> Vec<DuplicateVoteEvidence> {
        std::mem::take(&mut self.validated)
    }

    fn is_enabled(&self) -> bool {
        self.chain.params.evidence_max_bytes > 0
    }

    /// Evidence for a block, no more than `max_bytes` of it, with its size.
    pub fn pending(&self, max_bytes: i64) -> io::Result<(Vec<DuplicateVoteEvidence>, i64)> {
        let mut list = EvidenceList::default();
        let mut taken = (Vec::new(), 0);
        if !self.is_enabled() {
            return Ok(taken);
        }
        // A piece can be large, so no more of them are read than fit.
        let has_new_rules = self.chain.params.fixes_validators();
        let mut from = PENDING.to_vec();
        loop {
            let found = self.store.database().scan(&from, &end(PENDING), 1)?;
            let Some((key, _)) = found.first() else {
                return Ok(taken);
            };
            from = [key.as_slice(), &[0]].concat();
            for evidence in decode(found)? {
                if has_new_rules && !self.may_offer(&evidence)? {
                    continue;
                }
                list.evidence.push(Evidence {
                    sum: Some(Sum::DuplicateVoteEvidence(evidence.clone())),
                });
                let size = list.encoded_len() as i64;
                if size > max_bytes {
                    return Ok(taken);
                }
                taken.0.push(evidence);
                taken.1 = size;
            }
        }
    }

    /// Whether all who vote on the next block can judge a piece: they know the keys of their own
    /// quorum, and those of an older one only if they were in it.
    fn may_offer(&self, evidence: &DuplicateVoteEvidence) -> io::Result<bool> {
        let accused = self.validators(height_of(evidence))?;
        let is_own =
            accused.is_some_and(|set| set.quorum_hash == self.chain.validators.quorum_hash);
        Ok(is_own && !self.is_used(evidence)?)
    }

    /// Up to `limit` pieces of evidence that wait for a block.
    pub fn list(&self, limit: usize) -> io::Result<Vec<DuplicateVoteEvidence>> {
        pending_evidence(&self.store, limit)
    }

    /// Whether the evidence of a proposed block is good. What is good and new waits here too, in
    /// case the block is not decided.
    pub fn check(&mut self, evidence: &[DuplicateVoteEvidence]) -> io::Result<bool> {
        for (index, piece) in evidence.iter().enumerate() {
            let is_known = matches!(self.judge(piece)?, Verdict::New | Verdict::Pending);
            if !is_known || evidence[..index].contains(piece) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Takes in evidence from a client.
    pub fn take(&mut self, evidence: &DuplicateVoteEvidence) -> io::Result<Verdict> {
        if !self.is_enabled() {
            return Ok(Verdict::Useless("the chain takes no evidence".to_string()));
        }
        if let Err(error) = duplicate_vote(evidence) {
            return Ok(Verdict::Bad(error.to_string()));
        }
        if has_too_many_extensions(evidence) {
            let reason = "a vote has too many extensions".to_string();
            return Ok(Verdict::Useless(reason));
        }
        if self.is_proven(evidence)? {
            return Ok(Verdict::Pending);
        }
        self.judge(evidence)
    }

    /// Takes in evidence from a peer. A node that knows no members' keys cannot check it, and
    /// must not pass it on.
    pub fn take_from_peer(&mut self, evidence: &DuplicateVoteEvidence) -> io::Result<Verdict> {
        // The voter's own quorum counts. It can be an earlier one that this node was not in.
        let voters = self.validators(height_of(evidence))?;
        if voters.is_some_and(|voters| !voters.has_public_keys) {
            let reason = "this node does not know the validators' keys".to_string();
            return Ok(Verdict::Useless(reason));
        }
        self.take(evidence)
    }

    /// Whether a piece of evidence is good. What is good waits for a block.
    fn judge(&mut self, evidence: &DuplicateVoteEvidence) -> io::Result<Verdict> {
        let pending = key(PENDING, evidence);
        let is_pending = self.store.database().get(&pending)?.is_some();
        if self.is_used(evidence)? {
            // It was used while this node was away, so nobody took it out here.
            if is_pending {
                let database = self.store.database();
                database.write(vec![Write::Delete(pending)], false)?;
            }
            return Ok(Verdict::Committed);
        }
        if is_pending {
            return Ok(Verdict::Pending);
        }
        let height = height_of(evidence);
        let Some(time) = self.block_time(height)? else {
            let reason = format!("there is no block at height {height} here");
            return Ok(Verdict::Useless(reason));
        };
        if self.is_expired(height, time) {
            return Ok(Verdict::Bad("it is too old".to_string()));
        }
        let Some(validators) = self.validators(height)? else {
            let reason = format!("there are no validators for height {height} here");
            return Ok(Verdict::Useless(reason));
        };
        if self.chain.params.fixes_validators() && !validators.has_public_keys {
            // By the older rule it is good unless it contradicts itself, and nodes that know the
            // keys can find otherwise.
            let reason = "this node does not know the validators' keys".to_string();
            return Ok(Verdict::Useless(reason));
        }
        let mut verdicts = self.accused_chains().into_iter().map(|chain_id| {
            let bls = self.bls.as_ref();
            verify_duplicate_vote(bls, &chain_id, evidence, time, &validators)
        });
        let first = verdicts.next().unwrap_or(Err(ConsensusError::Rejected));
        let corrected = match first.or_else(|error| verdicts.next().unwrap_or(Err(error))) {
            Ok(corrected) => corrected,
            Err(error) => return Ok(Verdict::Bad(error.to_string())),
        };
        if validators.has_public_keys {
            self.remember(&corrected);
        }
        self.add_new(&corrected)?;
        if corrected != *evidence {
            // The votes are good, so it waits in the right form.
            let reason = "its time or its voting power is not the chain's".to_string();
            return Ok(Verdict::Useless(reason));
        }
        Ok(Verdict::New)
    }

    /// Whether evidence is in an earlier block than the next one of this chain.
    fn is_used(&self, evidence: &DuplicateVoteEvidence) -> io::Result<bool> {
        let committed = key(COMMITTED, evidence);
        if self.store.database().get(&committed)?.is_some() {
            return Ok(true);
        }
        let Some(completed) = &self.completed else {
            return Ok(false);
        };
        if completed.database().get(&committed)?.is_none() {
            return Ok(false);
        }
        // A node that is behind with the orders can have completed the block of the next one, which
        // holds the evidence because the order does.
        let last = completed.range()?.map_or(0, |(_, last)| last);
        for height in self.chain.next_height()..=last {
            let block = completed.block(height)?;
            if block.is_some_and(|(block, _)| block.evidence.contains(evidence)) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Peers can ask for these at any time, so they must cost little.
    fn validators(&self, height: i64) -> io::Result<Option<ValidatorSet>> {
        let mut found = None;
        for store in self.stores() {
            let validators = store.own_validators(height)?;
            // One of the chains can have heard of the keys later than the other.
            if validators.as_ref().is_some_and(|set| set.has_public_keys) {
                return Ok(validators);
            }
            found = found.or(validators);
        }
        Ok(found)
    }

    /// Whether what evidence says is proven already, in these words or in others.
    fn is_proven(&self, evidence: &DuplicateVoteEvidence) -> io::Result<bool> {
        let said = accusation(evidence);
        if said.as_ref().is_some_and(|said| self.proven.contains(said)) {
            return Ok(true);
        }
        // A node that started again has to look at what waits.
        let height = height_of(evidence) as u64;
        let start = [PENDING, &height.to_be_bytes()].concat();
        let end = [PENDING, &height.saturating_add(1).to_be_bytes()].concat();
        let waiting = decode(self.store.database().scan(&start, &end, MAX_ACCUSATIONS)?)?;
        Ok(waiting.iter().any(|piece| accusation(piece) == said))
    }

    fn remember(&mut self, evidence: &DuplicateVoteEvidence) {
        if self.is_enabled() {
            self.proven.extend(accusation(evidence));
        }
        while self.proven.len() > MAX_ACCUSATIONS {
            self.proven.pop_first();
        }
    }

    fn block_time(&self, height: i64) -> io::Result<Option<Timestamp>> {
        for store in self.stores() {
            let header = store.meta(height)?.and_then(|meta| meta.header);
            if let Some(time) = header.and_then(|header| header.time) {
                return Ok(Some(time));
            }
        }
        Ok(None)
    }

    /// Lets evidence wait for a block, unless it waits or is in one.
    fn add_new(&mut self, evidence: &DuplicateVoteEvidence) -> io::Result<()> {
        if !self.is_enabled() || is_held(&self.store, evidence)? {
            return Ok(());
        }
        let entry = pending_entry(evidence);
        self.store.database().write(vec![entry], false)?;
        self.validated.push(evidence.clone());
        Ok(())
    }

    /// Whether evidence is too old in both blocks and time.
    fn is_expired(&self, height: i64, time: Timestamp) -> bool {
        let age = Time::from(self.chain.last_block_time).since(time.into());
        self.chain.last_height - height > self.chain.params.evidence_max_age_blocks
            && age > self.chain.params.evidence_max_age
    }

    /// Takes two votes that this node's vote sets found to conflict. They become evidence with
    /// the next decision, when the time of their block is known.
    pub fn report(&mut self, first: Arc<Vote>, second: Arc<Vote>) {
        if self.is_enabled() {
            self.conflicting.push((first, second));
        }
    }

    /// Uses up the evidence in the last block. A crash after its decision can have lost that.
    pub(crate) fn follow_last_block(&mut self) -> io::Result<()> {
        match self.store.block(self.chain.last_height)? {
            Some((block, _)) => self.follow(self.chain.clone(), &block.evidence),
            None => Ok(()),
        }
    }

    /// Follows a decision: the evidence in the block is used up, and old evidence expires.
    pub fn follow(
        &mut self,
        chain: Arc<ChainState>,
        evidence: &[DuplicateVoteEvidence],
    ) -> io::Result<()> {
        let mut batch: Batch = Vec::new();
        for piece in evidence {
            batch.push(Write::Delete(key(PENDING, piece)));
            batch.push(Write::Put(key(COMMITTED, piece), Vec::new()));
        }
        if !batch.is_empty() {
            self.store.database().write(batch, false)?;
        }
        self.take_conflicting()?;
        self.chain = chain;
        let mut expired: Batch = Vec::new();
        for piece in self.list(usize::MAX)? {
            let time = piece.timestamp.unwrap_or_default();
            if self.is_expired(height_of(&piece), time) {
                expired.push(Write::Delete(key(PENDING, &piece)));
            }
        }
        if !expired.is_empty() {
            self.store.database().write(expired, false)?;
        }
        Ok(())
    }

    /// Makes evidence of the votes that conflicted. This comes before the new parameters hold,
    /// which may switch evidence off.
    fn take_conflicting(&mut self) -> io::Result<()> {
        for (first, second) in std::mem::take(&mut self.conflicting) {
            let height = first.height;
            let (Some(time), Some(validators)) =
                (self.block_time(height)?, self.validators(height)?)
            else {
                continue;
            };
            let Some(piece) = duplicate_vote_evidence(&first, &second, time, &validators) else {
                continue;
            };
            self.remember(&piece);
            self.add_new(&piece)?;
        }
        Ok(())
    }
}
