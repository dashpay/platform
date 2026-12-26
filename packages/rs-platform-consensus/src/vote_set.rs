use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::proto::types::VoteExtension;

use crate::bits::BitArray;
use crate::crypto::SignatureScheme;
use crate::{BlockId, Commit, ConsensusError, ValidatorSet, Vote, VoteType};

const MAX_PEER_MAJORITIES: usize = 4_096;
/// The rounds ahead of ours that one validator's votes may open.
const MAX_CATCHUP_ROUNDS: usize = 2;

/// The quorum that votes at a height, and how to check its signatures.
#[derive(Clone, Copy)]
pub struct Electorate<'a> {
    /// The signature scheme.
    pub bls: &'a dyn SignatureScheme,
    /// The chain.
    pub chain_id: &'a str,
    /// The validators.
    pub validators: &'a ValidatorSet,
}

/// Why a vote was not counted, or that it conflicts with an earlier one.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum VoteError {
    /// The vote is refused.
    #[error(transparent)]
    Refused(#[from] ConsensusError),
    /// The validator already voted for another block. `added` tells whether the vote counts for
    /// its block, as it does when a peer claims a majority for that block.
    #[error("the validator voted twice")]
    Conflicting { first: Arc<Vote>, added: bool },
}

/// The votes for one block.
#[derive(Debug, Clone, PartialEq)]
struct BlockVotes {
    /// Whether a peer claims that this block has a majority.
    claimed: bool,
    votes: Vec<Option<Arc<Vote>>>,
    present: BitArray,
    power: i64,
    /// The votes with the same extensions, by what identifies those.
    groups: BTreeMap<Vec<u8>, ExtensionGroup>,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct ExtensionGroup {
    power: i64,
    voters: BTreeSet<[u8; 32]>,
}

impl BlockVotes {
    fn new(claimed: bool, size: usize) -> Self {
        Self {
            claimed,
            votes: vec![None; size],
            present: BitArray::new(size),
            power: 0,
            groups: BTreeMap::new(),
        }
    }

    /// Adds a vote, and says whether its extensions now have the power to be recovered.
    fn add(&mut self, vote: Arc<Vote>, identity: Vec<u8>, power: i64, threshold: i64) -> bool {
        let index = vote.index as usize;
        if self.votes[index].is_some() {
            return false;
        }
        self.present.set(index, true);
        self.power += power;
        let group = self.groups.entry(identity).or_default();
        let before = group.power;
        group.power += power;
        group.voters.insert(vote.pro_tx_hash);
        self.votes[index] = Some(vote);
        before < threshold && group.power >= threshold
    }
}

/// The votes of one type in one round.
#[derive(Debug, Clone, PartialEq)]
pub struct VoteSet {
    height: i64,
    round: i32,
    vote_type: VoteType,
    /// Each validator's vote: the first one, or the one for the block with a majority.
    votes: Vec<Option<Arc<Vote>>>,
    present: BitArray,
    power: i64,
    threshold: i64,
    total: i64,
    majority: Option<BlockId>,
    by_block: BTreeMap<BlockId, BlockVotes>,
    claims: BTreeMap<String, BlockId>,
    signature: Vec<u8>,
    extensions: Vec<VoteExtension>,
}

impl VoteSet {
    /// An empty set.
    pub fn new(height: i64, round: i32, vote_type: VoteType, validators: &ValidatorSet) -> Self {
        let size = validators.validators.len();
        Self {
            height,
            round,
            vote_type,
            votes: vec![None; size],
            present: BitArray::new(size),
            power: 0,
            threshold: validators.threshold_power(),
            total: validators.total_power(),
            majority: None,
            by_block: BTreeMap::new(),
            claims: BTreeMap::new(),
            signature: Vec::new(),
            extensions: Vec::new(),
        }
    }

    /// Adds a vote and says whether it is new. With `verified` its signatures are known to be good.
    pub fn add(
        &mut self,
        electorate: Electorate<'_>,
        vote: &Arc<Vote>,
        verified: bool,
    ) -> Result<bool, VoteError> {
        let validators = electorate.validators;
        if vote.height != self.height
            || vote.round != self.round
            || vote.vote_type != self.vote_type
        {
            return Err(ConsensusError::Refused("vote", "unexpected step").into());
        }
        let validator = check_voter(validators, vote)?;
        if let Some(known) = self.same_vote(vote) {
            return if known.signature == vote.signature {
                Ok(false)
            } else {
                Err(ConsensusError::Refused("vote", "another signature for the same vote").into())
            };
        }
        if !verified {
            vote.verify(
                electorate.bls,
                electorate.chain_id,
                validators,
                validator.public_key.as_deref(),
            )?;
        }
        let identity = match self.vote_type {
            VoteType::Prevote => Vec::new(),
            VoteType::Precommit => vote.extension_identity(electorate.chain_id, validators)?,
        };
        self.add_verified(electorate, vote, identity, validator.voting_power)
    }

    /// The validator's vote for the same block, when that is known.
    pub fn same_vote(&self, vote: &Vote) -> Option<&Arc<Vote>> {
        let index = usize::try_from(vote.index).ok()?;
        let kept = self
            .get(index)
            .filter(|kept| kept.block_id == vote.block_id);
        kept.or_else(|| {
            self.by_block
                .get(&vote.block_id)?
                .votes
                .get(index)?
                .as_ref()
        })
    }

    fn add_verified(
        &mut self,
        electorate: Electorate<'_>,
        vote: &Arc<Vote>,
        identity: Vec<u8>,
        power: i64,
    ) -> Result<bool, VoteError> {
        let index = vote.index as usize;
        let first = self.votes[index].clone();
        if first.is_none() {
            self.power += power;
        }
        if first.is_none() || self.majority.as_ref() == Some(&vote.block_id) {
            self.votes[index] = Some(vote.clone());
            self.present.set(index, true);
        }
        let conflicting = |first, added| VoteError::Conflicting { first, added };

        let size = self.votes.len();
        let claimed = self
            .by_block
            .get(&vote.block_id)
            .is_some_and(|votes| votes.claimed);
        if let (Some(first), false) = (&first, claimed) {
            return Err(conflicting(first.clone(), false));
        }
        let votes = self
            .by_block
            .entry(vote.block_id.clone())
            .or_insert_with(|| BlockVotes::new(false, size));
        let before = votes.power;
        let recoverable = votes.add(
            vote.clone(),
            identity,
            power,
            electorate.validators.recovery_power(),
        );
        let reached = before < self.threshold && self.threshold <= votes.power;
        if self.majority.is_none()
            && self.threshold <= votes.power
            && (reached || recoverable)
            && self.decide(electorate, &vote.block_id)
        {
            if let Some(votes) = self.by_block.get(&vote.block_id) {
                for (kept, voted) in self.votes.iter_mut().zip(&votes.votes) {
                    if voted.is_some() {
                        kept.clone_from(voted);
                    }
                }
            }
        }
        match first {
            Some(first) => Err(conflicting(first, true)),
            None => Ok(true),
        }
    }

    /// Records a majority. Precommits have one only when the quorum's signatures come out right.
    fn decide(&mut self, electorate: Electorate<'_>, block_id: &BlockId) -> bool {
        if self.vote_type == VoteType::Precommit {
            let Ok((signature, extensions)) = self.recover(electorate, block_id) else {
                return false;
            };
            self.signature = signature;
            self.extensions = extensions;
        }
        self.majority = Some(block_id.clone());
        true
    }

    fn recover(
        &self,
        electorate: Electorate<'_>,
        block_id: &BlockId,
    ) -> Result<(Vec<u8>, Vec<VoteExtension>), ConsensusError> {
        let failed = |reason| ConsensusError::Refused("threshold recovery", reason);
        let votes = self
            .by_block
            .get(block_id)
            .ok_or_else(|| failed("no votes"))?;
        let present = || votes.votes.iter().flatten();
        if votes.votes.len() == 1 {
            let vote = present().next().ok_or_else(|| failed("no votes"))?;
            return Ok((
                vote.signature.clone(),
                vote.recoverable_extensions().cloned().collect(),
            ));
        }
        let threshold = electorate.validators.recovery_power();
        // The groups are in the order of their identities, and the first with enough power is it.
        let group = votes
            .groups
            .values()
            .find(|group| group.power >= threshold)
            .ok_or_else(|| failed("no extensions have enough votes"))?;
        let shares = present()
            .map(|vote| Ok((vote.pro_tx_hash, share(&vote.signature)?)))
            .collect::<Result<Vec<_>, ConsensusError>>()?;
        let signature = electorate.bls.recover_signature(&shares)?;

        let voters: Vec<_> = present()
            .filter(|vote| group.voters.contains(&vote.pro_tx_hash))
            .collect();
        let canonical = voters.first().ok_or_else(|| failed("no votes"))?;
        let mut extensions: Vec<_> = canonical.recoverable_extensions().cloned().collect();
        for (index, extension) in extensions.iter_mut().enumerate() {
            let shares = voters
                .iter()
                .map(|vote| {
                    let extension = vote
                        .recoverable_extensions()
                        .nth(index)
                        .ok_or_else(|| failed("votes with different extensions"))?;
                    Ok((vote.pro_tx_hash, share(&extension.signature)?))
                })
                .collect::<Result<Vec<_>, ConsensusError>>()?;
            extension.signature = electorate.bls.recover_signature(&shares)?.to_vec();
        }

        let recovered = Vote {
            signature: signature.to_vec(),
            extensions,
            ..Vote::clone(canonical)
        };
        let key = &electorate.validators.threshold_public_key;
        recovered.verify(
            electorate.bls,
            electorate.chain_id,
            electorate.validators,
            Some(key),
        )?;
        Ok((recovered.signature, recovered.extensions))
    }

    /// Records a peer's claim that a block has a majority, so that conflicting votes for the
    /// block count.
    pub fn claim(&mut self, peer: &str, block_id: &BlockId) -> Result<(), ConsensusError> {
        if let Some(claim) = self.claims.get(peer) {
            return if claim == block_id {
                Ok(())
            } else {
                Err(ConsensusError::Refused(
                    "majority claim",
                    "the peer claimed another block",
                ))
            };
        }
        if self.claims.len() >= MAX_PEER_MAJORITIES {
            return Ok(());
        }
        self.claims.insert(peer.to_string(), block_id.clone());
        let size = self.votes.len();
        self.by_block
            .entry(block_id.clone())
            .or_insert_with(|| BlockVotes::new(true, size))
            .claimed = true;
        Ok(())
    }

    /// Whether a claim of a peer would count: it made none yet, and there is room.
    pub(crate) fn takes_claim(&self, peer: &str) -> bool {
        self.claims.len() < MAX_PEER_MAJORITIES && !self.claims.contains_key(peer)
    }

    /// The round of the votes.
    pub fn round(&self) -> i32 {
        self.round
    }

    /// The type of the votes.
    pub fn vote_type(&self) -> VoteType {
        self.vote_type
    }

    /// The block with a majority, which can be nil.
    pub fn majority(&self) -> Option<&BlockId> {
        self.majority.as_ref()
    }

    /// Whether enough validators voted, for whatever blocks.
    pub fn has_any_majority(&self) -> bool {
        self.power >= self.threshold
    }

    /// The power that voted, and all there is.
    pub fn power(&self) -> (i64, i64) {
        (self.power, self.total)
    }

    /// Whether every validator voted.
    pub fn is_full(&self) -> bool {
        self.power == self.total
    }

    /// Whether no validator voted.
    pub fn is_empty(&self) -> bool {
        self.present.is_empty()
    }

    /// Which validators voted.
    pub fn present(&self) -> &BitArray {
        &self.present
    }

    /// Which validators voted for a block, when any vote or claim names it.
    pub fn present_for(&self, block_id: &BlockId) -> Option<&BitArray> {
        self.by_block.get(block_id).map(|votes| &votes.present)
    }

    /// A validator's vote.
    pub fn get(&self, index: usize) -> Option<&Arc<Vote>> {
        self.votes.get(index)?.as_ref()
    }

    /// The commit the precommits make, once a block has a majority.
    pub fn commit(&self, validators: &ValidatorSet) -> Option<Commit> {
        if self.vote_type != VoteType::Precommit {
            return None;
        }
        Some(Commit {
            height: self.height,
            round: self.round,
            block_id: self.majority.clone()?,
            quorum_hash: validators.quorum_hash.to_vec(),
            threshold_block_signature: self.signature.clone(),
            threshold_vote_extensions: self.extensions.clone(),
        })
    }
}

fn share(signature: &[u8]) -> Result<[u8; 96], ConsensusError> {
    signature
        .try_into()
        .map_err(|_| ConsensusError::Signature("threshold share"))
}

/// Finds the validator a vote names, which must be the one at its index.
fn check_voter<'a>(
    validators: &'a ValidatorSet,
    vote: &Vote,
) -> Result<&'a crate::Validator, ConsensusError> {
    usize::try_from(vote.index)
        .ok()
        .and_then(|index| validators.validators.get(index))
        .filter(|validator| validator.pro_tx_hash == vote.pro_tx_hash)
        .ok_or(ConsensusError::Refused(
            "vote",
            "the validator is not at its index",
        ))
}

/// The votes of a height: of every round up to one, and of a few later rounds that validators
/// ahead of this node opened.
#[derive(Debug, Clone, PartialEq)]
pub struct HeightVoteSet {
    height: i64,
    round: i32,
    /// Views of this share them, and only a round that changes is copied.
    rounds: BTreeMap<i32, Arc<[VoteSet; 2]>>,
    catchup_rounds: BTreeMap<[u8; 32], usize>,
    has_public_keys: bool,
}

impl HeightVoteSet {
    /// Empty vote sets for round 0 of a height.
    pub fn new(height: i64, validators: &ValidatorSet) -> Self {
        let mut votes = Self {
            height,
            round: 0,
            rounds: BTreeMap::new(),
            catchup_rounds: BTreeMap::new(),
            has_public_keys: validators.has_public_keys,
        };
        votes.open(0, validators);
        votes
    }

    fn open(&mut self, round: i32, validators: &ValidatorSet) {
        let set = |vote_type| VoteSet::new(self.height, round, vote_type, validators);
        self.rounds
            .entry(round)
            .or_insert_with(|| Arc::new([set(VoteType::Prevote), set(VoteType::Precommit)]));
    }

    /// Opens every round up to one.
    pub fn set_round(&mut self, round: i32, validators: &ValidatorSet) {
        for round in (self.round - 1).max(0)..=round {
            self.open(round, validators);
        }
        self.round = round;
    }

    /// The last round whose votes are followed.
    pub fn round(&self) -> i32 {
        self.round
    }

    /// Whether a vote is news: a validator signed it, and this set does not have it yet.
    pub fn is_news(&self, electorate: Electorate<'_>, vote: &Vote) -> bool {
        let Ok(voter) = check_voter(electorate.validators, vote) else {
            return false;
        };
        let has_room = match self.get(vote.round, vote.vote_type) {
            // The application is asked about other extensions again.
            Some(votes) => votes.same_vote(vote).is_none_or(|held| {
                vote.vote_type == VoteType::Precommit && !held.has_same_extensions(vote)
            }),
            None => self.may_open_round(&vote.pro_tx_hash),
        };
        self.has_public_keys
            && vote.height == self.height
            && has_room
            && vote
                .verify(
                    electorate.bls,
                    electorate.chain_id,
                    electorate.validators,
                    voter.public_key.as_deref(),
                )
                .is_ok()
    }

    fn may_open_round(&self, voter: &[u8; 32]) -> bool {
        let rounds = self.catchup_rounds.get(voter);
        rounds.is_none_or(|rounds| *rounds < MAX_CATCHUP_ROUNDS)
    }

    /// Adds a vote and says whether it is new, as [`VoteSet::add`].
    pub fn add(
        &mut self,
        electorate: Electorate<'_>,
        vote: &Arc<Vote>,
        verified: bool,
    ) -> Result<bool, VoteError> {
        if !self.has_public_keys {
            return Ok(false);
        }
        let opened = !self.rounds.contains_key(&vote.round);
        if opened {
            if vote.height != self.height {
                return Err(ConsensusError::Refused("vote", "unexpected step").into());
            }
            check_voter(electorate.validators, vote)?;
            if !self.may_open_round(&vote.pro_tx_hash) {
                return Err(ConsensusError::Refused("vote", "too many rounds ahead").into());
            }
            self.open(vote.round, electorate.validators);
        }
        let Some(sets) = self.rounds.get_mut(&vote.round) else {
            return Ok(false);
        };
        let added = Arc::make_mut(sets)[vote.vote_type as usize].add(electorate, vote, verified);
        if opened {
            if matches!(added, Ok(true)) {
                *self.catchup_rounds.entry(vote.pro_tx_hash).or_default() += 1;
            } else {
                self.rounds.remove(&vote.round);
            }
        }
        added
    }

    /// The votes of one type in a round, when the round is followed.
    pub fn get(&self, round: i32, vote_type: VoteType) -> Option<&VoteSet> {
        Some(&self.rounds.get(&round)?[vote_type as usize])
    }

    /// The prevotes of a round.
    pub fn prevotes(&self, round: i32) -> Option<&VoteSet> {
        self.get(round, VoteType::Prevote)
    }

    /// The precommits of a round.
    pub fn precommits(&self, round: i32) -> Option<&VoteSet> {
        self.get(round, VoteType::Precommit)
    }

    /// The block with a majority of prevotes in a round.
    pub fn prevote_majority(&self, round: i32) -> Option<&BlockId> {
        self.prevotes(round)?.majority()
    }

    /// The block with a majority of precommits in a round.
    pub fn precommit_majority(&self, round: i32) -> Option<&BlockId> {
        self.precommits(round)?.majority()
    }

    /// The last round with a majority of prevotes.
    pub fn last_majority_round(&self) -> Option<i32> {
        (0..=self.round)
            .rev()
            .find(|round| self.prevote_majority(*round).is_some())
    }

    /// The rounds whose votes are followed.
    pub fn rounds(&self) -> impl Iterator<Item = i32> + '_ {
        self.rounds.keys().copied()
    }

    /// Records a peer's claim of a majority, as [`VoteSet::claim`].
    pub fn claim(
        &mut self,
        peer: &str,
        round: i32,
        vote_type: VoteType,
        block_id: &BlockId,
    ) -> Result<(), ConsensusError> {
        match self.rounds.get_mut(&round) {
            Some(sets) => Arc::make_mut(sets)[vote_type as usize].claim(peer, block_id),
            None => Ok(()),
        }
    }
}
