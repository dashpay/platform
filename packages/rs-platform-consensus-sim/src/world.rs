//! A made-up network: quorums whose keys are known, an application, and the messages other
//! validators could send.

use std::collections::BTreeMap;
use std::sync::Arc;

use platform_consensus::proto::abci::response_process_proposal::ProposalStatus;
use platform_consensus::proto::abci::response_verify_vote_extension::VerifyStatus;
use platform_consensus::proto::abci::tx_record::TxAction;
use platform_consensus::proto::abci::{
    ExecTxResult, ExtendVoteExtension, RequestExtendVote, RequestFinalizeBlock,
    RequestPrepareProposal, RequestProcessProposal, RequestVerifyVoteExtension, ResponseExtendVote,
    ResponseFinalizeBlock, ResponsePrepareProposal, ResponseProcessProposal,
    ResponseVerifyVoteExtension, TxRecord, ValidatorSetUpdate, ValidatorUpdate,
};
use platform_consensus::proto::crypto::{public_key, PublicKey};
use platform_consensus::proto::types as pb;
use platform_consensus::proto::types::VoteExtensionType;
use platform_consensus::proto::version::Consensus;
use platform_consensus::{
    commit_sign_hash, digest, quorum_params, vote_extension_sign_hash, Block, BlockId, ChainState,
    Changes, Commit, ConsensusError, ConsensusParams, PartSet, QuorumKey, SignatureScheme, Time,
    Validator, ValidatorSet, Vote, VoteType, MILLISECOND, SECOND, VALIDATOR_POWER,
};
use prost::Message;
use sha2::{Digest, Sha256};

/// The hash the made-up content comes from.
pub fn hash(parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u32).to_le_bytes());
        hasher.update(part);
    }
    hasher.finalize().into()
}

/// A quorum with the keys of all its members.
pub struct Quorum {
    /// The validator set.
    pub set: ValidatorSet,
    key: QuorumKey,
    shares: BTreeMap<[u8; 32], QuorumKey>,
}

/// The networks' validators: masternodes by number, and quorums by number.
pub struct World {
    seed: [u8; 32],
    /// The quorum type all quorums have.
    pub quorum_type: u8,
    size: usize,
    quorums: BTreeMap<[u8; 32], Arc<Quorum>>,
}

impl World {
    /// A world whose quorums have this type and size.
    pub fn new(seed: u64, quorum_type: u8, size: usize) -> Self {
        Self {
            seed: hash(&[b"world", &seed.to_le_bytes()]),
            quorum_type,
            size,
            quorums: BTreeMap::new(),
        }
    }

    /// The proTxHash of a masternode.
    pub fn masternode(&self, number: u64) -> [u8; 32] {
        hash(&[b"masternode", &self.seed, &number.to_le_bytes()])
    }

    /// A quorum, made the first time it is asked for. Its members are the masternodes from
    /// `number` on, so that quorums with near numbers share members.
    pub fn quorum(&mut self, number: u64) -> Result<Arc<Quorum>, ConsensusError> {
        let quorum_hash = hash(&[b"quorum", &self.seed, &number.to_le_bytes()]);
        if let Some(quorum) = self.quorums.get(&quorum_hash) {
            return Ok(quorum.clone());
        }
        let mut members: Vec<_> = (0..self.size as u64)
            .map(|index| self.masternode(number + index))
            .collect();
        members.sort();
        let threshold = quorum_params(self.quorum_type)
            .map_or(self.size * 2 / 3 + 1, |(_, threshold)| threshold);
        let (key, shares) = QuorumKey::split(&quorum_hash, threshold, &members)?;
        let set = ValidatorSet {
            validators: members
                .iter()
                .zip(&shares)
                .map(|(member, share)| Validator {
                    pro_tx_hash: *member,
                    public_key: Some(share.public_key().to_vec()),
                    voting_power: VALIDATOR_POWER,
                    node_address: String::new(),
                })
                .collect(),
            threshold_public_key: key.public_key().to_vec(),
            quorum_hash,
            quorum_type: self.quorum_type,
            voting_power_threshold: 0,
            has_public_keys: true,
        };
        let quorum = Arc::new(Quorum {
            set,
            key,
            shares: members.into_iter().zip(shares).collect(),
        });
        self.quorums.insert(quorum_hash, quorum.clone());
        Ok(quorum)
    }

    /// The quorum of a validator set.
    pub fn quorum_of(&self, validators: &ValidatorSet) -> Option<&Arc<Quorum>> {
        self.quorums.get(&validators.quorum_hash)
    }
}

impl Quorum {
    /// A member's signature.
    pub fn sign(&self, member: &[u8; 32], sign_hash: &[u8; 32]) -> Option<Vec<u8>> {
        Some(self.shares.get(member)?.sign(sign_hash).to_vec())
    }

    /// The whole quorum's signature.
    pub fn sign_together(&self, sign_hash: &[u8; 32]) -> Vec<u8> {
        self.key.sign(sign_hash).to_vec()
    }

    /// A member's vote, with extensions that are still to be signed.
    pub fn vote(
        &self,
        chain_id: &str,
        member: &[u8; 32],
        vote_type: VoteType,
        (height, round): (i64, i32),
        block_id: &BlockId,
        extensions: Vec<pb::VoteExtension>,
    ) -> Option<Vote> {
        let mut vote = Vote {
            vote_type,
            height,
            round,
            block_id: block_id.clone(),
            pro_tx_hash: *member,
            index: self.set.index_of(member)? as i32,
            signature: Vec::new(),
            extensions,
        };
        self.sign_vote(chain_id, &mut vote)?;
        Some(vote)
    }

    /// Signs a member's vote.
    pub fn sign_vote(&self, chain_id: &str, vote: &mut Vote) -> Option<()> {
        let (quorum_type, quorum_hash) = (self.set.quorum_type, &self.set.quorum_hash);
        let hashes = vote
            .extension_sign_hashes(chain_id, quorum_type, quorum_hash)
            .ok()?;
        let member = vote.pro_tx_hash;
        vote.signature = self.sign(&member, &vote.sign_hash(chain_id, quorum_type, quorum_hash))?;
        for (extension, sign_hash) in vote.extensions.iter_mut().zip(hashes) {
            extension.signature = self.sign(&member, &sign_hash)?;
        }
        Some(())
    }

    /// The quorum's commit of a block.
    pub fn commit(
        &self,
        chain_id: &str,
        (height, round): (i64, i32),
        block_id: &BlockId,
        mut extensions: Vec<pb::VoteExtension>,
    ) -> Option<Commit> {
        let (quorum_type, quorum_hash) = (self.set.quorum_type, self.set.quorum_hash);
        for extension in &mut extensions {
            let sign_hash = vote_extension_sign_hash(
                chain_id,
                quorum_type,
                &quorum_hash,
                height,
                round,
                extension,
            )
            .ok()??;
            extension.signature = self.sign_together(&sign_hash);
        }
        let mut commit = Commit {
            height,
            round,
            block_id: block_id.clone(),
            quorum_hash,
            threshold_block_signature: Vec::new(),
            threshold_vote_extensions: extensions,
        };
        commit.threshold_block_signature =
            self.sign_together(&commit_sign_hash(chain_id, quorum_type, &commit));
        Some(commit)
    }
}

/// An application whose answers follow from the requests alone, so that every node's is the
/// same. Transactions tell it what to do:
///
/// - `reject…` and `unknown…` make it refuse a proposal, or say nothing about it;
/// - `quorum…` with a number hands the chain to another quorum, `bare…` to one whose members'
///   keys it leaves out;
/// - `params…` with a number changes the consensus parameters.
#[derive(Clone)]
pub struct App {
    /// Whether blocks have vote extensions.
    pub extends_votes: bool,
}

fn number(transaction: &[u8], prefix: &[u8]) -> Option<u64> {
    let digits = transaction.strip_prefix(prefix)?;
    std::str::from_utf8(digits).ok()?.parse().ok()
}

struct Executed {
    app_hash: Vec<u8>,
    tx_results: Vec<ExecTxResult>,
    params: Option<pb::ConsensusParams>,
    validators: Option<ValidatorSetUpdate>,
}

impl App {
    fn execute(
        &self,
        world: &mut World,
        height: i64,
        transactions: &[Vec<u8>],
    ) -> Result<Executed, ConsensusError> {
        let mut executed = Executed {
            app_hash: Vec::new(),
            tx_results: Vec::new(),
            params: None,
            validators: None,
        };
        let mut content = vec![height.to_le_bytes().to_vec()];
        for transaction in transactions {
            content.push(transaction.clone());
            executed.tx_results.push(ExecTxResult {
                code: u32::from(transaction.len() % 7 == 0),
                data: transaction.iter().rev().take(4).copied().collect(),
                gas_used: transaction.len() as i64,
                info: "info is left out of the hash".to_string(),
                ..Default::default()
            });
            if let Some(number) = number(transaction, b"quorum") {
                executed.validators = Some(update(&world.quorum(number)?.set, true));
            }
            if let Some(number) = number(transaction, b"bare") {
                executed.validators = Some(update(&world.quorum(number)?.set, false));
            }
            if let Some(number) = number(transaction, b"params") {
                executed.params = Some(params_update(number));
            }
        }
        let content: Vec<_> = content.iter().map(Vec::as_slice).collect();
        executed.app_hash = hash(&content).to_vec();
        Ok(executed)
    }

    /// Answers `PrepareProposal`: keeps most transactions, and may add a core chain lock.
    pub fn prepare(
        &self,
        world: &mut World,
        request: &RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, ConsensusError> {
        let action = |transaction: &Vec<u8>| {
            if transaction.starts_with(b"drop") {
                TxAction::Removed
            } else if transaction.starts_with(b"later") {
                TxAction::Delayed
            } else {
                TxAction::Unmodified
            }
        };
        let mut records: Vec<_> = request
            .txs
            .iter()
            .map(|transaction| (transaction.clone(), action(transaction)))
            .collect();
        if request.height % 3 == 0 {
            records.push((
                format!("added at {}", request.height).into_bytes(),
                TxAction::Added,
            ));
        }
        let included: Vec<_> = records
            .iter()
            .filter(|(_, action)| matches!(action, TxAction::Unmodified | TxAction::Added))
            .map(|(transaction, _)| transaction.clone())
            .collect();
        let executed = self.execute(world, request.height, &included)?;
        Ok(ResponsePrepareProposal {
            tx_records: records
                .into_iter()
                .map(|(tx, action)| TxRecord {
                    action: action.into(),
                    tx,
                })
                .collect(),
            app_hash: executed.app_hash,
            tx_results: executed.tx_results,
            consensus_param_updates: executed.params,
            core_chain_lock_update: (request.height % 2 == 0).then(|| {
                core_chain_lock(request.core_chain_locked_height + (request.height % 3) as u32)
            }),
            validator_set_update: executed.validators,
            app_version: 7,
        })
    }

    /// Answers `ProcessProposal`.
    pub fn process(
        &self,
        world: &mut World,
        request: &RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, ConsensusError> {
        let has = |prefix: &[u8]| request.txs.iter().any(|tx| tx.starts_with(prefix));
        let status = if has(b"unknown") {
            ProposalStatus::Unknown
        } else if has(b"reject") {
            ProposalStatus::Reject
        } else {
            ProposalStatus::Accept
        };
        self.answer(world, request.height, &request.txs, status)
    }

    fn answer(
        &self,
        world: &mut World,
        height: i64,
        transactions: &[Vec<u8>],
        status: ProposalStatus,
    ) -> Result<ResponseProcessProposal, ConsensusError> {
        let executed = self.execute(world, height, transactions)?;
        Ok(ResponseProcessProposal {
            status: status.into(),
            app_hash: executed.app_hash,
            tx_results: executed.tx_results,
            consensus_param_updates: executed.params,
            validator_set_update: executed.validators,
            ..Default::default()
        })
    }

    /// The extensions of the precommits for a block in a round.
    pub fn extensions(
        &self,
        block_hash: &[u8],
        height: i64,
        round: i32,
    ) -> Vec<ExtendVoteExtension> {
        if !self.extends_votes {
            return Vec::new();
        }
        let content = hash(&[block_hash, &height.to_le_bytes(), &round.to_le_bytes()]);
        let withdrawals = (0..u64::from(content[0] % 3)).map(|index| {
            // A withdrawal's signature does not depend on the round.
            let request = [b"\x06plwdtx", index.to_le_bytes().as_slice()].concat();
            ExtendVoteExtension {
                r#type: VoteExtensionType::ThresholdRecoverRaw.into(),
                extension: hash(&[block_hash, &request]).to_vec(),
                sign_request_id: Some(request),
            }
        });
        let mut extensions = vec![ExtendVoteExtension {
            r#type: VoteExtensionType::ThresholdRecover.into(),
            extension: content[..8].to_vec(),
            sign_request_id: None,
        }];
        extensions.extend(withdrawals);
        extensions
    }

    /// The extensions as a vote holds them, without signatures.
    pub fn vote_extensions(
        &self,
        block_hash: &[u8],
        height: i64,
        round: i32,
    ) -> Vec<pb::VoteExtension> {
        self.extensions(block_hash, height, round)
            .into_iter()
            .map(|extension| pb::VoteExtension {
                r#type: extension.r#type,
                extension: extension.extension,
                signature: Vec::new(),
                sign_request_id: extension.sign_request_id,
            })
            .collect()
    }

    /// Answers `ExtendVote`.
    pub fn extend(&self, request: &RequestExtendVote) -> ResponseExtendVote {
        ResponseExtendVote {
            vote_extensions: self.extensions(&request.hash, request.height, request.round),
        }
    }

    /// Answers `VerifyVoteExtension`.
    pub fn verify(&self, request: &RequestVerifyVoteExtension) -> ResponseVerifyVoteExtension {
        let expected = self.extensions(&request.hash, request.height, request.round);
        ResponseVerifyVoteExtension {
            status: if request.vote_extensions == expected {
                VerifyStatus::Accept
            } else {
                VerifyStatus::Reject
            }
            .into(),
        }
    }

    /// Answers `FinalizeBlock`: every fourth height wants the next block at once.
    pub fn finalize(&self, request: &RequestFinalizeBlock) -> ResponseFinalizeBlock {
        ResponseFinalizeBlock {
            retain_height: 0,
            propose_next_block_immediately: request.height % 4 == 0,
        }
    }

    /// A block another validator could propose, whatever the application thinks of it.
    #[allow(clippy::too_many_arguments)]
    pub fn block(
        &self,
        world: &mut World,
        bls: &dyn SignatureScheme,
        chain: &ChainState,
        proposer: [u8; 32],
        time: Time,
        last_commit: &Commit,
        transactions: Vec<Vec<u8>>,
        core_chain_lock: Option<pb::CoreChainLock>,
    ) -> Result<(Arc<Block>, Arc<PartSet>), ConsensusError> {
        let height = chain.next_height();
        let response = self.answer(world, height, &transactions, ProposalStatus::Accept)?;
        let outcome = chain.outcome(bls, Changes::from(&response))?;
        let last_commit_hash = digest::commit_hash(&last_commit.threshold_block_signature);
        let block = pb::Block {
            header: Some(pb::Header {
                version: Some(Consensus { block: 14, app: 7 }),
                chain_id: chain.chain_id.clone(),
                height,
                time: Some(time.into()),
                last_block_id: Some(chain.last_block_id.to_proto()),
                last_commit_hash: last_commit_hash.to_vec(),
                data_hash: digest::data_hash(&transactions).to_vec(),
                validators_hash: chain.validators.hash().to_vec(),
                next_validators_hash: outcome.validators.hash().to_vec(),
                consensus_hash: chain.params.hash().to_vec(),
                next_consensus_hash: outcome.params.hash().to_vec(),
                app_hash: outcome.app_hash,
                results_hash: outcome.results_hash.to_vec(),
                evidence_hash: digest::evidence_hash(&[]).to_vec(),
                proposer_pro_tx_hash: proposer.to_vec(),
                proposed_app_version: 1,
                core_chain_locked_height: core_chain_lock
                    .as_ref()
                    .map_or(chain.last_core_chain_locked_height, |lock| {
                        lock.core_block_height
                    }),
            }),
            data: Some(pb::Data { txs: transactions }),
            evidence: Some(pb::EvidenceList::default()),
            last_commit: Some(last_commit.to_proto()),
            core_chain_lock,
        };
        let parts = PartSet::from_bytes(&block.encode_to_vec());
        Ok((Arc::new(Block::from_parts(&parts)?), Arc::new(parts)))
    }
}

/// A chain lock of the made-up core chain, whose signature nothing here checks.
pub fn core_chain_lock(height: u32) -> pb::CoreChainLock {
    pb::CoreChainLock {
        core_block_height: height,
        core_block_hash: hash(&[b"core", &height.to_le_bytes()]).to_vec(),
        signature: vec![9; 96],
    }
}

fn update(set: &ValidatorSet, with_keys: bool) -> ValidatorSetUpdate {
    let key = |key: &[u8]| PublicKey {
        sum: Some(public_key::Sum::Bls12381(key.to_vec())),
    };
    ValidatorSetUpdate {
        validator_updates: set
            .validators
            .iter()
            .map(|validator| ValidatorUpdate {
                pub_key: validator
                    .public_key
                    .as_deref()
                    .filter(|_| with_keys)
                    .map(key),
                power: validator.voting_power,
                pro_tx_hash: validator.pro_tx_hash.to_vec(),
                node_address: validator.node_address.clone(),
            })
            .collect(),
        threshold_public_key: Some(key(&set.threshold_public_key)),
        quorum_hash: set.quorum_hash.to_vec(),
    }
}

/// The parameters chains start with.
pub fn genesis_params(consensus_version: i32) -> ConsensusParams {
    ConsensusParams {
        block_max_bytes: 2_097_152,
        block_max_gas: 57_631_392_000,
        evidence_max_age_blocks: 100_000,
        evidence_max_age: 172_800 * SECOND,
        evidence_max_bytes: 512_000,
        pub_key_types: vec!["bls12381".to_string()],
        voting_power_threshold: None,
        app_version: 7,
        consensus_version,
        message_delay: 32 * SECOND,
        precision: 500 * MILLISECOND,
        propose: 30 * SECOND,
        propose_delta: SECOND,
        vote: 2 * SECOND,
        vote_delta: 500 * MILLISECOND,
        proposer_heartbeat: 0,
        proposer_silence: 0,
        recheck_tx: true,
    }
}

fn params_update(number: u64) -> pb::ConsensusParams {
    let mut params = genesis_params((number % 3) as i32).to_proto();
    if number % 2 == 1 {
        // An update need not name every group.
        params.evidence = None;
        params.synchrony = None;
        params.validator = None;
    }
    if let Some(timeout) = &mut params.timeout {
        if number % 5 == 2 {
            timeout.proposer_silence = Some(prost_types::Duration {
                seconds: 8,
                nanos: 0,
            });
        }
        if number % 4 == 3 {
            timeout.propose = None;
        }
    }
    params
}
