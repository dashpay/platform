//! Headers that a quorum signed, for a node that does not follow the chain from its start.
//!
//! A peer can name any quorum, and a header says nothing about its members. So the quorum must be
//! one that the node's own Dash Core knows, and its members are taken from there.

use std::collections::BTreeSet;

use crate::block::{check_header, BlockId, Commit};
use crate::chain::ChainState;
use crate::crypto::SignatureScheme;
use crate::digest;
use crate::error::ConsensusError;
use crate::evidence::{check_vote_extensions, GO_ZERO_TIME};
use crate::params::ConsensusParams;
use crate::proposer::PreviousBlock;
use crate::proto::types as pb;
use crate::validator_set::{Validator, ValidatorSet, VALIDATOR_POWER};

/// A quorum as Dash Core knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownQuorum {
    /// The quorum's type, a Dash Core `LLMQType`.
    pub quorum_type: u8,
    /// The quorum, as Dash Core prints its hash.
    pub quorum_hash: [u8; 32],
    /// The key that its threshold signatures verify with.
    pub threshold_public_key: Vec<u8>,
    /// The members that take part, with their shares of the key where Dash Core knows them.
    pub members: Vec<([u8; 32], Option<Vec<u8>>)>,
}

/// A header with its commit and the validators that made it.
#[derive(Debug, Clone, PartialEq)]
pub struct LightBlock {
    /// The header.
    pub header: pb::Header,
    /// The block's ID.
    pub id: BlockId,
    /// The commit.
    pub commit: Commit,
    /// The validators.
    pub validators: ValidatorSet,
}

fn check(matches: bool, what: &'static str) -> Result<(), ConsensusError> {
    if matches {
        Ok(())
    } else {
        Err(ConsensusError::Mismatch(what))
    }
}

impl KnownQuorum {
    /// The quorum as a set of validators. Its threshold is the quorum type's: which one the
    /// parameters named at that height is not known here, and a quorum from another time can be too
    /// small for today's.
    fn validators(&self, bls: &dyn SignatureScheme) -> Result<ValidatorSet, ConsensusError> {
        let has_public_keys = self.members.iter().all(|(_, key)| key.is_some());
        let mut validators: Vec<Validator> = self
            .members
            .iter()
            .map(|(pro_tx_hash, key)| Validator {
                pro_tx_hash: *pro_tx_hash,
                public_key: key.clone().filter(|_| has_public_keys),
                voting_power: VALIDATOR_POWER,
                node_address: String::new(),
                only_votes: false,
            })
            .collect();
        validators.sort_unstable_by_key(|validator| validator.pro_tx_hash);
        let set = ValidatorSet {
            validators,
            threshold_public_key: self.threshold_public_key.clone(),
            quorum_hash: self.quorum_hash,
            quorum_type: self.quorum_type,
            voting_power_threshold: 0,
            has_public_keys,
        };
        set.validate(bls)?;
        Ok(set)
    }
}

impl LightBlock {
    /// The quorum a peer's light block names. Nothing about it is checked.
    pub fn quorum_hash(light: &pb::LightBlock) -> Option<[u8; 32]> {
        let commit = light.signed_header.as_ref()?.commit.as_ref()?;
        commit.quorum_hash.as_slice().try_into().ok()
    }

    /// Checks a peer's light block of a height against the quorum it names.
    pub fn verify(
        bls: &dyn SignatureScheme,
        chain_id: &str,
        height: i64,
        light: pb::LightBlock,
        quorum: &KnownQuorum,
    ) -> Result<Self, ConsensusError> {
        let missing = |what| ConsensusError::malformed("light block", what);
        let signed = light.signed_header.ok_or_else(|| missing("no header"))?;
        let mut header = signed.header.ok_or_else(|| missing("no header"))?;
        header.time.get_or_insert(GO_ZERO_TIME);
        check_header(&header)?;
        let commit = Commit::from_proto(&signed.commit.ok_or_else(|| missing("no commit"))?)?;
        check(header.chain_id == chain_id, "chain ID")?;
        check(header.height == height, "height")?;
        let id = commit.block_id.clone();
        check(id.hash == digest::header_hash(&header)?, "block hash")?;
        check(id.state_id == digest::state_id_hash(&header), "state ID")?;

        let validators = quorum.validators(bls)?;
        check(
            header.validators_hash == validators.hash(),
            "validators hash",
        )?;
        check_vote_extensions(&commit.threshold_vote_extensions)?;
        let mut extensions = BTreeSet::new();
        for extension in &commit.threshold_vote_extensions {
            let request = extension.sign_request_id.as_deref();
            let is_new = extensions.insert((extension.r#type, &extension.extension, request));
            check(is_new, "an extension that comes twice")?;
        }
        validators.verify_commit(bls, chain_id, &id, height, &commit)?;
        if validators.index_of(&header.proposer_pro_tx_hash).is_none() {
            return Err(ConsensusError::UnknownProposer);
        }
        Ok(Self {
            header,
            id,
            commit,
            validators,
        })
    }

    /// Whether this block and its commit are the ones that the next block builds on.
    pub fn leads_to(&self, next: &Self) -> Result<(), ConsensusError> {
        let is_next = self.header.height.checked_add(1) == Some(next.header.height);
        check(is_next, "height")?;
        let last = BlockId::from_proto(next.header.last_block_id.as_ref())?;
        check(last == self.id, "last block ID")?;
        // The same block can have commits of several rounds.
        let commit = digest::commit_hash(&self.commit.threshold_block_signature);
        check(next.header.last_commit_hash == commit, "last commit hash")?;
        check(
            self.header.next_validators_hash == next.header.validators_hash,
            "next validators hash",
        )?;
        check(
            self.header.next_consensus_hash == next.header.consensus_hash,
            "next consensus hash",
        )
    }

    /// The state after this block, given the next one and the parameters that hold for it. No
    /// hash covers all of the parameters. Both sets of validators have the threshold that these
    /// name, as in Tenderdash. Only a set that is too small to reach it keeps its quorum type's,
    /// as it decided by a lower one, and the state could not be loaded again.
    pub fn state(
        &self,
        next: &Self,
        params: ConsensusParams,
        initial_height: i64,
    ) -> Result<ChainState, ConsensusError> {
        self.leads_to(next)?;
        params.validate()?;
        check(
            next.header.consensus_hash == params.hash(),
            "consensus hash",
        )?;
        let header = &self.header;
        let threshold = params.voting_power_threshold.unwrap_or_default();
        let with_threshold = |validators: &ValidatorSet| ValidatorSet {
            voting_power_threshold: threshold,
            ..validators.clone()
        };
        let can_reach_it =
            i64::try_from(threshold).is_ok_and(|it| it <= self.validators.total_power());
        Ok(ChainState {
            chain_id: header.chain_id.clone(),
            initial_height,
            last_height: header.height,
            last_block_id: self.id.clone(),
            last_block_time: header.time.unwrap_or(GO_ZERO_TIME),
            last_core_chain_locked_height: header.core_chain_locked_height,
            last_validators: match can_reach_it {
                true => with_threshold(&self.validators),
                false => self.validators.clone(),
            },
            validators: with_threshold(&next.validators),
            params,
            last_app_version: header.version.unwrap_or_default().app,
            last_app_hash: header.app_hash.clone(),
            last_results_hash: header.results_hash.clone(),
            previous: Some(PreviousBlock {
                validators_hash: self.validators.hash(),
                proposer: header
                    .proposer_pro_tx_hash
                    .as_slice()
                    .try_into()
                    .map_err(|_| ConsensusError::UnknownProposer)?,
                round: self.commit.round,
            }),
            // No header tells it.
            is_seed_due: false,
        })
    }
}
