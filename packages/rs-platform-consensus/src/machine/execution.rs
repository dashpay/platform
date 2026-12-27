//! What the application is asked, and what its answers must be.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use prost::Message as _;

use super::{
    halt, Act, Beginning, Decided, Env, Halt, Machine, Order, Stop, Uncommitted, Witnessed,
};
use crate::block::{check_core_chain_lock, BLOCK_PROTOCOL};
use crate::chain::check_response;
use crate::crypto::sha256;
use crate::evidence::evidence_list;
use crate::params::BLOCK_OVERHEAD;
use crate::proto::abci::response_process_proposal::ProposalStatus;
use crate::proto::abci::response_verify_vote_extension::VerifyStatus;
use crate::proto::abci::tx_record::TxAction;
use crate::proto::abci::{
    CommitInfo, ExtendVoteExtension, Misbehavior, MisbehaviorType, RequestExtendVote,
    RequestFinalizeBlock, RequestPrepareProposal, RequestProcessProposal,
    RequestVerifyVoteExtension, ResponsePrepareProposal, ResponseProcessProposal,
    Validator as AbciValidator,
};
use crate::proto::types as pb;
use crate::proto::types::VoteExtensionType;
use crate::proto::version::Consensus;
use crate::witness::{make_parts, MAX_COMMITMENT_SIZE};
use crate::{
    digest, Block, BlockId, BlockSeed, ChainState, Changes, Commit, ConsensusError, Outcome,
    PartSet, PartSetHeader, Time, ValidatorSet, Witnesses,
};

/// The most bytes that the seed of the last block takes in a block.
const MAX_SEED_SIZE: i64 = 111;

const REJECTED: ConsensusError =
    ConsensusError::Refused("vote extensions", "the application rejects them");
const REJECTED_COMMIT: ConsensusError =
    ConsensusError::Refused("commit", "the application rejects its extensions");

/// What the application's earlier answers of a height say about later messages.
#[derive(Debug, Default)]
pub(super) struct Execution {
    /// The blocks of the height that passed the checks which need no application.
    validated: BTreeSet<[u8; 32]>,
    /// The height of the expectations.
    height: i64,
    /// The extensions the application wants in the commit of a block it ran in a round, learned
    /// after it rejected others.
    expectations: BTreeMap<(i32, BlockId), Expectation>,
}

/// A block with its parts and those of its witnesses.
type NewBlock = (Arc<Block>, Arc<PartSet>, Option<PartSet>);

/// A finished block, with what follows from it.
struct Sealed {
    block: NewBlock,
    outcome: Outcome,
    removed: Vec<Vec<u8>>,
}

/// What an order leaves free of the size of a block. The block that completes it holds another
/// commit, with a signature for each withdrawal.
const ROOM_OF_ORDER: i64 = 8 << 10;

#[derive(Debug)]
struct Expectation {
    extensions: Vec<pb::VoteExtension>,
    /// Whether the application rejects even these.
    rejected: bool,
}

impl Expectation {
    fn matches(&self, commit: &Commit) -> bool {
        let extensions = &commit.threshold_vote_extensions;
        extensions.len() == self.extensions.len()
            && extensions.iter().zip(&self.extensions).all(|(a, b)| {
                a.r#type == b.r#type
                    && a.extension == b.extension
                    && a.sign_request_id.as_deref().unwrap_or_default()
                        == b.sign_request_id.as_deref().unwrap_or_default()
            })
    }
}

impl Machine {
    /// Whether the application ran the round's block in `round`, and accepted it.
    pub(super) fn is_processed(&self, round: i32) -> bool {
        let (Some(block), Some(uncommitted)) =
            (&self.state.proposal_block, &self.state.uncommitted)
        else {
            return false;
        };
        uncommitted.processed
            && uncommitted.height == block.height()
            && uncommitted.round == round
            && uncommitted.outcome.app_hash == block.header.app_hash
            && uncommitted.outcome.results_hash.as_slice() == block.header.results_hash
            && self.state.processed_block_id == block.id
    }

    /// Has the application run the round's block in `round`, unless that is the last thing it did.
    pub(super) fn ensure_processed(&mut self, env: &mut dyn Env, round: i32) -> Act {
        let Some(block) = self.state.proposal_block.clone() else {
            return Err(Stop::Broken(ConsensusError::Refused(
                "proposal",
                "its block is not here",
            )));
        };
        if self.is_processed(round) {
            return Ok(());
        }
        // Without them nothing is run, and what was run last still counts.
        let witnesses = self.held_witnesses(&block)?;
        match self.process(env, &block, witnesses, round) {
            Ok(uncommitted) => {
                self.state.uncommitted = Some(uncommitted);
                self.state.processed_block_id = block.id.clone();
                Ok(())
            }
            Err(stop) => {
                self.state.uncommitted = None;
                self.state.processed_block_id = BlockId::default();
                Err(stop)
            }
        }
    }

    /// Goes back to this round's proposal after a commit made the application run its block in
    /// another round.
    pub(super) fn ensure_own_round(&mut self, env: &mut dyn Env) -> Act {
        let state = &self.state;
        let (Some(uncommitted), Some(proposal), Some(block)) =
            (&state.uncommitted, &state.proposal, &state.proposal_block)
        else {
            return Ok(());
        };
        if uncommitted.round == state.round
            || !self.is_processed(uncommitted.round)
            || block.id != proposal.block_id
        {
            return Ok(());
        }
        self.ensure_processed(env, state.round)
    }

    fn process(
        &mut self,
        env: &mut dyn Env,
        block: &Block,
        witnesses: Witnesses,
        round: i32,
    ) -> Act<Uncommitted> {
        self.validate_block(env, block)?;
        let response = env.process_proposal(RequestProcessProposal::from_block(
            block,
            round,
            self.chain.initial_height,
            &self.chain.validators,
            witnesses,
        ))?;
        if response.status == i32::from(ProposalStatus::Unknown) {
            return Err(Stop::Broken(ConsensusError::Application(
                "no verdict on a proposal".to_string(),
            )));
        }
        if response.status != i32::from(ProposalStatus::Accept) {
            return Err(ConsensusError::Rejected.into());
        }
        check_response(&response.app_hash, response.tx_results.len(), block)
            .map_err(Stop::Broken)?;
        let outcome = self
            .chain
            .outcome(self.bls.as_ref(), Changes::from(&response))
            .map_err(Stop::Broken)?;
        self.chain.validate_outcome(block, &outcome)?;
        Ok(Uncommitted {
            height: block.height(),
            round,
            processed: true,
            outcome,
            response,
        })
    }

    /// Checks everything about a block that needs no application.
    pub(super) fn validate_block(&mut self, env: &mut dyn Env, block: &Block) -> Act {
        let key = validation_key(block);
        if self.execution.validated.contains(&key) {
            return Ok(());
        }
        self.chain.validate_block(self.bls.as_ref(), block)?;
        // Not every node has the keys to judge evidence, so it counts for the prevote and nothing
        // else. By the older rule it makes the block a bad one.
        if !self.chain.params.fixes_validators() && !env.check_evidence(&block.evidence)? {
            return Err(ConsensusError::Refused("block", "its evidence is not good").into());
        }
        if self.is_ordering()
            && !env.check_completed_commit(block.height(), block.completed_commit.as_ref())?
        {
            return Err(
                ConsensusError::Refused("order", "it holds another completed commit").into(),
            );
        }
        self.execution.validated.insert(key);
        Ok(())
    }

    /// Checks the round's block against what the application answered last.
    pub(super) fn validate_processed(&mut self, env: &mut dyn Env) -> Act {
        let missing = || ConsensusError::Refused("block", "the application did not run it");
        let block = self.state.proposal_block.clone().ok_or_else(missing)?;
        self.validate_block(env, &block)?;
        let uncommitted = self.state.uncommitted.as_ref().ok_or_else(missing)?;
        Ok(self.chain.validate_outcome(&block, &uncommitted.outcome)?)
    }

    /// Refuses a commit that is known to be bad before the application runs its block again.
    pub(super) fn refuse_unprocessed_commit(&self, commit: &Commit) -> Act {
        if self.is_processed(commit.round) {
            return Ok(());
        }
        match self.expectation(commit) {
            Some(expectation) if expectation.rejected || !expectation.matches(commit) => {
                Err(REJECTED_COMMIT.into())
            }
            _ => Ok(()),
        }
    }

    fn expectation(&self, commit: &Commit) -> Option<&Expectation> {
        if self.execution.height != commit.height {
            return None;
        }
        self.execution
            .expectations
            .get(&(commit.round, commit.block_id.clone()))
    }

    /// Asks the application whether the extensions of a commit are good.
    pub(super) fn verify_commit_extensions(&mut self, env: &mut dyn Env, commit: &Commit) -> Act {
        if self
            .expectation(commit)
            .is_some_and(|expectation| expectation.rejected && expectation.matches(commit))
        {
            return Err(REJECTED_COMMIT.into());
        }
        let verified = self.verify_extensions(
            env,
            &commit.block_id,
            commit.height,
            commit.round,
            None,
            &commit.threshold_vote_extensions,
        );
        let Err(Stop::Refused(_)) = verified else {
            return verified;
        };
        if self.expectation(commit).is_none() {
            if !self.is_processed(commit.round) {
                return Err(REJECTED_COMMIT.into());
            }
            let extensions =
                self.extend_vote(env, &commit.block_id, commit.height, commit.round)?;
            if self.execution.height != commit.height {
                self.execution.height = commit.height;
                self.execution.expectations.clear();
            }
            let expectation = Expectation {
                extensions,
                rejected: false,
            };
            self.execution
                .expectations
                .insert((commit.round, commit.block_id.clone()), expectation);
        }
        if let Some(expectation) = self
            .execution
            .expectations
            .get_mut(&(commit.round, commit.block_id.clone()))
        {
            expectation.rejected |= expectation.matches(commit);
        }
        Err(REJECTED_COMMIT.into())
    }

    /// Asks the application whether the extensions of a vote or commit are good.
    pub(super) fn verify_extensions(
        &mut self,
        env: &mut dyn Env,
        block_id: &BlockId,
        height: i64,
        round: i32,
        validator: Option<&[u8; 32]>,
        extensions: &[pb::VoteExtension],
    ) -> Act {
        let response = env.verify_vote_extension(RequestVerifyVoteExtension {
            hash: block_id.hash.clone(),
            validator_pro_tx_hash: validator.map(|hash| hash.to_vec()).unwrap_or_default(),
            height,
            round,
            vote_extensions: extensions
                .iter()
                .map(|extension| ExtendVoteExtension {
                    r#type: extension.r#type,
                    extension: extension.extension.clone(),
                    sign_request_id: extension
                        .sign_request_id
                        .clone()
                        .filter(|id| !id.is_empty()),
                })
                .collect(),
        })?;
        if response.status == i32::from(VerifyStatus::Accept) {
            Ok(())
        } else {
            Err(REJECTED.into())
        }
    }

    /// Asks the application for the extensions of this validator's precommit.
    pub(super) fn extend_vote(
        &mut self,
        env: &mut dyn Env,
        block_id: &BlockId,
        height: i64,
        round: i32,
    ) -> Result<Vec<pb::VoteExtension>, Halt> {
        let response = env.extend_vote(RequestExtendVote {
            hash: block_id.hash.clone(),
            height,
            round,
        })?;
        response
            .vote_extensions
            .into_iter()
            .map(|extension| {
                match VoteExtensionType::try_from(extension.r#type) {
                    Ok(VoteExtensionType::Default) | Err(_) => {
                        return Err(halt("the application made an unknown vote extension"))
                    }
                    Ok(_) => {}
                }
                Ok(pb::VoteExtension {
                    r#type: extension.r#type,
                    extension: extension.extension,
                    signature: Vec::new(),
                    sign_request_id: extension.sign_request_id,
                })
            })
            .collect()
    }

    /// Has the application fill a new block for this round.
    pub(super) fn create_block(
        &mut self,
        env: &mut dyn Env,
        proposer: [u8; 32],
        round: i32,
    ) -> Result<NewBlock, Halt> {
        let height = self.state.height;
        let chain = self.chain.clone();
        let last_commit = if height == chain.initial_height {
            Commit::empty()
        } else {
            let commit = self.state.last_commit.as_deref();
            commit
                .cloned()
                .ok_or_else(|| halt("the last block has no commit"))?
        };
        let time = if self.starts_at_genesis() {
            chain.last_block_time.into()
        } else {
            env.now()?
        };
        let (evidence, evidence_size) = env.pending_evidence(chain.params.evidence_max_bytes)?;
        let commit_size = last_commit.to_proto().encoded_len() as i64;
        let local_last_commit = last_commit_info(chain.initial_height, height, &last_commit);
        let misbehavior = abci_misbehavior(&evidence);
        let (max_witness_bytes, commitment_size) = match chain.params.allows_witnesses() {
            true => (chain.params.max_witness_bytes, MAX_COMMITMENT_SIZE),
            false => (0, 0),
        };
        let seed_size = match chain.params.releases_seeds() {
            true => MAX_SEED_SIZE,
            false => 0,
        };
        let completed_commit = match self.is_ordering() {
            true => env.completed_commit(height)?,
            false => None,
        };
        let ahead = pb::OrderedAhead {
            completed_commit: completed_commit.as_ref().map(Commit::to_proto),
        }
        .encode_to_vec();
        let max_bytes = self.max_block_bytes()
            - BLOCK_OVERHEAD
            - commit_size
            - ahead.len() as i64
            - evidence_size
            - commitment_size
            - seed_size;
        if max_bytes < 0 {
            return Err(halt("the block size leaves no room for transactions"));
        }
        let offered = env.transactions(max_bytes, chain.params.block_max_gas, max_witness_bytes)?;
        let (offered, mut witnesses): (Vec<_>, Vec<_>) = offered
            .into_iter()
            .map(
                |Witnessed {
                     transaction,
                     witness,
                 }| (transaction, witness),
            )
            .unzip();
        if witnesses.iter().all(Vec::is_empty) {
            witnesses.clear();
        }

        let mut block = self.draft_block(proposer, time, last_commit, evidence);
        let Some(header) = &mut block.header else {
            return Err(halt("a block without a header"));
        };
        let mut response = env.prepare_proposal(RequestPrepareProposal {
            max_tx_bytes: max_bytes,
            txs: offered.clone(),
            local_last_commit: Some(local_last_commit),
            misbehavior,
            height,
            time: header.time,
            next_validators_hash: header.next_validators_hash.clone(),
            round,
            core_chain_locked_height: chain.last_core_chain_locked_height,
            proposer_pro_tx_hash: header.proposer_pro_tx_hash.clone(),
            proposed_app_version: header.proposed_app_version,
            version: header.version,
            quorum_hash: chain.validators.quorum_hash.to_vec(),
            witnesses,
            max_witness_bytes,
            last_block_seed: seed_bytes(self.completion.seed.as_ref()),
        })?;
        let sealed = self.seal(block, &mut response, &offered, max_bytes, &ahead)?;
        for transaction in &sealed.removed {
            env.remove_transaction(transaction)?;
        }
        self.state.uncommitted = Some(Uncommitted {
            height,
            round,
            processed: false,
            outcome: sealed.outcome,
            response: ResponseProcessProposal {
                status: ProposalStatus::Accept.into(),
                app_hash: response.app_hash,
                tx_results: response.tx_results,
                consensus_param_updates: response.consensus_param_updates,
                validator_set_update: response.validator_set_update,
                seed_required: response.seed_required,
                announcement: response.announcement,
                ..Default::default()
            },
        });
        self.state.processed_block_id = BlockId::default();
        Ok(sealed.block)
    }

    /// Makes the block that completes an order of what the application kept of it.
    pub(super) fn build_block(
        &self,
        order: &Order,
        mut response: ResponsePrepareProposal,
    ) -> Result<NewBlock, Halt> {
        let (ordered, header) = (&order.block, &order.block.header);
        let last_commit = self.state.last_commit.as_deref();
        let last_commit = last_commit.ok_or_else(|| halt("the last block has no commit"))?;
        let mut block = self.draft_block(
            chain_proposer(header)?,
            ordered.time(),
            last_commit.clone(),
            ordered.evidence.clone(),
        );
        let app_version = header.version.unwrap_or_default().app;
        if response.app_version != app_version {
            return Err(halt("the application built a block of another version"));
        }
        if let Some(draft) = &mut block.header {
            draft.proposed_app_version = header.proposed_app_version;
        }
        response
            .core_chain_lock_update
            .clone_from(&ordered.core_chain_lock);
        let size = self.chain.params.block_max_bytes;
        let sealed = self.seal(block, &mut response, &ordered.transactions, size, &[])?;
        Ok(sealed.block)
    }

    /// The most bytes a block may have. An order leaves room for the commit that its block holds.
    pub(super) fn max_block_bytes(&self) -> i64 {
        match self.is_ordering() {
            true => self.chain.params.block_max_bytes - ROOM_OF_ORDER,
            false => self.chain.params.block_max_bytes,
        }
    }

    /// Completes a draft with what the application answered. `ahead` goes after the block's bytes.
    fn seal(
        &self,
        mut block: pb::Block,
        response: &mut ResponsePrepareProposal,
        offered: &[Vec<u8>],
        max_bytes: i64,
        ahead: &[u8],
    ) -> Result<Sealed, Halt> {
        let chain = &self.chain;
        let Selected {
            transactions,
            witnesses,
            removed,
        } = select_transactions(response, offered, max_bytes)
            .map_err(|reason| halt(&format!("the application's proposal: {reason}")))?;
        let Some(header) = &mut block.header else {
            return Err(halt("a block without a header"));
        };

        let broken = |error: ConsensusError| Halt(format!("the application's proposal: {error}"));
        let changes = Changes {
            app_hash: &response.app_hash,
            tx_results: &response.tx_results,
            params: response.consensus_param_updates.as_ref(),
            validators: response.validator_set_update.as_ref(),
            seed_required: response.seed_required,
        };
        let outcome = chain.outcome(self.bls.as_ref(), changes).map_err(broken)?;
        let witness_parts = make_parts(&transactions, &witnesses, &chain.params).map_err(broken)?;
        if let Some(lock) = &response.core_chain_lock_update {
            check_core_chain_lock(lock).map_err(broken)?;
        }
        let core_chain_lock = response
            .core_chain_lock_update
            .take()
            .filter(|lock| lock.core_block_height > chain.last_core_chain_locked_height);

        header.version = Some(Consensus {
            block: BLOCK_PROTOCOL,
            app: response.app_version,
        });
        header.data_hash = digest::data_hash(&transactions).to_vec();
        header.app_hash.clone_from(&outcome.app_hash);
        header.results_hash = outcome.results_hash.to_vec();
        header.next_validators_hash = outcome.validators.hash().to_vec();
        header.next_consensus_hash = outcome.params.hash().to_vec();
        header.core_chain_locked_height = core_chain_lock
            .as_ref()
            .map_or(chain.last_core_chain_locked_height, |lock| {
                lock.core_block_height
            });
        block.data = Some(pb::Data { txs: transactions });
        block.core_chain_lock = core_chain_lock;
        block.witness_part_set_header = witness_parts
            .as_ref()
            .map(|parts| parts.header().to_proto());

        let bytes = [block.encode_to_vec().as_slice(), ahead].concat();
        let parts = PartSet::from_bytes(&bytes);
        if chain.params.commits_to_all() && parts.byte_size() > self.max_block_bytes() {
            return Err(halt("the application's proposal makes too large a block"));
        }
        let block = Block::from_parts(&parts, &chain.params).map_err(broken)?;
        Ok(Sealed {
            block: (Arc::new(block), Arc::new(parts), witness_parts),
            outcome,
            removed,
        })
    }

    /// A block with everything the application does not decide.
    fn draft_block(
        &self,
        proposer: [u8; 32],
        time: Time,
        last_commit: Commit,
        evidence: Vec<pb::DuplicateVoteEvidence>,
    ) -> pb::Block {
        let chain = &self.chain;
        let encoded: Vec<_> = evidence.iter().map(prost::Message::encode_to_vec).collect();
        let validators_hash = chain.validators.hash().to_vec();
        let params_hash = chain.params.hash().to_vec();
        pb::Block {
            header: Some(pb::Header {
                version: Some(Consensus {
                    block: BLOCK_PROTOCOL,
                    app: chain.last_app_version,
                }),
                chain_id: chain.chain_id.clone(),
                height: self.state.height,
                time: Some(time.into()),
                last_block_id: Some(chain.last_block_id.to_proto()),
                last_commit_hash: digest::commit_hash(&last_commit.threshold_block_signature)
                    .to_vec(),
                next_validators_hash: validators_hash.clone(),
                validators_hash,
                next_consensus_hash: params_hash.clone(),
                consensus_hash: params_hash,
                evidence_hash: digest::evidence_hash(&encoded).to_vec(),
                proposer_pro_tx_hash: proposer.to_vec(),
                proposed_app_version: self.config.proposed_app_version,
                ..Default::default()
            }),
            data: None,
            evidence: Some(evidence_list(&evidence)),
            last_commit: Some(last_commit.to_proto()),
            core_chain_lock: None,
            witness_part_set_header: None,
            last_block_seed: self.completion.seed.as_ref().map(BlockSeed::to_proto),
        }
    }

    /// Has the application commit the round's block, and gives the state from the next height.
    pub(super) fn finalize(
        &mut self,
        env: &mut dyn Env,
        block: &Block,
        commit: &Commit,
        decided_at: Time,
    ) -> Result<(Arc<ChainState>, bool), Halt> {
        let uncommitted = self
            .state
            .uncommitted
            .as_ref()
            .ok_or_else(|| halt("a decided block the application did not run"))?;
        env.end_height(block.height(), &uncommitted.response)?;
        let response = env.finalize_block(RequestFinalizeBlock {
            commit: Some(CommitInfo::from(commit)),
            misbehavior: abci_misbehavior(&block.evidence),
            hash: block.id.hash.clone(),
            height: block.height(),
            round: commit.round,
            block: Some(block.to_proto()),
            block_id: Some(commit.block_id.to_proto()),
        })?;
        let next = self
            .chain
            .next(block, commit.round, uncommitted.outcome.clone())
            .map_err(|error| Halt(error.to_string()))?;
        env.decided(Decided {
            state: &next,
            block,
            response: &uncommitted.response,
            retain_height: response.retain_height,
            beginning: Beginning {
                start_time: decided_at,
                commit_time: Some(decided_at),
                propose_immediately: response.propose_next_block_immediately,
                peers: self.peers.clone(),
                catch_up: self.catch_up,
            },
        })?;
        self.execution.validated.clear();
        Ok((Arc::new(next), response.propose_next_block_immediately))
    }
}

fn chain_proposer(header: &pb::Header) -> Result<[u8; 32], Halt> {
    let proposer = header.proposer_pro_tx_hash.as_slice();
    proposer
        .try_into()
        .map_err(|_| halt("an order without a proposer"))
}

/// An order as a proposal to run. The block that comes of it follows another one, whose commit it
/// holds.
pub(super) fn ordered_request(
    chain: &ChainState,
    order: &Order,
    last_commit: Option<&Commit>,
) -> Result<RequestProcessProposal, Halt> {
    let last_commit = last_commit.ok_or_else(|| halt("the last block has no commit"))?;
    let request = RequestProcessProposal::from_block(
        &order.block,
        0,
        chain.initial_height,
        &chain.validators,
        Witnesses::None,
    );
    Ok(RequestProcessProposal {
        proposed_last_commit: Some(last_commit.into()),
        next_validators_hash: Vec::new(),
        witnesses: order.witnesses.clone(),
        ..request
    })
}

/// What a header's hash leaves out: the core chain locked height, the lock itself, the commit's
/// fields next to its signature, and the commit of a completed block in an order.
pub(super) fn validation_key(block: &Block) -> [u8; 32] {
    let rest = pb::Block {
        data: None,
        evidence: None,
        ..block.to_proto()
    };
    let mut bytes = rest.encode_to_vec();
    if let Some(completed) = &block.completed_commit {
        bytes.extend(completed.to_proto().encode_to_vec());
    }
    sha256(&bytes)
}

impl RequestProcessProposal {
    /// Asks the application to run a block that `validators` decide in `round`.
    pub fn from_block(
        block: &Block,
        round: i32,
        initial_height: i64,
        validators: &ValidatorSet,
        witnesses: Witnesses,
    ) -> Self {
        let has_witnesses = witnesses != Witnesses::None;
        let witnesses_omitted = witnesses == Witnesses::Omitted;
        let header = &block.header;
        Self {
            txs: block.transactions.clone(),
            proposed_last_commit: Some(last_commit_info(
                initial_height,
                header.height,
                &block.last_commit,
            )),
            misbehavior: abci_misbehavior(&block.evidence),
            hash: block.id.hash.clone(),
            height: header.height,
            round,
            time: header.time,
            next_validators_hash: header.next_validators_hash.clone(),
            core_chain_locked_height: header.core_chain_locked_height,
            core_chain_lock_update: block.core_chain_lock.clone(),
            proposer_pro_tx_hash: header.proposer_pro_tx_hash.clone(),
            proposed_app_version: header.proposed_app_version,
            version: header.version,
            quorum_hash: validators.quorum_hash.to_vec(),
            witnesses: match witnesses {
                Witnesses::Held(witnesses) => witnesses,
                Witnesses::None | Witnesses::Omitted => Vec::new(),
            },
            witnesses_omitted,
            witness_part_set_header: block
                .witnesses
                .as_ref()
                .filter(|_| has_witnesses)
                .map(PartSetHeader::to_proto),
            last_block_seed: seed_bytes(block.last_block_seed.as_ref()),
        }
    }
}

/// A seed as the application gets it, which is empty when there is none.
pub(super) fn seed_bytes(seed: Option<&BlockSeed>) -> Vec<u8> {
    seed.map_or(Vec::new(), |seed| seed.signature.to_vec())
}

impl From<&Commit> for CommitInfo {
    fn from(commit: &Commit) -> Self {
        Self {
            round: commit.round,
            quorum_hash: commit.quorum_hash.clone(),
            block_signature: commit.threshold_block_signature.clone(),
            threshold_vote_extensions: commit.threshold_vote_extensions.clone(),
        }
    }
}

fn last_commit_info(initial_height: i64, height: i64, commit: &Commit) -> CommitInfo {
    if height == initial_height {
        CommitInfo::default()
    } else {
        commit.into()
    }
}

/// Evidence as the application hears of it.
pub fn abci_misbehavior(evidence: &[pb::DuplicateVoteEvidence]) -> Vec<Misbehavior> {
    evidence
        .iter()
        .map(|evidence| {
            let vote = evidence.vote_a.as_ref();
            Misbehavior {
                r#type: MisbehaviorType::DuplicateVote.into(),
                validator: Some(AbciValidator {
                    pro_tx_hash: vote
                        .map(|vote| vote.validator_pro_tx_hash.clone())
                        .unwrap_or_default(),
                    power: evidence.validator_power,
                }),
                height: vote.map_or(0, |vote| vote.height),
                time: evidence.timestamp,
                total_voting_power: evidence.total_voting_power,
            }
        })
        .collect()
}

/// What the application made of the offered transactions.
#[derive(Default)]
struct Selected {
    /// The block's transactions.
    transactions: Vec<Vec<u8>>,
    /// The witness of each of them.
    witnesses: Vec<Vec<u8>>,
    /// The transactions to forget.
    removed: Vec<Vec<u8>>,
}

/// Checks what the application did with the offered transactions.
fn select_transactions(
    response: &ResponsePrepareProposal,
    offered: &[Vec<u8>],
    max_bytes: i64,
) -> Result<Selected, &'static str> {
    if response.app_hash.len() != 32 {
        return Err("the application hash is not 32 bytes");
    }
    if response.app_version == 0 {
        return Err("no application version");
    }
    let offered: BTreeSet<&[u8]> = offered.iter().map(Vec::as_slice).collect();
    let mut seen = BTreeSet::new();
    let mut selected = Selected::default();
    let mut size = 0;
    for record in &response.tx_records {
        let transaction = record.tx.as_slice();
        if !seen.insert(transaction) {
            return Err("the same transaction twice");
        }
        let known = offered.contains(transaction);
        let action = TxAction::try_from(record.action).unwrap_or(TxAction::Unknown);
        match action {
            TxAction::Unknown => return Err("a transaction without an action"),
            TxAction::Added if known => return Err("an offered transaction is called new"),
            TxAction::Unmodified | TxAction::Removed | TxAction::Delayed if !known => {
                return Err("a new transaction is called offered")
            }
            TxAction::Added | TxAction::Unmodified => {
                size += transaction.len() as i64;
                selected.transactions.push(transaction.to_vec());
                selected.witnesses.push(record.witness.clone());
            }
            TxAction::Removed => selected.removed.push(transaction.to_vec()),
            TxAction::Delayed => {}
        }
    }
    if size > max_bytes {
        return Err("too many bytes of transactions");
    }
    if response.tx_results.len() != selected.transactions.len() {
        return Err("the number of transaction results differs");
    }
    Ok(selected)
}
